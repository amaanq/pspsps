use ratatui::{
   Frame,
   layout::{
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
         format_load,
         format_rate,
         format_temp,
         format_tenths,
         format_tenths_u32,
         format_uptime,
         format_watts,
         meter_bar,
         ratio_tenths,
         render_braille_graph,
         render_braille_graph_dual,
         spark_char,
      },
      theme,
   },
};

/// Immutable inputs needed to draw the single-host detail view.
pub struct DetailView<'view> {
   pub record:             &'view HostRecord,
   pub host_name:          &'view str,
   pub prev_host:          &'view str,
   pub next_host:          &'view str,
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
}

/// Draws the btop-style single-host detail view with dynamic box layout.
pub fn render_detail(frame: &mut Frame, area: Rect, view: &mut DetailView<'_>) {
   let chunks = Layout::vertical([
      Constraint::Length(3),
      Constraint::Min(3),
      Constraint::Length(1),
   ])
   .split(area);

   render_top_bar(frame, chunks[0], view);
   render_boxes(frame, chunks[1], view);
   render_hint_bar(frame, chunks[2], view);
}

fn render_top_bar(frame: &mut Frame, area: Rect, view: &DetailView<'_>) {
   let record = view.record;
   let info = record.metrics.info();
   let snapshot = record.metrics.snapshot();

   let os_arch = info.map_or_else(
      || String::from("unknown"),
      |host_info| format!("{} \u{2022} {}", host_info.os, host_info.arch),
   );
   let cpu_model = info.map_or_else(
      || String::from("unknown cpu"),
      |host_info| host_info.cpu_model.clone(),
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
   let mut spans = vec![
      Span::styled("\u{2190} ", theme::foreground(theme::MUTED)),
      Span::styled(view.prev_host, theme::foreground(theme::SUBTLE)),
      Span::styled("  ", theme::foreground(theme::MUTED)),
      Span::styled(dot.to_string(), dot_style),
      Span::styled(" ", theme::foreground(theme::MUTED)),
      Span::styled(
         view.host_name,
         theme::foreground(theme::IRIS).add_modifier(Modifier::BOLD),
      ),
      Span::styled(
         format!("  {os_arch} \u{2022} {cpu_model} \u{2022} up {uptime} \u{2022} load {load}"),
         theme::foreground(theme::SUBTLE),
      ),
      Span::styled("  ", theme::foreground(theme::MUTED)),
      Span::styled(view.next_host, theme::foreground(theme::SUBTLE)),
      Span::styled(" \u{2192}", theme::foreground(theme::MUTED)),
   ];

   let toggles = [
      (DetailBox::Cpu, "1", "CPU"),
      (DetailBox::Mem, "2", "MEM"),
      (DetailBox::Net, "3", "NET"),
      (DetailBox::Proc, "4", "PROC"),
   ];
   for (boxed, key, label) in toggles {
      let shown = view.boxes.is_shown(boxed);
      let style = if shown {
         theme::foreground(theme::FOAM)
      } else {
         theme::foreground(theme::MUTED)
      };
      spans.push(Span::styled(format!(" [{key}]{label}"), style));
   }

   let block = Block::bordered()
      .border_type(BorderType::Rounded)
      .border_style(theme::foreground(theme::IRIS));
   frame.render_widget(Paragraph::new(Line::from(spans)).block(block), area);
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
            Layout::vertical([Constraint::Percentage(38), Constraint::Percentage(62)]).split(area);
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
            Layout::vertical([Constraint::Percentage(55), Constraint::Percentage(45)]).split(area);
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
      render_empty_box(frame, area, " CPU ", "waiting for metrics...");
      return;
   };

   let block = Block::bordered()
      .border_type(BorderType::Rounded)
      .border_style(theme::foreground(theme::IRIS))
      .title(" cpu ");
   let inner = block.inner(area);
   frame.render_widget(block, area);
   if inner.is_empty() {
      return;
   }

   let max_section_height = third_height(inner.height);
   let gpu_count = u16::try_from(snapshot.gpus.len()).unwrap_or(u16::MAX);
   let gpu_height = if gpu_count > 0 {
      gpu_count.saturating_add(2).min(max_section_height).max(3)
   } else {
      0
   };
   let core_count = u16::try_from(snapshot.cpu_cores_tenths.len()).unwrap_or(u16::MAX);
   let core_height = if core_count > 0 {
      let rows = if core_count <= 16 {
         core_count
      } else if core_count <= 64 {
         core_count.div_ceil(8)
      } else {
         core_count.div_ceil(32).saturating_add(1)
      };
      rows.saturating_add(2).min(max_section_height).max(3)
   } else {
      0
   };
   let breakdown_height = 1;
   let graph_height = inner
      .height
      .saturating_sub(gpu_height + core_height + breakdown_height)
      .max(3);

   let chunks = Layout::vertical([
      Constraint::Length(graph_height),
      Constraint::Length(core_height),
      Constraint::Length(gpu_height),
      Constraint::Length(breakdown_height),
   ])
   .split(inner);

   render_cpu_graph(frame, chunks[0], record, snapshot);
   if core_height > 0 {
      render_cpu_cores(frame, chunks[1], snapshot);
   }
   if gpu_height > 0 {
      render_gpu_strip(frame, chunks[2], snapshot);
   }
   render_cpu_breakdown(frame, chunks[3], snapshot);
}

