use std::{
   cmp::Ordering,
   env,
   io::{
      self,
      Write as _,
   },
   process::{
      Command,
      ExitStatus,
   },
   sync::mpsc::Receiver,
   time::{
      Duration,
      Instant,
   },
};

use crossterm::{
   event::{
      self,
      DisableMouseCapture,
      EnableMouseCapture,
      Event,
      KeyCode,
      KeyEvent,
      KeyEventKind,
      KeyModifiers,
      MouseButton,
      MouseEvent,
      MouseEventKind,
   },
   execute,
};
use ratatui::{
   DefaultTerminal,
   Frame,
   layout::{
      Constraint,
      Layout,
      Position,
      Rect,
   },
   text::Line,
   widgets::{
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
      CachedCwd,
      ConnectionState,
      DetailBox,
      DetailBoxes,
      HostEvent,
      HostEventKind,
      HostId,
      HostSortKey,
      HostSpec,
      MAX_INTERVAL_MS,
      MIN_INTERVAL_MS,
      OsKind,
      ProcCpuScale,
      ProcRow,
      ProcSortKey,
      RawProc,
      TransportKind,
   },
   ui::{
      detail::{
         DetailHitboxes,
         DetailView,
         render_detail,
      },
      fleet_procs::{
         FleetProcEntry,
         FleetProcHitboxes,
         FleetProcList,
         FleetProcView,
         collect_fleet_procs,
         render_fleet_procs,
      },
      overview::{
         OverviewHitbox,
         OverviewView,
         SortOrder,
         render_overview,
      },
      theme::Theme,
      widgets::{
         bold_span,
         fg_span,
         rounded_block,
         table_row_at,
      },
   },
};

const POLL_TIMEOUT: Duration = Duration::from_millis(16);
const TOAST_TTL: Duration = Duration::from_secs(3);
const RECONNECT_TICK: Duration = Duration::from_secs(1);
const DOUBLE_CLICK_WINDOW: Duration = Duration::from_millis(400);
const INTERVAL_STEP_MS: u64 = 100;
const INTERVAL_DEBOUNCE: Duration = Duration::from_millis(350);

pub struct HostRecord {
   pub spec:             HostSpec,
   pub active_transport: TransportKind,
   pub pinned:           bool,
   pub state:            ConnectionState,
   pub last_error:       Option<String>,
   pub metrics:          HostMetrics,
   pub cwd_cache:        Option<CachedCwd>,
   pub rtt_micros:       Option<u32>,
}

impl HostRecord {
   fn new(spec: HostSpec) -> Self {
      let active_transport = spec.transport;
      Self {
         spec,
         active_transport,
         pinned: false,
         state: ConnectionState::Connecting,
         last_error: None,
         metrics: HostMetrics::new(),
         cwd_cache: None,
         rtt_micros: None,
      }
   }

   #[must_use]
   pub const fn is_reachable(&self) -> bool {
      self.metrics.snapshot().is_some()
         && matches!(self.state, ConnectionState::Online | ConnectionState::Stale)
   }

   #[must_use]
   pub const fn has_data(&self) -> bool {
      self.metrics.snapshot().is_some()
   }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Screen {
   Overview,
   FleetProcs,
   Detail,
}

#[derive(Default)]
struct FilterInput {
   text:   String,
   active: bool,
}

struct Toast {
   message:    String,
   expires_at: Instant,
}

struct ClickTrack {
   row: usize,
   at:  Instant,
}

impl ClickTrack {
   fn register(slot: &mut Option<Self>, row: usize, was_selected: bool) -> bool {
      let now = Instant::now();
      let is_double = slot.as_ref().is_some_and(|prev| {
         prev.row == row && now.saturating_duration_since(prev.at) <= DOUBLE_CLICK_WINDOW
      });
      *slot = Some(Self { row, at: now });
      is_double || was_selected
   }
}

#[derive(Default)]
struct OverviewState {
   sort_key:     HostSortKey,
   sort_order:   SortOrder,
   show_hidden:  bool,
   hide_offline: bool,
   filter:       FilterInput,
   table_state:  TableState,
   hitbox:       OverviewHitbox,
   last_click:   Option<ClickTrack>,
}

#[derive(Default)]
struct DetailState {
   host_id:        HostId,
   boxes:          DetailBoxes,
   net_iface:      Option<String>,
   proc_sort_key:  ProcSortKey,
   proc_reversed:  bool,
   proc_tree:      bool,
   filter:         FilterInput,
   table_state:    TableState,
   inspected_proc: Option<RawProc>,
   hitboxes:       DetailHitboxes,
   last_click:     Option<ClickTrack>,
}

#[derive(Default)]
struct FleetProcState {
   sort_key:    ProcSortKey,
   reversed:    bool,
   filter:      FilterInput,
   table_state: TableState,
   hitboxes:    FleetProcHitboxes,
   last_click:  Option<ClickTrack>,
}

struct TerminalGuard {
   terminal: DefaultTerminal,
}

impl TerminalGuard {
   fn new() -> Self {
      let terminal = ratatui::init();
      let _ = execute!(io::stdout(), EnableMouseCapture);
      Self { terminal }
   }
}

impl Drop for TerminalGuard {
   fn drop(&mut self) {
      let _ = execute!(io::stdout(), DisableMouseCapture);
      ratatui::restore();
   }
}

#[derive(Default)]
struct AppFlags {
   paused:         bool,
   show_help:      bool,
   quit:           bool,
   proc_cpu_scale: ProcCpuScale,
}

pub struct App<'mgr> {
   records:             Vec<HostRecord>,
   manager:             &'mgr FleetManager,
   events:              &'mgr Receiver<HostEvent>,
   poll_interval_ms:    u64,
   pending_interval_at: Option<Instant>,
   theme:               Theme,
   screen:              Screen,
   flags:               AppFlags,
   needs_redraw:        bool,
   toast:               Option<Toast>,
   pending_shell:       Option<HostId>,
   last_tick_redraw:    Instant,
   overview:            OverviewState,
   fleet_procs:         FleetProcState,
   detail:              DetailState,
}

