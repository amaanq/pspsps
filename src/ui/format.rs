use std::mem;

use ratatui::{
   Frame,
   layout::{
      Alignment,
      Position,
      Rect,
   },
   style::{
      Color,
      Style,
   },
   text::{
      Line,
      Span,
   },
   widgets::{
      Block,
      BorderType,
      Cell,
      Paragraph,
      Row,
   },
};

use crate::{
   types::RawProc,
   ui::theme::{
      self,
      MeterPalette,
      Theme,
   },
};

const KIB: u64 = 1024;
const MIB: u64 = KIB * KIB;
const GIB: u64 = MIB * KIB;
const TIB: u64 = GIB * KIB;

pub fn fg_span<Text>(text: Text, color: Color) -> Span<'static>
where
   Text: Into<String>,
{
   Span::styled(text.into(), theme::foreground(color))
}

pub fn bold_span<Text>(text: Text, color: Color) -> Span<'static>
where
   Text: Into<String>,
{
   Span::styled(text.into(), theme::bold(color))
}

pub fn dim_span<Text>(text: Text, color: Color) -> Span<'static>
where
   Text: Into<String>,
{
   Span::styled(text.into(), theme::dimmed(color))
}

pub fn rounded_block(border_color: Color) -> Block<'static> {
   Block::bordered()
      .border_type(BorderType::Rounded)
      .border_style(theme::foreground(border_color))
}

pub fn cell_left<Text>(text: Text, style: Style) -> Cell<'static>
where
   Text: Into<String>,
{
   Cell::from(Span::styled(text.into(), style))
}

pub fn cell_right<Text>(text: Text, style: Style) -> Cell<'static>
where
   Text: Into<String>,
{
   Cell::from(Line::from(Span::styled(text.into(), style)).alignment(Alignment::Right))
}

pub fn row_counter(selected: usize, total: usize) -> String {
   if total == 0 {
      String::from(" 0/0 ")
   } else {
      format!(" {}/{total} ", (selected + 1).min(total))
   }
}

pub const fn table_rows_rect(inner: Rect) -> Rect {
   Rect {
      x:      inner.x,
      y:      inner.y.saturating_add(1),
      width:  inner.width,
      height: inner.height.saturating_sub(1),
   }
}

pub fn table_row_at(area: Rect, offset: usize, pos: Position, count: usize) -> Option<usize> {
   if !area.contains(pos) {
      return None;
   }
   let row = offset.saturating_add(usize::from(pos.y.saturating_sub(area.y)));
   (row < count).then_some(row)
}

pub fn render_hint_or_toast(
   frame: &mut Frame,
   area: Rect,
   toast: Option<&str>,
   hint: &str,
   palette: &Theme,
) {
   if let Some(message) = toast {
      let line = Line::from(vec![
         bold_span(" ! ", palette.status_warn),
         fg_span(message, palette.fg),
      ]);
      frame.render_widget(Paragraph::new(line), area);
   } else {
      frame.render_widget(
         Paragraph::new(hint).style(theme::foreground(palette.muted)),
         area,
      );
   }
}

pub fn render_filter_bar(frame: &mut Frame, area: Rect, filter_text: &str, palette: &Theme) {
   frame.render_widget(
      Paragraph::new(format!(" /{filter_text} ")).style(theme::foreground(palette.status_warn)),
      area,
   );
}

pub fn border_pills<const N: usize>(
   area: Rect,
   items: [(String, Style); N],
) -> (Line<'static>, [Rect; N]) {
   let mut widths = [0_u16; N];
   let mut total_width = u16::try_from(N + 1).unwrap_or(0);
   for (idx, &(ref label, _)) in items.iter().enumerate() {
      let width = u16::try_from(label.chars().count()).unwrap_or(0);
      widths[idx] = width;
      total_width = total_width.saturating_add(width);
   }
   let mut cursor_x = area
      .x
      .saturating_add(area.width)
      .saturating_sub(1)
      .saturating_sub(total_width);
   let mut rects = [Rect::default(); N];
   let mut spans = Vec::with_capacity(N * 2 + 1);
   spans.push(Span::raw(" "));
   for (idx, (label, style)) in items.into_iter().enumerate() {
      let width = widths[idx];
      rects[idx] = Rect {
         x: cursor_x,
         y: area.y,
         width,
         height: 1,
      };
      cursor_x = cursor_x.saturating_add(width + 1);
      spans.push(Span::styled(label, style));
      spans.push(Span::raw(" "));
   }
   (Line::from(spans).alignment(Alignment::Right), rects)
}

