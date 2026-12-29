use ratatui::{
   Frame,
   layout::{
      Alignment,
      Constraint,
      Layout,
      Rect,
   },
   style::Color,
   text::{
      Line,
      Span,
   },
   widgets::{
      Cell,
      HighlightSpacing,
      Paragraph,
      Row,
      Table,
      TableState,
   },
};

use crate::{
   types::{
      CachedCwd,
      DetailBox,
      DetailBoxes,
      DiskIoRate,
      HostSnapshot,
      ProcCpuScale,
      ProcRow,
      ProcSortKey,
      RawProc,
      RingBuf,
   },
   ui::{
      app::HostRecord,
      cpu_panel::render_cpu_box,
      format::{
         BrailleSeries,
         braille_spark_str,
         format_bytes,
         format_bytes_short,
         format_load,
         format_rate,
         format_rtt,
         format_tenths,
         format_tenths_whole,
         format_uptime,
         ratio_tenths,
         render_braille_area,
      },
      theme::{
         self,
         MeterPalette,
         Theme,
      },
      widgets::{
         ProcRowContext,
         bold_span,
         border_pills,
         fg_span,
         interval_pill_spans,
         meter_bar_gradient,
         proc_row_widget,
         render_empty_box,
         render_hint_or_toast,
         render_vertical_divider,
         rounded_block,
         row_counter,
         section_divider,
         table_rows_rect,
         truncate_middle_pad,
         truncate_pad,
      },
   },
};

#[derive(Debug, Clone, Copy, Default)]
pub struct DetailHitboxes {
   pub prev_host:      Rect,
   pub next_host:      Rect,
   pub interval_dec:   Rect,
   pub interval_inc:   Rect,
   pub box_toggles:    [(DetailBox, Rect); 4],
   pub net_iface:      Rect,
   pub proc_filter:    Rect,
   pub proc_tree:      Rect,
   pub proc_rev:       Rect,
   pub proc_sort:      Rect,
   pub proc_rows_area: Rect,
   pub proc_offset:    usize,
}

pub struct DetailView<'view> {
   pub record:             &'view HostRecord,
   pub prev_host:          Option<&'view str>,
   pub next_host:          Option<&'view str>,
   pub boxes:              DetailBoxes,
   pub net_iface:          Option<&'view str>,
   pub proc_sort_key:      ProcSortKey,
   pub proc_reversed:      bool,
   pub proc_tree_mode:     bool,
   pub proc_cpu_scale:     ProcCpuScale,
   pub proc_filter:        &'view str,
   pub proc_filter_active: bool,
   pub proc_rows:          &'view [ProcRow],
   pub proc_table_state:   &'view mut TableState,
   pub inspected_proc:     Option<&'view RawProc>,
   pub poll_interval_ms:   u64,
   pub toast:              Option<&'view str>,
   pub theme:              &'view Theme,
   pub hitboxes:           &'view mut DetailHitboxes,
}

pub fn render_detail(frame: &mut Frame, area: Rect, view: &mut DetailView<'_>) {
   let [top_area, boxes_area, hint_area] = Layout::vertical([
      Constraint::Length(1),
      Constraint::Min(6),
      Constraint::Length(1),
   ])
   .areas(area);

   *view.hitboxes = DetailHitboxes {
      box_toggles: [
         (DetailBox::Cpu, Rect::default()),
         (DetailBox::Mem, Rect::default()),
         (DetailBox::Net, Rect::default()),
         (DetailBox::Proc, Rect::default()),
      ],
      ..DetailHitboxes::default()
   };

   render_top_bar(frame, top_area, view);
   render_boxes(frame, boxes_area, view);
   let hint = if view.proc_filter_active {
      " type to filter  Enter apply  Esc cancel "
   } else {
      " Esc back  [/] host  1-4 boxes  n/N nic  ! shell  j/k scroll  \u{2190}/\u{2192} sort  S rev  t \
       tree  / filter  Enter inspect  +/- ms  ? help  q quit "
   };
   render_hint_or_toast(frame, hint_area, view.toast, hint, view.theme);
}

