use std::time::{Duration, Instant};

use serde::Deserialize;
use unicode_normalization::UnicodeNormalization;

use crate::lrc::{self, Line};
use crate::title::{candidates, match_key};

const USER_AGENT: &str = "synics/0.1.0 (https://github.com/ltv56/synics)";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const FETCH_BUDGET: Duration = Duration::from_secs(10);
const MAX_DURATION_DIFF_SECS: f64 = 5.0;
// a music video can carry an intro, outro or talking on top of the song, never less of it
const MAX_EXTRA_VIDEO_SECS: f64 = 60.0;
// uploads of one song cut or stamp the first line a little differently
const SAME_START: Duration = Duration::from_secs(1);

/// The lyric record that was chosen.
#[derive(Debug)]
pub struct Lyrics {
    pub lines: Vec<Line>,
    pub track_name: String,
}

#[derive(Debug)]
pub enum FetchOutcome {
    Found(Lyrics),
    NotFound,
    NetworkError(String),
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LrcRecord {
    #[serde(default)]
    track_name: String,
    #[serde(default)]
    artist_name: String,
    duration: Option<f64>,
    #[serde(default)]
    instrumental: bool,
    synced_lyrics: Option<String>,
}

enum Lookup {
    Get,
    Search,
    Query,
}

pub struct Client {
    agent: ureq::Agent,
}

impl Client {
    pub fn new() -> Self {
        let tls = ureq::tls::TlsConfig::builder()
            .provider(ureq::tls::TlsProvider::NativeTls)
            .root_certs(ureq::tls::RootCerts::PlatformVerifier)
            .build();
        let config = ureq::Agent::config_builder()
            .tls_config(tls)
            .timeout_global(Some(REQUEST_TIMEOUT))
            .http_status_as_error(false)
            .build();
        Self {
            agent: config.into(),
        }
    }

    pub fn fetch(&self, title: &str, artist: &str, duration: Duration) -> FetchOutcome {
        if title.trim().is_empty() {
            return FetchOutcome::NotFound;
        }

        let pairs = candidates(title, artist);
        let deadline = Instant::now() + FETCH_BUDGET;
        let mut network_error = None;

        // exact and structured lookups for every pair first, loose free-text search last
        let lookups = pairs
            .iter()
            .flat_map(|p| [(Lookup::Get, p), (Lookup::Search, p)])
            .chain(pairs.iter().map(|p| (Lookup::Query, p)));

        for (lookup, (artist, title)) in lookups {
            let timeout = REQUEST_TIMEOUT.min(deadline.saturating_duration_since(Instant::now()));
            if timeout.is_zero() {
                network_error.get_or_insert_with(|| "lookup timed out".to_string());
                break;
            }

            let mut params = vec![("track_name", title.clone())];
            if !artist.is_empty() {
                params.push(("artist_name", artist.clone()));
            }
            let records = match lookup {
                Lookup::Get => {
                    if !duration.is_zero() {
                        params.push(("duration", duration.as_secs().to_string()));
                    }
                    self.request_one("https://lrclib.net/api/get", &params, timeout)
                        .map(|rec| rec.into_iter().collect())
                }
                Lookup::Search => {
                    self.request_many("https://lrclib.net/api/search", &params, timeout)
                }
                Lookup::Query => {
                    let q = format!("{title} {artist}").trim().to_string();
                    self.request_many("https://lrclib.net/api/search", &[("q", q)], timeout)
                }
            };

            match records {
                Ok(records) => {
                    if let Some(lyrics) = pick_best(&records, title, artist, duration) {
                        return FetchOutcome::Found(lyrics);
                    }
                }
                Err(e) => network_error = Some(e),
            }
        }

        match network_error {
            Some(err) => FetchOutcome::NetworkError(err),
            None => FetchOutcome::NotFound,
        }
    }

    fn request_one(
        &self,
        url: &str,
        params: &[(&str, String)],
        timeout: Duration,
    ) -> Result<Option<LrcRecord>, String> {
        let mut req = self.agent.get(url).header("User-Agent", USER_AGENT);
        for (k, v) in params {
            req = req.query(*k, v);
        }
        let req = req.config().timeout_global(Some(timeout)).build();
        let mut resp = req.call().map_err(|e| e.to_string())?;
        let status = resp.status().as_u16();
        if status == 404 {
            return Ok(None);
        }
        if status >= 400 {
            return Err(format!("HTTP {status}"));
        }
        let body = resp
            .body_mut()
            .read_to_string()
            .map_err(|e| e.to_string())?;
        let rec: LrcRecord = serde_json::from_str(&body).map_err(|e| e.to_string())?;
        Ok(Some(rec))
    }

