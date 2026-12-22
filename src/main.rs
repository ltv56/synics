mod art;
mod capture;
mod config;
mod engine;
mod lrc;
mod lrclib;
mod offset;
mod overlay;
mod shazam;
mod smtc;
mod timing_layout;
mod timing_window;
mod title;
mod tray;

use std::process::ExitCode;
use std::sync::atomic::AtomicBool;
use std::thread::sleep;
use std::time::Duration;

use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
use windows::Win32::System::Threading::CreateMutexW;
use windows::core::w;

use crate::engine::{DisplayState, Event};

const PROBE_SAMPLES: u32 = 20;
const PROBE_INTERVAL: Duration = Duration::from_millis(500);

fn main() -> ExitCode {
    match std::env::args().nth(1).as_deref() {
        None => run_overlay(),
        Some("--console") => match console() {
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
        Some("--capture") => capture_cli(),
        Some("--shazam") => shazam_cli(),
        _ => {
            eprintln!(
                "usage: synics [--console | --probe | --capture <secs> <out.wav> [browser.exe] | --shazam <clip.wav> [--sig]]"
            );
            ExitCode::from(2)
        }
    }
}

struct InstanceGuard(HANDLE);

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn acquire_single_instance() -> Option<InstanceGuard> {
    unsafe {
        let handle = CreateMutexW(None, false, w!("Local\\synics-single-instance")).ok()?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = CloseHandle(handle);
            return None;
        }
        Some(InstanceGuard(handle))
    }
}

fn run_overlay() -> ExitCode {
    let Some(_guard) = acquire_single_instance() else {
        eprintln!("synics is already running");
        return ExitCode::SUCCESS;
    };
    match overlay::run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("overlay error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn console() -> windows::core::Result<()> {
    println!("synics: listening for media (Ctrl+C to quit)");
    // nobody sends hand changes in the console; the sender must outlive the loop
    let (_keep, commands) = std::sync::mpsc::channel();
    engine::run(
        |ev| match ev {
            Event::TrackChanged { title, artist } => {
                println!("\n♪ {title} — {artist}");
            }
            Event::LyricsStatus(msg) => {
                println!("  ({msg})");
            }
            Event::Display(DisplayState::Lines { primary, secondary }) => {
                println!("> {primary}");
                if let Some(next) = secondary {
                    println!("  {next}");
                }
            }
            Event::Display(DisplayState::Hidden) | Event::Timing(_) => {}
        },
        commands,
    )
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
        sleep(PROBE_INTERVAL);
    }
    Ok(())
}

fn capture_cli() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(2).collect();
    let (Some(secs), Some(path)) = (
        args.first().and_then(|s| s.parse::<f64>().ok()),
        args.get(1),
    ) else {
        eprintln!("usage: synics --capture <secs> <out.wav> [browser.exe]");
        return ExitCode::from(2);
    };
    let Some(pid) = capture::browser_pid(args.get(2).map(String::as_str)) else {
        eprintln!("no browser process found");
        return ExitCode::FAILURE;
    };
    println!("recording process tree of pid {pid} for {secs} s");
    let stop = AtomicBool::new(false);
    let clip = match capture::record(pid, Duration::from_secs_f64(secs), &stop) {
        Ok(clip) => clip,
        Err(e) => {
            eprintln!("capture failed: {e}");
            return ExitCode::FAILURE;
        }
    };
    let heard = clip.samples.len() as f64 / f64::from(capture::SAMPLE_RATE);
    println!("got {heard:.1} s of sound");
    match std::fs::write(path, capture::wav(&clip.samples)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("cannot write {path}: {e}");
            ExitCode::FAILURE
        }
    }
}

fn shazam_cli() -> ExitCode {
    let Some(path) = std::env::args().nth(2) else {
        eprintln!("usage: synics --shazam <clip.wav>");
        return ExitCode::from(2);
    };
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) => {
            eprintln!("cannot read {path}: {e}");
            return ExitCode::FAILURE;
        }
    };
    let samples = match shazam::read_wav(&bytes) {
        Ok(samples) => samples,
        Err(e) => {
            eprintln!("{path}: {e}");
            return ExitCode::FAILURE;
        }
    };
    if std::env::args().nth(3).as_deref() == Some("--sig") {
        println!("{}", shazam::signature_uri(&samples));
        return ExitCode::SUCCESS;
    }
    match shazam::recognise(&samples) {
        shazam::Outcome::Found(f) => {
            println!(
                "{} - {} (clip starts {:.2} s into the song)",
                f.title, f.artist, f.offset
            );
            ExitCode::SUCCESS
        }
        shazam::Outcome::NoMatch => {
            println!("no match");
            ExitCode::SUCCESS
        }
        shazam::Outcome::RateLimited(_) => {
            eprintln!("Shazam lookup failed: too many requests, try again later");
            ExitCode::FAILURE
        }
        shazam::Outcome::Error(e) => {
            eprintln!("Shazam lookup failed: {e}");
            ExitCode::FAILURE
        }
    }
}
