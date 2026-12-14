use std::time::{Duration, SystemTime, UNIX_EPOCH};

use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session,
    GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
};
use windows::core::Result;

// 100 ns ticks from 1601 (Windows) to 1970 (Unix)
const UNIX_EPOCH_TICKS: i64 = 116_444_736_000_000_000;

pub struct Track {
    pub app: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration: Duration,
    pub position: Duration,
    /// How long ago the player reported `position`. None if it never did.
    pub age: Option<Duration>,
    pub status: &'static str,
}

pub fn manager() -> Result<Manager> {
    Manager::RequestAsync()?.join()
}

/// All sessions, plus the index of the one to follow: playing first, else the current one.
pub fn read(manager: &Manager) -> Result<(Vec<Track>, Option<usize>)> {
    let current = manager
        .GetCurrentSession()
        .and_then(|s| s.SourceAppUserModelId())
        .ok();
    let mut tracks = Vec::new();
    for session in manager.GetSessions()? {
        // a player closing mid-read must not hide the others
        if let Ok(t) = track(&session) {
            tracks.push(t);
        }
    }
    let chosen = tracks
        .iter()
        .position(|t| t.status == "playing")
        .or_else(|| {
            let id = current?.to_string_lossy();
            tracks.iter().position(|t| t.app == id)
        });
    Ok((tracks, chosen))
}

fn track(s: &Session) -> Result<Track> {
    let media = s.TryGetMediaPropertiesAsync()?.join()?;
    let line = s.GetTimelineProperties()?;
    let status = match s.GetPlaybackInfo()?.PlaybackStatus()? {
        Status::Playing => "playing",
        Status::Paused => "paused",
        Status::Stopped => "stopped",
        _ => "other",
    };
    Ok(Track {
        app: s.SourceAppUserModelId()?.to_string_lossy(),
        title: media.Title()?.to_string_lossy(),
        artist: media.Artist()?.to_string_lossy(),
        album: media.AlbumTitle()?.to_string_lossy(),
        duration: ticks(line.EndTime()?.duration - line.StartTime()?.duration),
        position: ticks(line.Position()?.duration),
        age: age(line.LastUpdatedTime()?.universal_time),
        status,
    })
}

fn ticks(t: i64) -> Duration {
    Duration::from_nanos(t.max(0) as u64 * 100)
}

fn age(updated: i64) -> Option<Duration> {
    if updated <= UNIX_EPOCH_TICKS {
        return None;
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
    Some(now.saturating_sub(ticks(updated - UNIX_EPOCH_TICKS)))
}
