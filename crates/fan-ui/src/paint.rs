//! What the views draw with: shapes, a few text styles, and a trait that hides
//! the system underneath. The views know nothing about Windows.

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

pub const fn pt(x: f32, y: f32) -> Point {
    Point { x, y }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

pub const fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect { x, y, w, h }
}

impl Rect {
    pub fn right(self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(self) -> f32 {
        self.y + self.h
    }

    pub fn mid_x(self) -> f32 {
        self.x + self.w / 2.0
    }

    pub fn mid_y(self) -> f32 {
        self.y + self.h / 2.0
    }

    pub fn contains(self, p: Point) -> bool {
        p.x >= self.x && p.x < self.right() && p.y >= self.y && p.y < self.bottom()
    }

    pub fn inset(self, dx: f32, dy: f32) -> Rect {
        rect(self.x + dx, self.y + dy, (self.w - 2.0 * dx).max(0.0), (self.h - 2.0 * dy).max(0.0))
    }

    pub fn grow(self, d: f32) -> Rect {
        rect(self.x - d, self.y - d, self.w + 2.0 * d, self.h + 2.0 * d)
    }

    pub fn meet(self, o: Rect) -> Rect {
        let (x, y) = (self.x.max(o.x), self.y.max(o.y));
        rect(x, y, (self.right().min(o.right()) - x).max(0.0), (self.bottom().min(o.bottom()) - y).max(0.0))
    }

    /// Cut a strip off one side and return it; what is left stays in `self`.
    pub fn take_top(&mut self, h: f32) -> Rect {
        let cut = rect(self.x, self.y, self.w, h.min(self.h));
        self.y += cut.h;
        self.h -= cut.h;
        cut
    }

    pub fn take_bottom(&mut self, h: f32) -> Rect {
        let h = h.min(self.h);
        self.h -= h;
        rect(self.x, self.bottom(), self.w, h)
    }

    pub fn take_left(&mut self, w: f32) -> Rect {
        let cut = rect(self.x, self.y, w.min(self.w), self.h);
        self.x += cut.w;
        self.w -= cut.w;
        cut
    }

    pub fn take_right(&mut self, w: f32) -> Rect {
        let w = w.min(self.w);
        self.w -= w;
        rect(self.right(), self.y, w, self.h)
    }
}

/// Straight alpha, sRGB.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    pub const fn hex(rgb: u32) -> Self {
        Self {
            r: ((rgb >> 16) & 0xff) as f32 / 255.0,
            g: ((rgb >> 8) & 0xff) as f32 / 255.0,
            b: (rgb & 0xff) as f32 / 255.0,
            a: 1.0,
        }
    }

    pub const fn alpha(self, a: f32) -> Self {
        Self { a, ..self }
    }

    /// The same color, fainter by a factor.
    pub fn fade(self, by: f32) -> Self {
        Self { a: self.a * by, ..self }
    }

    pub fn mix(self, o: Color, t: f32) -> Self {
        let m = |a: f32, b: f32| a + (b - a) * t;
        Self { r: m(self.r, o.r), g: m(self.g, o.g), b: m(self.b, o.b), a: m(self.a, o.a) }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Face {
    /// Numbers and names of things: the lettering of machine plates and
    /// gauges (DIN 1451, as Bahnschrift in every Windows since 10).
    Dial,
    /// Sentences.
    Text,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Style {
    pub face: Face,
    /// Tenths of a pixel.
    pub size: u16,
    pub weight: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Fill {
    Flat(Color),
    /// From the first color at the first height to the second at the second.
    Down(Color, f32, Color, f32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dash {
    Solid,
    Dashed,
    Dotted,
}

pub trait Painter {
    fn fill(&mut self, r: Rect, radius: f32, c: Color);
    /// An outline that lies inside the rectangle.
    fn stroke(&mut self, r: Rect, radius: f32, width: f32, c: Color);
    fn line(&mut self, a: Point, b: Point, width: f32, c: Color, dash: Dash);
    fn polyline(&mut self, points: &[Point], width: f32, c: Color, dash: Dash);
    fn polygon(&mut self, points: &[Point], fill: Fill);
    fn disc(&mut self, center: Point, radius: f32, c: Color);
    fn ring(&mut self, center: Point, radius: f32, width: f32, c: Color);

    /// One line, its capitals centered on the middle of the rectangle, cut
    /// with an ellipsis when it does not fit.
    fn text(&mut self, r: Rect, text: &str, style: Style, c: Color, align: Align);
    /// Text that wraps at the width. Returns its height.
    fn paragraph(&mut self, r: Rect, text: &str, style: Style, c: Color) -> f32;
    fn width(&mut self, text: &str, style: Style) -> f32;
    /// Height of a wrapped text without drawing it.
    fn height(&mut self, text: &str, style: Style, width: f32) -> f32;

    fn clip(&mut self, r: Rect);
    fn unclip(&mut self);
    /// Everything that follows is fainter by this factor, until the next
    /// call. Returns the factor that was in force.
    fn set_fade(&mut self, by: f32) -> f32;
}
