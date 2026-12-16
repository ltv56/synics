use std::cell::Cell;
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::Mutex;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::mpsc::Sender;

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_ALIASED, D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_FEATURE_LEVEL_DEFAULT, D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT,
    D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT, D2D1CreateFactory, ID2D1DCRenderTarget,
    ID2D1Factory, ID2D1SolidColorBrush,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TRIMMING,
    DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING, DWRITE_WORD_WRAPPING_NO_WRAP,
    DWRITE_WORD_WRAPPING_WRAP, DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat,
};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, HDC, InvalidateRect, PAINTSTRUCT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, GWLP_USERDATA, GetClientRect,
    GetWindowLongPtrW, IDC_ARROW, IsIconic, LoadCursorW, PostMessageW, RegisterClassW, SW_RESTORE,
    SW_SHOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, SetForegroundWindow, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, WINDOW_STYLE, WM_APP, WM_CAPTURECHANGED, WM_DPICHANGED,
    WM_ERASEBKGND, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCDESTROY, WM_PAINT,
    WM_SETTINGCHANGE, WNDCLASSW, WS_CAPTION, WS_EX_APPWINDOW, WS_OVERLAPPED, WS_SYSMENU,
};
use windows::core::{BOOL, Result, w};

use crate::engine::{Command, TimingState, TimingView};
use crate::timing_layout::{self as ui, Button, Content, Layout, Rect};

const WM_APP_TIMING: u32 = WM_APP + 10;
const WM_MOUSELEAVE: u32 = 0x02A3;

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

fn current_view() -> TimingView {
    VIEW.lock()
        .ok()
        .and_then(|g| g.clone())
        .unwrap_or(TimingView {
            state: TimingState::Nothing,
            title: String::new(),
            artist: String::new(),
            app: String::new(),
            browser: false,
            auto_ms: None,
            manual_ms: 0,
            total_ms: 0,
            line: String::new(),
            next_line: String::new(),
        })
}

/// What a frame needs, worked out from the latest view.
fn frame() -> (Content, Layout) {
    let content = ui::content(&current_view());
    let layout = ui::layout(content.peek.is_some(), content.auto.is_some());
    (content, layout)
}

// ---- colours ----

#[derive(Clone, Copy)]
struct Rgba(u8, u8, u8, f32);

impl Rgba {
    fn d2d(self) -> D2D1_COLOR_F {
        D2D1_COLOR_F {
            r: self.0 as f32 / 255.0,
            g: self.1 as f32 / 255.0,
            b: self.2 as f32 / 255.0,
            a: self.3,
        }
    }

    fn with_alpha(self, a: f32) -> Self {
        Self(self.0, self.1, self.2, (self.3 * a).min(1.0))
    }

    fn colorref(self) -> COLORREF {
        COLORREF(u32::from(self.0) | u32::from(self.1) << 8 | u32::from(self.2) << 16)
    }
}

struct Palette {
    dark: bool,
    bg: Rgba,
    surf: Rgba,
    surf2: Rgba,
    ink: Rgba,
    mute: Rgba,
    acc: Rgba,
    soft: Rgba,
    good: Rgba,
}

fn palette(dark: bool) -> Palette {
    if dark {
        Palette {
            dark,
            bg: Rgba(0x23, 0x27, 0x30, 1.0),
            surf: Rgba(255, 255, 255, 0.05),
            surf2: Rgba(255, 255, 255, 0.09),
            ink: Rgba(0xf4, 0xf5, 0xf8, 1.0),
            mute: Rgba(0xa6, 0xad, 0xbb, 1.0),
            acc: Rgba(0x8a, 0xb4, 0xff, 1.0),
            soft: Rgba(0x8a, 0xb4, 0xff, 0.14),
            good: Rgba(0x86, 0xe3, 0xab, 1.0),
        }
    } else {
        Palette {
            dark,
            bg: Rgba(0xf0, 0xf2, 0xf9, 1.0),
            surf: Rgba(255, 255, 255, 0.9),
            surf2: Rgba(255, 255, 255, 1.0),
            ink: Rgba(0x1b, 0x1e, 0x27, 1.0),
            mute: Rgba(0x5f, 0x66, 0x77, 1.0),
            acc: Rgba(0x3b, 0x6c, 0xf0, 1.0),
            soft: Rgba(0x3b, 0x6c, 0xf0, 0.12),
            good: Rgba(0x17, 0x80, 0x3f, 1.0),
        }
    }
}

/// Windows' "app mode" setting; dark when it cannot be read.
fn system_is_dark() -> bool {
    let mut data = 1u32;
    let mut size = size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut data as *mut u32 as *mut c_void),
            Some(&mut size),
        )
    };
    status.is_err() || data == 0
}