impl<'mgr> App<'mgr> {
   fn new(
      app_config: AppConfig,
      manager: &'mgr FleetManager,
      events: &'mgr Receiver<HostEvent>,
   ) -> Self {
      Self {
         records: app_config.hosts.into_iter().map(HostRecord::new).collect(),
         manager,
         events,
         poll_interval_ms: u64::try_from(app_config.interval.as_millis()).unwrap_or(u64::MAX),
         pending_interval_at: None,
         theme: app_config.theme,
         screen: Screen::Overview,
         flags: AppFlags::default(),
         needs_redraw: true,
         toast: None,
         pending_shell: None,
         last_tick_redraw: Instant::now(),
         overview: OverviewState {
            show_hidden: app_config.show_hidden,
            hide_offline: app_config.hide_offline,
            ..OverviewState::default()
         },
         fleet_procs: FleetProcState::default(),
         detail: DetailState::default(),
      }
   }

   fn run(&mut self, terminal: &mut DefaultTerminal) -> Result<()> {
      while !self.flags.quit {
         if let Some(host_id) = self.pending_shell.take() {
            self.run_interactive_shell(terminal, host_id)?;
         }
         if self.drain_events() {
            self.needs_redraw = true;
         }
         if self
            .pending_interval_at
            .is_some_and(|apply_at| Instant::now() >= apply_at)
         {
            self.pending_interval_at = None;
            self
               .manager
               .set_interval(Duration::from_millis(self.poll_interval_ms));
         }
         if self
            .toast
            .as_ref()
            .is_some_and(|toast| Instant::now() >= toast.expires_at)
         {
            self.toast = None;
            self.needs_redraw = true;
         }
         let has_reconnecting = self
            .records
            .iter()
            .any(|rec| matches!(rec.state, ConnectionState::Reconnecting(_)));
         if has_reconnecting && self.last_tick_redraw.elapsed() >= RECONNECT_TICK {
            self.needs_redraw = true;
            self.last_tick_redraw = Instant::now();
         }
         if self.needs_redraw {
            terminal
               .draw(|frame| self.render(frame))
               .map_err(|cause| term_err("drawing frame", cause))?;
            self.needs_redraw = false;
         }
         if self.handle_input()? {
            self.needs_redraw = true;
         }
      }
      Ok(())
   }

   fn set_toast(&mut self, message: String) {
      self.toast = Some(Toast {
         message,
         expires_at: Instant::now() + TOAST_TTL,
      });
      self.needs_redraw = true;
   }

   fn drain_events(&mut self) -> bool {
      let mut received = false;
      while let Ok(event) = self.events.try_recv() {
         self.apply_event(event);
         received = true;
      }
      received
   }

   fn apply_event(&mut self, event: HostEvent) {
      let Some(record) = self.records.get_mut(event.host_id) else {
         return;
      };
      match event.kind {
         HostEventKind::StateChanged(state) => {
            match &state {
               ConnectionState::Online => record.last_error = None,
               ConnectionState::Offline(reason) => {
                  record.last_error = Some(reason.clone());
                  record.rtt_micros = None;
               },
               ConnectionState::Connecting | ConnectionState::Reconnecting(_) => {
                  record.metrics.reset_counters();
                  record.rtt_micros = None;
               },
               ConnectionState::Stale => {},
            }
            record.state = state;
         },
         HostEventKind::Hello(info) => record.metrics.ingest_hello(info),
         HostEventKind::Frame(frame) => {
            if !self.flags.paused {
               record.metrics.ingest_frame(*frame);
               if event.host_id == self.detail.host_id
                  && let Some(ref mut inspected) = self.detail.inspected_proc
                  && let Some(live) = record
                     .metrics
                     .snapshot()
                     .and_then(|snap| snap.procs.iter().find(|proc| proc.pid == inspected.pid))
               {
                  *inspected = live.clone();
               }
            }
         },
         HostEventKind::ProcCwd { pid, cwd } => {
            let preserve_existing = cwd.is_none()
               && record
                  .cwd_cache
                  .as_ref()
                  .is_some_and(|cached| cached.pid == pid && cached.path.is_some());
            if !preserve_existing {
               record.cwd_cache = Some(CachedCwd { pid, path: cwd });
            }
         },
         HostEventKind::Rtt(rtt_micros) => record.rtt_micros = Some(rtt_micros),
         HostEventKind::TransportChanged(transport) => record.active_transport = transport,
      }
   }

   fn handle_input(&mut self) -> Result<bool> {
      if !event::poll(POLL_TIMEOUT).map_err(|cause| term_err("polling terminal events", cause))? {
         return Ok(false);
      }
      let mut dirty = false;
      loop {
         match event::read().map_err(|cause| term_err("reading terminal event", cause))? {
            Event::Key(key_event) if key_event.kind != KeyEventKind::Release => {
               self.handle_key(key_event);
               dirty = true;
            },
            Event::Mouse(mouse_event) => dirty |= self.handle_mouse(mouse_event),
            Event::Resize(..) => dirty = true,
            Event::Key(_) | Event::FocusGained | Event::FocusLost | Event::Paste(_) => {},
         }
         if !event::poll(Duration::ZERO).unwrap_or(false) {
            break;
         }
      }
      Ok(dirty)
   }

