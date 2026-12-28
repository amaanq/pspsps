use std::iter;

use ratatui::{
   Frame,
   layout::{
      Alignment,
      Constraint,
      Layout,
      Rect,
   },
   style::{
      Modifier,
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
      Table,
      TableState,
   },
};

use crate::{
   types::{
      DetailBox,
      DetailBoxes,
      GpuPowerState,
      HostSnapshot,
      ProcRow,
      ProcSortKey,
      RawGpu,
      RawProc,
   },
   ui::{
      app::HostRecord,
      format::{
         BrailleSeries,
         average_u16,
         format_bytes,
         format_bytes_short,
         format_load,
         format_rate,
         format_rtt,
         format_temp,
         format_tenths,
         format_tenths_u32,
         format_tenths_whole,
         format_uptime,
         format_watts,
         meter_bar_spans,
         ratio_tenths,
         render_braille_area,
         spark_char,
      },
      theme,
   },
};

#[derive(Debug, Clone, Copy, Default)]
pub struct DetailHitboxes {
   pub prev_host:      Rect,
   pub next_host:      Rect,
   pub box_toggles:    [(DetailBox, Rect); 4],
   pub proc_rows_area: Rect,
   pub proc_offset:    usize,
}

pub struct DetailView<'view> {
   pub record:             &'view HostRecord,
   pub host_name:          &'view str,
   pub prev_host:          Option<&'view str>,
   pub next_host:          Option<&'view str>,
   pub boxes:              DetailBoxes,
   pub proc_sort_key:      ProcSortKey,
   pub proc_reversed:      bool,
   pub proc_tree_mode:     bool,
   pub proc_filter:        &'view str,
   pub proc_filter_active: bool,
   pub proc_rows:          &'view [ProcRow],
   pub proc_table_state:   &'view mut TableState,
   pub inspected_pid:      Option<u32>,
   pub cwd_cache:          Option<&'view (u32, Option<String>)>,
   pub toast:              Option<&'view str>,
   pub hitboxes:           &'view mut DetailHitboxes,
}

pub fn render_detail(frame: &mut Frame, area: Rect, view: &mut DetailView<'_>) {
   let chunks = Layout::vertical([
      Constraint::Length(1),
      Constraint::Min(6),
      Constraint::Length(1),
   ])
   .split(area);

   *view.hitboxes = DetailHitboxes {
      prev_host:      Rect::default(),
      next_host:      Rect::default(),
      box_toggles:    [
         (DetailBox::Cpu, Rect::default()),
         (DetailBox::Mem, Rect::default()),
         (DetailBox::Net, Rect::default()),
         (DetailBox::Proc, Rect::default()),
      ],
      proc_rows_area: Rect::default(),
      proc_offset:    0,
   };

   render_top_bar(frame, chunks[0], view);
   render_boxes(frame, chunks[1], view);
   render_hint_bar(frame, chunks[2], view);
}

fn render_top_bar(frame: &mut Frame, area: Rect, view: &mut DetailView<'_>) {
   let record = view.record;
   let info = record.metrics.info();
   let snapshot = record.metrics.snapshot();

   let os_arch = info.map_or_else(
      || String::from("?"),
      |host_info| format!("{} {}", host_info.os, host_info.arch),
   );
   let uptime = snapshot
      .and_then(|snap| snap.load.uptime_secs)
      .map_or_else(|| String::from("--"), format_uptime);
   let load = snapshot.map_or_else(
      || String::from("--"),
      |snap| {
         format!(
            "{} {} {}",
            format_load(snap.load.one_hundredths),
            format_load(snap.load.five_hundredths),
            format_load(snap.load.fifteen_hundredths)
         )
      },
   );

   let (dot, dot_style) = theme::status_style(&record.state);
   let mut left_spans = Vec::new();
   let mut cursor_x = area.x;

   if let Some(prev) = view.prev_host {
      let text = format!(" \u{2190} {prev} ");
      let width = u16::try_from(text.chars().count()).unwrap_or(0);
      view.hitboxes.prev_host = Rect {
         x: cursor_x,
         y: area.y,
         width,
         height: 1,
      };
      cursor_x = cursor_x.saturating_add(width);
      left_spans.push(Span::styled(text, theme::foreground(theme::SUBTLE)));
      left_spans.push(Span::styled(
         "\u{2502} ",
         theme::foreground(theme::HIGHLIGHT_MED),
      ));
      cursor_x = cursor_x.saturating_add(2);
   } else {
      left_spans.push(Span::raw(" "));
      cursor_x = cursor_x.saturating_add(1);
   }

   let rtt_part = record.rtt_micros.map_or_else(String::new, |micros| {
      format!("  rtt {}", format_rtt(micros))
   });
   let center_text = format!("  {os_arch}  up {uptime}{rtt_part}  load {load} ");
   let host_len = u16::try_from(view.host_name.chars().count()).unwrap_or(0);
   let center_len = u16::try_from(center_text.chars().count()).unwrap_or(0);
   left_spans.push(Span::styled(dot.to_string(), dot_style));
   left_spans.push(Span::raw(" "));
   left_spans.push(Span::styled(view.host_name, theme::bold(theme::IRIS)));
   left_spans.push(Span::styled(center_text, theme::foreground(theme::SUBTLE)));
   cursor_x = cursor_x
      .saturating_add(2)
      .saturating_add(host_len)
      .saturating_add(center_len);

   if let Some(next) = view.next_host {
      left_spans.push(Span::styled(
         "\u{2502}",
         theme::foreground(theme::HIGHLIGHT_MED),
      ));
      cursor_x = cursor_x.saturating_add(1);
      let text = format!(" {next} \u{2192} ");
      let width = u16::try_from(text.chars().count()).unwrap_or(0);
      view.hitboxes.next_host = Rect {
         x: cursor_x,
         y: area.y,
         width,
         height: 1,
      };
      left_spans.push(Span::styled(text, theme::foreground(theme::SUBTLE)));
   }

   let toggle_width = 29_u16;
   let cols =
      Layout::horizontal([Constraint::Min(10), Constraint::Length(toggle_width)]).split(area);
   frame.render_widget(Paragraph::new(Line::from(left_spans)), cols[0]);
   render_top_toggles(frame, cols[1], view);
}

