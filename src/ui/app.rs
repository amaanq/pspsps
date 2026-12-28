use std::{
   cmp::Ordering,
   sync::mpsc::Receiver,
   time::Duration,
};

use crossterm::event::{
   self,
   Event,
   KeyCode,
   KeyEvent,
   KeyEventKind,
   KeyModifiers,
};
use ratatui::{
   DefaultTerminal,
   Frame,
   layout::{
      Constraint,
      Layout,
      Rect,
   },
   style::Modifier,
   text::{
      Line,
      Span,
   },
   widgets::{
      Block,
      BorderType,
      Clear,
      Paragraph,
      TableState,
   },
};

use crate::{
   config::AppConfig,
   error::{
      Error,
      Result,
   },
   metrics::{
      HostMetrics,
      build_proc_rows,
   },
   transport::FleetManager,
   types::{
      ConnectionState,
      DetailBox,
      DetailBoxes,
      HostEvent,
      HostId,
      HostSortKey,
      HostSpec,
      OsKind,
      ProcRow,
      ProcSortKey,
   },
   ui::{
      detail::{
         DetailView,
         render_detail,
      },
      overview::{
         OverviewView,
         SortOrder,
         render_overview,
      },
      theme,
   },
};

const FRAME_TIME: Duration = Duration::from_millis(33);

/// A host tracked by the TUI, pairing its spec with live connection and metrics
/// state.
pub struct HostRecord {
   pub spec:       HostSpec,
   pub state:      ConnectionState,
   pub last_error: Option<String>,
   pub metrics:    HostMetrics,
   pub cwd_cache:  Option<(u32, Option<String>)>,
}

impl HostRecord {
   fn new(spec: HostSpec) -> Self {
      Self {
         spec,
         state: ConnectionState::Connecting,
         last_error: None,
         metrics: HostMetrics::new(),
         cwd_cache: None,
      }
   }
}

/// Which screen the TUI is currently showing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Screen {
   Overview,
   Detail,
}

#[derive(Default)]
struct FilterInput {
   text:   String,
   active: bool,
}

struct OverviewState {
   selected:    usize,
   sort_key:    HostSortKey,
   sort_order:  SortOrder,
   show_hidden: bool,
   filter:      FilterInput,
   table_state: TableState,
}

struct DetailState {
   host_id:       HostId,
   boxes:         DetailBoxes,
   proc_sort_key: ProcSortKey,
   proc_reversed: bool,
   proc_tree:     bool,
   filter:        FilterInput,
   table_state:   TableState,
   inspected_pid: Option<u32>,
}

/// Owns terminal initialization and guarantees restoration on every exit path.
struct TerminalGuard {
   terminal: DefaultTerminal,
}

impl TerminalGuard {
   fn new() -> Self {
      Self {
         terminal: ratatui::init(),
      }
   }
}

impl Drop for TerminalGuard {
   fn drop(&mut self) {
      ratatui::restore();
   }
}

/// Main TUI application state.
pub struct App<'mgr> {
   records:          Vec<HostRecord>,
   manager:          &'mgr FleetManager,
   events:           &'mgr Receiver<HostEvent>,
   poll_interval_ms: u64,
   screen:           Screen,
   paused:           bool,
   show_help:        bool,
   quit:             bool,
   overview:         OverviewState,
   detail:           DetailState,
}

impl<'mgr> App<'mgr> {
   fn new(
      app_config: AppConfig,
      manager: &'mgr FleetManager,
      events: &'mgr Receiver<HostEvent>,
   ) -> Self {
      let records = app_config.hosts.into_iter().map(HostRecord::new).collect();
      let show_hidden = app_config.show_hidden;
      Self {
         records,
         manager,
         events,
         poll_interval_ms: u64::try_from(app_config.interval.as_millis()).unwrap_or(u64::MAX),
         screen: Screen::Overview,
         paused: false,
         show_help: false,
         quit: false,
         overview: OverviewState {
            selected: 0,
            sort_key: HostSortKey::Name,
            sort_order: SortOrder::Ascending,
            show_hidden,
            filter: FilterInput::default(),
            table_state: TableState::default(),
         },
         detail: DetailState {
            host_id:       0,
            boxes:         DetailBoxes::default(),
            proc_sort_key: ProcSortKey::Cpu,
            proc_reversed: false,
            proc_tree:     false,
            filter:        FilterInput::default(),
            table_state:   TableState::default(),
            inspected_pid: None,
         },
      }
   }

