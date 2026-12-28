use ratatui::style::{
   Color,
   Modifier,
   Style,
};

use crate::types::ConnectionState;

pub const OVERLAY: Color = Color::Rgb(0x26, 0x23, 0x3A);
pub const MUTED: Color = Color::Rgb(0x6E, 0x6A, 0x86);
pub const SUBTLE: Color = Color::Rgb(0x90, 0x8C, 0xAA);
pub const TEXT: Color = Color::Rgb(0xE0, 0xDE, 0xF4);
pub const LOVE: Color = Color::Rgb(0xEB, 0x6F, 0x92);
pub const GOLD: Color = Color::Rgb(0xF6, 0xC1, 0x77);
pub const ROSE: Color = Color::Rgb(0xEB, 0xBC, 0xBA);
pub const PINE: Color = Color::Rgb(0x31, 0x74, 0x8F);
pub const FOAM: Color = Color::Rgb(0x9C, 0xCF, 0xD8);
pub const IRIS: Color = Color::Rgb(0xC4, 0xA7, 0xE7);
pub const HIGHLIGHT_MED: Color = Color::Rgb(0x40, 0x3D, 0x52);

pub const fn foreground(color: Color) -> Style {
   Style::new().fg(color)
}

pub const fn selected_row() -> Style {
   Style::new().fg(IRIS).bg(OVERLAY)
}

pub const fn dimmed(color: Color) -> Style {
   Style::new().fg(color).add_modifier(Modifier::DIM)
}

/// Maps a percentage in tenths (`0..=1000`) onto the cool-to-hot palette ramp.
#[must_use]
pub const fn pct_color(tenths: u16) -> Color {
   if tenths < 400 {
      PINE
   } else if tenths < 700 {
      FOAM
   } else if tenths < 900 {
      GOLD
   } else {
      LOVE
   }
}

/// Maps a temperature in millidegrees Celsius onto a thermal color ramp.
#[must_use]
pub const fn temp_color(temp_milli: i32) -> Color {
   if temp_milli < 30_000 {
      PINE
   } else if temp_milli < 50_000 {
      FOAM
   } else if temp_milli < 70_000 {
      GOLD
   } else {
      LOVE
   }
}

/// Returns the status glyph and its style for a connection state.
#[must_use]
pub const fn status_style(state: &ConnectionState) -> (char, Style) {
   match *state {
      ConnectionState::Online => ('\u{25cf}', foreground(FOAM)),
      ConnectionState::Stale => ('\u{25d0}', foreground(GOLD)),
      ConnectionState::Connecting => ('\u{25cb}', foreground(MUTED)),
      ConnectionState::Reconnecting(_) => ('\u{25cb}', foreground(GOLD)),
      ConnectionState::Offline(_) => ('\u{2715}', foreground(LOVE)),
   }
}
