use std::time::{Duration, SystemTime, UNIX_EPOCH};

use windows::Graphics::Imaging::{
    BitmapAlphaMode, BitmapDecoder, BitmapPixelFormat, BitmapTransform, ColorManagementMode,
    ExifOrientationMode,
};
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session,
    GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
};
use windows::Storage::Streams::IRandomAccessStreamWithContentType;
use windows::core::Result;

use crate::art::{self, Art};

// the picture is shown small or blurred, so more pixels would be thrown away
const MAX_ART_SIDE: u32 = 192;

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

/// The picture the player `app` publishes for the song `title`, if it still shows that song.
pub fn art(manager: &Manager, app: &str, title: &str) -> Result<Option<Art>> {
    for session in manager.GetSessions()? {
        if session.SourceAppUserModelId()?.to_string_lossy() != app {
            continue;
        }
        let media = session.TryGetMediaPropertiesAsync()?.join()?;
        if media.Title()?.to_string_lossy() == title {
            return decode(&media.Thumbnail()?.OpenReadAsync()?.join()?);
        }
    }
    Ok(None)
}

fn decode(stream: &IRandomAccessStreamWithContentType) -> Result<Option<Art>> {
    let decoder = BitmapDecoder::CreateAsync(stream)?.join()?;
    let size = art::fit(decoder.PixelWidth()?, decoder.PixelHeight()?, MAX_ART_SIDE);
    let Some((width, height)) = size else {
        return Ok(None);
    };
    let scale = BitmapTransform::new()?;
    scale.SetScaledWidth(width)?;
    scale.SetScaledHeight(height)?;
    let data = decoder
        .GetPixelDataTransformedAsync(
            BitmapPixelFormat::Bgra8,
            BitmapAlphaMode::Premultiplied,
            &scale,
            ExifOrientationMode::IgnoreExifOrientation,
            ColorManagementMode::DoNotColorManage,
        )?
        .join()?;
    Ok(Some(Art {
        width,
        height,
        pixels: data.DetachPixelData()?.to_vec(),
    }))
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
