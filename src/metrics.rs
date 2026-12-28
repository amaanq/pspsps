use std::{
   cmp::Ordering,
   collections::{
      HashMap,
      HashSet,
   },
   time::Instant,
};

use crate::types::{
   CpuBreakdown,
   DiskIoRate,
   GpuPowerState,
   HostHistory,
   HostInfo,
   HostSnapshot,
   MemMetrics,
   NetInterfaceRate,
   ProcRow,
   ProcSortKey,
   RawCpuSample,
   RawCpuTicks,
   RawDiskDev,
   RawFrame,
   RawGpu,
   RawMemSample,
   RawNetDev,
   RawProc,
   RawSensor,
};

const TENTHS_MAX: u16 = 1000;
const TEMP_MIN_MILLI: i32 = -40_000;
const TEMP_MAX_MILLI: i32 = 150_000;

const CPU_CHIP_PREFERRED: [&str; 6] = [
   "k10temp",
   "zenpower",
   "coretemp",
   "cpu_thermal",
   "acpi",
   "acpitz",
];
const CPU_LABEL_PREFERRED: [&str; 4] = ["tctl", "tdie", "package", "cpu"];

#[derive(Debug, Default)]
pub struct HostMetrics {
   info:     Option<HostInfo>,
   snapshot: Option<HostSnapshot>,
   history:  HostHistory,

   previous_cpu_ticks:   Option<RawCpuTicks>,
   previous_core_ticks:  Vec<RawCpuTicks>,
   previous_net_devs:    HashMap<String, (u64, u64)>,
   previous_disk_devs:   HashMap<String, (u64, u64, u64)>,
   previous_received_at: Option<Instant>,
}

impl HostMetrics {
   #[must_use]
   pub fn new() -> Self {
      Self::default()
   }

   #[must_use]
   pub const fn info(&self) -> Option<&HostInfo> {
      self.info.as_ref()
   }

   #[must_use]
   pub const fn snapshot(&self) -> Option<&HostSnapshot> {
      self.snapshot.as_ref()
   }

   #[must_use]
   pub const fn history(&self) -> &HostHistory {
      &self.history
   }

   pub fn ingest_hello(&mut self, info: HostInfo) {
      self.info = Some(info);
   }

   pub fn reset_counters(&mut self) {
      self.previous_cpu_ticks = None;
      self.previous_core_ticks.clear();
      self.previous_net_devs.clear();
      self.previous_disk_devs.clear();
      self.previous_received_at = None;
   }

   pub fn ingest_frame(&mut self, frame: RawFrame) {
      let RawFrame {
         seq: _seq,
         received_at,
         cpu,
         mem: raw_mem,
         load,
         net,
         disks,
         mounts,
         sensors,
         gpus,
         procs,
      } = frame;

      let elapsed_ms = self.previous_received_at.map_or(0, |previous| {
         received_at.saturating_duration_since(previous).as_millis()
      });

      let (cpu_total, cpu_cores_tenths) = cpu_metrics(
         cpu.as_ref(),
         self.previous_cpu_ticks.as_ref(),
         &self.previous_core_ticks,
      );
      let mem = raw_mem
         .as_ref()
         .map_or_else(MemMetrics::default, mem_metrics);
      let (net_interfaces, net_inbound_bps, net_outbound_bps) =
         net_rates(&net, &self.previous_net_devs, elapsed_ms);
      let (disk_io, disk_total_read_bps, disk_total_write_bps) =
         disk_rates(&disks, &self.previous_disk_devs, elapsed_ms);
      let cpu_temp_milli = select_cpu_temp(&sensors);
      let gpu_tenths = max_active_gpu_tenths(&gpus);

      self.update_previous(cpu, net, disks, received_at);

      let snapshot = HostSnapshot {
         cpu_total,
         cpu_cores_tenths,
         mem,
         load: load.unwrap_or_default(),
         net: net_interfaces,
         net_total_rx_bps: net_inbound_bps,
         net_total_tx_bps: net_outbound_bps,
         disks: disk_io,
         disk_total_read_bps,
         disk_total_write_bps,
         mounts,
         sensors,
         cpu_temp_milli,
         gpus,
         procs,
         updated_at: received_at,
      };

      self.record_history(&snapshot, gpu_tenths);
      self.snapshot = Some(snapshot);
   }

