//! The painter: Direct2D and DirectWrite into a bitmap in memory.
//!
//! In software, on purpose. The window changes about once a second, which no
//! graphics card is needed for; without one the process stays small, starts at
//! once, and does not care when the graphics driver of this PC resets.

use std::collections::HashMap;

use windows::core::{w, Result, HSTRING, PCWSTR};
use windows::Win32::Foundation::{D2DERR_RECREATE_TARGET, RECT};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::*;
use windows_numerics::Vector2;

use crate::paint::*;

struct Format {
    format: IDWriteTextFormat,
    cap_height: f32,
}

struct Line {
    layout: IDWriteTextLayout,
    width: f32,
    height: f32,
    baseline: f32,
    used: u64,
}

pub struct Canvas {
    factory: ID2D1Factory,
    write: IDWriteFactory,
    params: IDWriteRenderingParams,
    ellipsis: HashMap<Style, IDWriteInlineObject>,
    target: ID2D1DCRenderTarget,
    brush: ID2D1SolidColorBrush,
    dashes: [ID2D1StrokeStyle; 3],
    formats: HashMap<Style, Format>,
    lines: HashMap<(String, Style, u32), Line>,
    /// The bitmap that holds the picture.
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    size: (i32, i32),
    scale: f32,
    frame: u64,
    fade: f32,
}

fn v(p: Point) -> Vector2 {
    Vector2 { X: p.x, Y: p.y }
}

impl Canvas {
    pub fn new() -> Result<Self> {
        unsafe {
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let write: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            // Grayscale edges: an OLED has no regular stripe of subpixels, and
            // colored edges show on black. A little contrast keeps thin
            // strokes from fading.
            let params = write.CreateCustomRenderingParams(
                1.8,
                0.6,
                0.0,
                DWRITE_PIXEL_GEOMETRY_FLAT,
                DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC,
            )?;
            let target = Self::target(&factory)?;
            let brush = target.CreateSolidColorBrush(&D2D1_COLOR_F::default(), None)?;
            let stroke = |style, dashes: Option<&[f32]>| {
                factory.CreateStrokeStyle(
                    &D2D1_STROKE_STYLE_PROPERTIES {
                        startCap: D2D1_CAP_STYLE_ROUND,
                        endCap: D2D1_CAP_STYLE_ROUND,
                        dashCap: D2D1_CAP_STYLE_ROUND,
                        lineJoin: D2D1_LINE_JOIN_ROUND,
                        miterLimit: 10.0,
                        dashStyle: style,
                        dashOffset: 0.0,
                    },
                    dashes,
                )
            };
            let dashes = [
                stroke(D2D1_DASH_STYLE_SOLID, None)?,
                stroke(D2D1_DASH_STYLE_CUSTOM, Some(&[3.0, 4.0]))?,
                stroke(D2D1_DASH_STYLE_CUSTOM, Some(&[0.1, 3.0]))?,
            ];
            Ok(Self {
                factory,
                write,
                params,
                ellipsis: HashMap::new(),
                target,
                brush,
                dashes,
                formats: HashMap::new(),
                lines: HashMap::new(),
                dc: CreateCompatibleDC(None),
                bitmap: HBITMAP::default(),
                old: HGDIOBJ::default(),
                bits: std::ptr::null_mut(),
                size: (0, 0),
                scale: 1.0,
                frame: 0,
                fade: 1.0,
            })
        }
    }

