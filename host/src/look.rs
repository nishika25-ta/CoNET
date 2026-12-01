//! CoNET's design system on Windows: color themes, type, and the shapes everything is drawn with.

use std::cell::RefCell;
use std::collections::HashMap;

use windows::core::w;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;

/// One color theme. Values are 0xRRGGBB.
pub struct Theme {
    pub dark: bool,
    /// Window frame and sidebar.
    pub canvas: u32,
    /// The page.
    pub panel: u32,
    pub card: u32,
    pub raised: u32,
    pub hover: u32,
    pub line: u32,
    pub line_strong: u32,
    pub text: u32,
    pub dim: u32,
    pub faint: u32,
    /// Main action.
    pub primary: u32,
    pub primary_hover: u32,
    pub on_primary: u32,
    pub brand: u32,
    pub brand_text: u32,
    pub brand_soft: u32,
    pub good: u32,
    pub good_soft: u32,
    pub bad: u32,
    pub bad_soft: u32,
}

pub const LIGHT: Theme = Theme {
    dark: false,
    canvas: 0xF1F2F4,
    panel: 0xFCFCFD,
    card: 0xFFFFFF,
    raised: 0xF6F7F9,
    hover: 0xEDEFF2,
    line: 0xE6E8EC,
    line_strong: 0xD3D7DE,
    text: 0x111418,
    dim: 0x5A626D,
    faint: 0x69717D,
    primary: 0x15181C,
    primary_hover: 0x2B3038,
    on_primary: 0xFFFFFF,
    brand: 0xFFC400,
    brand_text: 0x8A5A00,
    brand_soft: 0xFFF5D1,
    good: 0x0A7A41,
    good_soft: 0xE3F6EB,
    bad: 0xC4261D,
    bad_soft: 0xFDEBEA,
};

pub const DARK: Theme = Theme {
    dark: true,
    canvas: 0x0B0C0E,
    panel: 0x111316,
    card: 0x171A1E,
    raised: 0x1E2126,
    hover: 0x262A30,
    line: 0x262A30,
    line_strong: 0x3A404A,
    text: 0xF3F4F6,
    dim: 0xA3ABB7,
    faint: 0x8A93A0,
    primary: 0xFFC400,
    primary_hover: 0xFFD447,
    on_primary: 0x16130A,
    brand: 0xFFC400,
    brand_text: 0xFFD65C,
    brand_soft: 0x2C2510,
    good: 0x43CB83,
    good_soft: 0x12291D,
    bad: 0xFF7B72,
    bad_soft: 0x321715,
};

pub fn color(rgb: u32, alpha: f32) -> D2D1_COLOR_F {
    let c = |shift: u32| ((rgb >> shift) & 0xFF) as f32 / 255.0;
    D2D1_COLOR_F { r: c(16), g: c(8), b: c(0), a: alpha }
}

