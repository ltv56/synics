mod config;
mod engine;
mod lrc;
mod lrclib;
mod offset;
mod overlay;
mod smtc;
mod title;
mod tray;

use std::process::ExitCode;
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
        _ => {
            eprintln!("usage: synics [--console | --probe]");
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
    engine::run(|ev| match ev {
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
        Event::Display(DisplayState::Hidden) => {}
    })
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