fn render_top_toggles(frame: &mut Frame, area: Rect, view: &mut DetailView<'_>) {
   let toggles = [
      (DetailBox::Cpu, "1", "CPU"),
      (DetailBox::Mem, "2", "MEM"),
      (DetailBox::Net, "3", "NET"),
      (DetailBox::Proc, "4", "PROC"),
   ];
   let mut right_spans = Vec::with_capacity(toggles.len());
   let mut toggle_x = area.x;
   for (idx, (boxed, key, label)) in toggles.into_iter().enumerate() {
      let shown = view.boxes.is_shown(boxed);
      let pill = format!("[{key}]{label} ");
      let pill_width = u16::try_from(pill.len()).unwrap_or(0);
      view.hitboxes.box_toggles[idx] = (boxed, Rect {
         x:      toggle_x,
         y:      area.y,
         width:  pill_width,
         height: 1,
      });
      toggle_x = toggle_x.saturating_add(pill_width);
      let style = if shown {
         theme::bold(theme::FOAM)
      } else {
         theme::foreground(theme::MUTED)
      };
      right_spans.push(Span::styled(pill, style));
   }
   frame.render_widget(Paragraph::new(Line::from(right_spans)), area);
}

fn render_boxes(frame: &mut Frame, area: Rect, view: &mut DetailView<'_>) {
   let show_cpu = view.boxes.is_shown(DetailBox::Cpu);
   let show_mem = view.boxes.is_shown(DetailBox::Mem);
   let show_net = view.boxes.is_shown(DetailBox::Net);
   let show_proc = view.boxes.is_shown(DetailBox::Proc);
   let has_bottom = show_mem || show_net || show_proc;

   let bottom_area = match (show_cpu, has_bottom) {
      (true, true) => {
         let split =
            Layout::vertical([Constraint::Percentage(36), Constraint::Percentage(64)]).split(area);
         render_cpu_box(frame, split[0], view);
         split[1]
      },
      (true, false) => {
         render_cpu_box(frame, area, view);
         return;
      },
      (false, true) => area,
      (false, false) => return,
   };

   let has_left = show_mem || show_net;
   match (has_left, show_proc) {
      (true, true) => {
         let cols = Layout::horizontal([Constraint::Percentage(42), Constraint::Percentage(58)])
            .split(bottom_area);
         render_mem_net_column(frame, cols[0], view, show_mem, show_net);
         render_proc_box(frame, cols[1], view);
      },
      (true, false) => render_mem_net_column(frame, bottom_area, view, show_mem, show_net),
      (false, true) => render_proc_box(frame, bottom_area, view),
      (false, false) => {},
   }
}

fn render_mem_net_column(
   frame: &mut Frame,
   area: Rect,
   view: &DetailView<'_>,
   show_mem: bool,
   show_net: bool,
) {
   match (show_mem, show_net) {
      (true, true) => {
         let rows =
            Layout::vertical([Constraint::Percentage(52), Constraint::Percentage(48)]).split(area);
         render_mem_box(frame, rows[0], view);
         render_net_box(frame, rows[1], view);
      },
      (true, false) => render_mem_box(frame, area, view),
      (false, true) => render_net_box(frame, area, view),
      (false, false) => {},
   }
}

