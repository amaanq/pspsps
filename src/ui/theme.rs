use ratatui::style::{
   Color,
   Modifier,
   Style,
};

use crate::types::ConnectionState;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gradient {
   pub start: Color,
   pub mid:   Color,
   pub end:   Color,
}

impl Gradient {
   #[must_use]
   pub const fn new(start: Color, mid: Color, end: Color) -> Self {
      Self { start, mid, end }
   }

   #[must_use]
   pub const fn is_rgb(self) -> bool {
      matches!(
         (self.start, self.mid, self.end),
         (Color::Rgb(..), Color::Rgb(..), Color::Rgb(..))
      )
   }

   /// Samples the gradient at `pct` in `0..=100`.
   /// Smoothly RGB-interpolates when stops are `Color::Rgb`, and bands cleanly
   /// across stops when using terminal ANSI / indexed colors.
   #[must_use]
   pub const fn at_percent(self, pct: usize) -> Color {
      let clamped = if pct > 100 { 100 } else { pct };
      if clamped < 50 {
         interpolate_color(self.start, self.mid, clamped, 50)
      } else {
         interpolate_color(self.mid, self.end, clamped - 50, 50)
      }
   }

   #[must_use]
   pub const fn at_cell(self, index: usize, total: usize) -> Color {
      if total <= 1 {
         return self.start;
      }
      let pct = (index * 100) / (total - 1);
      self.at_percent(pct)
   }