    unsafe fn target(factory: &ID2D1Factory) -> Result<ID2D1DCRenderTarget> {
        unsafe {
            factory.CreateDCRenderTarget(&D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_IGNORE },
                dpiX: 96.0,
                dpiY: 96.0,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            })
        }
    }

    /// Size of the picture in device pixels, and how many of them make one
    /// unit of the views.
    pub fn resize(&mut self, width: i32, height: i32, scale: f32) {
        self.scale = scale;
        if self.size == (width, height) || width <= 0 || height <= 0 {
            return;
        }
        unsafe {
            self.drop_bitmap();
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height, // top row first
                    biPlanes: 1,
                    biBitCount: 32,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            if let Ok(bitmap) = CreateDIBSection(Some(self.dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
                self.old = SelectObject(self.dc, bitmap.into());
                self.bitmap = bitmap;
                self.bits = bits.cast();
                self.size = (width, height);
            }
        }
    }

    unsafe fn drop_bitmap(&mut self) {
        if !self.bitmap.is_invalid() {
            unsafe {
                SelectObject(self.dc, self.old);
                let _ = DeleteObject(self.bitmap.into());
            }
            self.bitmap = HBITMAP::default();
            self.size = (0, 0);
        }
    }

    pub fn begin(&mut self, background: Color) {
        self.frame += 1;
        self.fade = 1.0;
        let bounds = RECT { left: 0, top: 0, right: self.size.0, bottom: self.size.1 };
        unsafe {
            let _ = self.target.BindDC(self.dc, &bounds);
            self.target.BeginDraw();
            self.target.SetDpi(96.0 * self.scale, 96.0 * self.scale);
            self.target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            self.target.SetTextRenderingParams(&self.params);
            self.target.Clear(Some(&D2D1_COLOR_F { r: background.r, g: background.g, b: background.b, a: 1.0 }));
        }
    }

    pub fn end(&mut self) {
        let result = unsafe { self.target.EndDraw(None, None) };
        if result.is_err_and(|e| e.code() == D2DERR_RECREATE_TARGET) {
            unsafe {
                if let Ok(target) = Self::target(&self.factory) {
                    if let Ok(brush) = target.CreateSolidColorBrush(&D2D1_COLOR_F::default(), None) {
                        (self.target, self.brush) = (target, brush);
                    }
                }
            }
        }
        // Texts that were not on the last pictures: numbers change all the
        // time, and each value would stay for ever.
        if self.frame.is_multiple_of(64) {
            let old = self.frame - 64;
            self.lines.retain(|_, l| l.used > old);
        }
    }

    /// Copy the picture (or a part of it) to a window.
    pub fn show(&self, to: HDC, part: RECT) {
        let (w, h) = (part.right - part.left, part.bottom - part.top);
        unsafe {
            let _ = BitBlt(to, part.left, part.top, w, h, Some(self.dc), part.left, part.top, SRCCOPY);
        }
    }

    /// The picture as rows of BGRA.
    pub fn pixels(&self) -> (i32, i32, &[u8]) {
        let (w, h) = self.size;
        unsafe {
            let _ = GdiFlush();
            (w, h, std::slice::from_raw_parts(self.bits, (w * h * 4) as usize))
        }
    }

    fn paint(&mut self, c: Color) -> ID2D1SolidColorBrush {
        unsafe { self.brush.SetColor(&D2D1_COLOR_F { r: c.r, g: c.g, b: c.b, a: c.a * self.fade }) };
        self.brush.clone()
    }

    /// Edges that run along the pixels lie on them.
    fn snap(&self, r: Rect) -> D2D_RECT_F {
        let s = |v: f32| (v * self.scale).round() / self.scale;
        D2D_RECT_F { left: s(r.x), top: s(r.y), right: s(r.right()), bottom: s(r.bottom()) }
    }

    fn format(&mut self, style: Style) -> &Format {
        if !self.formats.contains_key(&style) {
            let made = unsafe { self.make_format(style) }.expect("every Windows has Segoe UI");
            self.formats.insert(style, made);
        }
        &self.formats[&style]
    }

    unsafe fn make_format(&self, style: Style) -> Result<Format> {
        unsafe {
            let mut fonts = None;
            self.write.GetSystemFontCollection(&mut fonts, false)?;
            let fonts = fonts.expect("a system font collection");
            let wanted: &[PCWSTR] = match style.face {
                Face::Dial => &[w!("Bahnschrift"), w!("Segoe UI")],
                Face::Text => &[w!("Segoe UI Variable Text"), w!("Segoe UI")],
            };
            let weight = DWRITE_FONT_WEIGHT(style.weight.into());
            let size = f32::from(style.size) / 10.0;
            for name in wanted {
                let (mut index, mut exists) = (0, Default::default());
                fonts.FindFamilyName(*name, &mut index, &mut exists)?;
                if !exists.as_bool() {
                    continue;
                }
                let font = fonts.GetFontFamily(index)?.GetFirstMatchingFont(
                    weight,
                    DWRITE_FONT_STRETCH_NORMAL,
                    DWRITE_FONT_STYLE_NORMAL,
                )?;
                let mut metrics = DWRITE_FONT_METRICS::default();
                font.GetMetrics(&mut metrics);
                let format = self.write.CreateTextFormat(
                    *name,
                    None,
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!("en-us"),
                )?;
                return Ok(Format {
                    format,
                    cap_height: size * f32::from(metrics.capHeight) / f32::from(metrics.designUnitsPerEm),
                });
            }
            Err(windows::Win32::Foundation::E_FAIL.into())
        }
    }

    /// Lay a text out, or take the layout from an earlier picture. `width` is
    /// where it wraps; None keeps it on one line.
    fn line(&mut self, text: &str, style: Style, width: Option<f32>) -> &Line {
        let key = (text.to_string(), style, width.map_or(0, |w| (w * 10.0) as u32));
        let frame = self.frame;
        if !self.lines.contains_key(&key) {
            let line = unsafe { self.lay_out(text, style, width) }.expect("text layout");
            self.lines.insert(key.clone(), line);
        }
        let line = self.lines.get_mut(&key).expect("just made");
        line.used = frame;
        line
    }

    unsafe fn lay_out(&mut self, text: &str, style: Style, width: Option<f32>) -> Result<Line> {
        unsafe {
            let format = self.format(style).format.clone();
            let wide = HSTRING::from(text);
            let layout = self.write.CreateTextLayout(&wide, &format, width.unwrap_or(4000.0), 4000.0)?;
            let whole = DWRITE_TEXT_RANGE { startPosition: 0, length: wide.len() as u32 };
            if width.is_none() {
                layout.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            } else {
                let size = f32::from(style.size) / 10.0;
                layout.SetLineSpacing(DWRITE_LINE_SPACING_METHOD_UNIFORM, (size * 1.42).round(), (size * 1.06).round())?;
            }
            // Figures of one width, so that a changing number stands still.
            let typography = self.write.CreateTypography()?;
            typography
                .AddFontFeature(DWRITE_FONT_FEATURE { nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES, parameter: 1 })?;
            layout.SetTypography(&typography, whole)?;
            let mut m = DWRITE_TEXT_METRICS::default();
            layout.GetMetrics(&mut m)?;
            let mut first = [DWRITE_LINE_METRICS::default(); 1];
            let mut count = 0;
            let _ = layout.GetLineMetrics(Some(&mut first), &mut count);
            Ok(Line {
                layout,
                width: m.widthIncludingTrailingWhitespace,
                height: m.height,
                baseline: first[0].baseline,
                used: 0,
            })
        }
    }

    fn geometry(&self, points: &[Point], closed: bool) -> Result<ID2D1PathGeometry> {
        unsafe {
            let path = self.factory.CreatePathGeometry()?;
            let sink = path.Open()?;
            let begin = if closed { D2D1_FIGURE_BEGIN_FILLED } else { D2D1_FIGURE_BEGIN_HOLLOW };
            sink.BeginFigure(v(points[0]), begin);
            let rest: Vec<Vector2> = points[1..].iter().map(|p| v(*p)).collect();
            sink.AddLines(&rest);
            sink.EndFigure(if closed { D2D1_FIGURE_END_CLOSED } else { D2D1_FIGURE_END_OPEN });
            sink.Close()?;
            Ok(path)
        }
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            self.drop_bitmap();
            let _ = DeleteDC(self.dc);
        }
    }
}

