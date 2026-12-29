use std::{
   cmp::Ordering,
   collections::{
      HashMap,
      HashSet,
   },
   time::Instant,
};

use crate::{
   parser::parent_block_name,
   types::{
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
      RingBuf,
   },
};

const TENTHS_MAX: u16 = 1000;
const TEMP_MIN_MILLI: i32 = -40_000;
const TEMP_MAX_MILLI: i32 = 150_000;

const CPU_CHIP_PREFERRED: [&str; 13] = [
   "k10temp",
   "zenpower",
   "coretemp",
   "cpu_thermal",
   "apm_xgene",
   "ampere",
   "sbtsi",
   "ibmpowernv",
   "scpi_sensors",
   "bcm2835_thermal",
   "x86_pkg_temp",
   "acpi",
   "acpitz",
];
const CPU_LABEL_PREFERRED: [&str; 5] = ["tctl", "tdie", "package", "cpu", "soc"];
const NON_CPU_CHIPS: [&str; 17] = [
   "nvme",
   "drivetemp",
   "amdgpu",
   "nouveau",
   "radeon",
   "iwlwifi",
   "bnxt",
   "i350",
   "igb",
   "ixgbe",
   "mlx",
   "mt79",
   "ath",
   "spd5118",
   "jc42",
   "ucsi",
   "bat",
];

#[derive(Debug, Clone, Copy, Default)]
struct NetCounters {
   rx_bytes: u64,
   tx_bytes: u64,
}

#[derive(Debug, Clone, Copy, Default)]
struct DiskCounters {
   read_bytes:  u64,
   write_bytes: u64,
   io_ms:       u64,
}

struct NetRates {
   interfaces:     Vec<NetInterfaceRate>,
   total_rx_bps:   u64,
   total_tx_bps:   u64,
   total_rx_bytes: u64,
   total_tx_bytes: u64,
}

struct DiskRates {
   devices:         Vec<DiskIoRate>,
   total_read_bps:  u64,
   total_write_bps: u64,
}

struct TreeFrame {
   index:        usize,
   row_prefix:   String,
   child_indent: String,
}

#[derive(Debug, Default)]
pub struct HostMetrics {
   info:     Option<HostInfo>,
   snapshot: Option<HostSnapshot>,
   history:  HostHistory,

   previous_cpu_ticks:   Option<RawCpuTicks>,
   previous_core_ticks:  Vec<RawCpuTicks>,
   previous_net_devs:    HashMap<String, NetCounters>,
   previous_disk_devs:   HashMap<String, DiskCounters>,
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
         cpu_freq_khz,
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
      let net_rates = compute_net_rates(&net, &self.previous_net_devs, elapsed_ms);
      let disk_rates = compute_disk_rates(&disks, &self.previous_disk_devs, elapsed_ms);
      let cpu_temp_milli = select_cpu_temp(&sensors);
      let mut sorted_gpus = gpus;
      sort_gpus(&mut sorted_gpus);

      self.update_previous(cpu, net, disks, received_at);

      let snapshot = HostSnapshot {
         cpu_total,
         cpu_cores_tenths,
         cpu_freq_khz,
         mem,
         load: load.unwrap_or_default(),
         net: net_rates.interfaces,
         net_total_rx_bps: net_rates.total_rx_bps,
         net_total_tx_bps: net_rates.total_tx_bps,
         net_total_rx_bytes: net_rates.total_rx_bytes,
         net_total_tx_bytes: net_rates.total_tx_bytes,
         disks: disk_rates.devices,
         disk_total_read_bps: disk_rates.total_read_bps,
         disk_total_write_bps: disk_rates.total_write_bps,
         mounts,
         sensors,
         cpu_temp_milli,
         gpus: sorted_gpus,
         procs,
         updated_at: received_at,
      };

