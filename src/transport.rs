use std::{
   io::{
      BufRead as _,
      BufReader,
      Write as _,
   },
   process::{
      Child,
      ChildStderr,
      ChildStdout,
      Command,
      ExitStatus,
      Stdio,
   },
   sync::{
      Arc,
      Mutex,
      mpsc::{
         self,
         Receiver,
         RecvError,
         RecvTimeoutError,
         Sender,
         TryRecvError,
      },
   },
   thread::{
      self,
      JoinHandle,
   },
   time::{
      Duration,
      Instant,
   },
};

#[cfg(feature = "quicsh")]
use quicsh::client::{
   Client as QuicClient,
   ConnectOptions as QuicConnectOptions,
   ExecEvent as QuicExecEvent,
   ExecStream as QuicExecStream,
};

use crate::{
   parser::{
      DecodedMessage,
      FrameDecoder,
   },
   probe::collect as probe,
   types::{
      ConnectionState,
      DEFAULT_INTERVAL_MS,
      HostCommand,
      HostEvent,
      HostEventKind,
      HostId,
      HostSpec,
      MIN_INTERVAL_MS,
      OsKind,
      ReconnectInfo,
      TransportKind,
   },
};

const STDERR_CAP: usize = 512;
const POLL_INTERVAL: Duration = Duration::from_millis(15);
#[cfg(feature = "quicsh")]
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
#[cfg(feature = "quicsh")]
const CWD_TIMEOUT: Duration = Duration::from_secs(3);
const MIN_STALE_AFTER: Duration = Duration::from_secs(3);
const MAX_BACKOFF_SECS: u64 = 30;
const MAX_RECONNECT_ATTEMPTS: u32 = 3;

enum StreamEvent {
   Decoded(DecodedMessage),
   Eof,
}

enum RemoteHandle {
   Process(Child),
   #[cfg(feature = "quicsh")]
   Quic(QuicClient),
}

impl RemoteHandle {
   fn close(&mut self) -> Option<ExitStatus> {
      match *self {
         Self::Process(ref mut child) => reap_child(child),
         #[cfg(feature = "quicsh")]
         Self::Quic(_) => None,
      }
   }

   #[cfg(feature = "quicsh")]
   fn rtt_micros(&self) -> Option<u32> {
      match self {
         Self::Process(_) => None,
         Self::Quic(client) => {
            client
               .rtt()
               .map(|dur| u32::try_from(dur.as_micros()).unwrap_or(u32::MAX))
         },
      }
   }

   #[cfg(not(feature = "quicsh"))]
   const fn rtt_micros(&self) -> Option<u32> {
      let Self::Process(_) = *self;
      None
   }
}

struct RemoteWorker<'worker> {
   host_id:          HostId,
   spec:             &'worker HostSpec,
   event_tx:         &'worker Sender<HostEvent>,
   stderr_buf:       Arc<Mutex<String>>,
   jitter:           Duration,
   handle:           Option<RemoteHandle>,
   reader_rx:        Option<Receiver<StreamEvent>>,
   active_transport: TransportKind,
   attempt:          u32,
   is_online:        bool,
   is_stale:         bool,
   gave_up:          bool,
   last_rtt:         Option<u32>,
   last_frame_at:    Option<Instant>,
   next_spawn_at:    Instant,
}

impl<'worker> RemoteWorker<'worker> {
   fn new(host_id: HostId, spec: &'worker HostSpec, event_tx: &'worker Sender<HostEvent>) -> Self {
      Self {
         host_id,
         spec,
         event_tx,
         stderr_buf: Arc::new(Mutex::new(String::new())),
         jitter: Duration::from_millis(
            u64::try_from(host_id.wrapping_mul(137) & 0x1FF).unwrap_or(0),
         ),
         handle: None,
         reader_rx: None,
         active_transport: spec.transport,
         attempt: 0,
         is_online: false,
         is_stale: false,
         gave_up: false,
         last_rtt: None,
         last_frame_at: None,
         next_spawn_at: Instant::now(),
      }
   }