fn render_cpu_graph(frame: &mut Frame, area: Rect, record: &HostRecord, snapshot: &HostSnapshot) {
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
   let width = area.width.saturating_sub(2) as usize;
   let height = area.height.saturating_sub(2) as usize;
   let rows = render_braille_graph(&series, width, height);
   let lines: Vec<Line> = rows
      .into_iter()
      .map(|row| Line::from(Span::styled(row, theme::foreground(theme::IRIS))))
      .collect();
   let current = format_tenths(snapshot.cpu_total.total_tenths);
   let block = Block::bordered()
      .border_type(BorderType::Plain)
      .border_style(theme::foreground(theme::HIGHLIGHT_MED))
      .title(format!(" history {current} "));
   frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn render_cpu_cores(frame: &mut Frame, area: Rect, snapshot: &HostSnapshot) {
   let cores = &snapshot.cpu_cores_tenths;
   if cores.is_empty() {
      return;
   }
   let core_count = cores.len();
   let mut lines = Vec::new();

   if core_count <= 16 {
      for (index, tenths) in cores.iter().enumerate() {
         let bar = meter_bar(*tenths, 8);
         let color = theme::pct_color(*tenths);
         lines.push(Line::from(vec![
            Span::styled(format!("C{index:02} "), theme::foreground(theme::MUTED)),
            Span::styled(bar, theme::foreground(color)),
            Span::styled(" ", theme::foreground(theme::MUTED)),
            Span::styled(format_tenths(*tenths), theme::foreground(color)),
         ]));
      }
   } else if core_count <= 64 {
      for (row_index, chunk) in cores.chunks(8).enumerate() {
         let mut spans = Vec::new();
         for (offset, tenths) in chunk.iter().enumerate() {
            let core_index = row_index * 8 + offset;
            spans.push(Span::styled(
               format!("{core_index:02} "),
               theme::foreground(theme::MUTED),
            ));
            spans.push(Span::styled(
               format_tenths(*tenths),
               theme::foreground(theme::pct_color(*tenths)),
            ));
            spans.push(Span::styled("  ", theme::foreground(theme::MUTED)));
         }
         lines.push(Line::from(spans));
      }
   } else {
      let max_tenths = cores.iter().copied().max().unwrap_or(0);
      let avg_tenths = average_u16(cores);
      lines.push(Line::from(vec![Span::styled(
         format!(
            "{} cores  max {}  avg {}",
            core_count,
            format_tenths(max_tenths),
            format_tenths(avg_tenths)
         ),
         theme::foreground(theme::SUBTLE),
      )]));
      for chunk in cores.chunks(32) {
         let mut spans = Vec::new();
         for tenths in chunk {
            spans.push(Span::styled(
               spark_char(*tenths).to_string(),
               theme::foreground(theme::pct_color(*tenths)),
            ));
         }
         lines.push(Line::from(spans));
      }
   }

   let block = Block::bordered()
      .border_type(BorderType::Plain)
      .border_style(theme::foreground(theme::HIGHLIGHT_MED))
      .title(format!(" cores ({core_count}) "));
   frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn render_gpu_strip(frame: &mut Frame, area: Rect, snapshot: &HostSnapshot) {
   let lines: Vec<Line> = snapshot.gpus.iter().map(gpu_line).collect();
   let block = Block::bordered()
      .border_type(BorderType::Plain)
      .border_style(theme::foreground(theme::HIGHLIGHT_MED))
      .title(" gpus ");
   frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn gpu_line(gpu: &RawGpu) -> Line<'static> {
   let index = gpu.index;
   match gpu.power_state {
      GpuPowerState::Suspended => {
         Line::from(vec![
            Span::styled(format!("GPU{index} "), theme::dimmed(theme::MUTED)),
            Span::styled(
               format!("{} suspended (D3)", gpu.name),
               theme::dimmed(theme::MUTED),
            ),
         ])
      },
      GpuPowerState::Active => {
         let busy = gpu.busy_tenths.unwrap_or(0);
         let bar = meter_bar(busy, 10);
         let vram = match (gpu.vram_used_bytes, gpu.vram_total_bytes) {
            (Some(used), Some(total)) => {
               format!("VRAM {}/{}", format_bytes(used), format_bytes(total))
            },
            _ => String::from("VRAM --"),
         };
         let temp = gpu
            .temp_milli
            .map_or_else(|| String::from("--"), format_temp);
         let watts = gpu
            .power_milliwatts
            .map_or_else(|| String::from("--"), format_watts);
         Line::from(vec![
            Span::styled(format!("GPU{index} "), theme::foreground(theme::IRIS)),
            Span::styled(format!("{} ", gpu.name), theme::foreground(theme::TEXT)),
            Span::styled(bar, theme::foreground(theme::pct_color(busy))),
            Span::styled(" ", theme::foreground(theme::MUTED)),
            Span::styled(
               format_tenths(busy),
               theme::foreground(theme::pct_color(busy)),
            ),
            Span::styled(
               format!("  {vram}  {temp}  {watts}"),
               theme::foreground(theme::SUBTLE),
            ),
         ])
      },
   }
}

fn render_cpu_breakdown(frame: &mut Frame, area: Rect, snapshot: &HostSnapshot) {
   let cpu = snapshot.cpu_total;
   let (temp_text, temp_color) = snapshot.cpu_temp_milli.map_or_else(
      || (String::from("--"), theme::MUTED),
      |milli| (format_temp(milli), theme::temp_color(milli)),
   );
   let line = Line::from(vec![
      Span::styled(
         format!(
            "tot {}  usr {}  sys {}  iow {}  nic {}  irq {}  stl {}  temp ",
            format_tenths(cpu.total_tenths),
            format_tenths(cpu.user_tenths),
            format_tenths(cpu.system_tenths),
            format_tenths(cpu.iowait_tenths),
            format_tenths(cpu.nice_tenths),
            format_tenths(cpu.irq_tenths),
            format_tenths(cpu.steal_tenths),
         ),
         theme::foreground(theme::SUBTLE),
      ),
      Span::styled(temp_text, theme::foreground(temp_color)),
   ]);
   frame.render_widget(Paragraph::new(line), area);
}

#[expect(
   clippy::integer_division,
   clippy::integer_division_remainder_used,
   reason = "splitting terminal height into thirds"
)]
const fn third_height(height: u16) -> u16 {
   height / 3
}

