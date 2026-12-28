use std::time::Instant;

use ratatui::{
   Frame,
   layout::{
      Constraint,
      Layout,
      Rect,
   },
   style::{
      Color,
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
      ConnectionState,
      GpuPowerState,
      HostSortKey,
   },
   ui::{
      app::HostRecord,
      format::{
         average_u16,
         format_bytes,
         format_load,
         format_rate,
         format_temp,
         format_tenths,
         format_uptime,
         sparkline_str,
      },
      theme,
   },
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortOrder {
   Ascending,
   Descending,
}

impl SortOrder {
   #[must_use]
   pub const fn flipped(self) -> Self {
      match self {
         Self::Ascending => Self::Descending,
         Self::Descending => Self::Ascending,
      }
   }
}

/// Immutable inputs needed to draw the fleet overview.
pub struct OverviewView<'view> {
   pub records:          &'view [HostRecord],
   pub visible_indices:  &'view [usize],
   pub selected:         usize,
   pub sort_key:         HostSortKey,
   pub sort_order:       SortOrder,
   pub hidden_count:     usize,
   pub filter_active:    bool,
   pub filter_text:      &'view str,
   pub paused:           bool,
   pub poll_interval_ms: u64,
   pub table_state:      &'view mut TableState,
}

/// Draws the multi-host fleet overview screen.
pub fn render_overview(frame: &mut Frame, area: Rect, view: &mut OverviewView<'_>) {
   let chunks = Layout::vertical([
      Constraint::Length(3),
      Constraint::Min(3),
      Constraint::Length(1),
      Constraint::Length(u16::from(view.filter_active)),
   ])
   .split(area);

   render_summary_bar(frame, chunks[0], view);
   render_host_table(frame, chunks[1], view);
   render_hint_bar(frame, chunks[2], view);
   if view.filter_active {
      render_filter_bar(frame, chunks[3], view);
   }
}

fn render_summary_bar(frame: &mut Frame, area: Rect, view: &OverviewView<'_>) {
   let mut online = 0_usize;
   let mut stale = 0_usize;
   let mut offline = 0_usize;
   let mut cpu_samples = Vec::new();
   let mut mem_used = 0_u64;
   let mut mem_total = 0_u64;
   let mut net_rx = 0_u64;
   let mut net_tx = 0_u64;
   let mut active_gpus = 0_usize;

   for record in view.records {
      match record.state {
         ConnectionState::Online => online += 1,
         ConnectionState::Stale => stale += 1,
         ConnectionState::Offline(_) | ConnectionState::Reconnecting(_) => offline += 1,
         ConnectionState::Connecting => {},
      }
      if let Some(snapshot) = record.metrics.snapshot() {
         cpu_samples.push(snapshot.cpu_total.total_tenths);
         mem_used = mem_used.saturating_add(snapshot.mem.used_bytes);
         mem_total = mem_total.saturating_add(snapshot.mem.total_bytes);
         net_rx = net_rx.saturating_add(snapshot.net_total_rx_bps);
         net_tx = net_tx.saturating_add(snapshot.net_total_tx_bps);
         active_gpus += snapshot
            .gpus
            .iter()
            .filter(|gpu| gpu.power_state == GpuPowerState::Active)
            .count();
      }
   }

   let fleet_cpu = average_u16(&cpu_samples);
   let total = view.records.len();
   let mut spans = vec![
      Span::styled(
         " swarm ",
         theme::foreground(theme::IRIS).add_modifier(Modifier::BOLD),
      ),
      Span::styled(format!(" {online} online "), theme::foreground(theme::FOAM)),
      Span::styled(format!(" {stale} stale "), theme::foreground(theme::GOLD)),
      Span::styled(
         format!(" {offline} offline "),
         theme::foreground(theme::LOVE),
      ),
      Span::styled(format!(" {total} total "), theme::foreground(theme::SUBTLE)),
      Span::styled(
         format!("CPU {} ", format_tenths(fleet_cpu)),
         theme::foreground(theme::pct_color(fleet_cpu)),
      ),
      Span::styled(
         format!("RAM {}/{}", format_bytes(mem_used), format_bytes(mem_total)),
         theme::foreground(theme::SUBTLE),
      ),
      Span::styled(
         format!(" ↓{} ↑{}", format_rate(net_rx), format_rate(net_tx)),
         theme::foreground(theme::FOAM),
      ),
      Span::styled(
         format!(" GPU {active_gpus} "),
         theme::foreground(theme::IRIS),
      ),
      Span::styled(
         format!(" poll {}ms ", view.poll_interval_ms),
         theme::foreground(theme::MUTED),
      ),
   ];
   if view.paused {
      spans.push(Span::styled(
         "[PAUSED] ",
         theme::foreground(theme::LOVE).add_modifier(Modifier::BOLD),
      ));
   }
   if view.filter_active || !view.filter_text.is_empty() {
      spans.push(Span::styled(
         format!("[filter:{}] ", view.filter_text),
         theme::foreground(theme::GOLD),
      ));
   }

   let block = Block::bordered()
      .border_type(BorderType::Rounded)
      .border_style(theme::foreground(theme::HIGHLIGHT_MED))
      .title("fleet");
   let paragraph = Paragraph::new(Line::from(spans)).block(block);
   frame.render_widget(paragraph, area);
}