   fn handle_mouse(&mut self, mouse: MouseEvent) -> bool {
      if self.flags.show_help {
         if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)) {
            self.flags.show_help = false;
            return true;
         }
         return false;
      }
      match self.screen {
         Screen::Overview => self.handle_overview_mouse(mouse),
         Screen::FleetProcs => self.handle_fleet_procs_mouse(mouse),
         Screen::Detail => self.handle_detail_mouse(mouse),
      }
   }

   fn handle_fleet_procs_mouse(&mut self, mouse: MouseEvent) -> bool {
      if let Some(delta) = mouse_scroll_delta(mouse.kind) {
         self.scroll_fleet_procs(delta);
         return true;
      }
      if !matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)) {
         return false;
      }
      let pos = Position::new(mouse.column, mouse.row);
      let hit = self.fleet_procs.hitboxes;
      if hit.filter.contains(pos) {
         self.fleet_procs.filter.active = true;
      } else if hit.rev.contains(pos) {
         self.fleet_procs.reversed = !self.fleet_procs.reversed;
      } else if hit.sort.contains(pos) {
         self.fleet_procs.sort_key = self.fleet_procs.sort_key.next();
      } else {
         let entries = self.current_fleet_procs().entries;
         let Some((row, activated)) = click_table_row(
            &mut self.fleet_procs.table_state,
            &mut self.fleet_procs.last_click,
            hit.rows_area,
            hit.offset,
            pos,
            entries.len(),
         ) else {
            return false;
         };
         if activated {
            self.jump_to_fleet_proc(entries[row]);
         }
      }
      true
   }

   fn handle_overview_mouse(&mut self, mouse: MouseEvent) -> bool {
      if let Some(delta) = mouse_scroll_delta(mouse.kind) {
         self.move_selection(delta);
         return true;
      }
      if !matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)) {
         return false;
      }
      let pos = Position::new(mouse.column, mouse.row);
      let hit = self.overview.hitbox;
      if hit.interval_dec.contains(pos) {
         self.step_poll_interval(-1);
         return true;
      }
      if hit.interval_inc.contains(pos) {
         self.step_poll_interval(1);
         return true;
      }
      let visible = self.visible_hosts();
      let Some((row, activated)) = click_table_row(
         &mut self.overview.table_state,
         &mut self.overview.last_click,
         hit.table_rows_area,
         hit.scroll_offset,
         pos,
         visible.len(),
      ) else {
         return false;
      };
      if activated {
         self.try_open_detail(visible[row]);
      }
      true
   }

   fn handle_detail_mouse(&mut self, mouse: MouseEvent) -> bool {
      if let Some(delta) = mouse_scroll_delta(mouse.kind) {
         self.scroll_proc(delta);
         return true;
      }
      if !matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)) {
         return false;
      }
      let pos = Position::new(mouse.column, mouse.row);
      let hit = self.detail.hitboxes;
      if hit.interval_dec.contains(pos) {
         self.step_poll_interval(-1);
      } else if hit.interval_inc.contains(pos) {
         self.step_poll_interval(1);
      } else if hit.prev_host.contains(pos) {
         self.switch_detail_host(-1);
      } else if hit.next_host.contains(pos) {
         self.switch_detail_host(1);
      } else if let Some((boxed, _)) = hit
         .box_toggles
         .into_iter()
         .find(|&(_, rect)| rect.contains(pos))
      {
         self.detail.boxes.toggle(boxed);
      } else if hit.net_iface.contains(pos) {
         self.cycle_net_iface(1);
      } else if hit.proc_filter.contains(pos) {
         self.detail.filter.active = true;
      } else if hit.proc_tree.contains(pos) {
         self.detail.proc_tree = !self.detail.proc_tree;
      } else if hit.proc_rev.contains(pos) {
         self.detail.proc_reversed = !self.detail.proc_reversed;
      } else if hit.proc_sort.contains(pos) {
         self.detail.proc_sort_key = self.detail.proc_sort_key.next();
      } else {
         let count = self.current_proc_rows().len();
         let Some((_, activated)) = click_table_row(
            &mut self.detail.table_state,
            &mut self.detail.last_click,
            hit.proc_rows_area,
            hit.proc_offset,
            pos,
            count,
         ) else {
            return false;
         };
         if activated {
            self.toggle_proc_inspector();
         }
      }
      true
   }

   const fn active_filter_mut(&mut self) -> Option<&mut FilterInput> {
      if self.overview.filter.active {
         Some(&mut self.overview.filter)
      } else if self.fleet_procs.filter.active {
         Some(&mut self.fleet_procs.filter)
      } else if self.detail.filter.active {
         Some(&mut self.detail.filter)
      } else {
         None
      }
   }

   fn handle_key(&mut self, key: KeyEvent) {
      if self.flags.show_help {
         if matches!(key.code, KeyCode::Char('?' | 'q') | KeyCode::Esc) {
            self.flags.show_help = false;
         }
         return;
      }
      if self.active_filter_mut().is_some() {
         self.handle_filter_key(key);
         return;
      }
      match (key.code, key.modifiers) {
         (KeyCode::Char('q'), KeyModifiers::NONE) | (KeyCode::Char('c'), KeyModifiers::CONTROL) => {
            self.flags.quit = true;
         },
         (KeyCode::Char(' '), _) => self.flags.paused = !self.flags.paused,
         (KeyCode::Char('?'), _) => self.flags.show_help = true,
         (KeyCode::Char('+' | '='), _) => self.step_poll_interval(1),
         (KeyCode::Char('-'), _) => self.step_poll_interval(-1),
         (KeyCode::Char('R'), _) => {
            self.manager.reconnect_all();
            self.set_toast(String::from("reconnecting all hosts"));
         },
         _ => {
            match self.screen {
               Screen::Overview => self.handle_overview_key(key),
               Screen::FleetProcs => self.handle_fleet_procs_key(key),
               Screen::Detail => self.handle_detail_key(key),
            }
         },
      }
   }

   fn handle_filter_key(&mut self, key: KeyEvent) {
      let screen = self.screen;
      let Some(filter) = self.active_filter_mut() else {
         return;
      };
      match (key.code, key.modifiers) {
         (KeyCode::Esc, _) => filter.active = false,
         (KeyCode::Enter, _) => {
            filter.active = false;
            match screen {
               Screen::Overview => self.overview.table_state.select(Some(0)),
               Screen::FleetProcs => self.fleet_procs.table_state.select(Some(0)),
               Screen::Detail => self.detail.table_state.select(Some(0)),
            }
         },
         (KeyCode::Backspace, _) => {
            let _ = filter.text.pop();
         },
         (KeyCode::Char(character), _) => filter.text.push(character),
         _ => {},
      }
   }

   fn handle_fleet_procs_key(&mut self, key: KeyEvent) {
      match (key.code, key.modifiers) {
         (KeyCode::Esc | KeyCode::Backspace, _) => self.screen = Screen::Overview,
         (KeyCode::Char('j') | KeyCode::Down, _) => self.scroll_fleet_procs(1),
         (KeyCode::Char('k') | KeyCode::Up, _) => self.scroll_fleet_procs(-1),
         (KeyCode::PageDown, _) => self.scroll_fleet_procs(15),
         (KeyCode::PageUp, _) => self.scroll_fleet_procs(-15),
         (KeyCode::Char('g'), _) => self.fleet_procs.table_state.select(Some(0)),
         (KeyCode::Char('G'), _) => {
            let last = self.current_fleet_procs().entries.len().saturating_sub(1);
            self.fleet_procs.table_state.select(Some(last));
         },
         (KeyCode::Left | KeyCode::Char('h'), _) => {
            self.fleet_procs.sort_key = self.fleet_procs.sort_key.prev();
         },
         (KeyCode::Right | KeyCode::Char('l' | 's'), _) => {
            self.fleet_procs.sort_key = self.fleet_procs.sort_key.next();
         },
         (KeyCode::Char('S'), _) => self.fleet_procs.reversed = !self.fleet_procs.reversed,
         (KeyCode::Char('c'), _) => self.toggle_proc_per_core(),
         (KeyCode::Char('/' | 'f'), _) => self.fleet_procs.filter.active = true,
         (KeyCode::Enter, _) => {
            if let Some(entry) = self.selected_fleet_proc() {
               self.jump_to_fleet_proc(entry);
            }
         },
         (KeyCode::Char('!'), _) => {
            if let Some(entry) = self.selected_fleet_proc() {
               self.pending_shell = Some(entry.host_id);
            }
         },
         _ => {},
      }
   }

   fn selected_fleet_proc(&self) -> Option<FleetProcEntry> {
      let entries = self.current_fleet_procs().entries;
      entries
         .get(self.fleet_procs.table_state.selected()?)
         .copied()
   }

   fn selected_overview_host(&self) -> Option<HostId> {
      self
         .visible_hosts()
         .get(self.overview.table_state.selected().unwrap_or(0))
         .copied()
   }

   fn handle_overview_key(&mut self, key: KeyEvent) {
      match (key.code, key.modifiers) {
         (KeyCode::Char('j') | KeyCode::Down, _) => self.move_selection(1),
         (KeyCode::Char('k') | KeyCode::Up, _) => self.move_selection(-1),
         (KeyCode::Char('g'), _) => self.overview.table_state.select(Some(0)),
         (KeyCode::Char('G'), _) => {
            let last = self.visible_hosts().len().saturating_sub(1);
            self.overview.table_state.select(Some(last));
         },
         (KeyCode::PageDown, _) => self.move_selection(10),
         (KeyCode::PageUp, _) => self.move_selection(-10),
         (KeyCode::Enter, _) => {
            if let Some(host_id) = self.selected_overview_host() {
               self.try_open_detail(host_id);
            }
         },
         (KeyCode::Left, _) => {
            self.overview.sort_key = self.overview.sort_key.prev();
            self.overview.sort_order = default_host_sort_order(self.overview.sort_key);
         },
         (KeyCode::Right | KeyCode::Char('s'), _) => {
            self.overview.sort_key = self.overview.sort_key.next();
            self.overview.sort_order = default_host_sort_order(self.overview.sort_key);
         },
         (KeyCode::Char('S'), _) => self.overview.sort_order = self.overview.sort_order.flipped(),
         (KeyCode::Char('/' | 'f'), _) => self.overview.filter.active = true,
         (KeyCode::Char('h'), _) => self.overview.show_hidden = !self.overview.show_hidden,
         (KeyCode::Char('o'), _) => {
            self.overview.hide_offline = !self.overview.hide_offline;
            let state = if self.overview.hide_offline {
               "hiding offline hosts"
            } else {
               "showing offline hosts"
            };
            self.set_toast(String::from(state));
         },
         (KeyCode::Char('r'), _) => {
            if let Some(host_id) = self.selected_overview_host() {
               let name = self.records[host_id].spec.name.clone();
               self.manager.reconnect(host_id);
               self.set_toast(format!("reconnecting {name}"));
            }
         },
         (KeyCode::Char('p'), _) => {
            if let Some(host_id) = self.selected_overview_host() {
               let record = &mut self.records[host_id];
               if !record.spec.is_local {
                  record.pinned = !record.pinned;
                  let verb = if record.pinned { "pinned" } else { "unpinned" };
                  let name = record.spec.name.clone();
                  self.set_toast(format!("{verb} {name}"));
               }
            }
         },
         (KeyCode::Char('P'), _) => {
            self.screen = Screen::FleetProcs;
            self.fleet_procs.table_state.select(Some(0));
         },
         (KeyCode::Char('!'), _) => {
            if let Some(host_id) = self.selected_overview_host() {
               self.pending_shell = Some(host_id);
            }
         },
         _ => {},
      }
   }

   fn select_detail_host(&mut self, host_id: HostId) {
      self.detail.host_id = host_id;
      self.detail.net_iface = None;
      self.detail.inspected_proc = None;
      self.detail.table_state.select(Some(0));
   }

   fn try_open_detail(&mut self, host_id: HostId) {
      let Some(record) = self.records.get(host_id) else {
         return;
      };
      if !record.has_data() {
         let name = record.spec.name.clone();
         self.set_toast(format!("{name} is unreachable, press r to retry"));
         return;
      }
      self.select_detail_host(host_id);
      self.screen = Screen::Detail;
   }

   fn handle_detail_key(&mut self, key: KeyEvent) {
      match (key.code, key.modifiers) {
         (KeyCode::Esc | KeyCode::Backspace, _) => {
            if self.detail.inspected_proc.is_some() {
               self.detail.inspected_proc = None;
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
            let last = self.current_proc_rows().len().saturating_sub(1);
            self.detail.table_state.select(Some(last));
         },
         (KeyCode::Left | KeyCode::Char('h'), _) => {
            self.detail.proc_sort_key = self.detail.proc_sort_key.prev();
         },
         (KeyCode::Right | KeyCode::Char('l' | 's'), _) => {
            self.detail.proc_sort_key = self.detail.proc_sort_key.next();
         },
         (KeyCode::Char('S'), _) => self.detail.proc_reversed = !self.detail.proc_reversed,
         (KeyCode::Char('c'), _) => self.toggle_proc_per_core(),
         (KeyCode::Char('t' | 'e'), _) => self.detail.proc_tree = !self.detail.proc_tree,
         (KeyCode::Char('/' | 'f'), _) => self.detail.filter.active = true,
         (KeyCode::Enter, _) => self.toggle_proc_inspector(),
         (KeyCode::Char('r'), _) => {
            let name = self.records[self.detail.host_id].spec.name.clone();
            self.manager.reconnect(self.detail.host_id);
            self.set_toast(format!("reconnecting {name}"));
         },
         (KeyCode::Char('n'), _) => self.cycle_net_iface(1),
         (KeyCode::Char('N'), _) => self.cycle_net_iface(-1),
         (KeyCode::Char('!'), _) => self.pending_shell = Some(self.detail.host_id),
         _ => {},
      }
   }

   fn step_poll_interval(&mut self, delta: i64) {
      let next_ms = if delta < 0 {
         self
            .poll_interval_ms
            .saturating_sub(delta.unsigned_abs().saturating_mul(INTERVAL_STEP_MS))
            .max(MIN_INTERVAL_MS)
      } else {
         self
            .poll_interval_ms
            .saturating_add(delta.cast_unsigned().saturating_mul(INTERVAL_STEP_MS))
            .min(MAX_INTERVAL_MS)
      };
      if next_ms == self.poll_interval_ms {
         return;
      }
      self.poll_interval_ms = next_ms;
      self.pending_interval_at = Some(Instant::now() + INTERVAL_DEBOUNCE);
      self.set_toast(format!("interval: {next_ms}ms"));
   }

   fn cycle_net_iface(&mut self, delta: isize) {
      let Some(snapshot) = self
         .records
         .get(self.detail.host_id)
         .and_then(|rec| rec.metrics.snapshot())
      else {
         return;
      };
      let mut options: Vec<Option<String>> = vec![None];
      options.extend(
         snapshot
            .net
            .iter()
            .filter(|dev| dev.name != "lo" && dev.name != "lo0")
            .map(|dev| Some(dev.name.clone())),
      );
      if options.len() <= 1 {
         return;
      }
      let current = options
         .iter()
         .position(|item| *item == self.detail.net_iface)
         .unwrap_or(0);
      self
         .detail
         .net_iface
         .clone_from(&options[wrap_index(current, delta, options.len())]);
   }

   fn scroll_fleet_procs(&mut self, delta: isize) {
      let count = self.current_fleet_procs().entries.len();
      scroll_table(&mut self.fleet_procs.table_state, delta, count);
   }

   fn toggle_proc_per_core(&mut self) {
      self.flags.proc_cpu_scale = self.flags.proc_cpu_scale.toggled();
      let mode = match self.flags.proc_cpu_scale {
         ProcCpuScale::PerCore => "proc CPU: per-core",
         ProcCpuScale::Normalized => "proc CPU: normalized (100%)",
      };
      self.set_toast(String::from(mode));
   }

   fn current_fleet_procs(&self) -> FleetProcList {
      collect_fleet_procs(
         &self.records,
         self.fleet_procs.sort_key,
         self.fleet_procs.reversed,
         self.flags.proc_cpu_scale,
         &self.fleet_procs.filter.text,
      )
   }

   fn jump_to_fleet_proc(&mut self, entry: FleetProcEntry) {
      let Some(record) = self.records.get(entry.host_id).filter(|rec| rec.has_data()) else {
         return;
      };
      let os_kind = record.metrics.info().map_or(OsKind::Linux, |info| info.os);
      let inspected_proc = record
         .metrics
         .snapshot()
         .and_then(|snap| snap.procs.iter().find(|proc| proc.pid == entry.pid))
         .cloned();
      self.detail.host_id = entry.host_id;
      self.detail.net_iface = None;
      self.detail.filter.text.clear();
      self.detail.filter.active = false;
      self.detail.inspected_proc = inspected_proc;
      self.screen = Screen::Detail;

      let rows = self.current_proc_rows();
      let row_pos = self.records[entry.host_id]
         .metrics
         .snapshot()
         .and_then(|snap| {
            rows.iter().position(|row| {
               snap
                  .procs
                  .get(row.proc_index)
                  .is_some_and(|proc| proc.pid == entry.pid)
            })
         })
         .unwrap_or(0);
      self.detail.table_state.select(Some(row_pos));
      self
         .manager
         .request_proc_cwd(entry.host_id, entry.pid, os_kind);
   }

   fn run_interactive_shell(
      &mut self,
      terminal: &mut DefaultTerminal,
      host_id: HostId,
   ) -> Result<()> {
      let Some(record) = self.records.get(host_id) else {
         return Ok(());
      };
      let name = record.spec.name.clone();
      let is_local = record.spec.is_local;
      let transport = record.active_transport;
      let target = record.spec.ssh_target().to_owned();
      let ssh_args = record.spec.ssh_args.clone();

      let _ = execute!(io::stdout(), DisableMouseCapture);
      ratatui::restore();
      let label = if is_local {
         "local shell"
      } else if transport == TransportKind::Qsh {
         "qsh"
      } else {
         "ssh"
      };
      let _ = writeln!(io::stderr(), "[pspsps] opening {label} on {name}...");
      let status = spawn_interactive_shell(is_local, transport, &target, &ssh_args);

      *terminal = ratatui::init();
      let _ = execute!(io::stdout(), EnableMouseCapture);
      terminal
         .clear()
         .map_err(|cause| term_err("clearing terminal after shell", cause))?;
      self.needs_redraw = true;
      match status {
         Ok(_) => self.set_toast(format!("returned from {name}")),
         Err(err) => self.set_toast(format!("shell on {name} failed: {err}")),
      }
      Ok(())
   }

   fn move_selection(&mut self, delta: isize) {
      let count = self.visible_hosts().len();
      scroll_table(&mut self.overview.table_state, delta, count);
   }

   fn scroll_proc(&mut self, delta: isize) {
      let count = self.current_proc_rows().len();
      scroll_table(&mut self.detail.table_state, delta, count);
   }

   fn reachable_hosts(&self) -> Vec<HostId> {
      self
         .visible_hosts()
         .into_iter()
         .filter(|&host_id| self.records[host_id].has_data())
         .collect()
   }

   fn switch_detail_host(&mut self, delta: isize) {
      let reachable = self.reachable_hosts();
      if reachable.len() <= 1 {
         return;
      }
      let current = reachable
         .iter()
         .position(|&host| host == self.detail.host_id)
         .unwrap_or(0);
      self.select_detail_host(reachable[wrap_index(current, delta, reachable.len())]);
   }

   fn toggle_proc_inspector(&mut self) {
      let rows = self.current_proc_rows();
      let Some(proc_row) = self
         .detail
         .table_state
         .selected()
         .and_then(|idx| rows.get(idx))
      else {
         self.detail.inspected_proc = None;
         return;
      };
      let Some(record) = self.records.get(self.detail.host_id) else {
         return;
      };
      let Some(raw_proc) = record
         .metrics
         .snapshot()
         .and_then(|snap| snap.procs.get(proc_row.proc_index))
      else {
         return;
      };
      if self
         .detail
         .inspected_proc
         .as_ref()
         .is_some_and(|proc| proc.pid == raw_proc.pid)
      {
         self.detail.inspected_proc = None;
      } else {
         self.detail.inspected_proc = Some(raw_proc.clone());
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
            if self.overview.hide_offline && matches!(record.state, ConnectionState::Offline(_)) {
               return false;
            }
            filter.is_empty()
               || record.spec.name.to_lowercase().contains(&filter)
               || record
                  .spec
                  .label
                  .as_ref()
                  .is_some_and(|label| label.to_lowercase().contains(&filter))
         })
         .map(|(index, _)| index)
         .collect();
      let (sort_key, sort_order) = (self.overview.sort_key, self.overview.sort_order);
      indices.sort_by(|&left, &right| {
         let (left_rec, right_rec) = (&self.records[left], &self.records[right]);
         host_group_rank(left_rec, sort_key)
            .cmp(&host_group_rank(right_rec, sort_key))
            .then_with(|| compare_hosts(left_rec, right_rec, sort_key, sort_order))
      });
      indices
   }

   fn current_proc_rows(&self) -> Vec<ProcRow> {
      let Some(snapshot) = self
         .records
         .get(self.detail.host_id)
         .and_then(|rec| rec.metrics.snapshot())
      else {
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
         Screen::FleetProcs => self.render_fleet_procs_screen(frame, area),
         Screen::Detail => self.render_detail_screen(frame, area),
      }
      if self.flags.show_help {
         render_help_overlay(frame, area, &self.theme);
      }
   }

   fn render_fleet_procs_screen(&mut self, frame: &mut Frame, area: Rect) {
      let fleet = self.current_fleet_procs();
      clamp_table_selection(&mut self.fleet_procs.table_state, fleet.entries.len());
      let mut view = FleetProcView {
         records:          &self.records,
         entries:          &fleet.entries,
         total_procs:      fleet.total_procs,
         online_hosts:     fleet.online_hosts,
         sort_key:         self.fleet_procs.sort_key,
         reversed:         self.fleet_procs.reversed,
         cpu_scale:        self.flags.proc_cpu_scale,
         filter_text:      &self.fleet_procs.filter.text,
         filter_active:    self.fleet_procs.filter.active,
         paused:           self.flags.paused,
         poll_interval_ms: self.poll_interval_ms,
         toast:            self.toast.as_ref().map(|item| item.message.as_str()),
         theme:            &self.theme,
         table_state:      &mut self.fleet_procs.table_state,
         hitboxes:         &mut self.fleet_procs.hitboxes,
      };
      render_fleet_procs(frame, area, &mut view);
   }

   fn render_overview_screen(&mut self, frame: &mut Frame, area: Rect) {
      let visible = self.visible_hosts();
      clamp_table_selection(&mut self.overview.table_state, visible.len());
      let hidden_count = self
         .records
         .iter()
         .filter(|rec| rec.spec.hidden && !self.overview.show_hidden)
         .count();
      let mut view = OverviewView {
         records: &self.records,
         visible_indices: &visible,
         sort_key: self.overview.sort_key,
         sort_order: self.overview.sort_order,
         hidden_count,
         hide_offline: self.overview.hide_offline,
         filter_active: self.overview.filter.active,
         filter_text: &self.overview.filter.text,
         paused: self.flags.paused,
         poll_interval_ms: self.poll_interval_ms,
         toast: self.toast.as_ref().map(|item| item.message.as_str()),
         theme: &self.theme,
         table_state: &mut self.overview.table_state,
         hitbox: &mut self.overview.hitbox,
      };
      render_overview(frame, area, &mut view);
   }

   fn render_detail_screen(&mut self, frame: &mut Frame, area: Rect) {
      let reachable = self.reachable_hosts();
      let count = reachable.len();
      let current_pos = reachable
         .iter()
         .position(|&host| host == self.detail.host_id);
      let neighbor = |delta: isize| -> Option<&str> {
         (count > 1).then_some(current_pos?).map(|pos| {
            self.records[reachable[wrap_index(pos, delta, count)]]
               .spec
               .name
               .as_str()
         })
      };
      let proc_rows = self.current_proc_rows();
      clamp_table_selection(&mut self.detail.table_state, proc_rows.len());
      let mut view = DetailView {
         record:             &self.records[self.detail.host_id],
         prev_host:          neighbor(-1),
         next_host:          neighbor(1),
         boxes:              self.detail.boxes,
         net_iface:          self.detail.net_iface.as_deref(),
         proc_sort_key:      self.detail.proc_sort_key,
         proc_reversed:      self.detail.proc_reversed,
         proc_tree_mode:     self.detail.proc_tree,
         proc_cpu_scale:     self.flags.proc_cpu_scale,
         proc_filter:        &self.detail.filter.text,
         proc_filter_active: self.detail.filter.active,
         proc_rows:          &proc_rows,
         proc_table_state:   &mut self.detail.table_state,
         inspected_proc:     self.detail.inspected_proc.as_ref(),
         poll_interval_ms:   self.poll_interval_ms,
         toast:              self.toast.as_ref().map(|item| item.message.as_str()),
         theme:              &self.theme,
         hitboxes:           &mut self.detail.hitboxes,
      };
      render_detail(frame, area, &mut view);
   }
}