   fn update_previous(
      &mut self,
      cpu: Option<RawCpuSample>,
      net: Vec<RawNetDev>,
      disks: Vec<RawDiskDev>,
      received_at: Instant,
   ) {
      if let Some(RawCpuSample::Linux { total, cores }) = cpu {
         self.previous_cpu_ticks = Some(total);
         self.previous_core_ticks = cores;
      } else {
         self.previous_cpu_ticks = None;
         self.previous_core_ticks.clear();
      }
      self.previous_net_devs = net
         .into_iter()
         .map(|dev| (dev.name, (dev.rx_bytes, dev.tx_bytes)))
         .collect();
      self.previous_disk_devs = disks
         .into_iter()
         .map(|dev| (dev.name, (dev.read_bytes, dev.write_bytes, dev.io_ms)))
         .collect();
      self.previous_received_at = Some(received_at);
   }

   const fn record_history(&mut self, snapshot: &HostSnapshot, gpu_tenths: u16) {
      self
         .history
         .cpu_tenths
         .push(snapshot.cpu_total.total_tenths);
      self.history.mem_tenths.push(snapshot.mem.used_tenths);
      self.history.net_rx_bps.push(snapshot.net_total_rx_bps);
      self.history.net_tx_bps.push(snapshot.net_total_tx_bps);
      self
         .history
         .disk_read_bps
         .push(snapshot.disk_total_read_bps);
      self
         .history
         .disk_write_bps
         .push(snapshot.disk_total_write_bps);
      self.history.gpu_tenths.push(gpu_tenths);
   }
}

fn cpu_metrics(
   sample: Option<&RawCpuSample>,
   previous_total: Option<&RawCpuTicks>,
   previous_cores: &[RawCpuTicks],
) -> (CpuBreakdown, Vec<u16>) {
   match sample {
      Some(&RawCpuSample::Linux {
         ref total,
         ref cores,
      }) => {
         let breakdown = scale_ticks(total, previous_total);
         let per_core: Vec<u16> = cores
            .iter()
            .enumerate()
            .map(|(index, ticks)| scale_ticks(ticks, previous_cores.get(index)).total_tenths)
            .collect();
         (breakdown, per_core)
      },
      Some(&RawCpuSample::Darwin {
         user_tenths,
         system_tenths,
         idle_tenths: _idle_tenths,
      }) => {
         let total_tenths = user_tenths.saturating_add(system_tenths).min(TENTHS_MAX);
         (
            CpuBreakdown {
               total_tenths,
               user_tenths,
               system_tenths,
               ..CpuBreakdown::default()
            },
            Vec::new(),
         )
      },
      None => (CpuBreakdown::default(), Vec::new()),
   }
}

const fn counter_delta(current: u64, previous: u64) -> u64 {
   match current.checked_sub(previous) {
      Some(delta) => delta,
      None => 0,
   }
}

#[expect(
   clippy::integer_division,
   clippy::integer_division_remainder_used,
   reason = "fixed-point tenths scaling"
)]
fn scale_tenths(delta: u64, total_delta: u64) -> u16 {
   if total_delta == 0 {
      return 0;
   }
   let scaled = (u128::from(delta) * u128::from(TENTHS_MAX) / u128::from(total_delta))
      .min(u128::from(TENTHS_MAX));
   u16::try_from(scaled).unwrap_or(u16::MAX)
}

