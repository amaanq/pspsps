/// Formats a byte count using binary unit suffixes with one decimal place.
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

/// Formats a throughput in bytes per second using binary unit suffixes.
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

/// Computes `num / den` scaled to `0..=1000` tenths of a percent.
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

/// Computes the average of a non-empty `u16` slice, returning `0` when empty.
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

/// Formats a percentage stored in tenths (`123` becomes `"12.3%"`).
#[must_use]
#[expect(
   clippy::integer_division,
   clippy::integer_division_remainder_used,
   reason = "tenths to percent conversion"
)]
pub fn format_tenths(tenths: u16) -> String {
   let whole = tenths / 10;
   let fraction = tenths % 10;
   if fraction == 0 {
      format!("{whole}%")
   } else {
      format!("{whole}.{fraction}%")
   }
}

/// Formats a percentage stored in tenths as a `u32` (`123` becomes `"12.3%"`).
#[must_use]
#[expect(
   clippy::integer_division,
   clippy::integer_division_remainder_used,
   reason = "tenths to percent conversion"
)]
pub fn format_tenths_u32(tenths: u32) -> String {
   let whole = tenths / 10;
   let fraction = tenths % 10;
   if fraction == 0 {
      format!("{whole}%")
   } else {
      format!("{whole}.{fraction}%")
   }
}

/// Formats a load average stored in hundredths (`125` becomes `"1.25"`).
#[must_use]
#[expect(
   clippy::integer_division,
   clippy::integer_division_remainder_used,
   reason = "hundredths to load average conversion"
)]
pub fn format_load(hundredths: u32) -> String {
   let whole = hundredths / 100;
   let fraction = hundredths % 100;
   if fraction == 0 {
      format!("{whole}")
   } else if fraction.is_multiple_of(10) {
      format!("{whole}.{}", fraction / 10)
   } else {
      format!("{whole}.{fraction:02}")
   }
}

/// Formats a temperature in millidegrees Celsius (`52300` becomes `"52.3°C"`).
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

/// Formats power in milliwatts (`85400` becomes `"85.4W"`).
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

/// Formats an uptime in seconds as a compact day/hour/minute string.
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

/// Maps a tenths percentage (`0..=1000`) to a sparkline bar character.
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

/// Renders values as a Unicode block sparkline scaled against `max_val`.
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
   let mut result = String::with_capacity(take * 3);
   for value in &values[skip..] {
      let scaled = (u32::from(*value) * 7) / limit;
      let level = usize::try_from(scaled.min(7)).unwrap_or(7);
      result.push(SPARK_CHARS[level]);
   }
   result
}

/// Renders a filled meter bar of the requested width.
#[must_use]
#[expect(
   clippy::integer_division,
   clippy::integer_division_remainder_used,
   reason = "percentage to cell count conversion"
)]
pub fn meter_bar(tenths: u16, width: usize) -> String {
   if width == 0 {
      return String::new();
   }
   let clamped = tenths.min(1000);
   let filled = (usize::from(clamped) * width) / 1000;
   let mut result = String::with_capacity(width * 3);
   for _ in 0..filled {
      result.push('\u{2588}');
   }
   for _ in filled..width {
      result.push('\u{2591}');
   }
   result
}

/// A dot position within a single braille cell, using the Unicode bit layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BrailleDot {
   pub column: usize,
   pub row:    usize,
}

