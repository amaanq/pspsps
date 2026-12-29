use std::{
   collections::{
      HashMap,
      VecDeque,
   },
   fmt,
   str::FromStr,
   time::{
      Duration,
      Instant,
   },
};

pub type HostId = usize;

pub const HISTORY_LEN: usize = 600;
pub const DEFAULT_INTERVAL_MS: u64 = 1000;
pub const MIN_INTERVAL_MS: u64 = 100;
pub const MAX_INTERVAL_MS: u64 = 60_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedCwd {
   pub pid:  u32,
   pub path: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ProcCpuScale {
   #[default]
   Normalized,
   PerCore,
}

impl ProcCpuScale {
   #[must_use]
   pub const fn toggled(self) -> Self {
      match self {
         Self::Normalized => Self::PerCore,
         Self::PerCore => Self::Normalized,
      }
   }

   #[must_use]
   pub fn divisor(self, cpu_cores: usize) -> u32 {
      match self {
         Self::Normalized => u32::try_from(cpu_cores).unwrap_or(1).max(1),
         Self::PerCore => 1,
      }
   }
}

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

impl FromStr for TransportKind {
   type Err = ();

   fn from_str(raw: &str) -> Result<Self, Self::Err> {
      match raw {
         "ssh" => Ok(Self::Ssh),
         "qsh" => Ok(Self::Qsh),
         _ => Err(()),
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
   pub const fn new(name: String, transport: TransportKind) -> Self {
      Self {
         name,
         target: None,
         ssh_args: Vec::new(),
         label: None,
         arch_hint: None,
         hidden: false,
         is_local: false,
         transport,
      }
   }

   #[must_use]
   pub fn ssh_target(&self) -> &str {
      self.target.as_deref().unwrap_or(&self.name)
   }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum OsKind {
   #[default]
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

impl FromStr for OsKind {
   type Err = ();

   fn from_str(raw: &str) -> Result<Self, Self::Err> {
      match raw {
         "linux" => Ok(Self::Linux),
         "darwin" => Ok(Self::Darwin),
         _ => Err(()),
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
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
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
   /// Cumulative CPU tick counters (Linux `/proc/stat` or macOS Mach
   /// `host_processor_info`), supporting exact delta total and per-core usage.
   Ticks {
      total: RawCpuTicks,
      cores: Vec<RawCpuTicks>,
   },
   /// Pre-computed aggregate percentages in tenths of a percent (shell fallback
   /// on Darwin hosts without `pspsps --probe`).
   Percent {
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
   pub label:       Option<String>,
   pub model:       Option<String>,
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

impl GpuVendor {
   #[must_use]
   pub fn from_pci_hex(vendor_hex: &str) -> Self {
      match vendor_hex.trim() {
         "0x1002" | "0X1002" => Self::Amd,
         "0x8086" | "0X8086" => Self::Intel,
         "0x10de" | "0x10DE" | "0X10de" | "0X10DE" => Self::Nvidia,
         _ => Self::Other,
      }
   }

   #[must_use]
   pub const fn wire_name(self) -> &'static str {
      match self {
         Self::Amd => "amd",
         Self::Nvidia => "nvidia",
         Self::Intel => "intel",
         Self::Apple => "apple",
         Self::Other => "other",
      }
   }
}

impl FromStr for GpuVendor {
   type Err = ();

   fn from_str(raw: &str) -> Result<Self, Self::Err> {
      match raw {
         "amd" => Ok(Self::Amd),
         "nvidia" => Ok(Self::Nvidia),
         "intel" => Ok(Self::Intel),
         "apple" => Ok(Self::Apple),
         "other" => Ok(Self::Other),
         _ => Err(()),
      }
   }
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
   pub comm:       String,
   pub cmd:        String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawFrame {
   pub seq:          u64,
   pub received_at:  Instant,
   pub cpu:          Option<RawCpuSample>,
   pub cpu_freq_khz: Option<u64>,
   pub mem:          Option<RawMemSample>,
   pub load:         Option<RawLoadAvg>,
   pub net:          Vec<RawNetDev>,
   pub disks:        Vec<RawDiskDev>,
   pub mounts:       Vec<RawMount>,
   pub sensors:      Vec<RawSensor>,
   pub gpus:         Vec<RawGpu>,
   pub procs:        Vec<RawProc>,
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
   pub free_bytes:       u64,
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
   pub label:               Option<String>,
   pub model:               Option<String>,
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
   pub cpu_freq_khz:         Option<u64>,
   pub mem:                  MemMetrics,
   pub load:                 RawLoadAvg,
   pub net:                  Vec<NetInterfaceRate>,
   pub net_total_rx_bps:     u64,
   pub net_total_tx_bps:     u64,
   pub net_total_rx_bytes:   u64,
   pub net_total_tx_bytes:   u64,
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
pub struct RingBuf<T, const CAP: usize>(VecDeque<T>);

impl<T, const CAP: usize> Default for RingBuf<T, CAP> {
   fn default() -> Self {
      Self::new()
   }
}

impl<T, const CAP: usize> RingBuf<T, CAP> {
   #[must_use]
   pub fn new() -> Self {
      Self(VecDeque::with_capacity(CAP))
   }

   pub fn push(&mut self, value: T) {
      if CAP == 0 {
         return;
      }
      if self.0.len() == CAP {
         let _ = self.0.pop_front();
      }
      self.0.push_back(value);
   }
}

impl<T, const CAP: usize> RingBuf<T, CAP>
where
   T: Copy,
{
   #[must_use]
   pub fn to_vec(&self) -> Vec<T> {
      self.0.iter().copied().collect()
   }
}

pub const MINI_HISTORY_LEN: usize = 128;

#[derive(Debug, Clone, Default)]
pub struct HostHistory {
   pub cpu_tenths:        RingBuf<u16, HISTORY_LEN>,
   pub core_tenths:       Vec<RingBuf<u16, MINI_HISTORY_LEN>>,
   pub mem_tenths:        RingBuf<u16, HISTORY_LEN>,
   pub mem_avail_tenths:  RingBuf<u16, HISTORY_LEN>,
   pub mem_cached_tenths: RingBuf<u16, HISTORY_LEN>,
   pub mem_free_tenths:   RingBuf<u16, HISTORY_LEN>,
   pub mem_swap_tenths:   RingBuf<u16, HISTORY_LEN>,
   pub net_rx_bps:        RingBuf<u64, HISTORY_LEN>,
   pub net_tx_bps:        RingBuf<u64, HISTORY_LEN>,
   pub net_iface_rx_bps:  HashMap<String, RingBuf<u64, HISTORY_LEN>>,
   pub net_iface_tx_bps:  HashMap<String, RingBuf<u64, HISTORY_LEN>>,
}

#[derive(Debug, Clone)]
pub struct HostEvent {
   pub host_id: HostId,
   pub kind:    HostEventKind,
}

#[derive(Debug, Clone)]
pub enum HostEventKind {
   StateChanged(ConnectionState),
   Hello(HostInfo),
   Frame(Box<RawFrame>),
   ProcCwd { pid: u32, cwd: Option<String> },
   Rtt(u32),
   TransportChanged(TransportKind),
}

#[derive(Debug, Clone)]
pub enum HostCommand {
   Reconnect,
   SetInterval(Duration),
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

macro_rules! impl_sort_key {
   ($ty:ident, [$(($variant:ident, $label:literal, $default_desc:literal)),+ $(,)?]) => {
      impl $ty {
         const ORDER: &'static [Self] = &[$(Self::$variant),+];

         #[must_use]
         pub const fn next(self) -> Self {
            Self::step(self, true)
         }

         #[must_use]
         pub const fn prev(self) -> Self {
            Self::step(self, false)
         }

         const fn step(self, forward: bool) -> Self {
            let len = Self::ORDER.len();
            let mut idx = 0;
            while idx < len {
               if matches!((Self::ORDER[idx], self), $((Self::$variant, Self::$variant))|+) {
                  let target = if forward {
                     if idx + 1 == len { 0 } else { idx + 1 }
                  } else if idx == 0 {
                     len - 1
                  } else {
                     idx - 1
                  };
                  return Self::ORDER[target];
               }
               idx += 1;
            }
            Self::ORDER[0]
         }

         #[must_use]
         pub const fn label(self) -> &'static str {
            match self {
               $(Self::$variant => $label,)+
            }
         }

         #[must_use]
         pub const fn default_descending(self) -> bool {
            match self {
               $(Self::$variant => $default_desc,)+
            }
         }

         #[must_use]
         pub const fn sort_arrow(self, reversed: bool) -> &'static str {
            if self.default_descending() ^ reversed {
               "\u{25bc}"
            } else {
               "\u{25b2}"
            }
         }
      }
   };
}

impl_sort_key!(HostSortKey, [
   (Name, "name", false),
   (Cpu, "cpu", true),
   (Memory, "mem", true),
   (Load, "load", true),
   (Net, "net", true),
   (Disk, "disk", true),
   (Temp, "temp", true),
   (Status, "status", false),
]);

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

impl_sort_key!(ProcSortKey, [
   (Cpu, "cpu", true),
   (Memory, "mem", true),
   (Pid, "pid", false),
   (User, "user", false),
   (Name, "name", false),
   (Threads, "thr", true),
]);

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
   pub prefix:     String,
}