impl Painter for Canvas {
    fn fill(&mut self, r: Rect, radius: f32, c: Color) {
        let brush = self.paint(c);
        let r = self.snap(r);
        unsafe {
            if radius > 0.0 {
                let shape = D2D1_ROUNDED_RECT { rect: r, radiusX: radius, radiusY: radius };
                self.target.FillRoundedRectangle(&shape, &brush);
            } else {
                self.target.FillRectangle(&r, &brush);
            }
        }
    }

    fn stroke(&mut self, r: Rect, radius: f32, width: f32, c: Color) {
        let brush = self.paint(c);
        let mut r = self.snap(r);
        let half = width / 2.0;
        (r.left, r.top, r.right, r.bottom) = (r.left + half, r.top + half, r.right - half, r.bottom - half);
        unsafe {
            if radius > 0.0 {
                let shape = D2D1_ROUNDED_RECT { rect: r, radiusX: radius - half, radiusY: radius - half };
                self.target.DrawRoundedRectangle(&shape, &brush, width, None);
            } else {
                self.target.DrawRectangle(&r, &brush, width, None);
            }
        }
    }

    fn line(&mut self, a: Point, b: Point, width: f32, c: Color, dash: Dash) {
        let brush = self.paint(c);
        // A line along the pixels lies in the middle of one.
        let mid = |v: f32| ((v * self.scale).floor() + 0.5) / self.scale;
        let (a, b) = if a.x == b.x {
            (pt(mid(a.x), a.y), pt(mid(b.x), b.y))
        } else if a.y == b.y {
            (pt(a.x, mid(a.y)), pt(b.x, mid(b.y)))
        } else {
            (a, b)
        };
        unsafe { self.target.DrawLine(v(a), v(b), &brush, width, &self.dashes[dash as usize]) };
    }

