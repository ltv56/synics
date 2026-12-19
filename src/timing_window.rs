use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::Mutex;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::mpsc::Sender;

use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_ALIASED, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_BITMAP_PROPERTIES,
    D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_SOFTWARE, D2D1_RENDER_TARGET_USAGE_NONE,
    D2D1_ROUNDED_RECT, D2D1CreateFactory, ID2D1Bitmap, ID2D1DCRenderTarget, ID2D1Factory,
    ID2D1SolidColorBrush,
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
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, GWLP_USERDATA, GetClientRect,
    GetWindowLongPtrW, IDC_ARROW, IsIconic, KillTimer, LoadCursorW, PostMessageW, RegisterClassW,
    SW_RESTORE, SW_SHOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, SetForegroundWindow, SetTimer,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, WINDOW_STYLE, WM_APP, WM_CAPTURECHANGED, WM_CHAR,
    WM_DPICHANGED, WM_ERASEBKGND, WM_KILLFOCUS, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_NCDESTROY, WM_PAINT, WM_TIMER, WNDCLASSW, WS_CAPTION, WS_EX_APPWINDOW, WS_OVERLAPPED,
    WS_SYSMENU,
};
use windows::core::{BOOL, Result, w};

use crate::art::Art;
use crate::engine::{Command, TimingState, TimingView};
use crate::timing_layout::{self as ui, Button, Content, Layout, Rect};

const WM_APP_TIMING: u32 = WM_APP + 10;
const WM_MOUSELEAVE: u32 = 0x02A3;
const HOLD_TIMER: usize = 1;
const HOLD_DELAY_MS: u32 = 400;
const HOLD_EVERY_MS: u32 = 100;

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
            lines: Default::default(),
            current: None,
            song: 0,
            playing: false,
            art: None,
            listen_failed: false,
        })
}

/// What a frame needs, worked out from the latest view.
fn frame(open: bool) -> (Content, Layout) {
    let content = ui::content(&current_view());
    // the drawer has nothing to offer while the buttons are off, so it takes no room then
    let layout = ui::layout(
        open && content.enabled,
        content.rows.iter().position(|r| r.current),
    );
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

    fn colorref(self) -> COLORREF {
        COLORREF(u32::from(self.0) | u32::from(self.1) << 8 | u32::from(self.2) << 16)
    }
}

const fn white(a: f32) -> Rgba {
    Rgba(255, 255, 255, a)
}

const BG: Rgba = Rgba(0x1b, 0x1b, 0x1d, 1.0);
// dark enough that white text reads over the brightest picture
const SCRIM: Rgba = Rgba(0, 0, 0, 0.70);
const PATCHES: u32 = 6;

/// The title bar colour: the picture seen through the scrim.
fn caption_for(art: Option<&Art>) -> Rgba {
    let Some(art) = art else {
        return BG;
    };
    let (r, g, b) = art.average();
    let dim = |v: u8| (f32::from(v) * (1.0 - SCRIM.3)) as u8;
    Rgba(dim(r), dim(g), dim(b), 1.0)
}
const INK: Rgba = white(1.0);
const MUTE: Rgba = white(0.66);
const FAINT: Rgba = white(0.40);
const FILL: Rgba = white(0.10);
const HOVER: Rgba = white(0.18);
const PRESS: Rgba = white(0.28);

/// Colours the title bar like the body. Older Windows ignores what it does not know.
fn style_title_bar(hwnd: HWND, bg: Rgba) {
    let dark = BOOL::from(true);
    let bg = bg.colorref();
    let ink = INK.colorref();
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
    line: IDWriteTextFormat,
    /// Largest first; a long sung line takes a smaller one.
    current: [IDWriteTextFormat; 3],
    glyph: IDWriteTextFormat,
    step: IDWriteTextFormat,
    value: IDWriteTextFormat,
    centered: IDWriteTextFormat,
    note: IDWriteTextFormat,
}

