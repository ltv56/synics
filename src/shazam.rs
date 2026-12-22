//! Asks Shazam which song a clip is and where in it the clip starts.

use std::time::Duration;

use serde::Deserialize;

use crate::capture::SAMPLE_RATE;

#[derive(Debug, PartialEq)]
pub struct Found {
    pub recording_id: Option<String>,
    pub title: String,
    pub artist: String,
    /// Seconds from the start of the song to the start of the clip.
    pub offset: f64,
}

/// Samples of a 16-bit mono WAV at the rate Shazam wants (what `capture::wav` writes).
pub fn read_wav(bytes: &[u8]) -> Result<Vec<i16>, String> {
    if bytes.len() < 12 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("not a WAV file".into());
    }
    let mut at = 12;
    let mut format_ok = false;
    while at + 8 <= bytes.len() {
        let id = &bytes[at..at + 4];
        let len = u32::from_le_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize;
        let body = at + 8;
        let end = body.saturating_add(len).min(bytes.len());
        if id == b"fmt " {
            let f = &bytes[body..end];
            if f.len() < 16 {
                return Err("fmt chunk too short".into());
            }
            let tag = u16::from_le_bytes([f[0], f[1]]);
            let channels = u16::from_le_bytes([f[2], f[3]]);
            let rate = u32::from_le_bytes([f[4], f[5], f[6], f[7]]);
            let bits = u16::from_le_bytes([f[14], f[15]]);
            if (tag, channels, rate, bits) != (1, 1, SAMPLE_RATE, 16) {
                return Err(format!(
                    "need 16-bit mono PCM at {SAMPLE_RATE} Hz, got format {tag}, {channels} ch, {rate} Hz, {bits} bit"
                ));
            }
            format_ok = true;
        } else if id == b"data" {
            if !format_ok {
                return Err("data chunk before fmt chunk".into());
            }
            return Ok(bytes[body..end]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| i16::from_le_bytes(*c))
                .collect());
        }
        at = body.saturating_add(len).saturating_add(len & 1);
    }
    Err("no data chunk".into())
}

const FFT_SIZE: usize = 2048;
const HOP: usize = 128;
const BINS: usize = FFT_SIZE / 2 + 1;
const HZ_PER_BIN: f64 = SAMPLE_RATE as f64 / FFT_SIZE as f64;
/// Peaks are only kept in these four bands, in Hz.
const BAND_EDGES: [f64; 5] = [250.0, 520.0, 1450.0, 3500.0, 5500.0];
/// A peak must be the loudest within this many bins and frames around it.
/// A peak must be the loudest within this many bins and frames around it...
const FREQ_RADIUS: usize = 10;
const TIME_RADIUS: usize = 3;
/// ...and the loudest within this many frames in each direction when only its own bin
/// and its two neighbours are compared: a sustained note keeps only one peak.
const NARROW_FREQ_RADIUS: usize = 1;
const NARROW_TIME_RADIUS: usize = 46;
/// Signature time starts this many hops before the first full window.
const PASS_SHIFT: u32 = 14;
/// Frequency is sent in 1/64 of a bin.
const BIN_SCALE: f64 = 64.0;
/// Loudness is sent in 1/1024 octave of power, 0 at the floor below.
const MAGNITUDE_FLOOR: f64 = 1.0 / 64.0;
const MAGNITUDE_STEP: f64 = 1024.0 / std::f64::consts::LN_2;
const POWER_SCALE: f64 = (1u64 << 17) as f64;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Peak {
    pub pass: u32,
    pub band: usize,
    pub magnitude: u16,
    /// Frequency in 1/64 bins.
    pub bin: u16,
}

fn fft(re: &mut [f64], im: &mut [f64]) {
    let n = re.len();
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let angle = -2.0 * std::f64::consts::PI / len as f64;
        let (wr, wi) = (angle.cos(), angle.sin());
        for start in (0..n).step_by(len) {
            let (mut cr, mut ci) = (1.0, 0.0);
            for k in 0..len / 2 {
                let (a, b) = (start + k, start + k + len / 2);
                let (tr, ti) = (re[b] * cr - im[b] * ci, re[b] * ci + im[b] * cr);
                re[b] = re[a] - tr;
                im[b] = im[a] - ti;
                re[a] += tr;
                im[a] += ti;
                (cr, ci) = (cr * wr - ci * wi, cr * wi + ci * wr);
            }
        }
        len <<= 1;
    }
}