fn render_cpu_box(frame: &mut Frame, area: Rect, view: &DetailView<'_>) {
   let record = view.record;
   let Some(snapshot) = record.metrics.snapshot() else {
      render_empty_box(frame, area, " cpu ", "waiting for metrics...");
      return;
   };

   let cpu = snapshot.cpu_total;
   let cpu_model = record
      .metrics
      .info()
      .map_or("cpu", |info| info.cpu_model.as_str());
   let mut title_spans = vec![
      Span::styled(" cpu ", theme::bold(theme::IRIS)),
      Span::styled(format!("{cpu_model} "), theme::foreground(theme::SUBTLE)),
      Span::styled(
         format!("{} ", format_tenths(cpu.total_tenths)),
         theme::bold(theme::pct_color(cpu.total_tenths)),
      ),
   ];
   if let Some(milli) = snapshot.cpu_temp_milli {
      title_spans.push(Span::styled(
         format!("{} ", format_temp(milli)),
         theme::bold(theme::temp_color(milli)),
      ));
   }

   let bottom_title = Line::from(vec![
      Span::styled(
         format!(" usr {} ", format_tenths(cpu.user_tenths)),
         theme::foreground(theme::FOAM),
      ),
      Span::styled(
         format!("sys {} ", format_tenths(cpu.system_tenths)),
         theme::foreground(theme::GOLD),
      ),
      Span::styled(
         format!("iow {} ", format_tenths(cpu.iowait_tenths)),
         theme::foreground(theme::ROSE),
      ),
      Span::styled(
         format!("nic {} ", format_tenths(cpu.nice_tenths)),
         theme::foreground(theme::SUBTLE),
      ),
      Span::styled(
         format!("irq {} ", format_tenths(cpu.irq_tenths)),
         theme::foreground(theme::MUTED),
      ),
      Span::styled(
         format!("stl {} ", format_tenths(cpu.steal_tenths)),
         theme::foreground(theme::MUTED),
      ),
   ]);

   let block = Block::bordered()
      .border_type(BorderType::Rounded)
      .border_style(theme::foreground(theme::IRIS))
      .title(Line::from(title_spans))
      .title_bottom(bottom_title);
   let inner = block.inner(area);
   frame.render_widget(block, area);
   if inner.width < 8 || inner.height < 2 {
      return;
   }

   let has_side = !snapshot.cpu_cores_tenths.is_empty() || !snapshot.gpus.is_empty();
   if !has_side || inner.width < 60 {
      render_cpu_graph(frame, inner, record);
      return;
   }

   let side_pct = if inner.width >= 140 { 38 } else { 44 };
   let cols = Layout::horizontal([
      Constraint::Percentage(100 - side_pct),
      Constraint::Length(1),
      Constraint::Percentage(side_pct),
   ])
   .split(inner);

   render_cpu_graph(frame, cols[0], record);
   render_vertical_divider(frame, cols[1]);
   render_cpu_side_panel(frame, cols[2], snapshot);
}

fn render_vertical_divider(frame: &mut Frame, area: Rect) {
   let line = Line::from(Span::styled(
      "\u{2502}",
      theme::foreground(theme::HIGHLIGHT_MED),
   ));
   let lines: Vec<Line> = iter::repeat_n(line, usize::from(area.height)).collect();
   frame.render_widget(Paragraph::new(lines), area);
}

fn render_cpu_graph(frame: &mut Frame, area: Rect, record: &HostRecord) {
   if area.width < 6 || area.height == 0 {
      return;
   }
   let axis_width = 5_u16;
   let cols = Layout::horizontal([Constraint::Length(axis_width), Constraint::Min(2)]).split(area);
   let height = usize::from(area.height);
   let graph_width = usize::from(cols[1].width);

   let mut axis_lines = Vec::with_capacity(height);
   let mid_row = height >> 1_u8;
   for row in 0..height {
      let label = if row == 0 {
         "100% "
      } else if row == height - 1 {
         "  0% "
      } else if height >= 5 && row == mid_row {
         " 50% "
      } else {
         "     "
      };
      axis_lines.push(Line::from(Span::styled(
         label,
         theme::foreground(theme::MUTED),
      )));
   }
   frame.render_widget(Paragraph::new(axis_lines), cols[0]);

   let history: Vec<u64> = record
      .metrics
      .history()
      .cpu_tenths
      .iter()
      .map(u64::from)
      .collect();
   let series = BrailleSeries {
      values:    &history,
      max_value: 1000,
   };
   let rows = render_braille_area(&series, graph_width, height, false);
   let lines: Vec<Line> = rows
      .into_iter()
      .enumerate()
      .map(|(row_idx, row_str)| {
         let color = theme::cpu_graph_color(row_idx, height);
         Line::from(Span::styled(row_str, theme::foreground(color)))
      })
      .collect();
   frame.render_widget(Paragraph::new(lines), cols[1]);
}

fn render_cpu_side_panel(frame: &mut Frame, area: Rect, snapshot: &HostSnapshot) {
   let gpu_rows = if snapshot.gpus.is_empty() {
      0
   } else {
      u16::try_from(snapshot.gpus.len())
         .unwrap_or(4)
         .saturating_add(1)
         .min(area.height.saturating_sub(2))
   };
   let chunks = Layout::vertical([Constraint::Min(1), Constraint::Length(gpu_rows)]).split(area);
   render_cpu_cores(frame, chunks[0], snapshot);
   if gpu_rows > 0 {
      render_gpu_lines(frame, chunks[1], snapshot);
   }
}