const fn term_err(action: &'static str, cause: io::Error) -> Error {
   Error::Terminal { action, cause }
}

fn clamp_table_selection(state: &mut TableState, count: usize) {
   let next = (count > 0).then(|| state.selected().unwrap_or(0).min(count - 1));
   state.select(next);
}

fn click_table_row(
   state: &mut TableState,
   last_click: &mut Option<ClickTrack>,
   area: Rect,
   offset: usize,
   pos: Position,
   count: usize,
) -> Option<(usize, bool)> {
   let row = table_row_at(area, offset, pos, count)?;
   let was_selected = state.selected() == Some(row);
   state.select(Some(row));
   let activated = ClickTrack::register(last_click, row, was_selected);
   Some((row, activated))
}

fn spawn_interactive_shell(
   is_local: bool,
   transport: TransportKind,
   target: &str,
   ssh_args: &[String],
) -> io::Result<ExitStatus> {
   if is_local {
      let shell = env::var("SHELL").unwrap_or_else(|_| String::from("/bin/sh"));
      return Command::new(shell).status();
   }
   if transport == TransportKind::Qsh {
      match Command::new("qsh").args(ssh_args).arg(target).status() {
         Ok(status) => return Ok(status),
         Err(err) if err.kind() == io::ErrorKind::NotFound => {},
         Err(err) => return Err(err),
      }
   }
   Command::new("ssh").args(ssh_args).arg(target).status()
}