/// Power of every frequency bin, one row per hop.
fn spectrogram(samples: &[i16]) -> Vec<Vec<f64>> {
    let window: Vec<f64> = (0..FFT_SIZE)
        .map(|i| 0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / FFT_SIZE as f64).cos())
        .collect();
    if samples.len() < FFT_SIZE {
        return Vec::new();
    }
    let frames = (samples.len() - FFT_SIZE) / HOP + 1;
    let mut rows = Vec::with_capacity(frames);
    let mut re = vec![0.0; FFT_SIZE];
    let mut im = vec![0.0; FFT_SIZE];
    for t in 0..frames {
        for i in 0..FFT_SIZE {
            re[i] = f64::from(samples[t * HOP + i]) * window[i];
            im[i] = 0.0;
        }
        fft(&mut re, &mut im);
        rows.push(
            (0..BINS)
                .map(|k| (re[k] * re[k] + im[k] * im[k]) / POWER_SCALE)
                .collect(),
        );
    }
    rows
}

/// Maximum over `radius` neighbours on each side, edges use what exists.
fn max_filter<T: Copy + PartialOrd>(values: &[T], radius: usize) -> Vec<T> {
    (0..values.len())
        .map(|i| {
            let from = i.saturating_sub(radius);
            let to = (i + radius + 1).min(values.len());
            values[from + 1..to]
                .iter()
                .fold(values[from], |m, &v| if v > m { v } else { m })
        })
        .collect()
}

fn band_of(hz: f64) -> Option<usize> {
    (0..4).find(|&b| hz >= BAND_EDGES[b] && hz < BAND_EDGES[b + 1])
}

/// Maximum of each bin over the frames around it, the bins already widened by `freq_radius`.
fn spread(rows: &[Vec<f64>], freq_radius: usize, time_radius: usize) -> Vec<Vec<f64>> {
    let wide: Vec<Vec<f64>> = rows.iter().map(|r| max_filter(r, freq_radius)).collect();
    let mut out = vec![vec![0.0; BINS]; rows.len()];
    for k in 0..BINS {
        let column: Vec<f64> = wide.iter().map(|r| r[k]).collect();
        for (t, m) in max_filter(&column, time_radius).into_iter().enumerate() {
            out[t][k] = m;
        }
    }
    out
}

/// Spectral peaks: bins louder than everything around them in time and frequency.
pub fn peaks(samples: &[i16]) -> Vec<Peak> {
    let rows = spectrogram(samples);
    let near = spread(&rows, FREQ_RADIUS, TIME_RADIUS);
    let long = spread(&rows, NARROW_FREQ_RADIUS, NARROW_TIME_RADIUS);
    let mut out = Vec::new();
    for (t, row) in rows.iter().enumerate() {
        for k in 1..BINS - 1 {
            let v = row[k];
            if v < MAGNITUDE_FLOOR || v < near[t][k] || v < long[t][k] {
                continue;
            }
            // interpolate the true frequency between bins from the neighbours
            let ln = |x: f64| x.max(1e-12).ln();
            let (a, b, c) = (ln(row[k - 1]), ln(v), ln(row[k + 1]));
            let denom = a - 2.0 * b + c;
            let shift = if denom < 0.0 {
                0.5 * (a - c) / denom
            } else {
                0.0
            };
            let bin = (k as f64 + shift.clamp(-0.5, 0.5)) * BIN_SCALE;
            let Some(band) = band_of(bin / BIN_SCALE * HZ_PER_BIN) else {
                continue;
            };
            let magnitude = ((v / MAGNITUDE_FLOOR).ln() * MAGNITUDE_STEP).clamp(0.0, 65535.0);
            out.push(Peak {
                pass: t as u32 + PASS_SHIFT,
                band,
                magnitude: magnitude as u16,
                bin: bin as u16,
            });
        }
    }
    out
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & 0u32.wrapping_sub(crc & 1));
        }
    }
    !crc
}