struct WindowData {
    commands: Sender<Command>,
    factory: ID2D1Factory,
    dwrite: IDWriteFactory,
    fonts: Fonts,
    /// The client height last asked for.
    height: Cell<f32>,
    /// The colour last given to the title bar.
    caption: Cell<u32>,
    /// Whether the drawer under the buttons is showing.
    open: Cell<bool>,
    hover: Cell<Option<Button>>,
    pressed: Cell<Option<Button>>,
    tracking: Cell<bool>,
    /// Where the pointer was last seen; capture keeps it coming from outside the window too.
    pointer: Cell<(f32, f32)>,
    /// The song the held button was pressed on.
    pressed_song: Cell<u32>,
    /// The held button has already repeated, so releasing it does nothing more.
    repeated: Cell<bool>,
    /// The value being typed and the song it is for.
    typing: RefCell<Option<(u32, String)>>,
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
                title: make_format(&dwrite, 13.0, semi, lead, no_wrap)?,
                small: make_format(&dwrite, 12.0, normal, lead, no_wrap)?,
                line: make_format(&dwrite, 16.0, semi, lead, no_wrap)?,
                current: [
                    make_format(&dwrite, 21.0, semi, lead, wrap)?,
                    make_format(&dwrite, 18.0, semi, lead, wrap)?,
                    make_format(&dwrite, 15.0, semi, lead, wrap)?,
                ],
                glyph: make_format(&dwrite, 18.0, normal, mid, no_wrap)?,
                step: make_format(&dwrite, 12.0, normal, mid, no_wrap)?,
                value: make_format(&dwrite, 14.0, semi, mid, no_wrap)?,
                centered: make_format(&dwrite, 12.0, normal, mid, no_wrap)?,
                note: make_format(&dwrite, 13.0, normal, mid, wrap)?,
            };
            Ok(Self {
                commands,
                factory,
                dwrite,
                fonts,
                height: Cell::new(0.0),
                caption: Cell::new(0),
                open: Cell::new(false),
                hover: Cell::new(None),
                pressed: Cell::new(None),
                tracking: Cell::new(false),
                pointer: Cell::new((0.0, 0.0)),
                pressed_song: Cell::new(0),
                repeated: Cell::new(false),
                typing: RefCell::new(None),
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

    /// How tall `text` gets when wrapped to `width`.
    fn text_height(&self, text: &str, fmt: &IDWriteTextFormat, width: f32) -> f32 {
        let wide: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            let Ok(layout) = self.dwrite.CreateTextLayout(&wide, fmt, width, 1000.0) else {
                return 0.0;
            };
            let mut metrics = Default::default();
            match layout.GetMetrics(&mut metrics) {
                Ok(()) => metrics.height,
                Err(_) => 0.0,
            }
        }
    }

    /// The format for the sung line in `rect`.
    fn current_format(&self, text: &str, rect: Rect) -> &IDWriteTextFormat {
        let width = rect.r - rect.l;
        let [large, medium, small] = &self.fonts.current;
        [large, medium]
            .into_iter()
            .find(|fmt| self.text_height(text, fmt, width) <= rect.h())
            .unwrap_or(small)
    }

    fn paint(&self, hwnd: HWND, hdc: HDC) -> Result<()> {
        let art = current_view().art;
        let (content, layout) = frame(self.open.get());
        let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96) as f32;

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
        let mut client = RECT::default();
        unsafe {
            GetClientRect(hwnd, &mut client)?;
            let target = self.factory.CreateDCRenderTarget(&props)?;
            target.BindDC(hdc, &client)?;
            let brush = target.CreateSolidColorBrush(&BG.d2d(), None)?;
            target.BeginDraw();
            target.Clear(Some(&BG.d2d()));
            let pen = Pen {
                target: &target,
                brush: &brush,
            };
            let picture = art.as_deref().and_then(|a| pen.bitmap(a));
            if let (Some(art), Some(_)) = (art.as_deref(), &picture) {
                let window = Rect {
                    l: 0.0,
                    t: 0.0,
                    r: ui::WIDTH,
                    b: layout.height,
                };
                pen.blurred(art, window);
                pen.round(window, 0.0, SCRIM);
            }
            self.draw(&pen, &content, &layout);
            if let (Some(art), Some(picture)) = (art.as_deref(), &picture) {
                pen.picture(picture, art, layout.art, 6.0);
            }
            target.EndDraw(None, None)
        }
    }

    fn draw(&self, pen: &Pen, c: &Content, l: &Layout) {
        let f = &self.fonts;
        pen.round(l.art, 6.0, FILL);
        pen.text("♪", &f.glyph, l.art, MUTE);
        pen.text(&c.title, &f.title, l.title, INK);
        pen.text(&c.subtitle, &f.small, l.subtitle, MUTE);

        for (row, rect) in c.rows.iter().zip(l.rows) {
            let button = Button::Line(row.index);
            let wide = Rect {
                l: rect.l - 10.0,
                r: rect.r + 10.0,
                ..rect
            };
            pen.round(wide, 8.0, self.fill(button, white(0.0)));
            let (fmt, color) = match row.current {
                true => (self.current_format(&row.text, rect), INK),
                false => (&f.line, FAINT),
            };
            pen.text(&row.text, fmt, rect, color);
        }

        if c.enabled {
            let pill = Rect {
                r: l.plus.r,
                ..l.minus
            };
            pen.round(pill, pill.h() / 2.0, FILL);
            pen.text(&c.words, &f.value, l.value, INK);
            for (rect, button) in l.buttons() {
                // the field draws itself, and listening is a browser thing
                if button == Button::Field || (button == Button::ListenAgain && !c.can_listen) {
                    continue;
                }
                let (rest, fmt) = match button {
                    Button::Step(ms) if ms.abs() == 500 => (FILL, &f.step),
                    Button::Step(_) => (white(0.0), &f.glyph),
                    Button::ListenAgain => (FILL, &f.step),
                    _ => (white(0.0), &f.centered),
                };
                pen.round(rect, rect.h() / 2.0, self.fill(button, rest));
                pen.text(&button.label(), fmt, rect, INK);
            }
        } else if let Some(note) = &c.note {
            let area = if c.rows.is_empty() { l.lines } else { l.foot };
            pen.text(note, &f.note, area, MUTE);
        }

        let Some(d) = l.drawer.as_ref().filter(|_| c.enabled) else {
            return;
        };
        pen.round(d.rule, 0.0, FILL);
        if let Some((plain, value)) = &c.auto {
            self.labelled(pen, d.auto, plain, value);
        }
        if let Some(total) = &c.total {
            self.labelled(pen, d.total, "Total ", total);
        }
        pen.text("Big step", &f.small, d.big, MUTE);
        pen.text("Type a value (s, + = earlier)", &f.small, d.typed, MUTE);
        let typing = self.typing.borrow();
        let (value, rest) = match typing.as_ref() {
            Some((_, text)) => (format!("{text}|"), HOVER),
            None => (c.value.clone(), FILL),
        };
        pen.round(d.field, 8.0, self.fill(Button::Field, rest));
        pen.text(&value, &f.value, d.field, INK);
        let hint = "Click a line as it starts · Ctrl+Alt+← / → 0.5 s";
        pen.text(hint, &f.small, d.hint, FAINT);
    }

    /// A muted name with its value in bright, on one row.
    fn labelled(&self, pen: &Pen, row: Rect, name: &str, value: &str) {
        let f = &self.fonts;
        pen.text(name, &f.small, row, MUTE);
        let after = Rect {
            l: row.l + self.text_width(name, &f.small),
            ..row
        };
        pen.text(value, &f.title, after, INK);
    }

    /// Fill of a button given hover and press.
    fn fill(&self, button: Button, rest: Rgba) -> Rgba {
        if self.hover.get() != Some(button) {
            return rest;
        }
        match self.pressed.get() == Some(button) {
            true => PRESS,
            false => HOVER,
        }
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
    fn bitmap(&self, art: &Art) -> Option<ID2D1Bitmap> {
        if art.pixels.len() != (art.width * art.height * 4) as usize {
            return None;
        }
        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        let size = D2D_SIZE_U {
            width: art.width,
            height: art.height,
        };
        let data = art.pixels.as_ptr() as *const c_void;
        // the length was checked above, so Direct2D reads inside the buffer
        unsafe {
            self.target
                .CreateBitmap(size, Some(data), art.width * 4, &props)
                .ok()
        }
    }

    /// A few colour patches stretched over `over`, which smooths them into a blur.
    fn blurred(&self, art: &Art, over: Rect) {
        let patches = art.patches(PATCHES);
        let Some(bitmap) = self.bitmap(&patches) else {
            return;
        };
        // from the middle of the outer patches, so their edges do not fade out
        let inner = Rect {
            l: 0.5,
            t: 0.5,
            r: PATCHES as f32 - 0.5,
            b: PATCHES as f32 - 0.5,
        };
        unsafe {
            self.target.DrawBitmap(
                &bitmap,
                Some(&rect_f(over)),
                1.0,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                Some(&rect_f(inner)),
            );
        }
    }

    /// The picture cropped to fill `r`, with round corners.
    fn picture(&self, bitmap: &ID2D1Bitmap, art: &Art, r: Rect, radius: f32) {
        let (left, top, right, _) = art.cover(r.r - r.l, r.h());
        let scale = (r.r - r.l) / (right - left).max(1.0);
        unsafe {
            let Ok(brush) = self.target.CreateBitmapBrush(bitmap, None, None) else {
                return;
            };
            brush.SetTransform(&Matrix3x2 {
                m11: scale,
                m12: 0.0,
                m21: 0.0,
                m22: scale,
                m31: r.l - left * scale,
                m32: r.t - top * scale,
            });
            self.target.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: rect_f(r),
                    radiusX: radius,
                    radiusY: radius,
                },
                &brush,
            );
        }
    }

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

    let style = style();
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_APPWINDOW,
            class_name,
            w!("synics — lyric timing"),
            style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            ui::WIDTH as i32,
            ui::layout(false, None).height as i32,
            None,
            None,
            Some(hinstance.into()),
            None,
        )?
    };
    unsafe {
        // the window owns the data, freed in WM_NCDESTROY
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(data) as isize);
        style_title_bar(hwnd, BG);
        (*(GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const WindowData)).tint_title_bar(hwnd);
        fit_client_size(hwnd, style, ui::layout(false, None).height);
        WINDOW.store(hwnd.0 as isize, Ordering::Release);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
    }
    Ok(())
}

