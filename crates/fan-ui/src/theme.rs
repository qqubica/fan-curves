//! The look, in one place.
//!
//! A precision instrument: near-black surfaces in three heights, white in four
//! strengths, and one color. The color means heat that is there now, and
//! nothing else ever wears it.

use crate::paint::{Color, Face, Style};

pub const CANVAS: Color = Color::hex(0x0a0a0d);
pub const CARD: Color = Color::hex(0x111116);
pub const RAISED: Color = Color::hex(0x1b1b22);

pub const WHITE: Color = Color::hex(0xffffff);
/// Values, and what one reads first.
pub const STRONG: Color = WHITE.alpha(0.94);
pub const BODY: Color = WHITE.alpha(0.70);
pub const QUIET: Color = WHITE.alpha(0.46);
/// Grids, inactive parts.
pub const FAINT: Color = WHITE.alpha(0.24);
pub const HAIR: Color = WHITE.alpha(0.075);
/// Heat, now.
pub const HEAT: Color = Color::hex(0xff9e5e);

pub const fn dial(size: u16, weight: u16) -> Style {
    Style { face: Face::Dial, size: size * 10, weight }
}

pub const HERO: Style = dial(50, 300);
pub const NUMBER: Style = dial(20, 400);
pub const NAME: Style = dial(15, 400);
pub const VALUE: Style = dial(13, 400);
pub const AXIS: Style = dial(11, 400);
pub const TEXT: Style = Style { face: Face::Text, size: 125, weight: 400 };
pub const SMALL: Style = Style { face: Face::Text, size: 115, weight: 400 };

/// Rounder things lie further back: window, card, control.
pub const CARD_RADIUS: f32 = 12.0;
pub const CONTROL_RADIUS: f32 = 7.0;