   fn run(&mut self, terminal: &mut DefaultTerminal) -> Result<()> {
      while !self.quit {
         self.drain_events();
         terminal.draw(|frame| self.render(frame)).map_err(|err| {
            Error::Terminal {
               action: "drawing frame",
               cause:  err,
            }
         })?;
         self.handle_input()?;
      }
      Ok(())
   }

   fn drain_events(&mut self) {
      while let Ok(event) = self.events.try_recv() {
         self.apply_event(event);
      }
   }

   fn apply_event(&mut self, event: HostEvent) {
      match event {
         HostEvent::StateChanged { host_id, state } => {
            if let Some(record) = self.records.get_mut(host_id) {
               match state {
                  ConnectionState::Online => record.last_error = None,
                  ConnectionState::Offline(ref reason) => {
                     record.last_error = Some(reason.clone());
                  },
                  ConnectionState::Connecting | ConnectionState::Reconnecting(_) => {
                     record.metrics.reset_counters();
                  },
                  ConnectionState::Stale => {},
               }
               record.state = state;
            }
         },
         HostEvent::Hello { host_id, info } => {
            if let Some(record) = self.records.get_mut(host_id) {
               record.metrics.ingest_hello(info);
            }
         },
         HostEvent::Frame { host_id, frame } => {
            if self.paused {
               return;
            }
            if let Some(record) = self.records.get_mut(host_id) {
               record.metrics.ingest_frame(*frame);
            }
         },
         HostEvent::ProcCwd { host_id, pid, cwd } => {
            if let Some(record) = self.records.get_mut(host_id) {
               record.cwd_cache = Some((pid, cwd));
            }
         },
      }
   }

   fn handle_input(&mut self) -> Result<()> {
      if !event::poll(FRAME_TIME).map_err(|err| {
         Error::Terminal {
            action: "polling keyboard",
            cause:  err,
         }
      })? {
         return Ok(());
      }
      match event::read().map_err(|err| {
         Error::Terminal {
            action: "reading keyboard",
            cause:  err,
         }
      })? {
         Event::Key(key_event) => {
            if key_event.kind == KeyEventKind::Release {
               return Ok(());
            }
            self.handle_key(key_event);
         },
         Event::Resize(..)
         | Event::FocusGained
         | Event::FocusLost
         | Event::Mouse(_)
         | Event::Paste(_) => {},
      }
      Ok(())
   }

   fn handle_key(&mut self, key: KeyEvent) {
      if self.show_help {
         if matches!(key.code, KeyCode::Char('?' | 'q') | KeyCode::Esc) {
            self.show_help = false;
         }
         return;
      }

      if self.overview.filter.active || self.detail.filter.active {
         self.handle_filter_key(key);
         return;
      }

      match (key.code, key.modifiers) {
         (KeyCode::Char('q'), KeyModifiers::NONE) | (KeyCode::Char('c'), KeyModifiers::CONTROL) => {
            self.quit = true;
         },
         (KeyCode::Char(' '), _) => self.paused = !self.paused,
         (KeyCode::Char('?'), _) => self.show_help = true,
         (KeyCode::Char('R'), _) => self.manager.reconnect_all(),
         _ => self.handle_screen_key(key),
      }
   }

   fn handle_filter_key(&mut self, key: KeyEvent) {
      match (key.code, key.modifiers) {
         (KeyCode::Esc, _) => {
            self.overview.filter.active = false;
            self.detail.filter.active = false;
         },
         (KeyCode::Enter, _) => {
            self.overview.filter.active = false;
            self.detail.filter.active = false;
            self.overview.selected = 0;
         },
         (KeyCode::Backspace, _) => {
            if self.overview.filter.active {
               self.overview.filter.text.pop();
            } else {
               self.detail.filter.text.pop();
            }
         },
         (KeyCode::Char(character), _) => {
            if self.overview.filter.active {
               self.overview.filter.text.push(character);
            } else {
               self.detail.filter.text.push(character);
            }
         },
         _ => {},
      }
   }

