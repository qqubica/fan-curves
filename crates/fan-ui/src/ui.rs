//! The widget core. One function draws the window from the state and answers
//! the mouse and the keyboard in the same pass, so what is on the screen and
//! what can be clicked are never two descriptions of the same thing.
//!
//! It knows nothing about fans, and nothing about Windows.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};

use crate::paint::*;
use crate::theme::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Tab,
    Enter,
    Space,
    Escape,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    Delete,
    Backspace,
    Undo,
    Redo,
    SelectAll,
}

/// What happened since the last step.
#[derive(Debug, Clone, Default)]
pub struct Input {
    /// None while the pointer is somewhere else.
    pub mouse: Option<Point>,
    pub pressed: bool,
    pub released: bool,
    pub right_pressed: bool,
    pub double: bool,
    /// Notches; away from the user is positive.
    pub wheel: f32,
    pub shift: bool,
    pub ctrl: bool,
    pub keys: Vec<Key>,
    pub typed: String,
    /// Seconds, for motion and for tips.
    pub now: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Cursor {
    #[default]
    Arrow,
    Hand,
    Move,
    Cross,
    Text,
}

pub type Id = u64;

pub fn id(what: impl Hash) -> Id {
    let mut h = DefaultHasher::new();
    what.hash(&mut h);
    h.finish()
}

#[derive(Default)]
struct Editor {
    id: Id,
    text: String,
    /// In characters.
    caret: usize,
    all: bool,
}

/// What the core remembers from one step to the next.
#[derive(Default)]
pub struct Memory {
    active: Option<Id>,
    /// Where the button went down.
    grip: Point,
    moved: bool,
    focus: Option<Id>,
    /// The keyboard moved the focus, so it must be visible.
    by_key: bool,
    order: Vec<Id>,
    motion: HashMap<Id, (f32, f64)>,
    scrolls: HashMap<Id, f32>,
    hover: Option<(Id, f64)>,
    editor: Option<Editor>,
    /// The system asks for no motion.
    pub still: bool,
}

impl Memory {
    /// Whether the mouse button is down on something.
    pub fn is_holding(&self) -> bool {
        self.active.is_some()
    }

    /// The window is gone from under the hand.
    pub fn let_go(&mut self) {
        self.active = None;
    }

    /// Whether a text is being edited.
    pub fn is_typing(&self) -> bool {
        self.editor.is_some()
    }
}

pub struct Ui<'a> {
    pub p: &'a mut dyn Painter,
    pub input: &'a Input,
    pub mem: &'a mut Memory,
    clips: Vec<Rect>,
    order: Vec<Id>,
    hovered: Option<Id>,
    tip: Option<(Rect, String)>,
    pub cursor: Cursor,
    /// Seconds until the picture changes without any input.
    pub again: Option<f64>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Touch {
    pub over: bool,
    /// The button went down on it and is still down.
    pub held: bool,
    pub released: bool,
    pub clicked: bool,
    pub focused: bool,
}

/// A value under a slider: where the hand has it now, and whether it let go.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Slide {
    Rest,
    Moving(f64),
    Done(f64),
}

/// The values that a slider can take.
#[derive(Debug, Clone, Copy)]
pub enum Scale {
    Even { from: f64, to: f64, step: f64 },
    Notches(&'static [f64]),
}

impl Scale {
    fn notches(self) -> usize {
        match self {
            Scale::Even { from, to, step } => ((to - from) / step).round() as usize,
            Scale::Notches(all) => all.len() - 1,
        }
    }

    fn at(self, notch: usize) -> f64 {
        match self {
            Scale::Even { from, step, .. } => from + step * notch as f64,
            Scale::Notches(all) => all[notch.min(all.len() - 1)],
        }
    }

