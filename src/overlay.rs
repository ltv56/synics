use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use windows::Foundation::Numerics::Vector2;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_FEATURE_LEVEL_DEFAULT, D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_SOFTWARE,
    D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
    D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_TRAILING,
    DWRITE_WORD_WRAPPING_WRAP, DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat,
    IDWriteTextLayout,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetMonitorInfoW,
    MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, SelectObject,
};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, RegisterHotKey, ReleaseCapture,
    SetCapture, UnregisterHotKey, VK_CONTROL, VK_LEFT, VK_MENU, VK_RIGHT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWL_EXSTYLE, GWLP_USERDATA,
    GetCursorPos, GetMessageW, GetWindowLongPtrW, HWND_TOPMOST, IDC_SIZEALL, KillTimer,
    LoadCursorW, PostMessageW, PostQuitMessage, RegisterClassW, RegisterWindowMessageW,
    SPI_GETWORKAREA, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_NOZORDER, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SetTimer, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, SystemParametersInfoW, TranslateMessage, ULW_ALPHA, UpdateLayeredWindow, WM_APP,
    WM_CAPTURECHANGED, WM_CONTEXTMENU, WM_DESTROY, WM_DPICHANGED, WM_HOTKEY, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_RBUTTONUP, WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{Result, w};

use crate::config::{self, Config};
use crate::engine::{self, Command, DisplayState, Event};
use crate::{timing_window, tray};

const WM_APP_UPDATE: u32 = WM_APP + 1;

const WM_APP_TIP: u32 = WM_APP + 3;
const IDLE_TIP: &str = "synics";

const TIMER_MODS: usize = 1;
const TIMER_FADE: usize = 2;
const TIMER_TOPMOST: usize = 3;
const HOTKEY_TOGGLE: i32 = 1;
const HOTKEY_EARLIER: i32 = 2;
const HOTKEY_LATER: i32 = 3;
// one press of Ctrl+Alt+Left/Right
const NUDGE_MS: i64 = 500;

const FADE_DURATION_MS: f32 = 180.0;
const FADE_START_ALPHA: f32 = 60.0;

const MARGIN_DIP: f32 = 16.0;
const PAD_X_DIP: f32 = 18.0;
const PAD_Y_DIP: f32 = 10.0;
const LINE_GAP_DIP: f32 = 4.0;
const CORNER_RADIUS_DIP: f32 = 16.0;
const MIN_MAX_WIDTH_DIP: f32 = 240.0;
const PRIMARY_FONT_DIP: f32 = 16.0;
const SECONDARY_FONT_DIP: f32 = 12.5;

struct DragState {
    start_cursor: POINT,
    start_anchor: (i32, i32),
}

struct UiState {
    cfg: Config,
    visible: bool,
    user_hidden: bool,
    click_through: bool,
    /// Off from the tray menu: the bar takes the mouse without Ctrl+Alt.
    allow_click_through: bool,
    last_size: (i32, i32),
    drag: Option<DragState>,
    fade_start: Option<Instant>,
}

struct WindowState {
    shared: Arc<Mutex<DisplayState>>,
    tip: Arc<Mutex<String>>,
    commands: Sender<Command>,
    /// Sent by Explorer after it restarts and loses every tray icon.
    taskbar_created: u32,
    renderer: Renderer,
    ui: RefCell<UiState>,
}

struct Renderer {
    _d2d_factory: ID2D1Factory,
    dwrite: IDWriteFactory,
    target: ID2D1DCRenderTarget,
    primary_fmt: IDWriteTextFormat,
    secondary_fmt: IDWriteTextFormat,
    dpi: Cell<f32>,
}

impl Renderer {
    fn new(dpi: f32) -> Result<Self> {
        unsafe {
            let d2d_factory: ID2D1Factory =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;

            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: dpi,
                dpiY: dpi,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            };
            let target = d2d_factory.CreateDCRenderTarget(&props)?;
            target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);