   fn emit(&self, kind: HostEventKind) {
      emit(self.event_tx, self.host_id, kind);
   }

   fn emit_state(&self, state: ConnectionState) {
      emit_state(self.event_tx, self.host_id, state);
   }

   fn clear_session(&mut self) -> Option<ExitStatus> {
      let status = self.handle.as_mut().and_then(RemoteHandle::close);
      self.handle = None;
      self.reader_rx = None;
      self.is_online = false;
      self.is_stale = false;
      self.last_rtt = None;
      self.last_frame_at = None;
      status
   }

   fn reset_for_reconnect(&mut self, transport: TransportKind) {
      let _ = self.clear_session();
      self.active_transport = transport;
      self.attempt = 0;
      self.gave_up = false;
      self.next_spawn_at = Instant::now();
      self.emit(HostEventKind::TransportChanged(transport));
      self.emit_state(ConnectionState::Connecting);
   }

   fn record_failure(&mut self, reason: String) {
      self.attempt = self.attempt.saturating_add(1);
      self.emit_state(ConnectionState::Offline(reason));
      if self.attempt >= MAX_RECONNECT_ATTEMPTS {
         self.gave_up = true;
         return;
      }
      let next_retry = Instant::now() + backoff_delay(self.attempt) + self.jitter;
      self.next_spawn_at = next_retry;
      self.emit_state(ConnectionState::Reconnecting(ReconnectInfo {
         attempt: self.attempt,
         next_retry,
      }));
   }

   fn spawn_or_backoff(&mut self, interval_ms: u64) {
      if let Ok(mut guard) = self.stderr_buf.lock() {
         guard.clear();
      }
      match spawn_remote_session(
         self.spec,
         self.active_transport,
         interval_ms,
         Arc::clone(&self.stderr_buf),
      ) {
         Ok((new_handle, new_reader_rx, resolved_transport)) => {
            if resolved_transport != self.active_transport {
               self.active_transport = resolved_transport;
               self.emit(HostEventKind::TransportChanged(resolved_transport));
            }
            self.handle = Some(new_handle);
            self.reader_rx = Some(new_reader_rx);
            self.last_rtt = None;
            self.last_frame_at = None;
            self.is_online = false;
            self.is_stale = false;
         },
         Err(err_msg) => self.record_failure(err_msg),
      }
   }

   fn handle_timeout(&mut self, stale_after: Duration) {
      if self.handle.is_none() {
         return;
      }
      let reader_done = self.reader_rx.take().is_none_or(|reader_rx| {
         let done = self.drain_reader(&reader_rx);
         self.reader_rx = Some(reader_rx);
         done
      });
      if reader_done {
         self.handle_disconnect();
         return;
      }
      if self.is_online
         && let Some(rtt_micros) = self.handle.as_ref().and_then(RemoteHandle::rtt_micros)
         && self.last_rtt != Some(rtt_micros)
      {
         self.last_rtt = Some(rtt_micros);
         self.emit(HostEventKind::Rtt(rtt_micros));
      }
      if self.is_online
         && !self.is_stale
         && self
            .last_frame_at
            .is_some_and(|last| Instant::now().saturating_duration_since(last) >= stale_after)
      {
         self.emit_state(ConnectionState::Stale);
         self.is_stale = true;
      }
   }

   fn drain_reader(&mut self, reader_rx: &Receiver<StreamEvent>) -> bool {
      loop {
         match reader_rx.try_recv() {
            Ok(StreamEvent::Decoded(DecodedMessage::Hello(info))) => {
               self.emit(HostEventKind::Hello(info));
               self.emit_state(ConnectionState::Online);
               self.attempt = 0;
               self.is_online = true;
               self.is_stale = false;
               self.last_frame_at = Some(Instant::now());
            },
            Ok(StreamEvent::Decoded(DecodedMessage::Frame(frame))) => {
               self.emit(HostEventKind::Frame(frame));
               self.last_frame_at = Some(Instant::now());
               if self.is_stale {
                  self.emit_state(ConnectionState::Online);
                  self.is_stale = false;
               }
            },
            Ok(StreamEvent::Eof) | Err(TryRecvError::Disconnected) => return true,
            Err(TryRecvError::Empty) => return false,
         }
      }
   }