fn render_mem_box(frame: &mut Frame, area: Rect, view: &DetailView<'_>) {
   let record = view.record;
   let Some(snapshot) = record.metrics.snapshot() else {
      render_empty_box(frame, area, " MEM & DISK ", "waiting for metrics...");
      return;
   };
   let mut lines = build_mem_lines(snapshot);
   append_mount_lines(&mut lines, snapshot);
   append_disk_lines(&mut lines, snapshot);

   let block = Block::bordered()
      .border_type(BorderType::Rounded)
      .border_style(theme::foreground(theme::PINE))
      .title(" mem & disk ");
   frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn build_mem_lines(snapshot: &HostSnapshot) -> Vec<Line<'static>> {
   let mem = &snapshot.mem;
   let mut lines = Vec::new();
   let ram_bar = meter_bar(mem.used_tenths, 28);
   lines.push(Line::from(vec![
      Span::styled("RAM ", theme::foreground(theme::PINE)),
      Span::styled(
         ram_bar,
         theme::foreground(theme::pct_color(mem.used_tenths)),
      ),
      Span::styled(" ", theme::foreground(theme::MUTED)),
      Span::styled(
         format_tenths(mem.used_tenths),
         theme::foreground(theme::pct_color(mem.used_tenths)),
      ),
   ]));
   lines.push(Line::from(vec![
      Span::styled("  Used ", theme::foreground(theme::LOVE)),
      Span::styled(format_bytes(mem.used_bytes), theme::foreground(theme::TEXT)),
      Span::styled("  Avail ", theme::foreground(theme::FOAM)),
      Span::styled(
         format_bytes(mem.available_bytes),
         theme::foreground(theme::TEXT),
      ),
      Span::styled("  Cache ", theme::foreground(theme::IRIS)),
      Span::styled(
         format_bytes(mem.cached_bytes),
         theme::foreground(theme::TEXT),
      ),
      Span::styled("  Buf ", theme::foreground(theme::GOLD)),
      Span::styled(
         format_bytes(mem.buffers_bytes),
         theme::foreground(theme::TEXT),
      ),
   ]));
   if mem.swap_total_bytes > 0 {
      let swap_tenths = ratio_tenths(mem.swap_used_bytes, mem.swap_total_bytes);
      let swap_bar = meter_bar(swap_tenths, 28);
      lines.push(Line::from(vec![
         Span::styled("SWAP ", theme::foreground(theme::PINE)),
         Span::styled(swap_bar, theme::foreground(theme::pct_color(swap_tenths))),
         Span::styled(" ", theme::foreground(theme::MUTED)),
         Span::styled(
            format!(
               "{}/{} {}",
               format_bytes(mem.swap_used_bytes),
               format_bytes(mem.swap_total_bytes),
               format_tenths(swap_tenths)
            ),
            theme::foreground(theme::SUBTLE),
         ),
      ]));
   }
   lines
}