            let primary_fmt = dwrite.CreateTextFormat(
                w!("Segoe UI"),
                None,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                PRIMARY_FONT_DIP,
                w!(""),
            )?;
            primary_fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP)?;
            primary_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING)?;

            let secondary_fmt = dwrite.CreateTextFormat(
                w!("Segoe UI"),
                None,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                SECONDARY_FONT_DIP,
                w!(""),
            )?;
            secondary_fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP)?;
            secondary_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING)?;

            Ok(Self {
                _d2d_factory: d2d_factory,
                dwrite,
                target,
                primary_fmt,
                secondary_fmt,
                dpi: Cell::new(dpi),
            })
        }
    }

    fn set_dpi(&self, dpi: f32) {
        unsafe { self.target.SetDpi(dpi, dpi) };
        self.dpi.set(dpi);
    }

    fn make_layout(
        &self,
        text: &str,
        fmt: &IDWriteTextFormat,
        max_width: f32,
    ) -> Result<(IDWriteTextLayout, f32, f32)> {
        let wide: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            let layout = self
                .dwrite
                .CreateTextLayout(&wide, fmt, max_width, 1000.0)?;
            let mut metrics = Default::default();
            layout.GetMetrics(&mut metrics)?;
            let tight_w = metrics.widthIncludingTrailingWhitespace.ceil().max(1.0);
            let tight_h = metrics.height.ceil().max(1.0);
            Ok((layout, tight_w, tight_h))
        }
    }

    /// Render lines into the layered window with initial `alpha`, returning `(width_px, height_px)`.
    fn render_lines(
        &self,
        hwnd: HWND,
        primary: &str,
        secondary: Option<&str>,
        anchor: (i32, i32),
        alpha: u8,
    ) -> Result<(i32, i32)> {
        let scale = self.dpi.get() / 96.0;
        let work = monitor_work_area(POINT {
            x: anchor.0,
            y: anchor.1,
        });
        let work_w_dip = (work.right - work.left) as f32 / scale;
        let max_pill_w = (work_w_dip / 3.0).max(MIN_MAX_WIDTH_DIP);
        let max_text_w = (max_pill_w - PAD_X_DIP * 2.0).max(80.0);

        let (_, prim_w, prim_h) = self.make_layout(primary, &self.primary_fmt, max_text_w)?;
        let sec_measured = match secondary {
            Some(s) if !s.is_empty() => {
                let (_, w, h) = self.make_layout(s, &self.secondary_fmt, max_text_w)?;
                Some((s, w, h))
            }
            _ => None,
        };

        let content_w = match sec_measured {
            Some((_, sw, _)) => prim_w.max(sw).min(max_text_w),
            None => prim_w.min(max_text_w),
        };
        let content_h = match sec_measured {
            Some((_, _, sh)) => prim_h + LINE_GAP_DIP + sh,
            None => prim_h,
        };

        let (prim_layout, _, prim_h) = self.make_layout(primary, &self.primary_fmt, content_w)?;
        let sec_layout = match sec_measured {
            Some((s, _, _)) => Some(self.make_layout(s, &self.secondary_fmt, content_w)?.0),
            None => None,
        };

        let pill_w_dip = content_w + PAD_X_DIP * 2.0 + 2.0;
        let pill_h_dip = content_h + PAD_Y_DIP * 2.0 + 2.0;

        let w_px = (pill_w_dip * scale).ceil().max(1.0) as i32;
        let h_px = (pill_h_dip * scale).ceil().max(1.0) as i32;

        let (dst_x, dst_y) = clamp_origin(anchor, (w_px, h_px), work);

        unsafe {
            let mem_dc = CreateCompatibleDC(None);
            if mem_dc.is_invalid() {
                return Ok((w_px, h_px));
            }

            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w_px,
                    biHeight: -h_px,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut bits: *mut c_void = std::ptr::null_mut();
            let dib = CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0);
            let Ok(bitmap) = dib else {
                let _ = DeleteDC(mem_dc);
                return Ok((w_px, h_px));
            };
            let prev = SelectObject(mem_dc, bitmap.into());

            let draw_res = (|| -> Result<()> {
                let rc = RECT {
                    left: 0,
                    top: 0,
                    right: w_px,
                    bottom: h_px,
                };
                self.target.BindDC(mem_dc, &rc)?;
                self.target.BeginDraw();
                self.target.Clear(Some(&D2D1_COLOR_F {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: 0.0,
                }));

                let bg_brush = self.target.CreateSolidColorBrush(
                    &D2D1_COLOR_F {
                        r: 0.16,
                        g: 0.16,
                        b: 0.16,
                        a: 0.55,
                    },
                    None,
                )?;
                let prim_brush = self.target.CreateSolidColorBrush(
                    &D2D1_COLOR_F {
                        r: 1.0,
                        g: 1.0,
                        b: 1.0,
                        a: 0.96,
                    },
                    None,
                )?;
                let sec_brush = self.target.CreateSolidColorBrush(
                    &D2D1_COLOR_F {
                        r: 0.90,
                        g: 0.90,
                        b: 0.90,
                        a: 0.85,
                    },
                    None,
                )?;

                let radius = CORNER_RADIUS_DIP.min(pill_h_dip / 2.0);
                let pill = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: 1.0,
                        top: 1.0,
                        right: pill_w_dip - 1.0,
                        bottom: pill_h_dip - 1.0,
                    },
                    radiusX: radius,
                    radiusY: radius,
                };
                self.target.FillRoundedRectangle(&pill, &bg_brush);

                self.target.DrawTextLayout(
                    Vector2 {
                        x: PAD_X_DIP + 1.0,
                        y: PAD_Y_DIP + 1.0,
                    },
                    &prim_layout,
                    &prim_brush,
                    D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                );

                if let Some(ref sec) = sec_layout {
                    self.target.DrawTextLayout(
                        Vector2 {
                            x: PAD_X_DIP + 1.0,
                            y: PAD_Y_DIP + 1.0 + prim_h + LINE_GAP_DIP,
                        },
                        sec,
                        &sec_brush,
                        D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                    );
                }

                self.target.EndDraw(None, None)?;
                Ok(())
            })();

            if draw_res.is_ok() {
                let pt_dst = POINT { x: dst_x, y: dst_y };
                let size = SIZE { cx: w_px, cy: h_px };
                let pt_src = POINT { x: 0, y: 0 };
                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: alpha,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                };
                let _ = UpdateLayeredWindow(
                    hwnd,
                    None,
                    Some(&pt_dst),
                    Some(&size),
                    Some(mem_dc),
                    Some(&pt_src),
                    COLORREF(0),
                    Some(&blend),
                    ULW_ALPHA,
                );
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }

            SelectObject(mem_dc, prev);
            let _ = DeleteObject(bitmap.into());
            let _ = DeleteDC(mem_dc);

            draw_res.map(|()| (w_px, h_px))
        }
    }
}

