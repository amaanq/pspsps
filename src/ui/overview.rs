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
         braille_spark_str,
         format_bytes,
         format_bytes_short,
         format_load,
         format_rate,
         format_rtt,
         format_temp,
         format_tenths,
         format_uptime,
      },
      theme::{
         self,
         MeterPalette,
         Theme,
      },
      widgets::{
         bold_span,
         cell_left,
         cell_right,
         dim_span,
         fg_span,
         interval_pill_spans,
         meter_bar_gradient,
         render_filter_bar,
         render_hint_or_toast,
         rounded_block,
         row_counter,
         table_rows_rect,
      },
   },
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SortOrder {
   #[default]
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

   #[must_use]
   pub const fn arrow(self) -> &'static str {
      match self {
         Self::Ascending => "\u{25b2}",
         Self::Descending => "\u{25bc}",
      }
   }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct OverviewHitbox {
   pub table_rows_area: Rect,
   pub scroll_offset:   usize,
   pub interval_dec:    Rect,
   pub interval_inc:    Rect,
}

pub struct OverviewView<'view> {
   pub records:          &'view [HostRecord],
   pub visible_indices:  &'view [usize],
   pub sort_key:         HostSortKey,
   pub sort_order:       SortOrder,
   pub hidden_count:     usize,
   pub hide_offline:     bool,
   pub filter_active:    bool,
   pub filter_text:      &'view str,
   pub paused:           bool,
   pub poll_interval_ms: u64,
   pub toast:            Option<&'view str>,
   pub theme:            &'view Theme,
   pub table_state:      &'view mut TableState,
   pub hitbox:           &'view mut OverviewHitbox,
}

pub fn render_overview(frame: &mut Frame, area: Rect, view: &mut OverviewView<'_>) {
   let [summary_area, table_area, hint_area, filter_area] = Layout::vertical([
      Constraint::Length(3),
      Constraint::Min(4),
      Constraint::Length(1),
      Constraint::Length(u16::from(view.filter_active)),
   ])
   .areas(area);

   render_summary_bar(frame, summary_area, view);
   render_host_table(frame, table_area, view);
   let hint = if view.filter_active {
      " type to filter  Enter apply  Esc cancel "
   } else {
      " j/k move  Enter detail  P procs  p pin  ! shell  \u{2190}/\u{2192} sort  S rev  / filter  \
       o offline  +/- ms  r retry  ? help  q quit "
   };
   render_hint_or_toast(frame, hint_area, view.toast, hint, view.theme);
   if view.filter_active {
      render_filter_bar(frame, filter_area, view.filter_text, view.theme);
   }
}

#[derive(Default)]
struct FleetSummary {
   online:      usize,
   stale:       usize,
   connecting:  usize,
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
   let mut summary = FleetSummary::default();
   let mut cpu_samples = Vec::with_capacity(records.len());

   for record in records {
      if !record.spec.is_local && record.active_transport == TransportKind::Qsh {
         summary.qsh_count += 1;
      }
      match record.state {
         ConnectionState::Online => summary.online += 1,
         ConnectionState::Stale => summary.stale += 1,
         ConnectionState::Connecting => summary.connecting += 1,
         ConnectionState::Offline(_) | ConnectionState::Reconnecting(_) => summary.offline += 1,
      }
      if let Some(snapshot) = record.metrics.snapshot() {
         cpu_samples.push(snapshot.cpu_total.total_tenths);
         summary.mem_used = summary.mem_used.saturating_add(snapshot.mem.used_bytes);
         summary.mem_total = summary.mem_total.saturating_add(snapshot.mem.total_bytes);
         summary.net_rx = summary.net_rx.saturating_add(snapshot.net_total_rx_bps);
         summary.net_tx = summary.net_tx.saturating_add(snapshot.net_total_tx_bps);
         summary.active_gpus += snapshot
            .gpus
            .iter()
            .filter(|gpu| gpu.power_state == GpuPowerState::Active)
            .count();
      }
   }
   summary.fleet_cpu = average_u16(&cpu_samples);
   summary
}