fn append_mount_lines(lines: &mut Vec<Line<'static>>, snapshot: &HostSnapshot) {
   lines.push(Line::from(""));
   lines.push(Line::from(Span::styled(
      " mounts ",
      theme::foreground(theme::MUTED).add_modifier(Modifier::BOLD),
   )));
   for mount in snapshot.mounts.iter().take(6) {
      let pct = ratio_tenths(mount.used_bytes, mount.total_bytes);
      lines.push(Line::from(vec![
         Span::styled(
            format!("{} ", mount.mount_point),
            theme::foreground(theme::TEXT),
         ),
         Span::styled(
            format!(
               "{}/{} ",
               format_bytes(mount.used_bytes),
               format_bytes(mount.total_bytes)
            ),
            theme::foreground(theme::SUBTLE),
         ),
         Span::styled(format_tenths(pct), theme::foreground(theme::pct_color(pct))),
      ]));
   }
}

fn append_disk_lines(lines: &mut Vec<Line<'static>>, snapshot: &HostSnapshot) {
   lines.push(Line::from(""));
   lines.push(Line::from(Span::styled(
      " disk io ",
      theme::foreground(theme::MUTED).add_modifier(Modifier::BOLD),
   )));
   for disk in snapshot.disks.iter().take(6) {
      lines.push(Line::from(vec![
         Span::styled(format!("{} ", disk.name), theme::foreground(theme::TEXT)),
         Span::styled(
            format!("R{} ", format_rate(disk.read_bytes_per_sec)),
            theme::foreground(theme::FOAM),
         ),
         Span::styled(
            format!("W{} ", format_rate(disk.write_bytes_per_sec)),
            theme::foreground(theme::ROSE),
         ),
         Span::styled(
            format_tenths(disk.busy_tenths),
            theme::foreground(theme::pct_color(disk.busy_tenths)),
         ),
      ]));
   }
}

