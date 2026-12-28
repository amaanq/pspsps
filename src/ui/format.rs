use ratatui::text::Span;

use crate::ui::theme;

#[must_use]
pub fn format_bytes(bytes: u64) -> String {
   const KIB: u64 = 1024;
   const MIB: u64 = KIB * KIB;
   const GIB: u64 = MIB * KIB;
   const TIB: u64 = GIB * KIB;

   if bytes >= TIB {
      format_decimal(bytes, TIB, "TiB")
   } else if bytes >= GIB {
      format_decimal(bytes, GIB, "GiB")
   } else if bytes >= MIB {
      format_decimal(bytes, MIB, "MiB")
   } else if bytes >= KIB {
      format_decimal(bytes, KIB, "KiB")
   } else {
      format!("{bytes}B")
   }
}

#[must_use]
pub fn format_bytes_short(bytes: u64) -> String {
   const KIB: u64 = 1024;
   const MIB: u64 = KIB * KIB;
   const GIB: u64 = MIB * KIB;
   const TIB: u64 = GIB * KIB;

   if bytes >= TIB {
      format_decimal(bytes, TIB, "T")
   } else if bytes >= GIB {
      format_decimal(bytes, GIB, "G")
   } else if bytes >= MIB {
      format_decimal(bytes, MIB, "M")
   } else if bytes >= KIB {
      format_decimal(bytes, KIB, "K")
   } else {
      format!("{bytes}B")
   }
}

#[must_use]
pub fn format_rate(bytes_per_sec: u64) -> String {
   const KIB: u64 = 1024;
   const MIB: u64 = KIB * KIB;
   const GIB: u64 = MIB * KIB;

   if bytes_per_sec == 0 {
      return String::from("0B/s");
   }
   if bytes_per_sec >= GIB {
      format!("{}/s", format_decimal(bytes_per_sec, GIB, "G"))
   } else if bytes_per_sec >= MIB {
      format!("{}/s", format_decimal(bytes_per_sec, MIB, "M"))
   } else if bytes_per_sec >= KIB {
      format!("{}/s", format_decimal(bytes_per_sec, KIB, "K"))
   } else {
      format!("{bytes_per_sec}B/s")
   }
}

#[expect(
   clippy::integer_division,
   clippy::integer_division_remainder_used,
   reason = "fixed-point decimal scaling"
)]
fn format_decimal(value: u64, unit: u64, suffix: &str) -> String {
   let whole = value / unit;
   let remainder = value % unit;
   let fraction = (remainder * 10) / unit;
   if fraction == 0 {
      format!("{whole}{suffix}")
   } else {
      format!("{whole}.{fraction}{suffix}")
   }
}

#[must_use]
#[expect(
   clippy::integer_division,
   clippy::integer_division_remainder_used,
   reason = "fixed-point millisecond scaling"
)]
pub fn format_rtt(rtt_micros: u32) -> String {
   let millis = rtt_micros / 1000;
   if rtt_micros >= 10_000 {
      format!("{millis}ms")
   } else {
      let tenths = (rtt_micros % 1000) / 100;
      format!("{millis}.{tenths}ms")
   }
}

#[must_use]
#[expect(
   clippy::integer_division,
   clippy::integer_division_remainder_used,
   reason = "fixed-point ratio scaling"
)]
pub fn ratio_tenths(num: u64, den: u64) -> u16 {
   if den == 0 {
      return 0;
   }
   let scaled = (u128::from(num) * 1000 / u128::from(den)).min(1000);
   u16::try_from(scaled).unwrap_or(1000)
}

#[must_use]
#[expect(
   clippy::integer_division,
   clippy::integer_division_remainder_used,
   reason = "integer average calculation"
)]
pub fn average_u16(values: &[u16]) -> u16 {
   let count = values.len();
   if count == 0 {
      return 0;
   }
   let sum: u64 = values.iter().map(|val| u64::from(*val)).sum();
   let avg = sum / (count as u64);
   u16::try_from(avg).unwrap_or(u16::MAX)
}

#[must_use]
#[expect(
   clippy::integer_division,
   clippy::integer_division_remainder_used,
   reason = "tenths to percent conversion"
)]
pub fn format_tenths(tenths: u16) -> String {
   let whole = tenths / 10;
   let fraction = tenths % 10;
   format!("{whole}.{fraction}%")
}