fn render_top_bar(frame: &mut Frame, area: Rect, view: &mut DetailView<'_>) {
   let palette = view.theme;
   let record = view.record;
   let os_arch = record.metrics.info().map_or_else(
      || String::from("?"),
      |info| format!("{} {}", info.os, info.arch),
   );
   let snapshot = record.metrics.snapshot();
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

   let (dot, dot_style) = palette.status_style(&record.state);
   let mut left = Vec::new();
   let mut cursor_x = area.x;
   if let Some(prev) = view.prev_host {
      let text = format!(" \u{2190} {prev} ");
      let width = u16::try_from(text.chars().count()).unwrap_or(0);
      view.hitboxes.prev_host = Rect::new(cursor_x, area.y, width, 1);
      cursor_x = cursor_x.saturating_add(width + 2);
      left.extend([
         fg_span(text, palette.subtle),
         fg_span("\u{2502} ", palette.divider),
      ]);
   } else {
      left.push(Span::raw(" "));
      cursor_x = cursor_x.saturating_add(1);
   }

   let host_name = record.spec.name.as_str();
   let rtt_part = record.rtt_micros.map_or_else(String::new, |micros| {
      format!("  rtt {}", format_rtt(micros))
   });
   let center_text = format!("  {os_arch}  up {uptime}{rtt_part}  load {load} ");
   let host_len = u16::try_from(host_name.chars().count()).unwrap_or(0);
   let center_len = u16::try_from(center_text.chars().count()).unwrap_or(0);
   left.extend([
      Span::styled(dot.to_string(), dot_style),
      Span::raw(" "),
      bold_span(host_name, palette.accent),
      fg_span(center_text, palette.subtle),
   ]);
   cursor_x = cursor_x.saturating_add(2 + host_len + center_len);

   if let Some(next) = view.next_host {
      left.push(fg_span("\u{2502}", palette.divider));
      cursor_x = cursor_x.saturating_add(1);
      let text = format!(" {next} \u{2192} ");
      let width = u16::try_from(text.chars().count()).unwrap_or(0);
      view.hitboxes.next_host = Rect::new(cursor_x, area.y, width, 1);
      left.push(fg_span(text, palette.subtle));
   }

   let show_interval = area.width >= 76;
   let ms_len = u16::try_from(format!(" {}ms ", view.poll_interval_ms).len()).unwrap_or(0);
   let right_w = if show_interval { ms_len + 37 } else { 29 };
   let [left_area, toggles_area] =
      Layout::horizontal([Constraint::Min(10), Constraint::Length(right_w)]).areas(area);
   frame.render_widget(Paragraph::new(Line::from(left)), left_area);
   render_top_toggles(frame, toggles_area, view, show_interval);
}