   #[must_use]
   pub const fn at_tenths(self, tenths: u16) -> Color {
      let clamped = if tenths > 1000 { 1000 } else { tenths };
      self.at_percent((clamped as usize) / 10)
   }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeterPalette {
   Cpu,
   MemUsed,
   MemAvail,
   MemCached,
   MemFree,
   Swap,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Theme {
   pub fg:           Color,
   pub muted:        Color,
   pub subtle:       Color,
   pub accent:       Color,
   pub selected_fg:  Option<Color>,
   pub selected_bg:  Option<Color>,
   pub border_fleet: Color,
   pub border_cpu:   Color,
   pub border_mem:   Color,
   pub border_net:   Color,
   pub border_proc:  Color,
   pub divider:      Color,
   pub meter_bg:     Color,
   pub status_ok:    Color,
   pub status_warn:  Color,
   pub status_err:   Color,
   pub cpu:          Gradient,
   pub temp:         Gradient,
   pub mem_used:     Gradient,
   pub mem_avail:    Gradient,
   pub mem_cached:   Gradient,
   pub mem_free:     Gradient,
   pub net_rx:       Gradient,
   pub net_tx:       Gradient,
}

impl Default for Theme {
   fn default() -> Self {
      Self::ansi()
   }
}

impl Theme {
   /// Default terminal-native ANSI 16-color theme. Respects the user's terminal
   /// palette and background without hardcoding RGB values.
   #[must_use]
   pub const fn ansi() -> Self {
      Self {
         fg:           Color::Reset,
         muted:        Color::DarkGray,
         subtle:       Color::Gray,
         accent:       Color::Magenta,
         selected_fg:  None,
         selected_bg:  None,
         border_fleet: Color::Magenta,
         border_cpu:   Color::Magenta,
         border_mem:   Color::Green,
         border_net:   Color::Cyan,
         border_proc:  Color::Blue,
         divider:      Color::DarkGray,
         meter_bg:     Color::DarkGray,
         status_ok:    Color::Green,
         status_warn:  Color::Yellow,
         status_err:   Color::Red,
         cpu:          Gradient::new(Color::Green, Color::Yellow, Color::Red),
         temp:         Gradient::new(Color::Green, Color::Yellow, Color::Red),
         mem_used:     Gradient::new(Color::Red, Color::Red, Color::Red),
         mem_avail:    Gradient::new(Color::Green, Color::Green, Color::Green),
         mem_cached:   Gradient::new(Color::Cyan, Color::Cyan, Color::Cyan),
         mem_free:     Gradient::new(Color::Gray, Color::Gray, Color::Gray),
         net_rx:       Gradient::new(Color::Blue, Color::Cyan, Color::Green),
         net_tx:       Gradient::new(Color::Magenta, Color::LightRed, Color::Red),
      }
   }

   /// Colorless theme used when `NO_COLOR` is set.
   #[must_use]
   pub const fn monochrome() -> Self {
      let plain = Gradient::new(Color::Reset, Color::Reset, Color::Reset);
      Self {
         fg:           Color::Reset,
         muted:        Color::Reset,
         subtle:       Color::Reset,
         accent:       Color::Reset,
         selected_fg:  None,
         selected_bg:  None,
         border_fleet: Color::Reset,
         border_cpu:   Color::Reset,
         border_mem:   Color::Reset,
         border_net:   Color::Reset,
         border_proc:  Color::Reset,
         divider:      Color::Reset,
         meter_bg:     Color::Reset,
         status_ok:    Color::Reset,
         status_warn:  Color::Reset,
         status_err:   Color::Reset,
         cpu:          plain,
         temp:         plain,
         mem_used:     plain,
         mem_avail:    plain,
         mem_cached:   plain,
         mem_free:     plain,
         net_rx:       plain,
         net_tx:       plain,
      }
   }

   #[must_use]
   pub const fn gradient(&self, palette: MeterPalette) -> Gradient {
      match palette {
         MeterPalette::Cpu => self.cpu,
         MeterPalette::MemUsed => self.mem_used,
         MeterPalette::MemAvail => self.mem_avail,
         MeterPalette::MemCached => self.mem_cached,
         MeterPalette::MemFree => self.mem_free,
         MeterPalette::Swap => Gradient::new(self.status_warn, self.status_warn, self.status_warn),
      }
   }

   #[must_use]
   pub const fn selected_row(&self) -> Style {
      let base = self.selected_host_row();
      match self.selected_fg {
         Some(fg) => base.fg(fg),
         None => base,
      }
   }

   #[must_use]
   pub const fn selected_host_row(&self) -> Style {
      match self.selected_bg {
         Some(bg) => Style::new().bg(bg).add_modifier(Modifier::BOLD),
         None => {
            Style::new()
               .add_modifier(Modifier::REVERSED)
               .add_modifier(Modifier::BOLD)
         },
      }
   }

   #[must_use]
   pub const fn pct_color(&self, tenths: u16) -> Color {
      self.cpu.at_tenths(tenths)
   }

   #[must_use]
   pub const fn temp_color(&self, temp_milli: i32) -> Color {
      if temp_milli <= 35_000_i32 {
         return self.temp.start;
      }
      if temp_milli >= 85_000_i32 {
         return self.temp.end;
      }
      let span = (temp_milli - 35_000_i32).cast_unsigned() as usize;
      let pct = (span * 100) / 50_000;
      self.temp.at_percent(pct)
   }

   #[must_use]
   pub const fn cpu_mirrored_color(&self, row_from_top: usize, total_rows: usize) -> Color {
      if total_rows <= 2 {
         return self.cpu.start;
      }
      let mid_x2 = total_rows - 1;
      let row_x2 = row_from_top * 2;
      let dist = row_x2.abs_diff(mid_x2);
      let pct = (dist * 100) / mid_x2;
      self.cpu.at_percent(pct)
   }

   #[must_use]
   pub const fn net_rx_color(&self, row_from_top: usize, total_rows: usize) -> Color {
      if total_rows <= 1 {
         return self.net_rx.mid;
      }
      self
         .net_rx
         .at_cell((total_rows - 1).saturating_sub(row_from_top), total_rows)
   }

   #[must_use]
   pub const fn net_tx_color(&self, row_from_top: usize, total_rows: usize) -> Color {
      if total_rows <= 1 {
         return self.net_tx.mid;
      }
      self.net_tx.at_cell(row_from_top, total_rows)
   }

   #[must_use]
   pub const fn status_style(&self, state: &ConnectionState) -> (char, Style) {
      match *state {
         ConnectionState::Online => ('\u{25cf}', foreground(self.status_ok)),
         ConnectionState::Stale => ('\u{25d0}', foreground(self.status_warn)),
         ConnectionState::Connecting => ('\u{25cb}', foreground(self.muted)),
         ConnectionState::Reconnecting(_) => ('\u{25cb}', foreground(self.status_warn)),
         ConnectionState::Offline(_) => ('\u{2715}', foreground(self.status_err)),
      }
   }

   pub fn set_slot(&mut self, key: &str, color: Color) -> bool {
      match key {
         "fg" | "main_fg" => self.fg = color,
         "muted" | "inactive_fg" => self.muted = color,
         "subtle" | "graph_text" => self.subtle = color,
         "accent" | "hi_fg" => self.accent = color,
         "selected_fg" => self.selected_fg = Some(color),
         "selected_bg" => self.selected_bg = Some(color),
         "border_fleet" | "fleet_box" => self.border_fleet = color,
         "border_cpu" | "cpu_box" => self.border_cpu = color,
         "border_mem" | "mem_box" => self.border_mem = color,
         "border_net" | "net_box" => self.border_net = color,
         "border_proc" | "proc_box" => self.border_proc = color,
         "divider" | "div_line" => self.divider = color,
         "meter_bg" => self.meter_bg = color,
         "status_ok" => self.status_ok = color,
         "status_warn" => self.status_warn = color,
         "status_err" => self.status_err = color,
         "cpu_start" => self.cpu.start = color,
         "cpu_mid" => self.cpu.mid = color,
         "cpu_end" => self.cpu.end = color,
         "temp_start" => self.temp.start = color,
         "temp_mid" => self.temp.mid = color,
         "temp_end" => self.temp.end = color,
         "mem_used_start" | "used_start" => self.mem_used.start = color,
         "mem_used_mid" | "used_mid" => self.mem_used.mid = color,
         "mem_used_end" | "used_end" => self.mem_used.end = color,
         "mem_avail_start" | "available_start" => self.mem_avail.start = color,
         "mem_avail_mid" | "available_mid" => self.mem_avail.mid = color,
         "mem_avail_end" | "available_end" => self.mem_avail.end = color,
         "mem_cached_start" | "cached_start" => self.mem_cached.start = color,
         "mem_cached_mid" | "cached_mid" => self.mem_cached.mid = color,
         "mem_cached_end" | "cached_end" => self.mem_cached.end = color,
         "mem_free_start" | "free_start" => self.mem_free.start = color,
         "mem_free_mid" | "free_mid" => self.mem_free.mid = color,
         "mem_free_end" | "free_end" => self.mem_free.end = color,
         "net_rx_start" | "download_start" => self.net_rx.start = color,
         "net_rx_mid" | "download_mid" => self.net_rx.mid = color,
         "net_rx_end" | "download_end" => self.net_rx.end = color,
         "net_tx_start" | "upload_start" => self.net_tx.start = color,
         "net_tx_mid" | "upload_mid" => self.net_tx.mid = color,
         "net_tx_end" | "upload_end" => self.net_tx.end = color,
         _ => return false,
      }
      true
   }
}

/// Parses a color string: `#rrggbb`, 256-color index (`0..=255`), or an ANSI
/// color name (`default`, `red`, `light-cyan`, `dark-gray`, etc.).
#[must_use]
pub fn parse_color(raw: &str) -> Option<Color> {
   let trimmed = raw.trim();
   if let Some(hex) = trimmed.strip_prefix('#') {
      if hex.len() != 6 {
         return None;
      }
      let red = u8::from_str_radix(hex.get(0..2)?, 16).ok()?;
      let green = u8::from_str_radix(hex.get(2..4)?, 16).ok()?;
      let blue = u8::from_str_radix(hex.get(4..6)?, 16).ok()?;
      return Some(Color::Rgb(red, green, blue));
   }
   if let Ok(index) = trimmed.parse::<u8>() {
      return Some(Color::Indexed(index));
   }
   match trimmed
      .to_ascii_lowercase()
      .replace(['-', '_'], "")
      .as_str()
   {
      "default" | "reset" => Some(Color::Reset),
      "black" => Some(Color::Black),
      "red" => Some(Color::Red),
      "green" => Some(Color::Green),
      "yellow" => Some(Color::Yellow),
      "blue" => Some(Color::Blue),
      "magenta" | "purple" => Some(Color::Magenta),
      "cyan" => Some(Color::Cyan),
      "gray" | "grey" => Some(Color::Gray),
      "darkgray" | "darkgrey" => Some(Color::DarkGray),
      "lightred" | "brightred" => Some(Color::LightRed),
      "lightgreen" | "brightgreen" => Some(Color::LightGreen),
      "lightyellow" | "brightyellow" => Some(Color::LightYellow),
      "lightblue" | "brightblue" => Some(Color::LightBlue),
      "lightmagenta" | "brightmagenta" => Some(Color::LightMagenta),
      "lightcyan" | "brightcyan" => Some(Color::LightCyan),
      "white" | "lightwhite" | "brightwhite" => Some(Color::White),
      _ => None,
   }
}

#[must_use]
pub const fn foreground(color: Color) -> Style {
   Style::new().fg(color)
}

#[must_use]
pub const fn bold(color: Color) -> Style {
   Style::new().fg(color).add_modifier(Modifier::BOLD)
}

#[must_use]
pub const fn dimmed(color: Color) -> Style {
   Style::new().fg(color).add_modifier(Modifier::DIM)
}

#[expect(
   clippy::cast_possible_truncation,
   reason = "linear RGB channel interpolation clamped to u8"
)]
const fn lerp_channel(start: u8, end: u8, num: usize, den: usize) -> u8 {
   if den == 0 {
      return start;
   }
   let clamped = if num > den { den } else { num };
   let diff = start.abs_diff(end) as usize;
   let step = (diff * clamped) / den;
   let step_u8 = if step > 255 { 255 } else { step as u8 };
   if end >= start {
      start.saturating_add(step_u8)
   } else {
      start.saturating_sub(step_u8)
   }
}