fn render_summary_bar(frame: &mut Frame, area: Rect, view: &mut OverviewView<'_>) {
   let palette = view.theme;
   let summary = compute_fleet_summary(view.records);
   let down_color = if summary.offline > 0 {
      palette.status_err
   } else {
      palette.muted
   };
   let mut left = vec![
      bold_span(" pspsps ", palette.accent),
      fg_span("\u{2502} ", palette.divider),
      fg_span(format!("\u{25cf} {} up", summary.online), palette.status_ok),
   ];
   if summary.stale > 0 {
      left.push(fg_span(
         format!("  \u{25d0} {} stale", summary.stale),
         palette.status_warn,
      ));
   }
   if summary.connecting > 0 {
      left.push(fg_span(
         format!("  \u{25cb} {} conn", summary.connecting),
         palette.subtle,
      ));
   }
   left.extend([
      fg_span(format!("  \u{2715} {} down", summary.offline), down_color),
      fg_span(format!("  ({})", view.records.len()), palette.muted),
      fg_span(" \u{2502} ", palette.divider),
      fg_span("CPU ", palette.muted),
      bold_span(
         format_tenths(summary.fleet_cpu),
         palette.pct_color(summary.fleet_cpu),
      ),
      fg_span("  RAM ", palette.muted),
      fg_span(
         format!(
            "{}/{}",
            format_bytes(summary.mem_used),
            format_bytes(summary.mem_total)
         ),
         palette.fg,
      ),
      fg_span(
         format!("  \u{2193}{}", format_rate(summary.net_rx)),
         palette.net_rx.mid,
      ),
      fg_span(
         format!(" \u{2191}{}", format_rate(summary.net_tx)),
         palette.net_tx.mid,
      ),
   ]);
   if summary.active_gpus > 0 {
      left.push(fg_span(
         format!("  GPU {}", summary.active_gpus),
         palette.accent,
      ));
   }

   let right = summary_right_spans(&summary, area, view);
   view.hitbox.interval_dec = right.dec;
   view.hitbox.interval_inc = right.inc;
   let block = rounded_block(palette.border_fleet)
      .title(Line::from(bold_span(" fleet ", palette.border_fleet)))
      .title_top(Line::from(right.spans).alignment(Alignment::Right));
   frame.render_widget(Paragraph::new(Line::from(left)).block(block), area);
}

struct SummaryRight {
   spans: Vec<Span<'static>>,
   dec:   Rect,
   inc:   Rect,
}

fn summary_right_spans(
   summary: &FleetSummary,
   area: Rect,
   view: &OverviewView<'_>,
) -> SummaryRight {
   let palette = view.theme;
   let mut spans = Vec::new();
   if summary.qsh_count > 0 {
      let badge = if cfg!(feature = "quicsh") {
         "[quicsh] "
      } else {
         "[qsh] "
      };
      spans.push(fg_span(badge, palette.accent));
   }
   if view.hide_offline {
      spans.push(fg_span("[online only] ", palette.status_warn));
   }
   if view.paused {
      spans.push(bold_span("[PAUSED] ", palette.status_err));
   }
   if view.filter_active || !view.filter_text.is_empty() {
      spans.push(fg_span(
         format!("[/{}] ", view.filter_text),
         palette.status_warn,
      ));
   }
   let ms_len = u16::try_from(format!(" {}ms ", view.poll_interval_ms).len()).unwrap_or(0);
   let start_x = area.x.saturating_add(area.width).saturating_sub(8 + ms_len);
   let pills = interval_pill_spans(view.poll_interval_ms, start_x, area.y, " ", palette);
   spans.extend(pills.spans);
   SummaryRight {
      spans,
      dec: pills.dec,
      inc: pills.inc,
   }
}

fn build_host_table_block(
   up_count: usize,
   conn_count: usize,
   down_count: usize,
   row_count: usize,
   view: &OverviewView<'_>,
) -> Block<'static> {
   let palette = view.theme;
   let mut parts = vec![format!("{up_count} up")];
   if conn_count > 0 {
      parts.push(format!("{conn_count} conn"));
   }
   if down_count > 0 {
      parts.push(format!("{down_count} down"));
   }
   if view.hidden_count > 0 {
      parts.push(format!("+{} hidden", view.hidden_count));
   }
   let sort_arrow = view.sort_order.arrow();
   rounded_block(palette.border_mem)
      .title(Line::from(vec![
         bold_span(" hosts ", palette.border_mem),
         fg_span(format!("({}) ", parts.join(", ")), palette.subtle),
      ]))
      .title_top(
         Line::from(vec![
            fg_span(" sort:", palette.muted),
            bold_span(
               format!("{} {sort_arrow} ", view.sort_key.label()),
               palette.border_mem,
            ),
         ])
         .alignment(Alignment::Right),
      )
      .title_bottom(
         Line::from(fg_span(
            row_counter(view.table_state.selected().unwrap_or(0), row_count),
            palette.subtle,
         ))
         .alignment(Alignment::Right),
      )
}