impl BrailleDot {
   #[must_use]
   pub const fn mask(self) -> u8 {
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

/// A single data series for a braille history graph.
#[derive(Debug, Clone, Copy)]
pub struct BrailleSeries<'val> {
   /// Samples ordered oldest to newest.
   pub values:    &'val [u64],
   /// Value mapped to the top of the graph.
   pub max_value: u64,
}

/// Renders one data series as a high-resolution braille line graph.
///
/// Each terminal cell is a 2×4 dot matrix, so a graph of `width` cells plots
/// `width * 2` horizontal dots and `height` cells plots `height * 4` vertical
/// dots. Samples are evenly spaced across the available dot columns.
#[must_use]
pub fn render_braille_graph(
   series: &BrailleSeries<'_>,
   width: usize,
   height: usize,
) -> Vec<String> {
   let dot_columns = width.saturating_mul(2);
   let dot_rows = height.saturating_mul(4);
   if dot_columns == 0 || dot_rows == 0 {
      return vec![String::new(); height];
   }
   let mut grid = vec![vec![false; dot_columns]; dot_rows];
   plot_series(&mut grid, series.values, series.max_value);
   braille_rows(&grid)
}

/// Renders two data series overlaid in the same braille grid.
///
/// Returns one `(first, second)` string pair per terminal row so the caller can
/// style each series independently.
#[must_use]
pub fn render_braille_graph_dual(
   first: &BrailleSeries<'_>,
   second: &BrailleSeries<'_>,
   width: usize,
   height: usize,
) -> Vec<(String, String)> {
   let dot_columns = width.saturating_mul(2);
   let dot_rows = height.saturating_mul(4);
   if dot_columns == 0 || dot_rows == 0 {
      return vec![(String::new(), String::new()); height];
   }
   let mut first_grid = vec![vec![false; dot_columns]; dot_rows];
   let mut second_grid = vec![vec![false; dot_columns]; dot_rows];
   plot_series(&mut first_grid, first.values, first.max_value);
   plot_series(&mut second_grid, second.values, second.max_value);
   let first_rows = braille_rows(&first_grid);
   let second_rows = braille_rows(&second_grid);
   first_rows.into_iter().zip(second_rows).collect()
}

#[expect(
   clippy::integer_division,
   clippy::integer_division_remainder_used,
   reason = "spreading samples across dot columns and scaling heights"
)]
fn plot_series(grid: &mut [Vec<bool>], values: &[u64], max_value: u64) {
   let dot_rows = grid.len();
   let dot_columns = grid.first().map_or(0, Vec::len);
   if values.is_empty() || dot_rows == 0 || dot_columns == 0 || max_value == 0 {
      return;
   }
   let count = values.len();
   let max_row_u128 = (dot_rows - 1) as u128;
   let mut previous: Option<(usize, usize)> = None;
   for (index, value) in values.iter().enumerate() {
      let column = if count == 1 {
         dot_columns - 1
      } else {
         index * (dot_columns - 1) / (count - 1)
      };
      let scaled = (u128::from(*value) * max_row_u128) / u128::from(max_value);
      let clamped = usize::try_from(scaled.min(max_row_u128)).unwrap_or(dot_rows - 1);
      let row = dot_rows - 1 - clamped;
      if let Some((prev_column, prev_row)) = previous {
         draw_line(grid, prev_column, prev_row, column, row);
      } else {
         set_dot(grid, column, row);
      }
      previous = Some((column, row));
   }
}

#[expect(
   clippy::integer_division,
   clippy::integer_division_remainder_used,
   reason = "linear interpolation across braille dot cells"
)]
fn draw_line(
   grid: &mut [Vec<bool>],
   from_column: usize,
   from_row: usize,
   to_column: usize,
   to_row: usize,
) {
   let column_distance = to_column.abs_diff(from_column);
   let row_distance = to_row.abs_diff(from_row);
   let steps = column_distance.max(row_distance);
   if steps == 0 {
      set_dot(grid, to_column, to_row);
      return;
   }
   for step in 0..=steps {
      let col_delta = (step * column_distance) / steps;
      let row_delta = (step * row_distance) / steps;
      let column = if to_column >= from_column {
         from_column + col_delta
      } else {
         from_column.saturating_sub(col_delta)
      };
      let row = if to_row >= from_row {
         from_row + row_delta
      } else {
         from_row.saturating_sub(row_delta)
      };
      set_dot(grid, column, row);
   }
}

fn set_dot(grid: &mut [Vec<bool>], column: usize, row: usize) {
   if let Some(row_cells) = grid.get_mut(row)
      && let Some(cell) = row_cells.get_mut(column)
   {
      *cell = true;
   }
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