fn scale_ticks(current: &RawCpuTicks, previous: Option<&RawCpuTicks>) -> CpuBreakdown {
   let Some(old) = previous else {
      return CpuBreakdown::default();
   };
   let total_delta = counter_delta(current.total(), old.total());
   if total_delta == 0 {
      return CpuBreakdown::default();
   }
   let idle_delta = counter_delta(current.idle_all(), old.idle_all());
   let busy_delta = total_delta.saturating_sub(idle_delta);
   let irq_delta = counter_delta(current.irq, old.irq)
      .saturating_add(counter_delta(current.softirq, old.softirq));
   CpuBreakdown {
      total_tenths:  scale_tenths(busy_delta, total_delta),
      user_tenths:   scale_tenths(counter_delta(current.user, old.user), total_delta),
      system_tenths: scale_tenths(counter_delta(current.system, old.system), total_delta),
      iowait_tenths: scale_tenths(counter_delta(current.iowait, old.iowait), total_delta),
      nice_tenths:   scale_tenths(counter_delta(current.nice, old.nice), total_delta),
      irq_tenths:    scale_tenths(irq_delta, total_delta),
      steal_tenths:  scale_tenths(counter_delta(current.steal, old.steal), total_delta),
   }
}

fn mem_metrics(sample: &RawMemSample) -> MemMetrics {
   match *sample {
      RawMemSample::Linux {
         total_bytes,
         available_bytes,
         free_bytes,
         buffers_bytes,
         cached_bytes,
         swap_total_bytes,
         swap_free_bytes,
      } => {
         let used = if available_bytes == 0 && total_bytes > 0 {
            total_bytes.saturating_sub(
               free_bytes
                  .saturating_add(buffers_bytes)
                  .saturating_add(cached_bytes),
            )
         } else {
            total_bytes.saturating_sub(available_bytes)
         };
         MemMetrics {
            total_bytes,
            used_bytes: used,
            available_bytes: total_bytes.saturating_sub(used),
            cached_bytes,
            buffers_bytes,
            swap_total_bytes,
            swap_used_bytes: swap_total_bytes.saturating_sub(swap_free_bytes),
            used_tenths: scale_tenths(used, total_bytes),
         }
      },
      RawMemSample::Darwin {
         total_bytes,
         page_size,
         active_pages,
         wired_pages,
         compressed_pages,
         inactive_pages,
         speculative_pages: _speculative_pages,
         free_pages: _free_pages,
         swap_total_bytes,
         swap_used_bytes,
      } => {
         let used = active_pages
            .saturating_add(wired_pages)
            .saturating_add(compressed_pages)
            .saturating_mul(page_size);
         MemMetrics {
            total_bytes,
            used_bytes: used,
            available_bytes: total_bytes.saturating_sub(used),
            cached_bytes: inactive_pages.saturating_mul(page_size),
            buffers_bytes: 0,
            swap_total_bytes,
            swap_used_bytes,
            used_tenths: scale_tenths(used, total_bytes),
         }
      },
   }
}

#[expect(
   clippy::integer_division,
   clippy::integer_division_remainder_used,
   reason = "bytes per second from elapsed milliseconds"
)]
fn bytes_per_sec(delta_bytes: u64, elapsed_ms: u128) -> u64 {
   if elapsed_ms == 0 {
      return 0;
   }
   let scaled = (u128::from(delta_bytes) * 1000 / elapsed_ms).min(u128::from(u64::MAX));
   u64::try_from(scaled).unwrap_or(u64::MAX)
}

fn is_loopback(name: &str) -> bool {
   matches!(name, "lo" | "lo0")
}