/// Colours the title bar like the body. Older Windows ignores what it does not know.
fn style_title_bar(hwnd: HWND, pal: &Palette) {
    let dark = BOOL::from(pal.dark);
    let bg = pal.bg.colorref();
    let ink = pal.ink.colorref();
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const BOOL as *const c_void,
            size_of::<BOOL>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_CAPTION_COLOR,
            &bg as *const COLORREF as *const c_void,
            size_of::<COLORREF>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_TEXT_COLOR,
            &ink as *const COLORREF as *const c_void,
            size_of::<COLORREF>() as u32,
        );
    }
}

// ---- drawing ----

struct Fonts {
    title: IDWriteTextFormat,
    small: IDWriteTextFormat,
    chip: IDWriteTextFormat,
    peek: IDWriteTextFormat,
    glyph: IDWriteTextFormat,
    big: IDWriteTextFormat,
    centered: IDWriteTextFormat,
    button: IDWriteTextFormat,
    note: IDWriteTextFormat,
}

struct WindowData {
    commands: Sender<Command>,
    factory: ID2D1Factory,
    dwrite: IDWriteFactory,
    fonts: Fonts,
    dark: Cell<bool>,
    hover: Cell<Option<Button>>,
    pressed: Cell<Option<Button>>,
    tracking: Cell<bool>,
}

fn make_format(
    dwrite: &IDWriteFactory,
    size: f32,
    weight: DWRITE_FONT_WEIGHT,
    align: DWRITE_TEXT_ALIGNMENT,
    wrap: DWRITE_WORD_WRAPPING,
) -> Result<IDWriteTextFormat> {
    unsafe {
        let fmt = dwrite.CreateTextFormat(
            w!("Segoe UI"),
            None,
            weight,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            size,
            w!(""),
        )?;
        fmt.SetTextAlignment(align)?;
        fmt.SetWordWrapping(wrap)?;
        fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
        if wrap == DWRITE_WORD_WRAPPING_NO_WRAP {
            let trimming = DWRITE_TRIMMING {
                granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                ..Default::default()
            };
            fmt.SetTrimming(&trimming, &dwrite.CreateEllipsisTrimmingSign(&fmt)?)?;
        }
        Ok(fmt)
    }
}

impl WindowData {
    fn new(commands: Sender<Command>) -> Result<Self> {
        unsafe {
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let lead = DWRITE_TEXT_ALIGNMENT_LEADING;
            let mid = DWRITE_TEXT_ALIGNMENT_CENTER;
            let (no_wrap, wrap) = (DWRITE_WORD_WRAPPING_NO_WRAP, DWRITE_WORD_WRAPPING_WRAP);
            let (normal, semi) = (DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD);
            let fonts = Fonts {
                title: make_format(&dwrite, 14.0, semi, lead, no_wrap)?,
                small: make_format(&dwrite, 12.0, normal, lead, no_wrap)?,
                chip: make_format(&dwrite, 11.0, semi, mid, no_wrap)?,
                peek: make_format(&dwrite, 15.0, semi, lead, no_wrap)?,
                glyph: make_format(&dwrite, 22.0, normal, mid, no_wrap)?,
                big: make_format(&dwrite, 38.0, semi, mid, no_wrap)?,
                centered: make_format(&dwrite, 12.0, normal, mid, no_wrap)?,
                button: make_format(&dwrite, 13.0, normal, mid, no_wrap)?,
                note: make_format(&dwrite, 12.0, normal, mid, wrap)?,
            };
            Ok(Self {
                commands,
                factory,
                dwrite,
                fonts,
                dark: Cell::new(system_is_dark()),
                hover: Cell::new(None),
                pressed: Cell::new(None),
                tracking: Cell::new(false),
            })
        }
    }

