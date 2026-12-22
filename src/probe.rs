use std::error::Error;
use std::thread::sleep;
use std::time::Duration;

use crate::smtc::{self, Action, Session, Sessions, Track};

const MAX_SEEK_SECS: f64 = 86_400.0;
const SAMPLES: u32 = 20;
const INTERVAL: Duration = Duration::from_millis(500);
const WATCH_SAMPLES: u32 = 60;
const WATCH_INTERVAL: Duration = Duration::from_secs(1);
const ANSWER_WAIT: Duration = Duration::from_secs(3);
// players report the new state a moment after accepting
const SETTLE: Duration = Duration::from_millis(1500);

#[derive(Debug, PartialEq)]
pub enum Probe {
    List,
    Watch,
    Send(Action, String),
}

/// The words after `--probe`. None if they make no sense.
pub fn parse(args: &[String]) -> Option<Probe> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let (action, app) = match words[..] {
        [] => return Some(Probe::List),
        ["watch"] => return Some(Probe::Watch),
        ["play", app] => (Action::Play, app),
        ["pause", app] => (Action::Pause, app),
        ["next", app] => (Action::Next, app),
        ["previous", app] => (Action::Previous, app),
        ["seek", secs, app] => {
            let secs: f64 = secs.parse().ok()?;
            if !(0.0..=MAX_SEEK_SECS).contains(&secs) {
                return None;
            }
            (Action::Seek(Duration::from_secs_f64(secs)), app)
        }
        _ => return None,
    };
    Some(Probe::Send(action, app.to_owned()))
}

/// The one app id containing `want`, ignoring case.
fn pick(apps: &[&str], want: &str) -> Result<usize, String> {
    let want = want.to_lowercase();
    let mut hits = (0..apps.len()).filter(|&i| apps[i].to_lowercase().contains(&want));
    match (hits.next(), hits.next()) {
        (Some(i), None) if !want.is_empty() => Ok(i),
        (None, _) => Err(format!("no media session matches {want:?}")),
        _ => Err(format!("more than one media session matches {want:?}")),
    }
}

pub fn run(what: Probe) -> Result<(), Box<dyn Error>> {
    let manager = smtc::manager()?;
    match what {
        Probe::List => {
            for n in 1..=SAMPLES {
                println!("-- sample {n}");
                print_all(&smtc::read_sessions(&manager)?);
                sleep(INTERVAL);
            }
        }
        Probe::Watch => {
            let (mut found, chosen) = smtc::read_sessions(&manager)?;
            let held = found
                .swap_remove(chosen.ok_or("no media session to hold")?)
                .0;
            for n in 1..=WATCH_SAMPLES {
                println!("-- sample {n}");
                let now = smtc::read_sessions(&manager)?;
                let listed = now.0.iter().any(|(s, _)| *s == held);
                println!("held (in the list: {})", if listed { "yes" } else { "no" });
                print_session(' ', &held);
                println!("now");
                print_all(&now);
                sleep(WATCH_INTERVAL);
            }
        }
        Probe::Send(action, app) => {
            let (found, _) = smtc::read_sessions(&manager)?;
            let apps: Vec<&str> = found.iter().map(|(_, t)| t.app.as_str()).collect();
            let session = &found[pick(&apps, &app)?].0;
            println!("before");
            print_session(' ', session);
            let accepted = smtc::send(session, action, ANSWER_WAIT)?.ok_or("no answer in time")?;
            println!("{action:?} accepted: {accepted}");
            sleep(SETTLE);
            println!("after");
            print_session(' ', session);
        }
    }
    Ok(())
}

fn print_all((found, chosen): &Sessions) {
    if found.is_empty() {
        println!("no media session");
    }
    for (i, (session, t)) in found.iter().enumerate() {
        print_track(if *chosen == Some(i) { '*' } else { ' ' }, session, t);
    }
}

fn print_session(mark: char, session: &Session) {
    match smtc::track(session) {
        Ok(t) => print_track(mark, session, &t),
        Err(e) => println!("{mark} cannot read: {e}"),
    }
}

fn print_track(mark: char, session: &Session, t: &Track) {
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
    match smtc::controls(session) {
        Ok(c) => println!("    controls: {c}"),
        Err(e) => println!("    controls: cannot read: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn parses_probe_words() {
        let send = |a, app: &str| Some(Probe::Send(a, app.into()));
        assert_eq!(parse(&[]), Some(Probe::List));
        assert_eq!(parse(&words("watch")), Some(Probe::Watch));
        assert_eq!(
            parse(&words("pause spotify")),
            send(Action::Pause, "spotify")
        );
        assert_eq!(parse(&words("previous a")), send(Action::Previous, "a"));
        assert_eq!(
            parse(&words("seek 90.5 vivaldi")),
            send(Action::Seek(Duration::from_millis(90_500)), "vivaldi")
        );
    }

    #[test]
    fn rejects_bad_probe_words() {
        for line in [
            "bogus",
            "watch extra",
            "pause",
            "pause a b",
            "seek a",
            "seek -1 a",
            "seek NaN a",
            "seek inf a",
            "seek 1e12 a",
        ] {
            assert_eq!(parse(&words(line)), None, "{line}");
        }
    }

    #[test]
    fn picks_only_an_unambiguous_app() {
        let apps = [
            "Vivaldi.ABC",
            "SpotifyAB.SpotifyMusic!Spotify",
            "Vivaldi.ABC",
        ];
        assert_eq!(pick(&apps, "spotify"), Ok(1));
        assert!(pick(&apps, "vivaldi").is_err());
        assert!(pick(&apps, "chrome").is_err());
        assert!(pick(&apps[1..2], "").is_err());
    }
}