   fn handle_disconnect(&mut self) {
      let was_online = self.is_online;
      let status = self.clear_session();
      if !was_online && self.active_transport == TransportKind::Qsh {
         self.active_transport = TransportKind::Ssh;
         self.next_spawn_at = Instant::now();
         self.emit(HostEventKind::TransportChanged(TransportKind::Ssh));
         return;
      }
      let reason = if status.is_none_or(|exit_status| !exit_status.success()) {
         stderr_reason(&self.stderr_buf)
      } else {
         String::from("connection closed")
      };
      self.record_failure(reason);
   }
}

pub struct FleetManager {
   commands: Vec<Sender<HostCommand>>,
   workers:  Vec<JoinHandle<()>>,
}

impl FleetManager {
   #[must_use]
   pub fn spawn(hosts: &[HostSpec], interval: Duration) -> (Self, Receiver<HostEvent>) {
      let (event_tx, event_rx) = mpsc::channel();
      let mut commands = Vec::with_capacity(hosts.len());
      let mut workers = Vec::with_capacity(hosts.len());

      for (host_id, spec) in hosts.iter().enumerate() {
         let (cmd_tx, cmd_rx) = mpsc::channel();
         let worker_tx = event_tx.clone();
         let worker_spec = spec.clone();
         let worker = thread::spawn(move || {
            if worker_spec.is_local {
               run_local_host(host_id, &worker_tx, &cmd_rx, interval);
            } else {
               run_remote_host(host_id, &worker_spec, &worker_tx, &cmd_rx, interval);
            }
         });
         commands.push(cmd_tx);
         workers.push(worker);
      }

      (Self { commands, workers }, event_rx)
   }

   pub fn reconnect(&self, host_id: HostId) {
      if let Some(sender) = self.commands.get(host_id) {
         let _ = sender.send(HostCommand::Reconnect);
      }
   }

   pub fn reconnect_all(&self) {
      for sender in &self.commands {
         let _ = sender.send(HostCommand::Reconnect);
      }
   }

   pub fn set_interval(&self, interval: Duration) {
      for sender in &self.commands {
         let _ = sender.send(HostCommand::SetInterval(interval));
      }
   }

   pub fn request_proc_cwd(&self, host_id: HostId, pid: u32, os_kind: OsKind) {
      if let Some(sender) = self.commands.get(host_id) {
         let _ = sender.send(HostCommand::FetchProcCwd { pid, os: os_kind });
      }
   }
}

impl Drop for FleetManager {
   fn drop(&mut self) {
      for sender in &self.commands {
         let _ = sender.send(HostCommand::Shutdown);
      }
      for worker in self.workers.drain(..) {
         let _ = worker.join();
      }
   }
}

fn emit(event_tx: &Sender<HostEvent>, host_id: HostId, kind: HostEventKind) {
   let _ = event_tx.send(HostEvent { host_id, kind });
}

fn emit_state(event_tx: &Sender<HostEvent>, host_id: HostId, state: ConnectionState) {
   emit(event_tx, host_id, HostEventKind::StateChanged(state));
}

fn send_cwd(event_tx: &Sender<HostEvent>, host_id: HostId, pid: u32, cwd: Option<String>) {
   emit(event_tx, host_id, HostEventKind::ProcCwd { pid, cwd });
}

