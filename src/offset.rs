//! Hand-set timing corrections, read from `%APPDATA%\synics\offsets.json`.

use std::fs;
use std::time::Duration;

use serde::Deserialize;

use crate::config;
use crate::lrclib::fold;

// players round the same video's length differently from one report to the next
const DURATION_SLACK_SECS: u64 = 2;

/// Positive values show lyrics earlier.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Offsets {
    global_ms: i64,
    songs: Vec<Song>,
}

#[derive(Debug, Deserialize)]
struct Song {
    artist: String,
    title: String,
    duration_secs: u64,
    offset_ms: i64,
}

impl Offsets {
    pub fn load() -> Self {
        let raw = config::dir().and_then(|dir| fs::read_to_string(dir.join("offsets.json")).ok());
        raw.map_or_else(Self::default, |raw| Self::parse(&raw))
    }

    fn parse(raw: &str) -> Self {
        // some editors save a byte order mark
        serde_json::from_str(raw.trim_start_matches('\u{feff}')).unwrap_or_else(|e| {
            eprintln!("offsets.json ignored: {e}");
            Self::default()
        })
    }

    pub fn shift_ms(&self, artist: &str, title: &str, duration: Duration) -> i64 {
        let (artist, title) = (fold(artist), fold(title));
        let song = self.songs.iter().find(|s| {
            s.duration_secs.abs_diff(duration.as_secs()) <= DURATION_SLACK_SECS
                && fold(&s.artist) == artist
                && fold(&s.title) == title
        });
        self.global_ms
            .saturating_add(song.map_or(0, |s| s.offset_ms))
    }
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
    fn broken_file_means_no_offset() {
        let offsets = Offsets::parse("{ not json");
        assert_eq!(offsets.shift_ms("a", "t", Duration::ZERO), 0);
    }
}