const fn host_group_rank(record: &HostRecord, sort_key: HostSortKey) -> u8 {
   if record.pinned && record.is_reachable() {
      0
   } else if record.spec.is_local
      && record.is_reachable()
      && matches!(sort_key, HostSortKey::Name | HostSortKey::Status)
   {
      1
   } else if matches!(sort_key, HostSortKey::Status) || record.is_reachable() {
      2
   } else if matches!(record.state, ConnectionState::Connecting) {
      3
   } else {
      4
   }
}

fn scroll_table(state: &mut TableState, delta: isize, count: usize) {
   if count == 0 {
      return;
   }
   let next = step_index(state.selected().unwrap_or(0), delta, count);
   state.select(Some(next));
}

const fn step_index(current: usize, delta: isize, len: usize) -> usize {
   if delta < 0 {
      current.saturating_sub(delta.unsigned_abs())
   } else {
      let next = current.saturating_add(delta.cast_unsigned());
      if next > len - 1 { len - 1 } else { next }
   }
}

const fn wrap_index(current: usize, delta: isize, len: usize) -> usize {
   if delta < 0 {
      if current == 0 { len - 1 } else { current - 1 }
   } else if current + 1 >= len {
      0
   } else {
      current + 1
   }
}

const fn mouse_scroll_delta(kind: MouseEventKind) -> Option<isize> {
   match kind {
      MouseEventKind::ScrollDown => Some(3),
      MouseEventKind::ScrollUp => Some(-3),
      MouseEventKind::Down(_)
      | MouseEventKind::Up(_)
      | MouseEventKind::Drag(_)
      | MouseEventKind::Moved
      | MouseEventKind::ScrollLeft
      | MouseEventKind::ScrollRight => None,
   }
}

