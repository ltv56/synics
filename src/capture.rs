//! Records what one browser plays, through WASAPI process loopback (Windows 10 build 20348 or later).
//! Other programs' sound is left out, so a song in Spotify can't spoil a video's clip.

use std::mem::{ManuallyDrop, size_of};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Media::Audio::{
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_LOOPBACK,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, AUDIOCLIENT_ACTIVATION_PARAMS,
    AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK, ActivateAudioInterfaceAsync,
    IActivateAudioInterfaceAsyncOperation, IActivateAudioInterfaceCompletionHandler,
    IActivateAudioInterfaceCompletionHandler_Impl, IAudioCaptureClient, IAudioClient,
    PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE, VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
    WAVE_FORMAT_PCM, WAVEFORMATEX,
};
use windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
};
use windows::Win32::System::Com::{
    BLOB, COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize, IAgileObject, IAgileObject_Impl,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Variant::VT_BLOB;
use windows::core::{Interface, Ref, implement};

/// What Shazam wants: 16 kHz, mono.
pub const SAMPLE_RATE: u32 = 16_000;

const BROWSERS: [&str; 6] = [
    "chrome.exe",
    "msedge.exe",
    "firefox.exe",
    "brave.exe",
    "opera.exe",
    "vivaldi.exe",
];
const ACTIVATE_TIMEOUT: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(20);

pub struct Clip {
    pub samples: Vec<i16>,
    /// When recording began, to place the clip on the player's timeline.
    pub started: Instant,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proc {
    pub pid: u32,
    pub parent: u32,
    pub exe: String,
}

/// The process that started the browser: the one whose parent isn't another process of the same program.
fn main_process(procs: &[Proc], exe: &str) -> Option<u32> {
    let same = |p: &&Proc| p.exe.eq_ignore_ascii_case(exe);
    procs
        .iter()
        .filter(same)
        .find(|p| !procs.iter().filter(same).any(|q| q.pid == p.parent))
        .map(|p| p.pid)
}

/// The browser a media session belongs to, from its app id. Other players are not browsers.
pub fn browser_exe(app_id: &str) -> Option<&'static str> {
    const IDS: [(&str, &str); 6] = [
        ("chrome", "chrome.exe"),
        ("edge", "msedge.exe"),
        ("vivaldi", "vivaldi.exe"),
        ("brave", "brave.exe"),
        ("opera", "opera.exe"),
        ("firefox", "firefox.exe"),
    ];
    let id = app_id.to_lowercase();
    IDS.iter()
        .find(|(key, _)| id.contains(key))
        .map(|(_, exe)| *exe)
}

/// Pid of the named browser, or of the first known browser that is running.
pub fn browser_pid(exe: Option<&str>) -> Option<u32> {
    let procs = processes();
    match exe {
        Some(exe) => main_process(&procs, exe),
        None => BROWSERS.iter().find_map(|exe| main_process(&procs, exe)),
    }
}

fn processes() -> Vec<Proc> {
    let mut out = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return out;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut more = Process32FirstW(snap, &mut entry).is_ok();
        while more {
            let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(0);
            out.push(Proc {
                pid: entry.th32ProcessID,
                parent: entry.th32ParentProcessID,
                exe: String::from_utf16_lossy(&entry.szExeFile[..len]),
            });
            more = Process32NextW(snap, &mut entry).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    out
}

#[implement(IActivateAudioInterfaceCompletionHandler, IAgileObject)]
struct Done(mpsc::Sender<()>);

impl IActivateAudioInterfaceCompletionHandler_Impl for Done_Impl {
    fn ActivateCompleted(
        &self,
        _operation: Ref<IActivateAudioInterfaceAsyncOperation>,
    ) -> windows::core::Result<()> {
        let _ = self.0.send(());
        Ok(())
    }
}

impl IAgileObject_Impl for Done_Impl {}

struct ComGuard;

impl Drop for ComGuard {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

fn activate(pid: u32) -> windows::core::Result<IAudioClient> {
    let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        ..Default::default()
    };
    params.Anonymous.ProcessLoopbackParams.TargetProcessId = pid;
    params.Anonymous.ProcessLoopbackParams.ProcessLoopbackMode =
        PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE;

    // the blob points at `params`, which isn't COM memory, so this must never be cleared or dropped
    let variant = ManuallyDrop::new(PROPVARIANT {
        Anonymous: PROPVARIANT_0 {
            Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                vt: VT_BLOB,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: PROPVARIANT_0_0_0 {
                    blob: BLOB {
                        cbSize: size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
                        pBlobData: (&raw mut params).cast(),
                    },
                },
            }),
        },
    });

    let (tx, rx) = mpsc::channel();
    let handler: IActivateAudioInterfaceCompletionHandler = Done(tx).into();
    let operation = unsafe {
        ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&*variant),
            &handler,
        )?
    };
    rx.recv_timeout(ACTIVATE_TIMEOUT)
        .map_err(|_| windows::core::Error::from(windows::Win32::Foundation::E_FAIL))?;

    let mut result = windows::core::HRESULT(0);
    let mut client = None;
    unsafe { operation.GetActivateResult(&mut result, &mut client)? };
    result.ok()?;
    client
        .ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_POINTER))?
        .cast()
}