    fn request_many(
        &self,
        url: &str,
        params: &[(&str, String)],
        timeout: Duration,
    ) -> Result<Vec<LrcRecord>, String> {
        let mut req = self.agent.get(url).header("User-Agent", USER_AGENT);
        for (k, v) in params {
            req = req.query(*k, v);
        }
        let req = req.config().timeout_global(Some(timeout)).build();
        let mut resp = req.call().map_err(|e| e.to_string())?;
        let status = resp.status().as_u16();
        if status == 404 {
            return Ok(Vec::new());
        }
        if status >= 400 {
            return Err(format!("HTTP {status}"));
        }
        let body = resp
            .body_mut()
            .read_to_string()
            .map_err(|e| e.to_string())?;
        let recs: Vec<LrcRecord> = serde_json::from_str(&body).map_err(|e| e.to_string())?;
        Ok(recs)
    }
}

/// Lowercase, map đ -> d, strip combining diacritics, collapse punctuation to single spaces.
pub fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_space = true;

    for ch in s.to_lowercase().chars() {
        let ch = if ch == 'đ' { 'd' } else { ch };
        for c in ch.nfkd() {
            if c.is_alphanumeric() {
                out.push(c);
                prev_space = false;
            } else if !is_combining_mark(c) && !prev_space {
                out.push(' ');
                prev_space = true;
            }
        }
    }

    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn is_combining_mark(c: char) -> bool {
    matches!(c as u32, 0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F)
}

/// Both names are the same, one maybe with an extra word like "Official". A shared single word is not enough.
pub fn same_name(a: &str, b: &str) -> bool {
    let squash = |s: &str| -> String { fold(s).chars().filter(|c| !c.is_whitespace()).collect() };
    let (a, b) = (squash(a), squash(b));
    if a.is_empty() || b.is_empty() {
        return false;
    }
    a == b || (a.len().min(b.len()) >= 4 && (a.contains(&b) || b.contains(&a)))
}

pub fn artist_matches(found: &str, wanted: &str) -> bool {
    let f = fold(found);
    let w = fold(wanted);
    if w.is_empty() {
        return true;
    }
    if f.is_empty() {
        return false;
    }
    let fc: String = f.chars().filter(|c| !c.is_whitespace()).collect();
    let wc: String = w.chars().filter(|c| !c.is_whitespace()).collect();
    // short names like "vu" sit inside many others
    if fc.len().min(wc.len()) >= 4 && (fc.contains(&wc) || wc.contains(&fc)) {
        return true;
    }
    f.split_whitespace()
        .filter(|tok| tok.len() > 1)
        .any(|ft| w.split_whitespace().any(|wt| wt.len() > 1 && wt == ft))
}

fn pick_best(
    records: &[LrcRecord],
    wanted_title: &str,
    wanted_artist: &str,
    wanted_duration: Duration,
) -> Option<Lyrics> {
    let want_t = match_key(wanted_title);
    let want_secs = if wanted_duration.is_zero() {
        None
    } else {
        Some(wanted_duration.as_secs_f64())
    };

    let mut accepted: Vec<(f64, Lyrics)> = Vec::new();

    for rec in records {
        if rec.instrumental {
            continue;
        }
        let Some(raw_lrc) = rec.synced_lyrics.as_deref() else {
            continue;
        };
        if !title_matches(rec, &want_t) {
            continue;
        }
        if !artist_matches(&rec.artist_name, wanted_artist) {
            continue;
        }

        let diff = match (
            want_secs,
            rec.duration.filter(|d| d.is_finite() && *d > 0.0),
        ) {
            (Some(w), Some(c)) => {
                if c - w > MAX_DURATION_DIFF_SECS || w - c > MAX_EXTRA_VIDEO_SECS {
                    continue;
                }
                (c - w).abs()
            }
            // missing duration ranks behind timed matches
            _ => 999.0,
        };

        let lines = lrc::parse(raw_lrc);
        if !lrc::is_valid(&lines, wanted_duration) {
            continue;
        }

        accepted.push((
            diff,
            Lyrics {
                lines,
                track_name: rec.track_name.clone(),
            },
        ));
    }

    // a record that fits the video length beats one that leaves part of the video unexplained
    if accepted.iter().any(|(d, _)| *d <= MAX_DURATION_DIFF_SECS) {
        accepted.retain(|(d, _)| *d <= MAX_DURATION_DIFF_SECS);
    }

    // the version most uploads agree on, then the closest length: a stray upload can be mis-stamped
    let starts: Vec<Option<Duration>> =
        accepted.iter().map(|(_, l)| first_sung(&l.lines)).collect();
    let agreeing = |i: usize| {
        starts
            .iter()
            .filter(|s| matches!((s, starts[i]), (Some(a), Some(b)) if a.abs_diff(b) <= SAME_START))
            .count()
    };
    let best = (0..accepted.len()).max_by(|&a, &b| {
        agreeing(a)
            .cmp(&agreeing(b))
            .then(accepted[b].0.total_cmp(&accepted[a].0))
    })?;
    Some(accepted.swap_remove(best).1)
}

// a video title may end with a credited name the record keeps in a "(feat. X)" tag or in its artist
const MAX_TACKED_WORDS: usize = 3;

/// The record is this song: same name, or the wanted name is the record's plus a name the record credits.
fn title_matches(rec: &LrcRecord, want_key: &str) -> bool {
    let key = match_key(&rec.track_name);
    if key == want_key {
        return true;
    }
    let Some(rest) = want_key
        .strip_prefix(&key)
        .and_then(|r| r.strip_prefix(' '))
    else {
        return false;
    };
    if key.is_empty() || rest.split(' ').count() > MAX_TACKED_WORDS {
        return false;
    }
    let credits = format!(" {} {} ", fold(&rec.track_name), fold(&rec.artist_name));
    credits.contains(&format!(" {rest} "))
}

fn first_sung(lines: &[Line]) -> Option<Duration> {
    lines.iter().find(|l| !l.text.is_empty()).map(|l| l.time)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_lrc() -> String {
        "[00:10.00]Dòng một\n[01:00.00]Dòng hai\n[02:50.00]Dòng ba\n".into()
    }

    #[test]
    fn folds_vietnamese_diacritics_and_d_stroke() {
        assert_eq!(fold("Nơi Này Có Anh"), "noi nay co anh");
        assert_eq!(
            fold("Đừng Làm Trái Tim Anh Đau!"),
            "dung lam trai tim anh dau"
        );
        assert_eq!(fold("Sơn Tùng M-TP"), "son tung m tp");
    }

    #[test]
    fn matches_artists_with_spacing_or_shared_tokens() {
        assert!(artist_matches("Sơn Tùng M-TP", "Son Tung M-TP"));
        assert!(artist_matches("HIEUTHUHAI, HURRYKNG", "Hieu Thu Hai"));
        assert!(!artist_matches("Bích Phương", "Sơn Tùng M-TP"));
    }

    #[test]
    fn short_artist_name_needs_a_whole_word() {
        assert!(!artist_matches("Vương Anh Tú", "Vũ."));
        assert!(artist_matches("Vũ, Chillies", "Vũ."));
    }

    #[test]
    fn picks_closest_duration_and_rejects_mismatches() {
        let records = vec![
            LrcRecord {
                track_name: "Noi Nay Co Anh".into(),
                artist_name: "Son Tung M-TP".into(),
                duration: Some(250.0), // too far from 180s
                instrumental: false,
                synced_lyrics: Some(sample_lrc()),
            },
            LrcRecord {
                track_name: "Nơi Này Có Anh".into(),
                artist_name: "Sơn Tùng M-TP".into(),
                duration: None,
                instrumental: false,
                synced_lyrics: Some("[00:10.00]a\n[01:00.00]b\n[02:40.00]untimed\n".into()),
            },
            LrcRecord {
                track_name: "Nơi Này Có Anh".into(),
                artist_name: "Sơn Tùng M-TP".into(),
                duration: Some(182.0),
                instrumental: false,
                synced_lyrics: Some(sample_lrc()),
            },
        ];

        let picked = pick_best(
            &records,
            "Nơi Này Có Anh",
            "Sơn Tùng M-TP",
            Duration::from_secs(180),
        )
        .expect("should pick timed match within 5s");
        assert_eq!(picked.lines[2].text, "Dòng ba");
        assert_eq!(picked.track_name, "Nơi Này Có Anh");
    }

    fn named(track: &str, artist: &str, duration: f64) -> LrcRecord {
        LrcRecord {
            track_name: track.into(),
            artist_name: artist.into(),
            duration: Some(duration),
            instrumental: false,
            synced_lyrics: Some(sample_lrc()),
        }
    }

    #[test]
    fn a_video_title_with_the_featured_name_tacked_on_finds_the_record() {
        // the video says "chờ chút... CONGB", the record says "chờ chút... (feat. CONGB)"
        let records = vec![named(
            "chờ chút... (feat. CONGB)",
            "TINH HÀ \"SAY HI\"",
            217.0,
        )];
        let picked = pick_best(
            &records,
            "chờ chút... CONGB",
            "TINH HÀ SAY HI",
            Duration::from_secs(217),
        );
        assert!(picked.is_some());
    }

    #[test]
    fn extra_words_in_the_title_that_the_record_never_mentions_are_another_song() {
        let records = vec![named("chờ chút...", "TINH HÀ \"SAY HI\"", 217.0)];
        let picked = pick_best(
            &records,
            "chờ chút... remix lofi",
            "TINH HÀ SAY HI",
            Duration::from_secs(217),
        );
        assert!(picked.is_none());
    }

    fn record(duration: f64, first_line: &str) -> LrcRecord {
        LrcRecord {
            track_name: "Thành Đô".into(),
            artist_name: "GUrbane".into(),
            duration: Some(duration),
            instrumental: false,
            synced_lyrics: Some(format!(
                "[{first_line}]Dòng một\n[01:30.00]Dòng hai\n[04:00.00]Dòng ba\n"
            )),
        }
    }

    #[test]
    fn prefers_the_first_line_most_records_agree_on() {
        // the closest length is the odd one out
        let records = vec![
            record(302.0, "00:00.00"),
            record(303.0, "00:23.90"),
            record(304.0, "00:23.95"),
        ];
        let picked = pick_best(&records, "Thành Đô", "GUrbane", Duration::from_secs(302)).unwrap();
        assert_eq!(picked.lines[0].time, Duration::from_millis(23_900));
    }

    #[test]
    fn without_any_agreement_the_closest_length_wins() {
        let records = vec![record(304.0, "00:10.00"), record(302.0, "00:30.00")];
        let picked = pick_best(&records, "Thành Đô", "GUrbane", Duration::from_secs(302)).unwrap();
        assert_eq!(picked.lines[0].time, Duration::from_secs(30));
    }

    #[test]
    fn video_longer_than_the_record_still_finds_it() {
        // music video with an intro or outro on top of the song
        let records = vec![record(218.0, "00:15.00")];
        let picked = pick_best(&records, "Thành Đô", "GUrbane", Duration::from_secs(268)).unwrap();
        assert_eq!(picked.lines[0].time, Duration::from_secs(15));
    }

    #[test]
    fn a_record_near_the_video_length_beats_a_shorter_one() {
        let records = vec![record(218.0, "00:15.00"), record(266.0, "00:40.00")];
        let picked = pick_best(&records, "Thành Đô", "GUrbane", Duration::from_secs(268)).unwrap();
        assert_eq!(picked.lines[0].time, Duration::from_secs(40));
    }

    #[test]
    fn a_record_far_shorter_than_the_video_is_another_song_or_cut() {
        let records = vec![record(100.0, "00:05.00")];
        assert!(pick_best(&records, "Thành Đô", "GUrbane", Duration::from_secs(268)).is_none());
    }

    #[test]
    fn a_record_longer_than_the_video_is_rejected() {
        let records = vec![record(300.0, "00:15.00")];
        assert!(pick_best(&records, "Thành Đô", "GUrbane", Duration::from_secs(268)).is_none());
    }

    #[test]
    fn rejects_wrong_artist_or_instrumental() {
        let records = vec![
            LrcRecord {
                track_name: "Nơi Này Có Anh".into(),
                artist_name: "Someone Else".into(),
                duration: Some(180.0),
                instrumental: false,
                synced_lyrics: Some(sample_lrc()),
            },
            LrcRecord {
                track_name: "Nơi Này Có Anh".into(),
                artist_name: "Sơn Tùng M-TP".into(),
                duration: Some(180.0),
                instrumental: true,
                synced_lyrics: Some(sample_lrc()),
            },
        ];
        assert!(
            pick_best(
                &records,
                "Nơi Này Có Anh",
                "Sơn Tùng M-TP",
                Duration::from_secs(180)
            )
            .is_none()
        );
    }
}