struct OverviewColumnWidths {
   host_name: usize,
   host_col:  usize,
   mem_used:  usize,
   mem_total: usize,
}

fn host_badge(record: &HostRecord, palette: &Theme) -> Option<(&'static str, Color)> {
   if record.spec.is_local {
      Some(("[local]", palette.accent))
   } else if record.pinned {
      Some(("[pin]", palette.status_warn))
   } else if record.active_transport == TransportKind::Qsh {
      Some(("[qsh]", palette.border_net))
   } else {
      None
   }
}

fn compute_overview_layout(view: &OverviewView<'_>) -> OverviewColumnWidths {
   let (mut host_name, mut mem_used, mut mem_total) = (0_usize, 4_usize, 4_usize);
   for &host_index in view.visible_indices {
      let Some(record) = view.records.get(host_index) else {
         continue;
      };
      host_name = host_name.max(record.spec.name.chars().count());
      if let Some(snapshot) = record.metrics.snapshot() {
         mem_used = mem_used.max(format_bytes_short(snapshot.mem.used_bytes).len());
         mem_total = mem_total.max(format_bytes_short(snapshot.mem.total_bytes).len());
      }
   }
   host_name = host_name.min(20);
   let mut host_col = host_name;
   for &host_index in view.visible_indices {
      let Some(record) = view.records.get(host_index) else {
         continue;
      };
      let badge_w = host_badge(record, view.theme).map_or(0, |(text, _)| 1 + text.len());
      let label_w = record
         .spec
         .label
         .as_ref()
         .map_or(0, |label| 3 + label.chars().count());
      let row_w = if badge_w > 0 || label_w > 0 {
         host_name.max(record.spec.name.chars().count()) + badge_w + label_w
      } else {
         record.spec.name.chars().count()
      };
      host_col = host_col.max(row_w);
   }
   OverviewColumnWidths {
      host_name,
      host_col: host_col.clamp(12, 32),
      mem_used,
      mem_total,
   }
}

fn render_host_table(frame: &mut Frame, area: Rect, view: &mut OverviewView<'_>) {
   let palette = view.theme;
   let layout = compute_overview_layout(view);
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
   .style(theme::foreground(palette.subtle).add_modifier(Modifier::BOLD));

   let selected = view.table_state.selected().unwrap_or(0);
   let mut rows = Vec::with_capacity(view.visible_indices.len());
   let (mut up_count, mut conn_count, mut down_count) = (0_usize, 0_usize, 0_usize);
   for (row_index, &host_index) in view.visible_indices.iter().enumerate() {
      let Some(record) = view.records.get(host_index) else {
         continue;
      };
      if record.is_reachable() {
         up_count += 1;
      } else if matches!(record.state, ConnectionState::Connecting) {
         conn_count += 1;
      } else {
         down_count += 1;
      }
      rows.push(build_host_row(
         record,
         row_index == selected,
         palette,
         &layout,
      ));
   }

   let block = build_host_table_block(up_count, conn_count, down_count, rows.len(), view);
   view.hitbox.table_rows_area = table_rows_rect(block.inner(area));
   if rows.is_empty() {
      frame.render_widget(
         Paragraph::new("no hosts match the current filter")
            .style(theme::foreground(palette.muted))
            .block(block),
         area,
      );
      view.hitbox.scroll_offset = 0;
      return;
   }

   let host_col_width = u16::try_from(layout.host_col).unwrap_or(16);
   let mem_col_width = u16::try_from(20 + layout.mem_used + layout.mem_total)
      .unwrap_or(32)
      .max(29);
   let table = Table::new(rows, [
      Constraint::Length(2),
      Constraint::Min(host_col_width),
      Constraint::Length(8),
      Constraint::Length(16),
      Constraint::Length(6),
      Constraint::Length(mem_col_width),
      Constraint::Length(22),
      Constraint::Length(22),
      Constraint::Length(16),
      Constraint::Min(18),
   ])
   .header(header)
   .block(block)
   .row_highlight_style(palette.selected_host_row())
   .column_spacing(2);
   frame.render_stateful_widget(table, area, view.table_state);
   view.hitbox.scroll_offset = view.table_state.offset();
}

