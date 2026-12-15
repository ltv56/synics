use std::ffi::c_void;
use std::sync::Mutex;
use std::sync::atomic::{AtomicIsize, Ordering};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, COLOR_WINDOW, DEFAULT_GUI_FONT, DT_LEFT, DT_NOPREFIX, DT_WORDBREAK, DrawTextW,
    EndPaint, FillRect, GetStockObject, HBRUSH, HGDIOBJ, InvalidateRect, PAINTSTRUCT, SelectObject,
    SetBkMode, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::WindowsAndMessaging::{
    CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, GetClientRect, IDC_ARROW, IsIconic,
    LoadCursorW, PostMessageW, RegisterClassW, SW_RESTORE, SW_SHOW, SWP_NOMOVE, SWP_NOZORDER,
    SetForegroundWindow, SetWindowPos, ShowWindow, WINDOW_STYLE, WM_APP, WM_DESTROY, WM_PAINT,
    WNDCLASSW, WS_CAPTION, WS_EX_APPWINDOW, WS_OVERLAPPED, WS_SYSMENU,
};
use windows::core::{Result, w};

use crate::engine::{TimingState, TimingView};

const WM_APP_TIMING: u32 = WM_APP + 10;

/// Client size in DIPs.
const WIDTH_DIP: i32 = 380;
const HEIGHT_DIP: i32 = 260;
const PAD_DIP: i32 = 16;

// One window at most, and the engine thread has to find it, hence statics.
static VIEW: Mutex<Option<TimingView>> = Mutex::new(None);
static WINDOW: AtomicIsize = AtomicIsize::new(0);

/// Called from the engine thread; the window repaints if it is open.
pub fn publish(view: TimingView) {
    if let Ok(mut guard) = VIEW.lock() {
        *guard = Some(view);
    }
    let raw = WINDOW.load(Ordering::Acquire);
    if raw != 0 {
        unsafe {
            let _ = PostMessageW(
                Some(HWND(raw as *mut c_void)),
                WM_APP_TIMING,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

/// Opens the window, or brings the open one to the front. UI thread only.
pub fn open() -> Result<()> {
    let raw = WINDOW.load(Ordering::Acquire);
    if raw != 0 {
        let hwnd = HWND(raw as *mut c_void);
        unsafe {
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            let _ = SetForegroundWindow(hwnd);
        }
        return Ok(());
    }

    let hinstance = unsafe { GetModuleHandleW(None)? };
    let class_name = w!("SynicsTimingWindow");
    let wc = WNDCLASSW {
        lpfnWndProc: Some(wnd_proc),
        hInstance: hinstance.into(),
        lpszClassName: class_name,
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW)? },
        hbrBackground: HBRUSH((COLOR_WINDOW.0 + 1) as isize as *mut c_void),
        ..Default::default()
    };
    // a second call fails with "class exists", which is fine
    unsafe {
        RegisterClassW(&wc);
    }

    let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU;
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_APPWINDOW,
            class_name,
            w!("synics — lyric timing"),
            style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            WIDTH_DIP,
            HEIGHT_DIP,
            None,
            None,
            Some(hinstance.into()),
            None,
        )?
    };
    WINDOW.store(hwnd.0 as isize, Ordering::Release);
    unsafe {
        fit_client_size(hwnd, style);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
    }
    Ok(())
}

/// Sizes the outer window so the client area is `WIDTH_DIP` x `HEIGHT_DIP` at the window's DPI.
unsafe fn fit_client_size(hwnd: HWND, style: WINDOW_STYLE) {
    unsafe {
        let dpi = GetDpiForWindow(hwnd).max(96);
        let scale = |dip: i32| (dip as u32 * dpi / 96) as i32;
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: scale(WIDTH_DIP),
            bottom: scale(HEIGHT_DIP),
        };
        let _ = AdjustWindowRectExForDpi(&mut rect, style, false, WS_EX_APPWINDOW, dpi);
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            rect.right - rect.left,
            rect.bottom - rect.top,
            SWP_NOMOVE | SWP_NOZORDER,
        );
    }
}

fn seconds(ms: i64) -> String {
    format!("{:+.1} s", ms as f64 / 1000.0)
}

fn describe(view: &TimingView) -> String {
    let status = match view.state {
        TimingState::Nothing => return "Nothing is playing.".into(),
        TimingState::Loading => "looking for lyrics…",
        TimingState::NoLyrics => "no synced lyrics found",
        TimingState::Listening => "listening to measure the timing…",
        TimingState::Ready => "lyrics ready",
    };
    let mut text = format!("{}\r\n{}\r\n{status}\r\n\r\n", view.title, view.artist);
    if view.browser {
        match view.auto_ms {
            Some(auto) => text.push_str(&format!("Auto-aligned: {}\r\n", seconds(auto))),
            None => text.push_str("Auto-aligned: not yet\r\n"),
        }
    }
    text.push_str(&format!("By hand: {}\r\n", seconds(view.manual_ms)));
    text.push_str(&format!("Total: {}", seconds(view.total_ms)));
    text
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_APP_TIMING => {
            unsafe {
                let _ = InvalidateRect(Some(hwnd), None, true);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            unsafe {
                let hdc = BeginPaint(hwnd, &mut ps);
                let dpi = GetDpiForWindow(hwnd).max(96) as i32;
                let mut rect = RECT::default();
                let _ = GetClientRect(hwnd, &mut rect);
                FillRect(
                    hdc,
                    &rect,
                    HBRUSH((COLOR_WINDOW.0 + 1) as isize as *mut c_void),
                );
                let pad = PAD_DIP * dpi / 96;
                rect.left += pad;
                rect.top += pad;
                rect.right -= pad;
                rect.bottom -= pad;
                SetBkMode(hdc, TRANSPARENT);
                SelectObject(hdc, GetStockObject(DEFAULT_GUI_FONT) as HGDIOBJ);
                let text = match VIEW.lock().ok().and_then(|g| g.clone()) {
                    Some(view) => describe(&view),
                    None => "Waiting for the first update…".into(),
                };
                let mut wide: Vec<u16> = text.encode_utf16().collect();
                DrawTextW(
                    hdc,
                    &mut wide,
                    &mut rect,
                    DT_LEFT | DT_WORDBREAK | DT_NOPREFIX,
                );
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            WINDOW.store(0, Ordering::Release);
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(state: TimingState, browser: bool, auto: Option<i64>) -> TimingView {
        TimingView {
            state,
            title: "Chờ chút".into(),
            artist: "Ngọt".into(),
            browser,
            auto_ms: auto,
            manual_ms: 500,
            total_ms: 500 + auto.unwrap_or(0),
        }
    }

    #[test]
    fn text_has_an_auto_row_only_for_browsers() {
        let spotify = describe(&view(TimingState::Ready, false, None));
        assert!(!spotify.contains("Auto-aligned"));
        let chrome = describe(&view(TimingState::Ready, true, Some(-2000)));
        assert!(chrome.contains("Auto-aligned: -2.0 s"));
        assert!(chrome.contains("Total: -1.5 s"));
    }

    #[test]
    fn text_for_nothing_playing_is_short() {
        assert_eq!(
            describe(&view(TimingState::Nothing, false, None)),
            "Nothing is playing."
        );
    }
}