fn render_net_box(frame: &mut Frame, area: Rect, view: &DetailView<'_>) {
   let record = view.record;
   let Some(snapshot) = record.metrics.snapshot() else {
      render_empty_box(frame, area, " NETWORK ", "waiting for metrics...");
      return;
   };

   let block = Block::bordered()
      .border_type(BorderType::Rounded)
      .border_style(theme::foreground(theme::FOAM))
      .title(" network ");
   let inner = block.inner(area);
   frame.render_widget(block, area);
   if inner.is_empty() {
      return;
   }

   let graph_height = (inner.height >> 1_u8)
      .max(3)
      .min(inner.height.saturating_sub(4));
   let chunks =
      Layout::vertical([Constraint::Length(graph_height), Constraint::Min(3)]).split(inner);

   let rx_history: Vec<u64> = record.metrics.history().net_rx_bps.iter().collect();
   let tx_history: Vec<u64> = record.metrics.history().net_tx_bps.iter().collect();
   let max_rx = rx_history.iter().copied().max().unwrap_or(1).max(1);
   let max_tx = tx_history.iter().copied().max().unwrap_or(1).max(1);
   let max_value = max_rx.max(max_tx);
   let rx_series = BrailleSeries {
      values: &rx_history,
      max_value,
   };
   let tx_series = BrailleSeries {
      values: &tx_history,
      max_value,
   };
   let width = chunks[0].width.saturating_sub(2) as usize;
   let height = chunks[0].height.saturating_sub(2) as usize;
   let rows = render_braille_graph_dual(&rx_series, &tx_series, width, height);
   let mut graph_lines = Vec::new();
   for (rx_row, tx_row) in rows {
      let rx_chars: Vec<char> = rx_row.chars().collect();
      let tx_chars: Vec<char> = tx_row.chars().collect();
      let mut spans = Vec::new();
      for (index, rx_char) in rx_chars.iter().enumerate() {
         let tx_char = tx_chars.get(index).copied().unwrap_or(' ');
         let rx_active = *rx_char != ' ' && *rx_char != '\u{2800}';
         let tx_active = tx_char != ' ' && tx_char != '\u{2800}';
         if rx_active {
            spans.push(Span::styled(
               rx_char.to_string(),
               theme::foreground(theme::FOAM),
            ));
         } else if tx_active {
            spans.push(Span::styled(
               tx_char.to_string(),
               theme::foreground(theme::ROSE),
            ));
         } else {
            spans.push(Span::styled(" ", theme::foreground(theme::MUTED)));
         }
      }
      graph_lines.push(Line::from(spans));
   }
   let graph_block = Block::bordered()
      .border_type(BorderType::Plain)
      .border_style(theme::foreground(theme::HIGHLIGHT_MED))
      .title(" rx (foam) / tx (rose) ");
   frame.render_widget(Paragraph::new(graph_lines).block(graph_block), chunks[0]);

   let mut if_lines = Vec::new();
   for interface in &snapshot.net {
      if_lines.push(Line::from(vec![
         Span::styled(
            format!("{} ", interface.name),
            theme::foreground(theme::TEXT),
         ),
         Span::styled(
            format!("\u{2193}{} ", format_rate(interface.rx_bytes_per_sec)),
            theme::foreground(theme::FOAM),
         ),
         Span::styled(
            format!("\u{2191}{} ", format_rate(interface.tx_bytes_per_sec)),
            theme::foreground(theme::ROSE),
         ),
         Span::styled(
            format!(
               " totals \u{2193}{} \u{2191}{}",
               format_bytes(interface.rx_total_bytes),
               format_bytes(interface.tx_total_bytes)
            ),
            theme::foreground(theme::MUTED),
         ),
      ]));
   }
   let if_block = Block::bordered()
      .border_type(BorderType::Plain)
      .border_style(theme::foreground(theme::HIGHLIGHT_MED))
      .title(" interfaces ");
   frame.render_widget(Paragraph::new(if_lines).block(if_block), chunks[1]);
}