impl WindowData {
    /// Keeps the title bar in the colour of the body.
    fn tint_title_bar(&self, hwnd: HWND) {
        let color = caption_for(current_view().art.as_deref());
        if self.caption.replace(color.colorref().0) != color.colorref().0 {
            style_title_bar(hwnd, color);
        }
    }

    /// A key pressed while the field has the typing.
    fn key(&self, key: char, content: &Content) {
        let mut typing = self.typing.borrow_mut();
        let Some((song, text)) = typing.as_mut() else {
            return;
        };
        match key {
            '\r' => {
                // the song may have changed while typing
                if content.enabled
                    && content.song == *song
                    && let Some(ms) = ui::parse_seconds(text)
                {
                    let _ = self.commands.send(Command::SetManual(ms));
                }
                *typing = None;
            }
            '\u{1b}' => *typing = None,
            _ => ui::type_key(text, key),
        }
    }

    fn click(&self, hwnd: HWND, button: Button, song: u32) {
        let typing = (button == Button::Field).then(|| (song, String::new()));
        *self.typing.borrow_mut() = typing;
        if button == Button::Field {
            return;
        }
        if let Some(command) = button.command(song) {
            let _ = self.commands.send(command);
            return;
        }
        self.open.set(!self.open.get());
        self.fit(hwnd);
    }