fn build_host_row(
   record: &HostRecord,
   is_selected: bool,
   palette: &Theme,
   layout: &OverviewColumnWidths,
) -> Row<'static> {
   let (dot, dot_style) = palette.status_style(&record.state);
   let reachable = record.is_reachable();
   let base_style = if is_selected {
      palette.selected_host_row()
   } else if reachable {
      theme::foreground(palette.fg)
   } else {
      theme::dimmed(palette.muted)
   };
   let arch = record
      .metrics
      .info()
      .map(|info| info.arch.clone())
      .or_else(|| record.spec.arch_hint.clone())
      .unwrap_or_else(|| String::from("-"));
   let arch_style = if reachable {
      theme::foreground(palette.subtle)
   } else {
      theme::dimmed(palette.muted)
   };

   let [load, mem, net, disk, temp_gpu, status] =
      build_host_metrics_cells(record, reachable, palette, layout);
   let indicator = if is_selected {
      Cell::from(Line::from(vec![
         bold_span("\u{25b8}", palette.accent),
         Span::styled(dot.to_string(), dot_style),
      ]))
   } else {
      Cell::from(Line::from(vec![
         Span::raw(" "),
         Span::styled(dot.to_string(), dot_style),
      ]))
   };
   Row::new([
      indicator,
      Cell::from(Line::from(build_host_name_spans(
         record,
         reachable,
         is_selected,
         palette,
         layout.host_name,
      ))),
      cell_left(arch, arch_style),
      build_cpu_cell(record, base_style, palette),
      load,
      mem,
      net,
      disk,
      temp_gpu,
      status,
   ])
   .style(base_style)
}

fn build_host_name_spans(
   record: &HostRecord,
   reachable: bool,
   is_selected: bool,
   palette: &Theme,
   name_width: usize,
) -> Vec<Span<'static>> {
   let name_style = if is_selected {
      theme::bold(palette.accent)
   } else if reachable {
      theme::foreground(palette.fg)
   } else {
      theme::dimmed(palette.muted)
   };
   let badge = host_badge(record, palette);
   let name_text = if badge.is_some() || record.spec.label.is_some() {
      let pad = name_width.saturating_sub(record.spec.name.chars().count());
      format!("{}{}", record.spec.name, " ".repeat(pad))
   } else {
      record.spec.name.clone()
   };
   let mut spans = vec![Span::styled(name_text, name_style)];
   if let Some((text, color)) = badge {
      spans.push(fg_span(format!(" {text}"), color));
   }
   if let Some(label) = record.spec.label.as_ref() {
      spans.push(fg_span(format!(" [{label}]"), palette.status_warn));
   }
   spans
}

fn build_cpu_cell(record: &HostRecord, base_style: Style, palette: &Theme) -> Cell<'static> {
   record.metrics.snapshot().map_or_else(
      || cell_right("--", theme::dimmed(palette.muted)),
      |snapshot| {
         let tenths = snapshot.cpu_total.total_tenths;
         let history = record.metrics.history().cpu_tenths.to_vec();
         let color = palette.pct_color(tenths);
         Cell::from(
            Line::from(vec![
               fg_span(format!("{:>6}", format_tenths(tenths)), color),
               Span::styled(" ", base_style),
               fg_span(braille_spark_str(&history, 1000, 8), color),
            ])
            .alignment(Alignment::Right),
         )
      },
   )
}

