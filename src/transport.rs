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

use crate::{
   parser::{
      DecodedMessage,
      FrameDecoder,
   },
   probe,
   types::{
      ConnectionState,
      HostCommand,
      HostEvent,
      HostId,
      HostSpec,
      OsKind,
      ReconnectInfo,
   },
};

const STDERR_CAP: usize = 512;
const POLL_INTERVAL_MS: u64 = 100;

enum StreamEvent {
   Decoded(DecodedMessage),
   Eof,
}

struct RemoteState {
   child:         Option<Child>,
   reader_rx:     Option<Receiver<StreamEvent>>,
   attempt:       u32,
   is_online:     bool,
   is_stale:      bool,
   last_frame_at: Option<Instant>,
   next_spawn_at: Instant,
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
         let worker_event_tx = event_tx.clone();
         let worker_spec = spec.clone();
         let worker = thread::spawn(move || {
            if worker_spec.is_local {
               run_local_host(host_id, &worker_event_tx, &cmd_rx, interval);
            } else {
               run_remote_host(host_id, &worker_spec, &worker_event_tx, &cmd_rx, interval);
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

fn emit_state(event_tx: &Sender<HostEvent>, host_id: HostId, state: ConnectionState) {
   let _ = event_tx.send(HostEvent::StateChanged { host_id, state });
}

fn run_local_host(
   host_id: HostId,
   event_tx: &Sender<HostEvent>,
   cmd_rx: &Receiver<HostCommand>,
   interval: Duration,
) {
   let mut seq: u64 = 0;

   'outer: loop {
      emit_state(event_tx, host_id, ConnectionState::Connecting);

      match probe::collect_local_hello() {
         Ok(info) => {
            let _ = event_tx.send(HostEvent::Hello { host_id, info });
            emit_state(event_tx, host_id, ConnectionState::Online);
            seq = seq.wrapping_add(1);
            if let Ok(frame) = probe::collect_local_frame(seq) {
               let _ = event_tx.send(HostEvent::Frame {
                  host_id,
                  frame: Box::new(frame),
               });
            }
         },
         Err(err) => {
            emit_state(event_tx, host_id, ConnectionState::Offline(err.to_string()));
            loop {
               match cmd_rx.recv() {
                  Ok(HostCommand::Shutdown) | Err(_) => break 'outer,
                  Ok(HostCommand::Reconnect) => {
                     seq = 0;
                     continue 'outer;
                  },
                  Ok(HostCommand::FetchProcCwd { pid, os: _os_kind }) => {
                     let cwd = probe::collect_local_proc_cwd(pid);
                     let _ = event_tx.send(HostEvent::ProcCwd { host_id, pid, cwd });
                  },
               }
            }
         },
      }

      loop {
         match cmd_rx.recv_timeout(interval) {
            Ok(HostCommand::Shutdown) | Err(RecvTimeoutError::Disconnected) => break 'outer,
            Ok(HostCommand::Reconnect) => {
               seq = 0;
               continue 'outer;
            },
            Ok(HostCommand::FetchProcCwd { pid, os: _os_kind }) => {
               let cwd = probe::collect_local_proc_cwd(pid);
               let _ = event_tx.send(HostEvent::ProcCwd { host_id, pid, cwd });
            },
            Err(RecvTimeoutError::Timeout) => {
               seq = seq.wrapping_add(1);
               if let Ok(frame) = probe::collect_local_frame(seq) {
                  let _ = event_tx.send(HostEvent::Frame {
                     host_id,
                     frame: Box::new(frame),
                  });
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
   let interval_ms = u64::try_from(interval.as_millis()).unwrap_or(u64::MAX);
   let stale_after = interval.saturating_mul(3);
   let poll = Duration::from_millis(POLL_INTERVAL_MS);
   let jitter = Duration::from_millis((host_id.wrapping_mul(137) & 0x1FF) as u64);
   let stderr_buf = Arc::new(Mutex::new(String::new()));

   let mut state = RemoteState {
      child:         None,
      reader_rx:     None,
      attempt:       0,
      is_online:     false,
      is_stale:      false,
      last_frame_at: None,
      next_spawn_at: Instant::now(),
   };

   emit_state(event_tx, host_id, ConnectionState::Connecting);

   loop {
      let now = Instant::now();

      if state.child.is_none() && now >= state.next_spawn_at {
         if let Ok(mut guard) = stderr_buf.lock() {
            guard.clear();
         }
         match spawn_ssh_child(spec, interval_ms, Arc::clone(&stderr_buf)) {
            Ok((new_child, new_reader_rx)) => {
               state.child = Some(new_child);
               state.reader_rx = Some(new_reader_rx);
               state.last_frame_at = None;
               state.is_online = false;
               state.is_stale = false;
            },
            Err(err_msg) => {
               emit_state(event_tx, host_id, ConnectionState::Offline(err_msg));
               state.attempt = state.attempt.saturating_add(1);
               let delay = backoff_delay(state.attempt) + jitter;
               let next_retry = now + delay;
               emit_state(
                  event_tx,
                  host_id,
                  ConnectionState::Reconnecting(ReconnectInfo {
                     attempt: state.attempt,
                     next_retry,
                  }),
               );
               state.next_spawn_at = next_retry;
            },
         }
      }

      let timeout = if state.child.is_some() {
         poll
      } else {
         state.next_spawn_at.saturating_duration_since(now)
      };

      match cmd_rx.recv_timeout(timeout) {
         Ok(HostCommand::Shutdown) | Err(RecvTimeoutError::Disconnected) => {
            if let Some(ref mut child_handle) = state.child {
               let _ = reap_child(child_handle);
            }
            break;
         },
         Ok(HostCommand::Reconnect) => {
            if let Some(ref mut child_handle) = state.child {
               let _ = reap_child(child_handle);
            }
            state.child = None;
            state.reader_rx = None;
            state.attempt = 0;
            state.is_online = false;
            state.is_stale = false;
            state.last_frame_at = None;
            state.next_spawn_at = Instant::now();
            emit_state(event_tx, host_id, ConnectionState::Connecting);
         },
         Ok(HostCommand::FetchProcCwd { pid, os: os_kind }) => {
            spawn_cwd_worker(host_id, spec.clone(), event_tx.clone(), pid, os_kind);
         },
         Err(RecvTimeoutError::Timeout) => {
            handle_remote_timeout(
               &mut state,
               event_tx,
               host_id,
               &stderr_buf,
               jitter,
               stale_after,
            );
         },
      }
   }
}

fn handle_remote_timeout(
   state: &mut RemoteState,
   event_tx: &Sender<HostEvent>,
   host_id: HostId,
   stderr_buf: &Arc<Mutex<String>>,
   jitter: Duration,
   stale_after: Duration,
) {
   if state.child.is_none() {
      return;
   }

   let reader_done = match state.reader_rx.take() {
      Some(reader_channel) => {
         let done = drain_reader_events(
            &reader_channel,
            event_tx,
            host_id,
            &mut state.attempt,
            &mut state.is_online,
            &mut state.is_stale,
            &mut state.last_frame_at,
         );
         state.reader_rx = Some(reader_channel);
         done
      },
      None => true,
   };

   if reader_done {
      let next_retry = handle_disconnect(state, event_tx, host_id, stderr_buf, jitter);
      state.next_spawn_at = next_retry;
      return;
   }
   if state.is_online
      && !state.is_stale
      && let Some(last) = state.last_frame_at
   {
      let elapsed = Instant::now().saturating_duration_since(last);
      if elapsed >= stale_after {
         emit_state(event_tx, host_id, ConnectionState::Stale);
         state.is_stale = true;
      }
   }
}

fn drain_reader_events(
   reader_rx: &Receiver<StreamEvent>,
   event_tx: &Sender<HostEvent>,
   host_id: HostId,
   attempt: &mut u32,
   is_online: &mut bool,
   is_stale: &mut bool,
   last_frame_at: &mut Option<Instant>,
) -> bool {
   loop {
      match reader_rx.try_recv() {
         Ok(StreamEvent::Decoded(DecodedMessage::Hello(info))) => {
            let _ = event_tx.send(HostEvent::Hello { host_id, info });
            emit_state(event_tx, host_id, ConnectionState::Online);
            *attempt = 0;
            *is_online = true;
            *is_stale = false;
            *last_frame_at = Some(Instant::now());
         },
         Ok(StreamEvent::Decoded(DecodedMessage::Frame(frame))) => {
            let _ = event_tx.send(HostEvent::Frame { host_id, frame });
            *last_frame_at = Some(Instant::now());
            if *is_stale {
               emit_state(event_tx, host_id, ConnectionState::Online);
               *is_stale = false;
            }
         },
         Ok(StreamEvent::Eof) | Err(TryRecvError::Disconnected) => return true,
         Err(TryRecvError::Empty) => return false,
      }
   }
}

fn handle_disconnect(
   state: &mut RemoteState,
   event_tx: &Sender<HostEvent>,
   host_id: HostId,
   stderr_buf: &Arc<Mutex<String>>,
   jitter: Duration,
) -> Instant {
   let status = state.child.as_mut().and_then(reap_child);
   state.child = None;
   state.reader_rx = None;
   state.is_online = false;
   state.is_stale = false;
   state.last_frame_at = None;
   state.attempt = state.attempt.saturating_add(1);

   let delay = backoff_delay(state.attempt) + jitter;
   let next_retry = Instant::now() + delay;

   let has_error = status.is_none_or(|exit_status| !exit_status.success());
   if has_error {
      let reason = stderr_reason(stderr_buf);
      emit_state(event_tx, host_id, ConnectionState::Offline(reason));
   }

   emit_state(
      event_tx,
      host_id,
      ConnectionState::Reconnecting(ReconnectInfo {
         attempt: state.attempt,
         next_retry,
      }),
   );

   next_retry
}

fn spawn_ssh_child(
   spec: &HostSpec,
   interval_ms: u64,
   stderr_buf: Arc<Mutex<String>>,
) -> Result<(Child, Receiver<StreamEvent>), String> {
   let mut command = Command::new("ssh");
   command
      .arg("-T")
      .arg("-o")
      .arg("ControlMaster=no")
      .arg("-o")
      .arg("ControlPath=none")
      .arg("-o")
      .arg("BatchMode=yes")
      .arg("-o")
      .arg("ConnectTimeout=3")
      .arg("-o")
      .arg("ConnectionAttempts=1")
      .arg("-o")
      .arg("ServerAliveInterval=5")
      .arg("-o")
      .arg("ServerAliveCountMax=2")
      .arg("-o")
      .arg("ClearAllForwardings=yes")
      .args(&spec.ssh_args)
      .arg(spec.ssh_target())
      .arg("sh")
      .arg("-s")
      .stdin(Stdio::piped())
      .stdout(Stdio::piped())
      .stderr(Stdio::piped());

   let mut child = command
      .spawn()
      .map_err(|err| format!("spawn ssh failed: {err}"))?;

   if let Some(mut stdin) = child.stdin.take() {
      let script = probe::bootstrap_script(interval_ms);
      let _ = stdin.write_all(script.as_bytes());
      let _ = stdin.flush();
   }

   let stdout = child.stdout.take();
   let stderr = child.stderr.take();

   if let Some(stderr_handle) = stderr {
      let _ = spawn_stderr_reader(stderr_handle, stderr_buf);
   }

   let (stream_tx, stream_rx) = mpsc::channel();
   match stdout {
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
               let trimmed = line.trim_end();
               if let Some(message) = decoder.push_line(trimmed)
                  && event_tx.send(StreamEvent::Decoded(message)).is_err()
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
      let mut reader = BufReader::new(stderr);
      let mut line = String::new();
      loop {
         line.clear();
         match reader.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {
               let trimmed = line.trim_end();
               if trimmed.is_empty() {
                  continue;
               }
               if let Ok(mut guard) = buffer.lock() {
                  push_stderr_line(&mut guard, trimmed);
               } else {
                  break;
               }
            },
         }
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
      let excess = buffer.len() - STDERR_CAP;
      let mut start = excess;
      while start < buffer.len() && !buffer.is_char_boundary(start) {
         start += 1;
      }
      buffer.drain(..start);
   }
}

fn stderr_reason(buffer: &Arc<Mutex<String>>) -> String {
   buffer.lock().map_or_else(
      |_| String::from("ssh exited with error"),
      |guard| {
         let trimmed = guard.trim();
         if trimmed.is_empty() {
            String::from("ssh exited with error")
         } else {
            trimmed.to_owned()
         }
      },
   )
}

fn spawn_cwd_worker(
   host_id: HostId,
   spec: HostSpec,
   event_tx: Sender<HostEvent>,
   pid: u32,
   os_kind: OsKind,
) {
   thread::spawn(move || {
      let mut command = Command::new("ssh");
      command
         .arg("-T")
         .arg("-o")
         .arg("ControlMaster=no")
         .arg("-o")
         .arg("ControlPath=none")
         .arg("-o")
         .arg("BatchMode=yes")
         .arg("-o")
         .arg("ConnectTimeout=3")
         .arg("-o")
         .arg("ConnectionAttempts=1")
         .arg("-o")
         .arg("ServerAliveInterval=5")
         .arg("-o")
         .arg("ServerAliveCountMax=2")
         .arg("-o")
         .arg("ClearAllForwardings=yes")
         .args(&spec.ssh_args)
         .arg(spec.ssh_target())
         .arg("sh")
         .arg("-s")
         .stdin(Stdio::piped())
         .stdout(Stdio::piped())
         .stderr(Stdio::null());

      let Ok(mut child) = command.spawn() else {
         let _ = event_tx.send(HostEvent::ProcCwd {
            host_id,
            pid,
            cwd: None,
         });
         return;
      };

      if let Some(mut stdin) = child.stdin.take() {
         let cmd = probe::cwd_probe_command(os_kind, pid);
         let _ = stdin.write_all(cmd.as_bytes());
         let _ = stdin.write_all(b"\n");
         let _ = stdin.flush();
      }

      let mut cwd: Option<String> = None;
      if let Some(stdout_handle) = child.stdout.take() {
         let mut reader = BufReader::new(stdout_handle);
         let mut line = String::new();
         loop {
            line.clear();
            match reader.read_line(&mut line) {
               Ok(0) | Err(_) => break,
               Ok(_) => {
                  let trimmed = line.trim_end();
                  if !trimmed.is_empty() {
                     cwd = Some(trimmed.to_owned());
                     break;
                  }
               },
            }
         }
      }

      let _ = child.wait();
      let _ = event_tx.send(HostEvent::ProcCwd { host_id, pid, cwd });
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
   let shift = if attempt <= 1 {
      0
   } else {
      let raw_shift = attempt - 1;
      if raw_shift > 5 { 5 } else { raw_shift }
   };
   let secs = 1_u64 << shift;
   let capped = if secs > 30 { 30 } else { secs };
   Duration::from_secs(capped)
}