pub struct IntervalPills {
   pub spans: [Span<'static>; 3],
   pub dec:   Rect,
   pub inc:   Rect,
}

pub fn interval_pill_spans(
   poll_interval_ms: u64,
   x: u16,
   y: u16,
   trailing: &'static str,
   palette: &Theme,
) -> IntervalPills {
   let ms_text = format!(" {poll_interval_ms}ms ");
   let ms_len = u16::try_from(ms_text.len()).unwrap_or(0);
   let dec = Rect::new(x, y, 3, 1);
   let inc = Rect::new(x.saturating_add(3 + ms_len), y, 3, 1);
   IntervalPills {
      spans: [
         bold_span("[-]", palette.accent),
         fg_span(ms_text, palette.subtle),
         bold_span(format!("[+]{trailing}"), palette.accent),
      ],
      dec,
      inc,
   }
}

pub fn proc_row_widget(
   host_name: Option<&str>,
   raw_proc: &RawProc,
   prefix: &str,
   cpu_divisor: u32,
   wide: bool,
   selected: bool,
   palette: &Theme,
) -> Row<'static> {
   let program = if prefix.is_empty() {
      raw_proc.comm.clone()
   } else {
      format!("{prefix}{}", raw_proc.comm)
   };
   let div = cpu_divisor.max(1);
   let cpu_tenths = (raw_proc.cpu_tenths + div / 2) / div;
   let active = cpu_tenths > 0 || raw_proc.cpu_tenths > 0;
   let sel = palette.selected_row();
   let pick = |on: Style, off: Style| if active { on } else { off };
   let styles = if selected {
      [sel; 7]
   } else {
      let clamped = u16::try_from(cpu_tenths.min(1000)).unwrap_or(1000);
      let muted = theme::foreground(palette.muted);
      let prog = if cpu_tenths >= 100 {
         theme::bold(palette.fg)
      } else {
         pick(
            theme::foreground(palette.fg),
            theme::foreground(palette.subtle),
         )
      };
      [
         pick(theme::bold(palette.accent), muted),
         pick(theme::foreground(palette.subtle), muted),
         prog,
         pick(
            theme::foreground(palette.subtle),
            theme::dimmed(palette.muted),
         ),
         muted,
         pick(theme::foreground(palette.accent), muted),
         pick(theme::foreground(palette.pct_color(clamped)), muted),
      ]
   };

   let mut cells = Vec::with_capacity(8);
   if let Some(host) = host_name {
      cells.push(cell_left(host, styles[0]));
   }
   cells.push(cell_right(raw_proc.pid.to_string(), styles[1]));
   cells.push(cell_left(program, styles[2]));
   if wide {
      cells.push(cell_left(raw_proc.cmd.clone(), styles[3]));
      cells.push(cell_right(raw_proc.threads.to_string(), styles[4]));
      cells.push(cell_left(raw_proc.user.clone(), styles[1]));
   }
   cells.push(cell_right(
      format_bytes_short(raw_proc.rss_bytes),
      styles[5],
   ));
   cells.push(cell_right(format_tenths_u32(cpu_tenths), styles[6]));

   let row = Row::new(cells);
   if selected { row.style(sel) } else { row }
}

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
   u16::try_from(sum / (values.len() as u64)).unwrap_or(u16::MAX)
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

#[must_use]
pub fn meter_bar_gradient(
   tenths: u16,
   width: usize,
   palette: MeterPalette,
   theme: &Theme,
) -> Vec<Span<'static>> {
   if width == 0 {
      return Vec::new();
   }
   let clamped = tenths.min(1000);
   let filled = if clamped > 0 {
      ((usize::from(clamped) * width) / 1000).max(1).min(width)
   } else {
      0
   };
   let empty = width - filled;
   let gradient = theme.gradient(palette);
   let mut spans = Vec::with_capacity(filled + usize::from(empty > 0));
   if gradient.is_rgb() {
      for idx in 0..filled {
         spans.push(fg_span("\u{25aa}", gradient.at_cell(idx, width)));
      }
   } else if filled > 0 {
      spans.push(fg_span(
         "\u{25aa}".repeat(filled),
         gradient.at_tenths(clamped),
      ));
   } else {
      let _ = filled;
   }
   if empty > 0 {
      spans.push(fg_span("\u{25aa}".repeat(empty), theme.meter_bg));
   }
   spans
}

fn spark_level(val: u16, limit: u32) -> usize {
   if val == 0 {
      1
   } else {
      usize::try_from((u32::from(val) * 4).div_ceil(limit).clamp(1, 4)).unwrap_or(4)
   }
}

fn spark_cell_char(left: u16, right: u16, limit: u32) -> char {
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

#[must_use]
pub fn braille_spark_spans(
   values: &[u16],
   max_val: u16,
   width: usize,
   theme: &Theme,
) -> Vec<Span<'static>> {
   if width == 0 || max_val == 0 {
      return Vec::new();
   }
   let dot_cols = width.saturating_mul(2);
   let take = values.len().min(dot_cols);
   let limit = u32::from(max_val);
   let mut padded = vec![0_u16; dot_cols - take];
   padded.extend_from_slice(&values[values.len() - take..]);

   let mut spans = Vec::with_capacity(width);
   let mut run = String::new();
   let mut run_color: Option<Color> = None;
   for pair in padded.as_chunks::<2>().0 {
      let peak = pair[0].max(pair[1]);
      let color = if peak == 0 {
         theme.muted
      } else {
         theme.pct_color(peak)
      };
      let ch = spark_cell_char(pair[0], pair[1], limit);
      if run_color == Some(color) {
         run.push(ch);
      } else {
         if let Some(prev) = run_color {
            spans.push(fg_span(mem::take(&mut run), prev));
         }
         run.push(ch);
         run_color = Some(color);
      }
   }
   if let Some(prev) = run_color {
      spans.push(fg_span(run, prev));
   }
   spans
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
            let scaled = (u128::from(value) * (dot_rows as u128)) / u128::from(series.max_value);
            usize::try_from(scaled.max(1).min(dot_rows as u128)).unwrap_or(dot_rows)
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