fn render_top_toggles(
   frame: &mut Frame,
   area: Rect,
   view: &mut DetailView<'_>,
   show_interval: bool,
) {
   let palette = view.theme;
   let toggles = [
      (DetailBox::Cpu, "1", "CPU", palette.border_cpu),
      (DetailBox::Mem, "2", "MEM", palette.border_mem),
      (DetailBox::Net, "3", "NET", palette.border_net),
      (DetailBox::Proc, "4", "PROC", palette.border_proc),
   ];
   let mut spans = Vec::with_capacity(toggles.len() + 3);
   let mut toggle_x = area.x;
   if show_interval {
      let pills = interval_pill_spans(view.poll_interval_ms, toggle_x, area.y, "  ", palette);
      view.hitboxes.interval_dec = pills.dec;
      view.hitboxes.interval_inc = pills.inc;
      toggle_x = pills.inc.x.saturating_add(5);
      spans.extend(pills.spans);
   }
   for (idx, (boxed, key, label, accent)) in toggles.into_iter().enumerate() {
      let pill = format!("[{key}]{label} ");
      let width = u16::try_from(pill.len()).unwrap_or(0);
      view.hitboxes.box_toggles[idx] = (boxed, Rect::new(toggle_x, area.y, width, 1));
      toggle_x = toggle_x.saturating_add(width);
      spans.push(if view.boxes.is_shown(boxed) {
         bold_span(pill, accent)
      } else {
         fg_span(pill, palette.muted)
      });
   }
   frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn render_boxes(frame: &mut Frame, area: Rect, view: &mut DetailView<'_>) {
   let show_cpu = view.boxes.is_shown(DetailBox::Cpu);
   let show_mem = view.boxes.is_shown(DetailBox::Mem);
   let show_net = view.boxes.is_shown(DetailBox::Net);
   let show_proc = view.boxes.is_shown(DetailBox::Proc);
   let has_bottom = show_mem || show_net || show_proc;

   let bottom = match (show_cpu, has_bottom) {
      (true, true) => {
         let max_cpu_h = (area.height * 40 / 100).max(10);
         let desired_h = view.record.metrics.snapshot().map_or(max_cpu_h, |snap| {
            let core_rows = snap.cpu_cores_tenths.len().div_ceil(2).min(16);
            let gpu_rows = snap.gpus.len().min(4);
            u16::try_from(core_rows + gpu_rows + 6)
               .unwrap_or(max_cpu_h)
               .clamp(10, max_cpu_h)
         });
         let [cpu_area, rest_area] =
            Layout::vertical([Constraint::Length(desired_h), Constraint::Min(6)]).areas(area);
         render_cpu_box(frame, cpu_area, view.record, view.theme);
         rest_area
      },
      (true, false) => {
         render_cpu_box(frame, area, view.record, view.theme);
         return;
      },
      (false, true) => area,
      (false, false) => return,
   };

   match (show_mem || show_net, show_proc) {
      (true, true) => {
         let [left_col, proc_col] =
            Layout::horizontal([Constraint::Percentage(44), Constraint::Percentage(56)])
               .areas(bottom);
         render_mem_net_column(frame, left_col, view, show_mem, show_net);
         render_proc_box(frame, proc_col, view);
      },
      (true, false) => render_mem_net_column(frame, bottom, view, show_mem, show_net),
      (false, true) => render_proc_box(frame, bottom, view),
      (false, false) => {},
   }
}

fn render_mem_net_column(
   frame: &mut Frame,
   area: Rect,
   view: &mut DetailView<'_>,
   show_mem: bool,
   show_net: bool,
) {
   match (show_mem, show_net) {
      (true, true) => {
         let [mem_area, net_area] =
            Layout::vertical([Constraint::Percentage(54), Constraint::Percentage(46)]).areas(area);
         render_mem_box(frame, mem_area, view);
         render_net_box(frame, net_area, view);
      },
      (true, false) => render_mem_box(frame, area, view),
      (false, true) => render_net_box(frame, area, view),
      (false, false) => {},
   }
}

fn short_mount_name(path: &str, max_chars: usize) -> String {
   let label = if path == "/" {
      "root"
   } else if path.chars().count() <= max_chars {
      path
   } else {
      path.rsplit('/').find(|seg| !seg.is_empty()).unwrap_or(path)
   };
   if label.chars().count() <= max_chars {
      return label.to_owned();
   }
   let truncated: String = label.chars().take(max_chars.saturating_sub(2)).collect();
   format!("{truncated}..")
}

fn render_mem_box(frame: &mut Frame, area: Rect, view: &DetailView<'_>) {
   let palette = view.theme;
   let Some(snapshot) = view.record.metrics.snapshot() else {
      render_empty_box(frame, area, " mem ", palette.border_mem, palette.muted);
      return;
   };
   let mem = &snapshot.mem;
   let block = rounded_block(palette.border_mem)
      .title(Line::from(vec![
         bold_span(" mem ", palette.border_mem),
         fg_span(
            format!(
               "{}/{} ",
               format_bytes(mem.used_bytes),
               format_bytes(mem.total_bytes)
            ),
            palette.fg,
         ),
         bold_span(
            format!("{} ", format_tenths(mem.used_tenths)),
            palette.pct_color(mem.used_tenths),
         ),
      ]))
      .title_top(Line::from(bold_span(" disks ", palette.border_mem)).alignment(Alignment::Right));
   let inner = block.inner(area);
   frame.render_widget(block, area);
   if inner.width < 12 || inner.height == 0 {
      return;
   }

   if inner.width >= 48 {
      let [mem_area, div_area, disks_area] = Layout::horizontal([
         Constraint::Percentage(48),
         Constraint::Length(1),
         Constraint::Percentage(52),
      ])
      .areas(inner);
      render_mem_left(frame, mem_area, view.record, snapshot, palette);
      render_vertical_divider(frame, div_area, palette.divider);
      render_disks_right(frame, disks_area, snapshot, palette);
   } else {
      let [mem_area, disks_area] =
         Layout::vertical([Constraint::Percentage(55), Constraint::Percentage(45)]).areas(inner);
      render_mem_left(frame, mem_area, view.record, snapshot, palette);
      render_disks_right(frame, disks_area, snapshot, palette);
   }
}

struct MemRow {
   label:   String,
   bytes:   u64,
   tenths:  u16,
   palette: MeterPalette,
   history: Vec<u16>,
}

fn render_mem_left(
   frame: &mut Frame,
   area: Rect,
   record: &HostRecord,
   snapshot: &HostSnapshot,
   palette: &Theme,
) {
   let (width, height) = (usize::from(area.width), usize::from(area.height));
   let mem = &snapshot.mem;
   let hist = record.metrics.history();
   let cached_total = mem.cached_bytes.saturating_add(mem.buffers_bytes);

   let mut rows = vec![
      MemRow {
         label:   String::from("Used:"),
         bytes:   mem.used_bytes,
         tenths:  mem.used_tenths,
         palette: MeterPalette::MemUsed,
         history: hist.mem_tenths.to_vec(),
      },
      MemRow {
         label:   String::from("Avail:"),
         bytes:   mem.available_bytes,
         tenths:  ratio_tenths(mem.available_bytes, mem.total_bytes),
         palette: MeterPalette::MemAvail,
         history: hist.mem_avail_tenths.to_vec(),
      },
      MemRow {
         label:   String::from("Cache:"),
         bytes:   cached_total,
         tenths:  ratio_tenths(cached_total, mem.total_bytes),
         palette: MeterPalette::MemCached,
         history: hist.mem_cached_tenths.to_vec(),
      },
      MemRow {
         label:   String::from("Free:"),
         bytes:   mem.free_bytes,
         tenths:  ratio_tenths(mem.free_bytes, mem.total_bytes),
         palette: MeterPalette::MemFree,
         history: hist.mem_free_tenths.to_vec(),
      },
   ];
   if mem.swap_total_bytes > 0 {
      rows.push(MemRow {
         label:   format!("Swap ({}):", format_bytes(mem.swap_total_bytes)),
         bytes:   mem.swap_used_bytes,
         tenths:  ratio_tenths(mem.swap_used_bytes, mem.swap_total_bytes),
         palette: MeterPalette::Swap,
         history: hist.mem_swap_tenths.to_vec(),
      });
   }

   let graph_h = if height >= rows.len() * 2 {
      (height / rows.len()).saturating_sub(1).clamp(1, 2)
   } else {
      0
   };
   let max_bytes_w = rows
      .iter()
      .map(|row| format_bytes(row.bytes).len())
      .max()
      .unwrap_or(6);
   let mut lines = Vec::with_capacity(height);
   for row in &rows {
      append_mem_row(&mut lines, row, graph_h, width, max_bytes_w, palette);
   }
   frame.render_widget(Paragraph::new(lines), area);
}

fn append_mem_row(
   lines: &mut Vec<Line<'static>>,
   row: &MemRow,
   graph_h: usize,
   width: usize,
   max_bytes_w: usize,
   palette: &Theme,
) {
   let accent = palette.gradient(row.palette).at_tenths(row.tenths);
   if graph_h >= 1 {
      let bytes_text = format_bytes(row.bytes);
      let pct_text = format_tenths(row.tenths);
      let right = format!("{bytes_text:>max_bytes_w$}  {pct_text:>5}");
      let gap = width.saturating_sub(row.label.len() + right.len());
      lines.push(Line::from(vec![
         fg_span(row.label.clone(), palette.subtle),
         Span::raw(" ".repeat(gap)),
         fg_span(format!("{bytes_text:>max_bytes_w$}  "), palette.fg),
         fg_span(format!("{pct_text:>5}"), palette.subtle),
      ]));
      if graph_h >= 2 {
         let values: Vec<u64> = row.history.iter().map(|&val| u64::from(val)).collect();
         let series = BrailleSeries {
            values:    &values,
            max_value: 1000,
         };
         for row_str in render_braille_area(&series, width, graph_h, false) {
            lines.push(Line::from(fg_span(row_str, accent)));
         }
      } else {
         lines.push(Line::from(fg_span(
            braille_spark_str(&row.history, 1000, width),
            accent,
         )));
      }
      return;
   }
   let short = row
      .label
      .split_once([':', ' '])
      .map_or(row.label.as_str(), |(head, _)| head);
   let spark_w = width.saturating_sub(19).max(4);
   lines.push(Line::from(vec![
      fg_span(format!("{short:<5} "), palette.subtle),
      fg_span(braille_spark_str(&row.history, 1000, spark_w), accent),
      fg_span(
         format!(" {:>4}", format_tenths_whole(row.tenths)),
         palette.subtle,
      ),
      fg_span(format!(" {:>6}", format_bytes_short(row.bytes)), palette.fg),
   ]));
}

fn render_disks_right(frame: &mut Frame, area: Rect, snapshot: &HostSnapshot, palette: &Theme) {
   let (width, height) = (usize::from(area.width), usize::from(area.height));
   let mut lines = Vec::with_capacity(height);

   let disk_io_reserve = if snapshot.disks.is_empty() {
      0
   } else {
      snapshot.disks.len().min(3) + 1
   };
   let mount_budget = height.saturating_sub(disk_io_reserve);
   let tall = !snapshot.mounts.is_empty() && mount_budget >= snapshot.mounts.len().min(4) * 2;
   let max_mounts = if tall {
      (mount_budget >> 1_u8).min(5)
   } else {
      mount_budget.min(6)
   };

   let visible_mounts = &snapshot.mounts[..snapshot.mounts.len().min(max_mounts)];
   let max_used_w = visible_mounts
      .iter()
      .map(|mount| format_bytes_short(mount.used_bytes).len())
      .max()
      .unwrap_or(4);
   let max_total_w = visible_mounts
      .iter()
      .map(|mount| format_bytes_short(mount.total_bytes).len())
      .max()
      .unwrap_or(4);
   for mount in visible_mounts {
      let pct = ratio_tenths(mount.used_bytes, mount.total_bytes);
      let label = short_mount_name(&mount.mount_point, 9);
      let (used_str, total_str) = (
         format_bytes_short(mount.used_bytes),
         format_bytes_short(mount.total_bytes),
      );
      if tall {
         let label_len = label.chars().count();
         lines.push(Line::from(vec![
            bold_span(format!(" {label}"), palette.fg),
            Span::raw(" ".repeat(width.saturating_sub(label_len + total_str.len() + 2))),
            fg_span(format!("{total_str} "), palette.subtle),
         ]));
         let mut bar = vec![fg_span(" Used ", palette.muted)];
         bar.extend(meter_bar_gradient(
            pct,
            width.saturating_sub(13 + max_used_w).max(4),
            MeterPalette::Cpu,
            palette,
         ));
         bar.push(fg_span(
            format!(" {:>4}", format_tenths_whole(pct)),
            palette.pct_color(pct),
         ));
         bar.push(fg_span(
            format!(" {used_str:>max_used_w$} "),
            palette.subtle,
         ));
         lines.push(Line::from(bar));
      } else {
         let mut spans = vec![fg_span(format!(" {label:<8} "), palette.fg)];
         spans.extend(meter_bar_gradient(
            pct,
            width.saturating_sub(18 + max_used_w + max_total_w).max(4),
            MeterPalette::Cpu,
            palette,
         ));
         spans.push(fg_span(
            format!(" {:>4}", format_tenths_whole(pct)),
            palette.pct_color(pct),
         ));
         spans.push(fg_span(
            format!(" {used_str:>max_used_w$}/{total_str:>max_total_w$} "),
            palette.subtle,
         ));
         lines.push(Line::from(spans));
      }
   }

   append_disk_io_lines(&mut lines, snapshot, width, height, palette);
   frame.render_widget(Paragraph::new(lines), area);
}

fn disk_primary_name(disk: &DiskIoRate) -> &str {
   disk
      .label
      .as_deref()
      .or(disk.model.as_deref())
      .unwrap_or(&disk.name)
}

fn disk_secondary_name(disk: &DiskIoRate) -> Option<&str> {
   match (disk.label.as_deref(), disk.model.as_deref()) {
      (Some(_), Some(model)) => Some(model),
      (Some(_), None) | (None, Some(_)) => Some(disk.name.as_str()),
      (None, None) => None,
   }
}

fn append_disk_io_lines(
   lines: &mut Vec<Line<'static>>,
   snapshot: &HostSnapshot,
   width: usize,
   height: usize,
   palette: &Theme,
) {
   if snapshot.disks.is_empty() || lines.len() + 1 >= height {
      return;
   }
   lines.push(section_divider("io", width, palette));
   let visible = &snapshot.disks[..snapshot.disks.len().min(height.saturating_sub(lines.len()))];
   let read_w = visible
      .iter()
      .map(|disk| format_rate(disk.read_bytes_per_sec).len())
      .max()
      .unwrap_or(4)
      .max(4);
   let write_w = visible
      .iter()
      .map(|disk| format_rate(disk.write_bytes_per_sec).len())
      .max()
      .unwrap_or(4)
      .max(4);
   let max_primary = visible
      .iter()
      .map(|disk| disk_primary_name(disk).chars().count())
      .max()
      .unwrap_or(6);
   let max_sub = visible
      .iter()
      .filter_map(disk_secondary_name)
      .map(|text| text.chars().count())
      .max()
      .unwrap_or(0);

   let wide_right = 12 + read_w + write_w;
   let compact_right = 11 + read_w + write_w;
   let use_wide_sep = width >= 2 + max_primary + wide_right;
   let (rw_sep, right_w) = if use_wide_sep {
      ("  ", wide_right)
   } else {
      (" ", compact_right)
   };

   let avail_names = width.saturating_sub(2 + right_w);
   let label_w = max_primary.min(avail_names).max(6).min(avail_names.max(1));
   let sub_budget = avail_names.saturating_sub(label_w + 1);
   let show_sub = max_sub > 0 && sub_budget >= 6;
   let sub_w = if show_sub { max_sub.min(sub_budget) } else { 0 };

   let left_w = 2 + label_w + usize::from(show_sub) * (sub_w + 1);
   let gap = width.saturating_sub(left_w + right_w);
   for disk in visible {
      let primary = truncate_middle_pad(disk_primary_name(disk), label_w);
      let mut spans = vec![fg_span(format!(" {primary} "), palette.fg)];
      if show_sub {
         let sub_text = disk_secondary_name(disk)
            .map_or_else(|| " ".repeat(sub_w), |text| truncate_pad(text, sub_w));
         spans.push(fg_span(format!("{sub_text} "), palette.muted));
      }
      if gap > 0 {
         spans.push(Span::raw(" ".repeat(gap)));
      }
      spans.extend([
         fg_span(
            format!("R {:>read_w$}", format_rate(disk.read_bytes_per_sec)),
            palette.net_rx.mid,
         ),
         fg_span(
            format!(
               "{rw_sep}W {:>write_w$}",
               format_rate(disk.write_bytes_per_sec)
            ),
            palette.status_warn,
         ),
         fg_span(
            format!(" {:>4} ", format_tenths_whole(disk.busy_tenths)),
            palette.pct_color(disk.busy_tenths),
         ),
      ]);
      lines.push(Line::from(spans));
   }
}

struct NetSelection<'sel> {
   label:      &'sel str,
   rx_bps:     u64,
   tx_bps:     u64,
   rx_bytes:   u64,
   tx_bytes:   u64,
   rx_history: Vec<u64>,
   tx_history: Vec<u64>,
}