/// Shazam's binary signature of a clip: header, then the peaks of each band.
pub fn encode(peaks: &[Peak], sample_count: usize) -> Vec<u8> {
    let mut body = Vec::new();
    for band in 0..4 {
        let mut payload = Vec::new();
        let mut last = 0u32;
        for p in peaks.iter().filter(|p| p.band == band) {
            if p.pass - last >= 255 {
                payload.push(0xFF);
                payload.extend_from_slice(&p.pass.to_le_bytes());
                last = p.pass;
            }
            payload.push((p.pass - last) as u8);
            payload.extend_from_slice(&p.magnitude.to_le_bytes());
            payload.extend_from_slice(&p.bin.to_le_bytes());
            last = p.pass;
        }
        if payload.is_empty() {
            continue;
        }
        body.extend_from_slice(&(0x6003_0040 + band as u32).to_le_bytes());
        body.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        body.extend_from_slice(&payload);
        body.resize(body.len().next_multiple_of(4), 0);
    }
    let size = (body.len() + 8) as u32;
    let rate_id = 3u32; // 16 kHz
    let sample_field = sample_count as u32 + (f64::from(SAMPLE_RATE) * 0.24) as u32;
    let mut out = Vec::with_capacity(48 + 8 + body.len());
    for word in [
        0xCAFE_2580,
        0, // crc, filled in below
        size,
        0x9411_9C00,
        0,
        0,
        0,
        rate_id << 27,
        0,
        0,
        sample_field,
        (15 << 19) + 0x40000,
        0x4000_0000,
        size,
    ] {
        out.extend_from_slice(&u32::to_le_bytes(word));
    }
    out.extend_from_slice(&body);
    let crc = crc32(&out[8..]);
    out[4..8].copy_from_slice(&crc.to_le_bytes());
    out
}

fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, &b)| n | u32::from(b) << (16 - 8 * i));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// The `uri` Shazam's request carries for a clip.
pub fn signature_uri(samples: &[i16]) -> String {
    let bytes = encode(&peaks(samples), samples.len());
    format!("data:audio/vnd.shazam.sig;base64,{}", base64(&bytes))
}

const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_ASKED_WAIT: Duration = Duration::from_secs(60 * 60);
// Shazam's app endpoint refuses a browser's user agent
const USER_AGENT: &str = "Dalvik/2.1.0 (Linux; U; Android 5.0.2; VS980 4G Build/LRX22G)";

#[derive(Debug)]
pub enum Outcome {
    Found(Found),
    NoMatch,
    /// Shazam refused because it was asked too often, maybe saying how long to wait.
    RateLimited(Option<Duration>),
    Error(String),
}

fn random_uuid() -> String {
    use std::hash::{BuildHasher, Hasher, RandomState};
    let state = RandomState::new();
    let mut bytes = [0u8; 16];
    for (i, chunk) in bytes.chunks_mut(8).enumerate() {
        let mut h = state.build_hasher();
        h.write_usize(i);
        chunk.copy_from_slice(&h.finish().to_le_bytes());
    }
    bytes[6] = bytes[6] & 0x0F | 0x40;
    bytes[8] = bytes[8] & 0x3F | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02X}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}

/// Asks Shazam which song the clip is.
pub fn recognise(samples: &[i16]) -> Outcome {
    let tls = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::NativeTls)
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .build();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .tls_config(tls)
        .timeout_global(Some(REQUEST_TIMEOUT))
        .http_status_as_error(false)
        .build()
        .into();
    let url = format!(
        "https://amp.shazam.com/discovery/v5/en-US/GB/iphone/-/tag/{}/{}?sync=true&webv3=true&sampling=true&connected=&shazamapiversion=v3&sharehub=true&hubv5minorversion=v5.1&hidelb=true&video=v3",
        random_uuid(),
        random_uuid()
    );
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    let body = serde_json::json!({
        "timezone": "Europe/London",
        "signature": {
            "uri": signature_uri(samples),
            "samplems": samples.len() as u64 * 1000 / u64::from(SAMPLE_RATE),
        },
        "timestamp": now,
        "context": {},
        "geolocation": {},
    });
    let sent = agent
        .post(&url)
        .header("User-Agent", USER_AGENT)
        .header("X-Shazam-Platform", "IPHONE")
        .header("X-Shazam-AppVersion", "14.1.0")
        .header("Accept-Language", "en-US")
        .header("Content-Type", "application/json")
        .send(body.to_string());
    let mut resp = match sent {
        Ok(resp) => resp,
        Err(e) => return Outcome::Error(e.to_string()),
    };
    let status = resp.status().as_u16();
    let retry_after = resp
        .headers()
        .get("retry-after")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let text = match resp.body_mut().read_to_string() {
        Ok(text) => text,
        Err(e) => return Outcome::Error(e.to_string()),
    };
    outcome(status, retry_after.as_deref(), &text)
}