    fn text_width(&self, text: &str, fmt: &IDWriteTextFormat) -> f32 {
        let wide: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            let Ok(layout) = self.dwrite.CreateTextLayout(&wide, fmt, 1000.0, 100.0) else {
                return 0.0;
            };
            let mut metrics = Default::default();
            match layout.GetMetrics(&mut metrics) {
                Ok(()) => metrics.widthIncludingTrailingWhitespace,
                Err(_) => 0.0,
            }
        }
    }

    fn paint(&self, hwnd: HWND, hdc: HDC) -> Result<()> {
        let pal = palette(self.dark.get());
        let (content, layout) = frame();
        let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96) as f32;

        let props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: dpi,
            dpiY: dpi,
            usage: D2D1_RENDER_TARGET_USAGE_NONE,
            minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
        };
        let mut client = RECT::default();
        unsafe {
            GetClientRect(hwnd, &mut client)?;
            let target = self.factory.CreateDCRenderTarget(&props)?;
            target.BindDC(hdc, &client)?;
            let brush = target.CreateSolidColorBrush(&pal.bg.d2d(), None)?;
            target.BeginDraw();
            target.Clear(Some(&pal.bg.d2d()));
            let pen = Pen {
                target: &target,
                brush: &brush,
            };
            self.draw(&pen, &pal, &content, &layout);
            target.EndDraw(None, None)
        }
    }

    fn draw(&self, pen: &Pen, pal: &Palette, c: &Content, l: &Layout) {
        let f = &self.fonts;
        pen.round(l.card1, 16.0, pal.surf);
        pen.round(l.art, 12.0, pal.soft);
        pen.text("♪", &f.glyph, l.art, pal.acc);
        pen.text(&c.title, &f.title, l.title, pal.ink);
        pen.text(&c.subtitle, &f.small, l.subtitle, pal.mute);
        if let Some(chip) = &c.chip {
            pen.round(l.chip, l.chip.h() / 2.0, pal.soft);
            pen.text(chip, &f.chip, l.chip, pal.acc);
        }
        if let (Some(peek), Some((line, next))) = (l.peek, &c.peek) {
            pen.round(peek, 14.0, pal.soft);
            pen.text(line, &f.peek, l.peek_line, pal.ink);
            pen.text(next, &f.small, l.peek_next, pal.mute);
        }

        pen.round(l.card2, 16.0, pal.surf);
        if let (Some(row), Some((plain, value))) = (l.auto_row, &c.auto) {
            pen.text(plain, &f.small, row, pal.mute);
            if !value.is_empty() {
                let shifted = Rect {
                    l: row.l + self.text_width(plain, &f.small),
                    ..row
                };
                pen.text(value, &f.small, shifted, pal.good);
            }
        }
        let number_color = if c.enabled { pal.ink } else { pal.mute };
        pen.text(&c.number, &f.big, l.number, number_color);
        pen.text(&c.words, &f.centered, l.words, pal.mute);

        for ms in Button::STEPS {
            let button = Button::Step(ms);
            let rect = l.button_rect(button);
            let (fill, text) = self.button_look(button, c.enabled, pal, pal.surf2, pal.ink);
            pen.round(rect, rect.h() / 2.0, fill);
            pen.text(&button.label(), &f.button, rect, text);
        }

        if c.enabled {
            if let Some(total) = &c.total {
                let name = "Total ";
                pen.text(name, &f.small, l.foot, pal.mute);
                let shifted = Rect {
                    l: l.foot.l + self.text_width(name, &f.small),
                    ..l.foot
                };
                pen.text(total, &f.title, shifted, pal.ink);
            }
            let none = Rgba(0, 0, 0, 0.0);
            let (fill, text) = self.button_look(Button::Reset, true, pal, none, pal.acc);
            pen.round(l.reset, l.reset.h() / 2.0, fill);
            pen.text(&Button::Reset.label(), &f.button, l.reset, text);
        } else if let Some(note) = &c.note {
            pen.text(note, &f.note, l.foot, pal.mute);
        }

        pen.text(
            "Hotkeys Ctrl+Alt+← / → nudge 0.5 s",
            &f.centered,
            l.hint,
            pal.mute,
        );
    }

    /// Fill and text colour of a button given hover, press and whether it works at all.
    fn button_look(
        &self,
        button: Button,
        enabled: bool,
        pal: &Palette,
        rest: Rgba,
        ink: Rgba,
    ) -> (Rgba, Rgba) {
        if !enabled {
            return (pal.surf, ink.with_alpha(0.4));
        }
        let hot = self.hover.get() == Some(button);
        if hot && self.pressed.get() == Some(button) {
            return (pal.soft.with_alpha(2.0), pal.acc);
        }
        if hot {
            return (pal.soft, pal.acc);
        }
        (rest, ink)
    }
}

/// A render target and one brush, to keep the drawing code short.
struct Pen<'a> {
    target: &'a ID2D1DCRenderTarget,
    brush: &'a ID2D1SolidColorBrush,
}

fn rect_f(r: Rect) -> D2D_RECT_F {
    D2D_RECT_F {
        left: r.l,
        top: r.t,
        right: r.r,
        bottom: r.b,
    }
}

