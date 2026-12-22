use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::sleep;
use std::time::{Duration, Instant};

use crate::art::Art;
use crate::offset::{AutoOffsets, MIN_INSERT_MS, Offsets, Timeline, lead_from};
use crate::{capture, lrc, lrclib, shazam, smtc, title};

const SMTC_POLL: Duration = Duration::from_millis(500);
const TICK: Duration = Duration::from_millis(100);
const SEEK_THRESHOLD: Duration = Duration::from_millis(1500);
const DURATION_JITTER: Duration = Duration::from_secs(2);
const VIDEO_MAX_DURATION: Duration = Duration::from_secs(15 * 60);
const END_TAIL_GRACE: Duration = Duration::from_secs(45);
const MAX_SMTC_ERRORS: u32 = 3;
// text shown a touch early reads as on time
const LEAD_MS: i64 = 150;
// how long to listen to a browser for Shazam, and when to take another reading
const ALIGN_CLIP: Duration = Duration::from_secs(8);
const ALIGN_FIRST_DELAY: Duration = Duration::from_secs(2);
const ALIGN_RETRY_DELAY: Duration = Duration::from_secs(10);
const ALIGN_RECHECK: Duration = Duration::from_secs(30);
const ALIGN_ATTEMPTS: u8 = 4;
// from the start of a missed clip to when the next try has answered
const ALIGN_MISS_HIDES: Duration = Duration::from_secs(20);
// doubled each time Shazam still says it is asked too often; the first refusal is mostly a brief one
const ALIGN_LIMITED_DELAY: Duration = Duration::from_secs(5);
const ALIGN_LIMITED_MAX: Duration = Duration::from_secs(120);
const ALIGN_AGREEMENT_MS: u64 = 500;
// players publish the picture after the title, sometimes showing the last song's one first
const ART_DELAYS: [Duration; 2] = [Duration::from_millis(500), Duration::from_millis(2500)];
// a hand shift beyond this is a slip, not a correction
const MAX_MANUAL_MS: i64 = 60_000;
// keys held down or a slider dragged make many changes; write once they settle
const SAVE_DELAY: Duration = Duration::from_millis(400);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DisplayState {
    Hidden,
    Lines {
        primary: String,
        secondary: Option<String>,
    },
}

#[derive(Debug, Clone)]
pub enum Event {
    TrackChanged { title: String, artist: String },
    LyricsStatus(String),
    Display(DisplayState),
    Timing(TimingView),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimingState {
    Nothing,
    Loading,
    NoLyrics,
    /// Listening to the browser to measure the shift.
    Listening,
    Ready,
}

/// What the timing window shows about the playing song.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimingView {
    pub state: TimingState,
    pub title: String,
    pub artist: String,
    /// The player's app id, as Windows names it.
    pub app: String,
    /// A browser can be listened to; other players have no measured shift.
    pub browser: bool,
    pub auto_ms: Option<i64>,
    pub manual_ms: i64,
    pub total_ms: i64,
    /// Counts tracks, so a click can say which song it was made on.
    pub song: u32,
    pub playing: bool,
    /// Every lyric line with words.
    pub lines: Arc<[String]>,
    /// Which of `lines` is being sung; none before the first.
    pub current: Option<usize>,
    /// The last round of listening gave nothing.
    pub listen_failed: bool,
    /// The song's picture, once the player has published it.
    pub art: Option<Arc<Art>>,
}

/// What the user asks of the engine while it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    /// Move the hand shift by this many ms; positive shows lyrics earlier.
    Nudge(i64),
    /// Drop the hand shift of this song; the measured shift stays.
    ResetManual,
    /// Make the hand shift exactly this.
    SetManual(i64),
    /// The user hears this lyric line start now. `song` is the view's, so a late click is dropped.
    SyncLine { song: u32, line: usize },
    /// Measure the shift from the sound again. The old one stays until a new one is found.
    ListenAgain,
    /// Lyrics shown or not. Off stops listening to the browser.
    SetLyrics(bool),
}

/// The parts of the lyric shift for one song. Positive values show lyrics earlier.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Timing {
    /// From `offsets.json`, for every song.
    global_ms: i64,
    /// Set by hand for this song, saved in `offsets.json`.
    manual_ms: i64,
    /// Measured from the sound, saved in `auto-offsets.json`.
    auto_ms: Option<i64>,
}

impl Timing {
    fn total(&self) -> i64 {
        self.global_ms
            .saturating_add(self.manual_ms)
            .saturating_add(self.auto_ms.unwrap_or(0))
    }

    fn set_manual(&mut self, ms: i64) {
        self.manual_ms = ms.clamp(-MAX_MANUAL_MS, MAX_MANUAL_MS);
    }

    fn nudge(&mut self, by_ms: i64) {
        self.set_manual(self.manual_ms.saturating_add(by_ms));
    }

    fn apply(&mut self, command: Command) {
        match command {
            Command::Nudge(by) => self.nudge(by),
            Command::ResetManual => self.set_manual(0),
            Command::SetManual(ms) => self.set_manual(ms),
            // these need the lyrics, the clock or the listener, so the loop handles them
            Command::SyncLine { .. } | Command::ListenAgain | Command::SetLyrics(_) => {}
        }
    }
}

fn seconds(ms: i64) -> String {
    format!("{:+.1} s", ms as f64 / 1000.0)
}

fn describe_timing(t: &Timing) -> String {
    match t.auto_ms {
        Some(auto) => format!(
            "timing {} (hand {}, measured {})",
            seconds(t.total()),
            seconds(t.manual_ms),
            seconds(auto)
        ),
        None => format!("timing {}", seconds(t.total())),
    }
}

/// Saves the hand shift of the song if a change is waiting to be written.
fn save_pending(pending: &mut Option<Instant>, key: Option<&TrackKey>, timing: &Timing) {
    let Some(key) = key else {
        *pending = None;
        return;
    };
    if pending.take().is_some()
        && !Offsets::put_song(&key.artist, &key.title, key.duration, timing.manual_ms)
    {
        eprintln!("offsets.json not updated: it could not be read or written");
    }
}

struct TrackKey {
    app: String,
    title: String,
    artist: String,
    duration: Duration,
}

// Browsers can publish the title before the new timeline, so a changed duration needs a new lookup.
impl PartialEq for TrackKey {
    fn eq(&self, other: &Self) -> bool {
        self.app == other.app
            && self.title == other.title
            && self.artist == other.artist
            && self.duration.abs_diff(other.duration) <= DURATION_JITTER
    }
}

struct Clock {
    base_pos: Duration,
    base_at: Instant,
    last_raw_pos: Duration,
    playing: bool,
    /// Counts pauses, resumes and seeks, so a measurement can tell the timeline moved under it.
    jumps: u32,
}

impl Clock {
    fn new(track: &smtc::Track) -> Self {
        let playing = track.status == "playing";
        Self {
            base_pos: estimated_report(track),
            base_at: Instant::now(),
            last_raw_pos: track.position,
            playing,
            jumps: 0,
        }
    }

    fn sync(&mut self, track: &smtc::Track) {
        let playing = track.status == "playing";
        let reported = estimated_report(track);
        let current = self.now();
        // without a report time the estimate is just the stale position, so drift means nothing
        let drift = track
            .age
            .map_or(Duration::ZERO, |_| current.abs_diff(reported));

        if playing != self.playing || drift > SEEK_THRESHOLD {
            self.jumps += 1;
        }
        if playing != self.playing || track.position != self.last_raw_pos || drift > SEEK_THRESHOLD
        {
            self.base_pos = reported;
            self.base_at = Instant::now();
            self.last_raw_pos = track.position;
            self.playing = playing;
        }
    }

    fn now(&self) -> Duration {
        if self.playing {
            self.base_pos + self.base_at.elapsed()
        } else {
            self.base_pos
        }
    }
}

fn estimated_report(track: &smtc::Track) -> Duration {
    if track.status == "playing" {
        track.position + track.age.unwrap_or(Duration::ZERO)
    } else {
        track.position
    }
}

fn format_intro(title: &str, artist: &str) -> String {
    if artist.is_empty() {
        format!("♪ {title}")
    } else {
        format!("♪ {title} — {artist}")
    }
}