fn net_rates(
   current: &[RawNetDev],
   previous: &HashMap<String, (u64, u64)>,
   elapsed_ms: u128,
) -> (Vec<NetInterfaceRate>, u64, u64) {
   let mut rates = Vec::with_capacity(current.len());
   let mut total_rx = 0_u64;
   let mut total_tx = 0_u64;
   for dev in current {
      let old = previous.get(&dev.name).copied();
      let (rx_delta, tx_delta) = match old {
         Some((rx_previous, tx_previous)) => {
            (
               dev.rx_bytes.saturating_sub(rx_previous),
               dev.tx_bytes.saturating_sub(tx_previous),
            )
         },
         None => (0, 0),
      };
      let rx_bps = bytes_per_sec(rx_delta, elapsed_ms);
      let tx_bps = bytes_per_sec(tx_delta, elapsed_ms);
      if !is_loopback(&dev.name) {
         total_rx = total_rx.saturating_add(rx_bps);
         total_tx = total_tx.saturating_add(tx_bps);
      }
      rates.push(NetInterfaceRate {
         name:             dev.name.clone(),
         rx_bytes_per_sec: rx_bps,
         tx_bytes_per_sec: tx_bps,
         rx_total_bytes:   dev.rx_bytes,
         tx_total_bytes:   dev.tx_bytes,
      });
   }
   rates.sort_by(|left, right| {
      let left_activity = left.rx_bytes_per_sec.saturating_add(left.tx_bytes_per_sec);
      let right_activity = right
         .rx_bytes_per_sec
         .saturating_add(right.tx_bytes_per_sec);
      right_activity
         .cmp(&left_activity)
         .then_with(|| left.name.cmp(&right.name))
   });
   (rates, total_rx, total_tx)
}

fn is_virtual_disk(name: &str) -> bool {
   name.starts_with("loop") || name.starts_with("ram") || name.starts_with("zram")
}

fn disk_parent_present(name: &str, names: &HashSet<String>) -> bool {
   let trimmed = name.trim_end_matches(|character: char| character.is_ascii_digit());
   if trimmed.len() == name.len() {
      return false;
   }
   let parent = trimmed.strip_suffix('p').unwrap_or(trimmed);
   !parent.is_empty() && names.contains(parent)
}

fn disk_rates(
   current: &[RawDiskDev],
   previous: &HashMap<String, (u64, u64, u64)>,
   elapsed_ms: u128,
) -> (Vec<DiskIoRate>, u64, u64) {
   let names: HashSet<String> = current.iter().map(|dev| dev.name.clone()).collect();
   let mut rates = Vec::new();
   let mut total_read = 0_u64;
   let mut total_write = 0_u64;
   for dev in current {
      if is_virtual_disk(&dev.name) || disk_parent_present(&dev.name, &names) {
         continue;
      }
      let old = previous.get(&dev.name).copied();
      let (read_delta, write_delta, io_delta) = match old {
         Some((read_previous, write_previous, io_previous)) => {
            (
               dev.read_bytes.saturating_sub(read_previous),
               dev.write_bytes.saturating_sub(write_previous),
               dev.io_ms.saturating_sub(io_previous),
            )
         },
         None => (0, 0, 0),
      };
      let read_bps = bytes_per_sec(read_delta, elapsed_ms);
      let write_bps = bytes_per_sec(write_delta, elapsed_ms);
      let busy_tenths = if elapsed_ms == 0 {
         0
      } else {
         let elapsed = u64::try_from(elapsed_ms).unwrap_or(u64::MAX);
         scale_tenths(io_delta, elapsed)
      };
      total_read = total_read.saturating_add(read_bps);
      total_write = total_write.saturating_add(write_bps);
      rates.push(DiskIoRate {
         name: dev.name.clone(),
         read_bytes_per_sec: read_bps,
         write_bytes_per_sec: write_bps,
         busy_tenths,
      });
   }
   (rates, total_read, total_write)
}

fn max_active_gpu_tenths(gpus: &[RawGpu]) -> u16 {
   gpus
      .iter()
      .filter(|gpu| gpu.power_state == GpuPowerState::Active)
      .filter_map(|gpu| gpu.busy_tenths)
      .max()
      .unwrap_or(0)
}