#[expect(
   clippy::integer_division,
   clippy::integer_division_remainder_used,
   reason = "computing adaptive multi-column core grid dimensions"
)]
fn render_cpu_cores(frame: &mut Frame, area: Rect, snapshot: &HostSnapshot) {
   let cores = &snapshot.cpu_cores_tenths;
   if cores.is_empty() || area.width < 10 || area.height == 0 {
      return;
   }
   let core_count = cores.len();
   let avail_width = usize::from(area.width);
   let avail_rows = usize::from(area.height);
   let mut lines = Vec::new();

   if core_count <= 48 && avail_width >= 26 {
      let columns = if core_count <= 16 {
         2
      } else if avail_width >= 60 {
         4
      } else {
         2
      };
      let cell_width = avail_width / columns;
      let bar_width = cell_width.saturating_sub(10).min(10);
      for (row_idx, chunk) in cores.chunks(columns).enumerate() {
         if lines.len() >= avail_rows {
            break;
         }
         let mut spans = Vec::new();
         for (col_idx, tenths) in chunk.iter().enumerate() {
            let core_idx = row_idx * columns + col_idx;
            let color = theme::pct_color(*tenths);
            spans.push(Span::styled(
               format!("C{core_idx:02} "),
               theme::foreground(theme::MUTED),
            ));
            if bar_width >= 2 {
               let (filled, empty) = meter_bar_spans(*tenths, bar_width);
               spans.push(filled);
               spans.push(empty);
               spans.push(Span::raw(" "));
            }
            spans.push(Span::styled(
               format_tenths_whole(*tenths),
               theme::foreground(color),
            ));
            if col_idx + 1 < chunk.len() {
               spans.push(Span::raw(" "));
            }
         }
         lines.push(Line::from(spans));
      }
   } else {
      let max_tenths = cores.iter().copied().max().unwrap_or(0);
      let avg_tenths = average_u16(cores);
      lines.push(Line::from(vec![
         Span::styled(
            format!("{core_count} cores  "),
            theme::foreground(theme::SUBTLE),
         ),
         Span::styled(
            format!("avg {}  ", format_tenths(avg_tenths)),
            theme::foreground(theme::pct_color(avg_tenths)),
         ),
         Span::styled(
            format!("max {}", format_tenths(max_tenths)),
            theme::foreground(theme::pct_color(max_tenths)),
         ),
      ]));
      let per_row = avail_width.clamp(16, 64);
      for chunk in cores.chunks(per_row) {
         if lines.len() >= avail_rows {
            break;
         }
         let spans: Vec<Span> = chunk
            .iter()
            .map(|tenths| {
               Span::styled(
                  spark_char(*tenths).to_string(),
                  theme::foreground(theme::pct_color(*tenths)),
               )
            })
            .collect();
         lines.push(Line::from(spans));
      }
   }
   frame.render_widget(Paragraph::new(lines), area);
}

fn render_gpu_lines(frame: &mut Frame, area: Rect, snapshot: &HostSnapshot) {
   let mut lines = Vec::with_capacity(snapshot.gpus.len() + 1);
   lines.push(section_divider("gpus", usize::from(area.width)));
   for gpu in &snapshot.gpus {
      lines.push(gpu_line(gpu));
   }
   frame.render_widget(Paragraph::new(lines), area);
}

fn gpu_line(gpu: &RawGpu) -> Line<'static> {
   let index = gpu.index;
   match gpu.power_state {
      GpuPowerState::Suspended => {
         Line::from(vec![
            Span::styled(format!("GPU{index} "), theme::dimmed(theme::MUTED)),
            Span::styled(
               format!("{} {}  suspended (D3)", gpu.vendor, gpu.name),
               theme::dimmed(theme::MUTED),
            ),
         ])
      },
      GpuPowerState::Active => {
         let busy = gpu.busy_tenths.unwrap_or(0);
         let (filled, empty) = meter_bar_spans(busy, 8);
         let vram = match (gpu.vram_used_bytes, gpu.vram_total_bytes) {
            (Some(used), Some(total)) => {
               format!("{}/{}", format_bytes_short(used), format_bytes_short(total))
            },
            _ => String::from("--"),
         };
         let mut spans = vec![
            Span::styled(format!("GPU{index} "), theme::bold(theme::IRIS)),
            Span::styled(format!("{} ", gpu.name), theme::foreground(theme::TEXT)),
            filled,
            empty,
            Span::styled(
               format!(" {:>5}", format_tenths(busy)),
               theme::foreground(theme::pct_color(busy)),
            ),
            Span::styled(format!("  {vram}"), theme::foreground(theme::SUBTLE)),
         ];
         if let Some(milli) = gpu.temp_milli {
            spans.push(Span::styled(
               format!("  {}", format_temp(milli)),
               theme::foreground(theme::temp_color(milli)),
            ));
         }
         if let Some(milliwatts) = gpu.power_milliwatts {
            spans.push(Span::styled(
               format!("  {}", format_watts(milliwatts)),
               theme::foreground(theme::GOLD),
            ));
         }
         Line::from(spans)
      },
   }
}

fn section_divider(label: &str, width: usize) -> Line<'static> {
   let prefix = format!("\u{2500} {label} ");
   let remaining = width.saturating_sub(prefix.chars().count());
   let trail = "\u{2500}".repeat(remaining);
   Line::from(vec![
      Span::styled("\u{2500} ", theme::foreground(theme::HIGHLIGHT_MED)),
      Span::styled(label.to_owned(), theme::foreground(theme::MUTED)),
      Span::styled(format!(" {trail}"), theme::foreground(theme::HIGHLIGHT_MED)),
   ])
}