/// Where to read the lyrics from when the player is at `pos`.
fn lyric_position(pos: Duration, shift_ms: i64) -> Duration {
    let total = shift_ms.saturating_add(LEAD_MS);
    let by = Duration::from_millis(total.unsigned_abs());
    if total >= 0 {
        pos.saturating_add(by)
    } else {
        pos.saturating_sub(by)
    }
}

/// The hand shift that puts the line starting at `start` on screen while the player is at `pos`.
fn manual_for_line(start: Duration, pos: Duration, timing: &Timing) -> i64 {
    let ms = |d: Duration| i64::try_from(d.as_millis()).unwrap_or(i64::MAX);
    ms(start)
        .saturating_sub(ms(pos))
        .saturating_sub(LEAD_MS)
        .saturating_sub(timing.global_ms)
        .saturating_sub(timing.auto_ms.unwrap_or(0))
}

// "(feat. X)" is written differently by Shazam and by lyric sites
fn without_tags(name: &str) -> &str {
    let head = name.split(['(', '[']).next().unwrap_or(name).trim();
    if head.is_empty() { name } else { head }
}

/// The shift (positive = lyrics earlier) that Shazam's answer implies, if it is the song we have lyrics for.
fn shift_from(found: &shazam::Found, track_name: &str, video_pos: Duration) -> Result<i64, String> {
    if !lrclib::same_name(without_tags(&found.title), without_tags(track_name)) {
        return Err(format!(
            "heard \"{}\", lyrics are for \"{track_name}\"",
            found.title
        ));
    }
    shift_at_pos(found, video_pos)
}

fn shift_at_pos(found: &shazam::Found, video_pos: Duration) -> Result<i64, String> {
    lead_from(video_pos, found.offset)
        .map(|lead| -lead)
        .ok_or_else(|| "the sound does not fit the video's timeline".into())
}

/// The shift for an answer heard in a video. With no `track_name` the sound is naming the song.
fn shift_for(
    found: &shazam::Found,
    track_name: Option<&str>,
    video_title: &str,
    video_pos: Duration,
) -> Result<i64, String> {
    // checked against the video: the lyric record's name may leave "Remix" out
    if title::is_remix(video_title) != title::is_remix(&found.title) {
        return Err(format!(
            "heard \"{}\", the video is \"{video_title}\"",
            found.title
        ));
    }
    track_name.map_or_else(
        || shift_at_pos(found, video_pos),
        |name| shift_from(found, name, video_pos),
    )
}

enum AlignOutcome {
    Reading(AlignReading),
    NoMatch(Duration),
    RateLimited(Option<Duration>),
    Failed(String),
    /// Stopped by us before anything was sent, so not a try.
    Cancelled,
}

struct AlignReading {
    track: shazam::Found,
    shift_ms: i64,
    pos: Duration,
}

impl AlignReading {
    fn agrees_with(&self, other: &Self) -> bool {
        self.same_recording(other) && self.shift_ms.abs_diff(other.shift_ms) <= ALIGN_AGREEMENT_MS
    }

    fn same_recording(&self, other: &Self) -> bool {
        match (&self.track.recording_id, &other.track.recording_id) {
            (Some(a), Some(b)) => a == b,
            (None, None) => {
                self.track.title == other.track.title && self.track.artist == other.track.artist
            }
            _ => false,
        }
    }

    /// Whether a scene put into the video since `good` explains this reading. A repeated chorus
    /// can match the wrong spot, but seldom one that fits the time that has passed.
    fn follows_scene_after(&self, good: &Self) -> bool {
        // the scene can end inside this clip
        let longest = (self.pos + ALIGN_CLIP).saturating_sub(good.pos).as_millis();
        let added = u64::try_from(good.shift_ms.saturating_sub(self.shift_ms)).unwrap_or(0);
        self.same_recording(good) && added >= MIN_INSERT_MS && u128::from(added) <= longest
    }
}

/// One try: listen to the browser for a few seconds and ask Shazam where in the song that is.
fn align_once(
    exe: &str,
    track_name: Option<&str>,
    video_title: &str,
    pos0: Duration,
    at0: Instant,
    stop: &AtomicBool,
) -> AlignOutcome {
    use AlignOutcome::Failed;
    let Some(pid) = capture::browser_pid(Some(exe)) else {
        return Failed(format!("{exe} is not running"));
    };
    let clip = match capture::record(pid, ALIGN_CLIP, stop) {
        Ok(clip) => clip,
        Err(e) => return Failed(format!("capture failed: {e}")),
    };
    if stop.load(Ordering::Relaxed) {
        return AlignOutcome::Cancelled;
    }
    if clip.samples.is_empty() {
        return Failed("no sound from the browser".into());
    }
    // where the video was when the recording began
    let at_start = pos0 + clip.started.saturating_duration_since(at0);
    match shazam::recognise(&clip.samples) {
        shazam::Outcome::Found(found) => match shift_for(&found, track_name, video_title, at_start)
        {
            Ok(shift_ms) => AlignOutcome::Reading(AlignReading {
                track: found,
                shift_ms,
                pos: at_start,
            }),
            Err(e) => Failed(e),
        },
        shazam::Outcome::NoMatch => AlignOutcome::NoMatch(at_start),
        shazam::Outcome::RateLimited(wait) => AlignOutcome::RateLimited(wait),
        shazam::Outcome::Error(e) => Failed(format!("shazam: {e}")),
    }
}

/// Listening to the browser to find where its video starts the song.
struct Align {
    exe: &'static str,
    /// The name the lyrics are filed under. `None` while the sound has to name the song.
    track_name: Option<String>,
    /// Title and artist the sound just named, waiting for their lyrics to be looked up.
    heard: Option<(String, String)>,
    next_try: Instant,
    jumps: u32,
    interactive: bool,
    manual: bool,
    failures: u8,
    /// Rate limit answers in a row. Not failures: the song can still be heard later.
    limited: u32,
    readings: Vec<AlignReading>,
    /// The last reading that matched a confirmed shift.
    good: Option<AlignReading>,
    /// Where the song was last not recognised since `good`.
    missed: Option<Duration>,
    /// Lyrics are hidden from here on, for `ALIGN_MISS_HIDES`.
    hidden_from: Option<Duration>,
    last_checked: Option<Duration>,
    first_miss: Option<Duration>,
    gap: Option<(Duration, Duration)>,
}

impl Align {
    fn new(exe: &'static str, track_name: String, delay: Duration) -> Self {
        Self {
            exe,
            track_name: Some(track_name),
            heard: None,
            next_try: Instant::now() + delay,
            jumps: 0,
            interactive: true,
            manual: false,
            failures: 0,
            limited: 0,
            readings: Vec::new(),
            good: None,
            missed: None,
            hidden_from: None,
            last_checked: None,
            first_miss: None,
            gap: None,
        }
    }

    /// A round for a song whose title found no lyrics.
    fn naming(exe: &'static str, delay: Duration) -> Self {
        Self {
            track_name: None,
            ..Self::new(exe, String::new(), delay)
        }
    }

    /// With lyrics off only a round asked for by hand may listen.
    fn may_listen(&self, lyrics_off: bool) -> bool {
        !lyrics_off || self.manual
    }

    /// Whether the song was just not recognised here, so its lyrics are probably wrong.
    fn hides(&self, pos: Duration) -> bool {
        self.hidden_from
            .is_some_and(|from| (from..from + ALIGN_MISS_HIDES).contains(&pos))
    }

    /// Nothing is heard from here on, so a gap can't be measured across it.
    fn pause(&mut self) {
        self.hidden_from = None;
        self.first_miss = None;
        self.gap = None;
    }

    fn reset_after_jump(&mut self, jumps: u32) {
        if jumps != self.jumps {
            self.jumps = jumps;
            if self.limited == 0 {
                self.next_try = Instant::now() + ALIGN_FIRST_DELAY;
            }
            self.failures = 0;
            self.readings.clear();
            self.last_checked = None;
            self.first_miss = None;
            self.gap = None;
        }
    }

