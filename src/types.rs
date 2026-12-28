use std::{
   fmt,
   ops::Index,
   time::Instant,
};

pub type HostId = usize;

pub const HISTORY_LEN: usize = 180;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TransportKind {
   #[default]
   Ssh,
   Qsh,
}

impl fmt::Display for TransportKind {
   fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
      match *self {
         Self::Ssh => f.write_str("ssh"),
         Self::Qsh => f.write_str("qsh"),
      }
   }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostSpec {
   pub name:      String,
   pub target:    Option<String>,
   pub ssh_args:  Vec<String>,
   pub label:     Option<String>,
   pub arch_hint: Option<String>,
   pub hidden:    bool,
   pub is_local:  bool,
   pub transport: TransportKind,
}

impl HostSpec {
   #[must_use]
   pub fn ssh_target(&self) -> &str {
      self.target.as_deref().unwrap_or(&self.name)
   }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OsKind {
   Linux,
   Darwin,
}

impl fmt::Display for OsKind {
   fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
      match *self {
         Self::Linux => f.write_str("linux"),
         Self::Darwin => f.write_str("darwin"),
      }
   }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReconnectInfo {
   pub attempt:    u32,
   pub next_retry: Instant,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionState {
   Connecting,
   Online,
   Stale,
   Reconnecting(ReconnectInfo),
   Offline(String),
}

impl ConnectionState {
   #[must_use]
   pub const fn sort_rank(&self) -> u8 {
      match *self {
         Self::Online => 0,
         Self::Stale => 1,
         Self::Connecting => 2,
         Self::Reconnecting(_) => 3,
         Self::Offline(_) => 4,
      }
   }

   #[must_use]
   pub const fn is_online(&self) -> bool {
      matches!(*self, Self::Online)
   }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostInfo {
   pub os:              OsKind,
   pub arch:            String,
   pub hostname:        String,
   pub cpu_model:       String,
   pub cpu_cores:       usize,
   pub mem_total_bytes: u64,
   pub page_size:       u64,
   pub boot_time_epoch: Option<u64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RawCpuTicks {
   pub user:    u64,
   pub nice:    u64,
   pub system:  u64,
   pub idle:    u64,
   pub iowait:  u64,
   pub irq:     u64,
   pub softirq: u64,
   pub steal:   u64,
}

impl RawCpuTicks {
   #[must_use]
   pub const fn total(&self) -> u64 {
      self
         .user
         .saturating_add(self.nice)
         .saturating_add(self.system)
         .saturating_add(self.idle)
         .saturating_add(self.iowait)
         .saturating_add(self.irq)
         .saturating_add(self.softirq)
         .saturating_add(self.steal)
   }

   #[must_use]
   pub const fn idle_all(&self) -> u64 {
      self.idle.saturating_add(self.iowait)
   }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RawCpuSample {
   Linux {
      total: RawCpuTicks,
      cores: Vec<RawCpuTicks>,
   },
   Darwin {
      user_tenths:   u16,
      system_tenths: u16,
      idle_tenths:   u16,
   },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RawMemSample {
   Linux {
      total_bytes:      u64,
      available_bytes:  u64,
      free_bytes:       u64,
      buffers_bytes:    u64,
      cached_bytes:     u64,
      swap_total_bytes: u64,
      swap_free_bytes:  u64,
   },
   Darwin {
      total_bytes:       u64,
      page_size:         u64,
      active_pages:      u64,
      wired_pages:       u64,
      compressed_pages:  u64,
      inactive_pages:    u64,
      speculative_pages: u64,
      free_pages:        u64,
      swap_total_bytes:  u64,
      swap_used_bytes:   u64,
   },
}

/// Load averages stored in hundredths (e.g. `125` = `1.25`) to avoid
/// unnecessary float churn.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RawLoadAvg {
   pub one_hundredths:     u32,
   pub five_hundredths:    u32,
   pub fifteen_hundredths: u32,
   pub uptime_secs:        Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawNetDev {
   pub name:       String,
   pub rx_bytes:   u64,
   pub tx_bytes:   u64,
   pub rx_packets: u64,
   pub tx_packets: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawDiskDev {
   pub name:        String,
   pub read_bytes:  u64,
   pub write_bytes: u64,
   pub io_ms:       u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawMount {
   pub mount_point: String,
   pub device:      String,
   pub total_bytes: u64,
   pub used_bytes:  u64,
   pub avail_bytes: u64,
}

/// Temperature in millidegrees Celsius (`42500` = `42.5°C`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawSensor {
   pub chip:       String,
   pub label:      String,
   pub temp_milli: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuVendor {
   Amd,
   Nvidia,
   Intel,
   Apple,
   Other,
}

impl fmt::Display for GpuVendor {
   fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
      match *self {
         Self::Amd => f.write_str("AMD"),
         Self::Nvidia => f.write_str("NVIDIA"),
         Self::Intel => f.write_str("Intel"),
         Self::Apple => f.write_str("Apple"),
         Self::Other => f.write_str("GPU"),
      }
   }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuPowerState {
   Active,
   Suspended,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawGpu {
   pub index:            u32,
   pub name:             String,
   pub vendor:           GpuVendor,
   pub power_state:      GpuPowerState,
   /// Utilization in tenths of a percent (`0..=1000`).
   pub busy_tenths:      Option<u16>,
   pub vram_used_bytes:  Option<u64>,
   pub vram_total_bytes: Option<u64>,
   /// Temperature in millidegrees Celsius.
   pub temp_milli:       Option<i32>,
   /// Power draw in milliwatts.
   pub power_milliwatts: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawProc {
   pub pid:        u32,
   pub ppid:       u32,
   pub user:       String,
   pub state:      char,
   pub threads:    u32,
   /// CPU usage in tenths of a percent (`123` = `12.3%`, may exceed `1000` on
   /// SMP).
   pub cpu_tenths: u32,
   pub rss_bytes:  u64,
   pub vsz_bytes:  u64,
   pub elapsed:    String,
   pub comm:       String,
   pub cmd:        String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawFrame {
   pub seq:         u64,
   pub received_at: Instant,
   pub cpu:         Option<RawCpuSample>,
   pub mem:         Option<RawMemSample>,
   pub load:        Option<RawLoadAvg>,
   pub net:         Vec<RawNetDev>,
   pub disks:       Vec<RawDiskDev>,
   pub mounts:      Vec<RawMount>,
   pub sensors:     Vec<RawSensor>,
   pub gpus:        Vec<RawGpu>,
   pub procs:       Vec<RawProc>,
}

/// CPU percentages in tenths of a percent (`0..=1000`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CpuBreakdown {
   pub total_tenths:  u16,
   pub user_tenths:   u16,
   pub system_tenths: u16,
   pub iowait_tenths: u16,
   pub nice_tenths:   u16,
   pub irq_tenths:    u16,
   pub steal_tenths:  u16,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MemMetrics {
   pub total_bytes:      u64,
   pub used_bytes:       u64,
   pub available_bytes:  u64,
   pub cached_bytes:     u64,
   pub buffers_bytes:    u64,
   pub swap_total_bytes: u64,
   pub swap_used_bytes:  u64,
   /// Used memory in tenths of a percent (`0..=1000`).
   pub used_tenths:      u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetInterfaceRate {
   pub name:             String,
   pub rx_bytes_per_sec: u64,
   pub tx_bytes_per_sec: u64,
   pub rx_total_bytes:   u64,
   pub tx_total_bytes:   u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskIoRate {
   pub name:                String,
   pub read_bytes_per_sec:  u64,
   pub write_bytes_per_sec: u64,
   /// Device busy time in tenths of a percent (`0..=1000`).
   pub busy_tenths:         u16,
}

#[derive(Debug, Clone)]
pub struct HostSnapshot {
   pub cpu_total:            CpuBreakdown,
   /// Per-core utilization in tenths of a percent (`0..=1000`).
   pub cpu_cores_tenths:     Vec<u16>,
   pub mem:                  MemMetrics,
   pub load:                 RawLoadAvg,
   pub net:                  Vec<NetInterfaceRate>,
   pub net_total_rx_bps:     u64,
   pub net_total_tx_bps:     u64,
   pub disks:                Vec<DiskIoRate>,
   pub disk_total_read_bps:  u64,
   pub disk_total_write_bps: u64,
   pub mounts:               Vec<RawMount>,
   pub sensors:              Vec<RawSensor>,
   pub cpu_temp_milli:       Option<i32>,
   pub gpus:                 Vec<RawGpu>,
   pub procs:                Vec<RawProc>,
   pub updated_at:           Instant,
}

#[derive(Debug, Clone)]
pub struct RingBuf<T, const CAP: usize> {
   data: [T; CAP],
   head: usize,
   len:  usize,
}

impl<T: Copy + Default, const CAP: usize> Default for RingBuf<T, CAP> {
   fn default() -> Self {
      Self::new()
   }
}

impl<T: Copy + Default, const CAP: usize> RingBuf<T, CAP> {
   #[must_use]
   pub fn new() -> Self {
      Self {
         data: [T::default(); CAP],
         head: 0,
         len:  0,
      }
   }

   #[must_use]
   pub const fn len(&self) -> usize {
      self.len
   }

   #[must_use]
   pub const fn is_empty(&self) -> bool {
      self.len == 0
   }

   pub const fn push(&mut self, value: T) {
      if CAP == 0 {
         return;
      }
      self.data[self.head] = value;
      let next_head = self.head + 1;
      self.head = if next_head == CAP { 0 } else { next_head };
      if self.len < CAP {
         self.len += 1;
      }
   }

   #[must_use]
   pub const fn latest(&self) -> Option<T> {
      if self.len == 0 {
         return None;
      }
      let last_idx = if self.head == 0 {
         CAP - 1
      } else {
         self.head - 1
      };
      Some(self.data[last_idx])
   }

   #[must_use]
   pub const fn iter(&self) -> RingBufIter<'_, T, CAP> {
      let start = if self.len < CAP { 0 } else { self.head };
      RingBufIter {
         buf:       self,
         cursor:    start,
         remaining: self.len,
      }
   }
}

impl<'buf, T: Copy + Default, const CAP: usize> IntoIterator for &'buf RingBuf<T, CAP> {
   type IntoIter = RingBufIter<'buf, T, CAP>;
   type Item = T;

   fn into_iter(self) -> Self::IntoIter {
      self.iter()
   }
}

impl<T: Copy + Default, const CAP: usize> Index<usize> for RingBuf<T, CAP> {
   type Output = T;

   fn index(&self, index: usize) -> &Self::Output {
      let start = if self.len < CAP { 0 } else { self.head };
      let raw_idx = start + index;
      let wrapped = if raw_idx >= CAP {
         raw_idx - CAP
      } else {
         raw_idx
      };
      &self.data[wrapped]
   }
}

pub struct RingBufIter<'buf, T, const CAP: usize> {
   buf:       &'buf RingBuf<T, CAP>,
   cursor:    usize,
   remaining: usize,
}

impl<T: Copy, const CAP: usize> Iterator for RingBufIter<'_, T, CAP> {
   type Item = T;

   fn next(&mut self) -> Option<Self::Item> {
      if self.remaining == 0 {
         return None;
      }
      let item = self.buf.data[self.cursor];
      let next_cursor = self.cursor + 1;
      self.cursor = if next_cursor == CAP { 0 } else { next_cursor };
      self.remaining -= 1;
      Some(item)
   }

   fn size_hint(&self) -> (usize, Option<usize>) {
      (self.remaining, Some(self.remaining))
   }
}

impl<T: Copy, const CAP: usize> ExactSizeIterator for RingBufIter<'_, T, CAP> {}

#[derive(Debug, Clone, Default)]
pub struct HostHistory {
   pub cpu_tenths:     RingBuf<u16, HISTORY_LEN>,
   pub mem_tenths:     RingBuf<u16, HISTORY_LEN>,
   pub net_rx_bps:     RingBuf<u64, HISTORY_LEN>,
   pub net_tx_bps:     RingBuf<u64, HISTORY_LEN>,
   pub disk_read_bps:  RingBuf<u64, HISTORY_LEN>,
   pub disk_write_bps: RingBuf<u64, HISTORY_LEN>,
   pub gpu_tenths:     RingBuf<u16, HISTORY_LEN>,
}

#[derive(Debug, Clone)]
pub enum HostEvent {
   StateChanged {
      host_id: HostId,
      state:   ConnectionState,
   },
   Hello {
      host_id: HostId,
      info:    HostInfo,
   },
   Frame {
      host_id: HostId,
      frame:   Box<RawFrame>,
   },
   ProcCwd {
      host_id: HostId,
      pid:     u32,
      cwd:     Option<String>,
   },
   Rtt {
      host_id:    HostId,
      rtt_micros: u32,
   },
}

#[derive(Debug, Clone)]
pub enum HostCommand {
   Reconnect,
   FetchProcCwd { pid: u32, os: OsKind },
   Shutdown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum HostSortKey {
   #[default]
   Name,
   Status,
   Cpu,
   Memory,
   Load,
   Net,
   Disk,
   Temp,
}

impl HostSortKey {
   #[must_use]
   pub const fn next(self) -> Self {
      match self {
         Self::Name => Self::Cpu,
         Self::Cpu => Self::Memory,
         Self::Memory => Self::Load,
         Self::Load => Self::Net,
         Self::Net => Self::Disk,
         Self::Disk => Self::Temp,
         Self::Temp => Self::Status,
         Self::Status => Self::Name,
      }
   }

   #[must_use]
   pub const fn label(self) -> &'static str {
      match self {
         Self::Name => "name",
         Self::Status => "status",
         Self::Cpu => "cpu",
         Self::Memory => "mem",
         Self::Load => "load",
         Self::Net => "net",
         Self::Disk => "disk",
         Self::Temp => "temp",
      }
   }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ProcSortKey {
   #[default]
   Cpu,
   Memory,
   Pid,
   User,
   Name,
   Threads,
}

impl ProcSortKey {
   #[must_use]
   pub const fn next(self) -> Self {
      match self {
         Self::Cpu => Self::Memory,
         Self::Memory => Self::Pid,
         Self::Pid => Self::User,
         Self::User => Self::Name,
         Self::Name => Self::Threads,
         Self::Threads => Self::Cpu,
      }
   }

   #[must_use]
   pub const fn label(self) -> &'static str {
      match self {
         Self::Cpu => "cpu",
         Self::Memory => "mem",
         Self::Pid => "pid",
         Self::User => "user",
         Self::Name => "name",
         Self::Threads => "thr",
      }
   }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DetailBox {
   #[default]
   Cpu,
   Mem,
   Net,
   Proc,
}

impl DetailBox {
   const fn bit(self) -> u8 {
      match self {
         Self::Cpu => 0b0001,
         Self::Mem => 0b0010,
         Self::Net => 0b0100,
         Self::Proc => 0b1000,
      }
   }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DetailBoxes(u8);

impl Default for DetailBoxes {
   fn default() -> Self {
      Self(0b1111)
   }
}

impl DetailBoxes {
   #[must_use]
   pub const fn is_shown(self, item: DetailBox) -> bool {
      (self.0 & item.bit()) != 0
   }

   pub const fn toggle(&mut self, item: DetailBox) {
      let next = self.0 ^ item.bit();
      if next != 0 {
         self.0 = next;
      }
   }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcRow {
   pub proc_index: usize,
   pub depth:      usize,
   pub prefix:     String,
}
