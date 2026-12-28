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

#[must_use]
pub const fn foreground(color: Color) -> Style {
   Style::new().fg(color)
}

#[must_use]
pub const fn bold(color: Color) -> Style {
   Style::new().fg(color).add_modifier(Modifier::BOLD)
}

#[must_use]
pub const fn selected_row() -> Style {
   Style::new().fg(IRIS).bg(OVERLAY)
}

#[must_use]
pub const fn dimmed(color: Color) -> Style {
   Style::new().fg(color).add_modifier(Modifier::DIM)
}

#[must_use]
pub const fn pct_color(tenths: u16) -> Color {
   if tenths < 350 {
      PINE
   } else if tenths < 650 {
      FOAM
   } else if tenths < 850 {
      GOLD
   } else {
      LOVE
   }
}

#[must_use]
pub const fn temp_color(temp_milli: i32) -> Color {
   if temp_milli < 45_000 {
      FOAM
   } else if temp_milli < 65_000 {
      PINE
   } else if temp_milli < 80_000 {
      GOLD
   } else {
      LOVE
   }
}

/// Vertical Rose Pine gradient for filled CPU area graphs (row 0 = top).
#[must_use]
#[expect(
   clippy::integer_division,
   clippy::integer_division_remainder_used,
   reason = "mapping graph row index onto vertical color bands"
)]
pub const fn cpu_graph_color(row_from_top: usize, total_rows: usize) -> Color {
   if total_rows <= 1 {
      return FOAM;
   }
   let pct_from_top = (row_from_top * 100) / (total_rows - 1);
   if pct_from_top < 25 {
      LOVE
   } else if pct_from_top < 50 {
      GOLD
   } else if pct_from_top < 78 {
      FOAM
   } else {
      PINE
   }
}

#[must_use]
pub const fn net_rx_color(row_from_top: usize, total_rows: usize) -> Color {
   if total_rows > 2 && row_from_top == total_rows - 1 {
      PINE
   } else {
      FOAM
   }
}

#[must_use]
pub const fn net_tx_color(row_from_top: usize, total_rows: usize) -> Color {
   if total_rows > 2 && row_from_top == total_rows - 1 {
      LOVE
   } else {
      ROSE
   }
}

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

/// Strips verbose ssh/qsh transport prefixes to keep error text crisp in
/// tables.
#[must_use]
pub fn clean_error(raw: &str) -> String {
   let first_line = raw
      .lines()
      .map(str::trim)
      .find(|line| !line.is_empty())
      .unwrap_or(raw)
      .trim();
   let without_error = first_line
      .strip_prefix("Error:")
      .map_or(first_line, str::trim);
   let without_ssh = without_error
      .strip_prefix("ssh:")
      .map_or(without_error, str::trim);
   let stripped = if let Some(pos) = without_ssh.find(": ")
      && (without_ssh.starts_with("connect to host ") || without_ssh.contains('@'))
   {
      without_ssh.get(pos + 2..).map_or(without_ssh, str::trim)
   } else {
      without_ssh
   };
   let without_fatal = stripped.strip_prefix("fatal:").map_or(stripped, str::trim);
   without_fatal.to_owned()
}