    fn observe(
        &mut self,
        outcome: AlignOutcome,
        timeline: &mut Timeline,
    ) -> Result<Option<i64>, String> {
        if !matches!(outcome, AlignOutcome::RateLimited(_)) {
            self.limited = 0;
        }
        let reading = match outcome {
            AlignOutcome::Cancelled => return Ok(None),
            AlignOutcome::RateLimited(asked) => {
                let wait = asked.unwrap_or_else(|| {
                    (ALIGN_LIMITED_DELAY * (1 << self.limited.min(8))).min(ALIGN_LIMITED_MAX)
                });
                self.limited = self.limited.saturating_add(1);
                self.next_try = Instant::now() + wait;
                self.first_miss = None;
                self.interactive = false;
                return Err(format!(
                    "Shazam is busy, trying again in {} s",
                    wait.as_secs()
                ));
            }
            AlignOutcome::NoMatch(pos) => {
                self.failures += 1;
                self.missed = Some(pos);
                // a song never heard here may just be one Shazam doesn't know
                self.hidden_from = self.good.as_ref().map(|_| pos);
                let first = *self.first_miss.get_or_insert(pos);
                if first < pos && !self.manual && timeline.shift_at(first).is_some() {
                    self.gap = Some((first, pos));
                }
                return Err("song not recognised".into());
            }
            AlignOutcome::Failed(e) => {
                self.failures += 1;
                self.first_miss = None;
                return Err(e);
            }
            AlignOutcome::Reading(reading) => reading,
        };
        self.hidden_from = None;
        let naming = self.track_name.is_none();
        // until the song has a name, only a pair of answers ends the count of tries
        if !naming {
            self.failures = 0;
        }
        self.first_miss = None;
        let segment = timeline.segment_start(reading.pos);
        let known = timeline.shift_at(reading.pos);
        let same_shift =
            known.is_some_and(|ms| ms.abs_diff(reading.shift_ms) <= ALIGN_AGREEMENT_MS);
        // a shift saved earlier says nothing about which song this is
        if same_shift && !self.manual && !naming {
            timeline.drop_trial_at(reading.pos);
            self.mark_checked(timeline, reading.pos, reading);
            return Ok(None);
        }

        let first = self.readings.iter().find(|prior| {
            prior.agrees_with(&reading) && timeline.segment_start(prior.pos) == segment
        });
        let Some(first) = first.map(|prior| prior.pos) else {
            if self.readings.len() >= usize::from(ALIGN_ATTEMPTS) {
                self.readings.remove(0);
            }
            if let (Some(good), Some(missed)) = (&self.good, self.missed)
                && (good.pos..reading.pos).contains(&missed)
                && timeline.segment_start(good.pos) == segment
                && reading.follows_scene_after(good)
            {
                timeline.try_shift(reading.pos, reading.shift_ms);
            }
            self.readings.push(reading);
            if naming {
                self.failures += 1;
            }
            return Err("offset is not confirmed".into());
        };

        let start = if same_shift {
            segment.unwrap_or(first)
        } else {
            first
        };
        if let Some((from, until)) = self.gap
            && until <= start
            && known.is_some_and(|ms| ms > reading.shift_ms)
        {
            timeline.mark_gap(from, until);
        }
        timeline.set_anchor(start, reading.shift_ms);
        if naming {
            self.failures = 0;
            self.track_name = Some(reading.track.title.clone());
            self.heard = Some((reading.track.title.clone(), reading.track.artist.clone()));
        }
        let shift_ms = reading.shift_ms;
        self.mark_checked(timeline, first, reading);
        Ok(Some(shift_ms))
    }

    fn mark_checked(&mut self, timeline: &mut Timeline, first: Duration, latest: AlignReading) {
        let through = latest.pos.saturating_add(ALIGN_CLIP);
        self.good = Some(latest);
        self.missed = None;
        let from = self
            .last_checked
            .replace(through)
            .map_or(first, |last| last.min(first));
        timeline.mark_checked(from, through);
        self.next_try += ALIGN_RECHECK - ALIGN_RETRY_DELAY;
        self.readings.clear();
        self.gap = None;
        self.interactive = false;
        self.manual = false;
    }
}

/// Index of the lyric line being sung at `pos`, counting only lines with words.
fn current_line(lines: &[lrc::Line], pos: Duration) -> Option<usize> {
    let sung = lines.iter().filter(|l| !l.text.is_empty());
    sung.take_while(|l| l.time <= pos).count().checked_sub(1)
}

/// The lyric lines with words, as the timing window lists them.
fn sung_text(lines: &[lrc::Line]) -> Arc<[String]> {
    let sung = lines.iter().filter(|l| !l.text.is_empty());
    sung.map(|l| l.text.clone()).collect()
}

/// The part of the view that follows the player.
struct Shown<'a> {
    song: u32,
    playing: bool,
    lines: &'a Arc<[String]>,
    current: Option<usize>,
    art: Option<Arc<Art>>,
    listen_failed: bool,
}

/// Reads the song's picture, then once more in case the first one was stale.
fn fetch_art(tx: &mpsc::Sender<(u32, Art)>, song: u32, app: &str, title: &str) {
    let Ok(manager) = smtc::manager() else {
        return;
    };
    for delay in ART_DELAYS {
        sleep(delay);
        // no picture is a normal answer; the window then stays plain
        if let Ok(Some(art)) = smtc::art(&manager, app, title) {
            let _ = tx.send((song, art));
        }
    }
}

fn fetch_lyrics(
    tx: mpsc::Sender<(u32, lrclib::FetchOutcome)>,
    song: u32,
    title: String,
    artist: String,
    duration: Duration,
) {
    std::thread::spawn(move || {
        let res = lrclib::Client::new().fetch(&title, &artist, duration);
        let _ = tx.send((song, res));
    });
}

/// A fresh round of listening, asked for by hand. `None` if this song cannot be listened to
/// or a round is already going.
fn listen_again(running: bool, app: &str, track_name: Option<&str>) -> Option<Align> {
    if running {
        return None;
    }
    let mut round = Align::new(
        capture::browser_exe(app)?,
        track_name?.to_string(),
        Duration::ZERO,
    );
    round.manual = true;
    Some(round)
}

fn timing_view(
    key: Option<&TrackKey>,
    lyrics: Option<&[lrc::Line]>,
    no_lyrics: bool,
    listening: bool,
    timing: &Timing,
    shown: Shown,
) -> TimingView {
    let state = match key {
        None => TimingState::Nothing,
        Some(_) if listening => TimingState::Listening,
        Some(_) if lyrics.is_some() => TimingState::Ready,
        Some(_) if no_lyrics => TimingState::NoLyrics,
        Some(_) => TimingState::Loading,
    };
    TimingView {
        state,
        title: key.map(|k| k.title.clone()).unwrap_or_default(),
        artist: key.map(|k| k.artist.clone()).unwrap_or_default(),
        app: key.map(|k| k.app.clone()).unwrap_or_default(),
        browser: key.is_some_and(|k| capture::browser_exe(&k.app).is_some()),
        auto_ms: timing.auto_ms,
        manual_ms: timing.manual_ms,
        total_ms: timing.total(),
        song: shown.song,
        playing: shown.playing,
        lines: shown.lines.clone(),
        current: shown.current,
        art: shown.art,
        listen_failed: shown.listen_failed,
    }
}

fn compute_display(
    key: Option<&TrackKey>,
    clock: Option<&Clock>,
    lyrics: Option<&[lrc::Line]>,
    shift_ms: i64,
) -> DisplayState {
    let (Some(key), Some(clock), Some(lines)) = (key, clock, lyrics) else {
        return DisplayState::Hidden;
    };
    if !clock.playing || lines.is_empty() {
        return DisplayState::Hidden;
    }

    let pos = lyric_position(clock.now(), shift_ms);
    if let Some(last) = lines.iter().rev().find(|l| !l.text.is_empty())
        && pos > last.time + END_TAIL_GRACE
    {
        return DisplayState::Hidden;
    }

    let (cur, next) = lrc::active(lines, pos);
    let next_text = next.map(|l| l.text.clone());

    if let Some(line) = cur {
        return DisplayState::Lines {
            primary: line.text.clone(),
            secondary: next_text,
        };
    }

    // Before first lyric line: show track intro + first line
    if pos < lines[0].time {
        return DisplayState::Lines {
            primary: format_intro(&key.title, &key.artist),
            secondary: next_text,
        };
    }

    // Instrumental gap (blank timestamp line) with upcoming line
    if next_text.is_some() {
        return DisplayState::Lines {
            primary: "♪".into(),
            secondary: next_text,
        };
    }

    DisplayState::Hidden
}