fn run_local_host(
   host_id: HostId,
   event_tx: &Sender<HostEvent>,
   cmd_rx: &Receiver<HostCommand>,
   mut interval: Duration,
) {
   let mut seq = 0_u64;
   let mut cache = probe::LocalProbeCache::default();
   'outer: loop {
      emit_state(event_tx, host_id, ConnectionState::Connecting);
      let interval_ms = u64::try_from(interval.as_millis())
         .unwrap_or(DEFAULT_INTERVAL_MS)
         .max(MIN_INTERVAL_MS);
      let online = match probe::collect_local_hello() {
         Ok(info) => {
            emit(event_tx, host_id, HostEventKind::Hello(info));
            emit_state(event_tx, host_id, ConnectionState::Online);
            seq = seq.wrapping_add(1);
            if let Ok(frame) = probe::collect_local_frame(seq, interval_ms, &mut cache) {
               emit(event_tx, host_id, HostEventKind::Frame(Box::new(frame)));
            }
            true
         },
         Err(err) => {
            emit_state(event_tx, host_id, ConnectionState::Offline(err.to_string()));
            false
         },
      };

      loop {
         let cmd = if online {
            cmd_rx.recv_timeout(interval)
         } else {
            cmd_rx
               .recv()
               .map_err(|RecvError| RecvTimeoutError::Disconnected)
         };
         match cmd {
            Ok(HostCommand::Shutdown) | Err(RecvTimeoutError::Disconnected) => break 'outer,
            Ok(HostCommand::Reconnect) => {
               seq = 0;
               cache = probe::LocalProbeCache::default();
               continue 'outer;
            },
            Ok(HostCommand::SetInterval(next)) => interval = next,
            Ok(HostCommand::FetchProcCwd { pid, os: _os_kind }) => {
               send_cwd(event_tx, host_id, pid, probe::collect_local_proc_cwd(pid));
            },
            Err(RecvTimeoutError::Timeout) => {
               seq = seq.wrapping_add(1);
               let ms = u64::try_from(interval.as_millis())
                  .unwrap_or(DEFAULT_INTERVAL_MS)
                  .max(MIN_INTERVAL_MS);
               if let Ok(frame) = probe::collect_local_frame(seq, ms, &mut cache) {
                  emit(event_tx, host_id, HostEventKind::Frame(Box::new(frame)));
               }
            },
         }
      }
   }
}

fn run_remote_host(
   host_id: HostId,
   spec: &HostSpec,
   event_tx: &Sender<HostEvent>,
   cmd_rx: &Receiver<HostCommand>,
   interval: Duration,
) {
   let mut interval_ms = u64::try_from(interval.as_millis()).unwrap_or(u64::MAX);
   let mut stale_after = interval.saturating_mul(3).max(MIN_STALE_AFTER);
   let mut worker = RemoteWorker::new(host_id, spec, event_tx);
   worker.emit_state(ConnectionState::Connecting);

   loop {
      let now = Instant::now();
      if !worker.gave_up && worker.handle.is_none() && now >= worker.next_spawn_at {
         worker.spawn_or_backoff(interval_ms);
      }

      let cmd = if worker.gave_up {
         cmd_rx
            .recv()
            .map_err(|RecvError| RecvTimeoutError::Disconnected)
      } else {
         let timeout = if worker.handle.is_some() {
            POLL_INTERVAL
         } else {
            worker.next_spawn_at.saturating_duration_since(now)
         };
         cmd_rx.recv_timeout(timeout)
      };

      match cmd {
         Ok(HostCommand::Shutdown) | Err(RecvTimeoutError::Disconnected) => {
            let _ = worker.clear_session();
            break;
         },
         Ok(HostCommand::Reconnect) => worker.reset_for_reconnect(spec.transport),
         Ok(HostCommand::SetInterval(next)) => {
            interval_ms = u64::try_from(next.as_millis()).unwrap_or(u64::MAX);
            stale_after = next.saturating_mul(3).max(MIN_STALE_AFTER);
            if worker.handle.is_some() {
               worker.reset_for_reconnect(worker.active_transport);
            }
         },
         Ok(HostCommand::FetchProcCwd { pid, os: os_kind }) => {
            dispatch_cwd_fetch(
               worker.handle.as_ref(),
               worker.active_transport,
               host_id,
               spec,
               event_tx,
               pid,
               os_kind,
            );
         },
         Err(RecvTimeoutError::Timeout) => worker.handle_timeout(stale_after),
      }
   }
}