// only the form in seconds is read; a date falls back to our own wait
fn asked_wait(retry_after: Option<&str>) -> Option<Duration> {
    let secs: u64 = retry_after?.trim().parse().ok()?;
    (secs > 0).then(|| Duration::from_secs(secs).min(MAX_ASKED_WAIT))
}

fn outcome(status: u16, retry_after: Option<&str>, body: &str) -> Outcome {
    match status {
        200 => parse_match(body).map_or(Outcome::NoMatch, Outcome::Found),
        429 => Outcome::RateLimited(asked_wait(retry_after)),
        _ => Outcome::Error(format!("Shazam answered HTTP {status}")),
    }
}

#[derive(Deserialize)]
struct Reply {
    #[serde(default)]
    matches: Vec<Match>,
    track: Option<Track>,
}

#[derive(Deserialize)]
struct Match {
    #[serde(default)]
    offset: f64,
}

#[derive(Deserialize)]
struct Track {
    key: Option<String>,
    #[serde(default)]
    title: String,
    #[serde(default)]
    subtitle: String,
}

/// The best match of a Shazam answer; `None` when Shazam knows no song or the body isn't its answer.
pub fn parse_match(body: &str) -> Option<Found> {
    let reply: Reply = serde_json::from_str(body).ok()?;
    let first = reply.matches.first()?;
    let track = reply.track?;
    if track.title.is_empty() || !first.offset.is_finite() {
        return None;
    }
    Some(Found {
        recording_id: track.key.filter(|key| !key.is_empty()),
        title: track.title,
        artist: track.subtitle,
        offset: first.offset,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::wav;

    #[test]
    fn too_many_requests_is_told_apart_from_other_failures() {
        assert!(matches!(outcome(429, None, ""), Outcome::RateLimited(None)));
        assert!(matches!(outcome(500, None, ""), Outcome::Error(_)));
        assert!(matches!(
            outcome(200, None, r#"{"matches":[]}"#),
            Outcome::NoMatch
        ));
        let wait = |header| match outcome(429, Some(header), "") {
            Outcome::RateLimited(wait) => wait.map(|w| w.as_secs()),
            _ => panic!("not a rate limit"),
        };
        assert_eq!(wait("30"), Some(30));
        assert_eq!(wait(" 7 "), Some(7));
        assert_eq!(wait("0"), None);
        assert_eq!(wait("Wed, 21 Oct 2026 07:28:00 GMT"), None);
        assert_eq!(wait("99999999"), Some(3600));
    }

    #[test]
    fn wav_round_trips() {
        let samples = vec![0, 1, -1, i16::MAX, i16::MIN];
        assert_eq!(read_wav(&wav(&samples)).unwrap(), samples);
        assert_eq!(read_wav(&wav(&[])).unwrap(), Vec::<i16>::new());
    }

    #[test]
    fn wav_of_another_format_is_refused() {
        let mut stereo = wav(&[1, 2]);
        stereo[22] = 2;
        assert!(read_wav(&stereo).unwrap_err().contains("mono"));
        let mut slow = wav(&[1, 2]);
        slow[24..28].copy_from_slice(&44_100u32.to_le_bytes());
        assert!(read_wav(&slow).is_err());
        assert!(read_wav(b"hello").is_err());
        assert!(read_wav(&[]).is_err());
    }

    #[test]
    fn wav_with_a_cut_data_chunk_keeps_the_whole_samples() {
        let mut bytes = wav(&[5, 6, 7]);
        bytes.pop();
        assert_eq!(read_wav(&bytes).unwrap(), vec![5, 6]);
    }

    #[test]
    fn match_is_read_from_a_shazam_answer() {
        let body = r#"{"matches":[{"id":"1","offset":17.89,"timeskew":0.0}],
            "track":{"title":"Từng Ngày Yêu Em","subtitle":"buitruonglinh","key":"2"}}"#;
        assert_eq!(
            parse_match(body),
            Some(Found {
                recording_id: Some("2".into()),
                title: "Từng Ngày Yêu Em".into(),
                artist: "buitruonglinh".into(),
                offset: 17.89
            })
        );
    }

    #[test]
    fn no_match_means_none() {
        assert_eq!(parse_match(r#"{"matches":[],"tagid":"x"}"#), None);
        assert_eq!(parse_match(r#"{"matches":[{"offset":1.0}]}"#), None);
        assert_eq!(parse_match("<html>"), None);
        assert_eq!(parse_match(""), None);
    }

    #[test]
    fn crc32_and_base64_match_known_values() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    fn word(bytes: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
    }

    #[test]
    fn signature_header_describes_the_clip() {
        let bytes = encode(&[], 95_418);
        assert_eq!(bytes.len(), 56);
        assert_eq!(word(&bytes, 0), 0xCAFE_2580);
        assert_eq!(word(&bytes, 4), crc32(&bytes[8..]));
        assert_eq!(word(&bytes, 8), 8);
        assert_eq!(word(&bytes, 12), 0x9411_9C00);
        assert_eq!(word(&bytes, 28), 3 << 27);
        assert_eq!(word(&bytes, 40), 95_418 + 3840);
        assert_eq!(word(&bytes, 44), 0x007C_0000);
        assert_eq!(word(&bytes, 48), 0x4000_0000);
    }

    #[test]
    fn peaks_are_grouped_by_band_with_long_gaps_escaped() {
        let peak = |pass, band, bin| Peak {
            pass,
            band,
            magnitude: 20_000,
            bin,
        };
        let bytes = encode(
            &[peak(10, 1, 9_000), peak(400, 1, 9_100), peak(5, 3, 40_000)],
            16_000,
        );
        // band 1: 5 bytes, then 0xFF + pass + 5 bytes = 15, padded to 16; band 3: 5 bytes padded to 8
        assert_eq!(word(&bytes, 56), 0x6003_0041);
        assert_eq!(word(&bytes, 60), 15);
        assert_eq!(bytes[64], 10);
        assert_eq!(bytes[69], 0xFF);
        assert_eq!(word(&bytes, 70), 400);
        assert_eq!(bytes[74], 0);
        assert_eq!(word(&bytes, 80), 0x6003_0043);
        assert_eq!(bytes.len(), 56 + 8 + 16 + 8 + 8);
        assert_eq!(word(&bytes, 8) as usize, bytes.len() - 48);
        assert_eq!(word(&bytes, 4), crc32(&bytes[8..]));
    }

    fn tone(hz: f64, secs: f64) -> Vec<i16> {
        (0..(secs * f64::from(SAMPLE_RATE)) as usize)
            .map(|i| {
                let t = i as f64 / f64::from(SAMPLE_RATE);
                (8000.0 * (2.0 * std::f64::consts::PI * hz * t).sin()) as i16
            })
            .collect()
    }

    #[test]
    fn a_steady_tone_gives_loud_peaks_at_its_frequency() {
        let found = peaks(&tone(1000.0, 3.0));
        let loudest = found.iter().map(|p| p.magnitude).max().unwrap();
        let loud: Vec<_> = found
            .iter()
            .filter(|p| p.magnitude > loudest - 3000)
            .collect();
        assert!(!loud.is_empty());
        for p in loud {
            assert_eq!(p.band, 1);
            let hz = f64::from(p.bin) / BIN_SCALE * HZ_PER_BIN;
            assert!((hz - 1000.0).abs() < 5.0, "peak at {hz} Hz");
        }
    }

    #[test]
    fn silence_and_too_short_clips_have_no_peaks() {
        assert!(peaks(&[0; 32_000]).is_empty());
        assert!(peaks(&[1000; 100]).is_empty());
        assert!(peaks(&[]).is_empty());
    }
}