const fn interpolate_color(start: Color, end: Color, num: usize, den: usize) -> Color {
   match (start, end) {
      (
         Color::Rgb(start_red, start_green, start_blue),
         Color::Rgb(end_red, end_green, end_blue),
      ) => {
         Color::Rgb(
            lerp_channel(start_red, end_red, num, den),
            lerp_channel(start_green, end_green, num, den),
            lerp_channel(start_blue, end_blue, num, den),
         )
      },
      _ => {
         if num * 2 < den {
            start
         } else {
            end
         }
      },
   }
}

/// Strips verbose ssh/qsh transport prefixes to keep error text crisp in
/// tables.
#[must_use]
pub fn clean_error(raw: &str) -> String {
   let mut text = raw
      .lines()
      .map(str::trim)
      .find(|line| !line.is_empty())
      .unwrap_or(raw)
      .trim();
   for prefix in ["Error:", "ssh:"] {
      text = text.strip_prefix(prefix).map_or(text, str::trim);
   }
   if let Some(pos) = text.find(": ")
      && (text.starts_with("connect to host ") || text.contains('@'))
   {
      text = text.get(pos + 2..).map_or(text, str::trim);
   }
   text
      .strip_prefix("fatal:")
      .map_or(text, str::trim)
      .to_owned()
}