const fn default_host_sort_order(sort_key: HostSortKey) -> SortOrder {
   if sort_key.default_descending() {
      SortOrder::Descending
   } else {
      SortOrder::Ascending
   }
}

fn compare_hosts(
   left: &HostRecord,
   right: &HostRecord,
   sort_key: HostSortKey,
   sort_order: SortOrder,
) -> Ordering {
   let descending = sort_order == SortOrder::Descending;
   let order = match sort_key {
      HostSortKey::Name => {
         let ord = left.spec.name.cmp(&right.spec.name);
         if descending { ord.reverse() } else { ord }
      },
      HostSortKey::Status => {
         let ord = left.state.sort_rank().cmp(&right.state.sort_rank());
         if descending { ord.reverse() } else { ord }
      },
      HostSortKey::Temp => {
         match (host_temp(left), host_temp(right)) {
            (Some(l_temp), Some(r_temp)) => {
               let ord = l_temp.cmp(&r_temp);
               if descending { ord.reverse() } else { ord }
            },
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
         }
      },
      HostSortKey::Memory => {
         let ord = host_mem_key(left).cmp(&host_mem_key(right));
         if descending { ord.reverse() } else { ord }
      },
      HostSortKey::Cpu | HostSortKey::Load | HostSortKey::Net | HostSortKey::Disk => {
         let ord = host_metric(left, sort_key).cmp(&host_metric(right, sort_key));
         if descending { ord.reverse() } else { ord }
      },
   };
   order.then_with(|| left.spec.name.cmp(&right.spec.name))
}