    /// Resizes the window when what it shows needs another height.
    fn fit(&self, hwnd: HWND) {
        let height = frame(self.open.get()).1.height;
        if self.height.replace(height) != height {
            unsafe { fit_client_size(hwnd, style(), height) };
        }
    }
}

fn style() -> WINDOW_STYLE {
    WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU
}

/// Sizes the outer window so the client area is the layout size at the window's DPI.
unsafe fn fit_client_size(hwnd: HWND, style: WINDOW_STYLE, height: f32) {
    unsafe {
        let dpi = GetDpiForWindow(hwnd).max(96);
        let scale = |dip: f32| (dip * dpi as f32 / 96.0).ceil() as i32;
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: scale(ui::WIDTH),
            bottom: scale(height),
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
            data.tint_title_bar(hwnd);
            data.fit(hwnd);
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
            let (content, layout) = frame(data.open.get());
            data.pointer.set((x, y));
            let over = layout.hit(x, y, &content);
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
            let (content, layout) = frame(data.open.get());
            let down = layout.hit(x, y, &content);
            data.pressed.set(down);
            data.pointer.set((x, y));
            data.pressed_song.set(content.song);
            data.repeated.set(false);
            if down.is_some_and(Button::repeats) {
                unsafe {
                    SetTimer(Some(hwnd), HOLD_TIMER, HOLD_DELAY_MS, None);
                }
            }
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
            let (content, layout) = frame(data.open.get());
            let up = layout.hit(x, y, &content);
            let down = data.pressed.take();
            unsafe {
                let _ = KillTimer(Some(hwnd), HOLD_TIMER);
                let _ = ReleaseCapture();
            }
            if let (Some(button), true) = (up, up == down && !data.repeated.get()) {
                data.click(hwnd, button, content.song);
            }
            redraw(hwnd);
            LRESULT(0)
        }
        WM_CHAR => {
            if let Some(key) = char::from_u32(wparam.0 as u32) {
                let (content, _) = frame(data.open.get());
                data.key(key, &content);
                redraw(hwnd);
            }
            LRESULT(0)
        }
        WM_KILLFOCUS => {
            if data.typing.take().is_some() {
                redraw(hwnd);
            }
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == HOLD_TIMER => {
            let (content, layout) = frame(data.open.get());
            let (x, y) = data.pointer.get();
            let under = layout.hit(x, y, &content);
            // pause while the pointer is off the button, stop if the song changed under it
            let held = data
                .pressed
                .get()
                .filter(|_| content.song == data.pressed_song.get());
            if let Some(button) = held {
                if under == Some(button) {
                    data.click(hwnd, button, content.song);
                    data.repeated.set(true);
                }
                unsafe {
                    SetTimer(Some(hwnd), HOLD_TIMER, HOLD_EVERY_MS, None);
                }
            } else {
                unsafe {
                    let _ = KillTimer(Some(hwnd), HOLD_TIMER);
                }
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            unsafe {
                let _ = KillTimer(Some(hwnd), HOLD_TIMER);
            }
            if data.pressed.take().is_some() {
                redraw(hwnd);
            }
            LRESULT(0)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_sung_line_fits_its_row() {
        let data = WindowData::new(std::sync::mpsc::channel().0).expect("DirectWrite");
        let rect = ui::layout(false, Some(2)).rows[2];
        let width = rect.r - rect.l;
        let fits = |text: &str| {
            let fmt = data.current_format(text, rect);
            data.text_height(text, fmt, width) <= rect.h()
        };
        assert!(fits("Trong con tim không nghĩ suy"));
        assert!(fits(
            "Cảm giác đắm say cứ thế đong đầy trong nơi trái tim này (trái tim)"
        ));
        assert!(fits(
            "Và rồi một ngày em quay lưng bước đi để lại trong anh bao nhiêu là nỗi nhớ không tên"
        ));
    }
}