impl Pen<'_> {
    fn round(&self, r: Rect, radius: f32, color: Rgba) {
        if color.3 <= 0.0 {
            return;
        }
        unsafe {
            self.brush.SetColor(&color.d2d());
            self.target.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: rect_f(r),
                    radiusX: radius,
                    radiusY: radius,
                },
                self.brush,
            );
        }
    }

    /// Text kept to its rectangle; one-line formats end with "…" when too long.
    fn text(&self, text: &str, fmt: &IDWriteTextFormat, r: Rect, color: Rgba) {
        if text.is_empty() {
            return;
        }
        let wide: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            self.brush.SetColor(&color.d2d());
            self.target
                .PushAxisAlignedClip(&rect_f(r), D2D1_ANTIALIAS_MODE_ALIASED);
            self.target.DrawText(
                &wide,
                fmt,
                &rect_f(r),
                self.brush,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
                DWRITE_MEASURING_MODE_NATURAL,
            );
            self.target.PopAxisAlignedClip();
        }
    }
}

// ---- the window ----

/// Opens the window, or brings the open one to the front. UI thread only.
pub fn open(commands: Sender<Command>) -> Result<()> {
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

    let data = Box::new(WindowData::new(commands)?);
    let dark = data.dark.get();
    let hinstance = unsafe { GetModuleHandleW(None)? };
    let class_name = w!("SynicsTimingWindow");
    let wc = WNDCLASSW {
        lpfnWndProc: Some(wnd_proc),
        hInstance: hinstance.into(),
        lpszClassName: class_name,
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW)? },
        ..Default::default()
    };
    // a second open fails with "class exists", which is fine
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
            ui::WIDTH as i32,
            ui::layout(true, true).height as i32,
            None,
            None,
            Some(hinstance.into()),
            None,
        )?
    };
    unsafe {
        // the window owns the data, freed in WM_NCDESTROY
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(data) as isize);
        style_title_bar(hwnd, &palette(dark));
        fit_client_size(hwnd, style);
        WINDOW.store(hwnd.0 as isize, Ordering::Release);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
    }
    Ok(())
}

/// Sizes the outer window so the client area is the layout size at the window's DPI.
unsafe fn fit_client_size(hwnd: HWND, style: WINDOW_STYLE) {
    unsafe {
        let dpi = GetDpiForWindow(hwnd).max(96);
        let scale = |dip: f32| (dip * dpi as f32 / 96.0).ceil() as i32;
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: scale(ui::WIDTH),
            bottom: scale(ui::layout(true, true).height),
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

fn point_in_dips(hwnd: HWND, lparam: LPARAM) -> (f32, f32) {
    let x = (lparam.0 & 0xFFFF) as i16 as f32;
    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
    let scale = unsafe { GetDpiForWindow(hwnd) }.max(96) as f32 / 96.0;
    (x / scale, y / scale)
}

fn redraw(hwnd: HWND) {
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const WindowData;
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let data = unsafe { &*ptr };

    match msg {
        WM_APP_TIMING => {
            redraw(hwnd);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            unsafe {
                let hdc = BeginPaint(hwnd, &mut ps);
                if let Err(e) = data.paint(hwnd, hdc) {
                    eprintln!("timing window paint failed: {e}");
                }
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let (x, y) = point_in_dips(hwnd, lparam);
            let (content, layout) = frame();
            let over = layout.hit(x, y, content.enabled);
            if over != data.hover.get() {
                data.hover.set(over);
                redraw(hwnd);
            }
            if !data.tracking.get() {
                data.tracking.set(true);
                let mut track = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                unsafe {
                    let _ = TrackMouseEvent(&mut track);
                }
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            data.tracking.set(false);
            if data.hover.take().is_some() {
                redraw(hwnd);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = point_in_dips(hwnd, lparam);
            let (content, layout) = frame();
            let down = layout.hit(x, y, content.enabled);
            data.pressed.set(down);
            if down.is_some() {
                unsafe {
                    SetCapture(hwnd);
                }
                redraw(hwnd);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (x, y) = point_in_dips(hwnd, lparam);
            let (content, layout) = frame();
            let up = layout.hit(x, y, content.enabled);
            let down = data.pressed.take();
            unsafe {
                let _ = ReleaseCapture();
            }
            if let (Some(button), true) = (up, up == down) {
                let _ = data.commands.send(button.command());
            }
            redraw(hwnd);
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            if data.pressed.take().is_some() {
                redraw(hwnd);
            }
            LRESULT(0)
        }
        WM_SETTINGCHANGE => {
            let dark = system_is_dark();
            if dark != data.dark.get() {
                data.dark.set(dark);
                style_title_bar(hwnd, &palette(dark));
                redraw(hwnd);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_DPICHANGED => {
            // Windows suggests the new outer rectangle for the new DPI
            let suggested = unsafe { &*(lparam.0 as *const RECT) };
            unsafe {
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    suggested.left,
                    suggested.top,
                    suggested.right - suggested.left,
                    suggested.bottom - suggested.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            redraw(hwnd);
            LRESULT(0)
        }
        WM_NCDESTROY => {
            WINDOW.store(0, Ordering::Release);
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(ptr as *mut WindowData));
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