#[must_use]
#[expect(
   clippy::integer_division,
   clippy::integer_division_remainder_used,
   reason = "tenths to whole percent conversion"
)]
pub fn format_tenths_whole(tenths: u16) -> String {
   let whole = tenths / 10;
   format!("{whole:>3}%")
}

#[must_use]
#[expect(
   clippy::integer_division,
   clippy::integer_division_remainder_used,
   reason = "tenths to percent conversion"
)]
pub fn format_tenths_u32(tenths: u32) -> String {
   let whole = tenths / 10;
   let fraction = tenths % 10;
   format!("{whole}.{fraction}%")
}

#[must_use]
#[expect(
   clippy::integer_division,
   clippy::integer_division_remainder_used,
   reason = "hundredths to load average conversion"
)]
pub fn format_load(hundredths: u32) -> String {
   let whole = hundredths / 100;
   let fraction = hundredths % 100;
   format!("{whole}.{fraction:02}")
}

#[must_use]
#[expect(
   clippy::integer_division,
   clippy::integer_division_remainder_used,
   reason = "millidegrees to degrees conversion"
)]
pub fn format_temp(temp_milli: i32) -> String {
   let negative = temp_milli < 0_i32;
   let magnitude = temp_milli.unsigned_abs();
   let whole = magnitude / 1000;
   let fraction = (magnitude % 1000) / 100;
   let sign = if negative { "-" } else { "" };
   if fraction == 0 {
      format!("{sign}{whole}\u{00b0}C")
   } else {
      format!("{sign}{whole}.{fraction}\u{00b0}C")
   }
}

#[must_use]
#[expect(
   clippy::integer_division,
   clippy::integer_division_remainder_used,
   reason = "milliwatts to watts conversion"
)]
pub fn format_watts(milliwatts: u32) -> String {
   let whole = milliwatts / 1000;
   let fraction = (milliwatts % 1000) / 100;
   if fraction == 0 {
      format!("{whole}W")
   } else {
      format!("{whole}.{fraction}W")
   }
}

#[must_use]
#[expect(
   clippy::integer_division,
   clippy::integer_division_remainder_used,
   reason = "decomposing a duration into days, hours and minutes"
)]
pub fn format_uptime(secs: u64) -> String {
   let minutes = secs / 60;
   if minutes < 60 {
      return format!("{minutes}m");
   }
   let hours = minutes / 60;
   if hours < 24 {
      let mins = minutes % 60;
      return format!("{hours}h {mins:02}m");
   }
   let days = hours / 24;
   let rem_hours = hours % 24;
   format!("{days}d {rem_hours:02}h")
}

pub const SPARK_CHARS: [char; 8] = [
   '\u{2581}', '\u{2582}', '\u{2583}', '\u{2584}', '\u{2585}', '\u{2586}', '\u{2587}', '\u{2588}',
];

#[must_use]
#[expect(
   clippy::integer_division,
   clippy::integer_division_remainder_used,
   reason = "mapping tenths onto eight bar heights"
)]
pub const fn spark_char(tenths: u16) -> char {
   let clamped = if tenths > 1000 { 1000 } else { tenths };
   let level = ((clamped as usize) * 7) / 1000;
   SPARK_CHARS[level]
}

#[must_use]
#[expect(
   clippy::integer_division,
   clippy::integer_division_remainder_used,
   reason = "mapping a value onto eight discrete bar heights"
)]
pub fn sparkline_str(values: &[u16], max_val: u16, width: usize) -> String {
   if width == 0 || max_val == 0 {
      return " ".repeat(width);
   }
   let limit = u32::from(max_val);
   let take = values.len().min(width);
   let skip = values.len() - take;
   let pad = width - take;
   let mut result = String::with_capacity(width * 3);
   for _ in 0..pad {
      result.push('\u{2581}');
   }
   for value in &values[skip..] {
      let scaled = (u32::from(*value) * 7) / limit;
      let level = usize::try_from(scaled.min(7)).unwrap_or(7);
      result.push(SPARK_CHARS[level]);
   }
   result
}