   fn handle_screen_key(&mut self, key: KeyEvent) {
      match self.screen {
         Screen::Overview => self.handle_overview_key(key),
         Screen::Detail => self.handle_detail_key(key),
      }
   }

   fn handle_overview_key(&mut self, key: KeyEvent) {
      match (key.code, key.modifiers) {
         (KeyCode::Char('j') | KeyCode::Down, _) => self.move_selection(1),
         (KeyCode::Char('k') | KeyCode::Up, _) => self.move_selection(-1),
         (KeyCode::Char('g'), _) => self.overview.selected = 0,
         (KeyCode::Char('G'), _) => {
            let count = self.visible_hosts().len();
            self.overview.selected = count.saturating_sub(1);
         },
         (KeyCode::PageDown, _) => self.move_selection(10),
         (KeyCode::PageUp, _) => self.move_selection(-10),
         (KeyCode::Enter, _) => {
            let visible = self.visible_hosts();
            if let Some(host_index) = visible.get(self.overview.selected).copied() {
               self.detail.host_id = host_index;
               self.screen = Screen::Detail;
               self.detail.inspected_pid = None;
            }
         },
         (KeyCode::Char('s'), _) => self.overview.sort_key = self.overview.sort_key.next(),
         (KeyCode::Char('S'), _) => self.overview.sort_order = self.overview.sort_order.flipped(),
         (KeyCode::Char('/'), _) => self.overview.filter.active = true,
         (KeyCode::Char('h'), _) => self.overview.show_hidden = !self.overview.show_hidden,
         (KeyCode::Char('r'), _) => {
            let visible = self.visible_hosts();
            if let Some(host_index) = visible.get(self.overview.selected).copied() {
               self.manager.reconnect(host_index);
            }
         },
         _ => {},
      }
   }

   fn handle_detail_key(&mut self, key: KeyEvent) {
      match (key.code, key.modifiers) {
         (KeyCode::Esc | KeyCode::Backspace, _) => {
            if self.detail.inspected_pid.is_some() {
               self.detail.inspected_pid = None;
            } else {
               self.screen = Screen::Overview;
            }
         },
         (KeyCode::Char('[' | 'H'), _) => self.switch_detail_host(-1),
         (KeyCode::Char(']' | 'L'), _) => self.switch_detail_host(1),
         (KeyCode::Char('1'), _) => self.detail.boxes.toggle(DetailBox::Cpu),
         (KeyCode::Char('2'), _) => self.detail.boxes.toggle(DetailBox::Mem),
         (KeyCode::Char('3'), _) => self.detail.boxes.toggle(DetailBox::Net),
         (KeyCode::Char('4'), _) => self.detail.boxes.toggle(DetailBox::Proc),
         (KeyCode::Char('j') | KeyCode::Down, _) => self.scroll_proc(1),
         (KeyCode::Char('k') | KeyCode::Up, _) => self.scroll_proc(-1),
         (KeyCode::PageDown, _) => self.scroll_proc(10),
         (KeyCode::PageUp, _) => self.scroll_proc(-10),
         (KeyCode::Char('g'), _) => self.detail.table_state.select(Some(0)),
         (KeyCode::Char('G'), _) => {
            let count = self.current_proc_rows().len();
            self
               .detail
               .table_state
               .select(Some(count.saturating_sub(1)));
         },
         (KeyCode::Char('s'), _) => self.detail.proc_sort_key = self.detail.proc_sort_key.next(),
         (KeyCode::Char('S'), _) => self.detail.proc_reversed = !self.detail.proc_reversed,
         (KeyCode::Char('t'), _) => self.detail.proc_tree = !self.detail.proc_tree,
         (KeyCode::Char('/'), _) => self.detail.filter.active = true,
         (KeyCode::Enter, _) => self.toggle_proc_inspector(),
         (KeyCode::Char('r'), _) => self.manager.reconnect(self.detail.host_id),
         _ => {},
      }
   }