fn build_remote_command(spec: &HostSpec, transport: TransportKind) -> Command {
   let program = match transport {
      TransportKind::Ssh => "ssh",
      TransportKind::Qsh => "qsh",
   };
   let mut command = Command::new(program);
   command.args([
      "-T",
      "-o",
      "ControlMaster=no",
      "-o",
      "ControlPath=none",
      "-o",
      "BatchMode=yes",
      "-o",
      "ConnectTimeout=3",
   ]);
   match transport {
      TransportKind::Ssh => {
         command.args([
            "-o",
            "ConnectionAttempts=1",
            "-o",
            "ServerAliveInterval=5",
            "-o",
            "ServerAliveCountMax=2",
            "-o",
            "ClearAllForwardings=yes",
         ]);
      },
      TransportKind::Qsh => {
         command.args(["-S", "none"]);
      },
   }
   command
      .args(&spec.ssh_args)
      .arg(spec.ssh_target())
      .args(["sh", "-s"]);
   command
}

fn spawn_remote_session(
   spec: &HostSpec,
   transport: TransportKind,
   interval_ms: u64,
   stderr_buf: Arc<Mutex<String>>,
) -> Result<(RemoteHandle, Receiver<StreamEvent>, TransportKind), String> {
   #[cfg(feature = "quicsh")]
   if transport == TransportKind::Qsh && spec.ssh_args.is_empty() {
      if let Ok((handle, reader_rx)) =
         spawn_quicsh_session(spec, interval_ms, Arc::clone(&stderr_buf))
      {
         return Ok((handle, reader_rx, TransportKind::Qsh));
      }
      return spawn_remote_child(spec, TransportKind::Ssh, interval_ms, stderr_buf)
         .map(|(child, reader_rx)| (RemoteHandle::Process(child), reader_rx, TransportKind::Ssh));
   }

   spawn_remote_child(spec, transport, interval_ms, stderr_buf)
      .map(|(child, reader_rx)| (RemoteHandle::Process(child), reader_rx, transport))
}

#[cfg(feature = "quicsh")]
fn spawn_quicsh_session(
   spec: &HostSpec,
   interval_ms: u64,
   stderr_buf: Arc<Mutex<String>>,
) -> Result<(RemoteHandle, Receiver<StreamEvent>), String> {
   let options = QuicConnectOptions::new(spec.ssh_target()).connect_timeout(CONNECT_TIMEOUT);
   let client = QuicClient::connect(&options).map_err(|err| format!("quicsh: {err}"))?;
   let stream = client
      .exec("sh -s")
      .map_err(|err| format!("quicsh exec: {err}"))?;

   let script = probe::bootstrap_script(interval_ms);
   stream
      .write_stdin(script.as_bytes())
      .map_err(|err| format!("quicsh stdin: {err}"))?;
   stream
      .close_stdin()
      .map_err(|err| format!("quicsh eof: {err}"))?;

   let (stream_tx, stream_rx) = mpsc::channel();
   let _ = spawn_quicsh_reader(stream, stream_tx, stderr_buf);
   Ok((RemoteHandle::Quic(client), stream_rx))
}