      self.record_history(&snapshot);
      self.snapshot = Some(snapshot);
   }

   fn update_previous(
      &mut self,
      cpu: Option<RawCpuSample>,
      net: Vec<RawNetDev>,
      disks: Vec<RawDiskDev>,
      received_at: Instant,
   ) {
      if let Some(RawCpuSample::Ticks { total, cores }) = cpu {
         self.previous_cpu_ticks = Some(total);
         self.previous_core_ticks = cores;
      } else {
         self.previous_cpu_ticks = None;
         self.previous_core_ticks.clear();
      }
      self.previous_net_devs = net
         .into_iter()
         .map(|dev| {
            (dev.name, NetCounters {
               rx_bytes: dev.rx_bytes,
               tx_bytes: dev.tx_bytes,
            })
         })
         .collect();
      self.previous_disk_devs = disks
         .into_iter()
         .map(|dev| {
            (dev.name, DiskCounters {
               read_bytes:  dev.read_bytes,
               write_bytes: dev.write_bytes,
               io_ms:       dev.io_ms,
            })
         })
         .collect();
      self.previous_received_at = Some(received_at);
   }

   fn record_history(&mut self, snapshot: &HostSnapshot) {
      let hist = &mut self.history;
      hist.cpu_tenths.push(snapshot.cpu_total.total_tenths);
      if hist.core_tenths.len() != snapshot.cpu_cores_tenths.len() {
         hist
            .core_tenths
            .resize_with(snapshot.cpu_cores_tenths.len(), RingBuf::new);
      }
      for (buf, &tenths) in hist.core_tenths.iter_mut().zip(&snapshot.cpu_cores_tenths) {
         buf.push(tenths);
      }
      let mem = &snapshot.mem;
      hist.mem_tenths.push(mem.used_tenths);
      hist
         .mem_avail_tenths
         .push(scale_tenths(mem.available_bytes, mem.total_bytes));
      hist.mem_cached_tenths.push(scale_tenths(
         mem.cached_bytes.saturating_add(mem.buffers_bytes),
         mem.total_bytes,
      ));
      hist
         .mem_free_tenths
         .push(scale_tenths(mem.free_bytes, mem.total_bytes));
      hist
         .mem_swap_tenths
         .push(scale_tenths(mem.swap_used_bytes, mem.swap_total_bytes));
      hist.net_rx_bps.push(snapshot.net_total_rx_bps);
      hist.net_tx_bps.push(snapshot.net_total_tx_bps);
      for iface in snapshot.net.iter().filter(|dev| !is_loopback(&dev.name)) {
         hist
            .net_iface_rx_bps
            .entry(iface.name.clone())
            .or_default()
            .push(iface.rx_bytes_per_sec);
         hist
            .net_iface_tx_bps
            .entry(iface.name.clone())
            .or_default()
            .push(iface.tx_bytes_per_sec);
      }
   }
}

