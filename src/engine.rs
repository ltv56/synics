use std::sync::mpsc;
use std::thread::sleep;
use std::time::{Duration, Instant};

use crate::{lrc, lrclib, smtc};

const SMTC_POLL: Duration = Duration::from_millis(500);
const TICK: Duration = Duration::from_millis(100);
const SEEK_THRESHOLD: Duration = Duration::from_millis(1500);
const VIDEO_MAX_DURATION: Duration = Duration::from_secs(15 * 60);
const END_TAIL_GRACE: Duration = Duration::from_secs(45);
const MAX_SMTC_ERRORS: u32 = 3;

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
}

#[derive(Clone, PartialEq, Eq)]
struct TrackKey {
    app: String,
    title: String,
    artist: String,
}

struct Clock {
    base_pos: Duration,
    base_at: Instant,
    last_raw_pos: Duration,
    playing: bool,
}

impl Clock {
    fn new(track: &smtc::Track) -> Self {
        let playing = track.status == "playing";
        Self {
            base_pos: estimated_report(track),
            base_at: Instant::now(),
            last_raw_pos: track.position,
            playing,
        }
    }

    fn sync(&mut self, track: &smtc::Track) {
        let playing = track.status == "playing";
        let reported = estimated_report(track);
        let current = self.now();
        let drift = current.abs_diff(reported);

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

fn compute_display(
    key: Option<&TrackKey>,
    clock: Option<&Clock>,
    lyrics: Option<&[lrc::Line]>,
) -> DisplayState {
    let (Some(key), Some(clock), Some(lines)) = (key, clock, lyrics) else {
        return DisplayState::Hidden;
    };
    if !clock.playing || lines.is_empty() {
        return DisplayState::Hidden;
    }

    let pos = clock.now();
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

pub fn run<F>(mut on_event: F) -> windows::core::Result<()>
where
    F: FnMut(Event),
{
    let mut manager = smtc::manager()?;
    let (tx, rx) = mpsc::channel::<(TrackKey, lrclib::FetchOutcome)>();

    let mut current_key: Option<TrackKey> = None;
    let mut clock: Option<Clock> = None;
    let mut lyrics: Option<Vec<lrc::Line>> = None;
    let mut last_display = DisplayState::Hidden;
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
                                current_key = None;
                                clock = None;
                                lyrics = None;
                                on_event(Event::LyricsStatus("no active media".into()));
                            }
                        }
                        Some(track) => {
                            let key = TrackKey {
                                app: track.app.clone(),
                                title: track.title.clone(),
                                artist: track.artist.clone(),
                            };
                            if current_key.as_ref() != Some(&key) {
                                on_event(Event::TrackChanged {
                                    title: track.title.clone(),
                                    artist: track.artist.clone(),
                                });
                                current_key = Some(key.clone());
                                clock = Some(Clock::new(track));
                                lyrics = None;

                                if track.duration >= VIDEO_MAX_DURATION {
                                    on_event(Event::LyricsStatus(
                                        "skipped: video-length timeline".into(),
                                    ));
                                } else {
                                    let tx = tx.clone();
                                    let title = track.title.clone();
                                    let artist = track.artist.clone();
                                    let dur = track.duration;
                                    std::thread::spawn(move || {
                                        let client = lrclib::Client::new();
                                        let res = client.fetch(&title, &artist, dur);
                                        let _ = tx.send((key, res));
                                    });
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

        while let Ok((key, outcome)) = rx.try_recv() {
            if current_key.as_ref() != Some(&key) {
                continue;
            }
            match outcome {
                lrclib::FetchOutcome::Found(lines) => {
                    on_event(Event::LyricsStatus(format!(
                        "loaded {} timed lines",
                        lines.len()
                    )));
                    lyrics = Some(lines);
                }
                lrclib::FetchOutcome::NotFound => {
                    on_event(Event::LyricsStatus("no synced lyrics found".into()));
                }
                lrclib::FetchOutcome::NetworkError(err) => {
                    on_event(Event::LyricsStatus(format!("lyrics fetch failed: {err}")));
                }
            }
        }

        let display = compute_display(current_key.as_ref(), clock.as_ref(), lyrics.as_deref());
        if display != last_display {
            last_display = display.clone();
            on_event(Event::Display(display));
        }

        sleep(TICK);
    }
}