#[cfg(feature = "quicsh")]
fn spawn_quicsh_reader(
   stream: QuicExecStream,
   event_tx: Sender<StreamEvent>,
   stderr_buf: Arc<Mutex<String>>,
) -> JoinHandle<()> {
   thread::spawn(move || {
      let mut decoder = FrameDecoder::new();
      let mut pending = Vec::new();
      while let Ok(item) = stream.events().recv() {
         match item {
            QuicExecEvent::Stdout(chunk) => {
               pending.extend_from_slice(&chunk);
               while let Some(pos) = pending.iter().position(|&byte| byte == b'\n') {
                  let raw_line: Vec<u8> = pending.drain(..=pos).collect();
                  let text = String::from_utf8_lossy(&raw_line);
                  if let Some(msg) = decoder.push_line(text.trim_end())
                     && event_tx.send(StreamEvent::Decoded(msg)).is_err()
                  {
                     return;
                  }
               }
            },
            QuicExecEvent::Stderr(chunk) => {
               if let Ok(mut guard) = stderr_buf.lock() {
                  for line in String::from_utf8_lossy(&chunk).lines() {
                     push_stderr_line(&mut guard, line.trim_end());
                  }
               }
            },
            QuicExecEvent::Failed(reason) => {
               if let Ok(mut guard) = stderr_buf.lock() {
                  push_stderr_line(&mut guard, &reason);
               }
               break;
            },
            QuicExecEvent::Exit(_) => {},
         }
      }
      let _ = event_tx.send(StreamEvent::Eof);
   })
}

fn dispatch_cwd_fetch(
   handle: Option<&RemoteHandle>,
   transport: TransportKind,
   host_id: HostId,
   spec: &HostSpec,
   event_tx: &Sender<HostEvent>,
   pid: u32,
   os_kind: OsKind,
) {
   #[cfg(feature = "quicsh")]
   if let Some(RemoteHandle::Quic(client)) = handle {
      spawn_quicsh_cwd_worker(client, host_id, event_tx.clone(), pid, os_kind);
      return;
   }
   let _ = handle;
   spawn_cwd_worker(
      host_id,
      spec.clone(),
      transport,
      event_tx.clone(),
      pid,
      os_kind,
   );
}

#[cfg(feature = "quicsh")]
fn spawn_quicsh_cwd_worker(
   client: &QuicClient,
   host_id: HostId,
   event_tx: Sender<HostEvent>,
   pid: u32,
   os_kind: OsKind,
) {
   let Ok(stream) = client.exec("sh -s") else {
      send_cwd(&event_tx, host_id, pid, None);
      return;
   };
   let mut cmd = probe::cwd_probe_command(os_kind, pid);
   cmd.push('\n');
   if stream.write_stdin(cmd.as_bytes()).is_err() || stream.close_stdin().is_err() {
      send_cwd(&event_tx, host_id, pid, None);
      return;
   }
   thread::spawn(move || {
      let deadline = Instant::now() + CWD_TIMEOUT;
      let mut out = Vec::new();
      loop {
         let remaining = deadline.saturating_duration_since(Instant::now());
         if remaining.is_zero() {
            break;
         }
         match stream.events().recv_timeout(remaining) {
            Ok(QuicExecEvent::Stdout(chunk)) => out.extend_from_slice(&chunk),
            Ok(QuicExecEvent::Stderr(_) | QuicExecEvent::Exit(_)) => {},
            Ok(QuicExecEvent::Failed(_)) | Err(_) => break,
         }
      }
      let cwd = String::from_utf8_lossy(&out)
         .lines()
         .map(str::trim)
         .find(|line| !line.is_empty())
         .map(str::to_owned);
      send_cwd(&event_tx, host_id, pid, cwd);
   });
}

fn spawn_remote_child(
   spec: &HostSpec,
   transport: TransportKind,
   interval_ms: u64,
   stderr_buf: Arc<Mutex<String>>,
) -> Result<(Child, Receiver<StreamEvent>), String> {
   let mut command = build_remote_command(spec, transport);
   let mut child = command
      .stdin(Stdio::piped())
      .stdout(Stdio::piped())
      .stderr(Stdio::piped())
      .spawn()
      .map_err(|err| format!("spawn {transport} failed: {err}"))?;

   if let Some(mut stdin) = child.stdin.take() {
      let script = probe::bootstrap_script(interval_ms);
      let _ = stdin.write_all(script.as_bytes());
      let _ = stdin.flush();
   }
   if let Some(stderr_handle) = child.stderr.take() {
      let _ = spawn_stderr_reader(stderr_handle, stderr_buf);
   }
   let (stream_tx, stream_rx) = mpsc::channel();
   match child.stdout.take() {
      Some(stdout_handle) => {
         let _ = spawn_stdout_reader(stdout_handle, stream_tx);
      },
      None => {
         let _ = stream_tx.send(StreamEvent::Eof);
      },
   }
   Ok((child, stream_rx))
}

