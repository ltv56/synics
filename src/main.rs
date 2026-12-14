mod lrc;
mod lrclib;
mod smtc;

use std::process::ExitCode;
use std::sync::mpsc;
use std::thread::sleep;
use std::time::{Duration, Instant};

const PROBE_SAMPLES: u32 = 20;
const SMTC_POLL: Duration = Duration::from_millis(500);
const TICK: Duration = Duration::from_millis(100);
const SEEK_THRESHOLD: Duration = Duration::from_millis(1500);
const VIDEO_MAX_DURATION: Duration = Duration::from_secs(15 * 60);
const MAX_SMTC_ERRORS: u32 = 3;

fn main() -> ExitCode {
    match std::env::args().nth(1).as_deref() {
        None => match console() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("cannot read media sessions: {e}");
                ExitCode::FAILURE
            }
        },
        Some("--probe") => match probe() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("cannot read media sessions: {e}");
                ExitCode::FAILURE
            }
        },
        _ => {
            eprintln!("usage: synics [--probe]");
            ExitCode::from(2)
        }
    }
}

fn probe() -> windows::core::Result<()> {
    let manager = smtc::manager()?;
    for n in 1..=PROBE_SAMPLES {
        let (tracks, chosen) = smtc::read(&manager)?;
        println!("-- sample {n}");
        if tracks.is_empty() {
            println!("no media session");
        }
        for (i, t) in tracks.iter().enumerate() {
            let mark = if chosen == Some(i) { '*' } else { ' ' };
            let age = t
                .age
                .map_or("never".into(), |a| format!("{:.1}s", a.as_secs_f64()));
            println!("{mark} {} [{}]", t.app, t.status);
            println!(
                "    title={:?} artist={:?} album={:?}",
                t.title, t.artist, t.album
            );
            println!(
                "    position={:.1}s duration={:.1}s reported={age} ago",
                t.position.as_secs_f64(),
                t.duration.as_secs_f64()
            );
        }
        sleep(SMTC_POLL);
    }
    Ok(())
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

fn console() -> windows::core::Result<()> {
    let mut manager = smtc::manager()?;
    let (tx, rx) = mpsc::channel::<(TrackKey, lrclib::FetchOutcome)>();

    let mut current_key: Option<TrackKey> = None;
    let mut clock: Option<Clock> = None;
    let mut lyrics: Option<Vec<lrc::Line>> = None;
    let mut last_shown: Option<(Option<Duration>, Option<Duration>)> = None;
    let mut last_poll: Option<Instant> = None;
    let mut smtc_errors = 0u32;

    println!("synics: listening for media (Ctrl+C to quit)");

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
                                println!("\n(no active media)");
                                current_key = None;
                                clock = None;
                                lyrics = None;
                                last_shown = None;
                            }
                        }
                        Some(track) => {
                            let key = TrackKey {
                                app: track.app.clone(),
                                title: track.title.clone(),
                                artist: track.artist.clone(),
                            };
                            if current_key.as_ref() != Some(&key) {
                                println!("\n♪ {} — {}", track.title, track.artist);
                                current_key = Some(key.clone());
                                clock = Some(Clock::new(track));
                                lyrics = None;
                                last_shown = None;

                                if track.duration >= VIDEO_MAX_DURATION {
                                    println!("  (skipped: video-length timeline)");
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
                    println!("  (loaded {} timed lines)", lines.len());
                    lyrics = Some(lines);
                    last_shown = None;
                }
                lrclib::FetchOutcome::NotFound => {
                    println!("  (no synced lyrics found)");
                }
                lrclib::FetchOutcome::NetworkError(err) => {
                    println!("  (lyrics fetch failed: {err})");
                }
            }
        }

        if let (Some(c), Some(lines)) = (clock.as_ref(), lyrics.as_deref())
            && c.playing
        {
            let pos = c.now();
            let (cur, next) = lrc::active(lines, pos);
            let marker = (cur.map(|l| l.time), next.map(|l| l.time));
            if last_shown != Some(marker) {
                last_shown = Some(marker);
                if let Some(line) = cur {
                    println!("> {}", line.text);
                    if let Some(n) = next {
                        println!("  {}", n.text);
                    }
                }
            }
        }

        sleep(TICK);
    }
}