/// Returns a two-span colored progress bar (filled blocks + muted track).
#[must_use]
#[expect(
   clippy::integer_division,
   clippy::integer_division_remainder_used,
   reason = "percentage to cell count conversion"
)]
pub fn meter_bar_spans(tenths: u16, width: usize) -> (Span<'static>, Span<'static>) {
   if width == 0 {
      return (Span::raw(""), Span::raw(""));
   }
   let clamped = tenths.min(1000);
   let filled = (usize::from(clamped) * width) / 1000;
   let empty = width - filled;
   let filled_text = "\u{2588}".repeat(filled);
   let empty_text = "\u{2591}".repeat(empty);
   (
      Span::styled(filled_text, theme::foreground(theme::pct_color(clamped))),
      Span::styled(empty_text, theme::foreground(theme::HIGHLIGHT_MED)),
   )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BrailleDot {
   column: usize,
   row:    usize,
}

impl BrailleDot {
   const fn mask(self) -> u8 {
      match (self.column, self.row) {
         (0, 0) => 0x01,
         (0, 1) => 0x02,
         (0, 2) => 0x04,
         (1, 0) => 0x08,
         (1, 1) => 0x10,
         (1, 2) => 0x20,
         (0, 3) => 0x40,
         (1, 3) => 0x80,
         _ => 0,
      }
   }
}

const BRAILLE_DOTS: [BrailleDot; 8] = [
   BrailleDot {
      column: 0,
      row:    0,
   },
   BrailleDot {
      column: 0,
      row:    1,
   },
   BrailleDot {
      column: 0,
      row:    2,
   },
   BrailleDot {
      column: 1,
      row:    0,
   },
   BrailleDot {
      column: 1,
      row:    1,
   },
   BrailleDot {
      column: 1,
      row:    2,
   },
   BrailleDot {
      column: 0,
      row:    3,
   },
   BrailleDot {
      column: 1,
      row:    3,
   },
];

#[derive(Debug, Clone, Copy)]
pub struct BrailleSeries<'val> {
   pub values:    &'val [u64],
   pub max_value: u64,
}

/// Renders a btop-style filled braille area graph (right-aligned history).
/// When `inverted` is true, fills downward from the top edge (for upload).
#[must_use]
#[expect(
   clippy::integer_division,
   clippy::integer_division_remainder_used,
   reason = "mapping values onto braille dot heights"
)]
pub fn render_braille_area(
   series: &BrailleSeries<'_>,
   width: usize,
   height: usize,
   inverted: bool,
) -> Vec<String> {
   let dot_columns = width.saturating_mul(2);
   let dot_rows = height.saturating_mul(4);
   if dot_columns == 0 || dot_rows == 0 {
      return vec![String::new(); height];
   }
   let mut grid = vec![vec![false; dot_columns]; dot_rows];
   if !series.values.is_empty() && series.max_value > 0 {
      let count = series.values.len();
      let max_dot_row = dot_rows - 1;
      let start_col = dot_columns.saturating_sub(count);
      let take = count.min(dot_columns);
      let skip = count - take;
      let slice = &series.values[skip..];

      for (offset, value) in slice.iter().enumerate() {
         let col = start_col + offset;
         let filled_dots = if *value == 0 {
            0
         } else {
            let scaled = (u128::from(*value) * (dot_rows as u128)) / u128::from(series.max_value);
            usize::try_from(scaled.max(1).min(dot_rows as u128)).unwrap_or(dot_rows)
         };
         for step in 0..filled_dots {
            let row = if inverted { step } else { max_dot_row - step };
            if let Some(row_cells) = grid.get_mut(row)
               && let Some(cell) = row_cells.get_mut(col)
            {
               *cell = true;
            }
         }
      }
   }
   braille_rows(&grid)
}

fn braille_rows(grid: &[Vec<bool>]) -> Vec<String> {
   let dot_rows = grid.len();
   let dot_columns = grid.first().map_or(0, Vec::len);
   let cell_columns = dot_columns >> 1_u8;
   let cell_rows = dot_rows >> 2_u8;
   let mut output = vec![String::with_capacity(cell_columns * 3); cell_rows];
   for (cell_row, row_text) in output.iter_mut().enumerate() {
      for cell_column in 0..cell_columns {
         let mut bits = 0_u8;
         for dot in BRAILLE_DOTS {
            let absolute_column = cell_column * 2 + dot.column;
            let absolute_row = cell_row * 4 + dot.row;
            if grid
               .get(absolute_row)
               .and_then(|row| row.get(absolute_column))
               .copied()
               .unwrap_or(false)
            {
               bits |= dot.mask();
            }
         }
         let character = char::from_u32(0x2800 + u32::from(bits)).unwrap_or(' ');
         row_text.push(character);
      }
   }
   output
}