fn render_proc_box(frame: &mut Frame, area: Rect, view: &mut DetailView<'_>) {
   let record = view.record;
   let Some(snapshot) = record.metrics.snapshot() else {
      render_empty_box(frame, area, " PROCESSES ", "waiting for metrics...");
      return;
   };

   let mut header_lines = vec![Line::from(vec![Span::styled(
      format!(
         " sort:{} {}  [T]{}  filter:{}  {} procs ",
         view.proc_sort_key.label(),
         if view.proc_reversed {
            "\u{25bc}"
         } else {
            "\u{25b2}"
         },
         if view.proc_tree_mode { "on" } else { "off" },
         view.proc_filter,
         snapshot.procs.len()
      ),
      theme::foreground(theme::MUTED),
   )])];

   if let Some(pid) = view.inspected_pid
      && let Some(proc_info) = snapshot.procs.iter().find(|proc| proc.pid == pid)
   {
      header_lines.push(proc_detail_line(proc_info, view.cwd_cache));
   }

   let header_height = u16::try_from(header_lines.len())
      .unwrap_or(4)
      .saturating_add(2);
   let chunks =
      Layout::vertical([Constraint::Length(header_height), Constraint::Min(3)]).split(area);

   let header_block = Block::bordered()
      .border_type(BorderType::Rounded)
      .border_style(theme::foreground(theme::GOLD))
      .title(" processes ");
   frame.render_widget(Paragraph::new(header_lines).block(header_block), chunks[0]);

   let table_header = Row::new(vec!["PID", "USER", "THR", "CPU%", "MEM", "TIME", "COMMAND"])
      .style(theme::foreground(theme::MUTED).add_modifier(Modifier::BOLD));
   let mut rows = Vec::new();
   for proc_row in view.proc_rows {
      let Some(raw_proc) = snapshot.procs.get(proc_row.proc_index) else {
         continue;
      };
      rows.push(proc_table_row(raw_proc, proc_row));
   }
   let table = Table::new(rows, [
      Constraint::Length(8),
      Constraint::Length(10),
      Constraint::Length(5),
      Constraint::Length(8),
      Constraint::Length(10),
      Constraint::Length(10),
      Constraint::Min(20),
   ])
   .header(table_header)
   .block(
      Block::bordered()
         .border_type(BorderType::Plain)
         .border_style(theme::foreground(theme::HIGHLIGHT_MED)),
   )
   .row_highlight_style(theme::selected_row())
   .column_spacing(1);
   frame.render_stateful_widget(table, chunks[1], view.proc_table_state);
}

fn proc_detail_line(
   proc_info: &RawProc,
   cwd_cache: Option<&(u32, Option<String>)>,
) -> Line<'static> {
   let cwd = match cwd_cache {
      Some(&(cached_pid, ref cached_cwd)) if cached_pid == proc_info.pid => {
         cached_cwd
            .as_ref()
            .map_or_else(|| String::from("(unavailable)"), Clone::clone)
      },
      _ => String::from("loading..."),
   };
   Line::from(vec![
      Span::styled(
         format!(
            "PID {} PPID {} USER {} STATE {} THR {} RSS {} VSZ {} TIME {} CWD {} ",
            proc_info.pid,
            proc_info.ppid,
            proc_info.user,
            proc_info.state,
            proc_info.threads,
            format_bytes(proc_info.rss_bytes),
            format_bytes(proc_info.vsz_bytes),
            proc_info.elapsed,
            cwd
         ),
         theme::foreground(theme::GOLD),
      ),
      Span::styled(
         format!("CMD {}", proc_info.cmd),
         theme::foreground(theme::SUBTLE),
      ),
   ])
}

fn proc_table_row(raw_proc: &RawProc, proc_row: &ProcRow) -> Row<'static> {
   let command = if proc_row.prefix.is_empty() {
      raw_proc.comm.clone()
   } else {
      format!("{}{}", proc_row.prefix, raw_proc.comm)
   };
   let cpu_color = theme::pct_color((raw_proc.cpu_tenths.min(1000)) as u16);
   Row::new(vec![
      raw_proc.pid.to_string(),
      raw_proc.user.clone(),
      raw_proc.threads.to_string(),
      format_tenths_u32(raw_proc.cpu_tenths),
      format_bytes(raw_proc.rss_bytes),
      raw_proc.elapsed.clone(),
      command,
   ])
   .style(if raw_proc.cpu_tenths > 0 {
      Style::new().fg(cpu_color)
   } else {
      Style::new()
   })
}

fn render_hint_bar(frame: &mut Frame, area: Rect, view: &DetailView<'_>) {
   let hint = if view.proc_filter_active {
      " type to filter  Enter apply  Esc cancel "
   } else {
      " Esc back  [/] host switch  1-4 boxes  j/k scroll  s/S sort  t tree  / filter  Enter \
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
