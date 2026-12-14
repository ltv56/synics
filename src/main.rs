mod smtc;

use std::process::ExitCode;
use std::thread::sleep;
use std::time::Duration;

const SAMPLES: u32 = 20;
const INTERVAL: Duration = Duration::from_millis(500);

fn main() -> ExitCode {
    if std::env::args().nth(1).as_deref() != Some("--probe") {
        eprintln!("usage: synics --probe");
        return ExitCode::from(2);
    }
    match probe() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("cannot read media sessions: {e}");
            ExitCode::FAILURE
        }
    }
}

fn probe() -> windows::core::Result<()> {
    let manager = smtc::manager()?;
    for n in 1..=SAMPLES {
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
        sleep(INTERVAL);
    }
    Ok(())
}
