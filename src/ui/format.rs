const KIB: u64 = 1024;
const MIB: u64 = KIB * KIB;
const GIB: u64 = MIB * KIB;
const TIB: u64 = GIB * KIB;

#[must_use]
pub fn format_bytes(bytes: u64) -> String {
   format_scaled_bytes(bytes, &[
      (TIB, "TiB"),
      (GIB, "GiB"),
      (MIB, "MiB"),
      (KIB, "KiB"),
   ])
}

#[must_use]
pub fn format_bytes_short(bytes: u64) -> String {
   format_scaled_bytes(bytes, &[(TIB, "T"), (GIB, "G"), (MIB, "M"), (KIB, "K")])
}

#[must_use]
pub fn format_rate(bytes_per_sec: u64) -> String {
   if bytes_per_sec == 0 {
      return String::from("0B/s");
   }
   let base = format_scaled_bytes(bytes_per_sec, &[(GIB, "G"), (MIB, "M"), (KIB, "K")]);
   format!("{base}/s")
}

fn format_scaled_bytes(bytes: u64, units: &[(u64, &str)]) -> String {
   for (idx, &(unit, suffix)) in units.iter().enumerate() {
      if bytes >= unit {
         let whole = bytes / unit;
         if whole >= 100 {
            let rounded = (bytes + unit / 2) / unit;
            if rounded >= 1024 && idx > 0 {
               let (next_unit, next_suffix) = units[idx - 1];
               return format_decimal(bytes.max(next_unit), next_unit, next_suffix);
            }
            return format!("{rounded}{suffix}");
         }
         return format_decimal(bytes, unit, suffix);
      }
   }
   format!("{bytes}B")
}

fn format_decimal(value: u64, unit: u64, suffix: &str) -> String {
   format!("{}.{}{suffix}", value / unit, ((value % unit) * 10) / unit)
}

#[must_use]
pub fn format_rtt(rtt_micros: u32) -> String {
   let millis = rtt_micros / 1000;
   if rtt_micros >= 10_000 {
      format!("{millis}ms")
   } else {
      format!("{millis}.{}ms", (rtt_micros % 1000) / 100)
   }
}

#[must_use]
pub fn ratio_tenths(num: u64, den: u64) -> u16 {
   if den == 0 {
      return 0;
   }
   u16::try_from((u128::from(num) * 1000 / u128::from(den)).min(1000)).unwrap_or(1000)
}

#[must_use]
pub fn average_u16(values: &[u16]) -> u16 {
   if values.is_empty() {
      return 0;
   }
   let sum: u64 = values.iter().map(|val| u64::from(*val)).sum();
   let count = u64::try_from(values.len()).unwrap_or(u64::MAX);
   u16::try_from(sum / count).unwrap_or(u16::MAX)
}

#[must_use]
pub fn format_tenths(tenths: u16) -> String {
   format_tenths_u32(u32::from(tenths))
}

#[must_use]
pub fn format_tenths_whole(tenths: u16) -> String {
   format!("{:>3}%", tenths / 10)
}

#[must_use]
pub fn format_tenths_u32(tenths: u32) -> String {
   format!("{}.{}%", tenths / 10, tenths % 10)
}

#[must_use]
pub fn format_load(hundredths: u32) -> String {
   format!("{}.{:02}", hundredths / 100, hundredths % 100)
}

#[must_use]
pub fn format_temp(temp_milli: i32) -> String {
   let mag = temp_milli.unsigned_abs();
   let sign = if temp_milli < 0_i32 { "-" } else { "" };
   format!("{sign}{}.{}\u{00b0}C", mag / 1000, (mag % 1000) / 100)
}

#[must_use]
pub fn format_freq_khz(khz: u64) -> String {
   if khz >= 1_000_000 {
      format!("{}.{:02} GHz", khz / 1_000_000, (khz % 1_000_000) / 10_000)
   } else {
      format!("{} MHz", khz / 1000)
   }
}

#[must_use]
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
pub fn format_uptime(secs: u64) -> String {
   let minutes = secs / 60;
   if minutes < 60 {
      return format!("{minutes}m");
   }
   let hours = minutes / 60;
   if hours < 24 {
      return format!("{hours}h {:02}m", minutes % 60);
   }
   format!("{}d {:02}h", hours / 24, hours % 24)
}

fn spark_level(val: u16, limit: u32) -> usize {
   if val == 0 {
      1
   } else {
      usize::try_from((u32::from(val) * 4).div_ceil(limit).clamp(1, 4)).unwrap_or(4)
   }
}