fn truncate_mount_label(path: &str, max_chars: usize) -> String {
   if path.chars().count() <= max_chars {
      return path.to_owned();
   }
   let keep = max_chars.saturating_sub(2);
   let mut tail: Vec<char> = path.chars().rev().take(keep).collect();
   tail.reverse();
   let suffix: String = tail.into_iter().collect();
   format!("..{suffix}")
}

fn render_mem_box(frame: &mut Frame, area: Rect, view: &DetailView<'_>) {
   let Some(snapshot) = view.record.metrics.snapshot() else {
      render_empty_box(frame, area, " mem & disk ", "waiting for metrics...");
      return;
   };
   let mem = &snapshot.mem;
   let title = Line::from(vec![
      Span::styled(" mem & disk ", theme::bold(theme::PINE)),
      Span::styled(
         format!(
            "{}/{} ",
            format_bytes(mem.used_bytes),
            format_bytes(mem.total_bytes),
         ),
         theme::foreground(theme::TEXT),
      ),
      Span::styled(
         format!("{} ", format_tenths(mem.used_tenths)),
         theme::bold(theme::pct_color(mem.used_tenths)),
      ),
   ]);
   let block = Block::bordered()
      .border_type(BorderType::Rounded)
      .border_style(theme::foreground(theme::PINE))
      .title(title);
   let inner = block.inner(area);
   frame.render_widget(block, area);
   if inner.width < 12 || inner.height == 0 {
      return;
   }

   let width = usize::from(inner.width);
   let mut lines = build_mem_lines(snapshot, width);
   append_mount_lines(&mut lines, snapshot, width);
   append_disk_lines(&mut lines, snapshot, width);
   frame.render_widget(Paragraph::new(lines), inner);
}

fn build_mem_lines(snapshot: &HostSnapshot, width: usize) -> Vec<Line<'static>> {
   let mem = &snapshot.mem;
   let bar_width = width.saturating_sub(13).max(6);
   let mut lines = Vec::new();
   let (ram_filled, ram_empty) = meter_bar_spans(mem.used_tenths, bar_width);
   lines.push(Line::from(vec![
      Span::styled("RAM  ", theme::bold(theme::PINE)),
      ram_filled,
      ram_empty,
      Span::styled(
         format!(" {:>6}", format_tenths(mem.used_tenths)),
         theme::foreground(theme::pct_color(mem.used_tenths)),
      ),
   ]));
   lines.push(Line::from(vec![
      Span::styled("Used ", theme::foreground(theme::LOVE)),
      Span::styled(
         format_bytes_short(mem.used_bytes),
         theme::foreground(theme::TEXT),
      ),
      Span::styled("  Avail ", theme::foreground(theme::FOAM)),
      Span::styled(
         format_bytes_short(mem.available_bytes),
         theme::foreground(theme::TEXT),
      ),
      Span::styled("  Cache ", theme::foreground(theme::IRIS)),
      Span::styled(
         format_bytes_short(mem.cached_bytes),
         theme::foreground(theme::TEXT),
      ),
      Span::styled("  Buf ", theme::foreground(theme::GOLD)),
      Span::styled(
         format_bytes_short(mem.buffers_bytes),
         theme::foreground(theme::TEXT),
      ),
   ]));
   if mem.swap_total_bytes > 0 {
      let swap_tenths = ratio_tenths(mem.swap_used_bytes, mem.swap_total_bytes);
      let (swap_filled, swap_empty) = meter_bar_spans(swap_tenths, bar_width);
      lines.push(Line::from(vec![
         Span::styled("SWAP ", theme::bold(theme::PINE)),
         swap_filled,
         swap_empty,
         Span::styled(
            format!(" {:>6}", format_tenths(swap_tenths)),
            theme::foreground(theme::pct_color(swap_tenths)),
         ),
      ]));
      lines.push(Line::from(Span::styled(
         format!(
            "     {}/{}",
            format_bytes(mem.swap_used_bytes),
            format_bytes(mem.swap_total_bytes),
         ),
         theme::foreground(theme::SUBTLE),
      )));
   }
   lines
}

fn append_mount_lines(lines: &mut Vec<Line<'static>>, snapshot: &HostSnapshot, width: usize) {
   if snapshot.mounts.is_empty() {
      return;
   }
   lines.push(section_divider("mounts", width));
   let bar_width = if width >= 54 { 10 } else { 6 };
   for mount in snapshot.mounts.iter().take(6) {
      let pct = ratio_tenths(mount.used_bytes, mount.total_bytes);
      let (filled, empty) = meter_bar_spans(pct, bar_width);
      let label = truncate_mount_label(&mount.mount_point, 14);
      lines.push(Line::from(vec![
         Span::styled(format!("{label:<14} "), theme::foreground(theme::TEXT)),
         filled,
         empty,
         Span::styled(
            format!(" {:>5}", format_tenths(pct)),
            theme::foreground(theme::pct_color(pct)),
         ),
         Span::styled(
            format!(
               "  {}/{}",
               format_bytes_short(mount.used_bytes),
               format_bytes_short(mount.total_bytes),
            ),
            theme::foreground(theme::SUBTLE),
         ),
      ]));
   }
}