/// Records `length` of whatever the browser with `pid` plays, or less if `stop` gets set.
/// Silence yields no samples at all.
pub fn record(pid: u32, length: Duration, stop: &AtomicBool) -> windows::core::Result<Clip> {
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
    let _com = ComGuard;

    let client = activate(pid)?;
    let format = WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_PCM as u16,
        nChannels: 1,
        nSamplesPerSec: SAMPLE_RATE,
        nAvgBytesPerSec: SAMPLE_RATE * 2,
        nBlockAlign: 2,
        wBitsPerSample: 16,
        cbSize: 0,
    };
    unsafe {
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_LOOPBACK
                | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
            10_000_000,
            0,
            &format,
            None,
        )?;
    }
    let capture: IAudioCaptureClient = unsafe { client.GetService()? };

    let started = Instant::now();
    unsafe { client.Start()? };
    let mut samples = Vec::new();
    while started.elapsed() < length && !stop.load(Ordering::Relaxed) {
        unsafe {
            while capture.GetNextPacketSize()? > 0 {
                let mut data = std::ptr::null_mut();
                let mut frames = 0;
                let mut flags = 0;
                capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                let silent = flags & 2 != 0; // AUDCLNT_BUFFERFLAGS_SILENT
                if silent {
                    samples.resize(samples.len() + frames as usize, 0);
                } else {
                    let pcm = std::slice::from_raw_parts(data.cast::<i16>(), frames as usize);
                    samples.extend_from_slice(pcm);
                }
                capture.ReleaseBuffer(frames)?;
            }
        }
        std::thread::sleep(POLL);
    }
    unsafe { client.Stop()? };
    Ok(Clip { samples, started })
}

/// 16-bit mono PCM in a WAV container.
pub fn wav(samples: &[i16]) -> Vec<u8> {
    let data_len = samples.len() as u32 * 2;
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    out.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(pid: u32, parent: u32, exe: &str) -> Proc {
        Proc {
            pid,
            parent,
            exe: exe.into(),
        }
    }

    #[test]
    fn main_process_is_the_one_not_started_by_its_own_kind() {
        let procs = [
            p(10, 1, "explorer.exe"),
            p(200, 100, "chrome.exe"),
            p(100, 10, "chrome.exe"),
            p(300, 200, "chrome.exe"),
        ];
        assert_eq!(main_process(&procs, "CHROME.EXE"), Some(100));
        assert_eq!(main_process(&procs, "msedge.exe"), None);
    }

    #[test]
    fn browser_is_told_from_the_app_id() {
        assert_eq!(browser_exe("Chrome"), Some("chrome.exe"));
        assert_eq!(browser_exe("MSEdge"), Some("msedge.exe"));
        assert_eq!(browser_exe("Vivaldi.ABC123"), Some("vivaldi.exe"));
        assert_eq!(browser_exe("firefox-308046B0AF4A39CB"), Some("firefox.exe"));
        assert_eq!(browser_exe("Spotify.exe"), None);
        assert_eq!(browser_exe(""), None);
    }

    #[test]
    fn wav_has_a_header_matching_the_data() {
        let bytes = wav(&[1, -2, 3]);
        assert_eq!(bytes.len(), 44 + 6);
        assert_eq!(&bytes[..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 36 + 6);
        assert_eq!(
            u32::from_le_bytes(bytes[24..28].try_into().unwrap()),
            16_000
        );
        assert_eq!(u32::from_le_bytes(bytes[40..44].try_into().unwrap()), 6);
        assert_eq!(i16::from_le_bytes(bytes[46..48].try_into().unwrap()), -2);
    }
}