pub fn spark_cell_char(left: u16, right: u16, limit: u32) -> char {
   const LEFT_MASKS: [u8; 5] = [0x00, 0x40, 0x44, 0x46, 0x47];
   const RIGHT_MASKS: [u8; 5] = [0x00, 0x80, 0xA0, 0xB0, 0xB8];
   let bits = LEFT_MASKS[spark_level(left, limit)] | RIGHT_MASKS[spark_level(right, limit)];
   char::from_u32(0x2800 + u32::from(bits)).unwrap_or(' ')
}

#[must_use]
pub fn braille_spark_str(values: &[u16], max_val: u16, width: usize) -> String {
   if width == 0 || max_val == 0 {
      return " ".repeat(width);
   }
   let dot_cols = width.saturating_mul(2);
   let take = values.len().min(dot_cols);
   let limit = u32::from(max_val);
   let mut padded = vec![0_u16; dot_cols - take];
   padded.extend_from_slice(&values[values.len() - take..]);
   let mut out = String::with_capacity(width * 3);
   for pair in padded.as_chunks::<2>().0 {
      out.push(spark_cell_char(pair[0], pair[1], limit));
   }
   out
}

const BRAILLE_DOTS: [(usize, usize, u8); 8] = [
   (0, 0, 0x01),
   (0, 1, 0x02),
   (0, 2, 0x04),
   (1, 0, 0x08),
   (1, 1, 0x10),
   (1, 2, 0x20),
   (0, 3, 0x40),
   (1, 3, 0x80),
];

#[derive(Debug, Clone, Copy)]
pub struct BrailleSeries<'val> {
   pub values:    &'val [u64],
   pub max_value: u64,
}

#[must_use]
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
      for (offset, &value) in series.values[count - take..].iter().enumerate() {
         let filled_dots = if value == 0 {
            0
         } else {
            let dot_rows_u128 = u128::try_from(dot_rows).unwrap_or(u128::MAX);
            let scaled = (u128::from(value) * dot_rows_u128) / u128::from(series.max_value);
            usize::try_from(scaled.max(1).min(dot_rows_u128)).unwrap_or(dot_rows)
         };
         for step in 0..filled_dots {
            let row = if inverted { step } else { max_dot_row - step };
            if let Some(cell) = grid
               .get_mut(row)
               .and_then(|cells| cells.get_mut(start_col + offset))
            {
               *cell = true;
            }
         }
      }
   }
   braille_rows(&grid)
}

#[must_use]
pub fn render_braille_mirrored(
   series: &BrailleSeries<'_>,
   width: usize,
   height: usize,
) -> Vec<String> {
   if width == 0 || height == 0 {
      return Vec::new();
   }
   if height == 1 {
      return render_braille_area(series, width, 1, false);
   }
   let top_rows = height.div_ceil(2);
   let mut rows = render_braille_area(series, width, top_rows, false);
   rows.extend(render_braille_area(series, width, height - top_rows, true));
   rows
}

fn braille_rows(grid: &[Vec<bool>]) -> Vec<String> {
   let cell_columns = grid.first().map_or(0, Vec::len) >> 1_u8;
   let cell_rows = grid.len() >> 2_u8;
   let mut output = vec![String::with_capacity(cell_columns * 3); cell_rows];
   for (cell_row, row_text) in output.iter_mut().enumerate() {
      for cell_column in 0..cell_columns {
         let mut bits = 0_u8;
         for (dot_col, dot_row, mask) in BRAILLE_DOTS {
            if grid
               .get(cell_row * 4 + dot_row)
               .and_then(|row| row.get(cell_column * 2 + dot_col))
               .copied()
               .unwrap_or(false)
            {
               bits |= mask;
            }
         }
         row_text.push(char::from_u32(0x2800 + u32::from(bits)).unwrap_or(' '));
      }
   }
   output
}

#[cfg(test)]
mod tests {
   use super::*;

   #[test]
   fn format_bytes_short_rounds_and_promotes_threshold() {
      assert_eq!(format_bytes_short(0), "0B");
      assert_eq!(format_bytes_short(1536), "1.5K");
      assert_eq!(format_bytes_short(1021 * MIB + 921 * KIB), "1022M");
      assert_eq!(format_bytes_short(1023 * MIB + 900 * KIB), "1.0G");
   }

   #[test]
   fn braille_spark_keeps_continuous_baseline_and_scales_quartiles() {
      let spark = braille_spark_str(&[0, 1000], 1000, 2);
      let chars: Vec<char> = spark.chars().collect();
      assert_eq!(chars.len(), 2);
      // First cell is zero-padded baseline (dots 7 + 8 = 0x28c0).
      assert_eq!(chars[0], '\u{28c0}');
      // Second cell has 0 on left (0x40) and full 4 dots on right (0xb8) =
      // 0x28f8.
      assert_eq!(chars[1], '\u{28f8}');
   }
}