pub fn mix(a: u32, b: u32, t: f32) -> u32 {
    let t = t.clamp(0.0, 1.0);
    let ch = |s: u32| {
        let (x, y) = (((a >> s) & 0xFF) as f32, ((b >> s) & 0xFF) as f32);
        ((x + (y - x) * t).round() as u32) << s
    };
    ch(16) | ch(8) | ch(0)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct R {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl R {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    pub fn d2d(&self) -> D2D_RECT_F {
        D2D_RECT_F { left: self.x, top: self.y, right: self.right(), bottom: self.bottom() }
    }
    pub fn inset(&self, d: f32) -> Self {
        Self::new(self.x + d, self.y + d, self.w - 2.0 * d, self.h - 2.0 * d)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Align {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Face {
    Regular,
    Semibold,
    Icon,
}

/// Text formats, made on first use.
pub struct Type {
    dw: IDWriteFactory,
    made: RefCell<HashMap<(u32, Face, Align), IDWriteTextFormat>>,
}

impl Type {
    pub fn new() -> windows::core::Result<Self> {
        Ok(Self { dw: unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? }, made: RefCell::default() })
    }

    fn format(&self, size: f32, face: Face, align: Align) -> Option<IDWriteTextFormat> {
        let key = ((size * 10.0) as u32, face, align);
        if let Some(f) = self.made.borrow().get(&key) {
            return Some(f.clone());
        }
        let family = match face {
            Face::Icon => w!("Segoe Fluent Icons"),
            _ if size >= 19.0 => w!("Segoe UI Variable Display"),
            _ => w!("Segoe UI Variable Text"),
        };
        let weight = if face == Face::Semibold { DWRITE_FONT_WEIGHT_SEMI_BOLD } else { DWRITE_FONT_WEIGHT_NORMAL };
        let made = unsafe {
            let f = self
                .dw
                .CreateTextFormat(family, None, weight, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, w!("en-us"))
                .ok()?;
            let a = match align {
                Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
                Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                Align::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
            };
            let _ = f.SetTextAlignment(a);
            let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            if let Ok(dots) = self.dw.CreateEllipsisTrimmingSign(&f) {
                let trim = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, delimiter: 0, delimiterCount: 0 };
                let _ = f.SetTrimming(&trim, &dots);
            }
            f
        };
        self.made.borrow_mut().insert(key, made.clone());
        Some(made)
    }

    /// Width of one line of text.
    pub fn width(&self, s: &str, size: f32, face: Face) -> f32 {
        let Some(f) = self.format(size, face, Align::Left) else { return 0.0 };
        let t: Vec<u16> = s.encode_utf16().collect();
        unsafe {
            let Ok(layout) = self.dw.CreateTextLayout(&t, &f, 4000.0, 100.0) else { return 0.0 };
            let mut m = DWRITE_TEXT_METRICS::default();
            let _ = layout.GetMetrics(&mut m);
            m.widthIncludingTrailingWhitespace
        }
    }
}

/// Icons by what they mean (Segoe Fluent Icons).
pub mod icon {
    pub const HOME: &str = "\u{E80F}";
    pub const SCREEN: &str = "\u{E7F4}";
    pub const DEVICES: &str = "\u{E772}";
    pub const TABLET: &str = "\u{E70A}";
    pub const SETTINGS: &str = "\u{E713}";
    pub const ADD: &str = "\u{E710}";
    pub const WIFI: &str = "\u{E701}";
    pub const CABLE: &str = "\u{E88E}";
    pub const REFRESH: &str = "\u{E72C}";
    pub const PAUSE: &str = "\u{E769}";
    pub const PLAY: &str = "\u{E768}";
    pub const CHECK: &str = "\u{E73E}";
    pub const WARNING: &str = "\u{E7BA}";
}

pub struct Painter<'a> {
    pub rt: &'a ID2D1RenderTarget,
    pub d2d: &'a ID2D1Factory,
    pub brush: ID2D1SolidColorBrush,
    pub kind: &'a Type,
    pub t: &'a Theme,
    /// Everything fades by this while a page or dialog appears.
    pub alpha: f32,
}

fn round(r: R, radius: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius }
}

impl Painter<'_> {
    unsafe fn ink(&self, rgb: u32, alpha: f32) -> &ID2D1SolidColorBrush {
        self.brush.SetColor(&color(rgb, alpha * self.alpha));
        &self.brush
    }
    pub unsafe fn fill(&self, r: R, radius: f32, rgb: u32) {
        self.fill_a(r, radius, rgb, 1.0);
    }
    pub unsafe fn fill_a(&self, r: R, radius: f32, rgb: u32, alpha: f32) {
        self.rt.FillRoundedRectangle(&round(r, radius), self.ink(rgb, alpha));
    }
    pub unsafe fn line(&self, r: R, radius: f32, rgb: u32, width: f32) {
        self.rt.DrawRoundedRectangle(&round(r.inset(width / 2.0), radius), self.ink(rgb, 1.0), width, None);
    }
    pub unsafe fn rule(&self, x: f32, y: f32, w: f32) {
        self.rt.FillRectangle(&R::new(x, y, w, 1.0).d2d(), self.ink(self.t.line, 1.0));
    }
    pub unsafe fn dot(&self, x: f32, y: f32, radius: f32, rgb: u32) {
        let e = D2D1_ELLIPSE { point: D2D_POINT_2F { x, y }, radiusX: radius, radiusY: radius };
        self.rt.FillEllipse(&e, self.ink(rgb, 1.0));
    }
    /// Soft shadow: many faint layers that add up to `strength` at the edge and fade to nothing at
    /// `depth`, as blur is not available everywhere.
    pub unsafe fn shadow(&self, r: R, radius: f32, depth: f32, strength: f32) {
        let layers = (depth as usize).clamp(6, 26);
        for i in (1..=layers).rev() {
            let k = i as f32 / layers as f32;
            let g = depth * k;
            let s = R::new(r.x - g, r.y - g + depth * 0.32, r.w + 2.0 * g, r.h + 2.0 * g);
            self.fill_a(s, radius + g, 0x0B1220, strength * 2.0 * (1.0 - k) / layers as f32 + 0.0006);
        }
    }
    pub unsafe fn card(&self, r: R) {
        if !self.t.dark {
            self.shadow(r, 12.0, 14.0, 0.05);
        }
        self.fill(r, 12.0, self.t.card);
        self.line(r, 12.0, self.t.line, 1.0);
    }
    pub unsafe fn gradient(&self, r: R, radius: f32, from: u32, to: u32) {
        let stops = [
            D2D1_GRADIENT_STOP { position: 0.0, color: color(from, self.alpha) },
            D2D1_GRADIENT_STOP { position: 1.0, color: color(to, self.alpha) },
        ];
        let Ok(list) = self.rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP) else { return };
        let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
            startPoint: D2D_POINT_2F { x: r.x, y: r.y },
            endPoint: D2D_POINT_2F { x: r.x + r.w * 0.5, y: r.bottom() },
        };
        if let Ok(b) = self.rt.CreateLinearGradientBrush(&props, None, &list) {
            self.rt.FillRoundedRectangle(&round(r, radius), &b);
        }
    }
    pub unsafe fn text_in(&self, s: &str, r: R, size: f32, face: Face, align: Align, rgb: u32) {
        let Some(f) = self.kind.format(size, face, align) else { return };
        let t: Vec<u16> = s.encode_utf16().collect();
        self.rt.DrawText(&t, &f, &r.d2d(), self.ink(rgb, 1.0), D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
    }
    pub unsafe fn strong(&self, s: &str, r: R, rgb: u32) {
        self.text_in(s, r, 14.0, Face::Semibold, Align::Left, rgb);
    }
    pub unsafe fn small(&self, s: &str, r: R, rgb: u32) {
        self.text_in(s, r, 12.5, Face::Regular, Align::Left, rgb);
    }
    pub unsafe fn icon(&self, glyph: &str, r: R, size: f32, rgb: u32) {
        self.text_in(glyph, r, size, Face::Icon, Align::Center, rgb);
    }
    /// A small label with a tinted ground. Returns its width.
    pub unsafe fn badge(&self, s: &str, x: f32, y: f32, ground: u32, ink: u32, dot: bool) -> f32 {
        let lead = if dot { 14.0 } else { 0.0 };
        let w = self.kind.width(s, 12.5, Face::Semibold) + 20.0 + lead;
        let r = R::new(x, y, w, 24.0);
        self.fill(r, 12.0, ground);
        if dot {
            self.dot(x + 14.0, y + 12.0, 3.5, ink);
        }
        self.text_in(s, R::new(x + 10.0 + lead, y, w - 14.0 - lead, 24.0), 12.5, Face::Semibold, Align::Left, ink);
        w
    }
    /// A line chart of `values` (oldest first) with a tinted area under it.
    pub unsafe fn spark(&self, r: R, values: &[f32], top: f32, rgb: u32) {
        if values.len() < 2 {
            return;
        }
        let top = values.iter().copied().fold(top, f32::max).max(0.001);
        let n = values.len() - 1;
        let at = |i: usize| D2D_POINT_2F { x: r.x + r.w * i as f32 / n as f32, y: r.bottom() - r.h * (values[i] / top).clamp(0.0, 1.0) };
        let draw = || -> windows::core::Result<()> {
            for area in [true, false] {
                let path = self.d2d.CreatePathGeometry()?;
                let sink = path.Open()?;
                let first = if area { D2D_POINT_2F { x: r.x, y: r.bottom() } } else { at(0) };
                sink.BeginFigure(first, if area { D2D1_FIGURE_BEGIN_FILLED } else { D2D1_FIGURE_BEGIN_HOLLOW });
                if area {
                    sink.AddLine(at(0));
                }
                for i in 1..=n {
                    let (a, b) = (at(i - 1), at(i));
                    let mx = (a.x + b.x) / 2.0;
                    sink.AddBezier(&D2D1_BEZIER_SEGMENT { point1: D2D_POINT_2F { x: mx, y: a.y }, point2: D2D_POINT_2F { x: mx, y: b.y }, point3: b });
                }
                if area {
                    sink.AddLine(D2D_POINT_2F { x: r.right(), y: r.bottom() });
                }
                sink.EndFigure(if area { D2D1_FIGURE_END_CLOSED } else { D2D1_FIGURE_END_OPEN });
                sink.Close()?;
                if area {
                    let stops = [
                        D2D1_GRADIENT_STOP { position: 0.0, color: color(rgb, 0.26 * self.alpha) },
                        D2D1_GRADIENT_STOP { position: 1.0, color: color(rgb, 0.0) },
                    ];
                    let list = self.rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?;
                    let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                        startPoint: D2D_POINT_2F { x: 0.0, y: r.y },
                        endPoint: D2D_POINT_2F { x: 0.0, y: r.bottom() },
                    };
                    let b = self.rt.CreateLinearGradientBrush(&props, None, &list)?;
                    self.rt.FillGeometry(&path, &b, None);
                } else {
                    self.rt.DrawGeometry(&path, self.ink(rgb, 1.0), 2.0, None);
                }
            }
            Ok(())
        };
        let _ = draw();
    }
    /// The CoNET mark: a C-shaped screen with a second screen plugged into it.
    pub unsafe fn mark(&self, r: R) {
        let u = r.w / 112.0;
        self.fill(r, 26.0 * u, if self.t.dark { 0x22262C } else { 0x15181C });
        let bar = |l: f32, t: f32, rr: f32, b: f32, rgb: u32, rad: f32| self.fill(R::new(r.x + l * u, r.y + t * u, (rr - l) * u, (b - t) * u), rad * u, rgb);
        let white = 0xF6F7F9;
        bar(18.0, 22.0, 84.0, 35.0, white, 3.0);
        bar(18.0, 77.0, 84.0, 90.0, white, 3.0);
        bar(18.0, 22.0, 31.0, 90.0, white, 3.0);
        bar(71.0, 22.0, 84.0, 42.0, white, 3.0);
        bar(71.0, 70.0, 84.0, 90.0, white, 3.0);
        bar(50.0, 44.0, 96.0, 68.0, self.t.brand, 4.0);
    }
}