pub fn run<F>(mut on_event: F, commands: mpsc::Receiver<Command>) -> windows::core::Result<()>
where
    F: FnMut(Event),
{
    let mut manager = smtc::manager()?;
    let (tx, rx) = mpsc::channel::<(u32, lrclib::FetchOutcome)>();
    let (align_tx, align_rx) = mpsc::channel::<(u32, u32, AlignOutcome)>();

    let mut current_key: Option<TrackKey> = None;
    let mut clock: Option<Clock> = None;
    let mut lyrics: Option<Vec<lrc::Line>> = None;
    let mut text: Arc<[String]> = Arc::default();
    let mut song = 0u32;
    let mut art: Option<Arc<Art>> = None;
    let (art_tx, art_rx) = mpsc::channel::<(u32, Art)>();
    let mut timing = Timing::default();
    let mut timeline = Timeline::default();
    // set when a hand change is waiting to be written, to the time of the last change
    let mut unsaved: Option<Instant> = None;
    let mut align: Option<Align> = None;
    let mut capturing = false;
    // stops the recording in progress
    let mut stop_recording = Arc::new(AtomicBool::new(false));
    let mut lyrics_off = false;
    // the name the lyrics are filed under, to check what Shazam hears against
    let mut lyrics_name: Option<String> = None;
    let mut listen_failed = false;
    // the lookup for this song ended with nothing
    let mut no_lyrics = false;
    let mut last_display = DisplayState::Hidden;
    let mut last_view: Option<TimingView> = None;
    let mut last_poll: Option<Instant> = None;
    let mut smtc_errors = 0u32;

    loop {
        if last_poll.is_none_or(|t| t.elapsed() >= SMTC_POLL) {
            last_poll = Some(Instant::now());
            match smtc::read(&manager) {
                Ok((tracks, chosen)) => {
                    smtc_errors = 0;
                    let active = chosen.and_then(|i| tracks.get(i));
                    match active {
                        None => {
                            if current_key.is_some() {
                                save_pending(&mut unsaved, current_key.as_ref(), &timing);
                                current_key = None;
                                clock = None;
                                lyrics = None;
                                text = Arc::default();
                                art = None;
                                align = None;
                                lyrics_name = None;
                                listen_failed = false;
                                on_event(Event::LyricsStatus("no active media".into()));
                            }
                        }
                        Some(track) => {
                            let key = TrackKey {
                                app: track.app.clone(),
                                title: track.title.clone(),
                                artist: track.artist.clone(),
                                duration: track.duration,
                            };
                            if current_key.as_ref() != Some(&key) {
                                save_pending(&mut unsaved, current_key.as_ref(), &timing);
                                on_event(Event::TrackChanged {
                                    title: track.title.clone(),
                                    artist: track.artist.clone(),
                                });
                                current_key = Some(key);
                                song = song.wrapping_add(1);
                                art = None;
                                let (art_tx, on) = (art_tx.clone(), song);
                                let (app, title) = (track.app.clone(), track.title.clone());
                                std::thread::spawn(move || fetch_art(&art_tx, on, &app, &title));
                                clock = Some(Clock::new(track));
                                lyrics = None;
                                text = Arc::default();
                                no_lyrics = false;
                                align = None;
                                lyrics_name = None;
                                listen_failed = false;
                                // read on each new track, so a hand edit needs no restart
                                let offsets = Offsets::load();
                                timeline = AutoOffsets::load().timeline(
                                    &track.artist,
                                    &track.title,
                                    track.duration,
                                );
                                timing = Timing {
                                    global_ms: offsets.global_ms(),
                                    manual_ms: offsets.song_ms(
                                        &track.artist,
                                        &track.title,
                                        track.duration,
                                    ),
                                    auto_ms: timeline.shown_shift_at(track.position),
                                };

                                if track.duration >= VIDEO_MAX_DURATION {
                                    no_lyrics = true;
                                    on_event(Event::LyricsStatus(
                                        "skipped: video-length timeline".into(),
                                    ));
                                } else {
                                    fetch_lyrics(
                                        tx.clone(),
                                        song,
                                        track.title.clone(),
                                        track.artist.clone(),
                                        track.duration,
                                    );
                                }
                            } else if let Some(c) = clock.as_mut() {
                                c.sync(track);
                            }
                        }
                    }
                }
                Err(e) => {
                    smtc_errors += 1;
                    if smtc_errors >= MAX_SMTC_ERRORS {
                        eprintln!("smtc error ({e}), reconnecting...");
                        if let Ok(m) = smtc::manager() {
                            manager = m;
                            smtc_errors = 0;
                        }
                    }
                }
            }
        }

        while let Ok((on, found)) = art_rx.try_recv() {
            if on == song && current_key.is_some() {
                art = Some(Arc::new(found));
            }
        }

        while let Ok((on, outcome)) = rx.try_recv() {
            let Some(key) = current_key.as_ref() else {
                continue;
            };
            if on != song {
                continue;
            }
            match outcome {
                lrclib::FetchOutcome::Found(found) => {
                    on_event(Event::LyricsStatus(format!(
                        "loaded {} timed lines",
                        found.lines.len()
                    )));
                    text = sung_text(&found.lines);
                    lyrics = Some(found.lines);
                    lyrics_name = Some(found.track_name.clone());
                    no_lyrics = false;
                    if let Some(a) = align.as_mut() {
                        // the round that named the song goes on, keeping what it confirmed
                        a.track_name = Some(found.track_name);
                    } else if let Some(exe) = capture::browser_exe(&key.app) {
                        let mut round = Align::new(exe, found.track_name, ALIGN_FIRST_DELAY);
                        if let Some(c) = &clock {
                            round.jumps = c.jumps;
                            round.interactive = timeline.shift_at(c.now()).is_none();
                        }
                        align = Some(round);
                    }
                }
                lrclib::FetchOutcome::NotFound => {
                    no_lyrics = true;
                    on_event(Event::LyricsStatus("no synced lyrics found".into()));
                    // a round already there means this was the lookup by the heard name
                    if align.take().is_none()
                        && let Some(exe) = capture::browser_exe(&key.app)
                    {
                        let mut round = Align::naming(exe, ALIGN_FIRST_DELAY);
                        round.jumps = clock.as_ref().map_or(0, |c| c.jumps);
                        align = Some(round);
                    }
                }
                lrclib::FetchOutcome::NetworkError(err) => {
                    no_lyrics = true;
                    align = None;
                    on_event(Event::LyricsStatus(format!("lyrics fetch failed: {err}")));
                }
            }
        }

        if let (Some(a), Some(c)) = (align.as_mut(), clock.as_ref()) {
            a.reset_after_jump(c.jumps);
        }
        while let Ok((on, jumps, outcome)) = align_rx.try_recv() {
            capturing = false;
            if on != song || matches!(outcome, AlignOutcome::Cancelled) {
                continue;
            }
            let (Some(a), Some(key)) = (align.as_mut(), current_key.as_ref()) else {
                continue;
            };
            // a rate limit still counts after a seek: it is about us, not the position
            let limited = matches!(outcome, AlignOutcome::RateLimited(_));
            if !limited && clock.as_ref().is_none_or(|c| c.jumps != jumps) {
                continue;
            }
            match a.observe(outcome, &mut timeline) {
                Ok(shift) => {
                    if !AutoOffsets::put(&key.artist, &key.title, key.duration, &timeline) {
                        eprintln!("auto-offsets.json not updated: it could not be read or written");
                    }
                    if let Some(ms) = shift {
                        on_event(Event::LyricsStatus(format!(
                            "aligned: lyrics {}",
                            seconds(ms)
                        )));
                    }
                    if let Some((title, artist)) = a.heard.take() {
                        no_lyrics = false;
                        on_event(Event::LyricsStatus(format!(
                            "heard \"{title}\" by {artist}"
                        )));
                        let title = without_tags(&title).to_string();
                        fetch_lyrics(tx.clone(), song, title, artist, key.duration);
                    }
                }
                Err(failure) if a.failures >= ALIGN_ATTEMPTS => {
                    on_event(Event::LyricsStatus(format!("not aligned: {failure}")));
                    listen_failed = true;
                    align = None;
                }
                Err(failure) => on_event(Event::LyricsStatus(format!(
                    "retrying alignment: {failure}"
                ))),
            }
        }

        if let (Some(a), Some(c), Some(key)) =
            (align.as_mut(), clock.as_ref(), current_key.as_ref())
            && !capturing
            && a.may_listen(lyrics_off)
            && c.playing
            && Instant::now() >= a.next_try
        {
            let (pos0, at0, jumps) = (c.now(), Instant::now(), c.jumps);
            let needs_pair = a.readings.is_empty();
            let remaining = key.duration.saturating_sub(pos0);
            let near_end = !key.duration.is_zero()
                && remaining
                    < ALIGN_CLIP
                        + if needs_pair {
                            ALIGN_RETRY_DELAY
                        } else {
                            Duration::ZERO
                        };
            let checking = a.manual || a.failures > 0 || !needs_pair || !timeline.is_checked(pos0);
            if checking && (a.manual || !near_end) {
                capturing = true;
                a.next_try = at0 + ALIGN_RETRY_DELAY;
                let (exe, name) = (a.exe, a.track_name.clone());
                let video_title = key.title.clone();
                let (tx, on) = (align_tx.clone(), song);
                stop_recording = Arc::default();
                let stop = Arc::clone(&stop_recording);
                on_event(Event::LyricsStatus("listening for alignment".into()));
                std::thread::spawn(move || {
                    let outcome = align_once(exe, name.as_deref(), &video_title, pos0, at0, &stop);
                    let _ = tx.send((on, jumps, outcome));
                });
            } else if near_end {
                a.interactive = false;
                a.first_miss = None;
                a.gap = None;
            }
        }

        let video_pos = clock.as_ref().map(Clock::now);
        timing.auto_ms = video_pos.and_then(|pos| timeline.shown_shift_at(pos));
        let in_gap = video_pos.is_some_and(|pos| timeline.in_gap(pos))
            || align.as_ref().is_some_and(|a| {
                (a.first_miss.is_some() && a.gap.is_some())
                    || video_pos.is_some_and(|pos| a.hides(pos))
            });
        while let Ok(command) = commands.try_recv() {
            // counts with nothing playing too
            if let Command::SetLyrics(on) = command {
                lyrics_off = !on;
                if lyrics_off && !align.as_ref().is_some_and(|a| a.manual) {
                    stop_recording.store(true, Ordering::Relaxed);
                    if let Some(a) = align.as_mut() {
                        a.pause();
                    }
                }
                continue;
            }
            if current_key.is_none() {
                continue;
            }
            let command = match command {
                Command::SyncLine { song: on, line } => {
                    let start = lyrics
                        .as_ref()
                        .and_then(|lines| lines.iter().filter(|l| !l.text.is_empty()).nth(line));
                    match (start, &clock) {
                        (Some(start), Some(c)) if on == song && c.playing => {
                            Command::SetManual(manual_for_line(start.time, c.now(), &timing))
                        }
                        _ => continue,
                    }
                }
                Command::ListenAgain => {
                    let app = current_key.as_ref().map_or("", |k| k.app.as_str());
                    if let Some(mut round) = listen_again(capturing, app, lyrics_name.as_deref()) {
                        round.jumps = clock.as_ref().map_or(0, |c| c.jumps);
                        align = Some(round);
                        listen_failed = false;
                    }
                    continue;
                }
                other => other,
            };
            let before = timing.manual_ms;
            timing.apply(command);
            if timing.manual_ms != before {
                unsaved = Some(Instant::now());
            }
            on_event(Event::LyricsStatus(describe_timing(&timing)));
        }
        if unsaved.is_some_and(|at| at.elapsed() >= SAVE_DELAY) {
            save_pending(&mut unsaved, current_key.as_ref(), &timing);
        }

        let visible_lyrics = if in_gap { None } else { lyrics.as_deref() };
        let display = compute_display(
            current_key.as_ref(),
            clock.as_ref(),
            visible_lyrics,
            timing.total(),
        );
        if display != last_display {
            last_display = display.clone();
            on_event(Event::Display(display));
        }

        let current = match (visible_lyrics, video_pos) {
            (Some(lines), Some(pos)) => current_line(lines, lyric_position(pos, timing.total())),
            _ => None,
        };
        let view = timing_view(
            current_key.as_ref(),
            lyrics.as_deref(),
            no_lyrics,
            align
                .as_ref()
                .is_some_and(|a| a.interactive && a.may_listen(lyrics_off)),
            &timing,
            Shown {
                song,
                playing: clock.as_ref().is_some_and(|c| c.playing),
                lines: &text,
                current,
                art: art.clone(),
                listen_failed,
            },
        );
        if last_view.as_ref() != Some(&view) {
            last_view = Some(view.clone());
            on_event(Event::Timing(view));
        }

        sleep(TICK);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(app: &str) -> TrackKey {
        TrackKey {
            app: app.into(),
            title: "Chờ chút".into(),
            artist: "Ngọt".into(),
            duration: Duration::from_secs(200),
        }
    }

    fn hidden(lines: &Arc<[String]>) -> Shown<'_> {
        Shown {
            song: 1,
            playing: false,
            lines,
            current: None,
            art: None,
            listen_failed: false,
        }
    }

    fn some_lines() -> Vec<lrc::Line> {
        vec![lrc::Line {
            time: Duration::from_secs(1),
            text: "la".into(),
        }]
    }

    #[test]
    fn view_without_a_song_is_nothing() {
        let v = timing_view(
            None,
            None,
            false,
            false,
            &Timing::default(),
            hidden(&Arc::default()),
        );
        assert_eq!(v.state, TimingState::Nothing);
        assert_eq!(v.title, "");
    }

    #[test]
    fn view_waits_for_lyrics_then_says_none_found() {
        let key = song("Spotify.exe");
        let t = Timing::default();
        let wait = timing_view(Some(&key), None, false, false, &t, hidden(&Arc::default()));
        assert_eq!(wait.state, TimingState::Loading);
        assert_eq!(
            (wait.title.as_str(), wait.artist.as_str()),
            ("Chờ chút", "Ngọt")
        );
        let none = timing_view(Some(&key), None, true, false, &t, hidden(&Arc::default()));
        assert_eq!(none.state, TimingState::NoLyrics);
    }

    #[test]
    fn view_is_ready_with_lyrics_and_listening_only_while_aligning() {
        let key = song("Chrome");
        let lines = some_lines();
        let t = Timing::default();
        let ready = timing_view(
            Some(&key),
            Some(&lines),
            false,
            false,
            &t,
            hidden(&Arc::default()),
        );
        assert_eq!(ready.state, TimingState::Ready);
        assert!(ready.browser);
        let listening = timing_view(
            Some(&key),
            Some(&lines),
            false,
            true,
            &t,
            hidden(&Arc::default()),
        );
        assert_eq!(listening.state, TimingState::Listening);
    }

    #[test]
    fn view_carries_the_lyric_lines_and_which_one_is_sung() {
        let key = song("Chrome");
        let text = sung_text(&some_lines());
        let t = Timing::default();
        let v = timing_view(
            Some(&key),
            None,
            false,
            false,
            &t,
            Shown {
                current: Some(0),
                ..hidden(&text)
            },
        );
        assert_eq!((v.lines.len(), v.current), (1, Some(0)));
    }

    #[test]
    fn view_only_a_browser_has_a_measured_shift_row() {
        let lines = some_lines();
        let t = Timing {
            global_ms: 100,
            manual_ms: 500,
            auto_ms: Some(-2000),
        };
        let v = timing_view(
            Some(&song("Spotify.exe")),
            Some(&lines),
            false,
            false,
            &t,
            hidden(&Arc::default()),
        );
        assert!(!v.browser);
        let v = timing_view(
            Some(&song("Chrome")),
            Some(&lines),
            false,
            false,
            &t,
            hidden(&Arc::default()),
        );
        assert_eq!(
            (v.auto_ms, v.manual_ms, v.total_ms),
            (Some(-2000), 500, -1400)
        );
    }

    #[test]
    fn the_current_line_counts_only_lines_with_words() {
        let line = |s, text: &str| lrc::Line {
            time: Duration::from_secs(s),
            text: text.into(),
        };
        let lines = [line(10, "a"), line(20, ""), line(30, "b")];
        let at = |s| current_line(&lines, Duration::from_secs(s));
        assert_eq!(at(5), None);
        assert_eq!(at(10), Some(0));
        assert_eq!(at(25), Some(0));
        assert_eq!(at(30), Some(1));
        assert_eq!(at(999), Some(1));
    }

    #[test]
    fn syncing_to_a_line_puts_it_on_screen_now() {
        let mut t = Timing {
            global_ms: 200,
            manual_ms: 900,
            auto_ms: Some(-2_000),
        };
        let (start, pos) = (Duration::from_secs(41), Duration::from_secs(38));
        t.apply(Command::SetManual(manual_for_line(start, pos, &t)));
        assert_eq!(lyric_position(pos, t.total()), start);
        // a line far from here is held to the limit, not wrapped
        let far = manual_for_line(Duration::from_secs(600), pos, &t);
        t.apply(Command::SetManual(far));
        assert_eq!(t.manual_ms, MAX_MANUAL_MS);
    }

    #[test]
    fn listening_again_needs_a_browser_with_lyrics_and_no_round_going() {
        let round = listen_again(false, "Chrome", Some("Chờ chút")).expect("a round");
        assert_eq!(
            (round.exe, round.failures, round.manual),
            ("chrome.exe", 0, true)
        );
        assert_eq!(round.track_name.as_deref(), Some("Chờ chút"));
        assert!(listen_again(true, "Chrome", Some("x")).is_none());
        assert!(listen_again(false, "Spotify.exe", Some("x")).is_none());
        assert!(listen_again(false, "Chrome", None).is_none());
    }

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    #[test]
    fn keeps_counting_when_player_never_stamps_position() {
        let track = smtc::Track {
            app: "a".into(),
            title: "t".into(),
            artist: "x".into(),
            album: String::new(),
            duration: secs(200),
            position: secs(10),
            age: None,
            status: "playing",
        };
        let mut clock = Clock::new(&track);
        clock.base_at -= secs(5);
        clock.sync(&track);
        assert!(clock.now() >= secs(15));
    }

    #[test]
    fn lyric_position_moves_by_the_offset_and_the_default_lead() {
        assert_eq!(lyric_position(secs(10), 0), Duration::from_millis(10_150));
        assert_eq!(
            lyric_position(secs(10), 2000),
            Duration::from_millis(12_150)
        );
        assert_eq!(
            lyric_position(secs(10), -2000),
            Duration::from_millis(8_150)
        );
        assert_eq!(lyric_position(secs(1), -5000), Duration::ZERO);
        assert_eq!(lyric_position(secs(1), i64::MIN), Duration::ZERO);
    }

    fn found(title: &str, offset: f64) -> shazam::Found {
        shazam::Found {
            recording_id: None,
            title: title.into(),
            artist: "x".into(),
            offset,
        }
    }

    fn reading(recording_id: Option<&str>, shift_ms: i64) -> AlignOutcome {
        reading_at(recording_id, shift_ms, 0)
    }

    fn reading_at(recording_id: Option<&str>, shift_ms: i64, pos: u64) -> AlignOutcome {
        let track = shazam::Found {
            recording_id: recording_id.map(str::to_owned),
            ..found("Song", 1.0)
        };
        AlignOutcome::Reading(AlignReading {
            track,
            shift_ms,
            pos: secs(pos),
        })
    }

    #[test]
    fn an_automatic_round_does_not_listen_while_lyrics_are_off() {
        let align = Align::new("chrome.exe", "Song".into(), Duration::ZERO);
        assert!(align.may_listen(false));
        assert!(!align.may_listen(true));
    }

    #[test]
    fn listen_again_works_while_lyrics_are_off_until_it_confirms_a_shift() {
        let mut align = listen_again(false, "chrome.exe", Some("Song")).unwrap();
        let mut timeline = Timeline::default();
        assert!(align.may_listen(true));
        assert!(align.observe(reading(None, -1200), &mut timeline).is_err());
        assert!(align.may_listen(true));
        assert!(align.observe(reading(None, -1200), &mut timeline).is_ok());
        assert!(!align.may_listen(true));
    }

    #[test]
    fn turning_lyrics_off_drops_a_half_seen_gap() {
        let mut align = Align::new("chrome.exe", "Song".into(), Duration::ZERO);
        align.first_miss = Some(secs(60));
        align.gap = Some((secs(60), secs(70)));
        align.pause();
        assert_eq!((align.first_miss, align.gap), (None, None));
    }

    #[test]
    fn one_reading_does_not_confirm_an_offset() {
        let mut align = listen_again(false, "chrome.exe", Some("Song")).unwrap();
        let mut timeline = Timeline::default();
        assert!(align.observe(reading(None, -1200), &mut timeline).is_err());
        assert_eq!(timeline.shift_at(secs(10)), None);
    }

    #[test]
    fn matching_readings_can_have_a_failure_and_a_conflict_between_them() {
        let mut align = listen_again(false, "chrome.exe", Some("Song")).unwrap();
        let mut timeline = Timeline::default();
        assert!(
            align
                .observe(reading(Some("1"), -1200), &mut timeline)
                .is_err()
        );
        assert!(
            align
                .observe(AlignOutcome::NoMatch(secs(1)), &mut timeline)
                .is_err()
        );
        assert!(
            align
                .observe(reading(Some("1"), -1701), &mut timeline)
                .is_err()
        );
        assert_eq!(
            align.observe(reading(Some("1"), -700), &mut timeline),
            Ok(Some(-700))
        );
    }

    #[test]
    fn different_recordings_with_the_same_title_and_shift_do_not_agree() {
        let mut align = listen_again(false, "chrome.exe", Some("Song")).unwrap();
        let mut timeline = Timeline::default();
        assert!(
            align
                .observe(reading(Some("1"), 200), &mut timeline)
                .is_err()
        );
        assert!(
            align
                .observe(reading(Some("2"), 200), &mut timeline)
                .is_err()
        );
        assert_eq!(timeline.shift_at(secs(10)), None);
    }

    #[test]
    fn readings_without_ids_can_agree_on_title_artist_and_shift() {
        let mut align = listen_again(false, "chrome.exe", Some("Song")).unwrap();
        let mut timeline = Timeline::default();
        assert!(align.observe(reading(None, -1200), &mut timeline).is_err());
        let other_artist = AlignReading {
            track: shazam::Found {
                artist: "y".into(),
                ..found("Song", 1.0)
            },
            shift_ms: -1200,
            pos: Duration::ZERO,
        };
        assert!(
            align
                .observe(AlignOutcome::Reading(other_artist), &mut timeline)
                .is_err()
        );
        assert_eq!(
            align.observe(reading(None, -1150), &mut timeline),
            Ok(Some(-1150))
        );
    }

    #[test]
    fn readings_before_a_seek_cannot_confirm_a_new_anchor() {
        let mut align = listen_again(false, "chrome.exe", Some("Song")).unwrap();
        let mut timeline = Timeline::default();
        assert!(
            align
                .observe(reading(Some("1"), 200), &mut timeline)
                .is_err()
        );
        align.reset_after_jump(1);
        assert!(
            align
                .observe(reading_at(Some("1"), 250, 50), &mut timeline)
                .is_err()
        );
        assert_eq!(
            align.observe(reading_at(Some("1"), 250, 60), &mut timeline),
            Ok(Some(250))
        );
        assert_eq!(timeline.shift_at(secs(49)), None);
        assert_eq!(timeline.shift_at(secs(50)), Some(250));
        assert!(!timeline.is_checked(secs(49)));
    }

    #[test]
    fn confirmation_keeps_the_earlier_anchor_and_hides_the_inserted_part() {
        let mut align = Align::new("chrome.exe", "Song".into(), Duration::ZERO);
        let mut timeline = Timeline::default();
        timeline.set_anchor(Duration::ZERO, 0);
        assert_eq!(
            align.observe(reading_at(Some("1"), -100, 58), &mut timeline),
            Ok(None)
        );
        assert!(
            align
                .observe(AlignOutcome::NoMatch(secs(65)), &mut timeline)
                .is_err()
        );
        assert!(
            align
                .observe(AlignOutcome::NoMatch(secs(75)), &mut timeline)
                .is_err()
        );
        assert!(
            align
                .observe(reading_at(Some("1"), -20_000, 85), &mut timeline)
                .is_err()
        );
        assert_eq!(timeline.shift_at(secs(85)), Some(0));
        assert!(!timeline.in_gap(secs(70)));
        assert_eq!(
            align.observe(reading_at(Some("1"), -20_100, 95), &mut timeline),
            Ok(Some(-20_100))
        );
        assert_eq!(timeline.shift_at(secs(84)), Some(0));
        assert_eq!(timeline.shift_at(secs(85)), Some(-20_100));
        // the missed samples stopped at 75 s, but 20.1 s were put in before 85 s
        assert!(timeline.in_gap(secs(75)));
        assert!(!timeline.in_gap(secs(60)));
        assert!(!timeline.in_gap(secs(85)));
        assert!(timeline.is_checked(secs(90)));
    }

    /// A song heard well at 58 s with no shift, then missed at 65 s.
    fn missed_after_a_good_part() -> (Align, Timeline) {
        let mut align = Align::new("chrome.exe", "Song".into(), Duration::ZERO);
        let mut timeline = Timeline::default();
        timeline.set_anchor(Duration::ZERO, 0);
        let good = align.observe(reading_at(Some("1"), 0, 58), &mut timeline);
        assert_eq!(good, Ok(None));
        let missed = align.observe(AlignOutcome::NoMatch(secs(65)), &mut timeline);
        assert!(missed.is_err());
        (align, timeline)
    }

    #[test]
    fn the_first_reading_after_a_scene_is_shown_but_not_saved() {
        let (mut align, mut timeline) = missed_after_a_good_part();
        let first = align.observe(reading_at(Some("1"), -20_000, 85), &mut timeline);
        assert!(first.is_err());
        assert_eq!(timeline.shown_shift_at(secs(84)), Some(0));
        assert_eq!(timeline.shown_shift_at(secs(85)), Some(-20_000));
        assert_eq!(timeline.shift_at(secs(85)), Some(0));
        let saved = serde_json::to_string(&timeline).unwrap();
        assert!(!saved.contains("20000"), "{saved}");
        // a busy Shazam or a run of misses does not take it away
        let _ = align.observe(AlignOutcome::RateLimited(None), &mut timeline);
        let _ = align.observe(AlignOutcome::NoMatch(secs(125)), &mut timeline);
        assert_eq!(timeline.shown_shift_at(secs(130)), Some(-20_000));
        // the second one replaces it for good
        assert_eq!(
            align.observe(reading_at(Some("1"), -20_100, 135), &mut timeline),
            Ok(Some(-20_100))
        );
        assert_eq!(timeline.shown_shift_at(secs(140)), Some(-20_100));
        assert_eq!(timeline.shift_at(secs(140)), Some(-20_100));
    }

    #[test]
    fn a_reading_that_cannot_be_an_inserted_scene_waits_for_a_second_one() {
        // 85 s + the 8 s clip is 35 s after the last good part, so no scene can be longer
        for (recording, shift) in [("2", -20_000), ("1", -35_001), ("1", -2_999), ("1", 20_000)] {
            let (mut align, mut timeline) = missed_after_a_good_part();
            let first = align.observe(reading_at(Some(recording), shift, 85), &mut timeline);
            assert!(first.is_err());
            assert_eq!(timeline.shown_shift_at(secs(90)), Some(0), "{shift}");
        }
        for shift in [-35_000, -3_000] {
            let (mut align, mut timeline) = missed_after_a_good_part();
            let _ = align.observe(reading_at(Some("1"), shift, 85), &mut timeline);
            assert_eq!(timeline.shown_shift_at(secs(90)), Some(shift));
        }
    }

    #[test]
    fn a_jump_with_nothing_missed_waits_for_a_second_reading() {
        let mut align = Align::new("chrome.exe", "Song".into(), Duration::ZERO);
        let mut timeline = Timeline::default();
        timeline.set_anchor(Duration::ZERO, 0);
        let _ = align.observe(reading_at(Some("1"), 0, 58), &mut timeline);
        let _ = align.observe(reading_at(Some("1"), -20_000, 85), &mut timeline);
        assert_eq!(timeline.shown_shift_at(secs(90)), Some(0));
    }

    #[test]
    fn a_pause_or_seek_during_a_scene_still_lets_one_reading_fix_the_lyrics() {
        let (mut align, mut timeline) = missed_after_a_good_part();
        align.reset_after_jump(1);
        assert!(align.hides(secs(70)));
        let _ = align.observe(reading_at(Some("1"), -20_000, 85), &mut timeline);
        assert_eq!(timeline.shown_shift_at(secs(90)), Some(-20_000));

        // back before the missed part: nothing was missed on the way there
        let (mut align, mut timeline) = missed_after_a_good_part();
        align.reset_after_jump(1);
        let _ = align.observe(reading_at(Some("1"), -5_000, 62), &mut timeline);
        assert_eq!(timeline.shown_shift_at(secs(64)), Some(0));
    }

    #[test]
    fn the_first_miss_in_a_known_song_hides_the_lyrics_for_one_more_try() {
        let (mut align, mut timeline) = missed_after_a_good_part();
        assert!(!align.hides(secs(64)));
        assert!(align.hides(secs(65)));
        assert!(align.hides(secs(84)));
        // by then another answer should have come; without one, better wrong lyrics than none
        assert!(!align.hides(secs(85)));
        let _ = align.observe(AlignOutcome::NoMatch(secs(75)), &mut timeline);
        assert!(align.hides(secs(94)));
        // hearing the song again, confirmed or not, brings the lyrics back
        let _ = align.observe(reading_at(Some("1"), -20_000, 85), &mut timeline);
        assert!(!align.hides(secs(94)));

        let (mut align, _) = missed_after_a_good_part();
        align.pause();
        assert!(!align.hides(secs(70)));
    }

    #[test]
    fn a_song_not_heard_yet_is_not_hidden_by_one_miss() {
        let mut align = Align::new("chrome.exe", "Song".into(), Duration::ZERO);
        let mut timeline = Timeline::default();
        timeline.set_anchor(Duration::ZERO, 0);
        let _ = align.observe(AlignOutcome::NoMatch(secs(65)), &mut timeline);
        assert!(!align.hides(secs(66)));
    }

    #[test]
    fn hearing_the_old_shift_again_drops_the_unconfirmed_one() {
        let (mut align, mut timeline) = missed_after_a_good_part();
        let _ = align.observe(reading_at(Some("1"), -20_000, 85), &mut timeline);
        assert_eq!(
            align.observe(reading_at(Some("1"), 0, 95), &mut timeline),
            Ok(None)
        );
        assert_eq!(timeline.shown_shift_at(secs(100)), Some(0));
    }

    #[test]
    fn a_rate_limit_is_waited_out_and_does_not_end_the_round() {
        let mut align = Align::new("chrome.exe", "Song".into(), Duration::ZERO);
        let mut timeline = Timeline::default();
        for wait in [5, 10, 20, 40, 80, 120, 120] {
            assert!(
                align
                    .observe(AlignOutcome::RateLimited(None), &mut timeline)
                    .is_err()
            );
            let left = align.next_try.saturating_duration_since(Instant::now());
            assert!(left > secs(wait - 1) && left <= secs(wait), "{left:?}");
        }
        assert_eq!(align.failures, 0);
        assert!(!align.interactive);
        // a seek must not cut the wait short
        align.reset_after_jump(1);
        assert!(align.next_try > Instant::now() + secs(100));
        // any other answer means the limit is over
        let _ = align.observe(AlignOutcome::NoMatch(secs(5)), &mut timeline);
        let _ = align.observe(AlignOutcome::RateLimited(None), &mut timeline);
        assert!(align.next_try <= Instant::now() + secs(5));
    }

    #[test]
    fn the_wait_shazam_asks_for_is_used() {
        let mut align = Align::new("chrome.exe", "Song".into(), Duration::ZERO);
        let asked = AlignOutcome::RateLimited(Some(secs(30)));
        assert!(align.observe(asked, &mut Timeline::default()).is_err());
        let left = align.next_try.saturating_duration_since(Instant::now());
        assert!(left > secs(29) && left <= secs(30), "{left:?}");
    }

    #[test]
    fn service_errors_do_not_make_a_gap() {
        let mut align = Align::new("chrome.exe", "Song".into(), Duration::ZERO);
        let mut timeline = Timeline::default();
        timeline.set_anchor(Duration::ZERO, 0);
        assert!(
            align
                .observe(AlignOutcome::NoMatch(secs(65)), &mut timeline)
                .is_err()
        );
        assert!(
            align
                .observe(AlignOutcome::Failed("offline".into()), &mut timeline)
                .is_err()
        );
        assert!(
            align
                .observe(AlignOutcome::NoMatch(secs(85)), &mut timeline)
                .is_err()
        );
        assert!(align.gap.is_none());
    }

    #[test]
    fn lyrics_move_back_by_the_lead_in_of_the_video() {
        // clip began 40 s into the video, 12.5 s into the song: lyrics must be read 27.5 s earlier
        let shift = shift_from(
            &found("Có hẹn với thanh xuân", 12.5),
            "co hen voi thanh xuan",
            secs(40),
        );
        assert_eq!(shift, Ok(-27_500));
    }

    #[test]
    fn a_featuring_tag_written_differently_is_still_the_same_song() {
        let shift = shift_from(
            &found("chờ chút... (feat. CONGB)", 12.5),
            "chờ chút... (cùng với CONGB)",
            secs(40),
        );
        assert_eq!(shift, Ok(-27_500));
        // only a tag on one side
        assert!(shift_from(&found("Song [Remix]", 1.0), "Song", secs(5)).is_ok());
        // a name that is nothing but a tag is not reduced to nothing
        assert!(shift_from(&found("(Intro)", 1.0), "(Outro)", secs(5)).is_err());
    }

    #[test]
    fn a_remix_and_the_original_do_not_share_a_shift() {
        let cases = [
            ("Die For You (Remix)", "Die For You"),
            ("Song", "Song [Remix]"),
        ];
        for (video, heard) in cases {
            for name in [Some(heard), None] {
                let shift = shift_for(&found(heard, 1.0), name, video, secs(5));
                assert!(shift.is_err(), "{video} / {heard} / {name:?}");
            }
        }
        let remix = shift_for(
            &found("She Neva Knows (CM1X Remix)", 1.0),
            Some("She Neva Knows"),
            "She Neva Knows (CM1X REMIX)",
            secs(5),
        );
        assert!(remix.is_ok());
    }

    #[test]
    fn another_song_is_not_used() {
        let shift = shift_from(
            &found("Other Song", 12.5),
            "co hen voi thanh xuan",
            secs(40),
        );
        assert!(shift.is_err());
    }

    #[test]
    fn an_absurd_gap_is_not_used() {
        let shift = shift_from(&found("Song", 1.0), "Song", secs(900));
        assert!(shift.is_err());
    }

    #[test]
    fn a_pause_or_seek_counts_as_a_jump_but_normal_progress_does_not() {
        let track = |pos: u64, status: &'static str| smtc::Track {
            app: "a".into(),
            title: "t".into(),
            artist: "x".into(),
            album: String::new(),
            duration: secs(200),
            position: secs(pos),
            age: Some(Duration::ZERO),
            status,
        };
        let mut clock = Clock::new(&track(10, "playing"));
        clock.sync(&track(10, "playing"));
        assert_eq!(clock.jumps, 0);
        clock.base_at -= secs(1);
        clock.sync(&track(11, "playing"));
        assert_eq!(clock.jumps, 0);
        clock.sync(&track(11, "paused"));
        assert_eq!(clock.jumps, 1);
        clock.sync(&track(11, "playing"));
        assert_eq!(clock.jumps, 2);
        // a seek while playing
        clock.sync(&track(90, "playing"));
        assert_eq!(clock.jumps, 3);
    }

    #[test]
    fn total_adds_the_global_hand_and_measured_shifts() {
        let t = Timing {
            global_ms: 100,
            manual_ms: 300,
            auto_ms: Some(-5_100),
        };
        assert_eq!(t.total(), -4_700);
        let t = Timing { auto_ms: None, ..t };
        assert_eq!(t.total(), 400);
    }

    #[test]
    fn nudges_add_up_and_stop_at_a_minute() {
        let mut t = Timing::default();
        t.nudge(500);
        t.nudge(500);
        t.nudge(-100);
        assert_eq!(t.manual_ms, 900);
        t.nudge(i64::MAX);
        assert_eq!(t.manual_ms, MAX_MANUAL_MS);
        t.set_manual(i64::MIN);
        assert_eq!(t.manual_ms, -MAX_MANUAL_MS);
        t.set_manual(0);
        assert_eq!(t.manual_ms, 0);
    }

    #[test]
    fn reset_drops_only_the_hand_shift() {
        let mut t = Timing {
            global_ms: 100,
            manual_ms: 1_500,
            auto_ms: Some(-2_000),
        };
        t.apply(Command::ResetManual);
        assert_eq!(t.manual_ms, 0);
        assert_eq!((t.global_ms, t.auto_ms), (100, Some(-2_000)));
    }

    #[test]
    fn a_nudge_does_not_touch_the_measured_shift() {
        let mut t = Timing {
            auto_ms: Some(-5_100),
            ..Timing::default()
        };
        t.nudge(500);
        assert_eq!(t.auto_ms, Some(-5_100));
        assert_eq!(t.total(), -4_600);
    }

    #[test]
    fn timing_status_says_what_was_set_by_hand_and_what_was_measured() {
        let t = Timing {
            global_ms: 0,
            manual_ms: 500,
            auto_ms: Some(-5_100),
        };
        assert_eq!(
            describe_timing(&t),
            "timing -4.6 s (hand +0.5 s, measured -5.1 s)"
        );
        let t = Timing { auto_ms: None, ..t };
        assert_eq!(describe_timing(&t), "timing +0.5 s");
    }

    #[test]
    fn late_duration_counts_as_a_new_track() {
        let key = |d| TrackKey {
            app: "a".into(),
            title: "t".into(),
            artist: "x".into(),
            duration: secs(d),
        };
        assert!(key(849) != key(284));
        assert!(key(284) == key(285));
    }

    #[test]
    fn one_answer_never_names_a_song_even_if_its_shift_was_saved_before() {
        let mut align = Align::naming("chrome.exe", Duration::ZERO);
        let mut timeline = Timeline::default();
        timeline.set_anchor(Duration::ZERO, -1200);
        assert!(
            align
                .observe(reading(Some("1"), -1200), &mut timeline)
                .is_err()
        );
        assert_eq!(align.heard, None);
    }

    #[test]
    fn two_agreeing_answers_name_the_song_and_give_its_shift() {
        let mut align = Align::naming("chrome.exe", Duration::ZERO);
        let mut timeline = Timeline::default();
        assert!(
            align
                .observe(reading(Some("1"), -1200), &mut timeline)
                .is_err()
        );
        assert_eq!(
            align.observe(reading(Some("1"), -1100), &mut timeline),
            Ok(Some(-1100))
        );
        assert_eq!(align.heard, Some(("Song".into(), "x".into())));
        assert_eq!(align.track_name.as_deref(), Some("Song"));
        assert_eq!(align.failures, 0);
    }

    #[test]
    fn a_song_is_not_named_after_four_answers_that_disagree() {
        let mut align = Align::naming("chrome.exe", Duration::ZERO);
        let mut timeline = Timeline::default();
        for id in ["1", "2", "3", "4"] {
            assert!(align.observe(reading(Some(id), 0), &mut timeline).is_err());
        }
        assert_eq!(align.failures, ALIGN_ATTEMPTS);
    }

    #[test]
    fn view_says_listening_while_the_sound_is_used_to_find_lyrics() {
        let v = timing_view(
            Some(&song("Chrome")),
            None,
            true,
            true,
            &Timing::default(),
            hidden(&Arc::default()),
        );
        assert_eq!(v.state, TimingState::Listening);
    }
}