fn resolve_net_selection<'sel>(
   record: &'sel HostRecord,
   snapshot: &'sel HostSnapshot,
   selected: Option<&'sel str>,
) -> NetSelection<'sel> {
   let history = record.metrics.history();
   if let Some(name) = selected
      && let Some(iface) = snapshot.net.iter().find(|dev| dev.name == name)
   {
      return NetSelection {
         label:      iface.name.as_str(),
         rx_bps:     iface.rx_bytes_per_sec,
         tx_bps:     iface.tx_bytes_per_sec,
         rx_bytes:   iface.rx_total_bytes,
         tx_bytes:   iface.tx_total_bytes,
         rx_history: history
            .net_iface_rx_bps
            .get(name)
            .map_or_else(Vec::new, RingBuf::to_vec),
         tx_history: history
            .net_iface_tx_bps
            .get(name)
            .map_or_else(Vec::new, RingBuf::to_vec),
      };
   }
   NetSelection {
      label:      "all",
      rx_bps:     snapshot.net_total_rx_bps,
      tx_bps:     snapshot.net_total_tx_bps,
      rx_bytes:   snapshot.net_total_rx_bytes,
      tx_bytes:   snapshot.net_total_tx_bytes,
      rx_history: history.net_rx_bps.to_vec(),
      tx_history: history.net_tx_bps.to_vec(),
   }
}