fn render_host_table(frame: &mut Frame, area: Rect, view: &mut OverviewView<'_>) {
   let header = Row::new(vec![
      " ", "HOST", "ARCH", "CPU", "LOAD", "MEM", "NET", "DISK", "TEMP/GPU", "UPTIME",
   ])
   .style(theme::foreground(theme::MUTED).add_modifier(Modifier::BOLD));

   let mut rows = Vec::new();
   for (row_index, host_index) in view.visible_indices.iter().enumerate() {
      let Some(record) = view.records.get(*host_index) else {
         continue;
      };
      let is_selected = row_index == view.selected;
      rows.push(build_host_row(record, is_selected));
   }

   if rows.is_empty() {
      let message = if view.visible_indices.is_empty() {
         "no hosts match the current filter"
      } else {
         "no hosts available"
      };
      let block = Block::bordered()
         .border_type(BorderType::Rounded)
         .border_style(theme::foreground(theme::PINE))
         .title(" hosts ");
      frame.render_widget(Paragraph::new(message).block(block), area);
      return;
   }

   let hidden_note = if view.hidden_count > 0 {
      format!(" hosts (+{} hidden) ", view.hidden_count)
   } else {
      String::from(" hosts ")
   };
   let sort_arrow = match view.sort_order {
      SortOrder::Descending => "\u{25bc}",
      SortOrder::Ascending => "\u{25b2}",
   };
   let sort_note = format!(" sort:{} {sort_arrow} ", view.sort_key.label());
   let table = Table::new(rows, [
      Constraint::Length(2),
      Constraint::Min(12),
      Constraint::Length(8),
      Constraint::Length(20),
      Constraint::Length(7),
      Constraint::Length(20),
      Constraint::Length(22),
      Constraint::Length(18),
      Constraint::Length(16),
      Constraint::Min(10),
   ])
   .header(header)
   .block(
      Block::bordered()
         .border_type(BorderType::Rounded)
         .border_style(theme::foreground(theme::PINE))
         .title(hidden_note)
         .title_top(sort_note),
   )
   .row_highlight_style(theme::selected_row())
   .column_spacing(1);
   frame.render_stateful_widget(table, area, view.table_state);
}

fn build_host_row(record: &HostRecord, is_selected: bool) -> Row<'static> {
   let (dot, dot_style) = theme::status_style(&record.state);
   let base_style = if is_selected {
      theme::selected_row()
   } else {
      Style::new()
   };

   let host_spans = build_host_name_spans(record, base_style);
   let arch = record
      .metrics
      .info()
      .map(|info| info.arch.clone())
      .or_else(|| record.spec.arch_hint.clone())
      .unwrap_or_else(|| String::from("?"));

   let (cpu_text, cpu_spark, cpu_color) = record.metrics.snapshot().map_or_else(
      || (String::from("--"), String::from("        "), theme::MUTED),
      |snapshot| {
         let tenths = snapshot.cpu_total.total_tenths;
         let history: Vec<u16> = record.metrics.history().cpu_tenths.iter().collect();
         let spark = sparkline_str(&history, 1000, 8);
         (format_tenths(tenths), spark, theme::pct_color(tenths))
      },
   );

   let (load_text, mem_text, net_text, disk_text, temp_gpu_text, temp_color, uptime_text) =
      build_host_metrics_columns(record);

   let cells = [
      Cell::from(Span::styled(dot.to_string(), dot_style)),
      Cell::from(Line::from(host_spans)),
      Cell::from(Span::styled(arch, theme::foreground(theme::SUBTLE))),
      Cell::from(Line::from(vec![
         Span::styled(cpu_text, theme::foreground(cpu_color)),
         Span::styled(" ", base_style),
         Span::styled(cpu_spark, theme::foreground(cpu_color)),
      ])),
      Cell::from(Span::styled(load_text, theme::foreground(theme::SUBTLE))),
      Cell::from(Span::styled(mem_text, base_style)),
      Cell::from(Span::styled(net_text, theme::foreground(theme::FOAM))),
      Cell::from(Span::styled(disk_text, theme::foreground(theme::SUBTLE))),
      Cell::from(Span::styled(temp_gpu_text, theme::foreground(temp_color))),
      Cell::from(Span::styled(uptime_text, theme::foreground(theme::MUTED))),
   ];
   Row::new(cells).style(base_style)
}

