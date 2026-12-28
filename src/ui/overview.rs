use std::time::Instant;

use ratatui::{
   Frame,
   layout::{
      Alignment,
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
      HostSnapshot,
      HostSortKey,
      TransportKind,
   },
   ui::{
      app::HostRecord,
      format::{
         average_u16,
         format_bytes,
         format_bytes_short,
         format_load,
         format_rate,
         format_rtt,
         format_temp,
         format_tenths,
         format_uptime,
         meter_bar_spans,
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

#[derive(Debug, Clone, Copy, Default)]
pub struct OverviewHitbox {
   pub table_rows_area: Rect,
   pub scroll_offset:   usize,
}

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
   pub toast:            Option<&'view str>,
   pub table_state:      &'view mut TableState,
   pub hitbox:           &'view mut OverviewHitbox,
}

pub fn render_overview(frame: &mut Frame, area: Rect, view: &mut OverviewView<'_>) {
   let chunks = Layout::vertical([
      Constraint::Length(3),
      Constraint::Min(4),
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

struct FleetSummary {
   online:      usize,
   stale:       usize,
   offline:     usize,
   fleet_cpu:   u16,
   mem_used:    u64,
   mem_total:   u64,
   net_rx:      u64,
   net_tx:      u64,
   active_gpus: usize,
   qsh_count:   usize,
}

fn compute_fleet_summary(records: &[HostRecord]) -> FleetSummary {
   let mut online = 0_usize;
   let mut stale = 0_usize;
   let mut offline = 0_usize;
   let mut cpu_samples = Vec::new();
   let mut mem_used = 0_u64;
   let mut mem_total = 0_u64;
   let mut net_rx = 0_u64;
   let mut net_tx = 0_u64;
   let mut active_gpus = 0_usize;
   let mut qsh_count = 0_usize;

   for record in records {
      if !record.spec.is_local && record.spec.transport == TransportKind::Qsh {
         qsh_count += 1;
      }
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

   FleetSummary {
      online,
      stale,
      offline,
      fleet_cpu: average_u16(&cpu_samples),
      mem_used,
      mem_total,
      net_rx,
      net_tx,
      active_gpus,
      qsh_count,
   }
}

fn render_summary_bar(frame: &mut Frame, area: Rect, view: &OverviewView<'_>) {
   let summary = compute_fleet_summary(view.records);
   let total = view.records.len();
   let mut left_spans = vec![
      Span::styled(" swarm ", theme::bold(theme::IRIS)),
      Span::styled(" \u{2502} ", theme::foreground(theme::HIGHLIGHT_MED)),
      Span::styled(
         format!("\u{25cf} {} up", summary.online),
         theme::foreground(theme::FOAM),
      ),
   ];
   if summary.stale > 0 {
      left_spans.push(Span::styled(
         format!("  \u{25d0} {} stale", summary.stale),
         theme::foreground(theme::GOLD),
      ));
   }
   left_spans.push(Span::styled(
      format!("  \u{2715} {} down", summary.offline),
      theme::foreground(if summary.offline > 0 {
         theme::LOVE
      } else {
         theme::MUTED
      }),
   ));
   left_spans.push(Span::styled(
      format!("  ({total})"),
      theme::foreground(theme::MUTED),
   ));
   left_spans.push(Span::styled(
      " \u{2502} ",
      theme::foreground(theme::HIGHLIGHT_MED),
   ));
   left_spans.push(Span::styled("CPU ", theme::foreground(theme::MUTED)));
   left_spans.push(Span::styled(
      format_tenths(summary.fleet_cpu),
      theme::bold(theme::pct_color(summary.fleet_cpu)),
   ));
   left_spans.push(Span::styled("  RAM ", theme::foreground(theme::MUTED)));
   left_spans.push(Span::styled(
      format!(
         "{}/{}",
         format_bytes(summary.mem_used),
         format_bytes(summary.mem_total)
      ),
      theme::foreground(theme::TEXT),
   ));
   left_spans.push(Span::styled(
      format!("  \u{2193}{}", format_rate(summary.net_rx)),
      theme::foreground(theme::FOAM),
   ));
   left_spans.push(Span::styled(
      format!(" \u{2191}{}", format_rate(summary.net_tx)),
      theme::foreground(theme::ROSE),
   ));
   if summary.active_gpus > 0 {
      left_spans.push(Span::styled(
         format!("  GPU {}", summary.active_gpus),
         theme::foreground(theme::IRIS),
      ));
   }

   let mut right_spans = Vec::new();
   if summary.qsh_count > 0 {
      let badge = if cfg!(feature = "quicsh") {
         "[quicsh] "
      } else {
         "[qsh] "
      };
      right_spans.push(Span::styled(badge, theme::foreground(theme::IRIS)));
   }
   if view.paused {
      right_spans.push(Span::styled("[PAUSED] ", theme::bold(theme::LOVE)));
   }
   if view.filter_active || !view.filter_text.is_empty() {
      right_spans.push(Span::styled(
         format!("[/{}] ", view.filter_text),
         theme::foreground(theme::GOLD),
      ));
   }
   right_spans.push(Span::styled(
      format!("{}ms ", view.poll_interval_ms),
      theme::foreground(theme::MUTED),
   ));

   let block = Block::bordered()
      .border_type(BorderType::Rounded)
      .border_style(theme::foreground(theme::HIGHLIGHT_MED))
      .title(Line::from(Span::styled(
         " fleet ",
         theme::foreground(theme::SUBTLE),
      )))
      .title_top(Line::from(right_spans).alignment(Alignment::Right));
   frame.render_widget(Paragraph::new(Line::from(left_spans)).block(block), area);
}

fn render_host_table(frame: &mut Frame, area: Rect, view: &mut OverviewView<'_>) {
   let header = Row::new([
      Cell::from(" "),
      Cell::from("HOST"),
      Cell::from("ARCH"),
      Cell::from(Line::from("CPU").alignment(Alignment::Right)),
      Cell::from(Line::from("LOAD").alignment(Alignment::Right)),
      Cell::from("MEM"),
      Cell::from("NET"),
      Cell::from("DISK"),
      Cell::from("TEMP / GPU"),
      Cell::from("UPTIME / STATUS"),
   ])
   .style(theme::foreground(theme::MUTED).add_modifier(Modifier::BOLD));

   let mut rows = Vec::with_capacity(view.visible_indices.len());
   let mut up_count = 0_usize;
   let mut down_count = 0_usize;
   for (row_index, host_index) in view.visible_indices.iter().enumerate() {
      let Some(record) = view.records.get(*host_index) else {
         continue;
      };
      if record.is_reachable() {
         up_count += 1;
      } else {
         down_count += 1;
      }
      let is_selected = row_index == view.selected;
      rows.push(build_host_row(record, is_selected));
   }

   let title_left = if view.hidden_count > 0 {
      format!(
         " hosts ({up_count} up, {down_count} down, +{} hidden) ",
         view.hidden_count
      )
   } else {
      format!(" hosts ({up_count} up, {down_count} down) ")
   };
   let sort_arrow = match view.sort_order {
      SortOrder::Descending => "\u{25bc}",
      SortOrder::Ascending => "\u{25b2}",
   };
   let title_right = format!(" sort:{} {sort_arrow} ", view.sort_key.label());

   let block = Block::bordered()
      .border_type(BorderType::Rounded)
      .border_style(theme::foreground(theme::PINE))
      .title(Line::from(Span::styled(
         title_left,
         theme::foreground(theme::FOAM),
      )))
      .title_top(
         Line::from(Span::styled(title_right, theme::foreground(theme::SUBTLE)))
            .alignment(Alignment::Right),
      );

   let inner = block.inner(area);
   view.hitbox.table_rows_area = Rect {
      x:      inner.x,
      y:      inner.y.saturating_add(1),
      width:  inner.width,
      height: inner.height.saturating_sub(1),
   };

   if rows.is_empty() {
      let message = "no hosts match the current filter";
      frame.render_widget(
         Paragraph::new(message)
            .style(theme::foreground(theme::MUTED))
            .block(block),
         area,
      );
      view.hitbox.scroll_offset = 0;
      return;
   }

   let table = Table::new(rows, [
      Constraint::Length(2),
      Constraint::Min(15),
      Constraint::Length(8),
      Constraint::Length(16),
      Constraint::Length(6),
      Constraint::Length(28),
      Constraint::Length(21),
      Constraint::Length(20),
      Constraint::Length(16),
      Constraint::Min(18),
   ])
   .header(header)
   .block(block)
   .row_highlight_style(theme::selected_row())
   .column_spacing(1);
   frame.render_stateful_widget(table, area, view.table_state);
   view.hitbox.scroll_offset = view.table_state.offset();
}

fn build_host_row(record: &HostRecord, is_selected: bool) -> Row<'static> {
   let (dot, dot_style) = theme::status_style(&record.state);
   let reachable = record.is_reachable();
   let base_style = if is_selected {
      theme::selected_row()
   } else if reachable {
      theme::foreground(theme::TEXT)
   } else {
      theme::dimmed(theme::MUTED)
   };

   let host_spans = build_host_name_spans(record, reachable, is_selected);
   let arch = record
      .metrics
      .info()
      .map(|info| info.arch.clone())
      .or_else(|| record.spec.arch_hint.clone())
      .unwrap_or_else(|| String::from("-"));

   let cpu_cell = build_cpu_cell(record, base_style);
   let cols = build_host_metrics_cells(record, reachable);

   let cells = [
      Cell::from(Span::styled(dot.to_string(), dot_style)),
      Cell::from(Line::from(host_spans)),
      Cell::from(Span::styled(
         arch,
         if reachable {
            theme::foreground(theme::SUBTLE)
         } else {
            theme::dimmed(theme::MUTED)
         },
      )),
      cpu_cell,
      cols.load,
      cols.mem,
      cols.net,
      cols.disk,
      cols.temp_gpu,
      cols.status,
   ];
   Row::new(cells).style(base_style)
}

fn build_host_name_spans(
   record: &HostRecord,
   reachable: bool,
   is_selected: bool,
) -> Vec<Span<'static>> {
   let name_style = if is_selected {
      theme::bold(theme::IRIS)
   } else if reachable {
      theme::foreground(theme::TEXT)
   } else {
      theme::dimmed(theme::MUTED)
   };
   let mut spans = vec![Span::styled(record.spec.name.clone(), name_style)];
   let badge = if record.spec.is_local {
      Some((" [local]", theme::IRIS))
   } else if record.spec.transport == TransportKind::Qsh {
      Some((" [qsh]", theme::PINE))
   } else {
      None
   };
   if let Some((text, color)) = badge {
      spans.push(Span::styled(text, theme::foreground(color)));
   }
   if let Some(label) = record.spec.label.as_ref() {
      spans.push(Span::styled(
         format!(" [{label}]"),
         theme::foreground(theme::GOLD),
      ));
   }
   spans
}

fn build_cpu_cell(record: &HostRecord, base_style: Style) -> Cell<'static> {
   record.metrics.snapshot().map_or_else(
      || {
         Cell::from(
            Line::from(Span::styled("--", theme::dimmed(theme::MUTED))).alignment(Alignment::Right),
         )
      },
      |snapshot| {
         let tenths = snapshot.cpu_total.total_tenths;
         let history: Vec<u16> = record.metrics.history().cpu_tenths.iter().collect();
         let spark = sparkline_str(&history, 1000, 8);
         let color = theme::pct_color(tenths);
         Cell::from(
            Line::from(vec![
               Span::styled(
                  format!("{:>6}", format_tenths(tenths)),
                  theme::foreground(color),
               ),
               Span::styled(" ", base_style),
               Span::styled(spark, theme::foreground(color)),
            ])
            .alignment(Alignment::Right),
         )
      },
   )
}

struct MetricCells {
   load:     Cell<'static>,
   mem:      Cell<'static>,
   net:      Cell<'static>,
   disk:     Cell<'static>,
   temp_gpu: Cell<'static>,
   status:   Cell<'static>,
}

fn build_host_metrics_cells(record: &HostRecord, reachable: bool) -> MetricCells {
   record.metrics.snapshot().map_or_else(
      || {
         let dash = Cell::from(Span::styled("--", theme::dimmed(theme::MUTED)));
         let dash_right = Cell::from(
            Line::from(Span::styled("--", theme::dimmed(theme::MUTED))).alignment(Alignment::Right),
         );
         let (status_text, status_color) = offline_status_text(record);
         MetricCells {
            load:     dash_right,
            mem:      dash.clone(),
            net:      dash.clone(),
            disk:     dash.clone(),
            temp_gpu: dash,
            status:   Cell::from(Span::styled(status_text, theme::foreground(status_color))),
         }
      },
      |snapshot| {
         let load = Cell::from(
            Line::from(Span::styled(
               format_load(snapshot.load.one_hundredths),
               theme::foreground(theme::SUBTLE),
            ))
            .alignment(Alignment::Right),
         );

         let (mem_filled, mem_empty) = meter_bar_spans(snapshot.mem.used_tenths, 6);
         let mem_text = format!(
            " {}/{} {:>5}",
            format_bytes_short(snapshot.mem.used_bytes),
            format_bytes_short(snapshot.mem.total_bytes),
            format_tenths(snapshot.mem.used_tenths),
         );
         let mem = Cell::from(Line::from(vec![
            mem_filled,
            mem_empty,
            Span::styled(mem_text, theme::foreground(theme::TEXT)),
         ]));

         let net = Cell::from(Line::from(vec![
            Span::styled(
               format!("\u{2193}{:<8}", format_rate(snapshot.net_total_rx_bps)),
               theme::foreground(theme::FOAM),
            ),
            Span::styled(
               format!(" \u{2191}{}", format_rate(snapshot.net_total_tx_bps)),
               theme::foreground(theme::ROSE),
            ),
         ]));

         let disk = Cell::from(Line::from(vec![
            Span::styled(
               format!("R{:<8}", format_rate(snapshot.disk_total_read_bps)),
               theme::foreground(theme::FOAM),
            ),
            Span::styled(
               format!(" W{}", format_rate(snapshot.disk_total_write_bps)),
               theme::foreground(theme::GOLD),
            ),
         ]));

         let temp_gpu = build_temp_gpu_cell(snapshot);

         let uptime = snapshot
            .load
            .uptime_secs
            .map_or_else(|| String::from("--"), format_uptime);
         let status_style = if reachable {
            theme::foreground(theme::SUBTLE)
         } else {
            theme::foreground(theme::GOLD)
         };
         let status = match record.rtt_micros {
            Some(micros) if reachable => {
               Cell::from(Line::from(vec![
                  Span::styled(uptime, status_style),
                  Span::styled(
                     format!("  {}", format_rtt(micros)),
                     theme::foreground(theme::FOAM),
                  ),
               ]))
            },
            Some(_) | None => Cell::from(Span::styled(uptime, status_style)),
         };

         MetricCells {
            load,
            mem,
            net,
            disk,
            temp_gpu,
            status,
         }
      },
   )
}

fn build_temp_gpu_cell(snapshot: &HostSnapshot) -> Cell<'static> {
   let mut spans = Vec::new();
   if let Some(temp) = snapshot.cpu_temp_milli {
      spans.push(Span::styled(
         format_temp(temp),
         theme::foreground(theme::temp_color(temp)),
      ));
   }
   if let Some(gpu) = snapshot.gpus.first() {
      if !spans.is_empty() {
         spans.push(Span::styled(" | ", theme::foreground(theme::HIGHLIGHT_MED)));
      }
      match gpu.power_state {
         GpuPowerState::Suspended => {
            spans.push(Span::styled("zzz", theme::dimmed(theme::MUTED)));
         },
         GpuPowerState::Active => {
            let busy = gpu.busy_tenths.unwrap_or(0);
            spans.push(Span::styled(
               format_tenths(busy),
               theme::foreground(theme::pct_color(busy)),
            ));
         },
      }
   }
   if spans.is_empty() {
      spans.push(Span::styled("--", theme::foreground(theme::MUTED)));
   }
   Cell::from(Line::from(spans))
}

fn offline_status_text(record: &HostRecord) -> (String, Color) {
   match record.state {
      ConnectionState::Offline(ref reason) => {
         let clean = theme::clean_error(reason);
         (format!("offline: {clean}"), theme::LOVE)
      },
      ConnectionState::Reconnecting(info) => {
         let remaining = info.next_retry.saturating_duration_since(Instant::now());
         let secs = remaining.as_secs();
         let attempt = info.attempt;
         let text = record.last_error.as_deref().map_or_else(
            || format!("retry {attempt}/3 in {secs}s"),
            |err| format!("retry {attempt}/3 ({secs}s): {}", theme::clean_error(err)),
         );
         (text, theme::GOLD)
      },
      ConnectionState::Connecting => (String::from("connecting..."), theme::MUTED),
      ConnectionState::Online | ConnectionState::Stale => {
         (String::from("waiting..."), theme::MUTED)
      },
   }
}

fn render_hint_bar(frame: &mut Frame, area: Rect, view: &OverviewView<'_>) {
   if let Some(toast) = view.toast {
      let line = Line::from(vec![
         Span::styled(" ! ", theme::bold(theme::GOLD)),
         Span::styled(toast, theme::foreground(theme::TEXT)),
      ]);
      frame.render_widget(Paragraph::new(line), area);
      return;
   }
   let hint = if view.filter_active {
      " type to filter  Enter apply  Esc cancel "
   } else {
      " j/k move  Enter/click detail  s/S sort  / filter  h hidden  r retry  R retry all  Space \
       pause  ? help  q quit "
   };
   frame.render_widget(
      Paragraph::new(hint).style(theme::foreground(theme::MUTED)),
      area,
   );
}

fn render_filter_bar(frame: &mut Frame, area: Rect, view: &OverviewView<'_>) {
   let text = format!(" /{} ", view.filter_text);
   frame.render_widget(
      Paragraph::new(text).style(theme::foreground(theme::GOLD)),
      area,
   );
}