fn default_work_area() -> RECT {
    let mut rc = RECT {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1040,
    };
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some((&mut rc as *mut RECT).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
    }
    rc
}

fn monitor_work_area(pt: POINT) -> RECT {
    unsafe {
        let monitor = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(monitor, &mut info).as_bool() {
            return info.rcWork;
        }
    }
    default_work_area()
}

fn current_anchor(cfg: &Config, dpi: f32) -> (i32, i32) {
    if let (Some(r), Some(b)) = (cfg.anchor_right, cfg.anchor_bottom) {
        return (r, b);
    }
    let work = default_work_area();
    let margin = (MARGIN_DIP * (dpi / 96.0)).round() as i32;
    (work.right - margin, work.bottom - margin)
}

fn clamp_origin(anchor: (i32, i32), size: (i32, i32), work: RECT) -> (i32, i32) {
    let x = (anchor.0 - size.0).clamp(work.left, (work.right - size.0).max(work.left));
    let y = (anchor.1 - size.1).clamp(work.top, (work.bottom - size.1).max(work.top));
    (x, y)
}

fn set_window_alpha(hwnd: HWND, alpha: u8) {
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: alpha,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    unsafe {
        let _ = UpdateLayeredWindow(
            hwnd,
            None,
            None,
            None,
            None,
            None,
            COLORREF(0),
            Some(&blend),
            ULW_ALPHA,
        );
    }
}

fn set_click_through(hwnd: HWND, enabled: bool) {
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let bit = WS_EX_TRANSPARENT.0 as isize;
        let next = if enabled { style | bit } else { style & !bit };
        if next != style {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next);
        }
    }
}

fn ctrl_alt_held() -> bool {
    unsafe {
        (GetAsyncKeyState(i32::from(VK_CONTROL.0)) as u16 & 0x8000) != 0
            && (GetAsyncKeyState(i32::from(VK_MENU.0)) as u16 & 0x8000) != 0
    }
}

