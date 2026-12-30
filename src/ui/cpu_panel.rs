use ratatui::{
   Frame,
   layout::{
      Alignment,
      Constraint,
      Layout,
      Rect,
   },
   text::{
      Line,
      Span,
   },
   widgets::Paragraph,
};

use crate::{
   types::{
      GpuPowerState,
      HostSnapshot,
      RawGpu,
      RingBuf,
   },
   ui::{
      app::HostRecord,
      format::{
         BrailleSeries,
         average_u16,
         format_bytes_short,
         format_freq_khz,
         format_load,
         format_temp,
         format_tenths,
         format_tenths_whole,
         format_watts,
         render_braille_mirrored,
      },
      theme::{
         MeterPalette,
         Theme,
      },
      widgets::{
         bold_span,
         braille_spark_spans,
         dim_span,
         fg_span,
         meter_bar_gradient,
         render_empty_box,
         rounded_block,
         truncate_pad,
      },
   },
};

pub fn render_cpu_box(frame: &mut Frame, area: Rect, record: &HostRecord, palette: &Theme) {
   let Some(snapshot) = record.metrics.snapshot() else {
      render_empty_box(frame, area, " cpu ", palette.border_cpu, palette.muted);
      return;
   };

   let cpu = snapshot.cpu_total;
   let has_side = area.width >= 64;
   let mut title = vec![bold_span(" cpu ", palette.border_cpu)];
   if !has_side {
      let model = record
         .metrics
         .info()
         .map_or("cpu", |info| info.cpu_model.as_str());
      title.push(fg_span(format!("{model} "), palette.subtle));
      if let Some(khz) = snapshot.cpu_freq_khz {
         title.push(fg_span(format!("{} ", format_freq_khz(khz)), palette.fg));
      }
      title.push(bold_span(
         format!("{} ", format_tenths(cpu.total_tenths)),
         palette.pct_color(cpu.total_tenths),
      ));
      if let Some(milli) = snapshot.cpu_temp_milli {
         title.push(bold_span(
            format!("{} ", format_temp(milli)),
            palette.temp_color(milli),
         ));
      }
   }

   let top_right = Line::from(vec![
      fg_span(
         format!(" usr {} ", format_tenths(cpu.user_tenths)),
         palette.cpu.start,
      ),
      fg_span(
         format!("sys {} ", format_tenths(cpu.system_tenths)),
         palette.cpu.mid,
      ),
      fg_span(
         format!("iow {} ", format_tenths(cpu.iowait_tenths)),
         palette.cpu.end,
      ),
      fg_span(
         format!("nic {} ", format_tenths(cpu.nice_tenths)),
         palette.subtle,
      ),
   ])
   .alignment(Alignment::Right);

   let block = rounded_block(palette.border_cpu)
      .title(Line::from(title))
      .title_top(top_right);
   let inner = block.inner(area);
   frame.render_widget(block, area);
   if inner.width < 8 || inner.height < 2 {
      return;
   }

   if !has_side {
      render_cpu_graph(frame, inner, record, palette);
      return;
   }
   let side_width = compute_side_width(inner, snapshot.cpu_cores_tenths.len(), &snapshot.gpus);
   let [graph_area, _, side_area] = Layout::horizontal([
      Constraint::Min(12),
      Constraint::Length(1),
      Constraint::Length(side_width),
   ])
   .areas(inner);
   render_cpu_graph(frame, graph_area, record, palette);
   render_cpu_side_panel(frame, side_area, record, snapshot, palette);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CoreGridPlan {
   columns:     usize,
   idx_digits:  usize,
   spark_width: usize,
   gap:         usize,
}

impl CoreGridPlan {
   const fn cell_width(self) -> usize {
      let label_w = self.idx_digits + 2;
      let spark_w = if self.spark_width >= 2 {
         self.spark_width + 1
      } else {
         0
      };
      label_w + spark_w + 4
   }
}

fn side_core_rows(inner_height: u16, gpu_count: usize) -> usize {
   let panel_inner_h = inner_height.saturating_sub(2);
   let gpu_rows = u16::try_from(gpu_count)
      .unwrap_or(4)
      .min(panel_inner_h.saturating_sub(2));
   let show_load = panel_inner_h.saturating_sub(gpu_rows) >= 3;
   usize::from(panel_inner_h.saturating_sub(1 + u16::from(show_load) + gpu_rows))
}

const fn core_grid_side_width(
   columns: usize,
   idx_digits: usize,
   spark_width: usize,
   gap: usize,
) -> usize {
   let plan = CoreGridPlan {
      columns,
      idx_digits,
      spark_width,
      gap,
   };
   // 2 border cols + 2 inner padding cols + cells + inter-column gaps.
   4 + columns * plan.cell_width() + columns.saturating_sub(1) * gap
}

fn compute_side_width(inner: Rect, core_count: usize, gpus: &[RawGpu]) -> u16 {
   let inner_w = usize::from(inner.width);
   let min_graph = (inner_w / 6).clamp(14, 32);
   let max_side = inner_w.saturating_sub(min_graph + 1);
   let base_cap = if gpus.is_empty() { 64 } else { 74 };
   let base_side = (inner_w * 38 / 100).clamp(50, base_cap).min(max_side);
   let gpu_min = gpu_side_width(gpus).min(max_side);

   let avail_rows = side_core_rows(inner.height, gpus.len());
   if core_count == 0 || avail_rows == 0 {
      return u16::try_from(base_side.max(gpu_min)).unwrap_or(inner.width);
   }

   let idx_digits = if core_count >= 100 { 3 } else { 2 };
   let columns = core_count
      .div_ceil(avail_rows)
      .max(if core_count > 1 { 2 } else { 1 });
   let target_spark = if columns <= 4 { 8 } else { 6 };

   let desired = (2..=target_spark)
      .rev()
      .map(|spark| core_grid_side_width(columns, idx_digits, spark, 2))
      .chain([
         core_grid_side_width(columns, idx_digits, 0, 2),
         core_grid_side_width(columns, idx_digits, 0, 1),
      ])
      .find(|&width| width <= max_side)
      .or_else(|| {
         let cluster_label_w = idx_digits * 2 + 2;
         [2_usize, 4, 8, 16, 32].into_iter().find_map(|group_size| {
            let groups = core_count.div_ceil(group_size);
            let cluster_cols = groups.div_ceil(avail_rows).max(2);
            let target_cell = cluster_label_w + 12;
            let min_cell = cluster_label_w + 9;
            let min_w = 4 + cluster_cols * min_cell + cluster_cols.saturating_sub(1);
            (min_w <= max_side).then(|| {
               (4 + cluster_cols * target_cell + cluster_cols.saturating_sub(1)).min(max_side)
            })
         })
      })
      .unwrap_or(base_side);

   let chosen = desired.max(gpu_min).max(base_side).min(max_side);
   u16::try_from(chosen).unwrap_or(inner.width)
}

fn plan_core_grid(
   core_count: usize,
   avail_width: usize,
   avail_rows: usize,
) -> Option<CoreGridPlan> {
   if core_count == 0 || avail_rows == 0 {
      return None;
   }
   let idx_digits = if core_count >= 100 { 3 } else { 2 };
   let columns = core_count
      .div_ceil(avail_rows)
      .max(if core_count > 1 { 2 } else { 1 });
   let usable = avail_width.saturating_sub(2);
   let fixed = idx_digits + 6;
   for gap in [2_usize, 1] {
      let min_needed = columns * fixed + columns.saturating_sub(1) * gap;
      if min_needed <= usable {
         let per_col = usable.saturating_sub(columns.saturating_sub(1) * gap) / columns;
         let extra = per_col.saturating_sub(fixed);
         let spark_width = if extra >= 3 { extra - 1 } else { 0 };
         return Some(CoreGridPlan {
            columns,
            idx_digits,
            spark_width,
            gap,
         });
      }
   }
   None
}

fn render_cpu_graph(frame: &mut Frame, area: Rect, record: &HostRecord, palette: &Theme) {
   if area.width < 4 || area.height == 0 {
      return;
   }
   let height = usize::from(area.height);
   let history: Vec<u64> = record
      .metrics
      .history()
      .cpu_tenths
      .to_vec()
      .into_iter()
      .map(u64::from)
      .collect();
   let series = BrailleSeries {
      values:    &history,
      max_value: 1000,
   };
   let lines: Vec<Line> = render_braille_mirrored(&series, usize::from(area.width), height)
      .into_iter()
      .enumerate()
      .map(|(row_idx, row_str)| {
         Line::from(fg_span(
            row_str,
            palette.cpu_mirrored_color(row_idx, height),
         ))
      })
      .collect();
   frame.render_widget(Paragraph::new(lines), area);
}

fn render_cpu_side_panel(
   frame: &mut Frame,
   area: Rect,
   record: &HostRecord,
   snapshot: &HostSnapshot,
   palette: &Theme,
) {
   if area.width < 16 || area.height < 4 {
      return;
   }
   let model = record
      .metrics
      .info()
      .map_or("cpu", |info| info.cpu_model.as_str());
   let mut sub_block =
      rounded_block(palette.divider).title(Line::from(bold_span(format!(" {model} "), palette.fg)));
   if let Some(khz) = snapshot.cpu_freq_khz {
      sub_block = sub_block.title_top(
         Line::from(fg_span(format!(" {} ", format_freq_khz(khz)), palette.fg))
            .alignment(Alignment::Right),
      );
   }
   let inner = sub_block.inner(area);
   frame.render_widget(sub_block, area);
   if inner.width < 12 || inner.height < 2 {
      return;
   }

   let gpu_rows = u16::try_from(snapshot.gpus.len())
      .unwrap_or(4)
      .min(inner.height.saturating_sub(2));
   let show_load = inner.height.saturating_sub(gpu_rows) >= 3;
   let [total_area, cores_area, load_area, gpu_area] = Layout::vertical([
      Constraint::Length(1),
      Constraint::Min(1),
      Constraint::Length(u16::from(show_load)),
      Constraint::Length(gpu_rows),
   ])
   .areas(inner);

   render_cpu_total_bar(frame, total_area, snapshot, palette);
   render_cpu_cores(frame, cores_area, record, snapshot, palette);
   if show_load {
      let load = snapshot.load;
      let line = Line::from(vec![
         fg_span("Load avg: ", palette.muted),
         fg_span(
            format!(
               "{} {} {} ",
               format_load(load.one_hundredths),
               format_load(load.five_hundredths),
               format_load(load.fifteen_hundredths),
            ),
            palette.subtle,
         ),
      ])
      .alignment(Alignment::Right);
      frame.render_widget(Paragraph::new(line), load_area);
   }
   if gpu_rows > 0 {
      render_gpu_lines(frame, gpu_area, snapshot, palette);
   }
}

fn render_cpu_total_bar(frame: &mut Frame, area: Rect, snapshot: &HostSnapshot, palette: &Theme) {
   let tenths = snapshot.cpu_total.total_tenths;
   let temp_text = snapshot
      .cpu_temp_milli
      .map(|milli| format!(" {}", format_temp(milli)));
   let temp_len = temp_text.as_ref().map_or(0, |text| text.chars().count());
   let bar_width = usize::from(area.width).saturating_sub(12 + temp_len).max(4);
   let mut spans = vec![bold_span(" CPU ", palette.border_cpu)];
   spans.extend(meter_bar_gradient(
      tenths,
      bar_width,
      MeterPalette::Cpu,
      palette,
   ));
   spans.push(bold_span(
      format!(" {:>5}", format_tenths(tenths)),
      palette.pct_color(tenths),
   ));
   if let (Some(text), Some(milli)) = (temp_text, snapshot.cpu_temp_milli) {
      spans.push(fg_span(text, palette.temp_color(milli)));
   }
   frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn render_cpu_cores(
   frame: &mut Frame,
   area: Rect,
   record: &HostRecord,
   snapshot: &HostSnapshot,
   palette: &Theme,
) {
   let cores = &snapshot.cpu_cores_tenths;
   if cores.is_empty() || area.width < 12 || area.height == 0 {
      return;
   }
   let (core_count, avail_width, avail_rows) = (
      cores.len(),
      usize::from(area.width),
      usize::from(area.height),
   );

   if let Some(plan) = plan_core_grid(core_count, avail_width, avail_rows) {
      render_cpu_core_grid(
         frame,
         area,
         cores,
         &record.metrics.history().core_tenths,
         plan,
         palette,
      );
      return;
   }

   let idx_digits = if core_count >= 100 { 3 } else { 2 };
   render_cpu_core_clusters(frame, area, cores, idx_digits, palette);
}

fn render_cpu_core_grid<const CAP: usize>(
   frame: &mut Frame,
   area: Rect,
   cores: &[u16],
   core_history: &[RingBuf<u16, CAP>],
   plan: CoreGridPlan,
   palette: &Theme,
) {
   let avail_rows = usize::from(area.height);
   let rows_needed = cores.len().div_ceil(plan.columns);
   let usable = usize::from(area.width).saturating_sub(2);
   let cell_w = plan.cell_width();
   let gaps = plan.columns.saturating_sub(1);
   let slack = usable.saturating_sub(plan.columns * cell_w);
   let (base_gap, extra_gaps) = slack
      .checked_div(gaps)
      .map_or((0, 0), |base| (base, slack % gaps));
   let idx_digits = plan.idx_digits;

   let mut lines = Vec::with_capacity(rows_needed.min(avail_rows));
   for row_idx in 0..rows_needed.min(avail_rows) {
      let mut spans = vec![Span::raw(" ")];
      for col_idx in 0..plan.columns {
         let core_idx = col_idx * rows_needed + row_idx;
         let Some(&tenths) = cores.get(core_idx) else {
            continue;
         };
         let color = palette.pct_color(tenths);
         spans.push(fg_span(
            format!("C{core_idx:0idx_digits$} "),
            palette.subtle,
         ));
         if plan.spark_width >= 2 {
            let hist = core_history
               .get(core_idx)
               .map_or_else(Vec::new, RingBuf::to_vec);
            spans.extend(braille_spark_spans(&hist, 1000, plan.spark_width, palette));
            spans.push(Span::raw(" "));
         }
         spans.push(fg_span(format_tenths_whole(tenths), color));
         if col_idx + 1 < plan.columns {
            let gap = base_gap + usize::from(col_idx < extra_gaps);
            spans.push(Span::raw(" ".repeat(gap.max(plan.gap))));
         }
      }
      lines.push(Line::from(spans));
   }
   frame.render_widget(Paragraph::new(lines), area);
}

struct ClusterLayout {
   group_size: usize,
   columns:    usize,
   cell_width: usize,
}

fn render_cpu_core_clusters(
   frame: &mut Frame,
   area: Rect,
   cores: &[u16],
   idx_digits: usize,
   palette: &Theme,
) {
   let (avail_width, avail_rows) = (usize::from(area.width), usize::from(area.height));
   let label_w = idx_digits * 2 + 2;
   let min_cell_w = label_w + 9;
   let chosen = [2_usize, 4, 8, 16, 32].into_iter().find_map(|group_size| {
      let groups = cores.len().div_ceil(group_size);
      let columns = groups.div_ceil(avail_rows).max(2);
      let cell_width = avail_width.saturating_sub(1) / columns;
      (cell_width >= min_cell_w && groups <= columns * avail_rows).then_some(ClusterLayout {
         group_size,
         columns,
         cell_width,
      })
   });
   let Some(ClusterLayout {
      group_size,
      columns,
      cell_width,
   }) = chosen
   else {
      let avg_tenths = average_u16(cores);
      let max_tenths = cores.iter().copied().max().unwrap_or(0);
      let summary = Line::from(vec![
         fg_span(format!(" {} cores  ", cores.len()), palette.subtle),
         fg_span(
            format!("avg {}  ", format_tenths(avg_tenths)),
            palette.pct_color(avg_tenths),
         ),
         fg_span(
            format!("max {}", format_tenths(max_tenths)),
            palette.pct_color(max_tenths),
         ),
      ]);
      frame.render_widget(Paragraph::new(summary), area);
      return;
   };

   let group_count = cores.len().div_ceil(group_size);
   let rows_needed = group_count.div_ceil(columns);
   let bar_width = cell_width.saturating_sub(label_w + 6);
   let mut lines = Vec::with_capacity(rows_needed.min(avail_rows));
   for row_idx in 0..rows_needed.min(avail_rows) {
      let mut spans = vec![Span::raw(" ")];
      for col_idx in 0..columns {
         let group_idx = col_idx * rows_needed + row_idx;
         let start = group_idx * group_size;
         if start >= cores.len() {
            continue;
         }
         let end = (start + group_size).min(cores.len()) - 1;
         let avg = average_u16(&cores[start..=end]);
         let color = palette.pct_color(avg);
         spans.push(fg_span(
            format!("{start:0idx_digits$}-{end:0idx_digits$} "),
            palette.muted,
         ));
         if bar_width >= 2 {
            spans.extend(meter_bar_gradient(
               avg,
               bar_width,
               MeterPalette::Cpu,
               palette,
            ));
            spans.push(Span::raw(" "));
         }
         spans.push(fg_span(format_tenths_whole(avg), color));
         if col_idx + 1 < columns {
            spans.push(Span::raw(" "));
         }
      }
      lines.push(Line::from(spans));
   }
   frame.render_widget(Paragraph::new(lines), area);
}

struct GpuLayout {
   name_width: usize,
   bar_width:  usize,
   vram_width: usize,
   temp_width: usize,
   pow_width:  usize,
   sep:        usize,
   slack:      usize,
   has_temp:   bool,
   has_power:  bool,
}

fn gpu_vram_text(gpu: &RawGpu) -> String {
   match (gpu.vram_used_bytes, gpu.vram_total_bytes) {
      (Some(used), Some(total)) => {
         format!("{}/{}", format_bytes_short(used), format_bytes_short(total))
      },
      (Some(used), None) => format_bytes_short(used),
      _ => String::from("--"),
   }
}

fn gpu_metrics_extents(gpus: &[RawGpu]) -> (usize, usize, usize, usize, bool, bool) {
   let (mut name_w, mut vram_w, mut temp_w, mut pow_w) = (0_usize, 2_usize, 2_usize, 2_usize);
   let (mut has_temp, mut has_power) = (false, false);
   for gpu in gpus {
      name_w = name_w.max(gpu.name.chars().count());
      vram_w = vram_w.max(gpu_vram_text(gpu).len());
      if let Some(milli) = gpu.temp_milli {
         has_temp = true;
         temp_w = temp_w.max(format_temp(milli).chars().count());
      }
      if let Some(milliwatts) = gpu.power_milliwatts {
         has_power = true;
         pow_w = pow_w.max(format_watts(milliwatts).len());
      }
   }
   (name_w, vram_w, temp_w, pow_w, has_temp, has_power)
}

fn gpu_side_width(gpus: &[RawGpu]) -> usize {
   if gpus.is_empty() {
      return 0;
   }
   let (max_name, vram_w, temp_w, pow_w, has_temp, has_power) = gpu_metrics_extents(gpus);
   let target_name = max_name.min(28);
   let sep = 2_usize;
   let right = 8
      + 6
      + (sep + vram_w)
      + usize::from(has_temp) * (sep + temp_w)
      + usize::from(has_power) * (sep + pow_w)
      + 1;
   // 2 border cols + " GPU0 " (6) + name + " " (1) + right metrics
   2 + 6 + target_name + 1 + right
}

fn plan_gpu_layout(gpus: &[RawGpu], width: usize) -> GpuLayout {
   let (max_name, vram_width, temp_width, pow_width, has_temp, has_power) =
      gpu_metrics_extents(gpus);
   let right_for = |bar_w: usize, sep: usize| {
      bar_w
         + 6
         + (sep + vram_width)
         + usize::from(has_temp) * (sep + temp_width)
         + usize::from(has_power) * (sep + pow_width)
         + 1
   };
   let (bar_width, sep) = [(8_usize, 2_usize), (8, 1), (6, 1), (4, 1)]
      .into_iter()
      .find(|&(bar_w, gap)| 7 + max_name + right_for(bar_w, gap) <= width)
      .unwrap_or((4, 1));
   let right_w = right_for(bar_width, sep);
   let avail_name = width.saturating_sub(7 + right_w).max(8);
   let name_width = max_name.min(avail_name);
   let slack = width.saturating_sub(7 + name_width + right_w);
   GpuLayout {
      name_width,
      bar_width,
      vram_width,
      temp_width,
      pow_width,
      sep,
      slack,
      has_temp,
      has_power,
   }
}

fn render_gpu_lines(frame: &mut Frame, area: Rect, snapshot: &HostSnapshot, palette: &Theme) {
   let layout = plan_gpu_layout(&snapshot.gpus, usize::from(area.width));
   let lines: Vec<Line> = snapshot
      .gpus
      .iter()
      .enumerate()
      .map(|(idx, gpu)| gpu_line(idx, gpu, palette, &layout))
      .collect();
   frame.render_widget(Paragraph::new(lines), area);
}

fn gpu_line(idx: usize, gpu: &RawGpu, palette: &Theme, layout: &GpuLayout) -> Line<'static> {
   let padded = truncate_pad(&gpu.name, layout.name_width);
   if gpu.power_state == GpuPowerState::Suspended {
      return Line::from(vec![
         dim_span(format!(" GPU{idx} "), palette.muted),
         dim_span(format!("{padded}  suspended (D3)"), palette.muted),
      ]);
   }
   let vram_w = layout.vram_width;
   let temp_w = layout.temp_width;
   let pow_w = layout.pow_width;
   let gap = " ".repeat(layout.sep);
   let mut spans = vec![
      bold_span(format!(" GPU{idx} "), palette.accent),
      fg_span(
         format!("{padded}{}", " ".repeat(1 + layout.slack)),
         palette.fg,
      ),
   ];
   if let Some(busy) = gpu.busy_tenths {
      spans.extend(meter_bar_gradient(
         busy,
         layout.bar_width,
         MeterPalette::Cpu,
         palette,
      ));
      spans.push(fg_span(
         format!(" {:>5}", format_tenths(busy)),
         palette.pct_color(busy),
      ));
   } else {
      spans.push(fg_span(
         format!("{:>width$}", "--", width = layout.bar_width + 6),
         palette.muted,
      ));
   }
   spans.push(fg_span(
      format!("{gap}{:>vram_w$}", gpu_vram_text(gpu)),
      palette.subtle,
   ));
   if layout.has_temp {
      spans.push(gpu.temp_milli.map_or_else(
         || fg_span(format!("{gap}{:>temp_w$}", "--"), palette.muted),
         |milli| {
            fg_span(
               format!("{gap}{:>temp_w$}", format_temp(milli)),
               palette.temp_color(milli),
            )
         },
      ));
   }
   if layout.has_power {
      spans.push(gpu.power_milliwatts.map_or_else(
         || fg_span(format!("{gap}{:>pow_w$}", "--"), palette.muted),
         |watts| {
            fg_span(
               format!("{gap}{:>pow_w$}", format_watts(watts)),
               palette.status_warn,
            )
         },
      ));
   }
   spans.push(Span::raw(" "));
   Line::from(spans)
}

#[cfg(test)]
mod tests {
   use std::slice;

   use super::*;
   use crate::types::GpuVendor;

   #[test]
   fn side_panel_expands_for_high_core_counts_and_keeps_graph_room() {
      let inner = Rect::new(0, 0, 190, 20);
      let small = compute_side_width(inner, 16, &[]);
      let medium = compute_side_width(inner, 64, &[]);
      let large = compute_side_width(inner, 96, &[]);
      let huge = compute_side_width(inner, 128, &[]);

      assert!(small < medium);
      assert!(medium < large);
      assert!(large < huge);
      assert!(inner.width - huge >= 32);

      let plan_96 = plan_core_grid(96, usize::from(large - 2), 16).unwrap();
      assert_eq!(plan_96.columns, 6);
      assert!(plan_96.spark_width >= 6);

      let plan_128 = plan_core_grid(128, usize::from(huge - 2), 16).unwrap();
      assert_eq!(plan_128.columns, 8);
      assert!(plan_128.spark_width >= 6);
   }

   #[test]
   fn huge_core_counts_fit_individual_cores_before_clustering() {
      let inner = Rect::new(0, 0, 190, 20);
      let side_192 = compute_side_width(inner, 192, &[]);
      let plan_192 = plan_core_grid(192, usize::from(side_192 - 2), 16).unwrap();
      assert_eq!(plan_192.columns, 12);
      assert!(
         plan_192.columns * plan_192.cell_width() + (plan_192.columns - 1) * plan_192.gap + 2
            <= usize::from(side_192 - 2)
      );
   }

   #[test]
   fn side_panel_expands_to_fit_gpu_name_without_truncation() {
      let gpu = RawGpu {
         index:            0,
         name:             String::from("Radeon RX 9070/9070 XT"),
         vendor:           GpuVendor::Amd,
         power_state:      GpuPowerState::Active,
         busy_tenths:      Some(150),
         vram_used_bytes:  Some(5_000_000_000),
         vram_total_bytes: Some(16_000_000_000),
         temp_milli:       Some(52_000_i32),
         power_milliwatts: Some(65_000),
      };
      let inner = Rect::new(0, 0, 160, 20);
      let side = compute_side_width(inner, 32, slice::from_ref(&gpu));
      let layout = plan_gpu_layout(slice::from_ref(&gpu), usize::from(side - 2));
      assert_eq!(layout.name_width, "Radeon RX 9070/9070 XT".len());

      let grid_w = usize::from(side - 2);
      let plan = plan_core_grid(32, grid_w, 16).unwrap();
      let slack = grid_w
         .saturating_sub(2)
         .saturating_sub(plan.columns * plan.cell_width());
      assert!(slack <= plan.columns * plan.gap + plan.columns);
   }
}