fn render_net_box(frame: &mut Frame, area: Rect, view: &mut DetailView<'_>) {
   let palette = view.theme;
   let Some(snapshot) = view.record.metrics.snapshot() else {
      render_empty_box(frame, area, " net ", palette.border_net, palette.muted);
      return;
   };

   let net_sel = resolve_net_selection(view.record, snapshot, view.net_iface);
   let (title_right, [iface_rect]) = border_pills(area, [(
      format!("\u{25c0} {} \u{25b6}", net_sel.label),
      theme::bold(palette.border_net),
   )]);
   view.hitboxes.net_iface = iface_rect;

   let block = rounded_block(palette.border_net)
      .title(Line::from(vec![
         bold_span(" net ", palette.border_net),
         fg_span(
            format!("\u{2193}{} ", format_rate(net_sel.rx_bps)),
            palette.net_rx.mid,
         ),
         fg_span(
            format!("\u{2191}{} ", format_rate(net_sel.tx_bps)),
            palette.net_tx.mid,
         ),
      ]))
      .title_top(title_right);
   let inner = block.inner(area);
   frame.render_widget(block, area);
   if inner.width < 10 || inner.height < 3 {
      return;
   }

   if inner.width >= 46 {
      let [graph_area, div_area, stats_area] = Layout::horizontal([
         Constraint::Percentage(64),
         Constraint::Length(1),
         Constraint::Percentage(36),
      ])
      .areas(inner);
      render_net_mirrored_graph(frame, graph_area, &net_sel, palette);
      render_vertical_divider(frame, div_area, palette.divider);
      render_net_stats_panel(frame, stats_area, &net_sel, snapshot, palette);
   } else {
      let [graph_area, stats_area] =
         Layout::vertical([Constraint::Min(3), Constraint::Length(2)]).areas(inner);
      render_net_mirrored_graph(frame, graph_area, &net_sel, palette);
      render_net_stats_compact(frame, stats_area, &net_sel, palette);
   }
}

