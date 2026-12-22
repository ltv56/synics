//! Hand-set timing corrections, read from `%APPDATA%\synics\offsets.json`.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::config;
use crate::lrclib::fold;

// players round the same video's length differently from one report to the next
const DURATION_SLACK_SECS: u64 = 2;

/// Positive values show lyrics earlier.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Offsets {
    global_ms: i64,
    songs: Vec<Song>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Song {
    artist: String,
    title: String,
    duration_secs: u64,
    offset_ms: i64,
}

impl Offsets {
    fn path() -> Option<PathBuf> {
        config::dir().map(|dir| dir.join("offsets.json"))
    }

    pub fn load() -> Self {
        Self::path().map_or_else(Self::default, |p| Self::load_from(&p))
    }

    fn load_from(path: &Path) -> Self {
        match fs::read_to_string(path) {
            Ok(raw) => Self::parse(&raw),
            Err(_) => Self::default(),
        }
    }

    fn parse(raw: &str) -> Self {
        // some editors save a byte order mark
        serde_json::from_str(raw.trim_start_matches('\u{feff}')).unwrap_or_else(|e| {
            eprintln!("offsets.json ignored: {e}");
            Self::default()
        })
    }

    #[cfg(test)]
    pub fn shift_ms(&self, artist: &str, title: &str, duration: Duration) -> i64 {
        self.global_ms
            .saturating_add(self.song_ms(artist, title, duration))
    }

    pub fn global_ms(&self) -> i64 {
        self.global_ms
    }

    /// The part of the shift that belongs to this song alone.
    pub fn song_ms(&self, artist: &str, title: &str, duration: Duration) -> i64 {
        find_song(&self.songs, artist, title, duration).map_or(0, |s| s.offset_ms)
    }

    /// Whether the file has an entry for this very song (not only the global shift).
    #[cfg(test)]
    pub fn has_song(&self, artist: &str, title: &str, duration: Duration) -> bool {
        find_song(&self.songs, artist, title, duration).is_some()
    }

    /// Saves this song's own shift (0 drops the entry), keeping the rest of the file.
    /// Returns false, leaving the file as it was, if it could not be written.
    pub fn put_song(artist: &str, title: &str, duration: Duration, offset_ms: i64) -> bool {
        Self::path().is_some_and(|p| Self::put_song_to(&p, artist, title, duration, offset_ms))
    }

    fn put_song_to(
        path: &Path,
        artist: &str,
        title: &str,
        duration: Duration,
        offset_ms: i64,
    ) -> bool {
        // read again so an edit made by hand meanwhile is kept
        let Some(mut all) = read_json::<Self>(path) else {
            return false;
        };
        upsert(&mut all.songs, artist, title, duration, offset_ms);
        write_json(path, &all)
    }
}

// None when the file exists but cannot be understood
fn read_json<T: Default + DeserializeOwned>(path: &Path) -> Option<T> {
    let raw = match fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(T::default()),
        Err(_) => return None,
    };
    serde_json::from_str(raw.trim_start_matches('\u{feff}')).ok()
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> bool {
    let Ok(json) = serde_json::to_string_pretty(value) else {
        return false;
    };
    if let Some(dir) = path.parent()
        && fs::create_dir_all(dir).is_err()
    {
        return false;
    }
    // write beside it, then swap, so a crash never leaves half a file
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, json).is_ok() && fs::rename(&tmp, path).is_ok()
}

/// Replaces the entry for this video, if any. A zero shift leaves no entry.
fn upsert(songs: &mut Vec<Song>, artist: &str, title: &str, duration: Duration, offset_ms: i64) {
    let (fa, ft) = (fold(artist), fold(title));
    songs.retain(|s| {
        !(s.duration_secs.abs_diff(duration.as_secs()) <= DURATION_SLACK_SECS
            && fold(&s.artist) == fa
            && fold(&s.title) == ft)
    });
    if offset_ms != 0 {
        songs.push(Song {
            artist: artist.into(),
            title: title.into(),
            duration_secs: duration.as_secs(),
            offset_ms,
        });
    }
}

