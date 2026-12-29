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
   let has_side =
      (!snapshot.cpu_cores_tenths.is_empty() || !snapshot.gpus.is_empty()) && area.width >= 64;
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
   let side_width = (inner.width * 42 / 100).clamp(52, 78);
   let cols = Layout::horizontal([
      Constraint::Min(12),
      Constraint::Length(1),
      Constraint::Length(side_width),
   ])
   .split(inner);
   render_cpu_graph(frame, cols[0], record, palette);
   render_cpu_side_panel(frame, cols[2], record, snapshot, palette);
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
   let chunks = Layout::vertical([
      Constraint::Length(1),
      Constraint::Min(1),
      Constraint::Length(u16::from(show_load)),
      Constraint::Length(gpu_rows),
   ])
   .split(inner);

   render_cpu_total_bar(frame, chunks[0], snapshot, palette);
   render_cpu_cores(frame, chunks[1], record, snapshot, palette);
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
      frame.render_widget(Paragraph::new(line), chunks[2]);
   }
   if gpu_rows > 0 {
      render_gpu_lines(frame, chunks[3], snapshot, palette);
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

   let idx_digits = if core_count >= 100 { 3 } else { 2 };
   let min_single_w = 7 + idx_digits;
   let min_cols = core_count.div_ceil(avail_rows).max(2);
   if avail_width > min_cols * min_single_w {
      let columns = if core_count <= 32 && avail_rows >= core_count.div_ceil(2) {
         2
      } else if avail_width >= 56 && core_count > 16 && min_cols <= 4 {
         4
      } else {
         min_cols
      };
      render_cpu_core_grid(
         frame,
         area,
         cores,
         &record.metrics.history().core_tenths,
         columns,
         idx_digits,
         palette,
      );
      return;
   }

   render_cpu_core_clusters(frame, area, cores, idx_digits, palette);
}

fn render_cpu_core_grid<const CAP: usize>(
   frame: &mut Frame,
   area: Rect,
   cores: &[u16],
   core_history: &[RingBuf<u16, CAP>],
   columns: usize,
   idx_digits: usize,
   palette: &Theme,
) {
   let avail_rows = usize::from(area.height);
   let rows_needed = cores.len().div_ceil(columns);
   let cell_width = usize::from(area.width).saturating_sub(1) / columns;
   let label_w = idx_digits + 2;
   let spark_width = cell_width.saturating_sub(label_w + 6).min(12);

   let mut lines = Vec::with_capacity(rows_needed.min(avail_rows));
   for row_idx in 0..rows_needed.min(avail_rows) {
      let mut spans = vec![Span::raw(" ")];
      for col_idx in 0..columns {
         let core_idx = col_idx * rows_needed + row_idx;
         let Some(&tenths) = cores.get(core_idx) else {
            continue;
         };
         let color = palette.pct_color(tenths);
         spans.push(fg_span(
            format!("C{core_idx:0idx_digits$} "),
            palette.subtle,
         ));
         if spark_width >= 2 {
            let hist = core_history
               .get(core_idx)
               .map_or_else(Vec::new, RingBuf::to_vec);
            spans.extend(braille_spark_spans(&hist, 1000, spark_width, palette));
            spans.push(Span::raw(" "));
         }
         spans.push(fg_span(format_tenths_whole(tenths), color));
         if col_idx + 1 < columns {
            let used = label_w + spark_width + usize::from(spark_width >= 2) + 4;
            spans.push(Span::raw(
               " ".repeat(cell_width.saturating_sub(used).max(2)),
            ));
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
   let bar_width = cell_width.saturating_sub(label_w + 6).min(12);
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
   vram_width: usize,
   has_temp:   bool,
   has_power:  bool,
}

fn gpu_vram_text(gpu: &RawGpu) -> String {
   match (gpu.vram_used_bytes, gpu.vram_total_bytes) {
      (Some(used), Some(total)) => {
         format!("{}/{}", format_bytes_short(used), format_bytes_short(total))
      },
      _ => String::from("--"),
   }
}

fn render_gpu_lines(frame: &mut Frame, area: Rect, snapshot: &HostSnapshot, palette: &Theme) {
   let width = usize::from(area.width);
   let (mut name_width, mut vram_width) = (0_usize, 2_usize);
   let (mut has_temp, mut has_power) = (false, false);
   for gpu in &snapshot.gpus {
      name_width = name_width.max(gpu.name.chars().count());
      vram_width = vram_width.max(gpu_vram_text(gpu).len());
      has_temp |= gpu.temp_milli.is_some();
      has_power |= gpu.power_milliwatts.is_some();
   }
   let extra_w = usize::from(has_temp) * 8 + usize::from(has_power) * 7;
   let layout = GpuLayout {
      name_width: name_width.min(width.saturating_sub(24 + vram_width + extra_w).max(8)),
      vram_width,
      has_temp,
      has_power,
   };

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
   let busy = gpu.busy_tenths.unwrap_or(0);
   let vram_w = layout.vram_width;
   let mut spans = vec![
      bold_span(format!(" GPU{idx} "), palette.accent),
      fg_span(format!("{padded} "), palette.fg),
   ];
   spans.extend(meter_bar_gradient(busy, 8, MeterPalette::Cpu, palette));
   spans.push(fg_span(
      format!(" {:>5}", format_tenths(busy)),
      palette.pct_color(busy),
   ));
   spans.push(fg_span(
      format!("  {:>vram_w$}", gpu_vram_text(gpu)),
      palette.subtle,
   ));
   if layout.has_temp {
      spans.push(gpu.temp_milli.map_or_else(
         || fg_span("      --", palette.muted),
         |milli| {
            fg_span(
               format!("  {:>6}", format_temp(milli)),
               palette.temp_color(milli),
            )
         },
      ));
   }
   if layout.has_power {
      spans.push(gpu.power_milliwatts.map_or_else(
         || fg_span("     --", palette.muted),
         |watts| fg_span(format!("  {:>5}", format_watts(watts)), palette.status_warn),
      ));
   }
   Line::from(spans)
}