fn render_net_mirrored_graph(
   frame: &mut Frame,
   area: Rect,
   net_sel: &NetSelection<'_>,
   palette: &Theme,
) {
   if area.height < 3 || area.width < 6 {
      return;
   }
   let top_h = area.height.saturating_sub(1) >> 1_u8;
   let bot_h = area.height.saturating_sub(1).saturating_sub(top_h);
   let [rx_area, div_area, tx_area] = Layout::vertical([
      Constraint::Length(top_h),
      Constraint::Length(1),
      Constraint::Length(bot_h),
   ])
   .areas(area);
   let width = usize::from(area.width);

   render_net_half(frame, rx_area, &net_sel.rx_history, width, false, palette);
   frame.render_widget(
      Paragraph::new(section_divider("", width, palette)),
      div_area,
   );
   render_net_half(frame, tx_area, &net_sel.tx_history, width, true, palette);
}

fn render_net_half(
   frame: &mut Frame,
   area: Rect,
   values: &[u64],
   width: usize,
   inverted: bool,
   palette: &Theme,
) {
   let height = usize::from(area.height);
   let series = BrailleSeries {
      values,
      max_value: values.iter().copied().max().unwrap_or(1024).max(1024),
   };
   let lines: Vec<Line> = render_braille_area(&series, width, height, inverted)
      .into_iter()
      .enumerate()
      .map(|(row_idx, row_str)| {
         let color = if inverted {
            palette.net_tx_color(row_idx, height)
         } else {
            palette.net_rx_color(row_idx, height)
         };
         Line::from(fg_span(row_str, color))
      })
      .collect();
   frame.render_widget(Paragraph::new(lines), area);
}