fn build_host_metrics_cells(
   record: &HostRecord,
   reachable: bool,
   palette: &Theme,
   layout: &OverviewColumnWidths,
) -> [Cell<'static>; 6] {
   let Some(snapshot) = record.metrics.snapshot() else {
      let dash = cell_left("--", theme::dimmed(palette.muted));
      let (status_text, status_color) = offline_status_text(record, palette);
      return [
         cell_right("--", theme::dimmed(palette.muted)),
         dash.clone(),
         dash.clone(),
         dash.clone(),
         dash,
         cell_left(status_text, theme::foreground(status_color)),
      ];
   };

   let load = cell_right(
      format_load(snapshot.load.one_hundredths),
      theme::foreground(palette.subtle),
   );
   let (used_w, total_w) = (layout.mem_used, layout.mem_total);
   let mut mem_spans = meter_bar_gradient(snapshot.mem.used_tenths, 8, MeterPalette::Cpu, palette);
   mem_spans.push(fg_span(
      format!(
         "  {:>used_w$} / {:>total_w$}",
         format_bytes_short(snapshot.mem.used_bytes),
         format_bytes_short(snapshot.mem.total_bytes),
      ),
      palette.fg,
   ));
   mem_spans.push(fg_span(
      format!(" {:>6}", format_tenths(snapshot.mem.used_tenths)),
      palette.pct_color(snapshot.mem.used_tenths),
   ));

   let net = Cell::from(Line::from(vec![
      fg_span(
         format!("\u{2193} {:>8}", format_rate(snapshot.net_total_rx_bps)),
         palette.net_rx.mid,
      ),
      fg_span(
         format!("  \u{2191} {:>8}", format_rate(snapshot.net_total_tx_bps)),
         palette.net_tx.mid,
      ),
   ]));
   let disk = Cell::from(Line::from(vec![
      fg_span(
         format!("R {:>8}", format_rate(snapshot.disk_total_read_bps)),
         palette.net_rx.mid,
      ),
      fg_span(
         format!("  W {:>8}", format_rate(snapshot.disk_total_write_bps)),
         palette.status_warn,
      ),
   ]));

   let uptime = snapshot
      .load
      .uptime_secs
      .map_or_else(|| String::from("--"), format_uptime);
   let status_color = if reachable {
      palette.subtle
   } else {
      palette.status_warn
   };
   let status = match record.rtt_micros {
      Some(micros) if reachable => {
         Cell::from(Line::from(vec![
            fg_span(format!("{uptime:>7}"), status_color),
            fg_span(format!("  {:>6}", format_rtt(micros)), palette.net_rx.mid),
         ]))
      },
      Some(_) | None => cell_left(format!("{uptime:>7}"), theme::foreground(status_color)),
   };

   [
      load,
      Cell::from(Line::from(mem_spans)),
      net,
      disk,
      build_temp_gpu_cell(snapshot, palette),
      status,
   ]
}

fn build_temp_gpu_cell(snapshot: &HostSnapshot, palette: &Theme) -> Cell<'static> {
   if snapshot.cpu_temp_milli.is_none() && snapshot.gpus.is_empty() {
      return cell_left("    --", theme::foreground(palette.muted));
   }
   let mut spans = vec![snapshot.cpu_temp_milli.map_or_else(
      || fg_span("    --", palette.muted),
      |temp| {
         fg_span(
            format!("{:>6}", format_temp(temp)),
            palette.temp_color(temp),
         )
      },
   )];
   if let Some(gpu) = snapshot.gpus.first() {
      spans.push(fg_span(" \u{2502} ", palette.divider));
      spans.push(match (gpu.power_state, gpu.busy_tenths) {
         (GpuPowerState::Suspended, _) => dim_span("  zzz", palette.muted),
         (GpuPowerState::Active, None) => fg_span("   --", palette.muted),
         (GpuPowerState::Active, Some(busy)) => {
            fg_span(
               format!("{:>5}", format_tenths(busy)),
               palette.pct_color(busy),
            )
         },
      });
   }
   Cell::from(Line::from(spans))
}

fn offline_status_text(record: &HostRecord, palette: &Theme) -> (String, Color) {
   match &record.state {
      ConnectionState::Offline(reason) => {
         (
            format!("offline: {}", clean_error(reason)),
            palette.status_err,
         )
      },
      ConnectionState::Reconnecting(info) => {
         let secs = info
            .next_retry
            .saturating_duration_since(Instant::now())
            .as_secs();
         let attempt = info.attempt;
         let text = record.last_error.as_deref().map_or_else(
            || format!("retry {attempt}/3 in {secs}s"),
            |err| format!("retry {attempt}/3 ({secs}s): {}", clean_error(err)),
         );
         (text, palette.status_warn)
      },
      ConnectionState::Connecting => (String::from("connecting..."), palette.muted),
      ConnectionState::Online | ConnectionState::Stale => {
         (String::from("waiting..."), palette.muted)
      },
   }
}

fn clean_error(raw: &str) -> String {
   let mut text = raw
      .lines()
      .map(str::trim)
      .find(|line| !line.is_empty())
      .unwrap_or(raw)
      .trim();
   for prefix in ["Error:", "ssh:"] {
      text = text.strip_prefix(prefix).map_or(text, str::trim);
   }
   if let Some(pos) = text.find(": ")
      && (text.starts_with("connect to host ") || text.contains('@'))
   {
      text = text.get(pos + 2..).map_or(text, str::trim);
   }
   text
      .strip_prefix("fatal:")
      .map_or(text, str::trim)
      .to_owned()
}