fn sensor_score(sensor: &RawSensor) -> Option<usize> {
   let chip = sensor.chip.to_ascii_lowercase();
   let label = sensor.label.to_ascii_lowercase();
   let chip_position = CPU_CHIP_PREFERRED
      .into_iter()
      .position(|preferred| chip.contains(preferred));
   let label_position = CPU_LABEL_PREFERRED
      .into_iter()
      .position(|preferred| label.contains(preferred));
   match (chip_position, label_position) {
      (Some(chip_rank), Some(label_rank)) => Some(chip_rank * 4 + label_rank),
      (Some(chip_rank), None) => Some(chip_rank * 4 + 4),
      (None, Some(label_rank)) => Some(label_rank + 24),
      (None, None) => None,
   }
}

fn select_cpu_temp(sensors: &[RawSensor]) -> Option<i32> {
   let mut best: Option<(usize, i32)> = None;
   let mut fallback: Option<i32> = None;
   for sensor in sensors {
      if sensor.temp_milli < TEMP_MIN_MILLI || sensor.temp_milli > TEMP_MAX_MILLI {
         continue;
      }
      fallback = Some(fallback.map_or(sensor.temp_milli, |current| current.max(sensor.temp_milli)));
      if let Some(score) = sensor_score(sensor) {
         let replace = match best {
            Some((best_score, _)) => score < best_score,
            None => true,
         };
         if replace {
            best = Some((score, sensor.temp_milli));
         }
      }
   }
   best.map(|(_, temp)| temp).or(fallback)
}

fn proc_matches(proc: &RawProc, needle: &str) -> bool {
   if needle.is_empty() {
      return true;
   }
   proc.comm.to_ascii_lowercase().contains(needle)
      || proc.cmd.to_ascii_lowercase().contains(needle)
      || proc.user.to_ascii_lowercase().contains(needle)
      || proc.pid.to_string().contains(needle)
}

fn compare_procs(
   left: &RawProc,
   right: &RawProc,
   sort_key: ProcSortKey,
   reversed: bool,
) -> Ordering {
   let primary = match sort_key {
      ProcSortKey::Cpu => right.cpu_tenths.cmp(&left.cpu_tenths),
      ProcSortKey::Memory => right.rss_bytes.cmp(&left.rss_bytes),
      ProcSortKey::Threads => right.threads.cmp(&left.threads),
      ProcSortKey::Pid => left.pid.cmp(&right.pid),
      ProcSortKey::User => left.user.cmp(&right.user),
      ProcSortKey::Name => left.comm.cmp(&right.comm),
   };
   let ordered = if reversed { primary.reverse() } else { primary };
   ordered.then_with(|| left.pid.cmp(&right.pid))
}

fn sorted_indices(
   procs: &[RawProc],
   mut indices: Vec<usize>,
   sort_key: ProcSortKey,
   reversed: bool,
) -> Vec<usize> {
   indices.sort_by(|left, right| compare_procs(&procs[*left], &procs[*right], sort_key, reversed));
   indices
}

fn build_flat_proc_rows(
   procs: &[RawProc],
   sort_key: ProcSortKey,
   reversed: bool,
   needle: &str,
) -> Vec<ProcRow> {
   let matching: Vec<usize> = procs
      .iter()
      .enumerate()
      .filter(|&(_, proc)| proc_matches(proc, needle))
      .map(|(index, _)| index)
      .collect();
   sorted_indices(procs, matching, sort_key, reversed)
      .into_iter()
      .map(|index| {
         ProcRow {
            proc_index: index,
            depth:      0,
            prefix:     String::new(),
         }
      })
      .collect()
}