   fn move_selection(&mut self, delta: isize) {
      let count = self.visible_hosts().len();
      if count == 0 {
         return;
      }
      let next = step_index(self.overview.selected, delta, count);
      self.overview.selected = next;
      self.overview.table_state.select(Some(next));
   }

   fn scroll_proc(&mut self, delta: isize) {
      let count = self.current_proc_rows().len();
      if count == 0 {
         return;
      }
      let current = self.detail.table_state.selected().unwrap_or(0);
      let next = step_index(current, delta, count);
      self.detail.table_state.select(Some(next));
   }

   fn switch_detail_host(&mut self, delta: isize) {
      let visible = self.visible_hosts();
      let count = visible.len();
      if count == 0 {
         return;
      }
      let current_pos = visible
         .iter()
         .position(|host| *host == self.detail.host_id)
         .unwrap_or(0);
      let next_pos = if delta < 0 {
         if current_pos == 0 {
            count - 1
         } else {
            current_pos - 1
         }
      } else if current_pos + 1 >= count {
         0
      } else {
         current_pos + 1
      };
      self.detail.host_id = visible[next_pos];
      self.detail.inspected_pid = None;
   }

   fn toggle_proc_inspector(&mut self) {
      let rows = self.current_proc_rows();
      let Some(selected) = self.detail.table_state.selected() else {
         return;
      };
      let Some(proc_row) = rows.get(selected) else {
         return;
      };
      let Some(record) = self.records.get(self.detail.host_id) else {
         return;
      };
      let Some(snapshot) = record.metrics.snapshot() else {
         return;
      };
      let Some(raw_proc) = snapshot.procs.get(proc_row.proc_index) else {
         return;
      };
      if self.detail.inspected_pid == Some(raw_proc.pid) {
         self.detail.inspected_pid = None;
      } else {
         self.detail.inspected_pid = Some(raw_proc.pid);
         let os_kind = record.metrics.info().map_or(OsKind::Linux, |info| info.os);
         self
            .manager
            .request_proc_cwd(self.detail.host_id, raw_proc.pid, os_kind);
      }
   }

   fn visible_hosts(&self) -> Vec<HostId> {
      let filter = self.overview.filter.text.to_lowercase();
      let mut indices: Vec<HostId> = self
         .records
         .iter()
         .enumerate()
         .filter(|&(_, record)| {
            if record.spec.hidden && !self.overview.show_hidden {
               return false;
            }
            if filter.is_empty() {
               return true;
            }
            record.spec.name.to_lowercase().contains(&filter)
               || record
                  .spec
                  .label
                  .as_ref()
                  .is_some_and(|label| label.to_lowercase().contains(&filter))
         })
         .map(|(index, _)| index)
         .collect();
      let sort_key = self.overview.sort_key;
      let sort_order = self.overview.sort_order;
      indices.sort_by(|left, right| {
         let left_record = &self.records[*left];
         let right_record = &self.records[*right];
         let ordering = compare_hosts(left_record, right_record, sort_key);
         match sort_order {
            SortOrder::Ascending => ordering,
            SortOrder::Descending => ordering.reverse(),
         }
      });
      indices
   }

   fn current_proc_rows(&self) -> Vec<ProcRow> {
      let Some(record) = self.records.get(self.detail.host_id) else {
         return Vec::new();
      };
      let Some(snapshot) = record.metrics.snapshot() else {
         return Vec::new();
      };
      build_proc_rows(
         &snapshot.procs,
         self.detail.proc_sort_key,
         self.detail.proc_reversed,
         &self.detail.filter.text,
         self.detail.proc_tree,
      )
   }

   fn render(&mut self, frame: &mut Frame) {
      let area = frame.area();
      match self.screen {
         Screen::Overview => self.render_overview_screen(frame, area),
         Screen::Detail => self.render_detail_screen(frame, area),
      }
      if self.show_help {
         render_help_overlay(frame, area);
      }
   }