fn cpu_metrics(
   sample: Option<&RawCpuSample>,
   previous_total: Option<&RawCpuTicks>,
   previous_cores: &[RawCpuTicks],
) -> (CpuBreakdown, Vec<u16>) {
   match sample {
      Some(RawCpuSample::Ticks { total, cores }) => {
         let breakdown = scale_ticks(total, previous_total);
         let per_core: Vec<u16> = cores
            .iter()
            .enumerate()
            .map(|(index, ticks)| scale_ticks(ticks, previous_cores.get(index)).total_tenths)
            .collect();
         (breakdown, per_core)
      },
      Some(&RawCpuSample::Percent {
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
   let total_delta = current.total().saturating_sub(old.total());
   if total_delta == 0 {
      return CpuBreakdown::default();
   }
   let busy_delta = total_delta.saturating_sub(current.idle_all().saturating_sub(old.idle_all()));
   let irq_delta = current
      .irq
      .saturating_sub(old.irq)
      .saturating_add(current.softirq.saturating_sub(old.softirq));
   CpuBreakdown {
      total_tenths:  scale_tenths(busy_delta, total_delta),
      user_tenths:   scale_tenths(current.user.saturating_sub(old.user), total_delta),
      system_tenths: scale_tenths(current.system.saturating_sub(old.system), total_delta),
      iowait_tenths: scale_tenths(current.iowait.saturating_sub(old.iowait), total_delta),
      nice_tenths:   scale_tenths(current.nice.saturating_sub(old.nice), total_delta),
      irq_tenths:    scale_tenths(irq_delta, total_delta),
      steal_tenths:  scale_tenths(current.steal.saturating_sub(old.steal), total_delta),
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
            free_bytes,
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
         free_pages,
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
            free_bytes: free_pages.saturating_mul(page_size),
            cached_bytes: inactive_pages.saturating_mul(page_size),
            buffers_bytes: 0,
            swap_total_bytes,
            swap_used_bytes,
            used_tenths: scale_tenths(used, total_bytes),
         }
      },
   }
}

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

fn compute_net_rates(
   current: &[RawNetDev],
   previous: &HashMap<String, NetCounters>,
   elapsed_ms: u128,
) -> NetRates {
   let mut rates = NetRates {
      interfaces:     Vec::with_capacity(current.len()),
      total_rx_bps:   0,
      total_tx_bps:   0,
      total_rx_bytes: 0,
      total_tx_bytes: 0,
   };
   for dev in current {
      let (rx_delta, tx_delta) = previous.get(&dev.name).copied().map_or((0, 0), |prev| {
         (
            dev.rx_bytes.saturating_sub(prev.rx_bytes),
            dev.tx_bytes.saturating_sub(prev.tx_bytes),
         )
      });
      let rx_bps = bytes_per_sec(rx_delta, elapsed_ms);
      let tx_bps = bytes_per_sec(tx_delta, elapsed_ms);
      if !is_loopback(&dev.name) {
         rates.total_rx_bps = rates.total_rx_bps.saturating_add(rx_bps);
         rates.total_tx_bps = rates.total_tx_bps.saturating_add(tx_bps);
         rates.total_rx_bytes = rates.total_rx_bytes.saturating_add(dev.rx_bytes);
         rates.total_tx_bytes = rates.total_tx_bytes.saturating_add(dev.tx_bytes);
      }
      rates.interfaces.push(NetInterfaceRate {
         name:             dev.name.clone(),
         rx_bytes_per_sec: rx_bps,
         tx_bytes_per_sec: tx_bps,
         rx_total_bytes:   dev.rx_bytes,
         tx_total_bytes:   dev.tx_bytes,
      });
   }
   rates.interfaces.sort_by(|left, right| {
      right
         .rx_bytes_per_sec
         .saturating_add(right.tx_bytes_per_sec)
         .cmp(&left.rx_bytes_per_sec.saturating_add(left.tx_bytes_per_sec))
         .then_with(|| left.name.cmp(&right.name))
   });
   rates
}

fn compute_disk_rates(
   current: &[RawDiskDev],
   previous: &HashMap<String, DiskCounters>,
   elapsed_ms: u128,
) -> DiskRates {
   let names: HashSet<&str> = current.iter().map(|dev| dev.name.as_str()).collect();
   let mut devices = Vec::new();
   let (mut total_read_bps, mut total_write_bps) = (0_u64, 0_u64);
   for dev in current {
      let is_virtual = dev.name.starts_with("loop")
         || dev.name.starts_with("ram")
         || dev.name.starts_with("zram");
      if is_virtual || parent_block_name(&dev.name).is_some_and(|parent| names.contains(parent)) {
         continue;
      }
      let (read_delta, write_delta, io_delta) =
         previous.get(&dev.name).copied().map_or((0, 0, 0), |prev| {
            (
               dev.read_bytes.saturating_sub(prev.read_bytes),
               dev.write_bytes.saturating_sub(prev.write_bytes),
               dev.io_ms.saturating_sub(prev.io_ms),
            )
         });
      let read_bps = bytes_per_sec(read_delta, elapsed_ms);
      let write_bps = bytes_per_sec(write_delta, elapsed_ms);
      let busy_tenths = if elapsed_ms == 0 {
         0
      } else {
         scale_tenths(io_delta, u64::try_from(elapsed_ms).unwrap_or(u64::MAX))
      };
      total_read_bps = total_read_bps.saturating_add(read_bps);
      total_write_bps = total_write_bps.saturating_add(write_bps);
      devices.push(DiskIoRate {
         name: dev.name.clone(),
         label: dev.label.clone(),
         model: dev.model.clone(),
         read_bytes_per_sec: read_bps,
         write_bytes_per_sec: write_bps,
         busy_tenths,
      });
   }
   devices.sort_by(|left, right| {
      left
         .label
         .as_deref()
         .unwrap_or(&left.name)
         .cmp(right.label.as_deref().unwrap_or(&right.name))
         .then_with(|| left.name.cmp(&right.name))
   });
   DiskRates {
      devices,
      total_read_bps,
      total_write_bps,
   }
}

fn sort_gpus(gpus: &mut [RawGpu]) {
   gpus.sort_by(|left, right| {
      let left_active = left.power_state == GpuPowerState::Active;
      let right_active = right.power_state == GpuPowerState::Active;
      right_active
         .cmp(&left_active)
         .then_with(|| {
            right
               .vram_total_bytes
               .unwrap_or(0)
               .cmp(&left.vram_total_bytes.unwrap_or(0))
         })
         .then_with(|| left.index.cmp(&right.index))
   });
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
   let label_stride = CPU_LABEL_PREFERRED.len() + 1;
   match (chip_position, label_position) {
      (Some(chip_rank), Some(label_rank)) => Some(chip_rank * label_stride + label_rank),
      (Some(chip_rank), None) => Some(chip_rank * label_stride + CPU_LABEL_PREFERRED.len()),
      (None, Some(label_rank)) => Some(CPU_CHIP_PREFERRED.len() * label_stride + label_rank),
      (None, None) => None,
   }
}

fn is_non_cpu_chip(chip: &str) -> bool {
   let lowered = chip.to_ascii_lowercase();
   NON_CPU_CHIPS
      .into_iter()
      .any(|pattern| lowered.contains(pattern))
}

fn select_cpu_temp(sensors: &[RawSensor]) -> Option<i32> {
   let (mut best, mut fallback): (Option<(usize, i32)>, Option<i32>) = (None, None);
   for sensor in sensors
      .iter()
      .filter(|item| (TEMP_MIN_MILLI..=TEMP_MAX_MILLI).contains(&item.temp_milli))
   {
      if !is_non_cpu_chip(&sensor.chip) {
         fallback = Some(fallback.map_or(sensor.temp_milli, |cur| cur.max(sensor.temp_milli)));
      }
      if let Some(score) = sensor_score(sensor)
         && best.is_none_or(|(best_score, best_temp)| {
            score < best_score || (score == best_score && sensor.temp_milli > best_temp)
         })
      {
         best = Some((score, sensor.temp_milli));
      }
   }
   best.map(|(_, temp)| temp).or(fallback)
}

#[must_use]
pub fn proc_matches(proc: &RawProc, needle: &str) -> bool {
   if needle.is_empty() {
      return true;
   }
   proc.comm.to_ascii_lowercase().contains(needle)
      || proc.cmd.to_ascii_lowercase().contains(needle)
      || proc.user.to_ascii_lowercase().contains(needle)
      || proc.pid.to_string().contains(needle)
}

#[must_use]
pub fn compare_procs(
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
   let mut stack: Vec<TreeFrame> = roots
      .iter()
      .rev()
      .map(|&index| {
         TreeFrame {
            index,
            row_prefix: String::new(),
            child_indent: String::new(),
         }
      })
      .collect();
   while let Some(frame) = stack.pop() {
      if !visited.insert(frame.index) {
         continue;
      }
      let proc = &procs[frame.index];
      rows.push(ProcRow {
         proc_index: frame.index,
         prefix:     frame.row_prefix,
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
         let next_row_prefix = format!("{}{connector}", frame.child_indent);
         let indent_suffix = if last { "   " } else { "\u{2502}  " };
         let next_indent = format!("{}{indent_suffix}", frame.child_indent);
         stack.push(TreeFrame {
            index:        child,
            row_prefix:   next_row_prefix,
            child_indent: next_indent,
         });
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

   let mut visited = HashSet::new();
   let mut rows = Vec::new();
   let ordered_roots = sorted_indices(procs, roots, sort_key, reversed);
   build_tree_rows(
      procs,
      &ordered_roots,
      &children,
      sort_key,
      reversed,
      &mut visited,
      &mut rows,
   );
   let remaining = sorted_indices(
      procs,
      keep
         .into_iter()
         .filter(|idx| !visited.contains(idx))
         .collect(),
      sort_key,
      reversed,
   );
   build_tree_rows(
      procs,
      &remaining,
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

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test assertions")]
mod tests {
   use std::time::{
      Duration,
      Instant,
   };

   use super::*;
   use crate::types::{
      RawCpuSample,
      RawCpuTicks,
      RawNetDev,
      RawSensor,
   };

   #[test]
   fn select_cpu_temp_prefers_cpu_sensors_and_skips_nvme_fallback() {
      let sensors = vec![
         RawSensor {
            chip:       String::from("nvme"),
            label:      String::from("Composite"),
            temp_milli: 100_000,
         },
         RawSensor {
            chip:       String::from("apm_xgene"),
            label:      String::from("SoC Temp"),
            temp_milli: 85_000,
         },
         RawSensor {
            chip:       String::from("apm_xgene"),
            label:      String::from("SoC Temp"),
            temp_milli: 89_000,
         },
      ];
      assert_eq!(select_cpu_temp(&sensors), Some(89_000_i32));

      let only_peripherals = vec![
         RawSensor {
            chip:       String::from("nvme"),
            label:      String::from("Composite"),
            temp_milli: 55_000,
         },
         RawSensor {
            chip:       String::from("bnxt_en"),
            label:      String::from("temp1"),
            temp_milli: 62_000,
         },
      ];
      assert_eq!(select_cpu_temp(&only_peripherals), None);
   }

   #[test]
   fn host_metrics_computes_cpu_and_net_deltas_and_handles_wrap() {
      let mut metrics = HostMetrics::new();
      let start = Instant::now();
      let make_frame = |seq, at, user, idle, rx_bytes| {
         RawFrame {
            seq,
            received_at: at,
            cpu: Some(RawCpuSample::Ticks {
               total: RawCpuTicks {
                  user,
                  idle,
                  ..RawCpuTicks::default()
               },
               cores: Vec::new(),
            }),
            cpu_freq_khz: None,
            mem: None,
            load: None,
            net: vec![RawNetDev {
               name: String::from("eth0"),
               rx_bytes,
               tx_bytes: 0,
               rx_packets: 0,
               tx_packets: 0,
            }],
            disks: Vec::new(),
            mounts: Vec::new(),
            sensors: Vec::new(),
            gpus: Vec::new(),
            procs: Vec::new(),
         }
      };

      metrics.ingest_frame(make_frame(1, start, 100, 900, 10_000));
      metrics.ingest_frame(make_frame(
         2,
         start + Duration::from_secs(1),
         150,
         950,
         12_000,
      ));
      let snap = metrics.snapshot().unwrap();
      assert_eq!(snap.cpu_total.total_tenths, 500);
      assert_eq!(snap.net_total_rx_bps, 2000);

      // Counter drop / reset saturates cleanly to 0 instead of underflowing.
      metrics.ingest_frame(make_frame(3, start + Duration::from_secs(2), 160, 990, 500));
      assert_eq!(metrics.snapshot().unwrap().net_total_rx_bps, 0);
   }

   #[test]
   fn build_proc_rows_keeps_ancestors_in_tree_filter() {
      let make_proc = |pid, ppid, comm: &str, cpu_tenths| {
         RawProc {
            pid,
            ppid,
            user: String::from("root"),
            state: 'S',
            threads: 1,
            cpu_tenths,
            rss_bytes: 1024,
            vsz_bytes: 2048,
            comm: comm.to_owned(),
            cmd: comm.to_owned(),
         }
      };
      let procs = vec![
         make_proc(1, 0, "systemd", 10),
         make_proc(10, 1, "sshd", 5),
         make_proc(20, 10, "cargo", 250),
         make_proc(30, 1, "cron", 0),
      ];
      let flat = build_proc_rows(&procs, ProcSortKey::Cpu, false, "cargo", false);
      assert_eq!(flat.len(), 1);
      assert_eq!(procs[flat[0].proc_index].pid, 20);

      let tree = build_proc_rows(&procs, ProcSortKey::Cpu, false, "cargo", true);
      let pids: Vec<u32> = tree.iter().map(|row| procs[row.proc_index].pid).collect();
      assert_eq!(pids, vec![1, 10, 20]);
   }
}
