use std::mem::size_of;
use std::sync::OnceLock;

use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFY_ICON_MESSAGE,
    NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconFromResourceEx, CreatePopupMenu, DestroyMenu, GetCursorPos, HICON,
    LR_DEFAULTSIZE, MF_CHECKED, MF_SEPARATOR, MF_STRING, PostMessageW, SetForegroundWindow,
    TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, WM_APP, WM_NULL,
};
use windows::core::{PCWSTR, Result, w};

pub const WM_TRAY: u32 = WM_APP + 2;

const ICON_ID: u32 = 1;
const ICON_PNG: &[u8] = include_bytes!("../assets/note.png");
const ICON_VERSION: u32 = 0x0003_0000;

#[derive(Clone, Copy)]
pub enum Command {
    ToggleBar = 1,
    ToggleClickThrough = 2,
    Quit = 3,
    Settings = 4,
}

/// Cut `text` to what the tooltip holds, without splitting a character.
fn tip(text: &str) -> [u16; 128] {
    let mut out = [0u16; 128];
    let mut len = 0;
    for c in text.chars() {
        if len + c.len_utf16() > out.len() - 1 {
            break;
        }
        len += c.encode_utf16(&mut out[len..]).len();
    }
    out
}

fn icon() -> HICON {
    static ICON: OnceLock<usize> = OnceLock::new();
    let raw = *ICON.get_or_init(|| {
        let made =
            unsafe { CreateIconFromResourceEx(ICON_PNG, true, ICON_VERSION, 0, 0, LR_DEFAULTSIZE) };
        // a failed load only leaves the icon blank
        made.unwrap_or_default().0 as usize
    });
    HICON(raw as *mut _)
}

fn notify(hwnd: HWND, action: NOTIFY_ICON_MESSAGE, text: &str) {
    let data = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: ICON_ID,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: WM_TRAY,
        hIcon: icon(),
        szTip: tip(text),
        ..Default::default()
    };
    let ok = unsafe { Shell_NotifyIconW(action, &data) };
    if !ok.as_bool() {
        eprintln!("tray icon update failed (action {})", action.0);
    }
}

pub fn add(hwnd: HWND, text: &str) {
    notify(hwnd, NIM_ADD, text);
}

pub fn set_tip(hwnd: HWND, text: &str) {
    notify(hwnd, NIM_MODIFY, text);
}

pub fn remove(hwnd: HWND) {
    notify(hwnd, NIM_DELETE, "");
}

/// Show the tray menu at the cursor and wait for a choice.
pub fn menu(hwnd: HWND, bar_hidden: bool, click_through: bool) -> Result<Option<Command>> {
    let checked = |on| if on { MF_CHECKED } else { Default::default() };
    unsafe {
        let menu = CreatePopupMenu()?;
        let item = |flags, id: Command, label: PCWSTR| {
            AppendMenuW(menu, MF_STRING | flags, id as usize, label)
        };
        let picked = (|| -> Result<i32> {
            item(
                checked(!bar_hidden),
                Command::ToggleBar,
                w!("Show lyrics\tCtrl+Alt+L"),
            )?;
            item(
                checked(click_through),
                Command::ToggleClickThrough,
                w!("Click through"),
            )?;
            AppendMenuW(menu, MF_SEPARATOR, 0, None)?;
            item(Default::default(), Command::Settings, w!("Settings…"))?;
            item(Default::default(), Command::Quit, w!("Quit"))?;

            let mut at = POINT::default();
            GetCursorPos(&mut at)?;
            // without these two calls the menu does not close on an outside click
            let _ = SetForegroundWindow(hwnd);
            let picked = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
                at.x,
                at.y,
                None,
                hwnd,
                None,
            );
            PostMessageW(Some(hwnd), WM_NULL, Default::default(), Default::default())?;
            Ok(picked.0)
        })();
        let _ = DestroyMenu(menu);
        Ok([
            Command::ToggleBar,
            Command::ToggleClickThrough,
            Command::Settings,
            Command::Quit,
        ]
        .into_iter()
        .find(|c| Ok(*c as i32) == picked.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_tooltip_is_cut_before_a_split_character() {
        let text = format!("{}😀", "a".repeat(126));
        let out = tip(&text);
        assert_eq!(out[125], u16::from(b'a'));
        assert_eq!(out[126], 0);
        assert_eq!(out[127], 0);
    }
}