    /// Where a value lies, 0 to 1. A value between two notches (from a
    /// hand-edited file) stays between them.
    fn position(self, value: f64) -> f64 {
        match self {
            Scale::Even { from, to, .. } => ((value - from) / (to - from)).clamp(0.0, 1.0),
            Scale::Notches(all) => {
                let i = all.partition_point(|v| *v <= value);
                if i == 0 {
                    return 0.0;
                }
                let next = all.get(i).map_or(0.0, |n| (value - all[i - 1]) / (n - all[i - 1]));
                ((i - 1) as f64 + next) / (all.len() - 1) as f64
            }
        }
    }

    fn nearest(self, position: f64) -> f64 {
        self.at((position.clamp(0.0, 1.0) * self.notches() as f64).round() as usize)
    }

    /// One notch from a value, up or down.
    fn step(self, value: f64, up: bool) -> f64 {
        let exact = self.position(value) * self.notches() as f64;
        let to = if up { (exact + 1e-6).floor() + 1.0 } else { (exact - 1e-6).ceil() - 1.0 };
        self.at(to.clamp(0.0, self.notches() as f64) as usize)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Look {
    Normal,
    /// It is the one that is on.
    On,
}

const TIP_DELAY: f64 = 0.45;

impl<'a> Ui<'a> {
    pub fn new(p: &'a mut dyn Painter, input: &'a Input, mem: &'a mut Memory) -> Self {
        Self {
            p,
            input,
            mem,
            clips: Vec::new(),
            order: Vec::new(),
            hovered: None,
            tip: None,
            cursor: Cursor::Arrow,
            again: None,
        }
    }

    /// After everything has been drawn.
    pub fn finish(&mut self, window: Rect) {
        if self.input.released {
            self.mem.active = None;
        }
        self.mem.order = std::mem::take(&mut self.order);
        for key in &self.input.keys {
            if *key == Key::Tab && !self.mem.order.is_empty() {
                let n = self.mem.order.len();
                let now = self.mem.focus.and_then(|f| self.mem.order.iter().position(|i| *i == f));
                let next = match (now, self.input.shift) {
                    (None, false) => 0,
                    (None, true) => n - 1,
                    (Some(i), false) => (i + 1) % n,
                    (Some(i), true) => (i + n - 1) % n,
                };
                self.mem.focus = Some(self.mem.order[next]);
                self.mem.by_key = true;
                self.soon();
            }
            if *key == Key::Escape {
                self.mem.focus = None;
            }
        }
        // The tip of what the pointer rests on.
        let now = self.input.now;
        self.mem.motion.retain(|_, (_, seen)| now - *seen < 5.0);
        match (self.hovered, self.mem.hover) {
            (Some(id), Some((old, _))) if id == old => {}
            (Some(id), _) => self.mem.hover = Some((id, now)),
            (None, _) => self.mem.hover = None,
        }
        if self.input.pressed {
            // A click has been the answer to the question.
            self.mem.hover = self.mem.hover.map(|(id, _)| (id, now + 3600.0));
        }
        if let (Some((at, text)), Some((_, since))) = (self.tip.take(), self.mem.hover) {
            let left = since + TIP_DELAY - now;
            if left > 0.0 {
                self.again_in(left);
            } else {
                self.draw_tip(at, &text, window);
            }
        }
    }

    fn draw_tip(&mut self, at: Rect, text: &str, window: Rect) {
        const WIDTH: f32 = 268.0;
        let one = self.p.width(text, SMALL);
        let w = one.min(WIDTH - 24.0).ceil() + 1.0;
        let h = self.p.height(text, SMALL, w);
        let x = at.x.min(window.right() - w - 32.0).max(8.0);
        let below = at.bottom() + 6.0;
        let y = if below + h + 18.0 < window.bottom() { below } else { at.y - h - 24.0 };
        let r = rect(x, y, w + 24.0, h + 18.0);
        self.p.fill(r.grow(1.0), 9.0, CANVAS.alpha(0.6));
        self.p.fill(r, 8.0, RAISED);
        self.p.stroke(r, 8.0, 1.0, WHITE.alpha(0.14));
        self.p.paragraph(rect(x + 12.0, y + 9.0, w, h), text, SMALL, BODY.alpha(0.86));
    }

    pub fn soon(&mut self) {
        self.again_in(0.0);
    }

    pub fn again_in(&mut self, seconds: f64) {
        self.again = Some(self.again.map_or(seconds, |a| a.min(seconds)));
    }

    pub fn key(&self, key: Key) -> bool {
        self.input.keys.contains(&key)
    }

    pub fn typing(&self) -> bool {
        self.mem.is_typing()
    }

    /// Whether the hand holds anything.
    pub fn holding(&self) -> bool {
        self.mem.is_holding()
    }

    /// Whether the pointer rested on this at the end of the last step.
    pub fn was_over(&self, id: Id) -> bool {
        self.mem.hover.is_some_and(|(h, _)| h == id)
    }

    /// Whether the mouse button went down on this and is still down.
    pub fn held(&self, id: Id) -> bool {
        self.mem.active == Some(id)
    }

    /// How far the hand has moved what it holds; None as long as it may be a
    /// mere click.
    pub fn dragged(&mut self, slack: f32) -> Option<Point> {
        let (m, g) = (self.input.mouse?, self.mem.grip);
        let by = pt(m.x - g.x, m.y - g.y);
        self.mem.moved |= by.x.hypot(by.y) > slack;
        self.mem.moved.then_some(by)
    }

    pub fn clip(&mut self, r: Rect) {
        let r = self.clips.last().map_or(r, |c| c.meet(r));
        self.clips.push(r);
        self.p.clip(r);
    }

    pub fn unclip(&mut self) {
        self.clips.pop();
        self.p.unclip();
    }

    /// Whether the pointer is over a part that is visible and free.
    pub fn over(&self, r: Rect) -> bool {
        self.input.mouse.is_some_and(|m| r.contains(m) && self.clips.last().is_none_or(|c| c.contains(m)))
    }

    /// Mouse and keyboard on one rectangle.
    pub fn touch(&mut self, id: Id, r: Rect) -> Touch {
        let inside = self.over(r);
        let over = inside && self.mem.active.is_none_or(|a| a == id);
        if over {
            self.hovered = Some(id);
        }
        let pressed = over && self.input.pressed;
        if pressed {
            self.mem.active = Some(id);
            self.mem.grip = self.input.mouse.unwrap_or_default();
            self.mem.moved = false;
            self.mem.focus = Some(id);
            self.mem.by_key = false;
        }
        let held = self.mem.active == Some(id);
        let released = held && self.input.released;
        self.order.push(id);
        let focused = self.mem.focus == Some(id) && self.mem.by_key;
        let by_key = focused && (self.key(Key::Space) || self.key(Key::Enter));
        Touch { over, held, released, clicked: (released && inside) || by_key, focused }
    }

    /// The pointer gives nothing away here, but the tip still shows.
    pub fn tip(&mut self, id: Id, r: Rect, text: &str) {
        if self.over(r) && self.mem.active.is_none() {
            self.hovered.get_or_insert(id);
            if self.tip.as_ref().is_none_or(|(old, _)| old.w * old.h >= r.w * r.h) {
                self.tip = Some((r, text.to_string()));
            }
        }
    }

    pub fn focus_ring(&mut self, r: Rect, radius: f32) {
        self.p.stroke(r.grow(2.5), radius + 2.5, 1.5, WHITE.alpha(0.75));
    }

    /// A number on its way to a goal, at about this speed (in seconds).
    pub fn motion(&mut self, id: Id, goal: f32, seconds: f32) -> f32 {
        let now = self.input.now;
        let (value, since) = *self.mem.motion.entry(id).or_insert((goal, now));
        if value == goal {
            self.mem.motion.insert(id, (goal, now));
            return goal;
        }
        let dt = (now - since).clamp(0.0, 0.1) as f32;
        let mut next = goal + (value - goal) * (-dt * 4.0 / seconds).exp();
        if self.mem.still || (next - goal).abs() < 0.002 * (1.0 + goal.abs()) {
            next = goal;
        } else {
            self.soon();
        }
        self.mem.motion.insert(id, (next, now));
        next
    }

    fn glow(&mut self, id: Id, t: &Touch) -> f32 {
        let goal = if t.held { 1.5 } else { f32::from(u8::from(t.over)) };
        self.motion(id ^ 0x9e37, goal, 0.12)
    }

    // ---- widgets ----

    pub fn button(&mut self, r: Rect, text: &str, look: Look) -> bool {
        let id = id(("button", text, r.x as i32, r.y as i32));
        let t = self.touch(id, r);
        let glow = self.glow(id, &t);
        let base = if look == Look::On { 0.14 } else { 0.055 };
        self.p.fill(r, CONTROL_RADIUS, WHITE.alpha(base + 0.05 * glow));
        if look == Look::On {
            self.p.stroke(r, CONTROL_RADIUS, 1.0, WHITE.alpha(0.16));
        }
        self.p.text(r.inset(8.0, 0.0), text, TEXT, STRONG, Align::Center);
        if t.focused {
            self.focus_ring(r, CONTROL_RADIUS);
        }
        if t.over {
            self.cursor = Cursor::Hand;
        }
        t.clicked
    }

    /// Several names in one bar, one of them on.
    pub fn choice(&mut self, r: Rect, names: &[&str], on: Option<usize>, style: Style) -> Option<usize> {
        let mut clicked = None;
        self.p.fill(r, CONTROL_RADIUS + 1.0, WHITE.alpha(0.045));
        let w = r.w / names.len() as f32;
        if let Some(i) = on {
            let x = self.motion(id(("choice", names[0], r.y as i32, r.x as i32)), r.x + w * i as f32, 0.14);
            let knob = rect(x, r.y, w, r.h).inset(2.0, 2.0);
            self.p.fill(knob, CONTROL_RADIUS - 1.0, WHITE.alpha(0.125));
        }
        for (i, name) in names.iter().enumerate() {
            let cell = rect(r.x + w * i as f32, r.y, w, r.h);
            let id = id(("choice", *name, i, r.x as i32, r.y as i32));
            let t = self.touch(id, cell);
            let glow = self.glow(id, &t).min(1.0);
            let ink = if on == Some(i) { STRONG } else { QUIET.mix(BODY, glow) };
            self.p.text(cell.inset(5.0, 0.0), name, style, ink, Align::Center);
            if t.focused {
                self.focus_ring(cell.inset(2.0, 2.0), CONTROL_RADIUS - 1.0);
            }
            if t.over {
                self.cursor = Cursor::Hand;
            }
            if t.clicked {
                clicked = Some(i);
            }
        }
        clicked
    }

    /// An on/off switch at the right end of a row; the whole row answers.
    pub fn switch(&mut self, row: Rect, name: &str, style: Style, on: bool) -> bool {
        let id = id(("switch", name, row.y as i32));
        let t = self.touch(id, row);
        let glow = self.glow(id, &t).min(1.0);
        let at = self.motion(id ^ 1, f32::from(u8::from(on)), 0.12);
        let ink = if on { STRONG } else { BODY };
        self.p.text(rect(row.x, row.y, row.w - 40.0, row.h), name, style, ink, Align::Left);
        let r = rect(row.right() - 30.0, row.mid_y() - 8.5, 30.0, 17.0);
        self.p.fill(r, 8.5, WHITE.alpha(0.10 + 0.04 * glow + 0.72 * at));
        let knob = pt(r.x + 8.5 + 13.0 * at, r.mid_y());
        self.p.disc(knob, 5.5 + 0.5 * glow, WHITE.alpha(0.62).mix(CARD, at));
        if t.focused {
            self.focus_ring(r, 8.5);
        }
        if t.over {
            self.cursor = Cursor::Hand;
        }
        t.clicked
    }

    /// A box to tick, with its name.
    pub fn check(&mut self, r: Rect, on: bool, key: impl Hash) -> bool {
        let id = id(("check", key));
        let t = self.touch(id, r);
        let glow = self.glow(id, &t).min(1.0);
        let at = self.motion(id ^ 1, f32::from(u8::from(on)), 0.1);
        let b = rect(r.x, r.mid_y() - 8.0, 16.0, 16.0);
        self.p.fill(b, 4.5, WHITE.alpha(0.05 + 0.04 * glow + 0.8 * at));
        if at < 0.99 {
            self.p.stroke(b, 4.5, 1.0, WHITE.alpha((0.28 + 0.2 * glow) * (1.0 - at)));
        }
        if at > 0.01 {
            let tick = [pt(b.x + 4.2, b.y + 8.3), pt(b.x + 7.0, b.y + 11.0), pt(b.x + 11.9, b.y + 5.3)];
            self.p.polyline(&tick, 1.8, CARD.alpha(at), Dash::Solid);
        }
        if t.focused {
            self.focus_ring(b, 4.5);
        }
        if t.over {
            self.cursor = Cursor::Hand;
        }
        t.clicked
    }

    /// The bar of a slider. Names and numbers beside it are the caller's.
    pub fn slider(&mut self, key: impl Hash, r: Rect, value: f64, scale: Scale) -> Slide {
        let id = id(("slider", key));
        let t = self.touch(id, r.grow(3.0));
        let glow = self.glow(id, &t);
        let bar = rect(r.x + 7.0, r.mid_y() - 1.5, r.w - 14.0, 3.0);
        let mut result = Slide::Rest;
        let mut shown = value;
        if t.held {
            if let Some(m) = self.input.mouse {
                shown = scale.nearest(f64::from((m.x - bar.x) / bar.w));
                result = Slide::Moving(shown);
            }
            if t.released {
                result = Slide::Done(shown);
            }
        } else if t.focused {
            let up = self.key(Key::Right) || self.key(Key::Up);
            if up || self.key(Key::Left) || self.key(Key::Down) {
                shown = scale.step(value, up);
                result = Slide::Done(shown);
            }
        }
        let x = bar.x + bar.w * scale.position(shown) as f32;
        self.p.fill(bar, 1.5, WHITE.alpha(0.13));
        self.p.fill(rect(bar.x, bar.y, x - bar.x, bar.h), 1.5, WHITE.alpha(0.60));
        self.p.disc(pt(x, bar.mid_y()), 8.5, CARD);
        self.p.disc(pt(x, bar.mid_y()), 5.6 + glow.min(1.0), WHITE.alpha(0.95));
        if t.focused {
            self.p.ring(pt(x, bar.mid_y()), 9.5, 1.5, WHITE.alpha(0.75));
        }
        if t.over {
            self.cursor = Cursor::Hand;
        }
        result
    }

    /// A part whose content may be taller than itself. `draw` gets the
    /// rectangle of the content and returns the height that it used.
    pub fn scroll(&mut self, key: impl Hash, r: Rect, draw: impl FnOnce(&mut Ui, Rect) -> f32) {
        let id = id(("scroll", key));
        let goal = *self.mem.scrolls.get(&id).unwrap_or(&0.0);
        let at = self.motion(id, goal, 0.10);
        self.clip(r);
        let height = draw(self, rect(r.x, r.y - at, r.w, r.h));
        self.unclip();
        let most = (height - r.h).max(0.0);
        let mut goal = goal;
        if self.over(r) && self.input.wheel != 0.0 {
            goal -= self.input.wheel * 64.0;
            self.soon();
        }
        let goal = goal.clamp(0.0, most);
        self.mem.scrolls.insert(id, goal);
        if most > 0.0 {
            // Content fades out where it goes on.
            for (more, y0, y1) in [(at > 0.5, r.y, r.y + 18.0), (at < most - 0.5, r.bottom(), r.bottom() - 18.0)] {
                if more {
                    let edge = [pt(r.x, y0), pt(r.right(), y0), pt(r.right(), y1), pt(r.x, y1)];
                    self.p.polygon(&edge, Fill::Down(CARD, y0, CARD.alpha(0.0), y1));
                }
            }
            let size = (r.h * r.h / height).max(28.0);
            let y = r.y + (r.h - size) * at / most;
            self.p.fill(rect(r.right() + 5.0, y, 3.0, size), 1.5, WHITE.alpha(0.16));
        }
    }

    /// Whether this text is being edited now.
    pub fn is_editing(&self, key: impl Hash) -> bool {
        self.mem.editor.as_ref().is_some_and(|e| e.id == id(("edit", key)))
    }

    pub fn start_editing(&mut self, key: impl Hash, text: &str) {
        self.mem.editor =
            Some(Editor { id: id(("edit", key)), text: text.into(), caret: text.chars().count(), all: true });
        self.soon();
    }

    /// The field of a text that is being edited. Returns the new text when it
    /// is done, and None as long as it is not; Escape returns the old one.
    pub fn editor(&mut self, r: Rect, old: &str, style: Style) -> Option<String> {
        let clicked_outside = self.input.pressed && !self.over(r);
        let mut e = self.mem.editor.take()?;
        let place = |text: &str, i: usize| text.char_indices().nth(i).map_or(text.len(), |(at, _)| at);
        for c in self.input.typed.chars().filter(|c| !c.is_control()) {
            if std::mem::take(&mut e.all) {
                e.text.clear();
                e.caret = 0;
            }
            if e.text.chars().count() < 40 {
                e.text.insert(place(&e.text, e.caret), c);
                e.caret += 1;
            }
        }
        for key in &self.input.keys {
            let last = e.text.chars().count();
            let all = std::mem::take(&mut e.all);
            match key {
                Key::Escape => return Some(old.to_string()),
                Key::Enter | Key::Tab => return Some(e.text.trim().to_string()),
                Key::SelectAll => e.all = true,
                Key::Backspace | Key::Delete if all => {
                    e.text.clear();
                    e.caret = 0;
                }
                Key::Backspace if e.caret > 0 => {
                    e.caret -= 1;
                    e.text.remove(place(&e.text, e.caret));
                }
                Key::Delete if e.caret < last => {
                    e.text.remove(place(&e.text, e.caret));
                }
                Key::Left => e.caret = if all { 0 } else { e.caret.saturating_sub(1) },
                Key::Right => e.caret = if all { last } else { (e.caret + 1).min(last) },
                Key::Home => e.caret = 0,
                Key::End => e.caret = last,
                _ => {}
            }
        }
        if clicked_outside {
            return Some(e.text.trim().to_string());
        }
        self.p.fill(r, 5.0, WHITE.alpha(0.08));
        self.p.stroke(r, 5.0, 1.0, WHITE.alpha(0.34));
        let inner = r.inset(6.0, 0.0);
        let before = self.p.width(&e.text[..place(&e.text, e.caret)], style);
        if e.all && !e.text.is_empty() {
            let w = self.p.width(&e.text, style).min(inner.w);
            self.p.fill(rect(inner.x - 1.0, r.y + 3.0, w + 2.0, r.h - 6.0), 3.0, WHITE.alpha(0.20));
        }
        self.p.text(inner, &e.text, style, STRONG, Align::Left);
        let on = (self.input.now * 1.9) as i64 % 2 == 0;
        if on && !e.all {
            let x = inner.x + before.min(inner.w) + 0.5;
            self.p.line(pt(x, r.y + 4.0), pt(x, r.bottom() - 4.0), 1.2, WHITE, Dash::Solid);
        }
        self.again_in(0.53);
        if self.over(r) {
            self.cursor = Cursor::Text;
        }
        self.mem.editor = Some(e);
        None
    }

    /// A surface that holds things: its edge catches a little light from
    /// above.
    pub fn card(&mut self, r: Rect) {
        self.p.fill(r, CARD_RADIUS, CARD);
        self.p.stroke(r, CARD_RADIUS, 1.0, HAIR);
        let (x, w) = (r.x + CARD_RADIUS, r.w - 2.0 * CARD_RADIUS);
        self.p.line(pt(x, r.y), pt(x + w, r.y), 1.0, WHITE.alpha(0.07), Dash::Solid);
    }
}

#[cfg(test)]
pub mod testing {
    //! A painter that remembers the texts, so that a test can look for a word
    //! on the screen and click it.
    use super::*;

    #[derive(Default)]
    pub struct Sheet {
        pub texts: Vec<(Rect, String)>,
        clips: Vec<Rect>,
    }

    impl Sheet {
        pub fn find(&self, text: &str) -> Option<Rect> {
            self.texts.iter().find(|(_, t)| t == text).map(|(r, _)| *r)
        }

        pub fn has(&self, part: &str) -> bool {
            self.texts.iter().any(|(_, t)| t.contains(part))
        }
    }

    impl Painter for Sheet {
        fn fill(&mut self, _: Rect, _: f32, _: Color) {}
        fn stroke(&mut self, _: Rect, _: f32, _: f32, _: Color) {}
        fn line(&mut self, _: Point, _: Point, _: f32, _: Color, _: Dash) {}
        fn polyline(&mut self, points: &[Point], _: f32, _: Color, _: Dash) {
            assert!(points.iter().all(|p| p.x.is_finite() && p.y.is_finite()), "a line through nowhere");
        }
        fn polygon(&mut self, points: &[Point], _: Fill) {
            assert!(points.iter().all(|p| p.x.is_finite() && p.y.is_finite()), "a shape around nowhere");
        }
        fn disc(&mut self, _: Point, _: f32, _: Color) {}
        fn ring(&mut self, _: Point, _: f32, _: f32, _: Color) {}
        fn text(&mut self, r: Rect, text: &str, style: Style, _: Color, align: Align) {
            let w = self.width(text, style).min(r.w);
            let x = match align {
                Align::Left => r.x,
                Align::Center => r.mid_x() - w / 2.0,
                Align::Right => r.right() - w,
            };
            let shown = self.clips.last().map_or(rect(x, r.y, w, r.h), |c| c.meet(rect(x, r.y, w, r.h)));
            self.texts.push((shown, text.to_string()));
        }
        fn paragraph(&mut self, r: Rect, text: &str, style: Style, _: Color) -> f32 {
            self.texts.push((r, text.to_string()));
            self.height(text, style, r.w)
        }
        fn width(&mut self, text: &str, style: Style) -> f32 {
            text.chars().count() as f32 * f32::from(style.size) / 10.0 * 0.53
        }
        fn height(&mut self, text: &str, style: Style, width: f32) -> f32 {
            (self.width(text, style) / width).ceil() * f32::from(style.size) / 10.0 * 1.42
        }
        fn clip(&mut self, r: Rect) {
            self.clips.push(r);
        }
        fn unclip(&mut self) {
            self.clips.pop().expect("a clip to take off");
        }
        fn set_fade(&mut self, _: f32) -> f32 {
            1.0
        }
    }

    /// Runs one step of a view with a mouse at a place.
    pub fn step<R>(mem: &mut Memory, input: Input, view: impl FnOnce(&mut Ui) -> R) -> (R, Sheet) {
        let mut sheet = Sheet::default();
        let mut ui = Ui::new(&mut sheet, &input, mem);
        let r = view(&mut ui);
        ui.finish(rect(0.0, 0.0, 2000.0, 2000.0));
        (r, sheet)
    }

    pub fn at(p: Point) -> Input {
        Input { mouse: Some(p), ..Default::default() }
    }

    /// Press and let go at a place, as two steps.
    pub fn click<R>(mem: &mut Memory, p: Point, mut view: impl FnMut(&mut Ui) -> R) -> R {
        step(mem, Input { pressed: true, ..at(p) }, &mut view);
        step(mem, Input { released: true, ..at(p) }, view).0
    }
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;

    #[test]
    fn a_button_answers_only_a_whole_click_on_itself() {
        let mut m = Memory::default();
        let r = rect(10.0, 10.0, 100.0, 30.0);
        let view = |ui: &mut Ui| ui.button(r, "Pause", Look::Normal);
        assert!(click(&mut m, pt(20.0, 20.0), view));
        assert!(!click(&mut m, pt(200.0, 20.0), view));
        // Pressed on it and let go elsewhere: the person changed their mind.
        step(&mut m, Input { pressed: true, ..at(pt(20.0, 20.0)) }, view);
        assert!(!step(&mut m, Input { released: true, ..at(pt(200.0, 20.0)) }, view).0);
        // Pressed elsewhere and let go on it.
        step(&mut m, Input { pressed: true, ..at(pt(200.0, 20.0)) }, view);
        assert!(!step(&mut m, Input { released: true, ..at(pt(20.0, 20.0)) }, view).0);
    }

    #[test]
    fn the_keyboard_reaches_everything() {
        let mut m = Memory::default();
        let view = |ui: &mut Ui| {
            let a = ui.button(rect(0.0, 0.0, 50.0, 20.0), "A", Look::Normal);
            let b = ui.button(rect(0.0, 30.0, 50.0, 20.0), "B", Look::Normal);
            (a, b)
        };
        let press = |k| Input { keys: vec![k], ..Default::default() };
        step(&mut m, press(Key::Tab), view);
        step(&mut m, press(Key::Tab), view);
        assert_eq!(step(&mut m, press(Key::Enter), view).0, (false, true));
        step(&mut m, Input { shift: true, ..press(Key::Tab) }, view);
        assert_eq!(step(&mut m, press(Key::Space), view).0, (true, false));
    }

    #[test]
    fn a_slider_moves_in_notches_and_is_done_when_let_go() {
        let mut m = Memory::default();
        let r = rect(0.0, 0.0, 114.0, 20.0); // the bar is 100 wide from 7
        let scale = Scale::Even { from: 0.0, to: 100.0, step: 5.0 };
        let view = |ui: &mut Ui| ui.slider("s", r, 50.0, scale);
        assert_eq!(step(&mut m, Input { pressed: true, ..at(pt(40.0, 10.0)) }, view).0, Slide::Moving(35.0));
        assert_eq!(step(&mut m, at(pt(500.0, 300.0)), view).0, Slide::Moving(100.0), "it follows outside too");
        assert_eq!(step(&mut m, Input { released: true, ..at(pt(27.0, 10.0)) }, view).0, Slide::Done(20.0));
        assert_eq!(step(&mut m, at(pt(27.0, 10.0)), view).0, Slide::Rest);
    }

    #[test]
    fn uneven_notches() {
        const S: Scale = Scale::Notches(&[0.0, 5.0, 10.0, 60.0, 300.0]);
        assert_eq!(S.nearest(0.5), 10.0);
        assert_eq!(S.position(10.0), 0.5);
        assert_eq!(S.position(35.0), 0.625, "a value between two notches keeps its place");
        assert_eq!((S.step(35.0, true), S.step(35.0, false)), (60.0, 10.0));
        assert_eq!((S.step(300.0, true), S.step(0.0, false)), (300.0, 0.0));
    }

    #[test]
    fn a_text_is_edited_with_the_keys_that_everybody_knows() {
        let mut m = Memory::default();
        let field = |ui: &mut Ui| ui.editor(rect(0.0, 0.0, 200.0, 20.0), "Old", TEXT);
        step(&mut m, Input::default(), |ui| ui.start_editing("n", "Old"));
        let typed = |s: &str| Input { typed: s.into(), ..Default::default() };
        let press = |k| Input { keys: vec![k], ..Default::default() };
        step(&mut m, typed("Ąb"), field); // replaces the selected text
        step(&mut m, press(Key::Left), field);
        step(&mut m, typed("x"), field);
        step(&mut m, press(Key::End), field);
        step(&mut m, press(Key::Backspace), field);
        assert_eq!(step(&mut m, press(Key::Enter), field).0.as_deref(), Some("Ąx"));
        step(&mut m, Input::default(), |ui| ui.start_editing("n", "Old"));
        step(&mut m, typed("new"), field);
        assert_eq!(step(&mut m, press(Key::Escape), field).0.as_deref(), Some("Old"));
    }
}