fn append_disk_lines(lines: &mut Vec<Line<'static>>, snapshot: &HostSnapshot, width: usize) {
   if snapshot.disks.is_empty() {
      return;
   }
   lines.push(section_divider("disk io", width));
   for disk in snapshot.disks.iter().take(6) {
      lines.push(Line::from(vec![
         Span::styled(
            format!("{:<10} ", disk.name),
            theme::foreground(theme::TEXT),
         ),
         Span::styled(
            format!("R {:<8}", format_rate(disk.read_bytes_per_sec)),
            theme::foreground(theme::FOAM),
         ),
         Span::styled(
            format!(" W {:<8}", format_rate(disk.write_bytes_per_sec)),
            theme::foreground(theme::GOLD),
         ),
         Span::styled(
            format!(" {:>5}", format_tenths(disk.busy_tenths)),
            theme::foreground(theme::pct_color(disk.busy_tenths)),
         ),
      ]));
   }
}

fn render_net_box(frame: &mut Frame, area: Rect, view: &DetailView<'_>) {
   let record = view.record;
   let Some(snapshot) = record.metrics.snapshot() else {
      render_empty_box(frame, area, " network ", "waiting for metrics...");
      return;
   };

   let title = Line::from(vec![
      Span::styled(" network ", theme::bold(theme::FOAM)),
      Span::styled(
         format!("\u{2193}{} ", format_rate(snapshot.net_total_rx_bps)),
         theme::foreground(theme::FOAM),
      ),
      Span::styled(
         format!("\u{2191}{} ", format_rate(snapshot.net_total_tx_bps)),
         theme::foreground(theme::ROSE),
      ),
   ]);
   let block = Block::bordered()
      .border_type(BorderType::Rounded)
      .border_style(theme::foreground(theme::FOAM))
      .title(title);
   let inner = block.inner(area);
   frame.render_widget(block, area);
   if inner.width < 10 || inner.height < 3 {
      return;
   }

   let iface_rows = u16::try_from(snapshot.net.len())
      .unwrap_or(5)
      .min(5)
      .saturating_add(1)
      .min(inner.height.saturating_sub(3));
   let chunks = Layout::vertical([Constraint::Min(3), Constraint::Length(iface_rows)]).split(inner);

   render_net_mirrored_graph(frame, chunks[0], record);
   if iface_rows > 0 {
      render_net_interfaces(frame, chunks[1], snapshot);
   }
}

fn render_net_mirrored_graph(frame: &mut Frame, area: Rect, record: &HostRecord) {
   if area.height < 3 || area.width < 6 {
      return;
   }
   let top_h = area.height.saturating_sub(1) >> 1_u8;
   let bot_h = area.height.saturating_sub(1).saturating_sub(top_h);
   let parts = Layout::vertical([
      Constraint::Length(top_h),
      Constraint::Length(1),
      Constraint::Length(bot_h),
   ])
   .split(area);

   let rx_history: Vec<u64> = record.metrics.history().net_rx_bps.iter().collect();
   let tx_history: Vec<u64> = record.metrics.history().net_tx_bps.iter().collect();
   let max_rx = rx_history.iter().copied().max().unwrap_or(1024).max(1024);
   let max_tx = tx_history.iter().copied().max().unwrap_or(1024).max(1024);
   let width = usize::from(area.width);

   let rx_series = BrailleSeries {
      values:    &rx_history,
      max_value: max_rx,
   };
   let rx_rows = render_braille_area(&rx_series, width, usize::from(top_h), false);
   let rx_lines: Vec<Line> = rx_rows
      .into_iter()
      .enumerate()
      .map(|(row_idx, row_str)| {
         let color = theme::net_rx_color(row_idx, usize::from(top_h));
         Line::from(Span::styled(row_str, theme::foreground(color)))
      })
      .collect();
   frame.render_widget(Paragraph::new(rx_lines), parts[0]);

   let scale_label = format!(
      "\u{2193}peak {}  \u{2191}peak {}",
      format_rate(max_rx),
      format_rate(max_tx),
   );
   frame.render_widget(
      Paragraph::new(section_divider(&scale_label, width)),
      parts[1],
   );

   let tx_series = BrailleSeries {
      values:    &tx_history,
      max_value: max_tx,
   };
   let tx_rows = render_braille_area(&tx_series, width, usize::from(bot_h), true);
   let tx_lines: Vec<Line> = tx_rows
      .into_iter()
      .enumerate()
      .map(|(row_idx, row_str)| {
         let color = theme::net_tx_color(row_idx, usize::from(bot_h));
         Line::from(Span::styled(row_str, theme::foreground(color)))
      })
      .collect();
   frame.render_widget(Paragraph::new(tx_lines), parts[2]);
}

