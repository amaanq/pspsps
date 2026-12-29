use std::cmp::Ordering;

use ratatui::{
   Frame,
   layout::{
      Alignment,
      Constraint,
      Layout,
      Rect,
   },
   text::Line,
   widgets::{
      Block,
      Cell,
      HighlightSpacing,
      Row,
      Table,
      TableState,
   },
};

use crate::{
   metrics::{
      compare_procs,
      proc_matches,
   },
   types::{
      HostId,
      ProcCpuScale,
      ProcSortKey,
   },
   ui::{
      app::HostRecord,
      theme::{
         self,
         Theme,
      },
      widgets::{
         ProcRowContext,
         bold_span,
         border_pills,
         fg_span,
         proc_row_widget,
         render_filter_bar,
         render_hint_or_toast,
         rounded_block,
         row_counter,
         table_rows_rect,
      },
   },
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FleetProcEntry {
   pub host_id:    HostId,
   pub proc_index: usize,
   pub pid:        u32,
}

pub struct FleetProcList {
   pub entries:      Vec<FleetProcEntry>,
   pub total_procs:  usize,
   pub online_hosts: usize,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct FleetProcHitboxes {
   pub filter:    Rect,
   pub rev:       Rect,
   pub sort:      Rect,
   pub rows_area: Rect,
   pub offset:    usize,
}

pub struct FleetProcView<'view> {
   pub records:          &'view [HostRecord],
   pub entries:          &'view [FleetProcEntry],
   pub total_procs:      usize,
   pub online_hosts:     usize,
   pub sort_key:         ProcSortKey,
   pub reversed:         bool,
   pub cpu_scale:        ProcCpuScale,
   pub filter_text:      &'view str,
   pub filter_active:    bool,
   pub paused:           bool,
   pub poll_interval_ms: u64,
   pub toast:            Option<&'view str>,
   pub theme:            &'view Theme,
   pub table_state:      &'view mut TableState,
   pub hitboxes:         &'view mut FleetProcHitboxes,
}

#[must_use]
pub fn collect_fleet_procs(
   records: &[HostRecord],
   sort_key: ProcSortKey,
   reversed: bool,
   cpu_scale: ProcCpuScale,
   filter: &str,
) -> FleetProcList {
   let needle = filter.to_ascii_lowercase();
   let mut entries = Vec::new();
   let (mut total_procs, mut online_hosts) = (0_usize, 0_usize);

   for (host_id, record) in records.iter().enumerate() {
      let Some(snapshot) = record
         .is_reachable()
         .then(|| record.metrics.snapshot())
         .flatten()
      else {
         continue;
      };
      online_hosts += 1;
      total_procs += snapshot.procs.len();
      let host_matches =
         !needle.is_empty() && record.spec.name.to_ascii_lowercase().contains(&needle);
      for (proc_index, proc_info) in snapshot.procs.iter().enumerate() {
         if host_matches || proc_matches(proc_info, &needle) {
            entries.push(FleetProcEntry {
               host_id,
               proc_index,
               pid: proc_info.pid,
            });
         }
      }
   }

   entries.sort_by(|left, right| {
      let (left_rec, right_rec) = (&records[left.host_id], &records[right.host_id]);
      let (Some(left_proc), Some(right_proc)) = (
         left_rec
            .metrics
            .snapshot()
            .and_then(|snap| snap.procs.get(left.proc_index)),
         right_rec
            .metrics
            .snapshot()
            .and_then(|snap| snap.procs.get(right.proc_index)),
      ) else {
         return Ordering::Equal;
      };
      let ord = if sort_key == ProcSortKey::Cpu && cpu_scale == ProcCpuScale::Normalized {
         let left_cores = host_cpu_divisor(left_rec, cpu_scale);
         let right_cores = host_cpu_divisor(right_rec, cpu_scale);
         let primary = (u64::from(right_proc.cpu_tenths) * u64::from(left_cores))
            .cmp(&(u64::from(left_proc.cpu_tenths) * u64::from(right_cores)));
         let ordered = if reversed { primary.reverse() } else { primary };
         ordered.then_with(|| left_proc.pid.cmp(&right_proc.pid))
      } else {
         compare_procs(left_proc, right_proc, sort_key, reversed)
      };
      ord.then_with(|| left_rec.spec.name.cmp(&right_rec.spec.name))
   });

   FleetProcList {
      entries,
      total_procs,
      online_hosts,
   }
}

fn host_cpu_divisor(record: &HostRecord, cpu_scale: ProcCpuScale) -> u32 {
   let cores = record.metrics.info().map_or(1, |info| info.cpu_cores);
   cpu_scale.divisor(cores)
}

pub fn render_fleet_procs(frame: &mut Frame, area: Rect, view: &mut FleetProcView<'_>) {
   let [table_area, hint_area, filter_area] = Layout::vertical([
      Constraint::Min(4),
      Constraint::Length(1),
      Constraint::Length(u16::from(view.filter_active)),
   ])
   .areas(area);

   *view.hitboxes = FleetProcHitboxes::default();
   render_table_box(frame, table_area, view);
   let hint = if view.filter_active {
      " type to filter (host, cmd, user, pid)  Enter apply  Esc cancel "
   } else {
      " Esc back  Enter jump to host+pid  ! shell  j/k scroll  \u{2190}/\u{2192} sort  S rev  / \
       filter  +/- ms  Space pause  ? help  q quit "
   };
   render_hint_or_toast(frame, hint_area, view.toast, hint, view.theme);
   if view.filter_active {
      render_filter_bar(frame, filter_area, view.filter_text, view.theme);
   }
}

fn fleet_proc_table_block(area: Rect, view: &mut FleetProcView<'_>) -> Block<'static> {
   let palette = view.theme;
   let arrow = view.sort_key.sort_arrow(view.reversed);
   let filter_on = view.filter_active || !view.filter_text.is_empty();
   let filter_label = if filter_on {
      format!("[/{}]", view.filter_text)
   } else {
      String::from("[/]filter")
   };
   let pill_style = |on: bool| {
      if on {
         theme::bold(palette.status_warn)
      } else {
         theme::foreground(palette.muted)
      }
   };
   let (title_right, [filter_rect, rev_rect, sort_rect]) = border_pills(area, [
      (filter_label, pill_style(filter_on)),
      (String::from("[S]rev"), pill_style(view.reversed)),
      (
         format!("\u{25c0} {} {arrow} \u{25b6}", view.sort_key.label()),
         theme::bold(palette.border_proc),
      ),
   ]);
   view.hitboxes.filter = filter_rect;
   view.hitboxes.rev = rev_rect;
   view.hitboxes.sort = sort_rect;

   let visible_count = view.entries.len();
   let counter = row_counter(view.table_state.selected().unwrap_or(0), visible_count);
   let mut title_left = vec![
      bold_span(" fleet procs ", palette.border_proc),
      fg_span(
         format!(
            "({visible_count}/{} across {} hosts) ",
            view.total_procs, view.online_hosts
         ),
         palette.subtle,
      ),
   ];
   if view.paused {
      title_left.push(bold_span("[PAUSED] ", palette.status_err));
   }
   title_left.push(fg_span(
      format!("{}ms ", view.poll_interval_ms),
      palette.muted,
   ));

   rounded_block(palette.border_proc)
      .title(Line::from(title_left))
      .title_top(title_right)
      .title_bottom(Line::from(fg_span(counter, palette.subtle)).alignment(Alignment::Right))
}

fn render_table_box(frame: &mut Frame, area: Rect, view: &mut FleetProcView<'_>) {
   let palette = view.theme;
   let block = fleet_proc_table_block(area, view);
   let inner = block.inner(area);
   frame.render_widget(block, area);
   if inner.width < 16 || inner.height < 2 {
      return;
   }

   view.hitboxes.rows_area = table_rows_rect(inner);
   let host_col = u16::try_from(
      view
         .records
         .iter()
         .filter(|rec| rec.is_reachable())
         .map(|rec| rec.spec.name.chars().count())
         .max()
         .unwrap_or(8)
         .clamp(6, 16),
   )
   .unwrap_or(12);

   let header = Row::new([
      Cell::from("Host:"),
      Cell::from(Line::from("Pid:").alignment(Alignment::Right)),
      Cell::from("Program:"),
      Cell::from("Command:"),
      Cell::from(Line::from("Thr:").alignment(Alignment::Right)),
      Cell::from("User:"),
      Cell::from(Line::from("Mem:").alignment(Alignment::Right)),
      Cell::from(Line::from("Cpu%").alignment(Alignment::Right)),
   ])
   .style(theme::bold(palette.fg));

   let selected = view.table_state.selected();
   let rows: Vec<Row<'static>> = view
      .entries
      .iter()
      .enumerate()
      .filter_map(|(row_idx, entry)| {
         let record = view.records.get(entry.host_id)?;
         let snap = record.metrics.snapshot()?;
         let raw_proc = snap.procs.get(entry.proc_index)?;
         Some(proc_row_widget(
            raw_proc,
            &ProcRowContext {
               host_name:       Some(&record.spec.name),
               prefix:          "",
               cpu_divisor:     host_cpu_divisor(record, view.cpu_scale),
               mem_total_bytes: snap.mem.total_bytes,
               wide:            true,
               selected:        selected == Some(row_idx),
            },
            palette,
         ))
      })
      .collect();

   let table = Table::new(rows, [
      Constraint::Length(host_col),
      Constraint::Length(7),
      Constraint::Length(16),
      Constraint::Min(16),
      Constraint::Length(4),
      Constraint::Length(10),
      Constraint::Length(8),
      Constraint::Length(7),
   ])
   .header(header)
   .row_highlight_style(palette.selected_row())
   .highlight_symbol(Line::from(bold_span("\u{25b8} ", palette.accent)))
   .highlight_spacing(HighlightSpacing::Always)
   .column_spacing(1);
   frame.render_stateful_widget(table, inner, view.table_state);
   view.hitboxes.offset = view.table_state.offset();
}