fn find_song<'a>(
    songs: &'a [Song],
    artist: &str,
    title: &str,
    duration: Duration,
) -> Option<&'a Song> {
    let (artist, title) = (fold(artist), fold(title));
    songs
        .iter()
        .find(|s| matches_song(s, &artist, &title, duration))
}

fn matches_song(song: &Song, artist: &str, title: &str, duration: Duration) -> bool {
    song.duration_secs.abs_diff(duration.as_secs()) <= DURATION_SLACK_SECS
        && fold(&song.artist) == artist
        && fold(&song.title) == title
}

// checked ranges this close are one: playback is only looked at every so often
const CHECKED_JOIN_MS: u64 = 1000;
// a smaller step back is a correction, not a scene put into the video
pub const MIN_INSERT_MS: u64 = 3000;

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Timeline {
    anchors: Vec<Anchor>,
    gaps: Vec<Span>,
    checked: Vec<Span>,
    /// One reading after a scene, shown until a second one settles it. Never saved.
    #[serde(skip)]
    trial: Option<Anchor>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct Anchor {
    start_ms: u64,
    offset_ms: i64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct Span {
    from_ms: u64,
    until_ms: u64,
}

fn millis(pos: Duration) -> u64 {
    u64::try_from(pos.as_millis()).unwrap_or(u64::MAX)
}

impl Span {
    fn contains(self, pos: Duration) -> bool {
        (self.from_ms..self.until_ms).contains(&millis(pos))
    }
}

impl Timeline {
    fn legacy(offset_ms: i64) -> Self {
        let mut timeline = Self::default();
        timeline.set_anchor(Duration::ZERO, offset_ms);
        timeline
    }

    fn anchor_at(&self, pos: Duration) -> Option<&Anchor> {
        let index = self.anchors.partition_point(|a| a.start_ms <= millis(pos));
        index.checked_sub(1).map(|i| &self.anchors[i])
    }

    pub fn shift_at(&self, pos: Duration) -> Option<i64> {
        self.anchor_at(pos).map(|a| a.offset_ms)
    }

    /// The shift to show lyrics with: like `shift_at`, but an unconfirmed one counts too.
    pub fn shown_shift_at(&self, pos: Duration) -> Option<i64> {
        self.trial_at(pos)
            .map(|a| a.offset_ms)
            .or_else(|| self.shift_at(pos))
    }

    fn trial_at(&self, pos: Duration) -> Option<Anchor> {
        // a confirmed anchor further on knows better there
        self.trial.filter(|t| {
            let confirmed = self.anchor_at(pos).map_or(0, |a| a.start_ms);
            t.start_ms <= millis(pos) && confirmed <= t.start_ms
        })
    }

    pub fn try_shift(&mut self, pos: Duration, offset_ms: i64) {
        // two single readings are equally good, so the first one stays
        self.trial.get_or_insert(Anchor {
            start_ms: millis(pos),
            offset_ms,
        });
    }

    /// The confirmed shift was heard at `pos`, so an unconfirmed one there was wrong.
    pub fn drop_trial_at(&mut self, pos: Duration) {
        if self.trial_at(pos).is_some() {
            self.trial = None;
        }
    }

    pub fn segment_start(&self, pos: Duration) -> Option<Duration> {
        self.anchor_at(pos)
            .map(|a| Duration::from_millis(a.start_ms))
    }

    pub fn set_anchor(&mut self, pos: Duration, offset_ms: i64) {
        self.trial = None;
        let start_ms = millis(pos);
        let anchor = Anchor {
            start_ms,
            offset_ms,
        };
        match self.anchors.binary_search_by_key(&start_ms, |a| a.start_ms) {
            Ok(i) => self.anchors[i] = anchor,
            Err(i) => self.anchors.insert(i, anchor),
        }
    }

    pub fn in_gap(&self, pos: Duration) -> bool {
        self.gaps.iter().any(|span| span.contains(pos)) || self.in_insert(pos)
    }

    // worked out from the anchors each time, so it follows an anchor learned earlier later on
    fn in_insert(&self, pos: Duration) -> bool {
        let next = self.anchors.partition_point(|a| a.start_ms <= millis(pos));
        let (Some(now), Some(next)) = (self.anchor_at(pos), self.anchors.get(next)) else {
            return false;
        };
        let added = u64::try_from(now.offset_ms.saturating_sub(next.offset_ms)).unwrap_or(0);
        added >= MIN_INSERT_MS && millis(pos) >= next.start_ms.saturating_sub(added)
    }

    pub fn is_checked(&self, pos: Duration) -> bool {
        self.checked.iter().any(|span| span.contains(pos))
    }

    pub fn mark_gap(&mut self, from: Duration, until: Duration) {
        Self::extend(&mut self.gaps, from, until, 0);
    }

    pub fn mark_checked(&mut self, from: Duration, until: Duration) {
        Self::extend(&mut self.checked, from, until, CHECKED_JOIN_MS);
    }

    fn extend(spans: &mut Vec<Span>, from: Duration, until: Duration, join_ms: u64) {
        let (from_ms, until_ms) = (millis(from), millis(until));
        if from_ms >= until_ms {
            return;
        }
        let mut merged = Span { from_ms, until_ms };
        spans.retain(|span| {
            if span.until_ms.saturating_add(join_ms) < merged.from_ms
                || span.from_ms > merged.until_ms.saturating_add(join_ms)
            {
                return true;
            }
            merged.from_ms = merged.from_ms.min(span.from_ms);
            merged.until_ms = merged.until_ms.max(span.until_ms);
            false
        });
        spans.push(merged);
    }
}

/// Corrections measured from the sound, kept in `%APPDATA%\synics\auto-offsets.json`.
/// Positive values show lyrics earlier, same as the hand file.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AutoOffsets {
    songs: Vec<AutoSong>,
}

#[derive(Debug, Serialize, Deserialize)]
struct AutoSong {
    #[serde(flatten)]
    song: Song,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    timeline: Option<Timeline>,
}

impl AutoOffsets {
    fn path() -> Option<PathBuf> {
        config::dir().map(|dir| dir.join("auto-offsets.json"))
    }

    pub fn load() -> Self {
        Self::path().map_or_else(Self::default, |p| Self::load_from(&p))
    }

    fn load_from(path: &Path) -> Self {
        read_json(path).unwrap_or_default()
    }

    pub fn timeline(&self, artist: &str, title: &str, duration: Duration) -> Timeline {
        let (artist, title) = (fold(artist), fold(title));
        self.songs
            .iter()
            .find(|entry| matches_song(&entry.song, &artist, &title, duration))
            .map_or_else(Timeline::default, |entry| {
                entry
                    .timeline
                    .clone()
                    .unwrap_or_else(|| Timeline::legacy(entry.song.offset_ms))
            })
    }

    /// Saves one result. Returns false, leaving the file as it was, if it could not be written.
    pub fn put(artist: &str, title: &str, duration: Duration, timeline: &Timeline) -> bool {
        Self::path().is_some_and(|p| Self::put_to(&p, artist, title, duration, timeline))
    }

    fn put_to(
        path: &Path,
        artist: &str,
        title: &str,
        duration: Duration,
        timeline: &Timeline,
    ) -> bool {
        // read again so a result saved meanwhile is kept; a file we cannot read is not ours to replace
        let Some(mut all) = read_json::<Self>(path) else {
            return false;
        };
        let Some(first) = timeline.anchors.first() else {
            return false;
        };
        let (fa, ft) = (fold(artist), fold(title));
        all.songs
            .retain(|entry| !matches_song(&entry.song, &fa, &ft, duration));
        all.songs.push(AutoSong {
            song: Song {
                artist: artist.into(),
                title: title.into(),
                duration_secs: duration.as_secs(),
                offset_ms: first.offset_ms,
            },
            timeline: Some(timeline.clone()),
        });
        write_json(path, &all)
    }
}

// a bigger gap means a wrong match or a seek, not a lead-in
const MAX_LEAD_MS: i64 = 90_000;

/// How far the video runs ahead of the song, in ms: the video position where the clip began,
/// minus where Shazam says that spot is in the song.
pub fn lead_from(video_pos: Duration, song_offset: f64) -> Option<i64> {
    if !song_offset.is_finite() || song_offset < 0.0 {
        return None;
    }
    let lead = video_pos.as_millis() as i64 - (song_offset * 1000.0).round() as i64;
    (lead.abs() <= MAX_LEAD_MS).then_some(lead)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = r#"{
        "global_ms": 100,
        "songs": [
            {"artist": "Đạt G", "title": "Thêm Bao Nhiêu Lâu", "duration_secs": 312, "offset_ms": -2000}
        ]
    }"#;

    fn shift(artist: &str, title: &str, secs: u64) -> i64 {
        Offsets::parse(FILE).shift_ms(artist, title, Duration::from_secs(secs))
    }

    #[test]
    fn adds_the_song_offset_to_the_global_one() {
        assert_eq!(shift("Đạt G", "Thêm Bao Nhiêu Lâu", 312), -1900);
        assert_eq!(shift("Someone", "Else", 312), 100);
    }

    #[test]
    fn song_is_found_without_case_or_accents_and_with_a_near_duration() {
        assert_eq!(shift("dat g", "THEM BAO NHIEU LAU", 313), -1900);
    }

    #[test]
    fn another_length_of_the_same_song_keeps_its_own_timing() {
        assert_eq!(shift("Đạt G", "Thêm Bao Nhiêu Lâu", 302), 100);
    }

    #[test]
    fn byte_order_mark_is_accepted() {
        let offsets = Offsets::parse("\u{feff}{\"global_ms\": 5}");
        assert_eq!(offsets.shift_ms("a", "t", Duration::ZERO), 5);
    }

    #[test]
    fn lead_is_video_position_minus_song_position() {
        // the clip began 40 s into the video and 12.5 s into the song: 27.5 s of lead-in
        assert_eq!(lead_from(Duration::from_secs(40), 12.5), Some(27_500));
        assert_eq!(lead_from(Duration::from_secs(12), 12.0), Some(0));
    }

    #[test]
    fn video_cut_inside_the_song_gives_a_negative_lead() {
        assert_eq!(lead_from(Duration::from_secs(5), 20.0), Some(-15_000));
    }

    #[test]
    fn absurd_leads_and_offsets_are_refused() {
        assert_eq!(lead_from(Duration::from_secs(500), 1.0), None);
        assert_eq!(lead_from(Duration::from_secs(1), 200.0), None);
        assert_eq!(lead_from(Duration::from_secs(10), f64::NAN), None);
        assert_eq!(lead_from(Duration::from_secs(10), f64::INFINITY), None);
        assert_eq!(lead_from(Duration::from_secs(10), -1.0), None);
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("synics-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir.join("auto-offsets.json")
    }

    #[test]
    fn auto_offset_is_stored_and_found_again() {
        let path = scratch("store");
        let secs = Duration::from_secs(268);
        fs::write(&path, r#"{"songs":[{"artist":"Đạt G","title":"Thêm","duration_secs":268,"offset_ms":-27500}]}"#).unwrap();
        let mut timeline = AutoOffsets::load_from(&path).timeline("a", "t", secs);
        assert_eq!(timeline.shift_at(Duration::ZERO), None);
        timeline = AutoOffsets::load_from(&path).timeline("dat g", "THEM", secs);
        assert_eq!(timeline.shift_at(Duration::ZERO), Some(-27_500));
        assert!(!timeline.is_checked(Duration::ZERO));
        timeline.set_anchor(Duration::from_secs(90), -47_500);
        timeline.mark_gap(Duration::from_secs(65), Duration::from_secs(75));
        timeline.mark_checked(Duration::from_secs(60), Duration::from_secs(95));
        assert!(AutoOffsets::put_to(&path, "Đạt G", "Thêm", secs, &timeline));
        let loaded = AutoOffsets::load_from(&path);
        let timeline = loaded.timeline("dat g", "THEM", Duration::from_secs(269));
        assert_eq!(timeline.shift_at(Duration::from_secs(89)), Some(-27_500));
        assert_eq!(timeline.shift_at(Duration::from_secs(90)), Some(-47_500));
        assert!(timeline.in_gap(Duration::from_secs(70)));
        assert!(timeline.is_checked(Duration::from_secs(93)));
        assert!(!timeline.is_checked(Duration::from_secs(96)));
        let other = loaded.timeline("dat g", "THEM", Duration::from_secs(300));
        assert_eq!(other.shift_at(Duration::ZERO), None);
    }

    #[test]
    fn a_later_start_of_the_song_means_an_inserted_scene_just_before_it() {
        let ms = Duration::from_millis;
        let mut timeline = Timeline::legacy(355);
        timeline.set_anchor(ms(171_341), -27_000);
        // 27.355 s more lead: the video paused the song for that long
        assert!(!timeline.in_gap(ms(143_000)));
        assert!(timeline.in_gap(ms(144_000)));
        assert!(timeline.in_gap(ms(171_000)));
        assert!(!timeline.in_gap(ms(171_341)));
        // learning the same shift earlier moves the hidden part with it
        timeline.set_anchor(ms(160_000), -27_000);
        assert!(timeline.in_gap(ms(133_000)));
        assert!(!timeline.in_gap(ms(165_000)));
    }

    #[test]
    fn a_small_correction_or_a_cut_hides_nothing() {
        let ms = Duration::from_millis;
        let mut timeline = Timeline::legacy(0);
        timeline.set_anchor(ms(60_000), -2_000);
        timeline.set_anchor(ms(120_000), 10_000);
        assert!(!timeline.in_gap(ms(59_000)));
        assert!(!timeline.in_gap(ms(119_000)));
    }

    #[test]
    fn checks_a_poll_apart_leave_no_hole_to_listen_in() {
        let ms = Duration::from_millis;
        let mut timeline = Timeline::default();
        timeline.mark_checked(ms(107_801), ms(196_171));
        timeline.mark_checked(ms(196_236), ms(204_274));
        assert!(timeline.is_checked(ms(196_200)));
        timeline.mark_checked(ms(210_000), ms(218_000));
        assert!(!timeline.is_checked(ms(207_000)));
    }

    #[test]
    fn a_new_result_for_the_same_video_replaces_the_old_one_and_keeps_the_others() {
        let path = scratch("replace");
        let secs = Duration::from_secs(200);
        assert!(AutoOffsets::put_to(
            &path,
            "a",
            "one",
            secs,
            &Timeline::legacy(1000)
        ));
        assert!(AutoOffsets::put_to(
            &path,
            "a",
            "two",
            secs,
            &Timeline::legacy(2000)
        ));
        assert!(AutoOffsets::put_to(
            &path,
            "a",
            "one",
            secs,
            &Timeline::legacy(3000)
        ));
        let loaded = AutoOffsets::load_from(&path);
        assert_eq!(loaded.timeline("a", "one", secs).shift_at(secs), Some(3000));
        assert_eq!(loaded.timeline("a", "two", secs).shift_at(secs), Some(2000));
    }

    #[test]
    fn a_broken_file_is_not_overwritten() {
        let path = scratch("broken");
        fs::write(&path, "{ not json").unwrap();
        assert_eq!(
            AutoOffsets::load_from(&path)
                .timeline("a", "t", Duration::ZERO)
                .shift_at(Duration::ZERO),
            None
        );
        assert!(!AutoOffsets::put_to(
            &path,
            "a",
            "t",
            Duration::ZERO,
            &Timeline::legacy(5)
        ));
        assert_eq!(fs::read_to_string(&path).unwrap(), "{ not json");
    }

    #[test]
    fn a_hand_entry_for_the_song_is_told_apart_from_the_global_shift() {
        let offsets = Offsets::parse(FILE);
        assert!(offsets.has_song("Đạt G", "Thêm Bao Nhiêu Lâu", Duration::from_secs(312)));
        assert!(!offsets.has_song("Someone", "Else", Duration::from_secs(312)));
    }

    fn hand_scratch(name: &str) -> std::path::PathBuf {
        scratch(name).with_file_name("offsets.json")
    }

    #[test]
    fn a_hand_nudge_is_stored_and_found_again_next_to_the_global_shift() {
        let path = hand_scratch("hand-store");
        fs::write(&path, FILE).unwrap();
        let secs = Duration::from_secs(200);
        assert!(Offsets::put_song_to(&path, "Ai đó", "Bài", secs, 1500));
        let loaded = Offsets::load_from(&path);
        assert_eq!(loaded.shift_ms("ai do", "BAI", secs), 1600);
        // the entries and the global shift already in the file stay
        assert_eq!(
            loaded.shift_ms("Đạt G", "Thêm Bao Nhiêu Lâu", Duration::from_secs(312)),
            -1900
        );
    }

    #[test]
    fn a_hand_nudge_replaces_the_old_one_for_the_same_video() {
        let path = hand_scratch("hand-replace");
        let secs = Duration::from_secs(200);
        assert!(Offsets::put_song_to(&path, "a", "t", secs, 500));
        assert!(Offsets::put_song_to(
            &path,
            "A",
            "T",
            Duration::from_secs(201),
            900
        ));
        let loaded = Offsets::load_from(&path);
        assert_eq!(loaded.songs.len(), 1);
        assert_eq!(loaded.song_ms("a", "t", secs), 900);
    }

    #[test]
    fn a_zero_nudge_removes_the_entry() {
        let path = hand_scratch("hand-zero");
        let secs = Duration::from_secs(200);
        assert!(Offsets::put_song_to(&path, "a", "t", secs, 500));
        assert!(Offsets::put_song_to(&path, "a", "t", secs, 0));
        let loaded = Offsets::load_from(&path);
        assert!(!loaded.has_song("a", "t", secs));
    }

    #[test]
    fn a_hand_file_that_cannot_be_read_is_not_overwritten() {
        let path = hand_scratch("hand-broken");
        fs::write(&path, "{ not json").unwrap();
        assert!(!Offsets::put_song_to(&path, "a", "t", Duration::ZERO, 5));
        assert_eq!(fs::read_to_string(&path).unwrap(), "{ not json");
    }

    #[test]
    fn song_part_of_the_hand_shift_leaves_out_the_global_one() {
        let offsets = Offsets::parse(FILE);
        let secs = Duration::from_secs(312);
        assert_eq!(offsets.song_ms("Đạt G", "Thêm Bao Nhiêu Lâu", secs), -2000);
        assert_eq!(offsets.song_ms("Someone", "Else", secs), 0);
        assert_eq!(offsets.global_ms(), 100);
    }

    #[test]
    fn broken_file_means_no_offset() {
        let offsets = Offsets::parse("{ not json");
        assert_eq!(offsets.shift_ms("a", "t", Duration::ZERO), 0);
    }

    #[test]
    fn an_unconfirmed_shift_ends_where_a_confirmed_one_starts() {
        let at = Duration::from_secs;
        let mut timeline = Timeline::default();
        timeline.set_anchor(at(0), 0);
        timeline.set_anchor(at(200), -50_000);
        timeline.try_shift(at(100), -20_000);
        timeline.try_shift(at(110), -30_000);
        assert_eq!(timeline.shown_shift_at(at(99)), Some(0));
        assert_eq!(timeline.shown_shift_at(at(150)), Some(-20_000));
        assert_eq!(timeline.shown_shift_at(at(200)), Some(-50_000));
        // the old shift heard before it, or after the next anchor, says nothing about it
        timeline.drop_trial_at(at(99));
        timeline.drop_trial_at(at(200));
        assert_eq!(timeline.shown_shift_at(at(150)), Some(-20_000));
        timeline.drop_trial_at(at(150));
        assert_eq!(timeline.shown_shift_at(at(150)), Some(0));
    }
}