fn render_net_interfaces(frame: &mut Frame, area: Rect, snapshot: &HostSnapshot) {
   let mut lines = Vec::with_capacity(snapshot.net.len() + 1);
   lines.push(section_divider("interfaces", usize::from(area.width)));
   for iface in snapshot
      .net
      .iter()
      .take(usize::from(area.height.saturating_sub(1)))
   {
      lines.push(Line::from(vec![
         Span::styled(
            format!("{:<13} ", iface.name),
            theme::foreground(theme::TEXT),
         ),
         Span::styled(
            format!("\u{2193}{:<9}", format_rate(iface.rx_bytes_per_sec)),
            theme::foreground(theme::FOAM),
         ),
         Span::styled(
            format!(" \u{2191}{:<9}", format_rate(iface.tx_bytes_per_sec)),
            theme::foreground(theme::ROSE),
         ),
         Span::styled(
            format!(
               "  \u{2193}{} \u{2191}{}",
               format_bytes_short(iface.rx_total_bytes),
               format_bytes_short(iface.tx_total_bytes),
            ),
            theme::foreground(theme::MUTED),
         ),
      ]));
   }
   frame.render_widget(Paragraph::new(lines), area);
}

fn render_proc_box(frame: &mut Frame, area: Rect, view: &mut DetailView<'_>) {
   let Some(snapshot) = view.record.metrics.snapshot() else {
      render_empty_box(frame, area, " processes ", "waiting for metrics...");
      return;
   };

   let arrow = if view.proc_reversed {
      "\u{25b2}"
   } else {
      "\u{25bc}"
   };
   let tree_tag = if view.proc_tree_mode { "tree" } else { "flat" };
   let mut title_right_spans = vec![Span::styled(
      format!(
         " sort:{} {arrow}  [{tree_tag}] ",
         view.proc_sort_key.label()
      ),
      theme::foreground(theme::SUBTLE),
   )];
   if view.proc_filter_active || !view.proc_filter.is_empty() {
      title_right_spans.push(Span::styled(
         format!("[/{}] ", view.proc_filter),
         theme::foreground(theme::GOLD),
      ));
   }

   let block = Block::bordered()
      .border_type(BorderType::Rounded)
      .border_style(theme::foreground(theme::GOLD))
      .title(Line::from(vec![
         Span::styled(" processes ", theme::bold(theme::GOLD)),
         Span::styled(
            format!("({}) ", snapshot.procs.len()),
            theme::foreground(theme::SUBTLE),
         ),
      ]))
      .title_top(Line::from(title_right_spans).alignment(Alignment::Right));

   let inner = block.inner(area);
   frame.render_widget(block, area);
   if inner.width < 10 || inner.height < 2 {
      return;
   }

   let inspected = view
      .inspected_pid
      .and_then(|pid| snapshot.procs.iter().find(|proc| proc.pid == pid));
   let inspector_height = if inspected.is_some() { 4_u16 } else { 0_u16 };
   let parts =
      Layout::vertical([Constraint::Length(inspector_height), Constraint::Min(2)]).split(inner);

   if let Some(proc_info) = inspected {
      render_proc_inspector(frame, parts[0], proc_info, view.cwd_cache);
   }

   let table_area = parts[1];
   view.hitboxes.proc_rows_area = Rect {
      x:      table_area.x,
      y:      table_area.y.saturating_add(1),
      width:  table_area.width,
      height: table_area.height.saturating_sub(1),
   };

   let table_header = Row::new([
      Cell::from(Line::from("PID").alignment(Alignment::Right)),
      Cell::from("USER"),
      Cell::from(Line::from("THR").alignment(Alignment::Right)),
      Cell::from(Line::from("CPU%").alignment(Alignment::Right)),
      Cell::from(Line::from("MEM").alignment(Alignment::Right)),
      Cell::from(Line::from("TIME").alignment(Alignment::Right)),
      Cell::from("COMMAND"),
   ])
   .style(theme::foreground(theme::MUTED).add_modifier(Modifier::BOLD));

   let mut rows = Vec::with_capacity(view.proc_rows.len());
   for proc_row in view.proc_rows {
      let Some(raw_proc) = snapshot.procs.get(proc_row.proc_index) else {
         continue;
      };
      rows.push(proc_table_row(raw_proc, proc_row));
   }

   let table = Table::new(rows, [
      Constraint::Length(7),
      Constraint::Length(10),
      Constraint::Length(4),
      Constraint::Length(7),
      Constraint::Length(8),
      Constraint::Length(10),
      Constraint::Min(14),
   ])
   .header(table_header)
   .row_highlight_style(theme::selected_row())
   .column_spacing(1);
   frame.render_stateful_widget(table, table_area, view.proc_table_state);
   view.hitboxes.proc_offset = view.proc_table_state.offset();
}