    fn polyline(&mut self, points: &[Point], width: f32, c: Color, dash: Dash) {
        if points.len() < 2 {
            return;
        }
        let brush = self.paint(c);
        if let Ok(path) = self.geometry(points, false) {
            unsafe { self.target.DrawGeometry(&path, &brush, width, &self.dashes[dash as usize]) };
        }
    }

    fn polygon(&mut self, points: &[Point], fill: Fill) {
        if points.len() < 3 {
            return;
        }
        let Ok(path) = self.geometry(points, true) else { return };
        unsafe {
            match fill {
                Fill::Flat(c) => {
                    let brush = self.paint(c);
                    self.target.FillGeometry(&path, &brush, None);
                }
                Fill::Down(from, y0, to, y1) => {
                    let color = |c: Color| D2D1_COLOR_F { r: c.r, g: c.g, b: c.b, a: c.a * self.fade };
                    let stops = [
                        D2D1_GRADIENT_STOP { position: 0.0, color: color(from) },
                        D2D1_GRADIENT_STOP { position: 1.0, color: color(to) },
                    ];
                    let line = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                        startPoint: Vector2 { X: 0.0, Y: y0 },
                        endPoint: Vector2 { X: 0.0, Y: y1 },
                    };
                    let stops = self.target.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP);
                    if let Ok(brush) = stops.and_then(|s| self.target.CreateLinearGradientBrush(&line, None, &s)) {
                        self.target.FillGeometry(&path, &brush, None);
                    }
                }
            }
        }
    }

    fn disc(&mut self, center: Point, radius: f32, c: Color) {
        let brush = self.paint(c);
        unsafe { self.target.FillEllipse(&D2D1_ELLIPSE { point: v(center), radiusX: radius, radiusY: radius }, &brush) };
    }

    fn ring(&mut self, center: Point, radius: f32, width: f32, c: Color) {
        let brush = self.paint(c);
        let shape = D2D1_ELLIPSE { point: v(center), radiusX: radius, radiusY: radius };
        unsafe { self.target.DrawEllipse(&shape, &brush, width, None) };
    }

    fn text(&mut self, r: Rect, text: &str, style: Style, c: Color, align: Align) {
        if text.is_empty() {
            return;
        }
        let cap = self.format(style).cap_height;
        let format = self.formats[&style].format.clone();
        let fits = self.line(text, style, None).width <= r.w + 0.5;
        let (layout, width, baseline) = {
            let l = self.line(text, style, None);
            (l.layout.clone(), l.width, l.baseline)
        };
        unsafe {
            if fits {
                let _ = layout.SetTrimming(&DWRITE_TRIMMING::default(), None);
                let _ = layout.SetMaxWidth(4000.0);
            } else {
                if !self.ellipsis.contains_key(&style) {
                    if let Ok(sign) = self.write.CreateEllipsisTrimmingSign(&format) {
                        self.ellipsis.insert(style, sign);
                    }
                }
                let trim = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, ..Default::default() };
                let _ = layout.SetTrimming(&trim, self.ellipsis.get(&style));
                let _ = layout.SetMaxWidth(r.w.max(1.0));
            }
            let x = match align {
                Align::Left => r.x,
                Align::Center if fits => r.mid_x() - width / 2.0,
                Align::Right if fits => r.right() - width,
                _ => r.x,
            };
            // The baseline lies on a pixel, else the feet of the letters blur.
            let y = ((r.mid_y() + cap / 2.0) * self.scale).round() / self.scale - baseline;
            let brush = self.paint(c);
            self.target.DrawTextLayout(v(pt(x, y)), &layout, &brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
        }
    }

    fn paragraph(&mut self, r: Rect, text: &str, style: Style, c: Color) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        let (layout, height) = {
            let l = self.line(text, style, Some(r.w));
            (l.layout.clone(), l.height)
        };
        let brush = self.paint(c);
        unsafe { self.target.DrawTextLayout(v(pt(r.x, r.y)), &layout, &brush, D2D1_DRAW_TEXT_OPTIONS_NONE) };
        height
    }

    fn width(&mut self, text: &str, style: Style) -> f32 {
        self.line(text, style, None).width
    }

    fn height(&mut self, text: &str, style: Style, width: f32) -> f32 {
        if text.is_empty() {
            0.0
        } else {
            self.line(text, style, Some(width)).height
        }
    }

    fn clip(&mut self, r: Rect) {
        unsafe { self.target.PushAxisAlignedClip(&self.snap(r), D2D1_ANTIALIAS_MODE_ALIASED) };
    }

    fn unclip(&mut self) {
        unsafe { self.target.PopAxisAlignedClip() };
    }

    fn set_fade(&mut self, by: f32) -> f32 {
        std::mem::replace(&mut self.fade, by)
    }
}

/// Write a picture as a PNG file (screenshots for the documentation, and for
/// looking at the window without one).
pub fn save_png(canvas: &Canvas, path: &std::path::Path) -> Result<()> {
    use windows::Win32::Graphics::Imaging::*;
    use windows::Win32::System::Com::*;
    let (w, h, pixels) = canvas.pixels();
    let mut opaque = pixels.to_vec();
    opaque.chunks_exact_mut(4).for_each(|p| p[3] = 255);
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let factory: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let stream = factory.CreateStream()?;
        stream.InitializeFromFilename(&HSTRING::from(path.as_os_str()), windows::Win32::Foundation::GENERIC_WRITE.0)?;
        let encoder = factory.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
        encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let mut frame = None;
        encoder.CreateNewFrame(&mut frame, std::ptr::null_mut())?;
        let frame = frame.expect("a frame");
        frame.Initialize(None)?;
        frame.SetSize(w as u32, h as u32)?;
        let mut format = GUID_WICPixelFormat32bppBGRA;
        frame.SetPixelFormat(&mut format)?;
        frame.WritePixels(h as u32, w as u32 * 4, &opaque)?;
        frame.Commit()?;
        encoder.Commit()?;
    }
    Ok(())
}