   fn render_overview_screen(&mut self, frame: &mut Frame, area: Rect) {
      let visible = self.visible_hosts();
      if self.overview.selected >= visible.len() && !visible.is_empty() {
         self.overview.selected = visible.len() - 1;
      }
      self.overview.table_state.select(if visible.is_empty() {
         None
      } else {
         Some(self.overview.selected)
      });
      let hidden_count = self
         .records
         .iter()
         .filter(|record| record.spec.hidden && !self.overview.show_hidden)
         .count();
      let mut view = OverviewView {
         records: &self.records,
         visible_indices: &visible,
         selected: self.overview.selected,
         sort_key: self.overview.sort_key,
         sort_order: self.overview.sort_order,
         hidden_count,
         filter_active: self.overview.filter.active,
         filter_text: &self.overview.filter.text,
         paused: self.paused,
         poll_interval_ms: self.poll_interval_ms,
         table_state: &mut self.overview.table_state,
      };
      render_overview(frame, area, &mut view);
   }

   fn render_detail_screen(&mut self, frame: &mut Frame, area: Rect) {
      let visible = self.visible_hosts();
      let count = visible.len();
      let current_pos = visible.iter().position(|host| *host == self.detail.host_id);
      let prev_host = current_pos.map_or_else(
         || String::from("--"),
         |pos| {
            let prev = if pos == 0 { count - 1 } else { pos - 1 };
            self.records[visible[prev]].spec.name.clone()
         },
      );
      let next_host = current_pos.map_or_else(
         || String::from("--"),
         |pos| {
            let next = if pos + 1 >= count { 0 } else { pos + 1 };
            self.records[visible[next]].spec.name.clone()
         },
      );
      let host_name = self.records[self.detail.host_id].spec.name.clone();
      let proc_rows = self.current_proc_rows();
      let cwd_cache = self.records[self.detail.host_id].cwd_cache.clone();
      let mut view = DetailView {
         record:             &self.records[self.detail.host_id],
         host_name:          &host_name,
         prev_host:          &prev_host,
         next_host:          &next_host,
         boxes:              self.detail.boxes,
         proc_sort_key:      self.detail.proc_sort_key,
         proc_reversed:      self.detail.proc_reversed,
         proc_tree_mode:     self.detail.proc_tree,
         proc_filter:        &self.detail.filter.text,
         proc_filter_active: self.detail.filter.active,
         proc_rows:          &proc_rows,
         proc_table_state:   &mut self.detail.table_state,
         inspected_pid:      self.detail.inspected_pid,
         cwd_cache:          cwd_cache.as_ref(),
      };
      render_detail(frame, area, &mut view);
   }
}

fn render_help_overlay(frame: &mut Frame, area: Rect) {
   let popup_area = centered_rect(60, 70, area);
   frame.render_widget(Clear, popup_area);
   let lines = help_lines();
   let block = Block::bordered()
      .border_type(BorderType::Rounded)
      .border_style(theme::foreground(theme::IRIS))
      .title(" help ");
   frame.render_widget(Paragraph::new(lines).block(block), popup_area);
}

const fn step_index(current: usize, delta: isize, len: usize) -> usize {
   if delta < 0 {
      current.saturating_sub(delta.unsigned_abs())
   } else {
      let next = current.saturating_add(delta.cast_unsigned());
      let last = len - 1;
      if next > last { last } else { next }
   }
}

fn compare_hosts(left: &HostRecord, right: &HostRecord, sort_key: HostSortKey) -> Ordering {
   match sort_key {
      HostSortKey::Name => left.spec.name.cmp(&right.spec.name),
      HostSortKey::Status => left.state.sort_rank().cmp(&right.state.sort_rank()),
      HostSortKey::Cpu => cpu_value(right).cmp(&cpu_value(left)),
      HostSortKey::Memory => mem_value(right).cmp(&mem_value(left)),
      HostSortKey::Load => load_value(right).cmp(&load_value(left)),
      HostSortKey::Net => net_value(right).cmp(&net_value(left)),
      HostSortKey::Disk => disk_value(right).cmp(&disk_value(left)),
      HostSortKey::Temp => temp_value(right).cmp(&temp_value(left)),
   }
   .then_with(|| left.spec.name.cmp(&right.spec.name))
}