fn render_proc_inspector(
   frame: &mut Frame,
   area: Rect,
   proc_info: &RawProc,
   cwd_cache: Option<&(u32, Option<String>)>,
) {
   let cwd = match cwd_cache {
      Some(&(cached_pid, ref cached_cwd)) if cached_pid == proc_info.pid => {
         cached_cwd
            .as_ref()
            .map_or_else(|| String::from("(unavailable)"), Clone::clone)
      },
      _ => String::from("loading..."),
   };
   let lines = vec![
      Line::from(vec![
         Span::styled("PID ", theme::foreground(theme::MUTED)),
         Span::styled(format!("{} ", proc_info.pid), theme::bold(theme::GOLD)),
         Span::styled("PPID ", theme::foreground(theme::MUTED)),
         Span::styled(
            format!("{} ", proc_info.ppid),
            theme::foreground(theme::TEXT),
         ),
         Span::styled("USER ", theme::foreground(theme::MUTED)),
         Span::styled(
            format!("{} ", proc_info.user),
            theme::foreground(theme::FOAM),
         ),
         Span::styled("STATE ", theme::foreground(theme::MUTED)),
         Span::styled(
            format!("{} ", proc_info.state),
            theme::foreground(theme::TEXT),
         ),
         Span::styled("THR ", theme::foreground(theme::MUTED)),
         Span::styled(
            format!("{} ", proc_info.threads),
            theme::foreground(theme::TEXT),
         ),
         Span::styled("RSS ", theme::foreground(theme::MUTED)),
         Span::styled(
            format!("{} ", format_bytes(proc_info.rss_bytes)),
            theme::foreground(theme::IRIS),
         ),
         Span::styled("VSZ ", theme::foreground(theme::MUTED)),
         Span::styled(
            format_bytes(proc_info.vsz_bytes),
            theme::foreground(theme::SUBTLE),
         ),
      ]),
      Line::from(vec![
         Span::styled("CWD ", theme::bold(theme::FOAM)),
         Span::styled(cwd, theme::foreground(theme::TEXT)),
      ]),
      Line::from(vec![
         Span::styled("CMD ", theme::bold(theme::IRIS)),
         Span::styled(proc_info.cmd.clone(), theme::foreground(theme::SUBTLE)),
      ]),
      section_divider("", usize::from(area.width)),
   ];
   frame.render_widget(Paragraph::new(lines), area);
}

fn proc_table_row(raw_proc: &RawProc, proc_row: &ProcRow) -> Row<'static> {
   let command = if proc_row.prefix.is_empty() {
      raw_proc.comm.clone()
   } else {
      format!("{}{}", proc_row.prefix, raw_proc.comm)
   };
   let cpu_tenths_clamped = u16::try_from(raw_proc.cpu_tenths.min(1000)).unwrap_or(1000);
   let cpu_color = if raw_proc.cpu_tenths > 0 {
      theme::pct_color(cpu_tenths_clamped)
   } else {
      theme::SUBTLE
   };
   let row_style = if raw_proc.cpu_tenths >= 100 {
      theme::foreground(theme::TEXT)
   } else {
      Style::new()
   };
   Row::new([
      Cell::from(
         Line::from(Span::styled(
            raw_proc.pid.to_string(),
            theme::foreground(theme::SUBTLE),
         ))
         .alignment(Alignment::Right),
      ),
      Cell::from(Span::styled(
         raw_proc.user.clone(),
         theme::foreground(theme::SUBTLE),
      )),
      Cell::from(
         Line::from(Span::styled(
            raw_proc.threads.to_string(),
            theme::foreground(theme::MUTED),
         ))
         .alignment(Alignment::Right),
      ),
      Cell::from(
         Line::from(Span::styled(
            format_tenths_u32(raw_proc.cpu_tenths),
            theme::foreground(cpu_color),
         ))
         .alignment(Alignment::Right),
      ),
      Cell::from(
         Line::from(Span::styled(
            format_bytes_short(raw_proc.rss_bytes),
            theme::foreground(theme::IRIS),
         ))
         .alignment(Alignment::Right),
      ),
      Cell::from(
         Line::from(Span::styled(
            raw_proc.elapsed.clone(),
            theme::foreground(theme::MUTED),
         ))
         .alignment(Alignment::Right),
      ),
      Cell::from(Span::styled(command, theme::foreground(theme::TEXT))),
   ])
   .style(row_style)
}

fn render_hint_bar(frame: &mut Frame, area: Rect, view: &DetailView<'_>) {
   if let Some(toast) = view.toast {
      let line = Line::from(vec![
         Span::styled(" ! ", theme::bold(theme::GOLD)),
         Span::styled(toast, theme::foreground(theme::TEXT)),
      ]);
      frame.render_widget(Paragraph::new(line), area);
      return;
   }
   let hint = if view.proc_filter_active {
      " type to filter  Enter apply  Esc cancel "
   } else {
      " Esc back  [/] host  1-4 boxes  j/k scroll  s/S sort  t tree  / filter  Enter/click \
       inspect  r reconnect  ? help  q quit "
   };
   frame.render_widget(
      Paragraph::new(hint).style(theme::foreground(theme::MUTED)),
      area,
   );
}

fn render_empty_box(frame: &mut Frame, area: Rect, title: &str, message: &str) {
   let block = Block::bordered()
      .border_type(BorderType::Rounded)
      .border_style(theme::foreground(theme::HIGHLIGHT_MED))
      .title(title);
   let paragraph = Paragraph::new(message)
      .style(theme::foreground(theme::MUTED))
      .block(block);
   frame.render_widget(paragraph, area);
}