fn refresh_overlay(hwnd: HWND, state: &WindowState, fade: bool) {
    let display = state
        .shared
        .lock()
        .map(|g| g.clone())
        .unwrap_or(DisplayState::Hidden);

    let (user_hidden, anchor) = {
        let ui = state.ui.borrow();
        (
            ui.user_hidden,
            current_anchor(&ui.cfg, state.renderer.dpi.get()),
        )
    };

    if user_hidden {
        {
            let mut ui = state.ui.borrow_mut();
            ui.visible = false;
            ui.fade_start = None;
        }
        unsafe {
            let _ = KillTimer(Some(hwnd), TIMER_FADE);
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
        return;
    }

    match display {
        DisplayState::Hidden => {
            {
                let mut ui = state.ui.borrow_mut();
                ui.visible = false;
                ui.fade_start = None;
            }
            unsafe {
                let _ = KillTimer(Some(hwnd), TIMER_FADE);
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
        }
        DisplayState::Lines { primary, secondary } => {
            let start_alpha = if fade { FADE_START_ALPHA as u8 } else { 255 };
            if let Ok(size) = state.renderer.render_lines(
                hwnd,
                &primary,
                secondary.as_deref(),
                anchor,
                start_alpha,
            ) {
                let mut ui = state.ui.borrow_mut();
                ui.visible = true;
                ui.last_size = size;
                ui.fade_start = if fade { Some(Instant::now()) } else { None };
            }
            if fade {
                unsafe {
                    let _ = SetTimer(Some(hwnd), TIMER_FADE, 16, None);
                }
            }
        }
    }
}

fn current_tip(state: &WindowState) -> String {
    state
        .tip
        .lock()
        .map(|t| t.clone())
        .unwrap_or_else(|_| IDLE_TIP.into())
}

fn toggle_bar(hwnd: HWND, state: &WindowState) {
    {
        let mut ui = state.ui.borrow_mut();
        ui.user_hidden = !ui.user_hidden;
        let _ = state.commands.send(Command::SetLyrics(!ui.user_hidden));
    }
    refresh_overlay(hwnd, state, false);
}

fn on_tray_menu(hwnd: HWND, state: &WindowState) {
    // the menu runs its own message loop, so no borrow may be held across it
    let (hidden, allow) = {
        let ui = state.ui.borrow();
        (ui.user_hidden, ui.allow_click_through)
    };
    match tray::menu(hwnd, hidden, allow) {
        Ok(Some(tray::Command::ToggleBar)) => toggle_bar(hwnd, state),
        Ok(Some(tray::Command::ToggleClickThrough)) => {
            {
                let mut ui = state.ui.borrow_mut();
                ui.allow_click_through = !allow;
                ui.click_through = !allow;
            }
            set_click_through(hwnd, !allow);
        }
        Ok(Some(tray::Command::Settings)) => {
            if let Err(e) = timing_window::open(state.commands.clone()) {
                eprintln!("timing window failed: {e}");
            }
        }
        Ok(Some(tray::Command::Quit)) => unsafe {
            let _ = DestroyWindow(hwnd);
        },
        Ok(None) => {}
        Err(e) => eprintln!("tray menu failed: {e}"),
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const WindowState;
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let state = unsafe { &*ptr };

    if msg == state.taskbar_created {
        tray::add(hwnd, &current_tip(state));
        return LRESULT(0);
    }

    match msg {
        WM_APP_TIP => {
            tray::set_tip(hwnd, &current_tip(state));
            LRESULT(0)
        }
        tray::WM_TRAY => {
            if matches!(lparam.0 as u32, WM_RBUTTONUP | WM_CONTEXTMENU) {
                on_tray_menu(hwnd, state);
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            state.renderer.set_dpi((wparam.0 & 0xFFFF) as f32);
            // this can arrive in the middle of a render, so redraw afterwards
            unsafe {
                let _ = PostMessageW(Some(hwnd), WM_APP_UPDATE, WPARAM(0), LPARAM(0));
            }
            LRESULT(0)
        }
        WM_APP_UPDATE => {
            refresh_overlay(hwnd, state, true);
            LRESULT(0)
        }
        WM_HOTKEY => {
            match wparam.0 as i32 {
                HOTKEY_TOGGLE => toggle_bar(hwnd, state),
                HOTKEY_EARLIER => {
                    let _ = state.commands.send(Command::Nudge(NUDGE_MS));
                }
                HOTKEY_LATER => {
                    let _ = state.commands.send(Command::Nudge(-NUDGE_MS));
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_TIMER => {
            match wparam.0 {
                TIMER_MODS => {
                    let (visible, dragging, desired_ct) = {
                        let ui = state.ui.borrow();
                        let want_ct =
                            ui.allow_click_through && !ctrl_alt_held() && ui.drag.is_none();
                        (ui.visible, ui.drag.is_some(), want_ct)
                    };
                    if visible && !dragging {
                        let changed = {
                            let mut ui = state.ui.borrow_mut();
                            if ui.click_through != desired_ct {
                                ui.click_through = desired_ct;
                                true
                            } else {
                                false
                            }
                        };
                        if changed {
                            set_click_through(hwnd, desired_ct);
                        }
                    }
                }
                TIMER_FADE => {
                    let fade_start = state.ui.borrow().fade_start;
                    if let Some(start) = fade_start {
                        let t = (start.elapsed().as_secs_f32() * 1000.0 / FADE_DURATION_MS)
                            .clamp(0.0, 1.0);
                        // cubic ease-out
                        let eased = 1.0 - (1.0 - t).powi(3);
                        let alpha = (FADE_START_ALPHA + (255.0 - FADE_START_ALPHA) * eased)
                            .round()
                            .clamp(0.0, 255.0) as u8;
                        set_window_alpha(hwnd, alpha);
                        if t >= 1.0 {
                            state.ui.borrow_mut().fade_start = None;
                            unsafe {
                                let _ = KillTimer(Some(hwnd), TIMER_FADE);
                            }
                        }
                    } else {
                        unsafe {
                            let _ = KillTimer(Some(hwnd), TIMER_FADE);
                        }
                    }
                }
                TIMER_TOPMOST => {
                    let visible = state.ui.borrow().visible;
                    if visible {
                        unsafe {
                            let _ = SetWindowPos(
                                hwnd,
                                Some(HWND_TOPMOST),
                                0,
                                0,
                                0,
                                0,
                                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                            );
                        }
                    }
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let mut cursor = POINT::default();
            if unsafe { GetCursorPos(&mut cursor) }.is_ok() {
                {
                    let mut ui = state.ui.borrow_mut();
                    let anchor = current_anchor(&ui.cfg, state.renderer.dpi.get());
                    ui.drag = Some(DragState {
                        start_cursor: cursor,
                        start_anchor: anchor,
                    });
                }
                unsafe {
                    SetCapture(hwnd);
                }
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let move_pos = {
                let mut ui = state.ui.borrow_mut();
                if let Some(ref drag) = ui.drag {
                    let mut cursor = POINT::default();
                    if unsafe { GetCursorPos(&mut cursor) }.is_ok() {
                        let dx = cursor.x - drag.start_cursor.x;
                        let dy = cursor.y - drag.start_cursor.y;
                        let new_anchor = (drag.start_anchor.0 + dx, drag.start_anchor.1 + dy);
                        let work = monitor_work_area(cursor);
                        let (x, y) = clamp_origin(new_anchor, ui.last_size, work);
                        ui.cfg.anchor_right = Some(x + ui.last_size.0);
                        ui.cfg.anchor_bottom = Some(y + ui.last_size.1);
                        Some((x, y))
                    } else {
                        None
                    }
                } else {
                    None
                }
            };
            if let Some((x, y)) = move_pos {
                unsafe {
                    let _ = SetWindowPos(
                        hwnd,
                        None,
                        x,
                        y,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let to_save = {
                let mut ui = state.ui.borrow_mut();
                if ui.drag.take().is_some() {
                    Some(ui.cfg.clone())
                } else {
                    None
                }
            };
            if let Some(cfg) = to_save {
                unsafe {
                    let _ = ReleaseCapture();
                }
                config::save(&cfg);
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            state.ui.borrow_mut().drag = None;
            LRESULT(0)
        }
        WM_DESTROY => {
            tray::remove(hwnd);
            unsafe {
                for id in [HOTKEY_TOGGLE, HOTKEY_EARLIER, HOTKEY_LATER] {
                    let _ = UnregisterHotKey(Some(hwnd), id);
                }
                let _ = KillTimer(Some(hwnd), TIMER_MODS);
                let _ = KillTimer(Some(hwnd), TIMER_FADE);
                let _ = KillTimer(Some(hwnd), TIMER_TOPMOST);
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

pub fn run() -> Result<()> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
    }

    let result = run_inner();

    unsafe {
        CoUninitialize();
    }
    result
}

fn run_inner() -> Result<()> {
    let hinstance = unsafe { GetModuleHandleW(None)? };
    let class_name = w!("SynicsOverlayWindow");

    let wc = WNDCLASSW {
        lpfnWndProc: Some(wnd_proc),
        hInstance: hinstance.into(),
        lpszClassName: class_name,
        // without one, the "app starting" cursor stays while over the bar
        hCursor: unsafe { LoadCursorW(None, IDC_SIZEALL)? },
        ..Default::default()
    };
    unsafe {
        RegisterClassW(&wc);
    }

    let ex_style =
        WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
    let hwnd = unsafe {
        CreateWindowExW(
            ex_style,
            class_name,
            w!("synics"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(hinstance.into()),
            None,
        )?
    };

    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96) as f32;
    let renderer = Renderer::new(dpi)?;
    let shared = Arc::new(Mutex::new(DisplayState::Hidden));
    let cfg = config::load();

    let tip = Arc::new(Mutex::new(IDLE_TIP.to_string()));
    let (commands, engine_commands) = std::sync::mpsc::channel();
    let state = Box::new(WindowState {
        shared: Arc::clone(&shared),
        tip: Arc::clone(&tip),
        commands,
        taskbar_created: unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) },
        renderer,
        ui: RefCell::new(UiState {
            cfg,
            visible: false,
            user_hidden: false,
            click_through: true,
            allow_click_through: true,
            last_size: (1, 1),
            drag: None,
            fade_start: None,
        }),
    });
    let state_ptr = Box::into_raw(state);
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
        let _ = SetTimer(Some(hwnd), TIMER_MODS, 120, None);
        let _ = SetTimer(Some(hwnd), TIMER_TOPMOST, 1000, None);
        let _ = RegisterHotKey(
            Some(hwnd),
            HOTKEY_TOGGLE,
            MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
            u32::from(b'L'),
        );
        // no NOREPEAT: holding the key keeps nudging
        for (id, key) in [(HOTKEY_EARLIER, VK_RIGHT), (HOTKEY_LATER, VK_LEFT)] {
            if RegisterHotKey(Some(hwnd), id, MOD_CONTROL | MOD_ALT, u32::from(key.0)).is_err() {
                eprintln!("hotkey Ctrl+Alt+Arrow is taken by another program");
            }
        }
    }

    let hwnd_raw = hwnd.0 as usize;
    let engine_shared = Arc::clone(&shared);
    std::thread::spawn(move || {
        let mut song = String::new();
        let post = move |msg| unsafe {
            let _ = PostMessageW(
                Some(HWND(hwnd_raw as *mut c_void)),
                msg,
                WPARAM(0),
                LPARAM(0),
            );
        };
        let set_tip = |text: String| {
            if let Ok(mut guard) = tip.lock() {
                *guard = text;
            }
            post(WM_APP_TIP);
        };
        let result = engine::run(
            |ev| match ev {
                Event::TrackChanged { title, artist } => {
                    song = format!("{title} — {artist}");
                    set_tip(song.clone());
                }
                Event::LyricsStatus(status) => set_tip(format!("{song}\n{status}")),
                Event::Display(display) => {
                    if let Ok(mut guard) = engine_shared.lock() {
                        *guard = display;
                    }
                    post(WM_APP_UPDATE);
                }
                Event::Timing(view) => timing_window::publish(view),
            },
            engine_commands,
        );
        if let Err(e) = result {
            set_tip(format!("synics stopped: {e}"));
        }
    });
    tray::add(hwnd, IDLE_TIP);

    let mut msg = Default::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        drop(Box::from_raw(state_ptr));
    }

    Ok(())
}