fn build_tree_rows(
   procs: &[RawProc],
   roots: &[usize],
   children: &HashMap<u32, Vec<usize>>,
   sort_key: ProcSortKey,
   reversed: bool,
   visited: &mut HashSet<usize>,
   rows: &mut Vec<ProcRow>,
) {
   let mut stack: Vec<(usize, usize, String, String)> = roots
      .iter()
      .rev()
      .map(|index| (*index, 0, String::new(), String::new()))
      .collect();
   while let Some((index, depth, row_prefix, child_indent)) = stack.pop() {
      if !visited.insert(index) {
         continue;
      }
      let proc = &procs[index];
      rows.push(ProcRow {
         proc_index: index,
         depth,
         prefix: row_prefix,
      });
      let kids = children.get(&proc.pid).cloned().unwrap_or_default();
      let ordered = sorted_indices(procs, kids, sort_key, reversed);
      let count = ordered.len();
      for (position, child) in ordered.into_iter().enumerate().rev() {
         let last = position + 1 == count;
         let connector = if last {
            "\u{2514}\u{2500} "
         } else {
            "\u{251c}\u{2500} "
         };
         let next_row_prefix = format!("{child_indent}{connector}");
         let indent_suffix = if last { "   " } else { "\u{2502}  " };
         let next_indent = format!("{child_indent}{indent_suffix}");
         stack.push((child, depth + 1, next_row_prefix, next_indent));
      }
   }
}

fn build_tree_proc_rows(
   procs: &[RawProc],
   sort_key: ProcSortKey,
   reversed: bool,
   needle: &str,
) -> Vec<ProcRow> {
   let by_pid: HashMap<u32, usize> = procs
      .iter()
      .enumerate()
      .map(|(index, proc)| (proc.pid, index))
      .collect();
   let mut children: HashMap<u32, Vec<usize>> = HashMap::new();
   let mut roots: Vec<usize> = Vec::new();
   for (index, proc) in procs.iter().enumerate() {
      if proc.ppid == proc.pid || !by_pid.contains_key(&proc.ppid) {
         roots.push(index);
      } else {
         children.entry(proc.ppid).or_default().push(index);
      }
   }

   let filter_active = !needle.is_empty();
   let mut keep: HashSet<usize> = if filter_active {
      procs
         .iter()
         .enumerate()
         .filter(|&(_, proc)| proc_matches(proc, needle))
         .map(|(index, _)| index)
         .collect()
   } else {
      (0..procs.len()).collect()
   };

   if filter_active {
      let mut matches: Vec<usize> = keep.iter().copied().collect();
      matches.sort_unstable();
      for index in matches {
         let mut current = index;
         let mut guard = 0;
         while guard <= procs.len() {
            let proc = &procs[current];
            if proc.ppid == proc.pid {
               break;
            }
            let Some(parent) = by_pid.get(&proc.ppid).copied() else {
               break;
            };
            if !keep.insert(parent) {
               break;
            }
            current = parent;
            guard += 1;
         }
      }
   }

   roots.retain(|index| keep.contains(index));
   let mut child_pids: Vec<u32> = children.keys().copied().collect();
   child_pids.sort_unstable();
   for parent_pid in child_pids {
      if let Some(kids) = children.get_mut(&parent_pid) {
         kids.retain(|index| keep.contains(index));
      }
   }

   let ordered_roots = sorted_indices(procs, roots, sort_key, reversed);
   let mut visited = HashSet::new();
   let mut rows = Vec::new();
   build_tree_rows(
      procs,
      &ordered_roots,
      &children,
      sort_key,
      reversed,
      &mut visited,
      &mut rows,
   );

   let remaining: Vec<usize> = keep
      .iter()
      .copied()
      .filter(|index| !visited.contains(index))
      .collect();
   let ordered_remaining = sorted_indices(procs, remaining, sort_key, reversed);
   build_tree_rows(
      procs,
      &ordered_remaining,
      &children,
      sort_key,
      reversed,
      &mut visited,
      &mut rows,
   );
   rows
}

#[must_use]
pub fn build_proc_rows(
   procs: &[RawProc],
   sort_key: ProcSortKey,
   reversed: bool,
   filter: &str,
   tree_mode: bool,
) -> Vec<ProcRow> {
   if procs.is_empty() {
      return Vec::new();
   }
   let needle = filter.to_ascii_lowercase();
   if tree_mode {
      build_tree_proc_rows(procs, sort_key, reversed, &needle)
   } else {
      build_flat_proc_rows(procs, sort_key, reversed, &needle)
   }
}