fn render_net_stats_panel(
   frame: &mut Frame,
   area: Rect,
   net_sel: &NetSelection<'_>,
   snapshot: &HostSnapshot,
   palette: &Theme,
) {
   let (width, height) = (usize::from(area.width), usize::from(area.height));
   let peak_rx = net_sel
      .rx_history
      .iter()
      .copied()
      .max()
      .unwrap_or(net_sel.rx_bps);
   let peak_tx = net_sel
      .tx_history
      .iter()
      .copied()
      .max()
      .unwrap_or(net_sel.tx_bps);

   let mut lines = Vec::with_capacity(height);
   for (idx, (heading, now, peak, total, accent)) in [
      (
         " \u{2193} download",
         net_sel.rx_bps,
         peak_rx,
         net_sel.rx_bytes,
         palette.net_rx.mid,
      ),
      (
         " \u{2191} upload",
         net_sel.tx_bps,
         peak_tx,
         net_sel.tx_bytes,
         palette.net_tx.mid,
      ),
   ]
   .into_iter()
   .enumerate()
   {
      if idx > 0 {
         lines.push(section_divider("", width, palette));
      }
      lines.push(Line::from(bold_span(heading, accent)));
      for (label, value, color) in [
         (" now", format_rate(now), accent),
         (" top", format_rate(peak), palette.subtle),
         (" tot", format_bytes(total), palette.fg),
      ] {
         lines.push(Line::from(vec![
            fg_span(label, palette.muted),
            Span::raw(" ".repeat(width.saturating_sub(label.len() + value.len() + 1))),
            fg_span(format!("{value} "), color),
         ]));
      }
   }

   if height > lines.len() + 1 {
      lines.push(section_divider("ifaces", width, palette));
      let ifaces: Vec<_> = snapshot
         .net
         .iter()
         .filter(|dev| dev.name != "lo" && dev.name != "lo0")
         .take(height.saturating_sub(lines.len()))
         .collect();
      let name_w = ifaces
         .iter()
         .map(|dev| dev.name.chars().count())
         .max()
         .unwrap_or(6)
         .min(width.saturating_sub(12).max(6));
      for iface in ifaces {
         let padded = truncate_pad(&iface.name, name_w);
         let name_span = if iface.name == net_sel.label {
            bold_span(format!(" {padded}"), palette.border_net)
         } else {
            fg_span(format!(" {padded}"), palette.subtle)
         };
         let rate = format!("\u{2193}{}", format_rate(iface.rx_bytes_per_sec));
         let gap = width.saturating_sub(name_w + rate.chars().count() + 2);
         lines.push(Line::from(vec![
            name_span,
            Span::raw(" ".repeat(gap.max(1))),
            fg_span(format!("{rate} "), palette.net_rx.mid),
         ]));
      }
   }
   frame.render_widget(Paragraph::new(lines), area);
}

fn render_net_stats_compact(
   frame: &mut Frame,
   area: Rect,
   net_sel: &NetSelection<'_>,
   palette: &Theme,
) {
   let peak_rx = net_sel.rx_history.iter().copied().max().unwrap_or(0);
   let peak_tx = net_sel.tx_history.iter().copied().max().unwrap_or(0);
   let lines: Vec<Line> = [
      (
         " \u{2193} ",
         net_sel.rx_bps,
         peak_rx,
         net_sel.rx_bytes,
         palette.net_rx.mid,
      ),
      (
         " \u{2191} ",
         net_sel.tx_bps,
         peak_tx,
         net_sel.tx_bytes,
         palette.net_tx.mid,
      ),
   ]
   .into_iter()
   .map(|(arrow, bps, peak, total, color)| {
      Line::from(vec![
         bold_span(arrow, color),
         fg_span(format_rate(bps), color),
         fg_span(
            format!("  top {}  tot {}", format_rate(peak), format_bytes(total)),
            palette.subtle,
         ),
      ])
   })
   .collect();
   frame.render_widget(Paragraph::new(lines), area);
}

fn render_proc_box(frame: &mut Frame, area: Rect, view: &mut DetailView<'_>) {
   let palette = view.theme;
   let Some(snapshot) = view.record.metrics.snapshot() else {
      render_empty_box(frame, area, " proc ", palette.border_proc, palette.muted);
      return;
   };

   let arrow = view.proc_sort_key.sort_arrow(view.proc_reversed);
   let filter_on = view.proc_filter_active || !view.proc_filter.is_empty();
   let filter_label = if filter_on {
      format!("[/{}]", view.proc_filter)
   } else {
      String::from("[/]filter")
   };
   let pill_style = |on: bool, color: Color| {
      if on {
         theme::bold(color)
      } else {
         theme::foreground(palette.muted)
      }
   };
   let (title_right, [filter_rect, tree_rect, rev_rect, sort_rect]) = border_pills(area, [
      (filter_label, pill_style(filter_on, palette.status_warn)),
      (
         String::from("[t]ree"),
         pill_style(view.proc_tree_mode, palette.border_proc),
      ),
      (
         String::from("[S]rev"),
         pill_style(view.proc_reversed, palette.status_warn),
      ),
      (
         format!("\u{25c0} {} {arrow} \u{25b6}", view.proc_sort_key.label()),
         theme::bold(palette.border_proc),
      ),
   ]);
   view.hitboxes.proc_filter = filter_rect;
   view.hitboxes.proc_tree = tree_rect;
   view.hitboxes.proc_rev = rev_rect;
   view.hitboxes.proc_sort = sort_rect;

   let counter = row_counter(
      view.proc_table_state.selected().unwrap_or(0),
      view.proc_rows.len(),
   );
   let block = rounded_block(palette.border_proc)
      .title(Line::from(vec![
         bold_span(" proc ", palette.border_proc),
         fg_span(format!("({}) ", snapshot.procs.len()), palette.subtle),
      ]))
      .title_top(title_right)
      .title_bottom(Line::from(fg_span(counter, palette.subtle)).alignment(Alignment::Right));

   let inner = block.inner(area);
   frame.render_widget(block, area);
   if inner.width < 12 || inner.height < 2 {
      return;
   }

   let inspected = view.inspected_proc.map(|cached| {
      snapshot
         .procs
         .iter()
         .find(|proc| proc.pid == cached.pid)
         .map_or((cached, true), |live| (live, false))
   });
   let [inspect_area, table_area] = Layout::vertical([
      Constraint::Length(if inspected.is_some() { 4 } else { 0 }),
      Constraint::Min(2),
   ])
   .areas(inner);
   if let Some((proc_info, exited)) = inspected {
      render_proc_inspector(
         frame,
         inspect_area,
         proc_info,
         exited,
         view.record.cwd_cache.as_ref(),
         palette,
      );
   }
   render_proc_table(frame, table_area, snapshot, view);
}