fn host_mem_key(record: &HostRecord) -> (u16, u64) {
   record
      .metrics
      .snapshot()
      .map_or((0, 0), |snap| (snap.mem.used_tenths, snap.mem.used_bytes))
}

fn host_metric(record: &HostRecord, sort_key: HostSortKey) -> u64 {
   let Some(snap) = record.metrics.snapshot() else {
      return 0;
   };
   match sort_key {
      HostSortKey::Cpu => u64::from(snap.cpu_total.total_tenths),
      HostSortKey::Load => u64::from(snap.load.one_hundredths),
      HostSortKey::Net => snap.net_total_rx_bps + snap.net_total_tx_bps,
      HostSortKey::Disk => snap.disk_total_read_bps + snap.disk_total_write_bps,
      HostSortKey::Name | HostSortKey::Status | HostSortKey::Memory | HostSortKey::Temp => 0,
   }
}

fn host_temp(record: &HostRecord) -> Option<i32> {
   record.metrics.snapshot()?.cpu_temp_milli
}

fn render_help_overlay(frame: &mut Frame, area: Rect, palette: &Theme) {
   let pad_y = (100 - 72_u16) >> 1_u8;
   let pad_x = (100 - 60_u16) >> 1_u8;
   let [_, middle, _] = Layout::vertical([
      Constraint::Percentage(pad_y),
      Constraint::Percentage(72),
      Constraint::Percentage(pad_y),
   ])
   .areas(area);
   let [_, popup, _] = Layout::horizontal([
      Constraint::Percentage(pad_x),
      Constraint::Percentage(60),
      Constraint::Percentage(pad_x),
   ])
   .areas(middle);
   frame.render_widget(Clear, popup);
   let block = rounded_block(palette.accent).title(" help ");
   frame.render_widget(Paragraph::new(help_lines(palette)).block(block), popup);
}