fn build_host_name_spans(record: &HostRecord, base_style: Style) -> Vec<Span<'static>> {
   let mut host_spans = vec![Span::styled(record.spec.name.clone(), base_style)];
   if record.spec.is_local {
      host_spans.push(Span::styled(" [local]", theme::foreground(theme::IRIS)));
      return host_spans;
   }
   if let Some(label) = record.spec.label.as_ref() {
      host_spans.push(Span::styled(
         format!(" [{label}]"),
         theme::foreground(theme::GOLD),
      ));
   }
   host_spans
}

fn build_host_metrics_columns(
   record: &HostRecord,
) -> (String, String, String, String, String, Color, String) {
   record.metrics.snapshot().map_or_else(
      || {
         let reason = match record.state {
            ConnectionState::Offline(ref reason_text) => reason_text.clone(),
            ConnectionState::Reconnecting(info) => {
               let remaining = info.next_retry.saturating_duration_since(Instant::now());
               let secs = remaining.as_secs();
               record.last_error.as_deref().map_or_else(
                  || format!("retry {secs}s"),
                  |err_text| format!("retry {secs}s: {err_text}"),
               )
            },
            ConnectionState::Connecting => String::from("connecting..."),
            ConnectionState::Online | ConnectionState::Stale => String::from("no data"),
         };
         (
            String::from("--"),
            String::from("--"),
            String::from("--"),
            String::from("--"),
            String::from("--"),
            theme::MUTED,
            reason,
         )
      },
      |snapshot| {
         let load = format_load(snapshot.load.one_hundredths);
         let mem = format!(
            "{}/{} {}",
            format_bytes(snapshot.mem.used_bytes),
            format_bytes(snapshot.mem.total_bytes),
            format_tenths(snapshot.mem.used_tenths)
         );
         let net = format!(
            "\u{2193}{} \u{2191}{}",
            format_rate(snapshot.net_total_rx_bps),
            format_rate(snapshot.net_total_tx_bps)
         );
         let disk = format!(
            "R{} W{}",
            format_rate(snapshot.disk_total_read_bps),
            format_rate(snapshot.disk_total_write_bps)
         );
         let gpu_summary = snapshot.gpus.first().map(|gpu| {
            match gpu.power_state {
               GpuPowerState::Suspended => String::from("zzz"),
               GpuPowerState::Active => {
                  gpu.busy_tenths
                     .map_or_else(|| String::from("--"), format_tenths)
               },
            }
         });
         let temp_gpu = match (snapshot.cpu_temp_milli, gpu_summary) {
            (Some(temp), Some(gpu_text)) => format!("{} | {gpu_text}", format_temp(temp)),
            (Some(temp), None) => format_temp(temp),
            (None, Some(gpu_text)) => format!("GPU {gpu_text}"),
            (None, None) => String::from("--"),
         };
         let temp_color = snapshot
            .cpu_temp_milli
            .map_or(theme::ROSE, theme::temp_color);
         let uptime = snapshot
            .load
            .uptime_secs
            .map_or_else(|| String::from("--"), format_uptime);
         (load, mem, net, disk, temp_gpu, temp_color, uptime)
      },
   )
}

fn render_hint_bar(frame: &mut Frame, area: Rect, view: &OverviewView<'_>) {
   let hint = if view.filter_active {
      " type to filter  Enter apply  Esc cancel "
   } else {
      " j/k move  Enter detail  s/S sort  / filter  h hidden  r reconnect  R reconnect all  Space \
       pause  ? help  q quit "
   };
   let paragraph = Paragraph::new(hint).style(theme::foreground(theme::MUTED));
   frame.render_widget(paragraph, area);
}

fn render_filter_bar(frame: &mut Frame, area: Rect, view: &OverviewView<'_>) {
   let text = format!(" /{} ", view.filter_text);
   let paragraph = Paragraph::new(text).style(theme::foreground(theme::GOLD));
   frame.render_widget(paragraph, area);
}