fn cpu_value(record: &HostRecord) -> u16 {
   record
      .metrics
      .snapshot()
      .map_or(0, |snap| snap.cpu_total.total_tenths)
}

fn mem_value(record: &HostRecord) -> u16 {
   record
      .metrics
      .snapshot()
      .map_or(0, |snap| snap.mem.used_tenths)
}

fn load_value(record: &HostRecord) -> u32 {
   record
      .metrics
      .snapshot()
      .map_or(0, |snap| snap.load.one_hundredths)
}

fn net_value(record: &HostRecord) -> u64 {
   record
      .metrics
      .snapshot()
      .map_or(0, |snap| snap.net_total_rx_bps + snap.net_total_tx_bps)
}

fn disk_value(record: &HostRecord) -> u64 {
   record.metrics.snapshot().map_or(0, |snap| {
      snap.disk_total_read_bps + snap.disk_total_write_bps
   })
}

fn temp_value(record: &HostRecord) -> i32 {
   record
      .metrics
      .snapshot()
      .and_then(|snap| snap.cpu_temp_milli)
      .unwrap_or(i32::MIN)
}

fn centered_rect(percent_x: u16, percent_y: u16, area: Rect) -> Rect {
   let pad_y = (100 - percent_y) >> 1_u8;
   let pad_x = (100 - percent_x) >> 1_u8;
   let vertical = Layout::vertical([
      Constraint::Percentage(pad_y),
      Constraint::Percentage(percent_y),
      Constraint::Percentage(pad_y),
   ])
   .split(area);
   let horizontal = Layout::horizontal([
      Constraint::Percentage(pad_x),
      Constraint::Percentage(percent_x),
      Constraint::Percentage(pad_x),
   ])
   .split(vertical[1]);
   horizontal[1]
}

fn help_lines() -> Vec<Line<'static>> {
   let entries = [
      ("Global", ""),
      ("  q / Ctrl-c", "quit"),
      ("  Space", "pause / resume metric updates"),
      ("  ?", "toggle this help overlay"),
      ("  R", "reconnect all hosts"),
      ("Overview", ""),
      ("  j/k or Up/Down", "move selection"),
      ("  g / G", "jump to first / last host"),
      ("  PgUp / PgDn", "page through host list"),
      ("  Enter", "open detail view"),
      ("  s / S", "cycle sort column / reverse sort"),
      ("  /", "filter hosts by name or label"),
      ("  h", "toggle hidden hosts"),
      ("  r", "reconnect selected host"),
      ("Detail", ""),
      ("  Esc / Backspace", "close inspector or return to overview"),
      ("  [ ] or H L", "switch to prev / next host"),
      ("  1 2 3 4", "toggle CPU / MEM / NET / PROC boxes"),
      ("  j/k PgUp PgDn g G", "scroll process list"),
      ("  s / S", "cycle process sort / reverse"),
      ("  t", "toggle process tree mode"),
      ("  /", "filter processes"),
      ("  Enter", "inspect process (fetch CWD)"),
      ("  r", "reconnect current host"),
   ];
   entries
      .into_iter()
      .map(|(key, description)| {
         if description.is_empty() {
            Line::from(Span::styled(
               key,
               theme::foreground(theme::IRIS).add_modifier(Modifier::BOLD),
            ))
         } else {
            Line::from(vec![
               Span::styled(key, theme::foreground(theme::FOAM)),
               Span::styled(format!("  {description}"), theme::foreground(theme::SUBTLE)),
            ])
         }
      })
      .collect()
}

/// Entrypoint for the TUI. Initializes the terminal, runs the event loop, and
/// guarantees terminal restoration on every exit path.
pub fn run(
   app_config: AppConfig,
   manager: &FleetManager,
   events: &Receiver<HostEvent>,
) -> Result<()> {
   let mut guard = TerminalGuard::new();
   let mut app = App::new(app_config, manager, events);
   let result = app.run(&mut guard.terminal);
   drop(guard);
   result
}