fn help_lines(palette: &Theme) -> Vec<Line<'static>> {
   [
      ("Global", ""),
      ("  q / Ctrl-c", "quit"),
      ("  Space", "pause / resume metric updates"),
      ("  - / +", "adjust poll interval by 100ms (100ms..60s)"),
      ("  ?", "toggle this help overlay"),
      ("  R", "reconnect all hosts"),
      ("Overview", ""),
      ("  j/k, Up/Down, scroll", "move selection"),
      ("  g / G / PgUp / PgDn", "jump or page host list"),
      (
         "  Enter / click selected",
         "open detail view (online hosts only)",
      ),
      ("  P", "open fleet-wide process search"),
      ("  p", "pin / unpin host under [local]"),
      ("  !", "open interactive qsh/ssh shell on host"),
      ("  Left/Right, s / S", "cycle sort column / reverse sort"),
      ("  / or f", "filter hosts by name or label"),
      ("  h / o", "toggle hidden / offline hosts"),
      ("  r", "retry selected host"),
      ("Detail", ""),
      ("  Esc / Backspace", "close inspector or return to overview"),
      (
         "  [ ] / H L / click arrows",
         "switch prev / next reachable host",
      ),
      (
         "  1 2 3 4 / click pills",
         "toggle CPU / MEM / NET / PROC boxes",
      ),
      (
         "  n / N / click nic",
         "cycle network interface (all / per-NIC)",
      ),
      ("  !", "open interactive qsh/ssh shell on host"),
      ("  j/k, scroll, g/G", "scroll process list"),
      ("  Left/Right, h/l, s / S", "cycle process sort / reverse"),
      ("  t / e", "toggle process tree mode"),
      ("  c", "toggle process CPU% (100% total / per-core)"),
      ("  / or f", "filter processes"),
      ("  Enter / click selected", "inspect process (fetch CWD)"),
      ("  r", "reconnect current host"),
   ]
   .into_iter()
   .map(|(key, desc)| {
      if desc.is_empty() {
         Line::from(bold_span(key, palette.accent))
      } else {
         Line::from(vec![
            fg_span(key, palette.border_net),
            fg_span(format!("  {desc}"), palette.subtle),
         ])
      }
   })
   .collect()
}

/// Runs the interactive terminal UI until the user quits.
///
/// # Errors
/// Returns an error if terminal initialization, drawing, or input polling
/// fails.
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