fn spawn_stdout_reader(stdout: ChildStdout, event_tx: Sender<StreamEvent>) -> JoinHandle<()> {
   thread::spawn(move || {
      let mut decoder = FrameDecoder::new();
      let mut reader = BufReader::new(stdout);
      let mut line = String::new();
      loop {
         line.clear();
         match reader.read_line(&mut line) {
            Ok(0) | Err(_) => {
               let _ = event_tx.send(StreamEvent::Eof);
               break;
            },
            Ok(_) => {
               if let Some(msg) = decoder.push_line(line.trim_end())
                  && event_tx.send(StreamEvent::Decoded(msg)).is_err()
               {
                  break;
               }
            },
         }
      }
   })
}

fn spawn_stderr_reader(stderr: ChildStderr, buffer: Arc<Mutex<String>>) -> JoinHandle<()> {
   thread::spawn(move || {
      for line in BufReader::new(stderr).lines().map_while(Result::ok) {
         let Ok(mut guard) = buffer.lock() else {
            break;
         };
         push_stderr_line(&mut guard, line.trim_end());
      }
   })
}

fn push_stderr_line(buffer: &mut String, line: &str) {
   if line.is_empty() {
      return;
   }
   if !buffer.is_empty() {
      buffer.push('\n');
   }
   buffer.push_str(line);
   if buffer.len() > STDERR_CAP {
      let mut start = buffer.len() - STDERR_CAP;
      while start < buffer.len() && !buffer.is_char_boundary(start) {
         start += 1;
      }
      buffer.drain(..start);
   }
}

fn stderr_reason(buffer: &Arc<Mutex<String>>) -> String {
   buffer
      .lock()
      .ok()
      .map(|guard| guard.trim().to_owned())
      .filter(|text| !text.is_empty())
      .unwrap_or_else(|| String::from("ssh exited with error"))
}

fn spawn_cwd_worker(
   host_id: HostId,
   spec: HostSpec,
   transport: TransportKind,
   event_tx: Sender<HostEvent>,
   pid: u32,
   os_kind: OsKind,
) {
   thread::spawn(move || {
      let mut command = build_remote_command(&spec, transport);
      let Ok(mut child) = command
         .stdin(Stdio::piped())
         .stdout(Stdio::piped())
         .stderr(Stdio::null())
         .spawn()
      else {
         send_cwd(&event_tx, host_id, pid, None);
         return;
      };
      if let Some(mut stdin) = child.stdin.take() {
         let cmd = probe::cwd_probe_command(os_kind, pid);
         let _ = stdin.write_all(cmd.as_bytes());
         let _ = stdin.write_all(b"\n");
         let _ = stdin.flush();
      }
      let cwd = child.stdout.take().and_then(|stdout_handle| {
         BufReader::new(stdout_handle)
            .lines()
            .map_while(Result::ok)
            .find_map(|line| {
               let trimmed = line.trim();
               (!trimmed.is_empty()).then(|| trimmed.to_owned())
            })
      });
      let _ = child.wait();
      send_cwd(&event_tx, host_id, pid, cwd);
   });
}

fn reap_child(child: &mut Child) -> Option<ExitStatus> {
   if let Ok(Some(exit_status)) = child.try_wait() {
      return Some(exit_status);
   }
   let _ = child.kill();
   child.wait().ok()
}

const fn backoff_delay(attempt: u32) -> Duration {
   let shift = attempt.saturating_sub(1);
   let secs = 1_u64 << if shift > 5 { 5 } else { shift };
   Duration::from_secs(if secs > MAX_BACKOFF_SECS {
      MAX_BACKOFF_SECS
   } else {
      secs
   })
}