fn render_proc_table(
   frame: &mut Frame,
   table_area: Rect,
   snapshot: &HostSnapshot,
   view: &mut DetailView<'_>,
) {
   let palette = view.theme;
   view.hitboxes.proc_rows_area = table_rows_rect(table_area);
   let wide = table_area.width >= 64;
   let selected_idx = view.proc_table_state.selected();

   let right_hdr = |label: &'static str| Cell::from(Line::from(label).alignment(Alignment::Right));
   let mut headers = vec![right_hdr("Pid:"), Cell::from("Program:")];
   let mut widths = vec![
      Constraint::Length(7),
      if wide {
         Constraint::Length(16)
      } else {
         Constraint::Min(12)
      },
   ];
   if wide {
      headers.extend([
         Cell::from("Command:"),
         right_hdr("Thr:"),
         Cell::from("User:"),
      ]);
      widths.extend([
         Constraint::Min(14),
         Constraint::Length(4),
         Constraint::Length(9),
      ]);
   }
   headers.extend([right_hdr("Mem:"), right_hdr("Cpu%")]);
   widths.extend([Constraint::Length(7), Constraint::Length(6)]);

   let cpu_divisor = view
      .proc_cpu_scale
      .divisor(view.record.metrics.info().map_or(1, |info| info.cpu_cores));
   let mem_total_bytes = snapshot.mem.total_bytes;
   let rows: Vec<Row<'static>> = view
      .proc_rows
      .iter()
      .enumerate()
      .filter_map(|(row_idx, proc_row)| {
         let raw_proc = snapshot.procs.get(proc_row.proc_index)?;
         Some(proc_row_widget(
            raw_proc,
            &ProcRowContext {
               host_name: None,
               prefix: &proc_row.prefix,
               cpu_divisor,
               mem_total_bytes,
               wide,
               selected: selected_idx == Some(row_idx),
            },
            palette,
         ))
      })
      .collect();

   let table = Table::new(rows, widths)
      .header(Row::new(headers).style(theme::bold(palette.fg)))
      .row_highlight_style(palette.selected_row())
      .highlight_symbol(Line::from(bold_span("\u{25b8} ", palette.accent)))
      .highlight_spacing(HighlightSpacing::Always)
      .column_spacing(1);
   frame.render_stateful_widget(table, table_area, view.proc_table_state);
   view.hitboxes.proc_offset = view.proc_table_state.offset();
}

fn render_proc_inspector(
   frame: &mut Frame,
   area: Rect,
   proc_info: &RawProc,
   exited: bool,
   cwd_cache: Option<&CachedCwd>,
   palette: &Theme,
) {
   let cwd = match cwd_cache {
      Some(cached) if cached.pid == proc_info.pid => {
         cached.path.as_deref().unwrap_or("(unavailable)").to_owned()
      },
      _ => String::from(if exited { "(exited)" } else { "loading..." }),
   };
   let state_span = if exited {
      bold_span("exited ", palette.status_err)
   } else {
      fg_span(format!("{} ", proc_info.state), palette.fg)
   };
   let lines = vec![
      Line::from(vec![
         fg_span("PID ", palette.muted),
         bold_span(format!("{} ", proc_info.pid), palette.status_warn),
         fg_span("PPID ", palette.muted),
         fg_span(format!("{} ", proc_info.ppid), palette.fg),
         fg_span("USER ", palette.muted),
         fg_span(format!("{} ", proc_info.user), palette.net_rx.mid),
         fg_span("STATE ", palette.muted),
         state_span,
         fg_span("THR ", palette.muted),
         fg_span(format!("{} ", proc_info.threads), palette.fg),
         fg_span("RSS ", palette.muted),
         fg_span(
            format!("{} ", format_bytes(proc_info.rss_bytes)),
            palette.accent,
         ),
         fg_span("VSZ ", palette.muted),
         fg_span(format_bytes(proc_info.vsz_bytes), palette.subtle),
      ]),
      Line::from(vec![
         bold_span("CWD ", palette.net_rx.mid),
         fg_span(cwd, palette.fg),
      ]),
      Line::from(vec![
         bold_span("CMD ", palette.accent),
         fg_span(proc_info.cmd.clone(), palette.subtle),
      ]),
      section_divider("", usize::from(area.width), palette),
   ];
   frame.render_widget(Paragraph::new(lines), area);
}
