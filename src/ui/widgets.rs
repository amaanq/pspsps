use std::{
   iter,
   mem,
};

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
   ui::{
      format::{
         format_bytes_short,
         format_tenths_u32,
         ratio_tenths,
         spark_cell_char,
      },
      theme::{
         self,
         MeterPalette,
         Theme,
      },
   },
};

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

pub fn truncate_pad(text: &str, width: usize) -> String {
   let count = text.chars().count();
   if count <= width {
      return format!("{text}{}", " ".repeat(width - count));
   }
   let head: String = text.chars().take(width.saturating_sub(1)).collect();
   format!("{head}\u{2026}")
}

pub fn truncate_middle_pad(text: &str, width: usize) -> String {
   let count = text.chars().count();
   if count <= width {
      return format!("{text}{}", " ".repeat(width - count));
   }
   if width <= 4 {
      return truncate_pad(text, width);
   }
   let tail_len = (width / 3).clamp(2, 4);
   let head_len = width.saturating_sub(tail_len + 1);
   let head: String = text.chars().take(head_len).collect();
   let tail: String = text.chars().skip(count - tail_len).collect();
   format!("{head}\u{2026}{tail}")
}

pub fn section_divider(label: &str, width: usize, palette: &Theme) -> Line<'static> {
   if label.is_empty() {
      return Line::from(fg_span("\u{2500}".repeat(width), palette.divider));
   }
   let trail = "\u{2500}".repeat(width.saturating_sub(label.chars().count() + 3));
   Line::from(vec![
      fg_span("\u{2500} ", palette.divider),
      fg_span(label, palette.muted),
      fg_span(format!(" {trail}"), palette.divider),
   ])
}

pub fn render_vertical_divider(frame: &mut Frame, area: Rect, color: Color) {
   let lines: Vec<Line> = iter::repeat_n(
      Line::from(fg_span("\u{2502}", color)),
      usize::from(area.height),
   )
   .collect();
   frame.render_widget(Paragraph::new(lines), area);
}

pub fn render_empty_box(frame: &mut Frame, area: Rect, title: &str, accent: Color, muted: Color) {
   let block = rounded_block(accent).title(bold_span(title, accent));
   frame.render_widget(
      Paragraph::new("waiting for metrics...")
         .style(theme::foreground(muted))
         .block(block),
      area,
   );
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
   for (idx, (label, _)) in items.iter().enumerate() {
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

pub struct ProcRowContext<'ctx> {
   pub host_name:       Option<&'ctx str>,
   pub prefix:          &'ctx str,
   pub cpu_divisor:     u32,
   pub mem_total_bytes: u64,
   pub wide:            bool,
   pub selected:        bool,
}

pub fn proc_row_widget(
   raw_proc: &RawProc,
   ctx: &ProcRowContext<'_>,
   palette: &Theme,
) -> Row<'static> {
   let program = if ctx.prefix.is_empty() {
      raw_proc.comm.clone()
   } else {
      format!("{}{}", ctx.prefix, raw_proc.comm)
   };
   let div = ctx.cpu_divisor.max(1);
   let cpu_tenths = (raw_proc.cpu_tenths + div / 2) / div;
   let active = cpu_tenths > 0 || raw_proc.cpu_tenths > 0;
   let sel = palette.selected_row();
   let styles = if ctx.selected {
      [sel; 7]
   } else {
      let cpu_clamped = u16::try_from(cpu_tenths.min(1000)).unwrap_or(1000);
      let mem_tenths = ratio_tenths(raw_proc.rss_bytes, ctx.mem_total_bytes);
      let fg = theme::foreground(palette.fg);
      let muted = theme::foreground(palette.muted);
      let proc_cpu = palette.proc_color(cpu_clamped);
      let prog = if cpu_tenths >= 100 {
         theme::bold(proc_cpu)
      } else {
         theme::foreground(proc_cpu)
      };
      [
         if active {
            theme::bold(palette.accent)
         } else {
            muted
         },
         fg,
         prog,
         fg,
         theme::foreground(palette.proc.start),
         theme::foreground(palette.proc_color(mem_tenths)),
         if active {
            theme::foreground(proc_cpu)
         } else {
            muted
         },
      ]
   };

   let mut cells = Vec::with_capacity(8);
   if let Some(host) = ctx.host_name {
      cells.push(cell_left(host, styles[0]));
   }
   cells.push(cell_right(raw_proc.pid.to_string(), styles[1]));
   cells.push(cell_left(program, styles[2]));
   if ctx.wide {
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
   if ctx.selected { row.style(sel) } else { row }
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
