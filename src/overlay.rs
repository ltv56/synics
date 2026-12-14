use std::ffi::c_void;
use std::mem::size_of;
use std::sync::{Arc, Mutex};

use windows::Foundation::Numerics::Vector2;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_FEATURE_LEVEL_DEFAULT, D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT,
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
    CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, SelectObject,
};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, GetWindowLongPtrW,
    PostMessageW, PostQuitMessage, RegisterClassW, SPI_GETWORKAREA, SW_HIDE, SW_SHOWNOACTIVATE,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SetWindowLongPtrW, ShowWindow, SystemParametersInfoW,
    TranslateMessage, ULW_ALPHA, UpdateLayeredWindow, WM_APP, WM_DESTROY, WNDCLASSW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{Result, w};

use crate::engine::{self, DisplayState, Event};

const WM_APP_UPDATE: u32 = WM_APP + 1;

const MARGIN_DIP: f32 = 16.0;
const PAD_X_DIP: f32 = 18.0;
const PAD_Y_DIP: f32 = 10.0;
const LINE_GAP_DIP: f32 = 4.0;
const CORNER_RADIUS_DIP: f32 = 16.0;
const MIN_MAX_WIDTH_DIP: f32 = 240.0;
const PRIMARY_FONT_DIP: f32 = 16.0;
const SECONDARY_FONT_DIP: f32 = 12.5;

struct WindowState {
    shared: Arc<Mutex<DisplayState>>,
    renderer: Renderer,
}

struct Renderer {
    _d2d_factory: ID2D1Factory,
    dwrite: IDWriteFactory,
    target: ID2D1DCRenderTarget,
    primary_fmt: IDWriteTextFormat,
    secondary_fmt: IDWriteTextFormat,
    dpi: f32,
}

impl Renderer {
    fn new(dpi: f32) -> Result<Self> {
        unsafe {
            let d2d_factory: ID2D1Factory =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;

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
                dpi,
            })
        }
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
            // Re-create with tight width so right-alignment hugs the actual text box
            let tight_w = metrics.widthIncludingTrailingWhitespace.ceil().max(1.0);
            let tight_h = metrics.height.ceil().max(1.0);
            Ok((layout, tight_w, tight_h))
        }
    }

    fn render(&self, hwnd: HWND, state: &DisplayState) -> Result<()> {
        let DisplayState::Lines { primary, secondary } = state else {
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            return Ok(());
        };

        let scale = self.dpi / 96.0;
        let work = work_area();
        let work_w_dip = (work.right - work.left) as f32 / scale;
        let max_pill_w = (work_w_dip / 3.0).max(MIN_MAX_WIDTH_DIP);
        let max_text_w = (max_pill_w - PAD_X_DIP * 2.0).max(80.0);

        let (_, prim_w, prim_h) = self.make_layout(primary, &self.primary_fmt, max_text_w)?;
        let sec_measured = match secondary.as_deref() {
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

        // Final layouts constrained to exact content_w so trailing alignment is flush
        let (prim_layout, _, prim_h) = self.make_layout(primary, &self.primary_fmt, content_w)?;
        let sec_layout = match sec_measured {
            Some((s, _, _)) => Some(self.make_layout(s, &self.secondary_fmt, content_w)?.0),
            None => None,
        };

        let pill_w_dip = content_w + PAD_X_DIP * 2.0 + 2.0;
        let pill_h_dip = content_h + PAD_Y_DIP * 2.0 + 2.0;

        let w_px = (pill_w_dip * scale).ceil().max(1.0) as i32;
        let h_px = (pill_h_dip * scale).ceil().max(1.0) as i32;

        let margin_px = (MARGIN_DIP * scale).round() as i32;
        let dst_x = work.right - margin_px - w_px;
        let dst_y = work.bottom - margin_px - h_px;

        unsafe {
            let mem_dc = CreateCompatibleDC(None);
            if mem_dc.is_invalid() {
                return Ok(());
            }

            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w_px,
                    biHeight: -h_px, // top-down DIB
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
                return Ok(());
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
                        r: 0.07,
                        g: 0.07,
                        b: 0.10,
                        a: 0.80,
                    },
                    None,
                )?;
                let border_brush = self.target.CreateSolidColorBrush(
                    &D2D1_COLOR_F {
                        r: 1.0,
                        g: 1.0,
                        b: 1.0,
                        a: 0.14,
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
                        r: 0.86,
                        g: 0.88,
                        b: 0.92,
                        a: 0.62,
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
                self.target
                    .DrawRoundedRectangle(&pill, &border_brush, 1.0, None);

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
                    SourceConstantAlpha: 255,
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

            draw_res
        }
    }
}

fn work_area() -> RECT {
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

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_APP_UPDATE => {
            let ptr = unsafe {
                GetWindowLongPtrW(hwnd, windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA)
            } as *const WindowState;
            if !ptr.is_null() {
                let state = unsafe { &*ptr };
                if let Ok(display) = state.shared.lock() {
                    let _ = state.renderer.render(hwnd, &display);
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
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

    let state = Box::new(WindowState {
        shared: Arc::clone(&shared),
        renderer,
    });
    let state_ptr = Box::into_raw(state);
    unsafe {
        SetWindowLongPtrW(
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
            state_ptr as isize,
        );
    }

    // HWND is a Win32 handle safe to pass to PostMessageW from the engine thread.
    let hwnd_raw = hwnd.0 as usize;
    let engine_shared = Arc::clone(&shared);
    std::thread::spawn(move || {
        let _ = engine::run(move |ev| {
            if let Event::Display(display) = ev {
                if let Ok(mut guard) = engine_shared.lock() {
                    *guard = display;
                }
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(hwnd_raw as *mut c_void)),
                        WM_APP_UPDATE,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
        });
    });

    let mut msg = Default::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        SetWindowLongPtrW(
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
            0,
        );
        drop(Box::from_raw(state_ptr));
    }

    Ok(())
}
