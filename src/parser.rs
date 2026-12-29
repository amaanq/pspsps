use std::{
   collections::HashMap,
   fs,
   hash::BuildHasher,
   mem,
   path::Path,
   process::Command,
   sync::{
      Mutex,
      OnceLock,
   },
   time::Instant,
};

use crate::types::{
   GpuPowerState,
   GpuVendor,
   HostInfo,
   RawCpuSample,
   RawCpuTicks,
   RawDiskDev,
   RawFrame,
   RawGpu,
   RawLoadAvg,
   RawMemSample,
   RawMount,
   RawNetDev,
   RawProc,
   RawSensor,
};

#[derive(Debug, Clone)]
pub enum DecodedMessage {
   Hello(HostInfo),
   Frame(Box<RawFrame>),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum DecodeState {
   #[default]
   Idle,
   Hello,
   CpuInfo,
   Frame,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Section {
   #[default]
   None,
   Stat,
   CpuFreq,
   Mem,
   Load,
   Net,
   Disk,
   DiskLabels,
   Mounts,
   Sensors,
   Gpu,
   Proc,
   DarwinCpu,
   DarwinMem,
   DarwinNet,
   DarwinDisk,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiskMeta {
   pub label: Option<String>,
   pub model: Option<String>,
}

impl DiskMeta {
   pub fn merge(&mut self, label: Option<&str>, model: Option<&str>) {
      if self.label.is_none()
         && let Some(lbl) = label
      {
         self.label = Some(lbl.to_owned());
      }
      if self.model.is_none()
         && let Some(mdl) = model
      {
         self.model = Some(mdl.to_owned());
      }
   }
}

#[derive(Default)]
struct FrameParts {
   cpu:          Option<RawCpuSample>,
   cpu_freq_khz: Option<u64>,
   mem:          Option<RawMemSample>,
   load:         Option<RawLoadAvg>,
   net:          Vec<RawNetDev>,
   disks:        Vec<RawDiskDev>,
   disk_labels:  Option<HashMap<String, DiskMeta>>,
   mounts:       Option<Vec<RawMount>>,
   sensors:      Option<Vec<RawSensor>>,
   gpus:         Option<Vec<RawGpu>>,
   procs:        Option<Vec<RawProc>>,
}

#[derive(Default)]
pub struct FrameDecoder {
   state:              DecodeState,
   hello:              HostInfo,
   cpuinfo_text:       String,
   seq:                u64,
   section:            Section,
   section_buffer:     Vec<String>,
   frame:              FrameParts,
   cached_disk_labels: HashMap<String, DiskMeta>,
   cached_mounts:      Vec<RawMount>,
   cached_sensors:     Vec<RawSensor>,
   cached_gpus:        Vec<RawGpu>,
   cached_procs:       Vec<RawProc>,
}

impl FrameDecoder {
   #[must_use]
   pub fn new() -> Self {
      Self::default()
   }

   #[must_use]
   pub fn push_line(&mut self, line: &str) -> Option<DecodedMessage> {
      if line.starts_with('@') {
         return self.push_marker(line);
      }
      match self.state {
         DecodeState::CpuInfo => {
            self.cpuinfo_text.push_str(line);
            self.cpuinfo_text.push('\n');
         },
         DecodeState::Frame => self.section_buffer.push(line.to_owned()),
         DecodeState::Idle | DecodeState::Hello => {},
      }
      None
   }

   fn push_marker(&mut self, line: &str) -> Option<DecodedMessage> {
      if let Some(rest) = line.strip_prefix("@HELLO ") {
         self.parse_hello_header(rest);
         self.state = DecodeState::Hello;
      } else if line == "@CPUINFO" {
         self.cpuinfo_text.clear();
         self.state = DecodeState::CpuInfo;
      } else if line == "@END_HELLO" {
         return Some(self.finish_hello());
      } else if let Some(rest) = line.strip_prefix("@FRAME ") {
         self.seq = rest.trim().parse::<u64>().unwrap_or(0);
         self.frame = FrameParts::default();
         self.section = Section::None;
         self.section_buffer.clear();
         self.state = DecodeState::Frame;
      } else if let Some(rest) = line.strip_prefix("@END ") {
         return self.finish_frame(rest.trim().parse::<u64>().unwrap_or(0));
      } else if self.state == DecodeState::Frame {
         self.flush_section();
         self.section = parse_section_marker(line);
      } else {
         let _ = line;
      }
      None
   }

   fn parse_hello_header(&mut self, header: &str) {
      self.hello = HostInfo::default();
      for (key, value) in header
         .split_whitespace()
         .filter_map(|field| field.split_once('='))
      {
         match key {
            "os" => {
               if let Ok(os_kind) = value.parse() {
                  self.hello.os = os_kind;
               }
            },
            "arch" => value.clone_into(&mut self.hello.arch),
            "host" => value.clone_into(&mut self.hello.hostname),
            "cpus" => {
               if let Ok(cores) = value.parse() {
                  self.hello.cpu_cores = cores;
               }
            },
            "mem_total" => {
               if let Ok(bytes) = value.parse() {
                  self.hello.mem_total_bytes = bytes;
               }
            },
            "page_size" => {
               if let Ok(size) = value.parse() {
                  self.hello.page_size = size;
               }
            },
            "boot" => self.hello.boot_time_epoch = value.parse().ok(),
            _ => {},
         }
      }
   }

   fn finish_hello(&mut self) -> DecodedMessage {
      self.hello.cpu_model = parse_cpu_name(&self.cpuinfo_text, &self.hello.arch);
      self.hello.cpu_cores = self.hello.cpu_cores.max(1);
      self.state = DecodeState::Idle;
      self.cpuinfo_text.clear();
      DecodedMessage::Hello(self.hello.clone())
   }

   fn finish_frame(&mut self, end_seq: u64) -> Option<DecodedMessage> {
      self.flush_section();
      self.state = DecodeState::Idle;
      if end_seq != self.seq {
         return None;
      }
      let mut parts = mem::take(&mut self.frame);
      if let Some(labels) = parts.disk_labels {
         self.cached_disk_labels = labels;
      }
      apply_disk_labels(&mut parts.disks, &self.cached_disk_labels);
      let mounts = update_cached(&mut self.cached_mounts, parts.mounts);
      let sensors = update_cached(&mut self.cached_sensors, parts.sensors);
      let gpus = update_cached(&mut self.cached_gpus, parts.gpus);
      let procs = update_cached(&mut self.cached_procs, parts.procs);
      Some(DecodedMessage::Frame(Box::new(RawFrame {
         seq: self.seq,
         received_at: Instant::now(),
         cpu: parts.cpu,
         cpu_freq_khz: parts.cpu_freq_khz,
         mem: parts.mem,
         load: parts.load,
         net: parts.net,
         disks: parts.disks,
         mounts,
         sensors,
         gpus,
         procs,
      })))
   }

   fn flush_section(&mut self) {
      if self.section == Section::None || self.section_buffer.is_empty() {
         self.section_buffer.clear();
         return;
      }
      let text = self.section_buffer.join("\n");
      self.section_buffer.clear();
      match self.section {
         Section::Stat => {
            if let Some((total, cores)) = parse_proc_stat(&text) {
               self.frame.cpu = Some(RawCpuSample::Ticks { total, cores });
            }
         },
         Section::CpuFreq => self.frame.cpu_freq_khz = parse_cpufreq_section(&text),
         Section::Mem => {
            if let Some(sample) = parse_proc_meminfo(&text) {
               self.frame.mem = Some(sample);
            }
         },
         Section::Load => self.frame.load = parse_load_section(&text).or(self.frame.load),
         Section::Net => self.frame.net = parse_proc_net_dev(&text),
         Section::Disk => self.frame.disks = parse_proc_diskstats(&text),
         Section::DiskLabels => self.frame.disk_labels = Some(parse_disk_labels_section(&text)),
         Section::Mounts => self.frame.mounts = Some(parse_df_mounts(&text)),
         Section::Sensors => self.frame.sensors = Some(parse_sensors_section(&text)),
         Section::Gpu => self.frame.gpus = Some(parse_gpu_section(&text)),
         Section::Proc => {
            self.frame.procs = Some(text.lines().filter_map(parse_ps_line).collect());
         },
         Section::DarwinCpu => {
            if let Some(sample) = parse_darwin_cpu(&text) {
               self.frame.cpu = Some(sample);
            }
         },
         Section::DarwinMem => {
            self.frame.mem = Some(parse_darwin_mem(
               &text,
               self.hello.page_size,
               self.hello.mem_total_bytes,
            ));
         },
         Section::DarwinNet => self.frame.net = parse_darwin_net(&text),
         Section::DarwinDisk => self.frame.disks = parse_darwin_disk(&text),
         Section::None => {},
      }
   }
}

fn update_cached<Item>(slot: &mut Vec<Item>, fresh: Option<Vec<Item>>) -> Vec<Item>
where
   Item: Clone,
{
   match fresh {
      Some(items) => {
         slot.clone_from(&items);
         items
      },
      None => slot.clone(),
   }
}

fn parse_section_marker(line: &str) -> Section {
   match line {
      "@STAT" => Section::Stat,
      "@CPUFREQ" => Section::CpuFreq,
      "@MEM" => Section::Mem,
      "@LOAD" => Section::Load,
      "@NET" => Section::Net,
      "@DISK" => Section::Disk,
      "@DISK_LABELS" => Section::DiskLabels,
      "@MOUNTS" => Section::Mounts,
      "@SENSORS" => Section::Sensors,
      "@GPU" => Section::Gpu,
      "@PROC" | "@PROC_DARWIN" => Section::Proc,
      "@DARWIN_CPU" => Section::DarwinCpu,
      "@DARWIN_MEM" => Section::DarwinMem,
      "@DARWIN_NET" => Section::DarwinNet,
      "@DARWIN_DISK" => Section::DarwinDisk,
      _ => Section::None,
   }
}

#[must_use]
pub fn parse_scaled_decimal(text: &str, scale: u32) -> Option<u64> {
   let trimmed = text.trim();
   let (int_part, frac_part) = trimmed.split_once('.').unwrap_or((trimmed, ""));
   if int_part.is_empty() || !int_part.chars().all(|digit| digit.is_ascii_digit()) {
      return None;
   }
   let int_value = int_part.parse::<u64>().ok()?;
   let scale_factor = 10_u64.checked_pow(scale)?;
   let (mut frac_value, mut frac_digits) = (0_u64, 0_u32);
   for ch_digit in frac_part.chars().take(usize::try_from(scale).ok()?) {
      frac_value = frac_value * 10 + u64::from(ch_digit.to_digit(10)?);
      frac_digits += 1;
   }
   while frac_digits < scale {
      frac_value *= 10;
      frac_digits += 1;
   }
   int_value.checked_mul(scale_factor)?.checked_add(frac_value)
}

#[must_use]
pub fn parse_cpu_name(cpuinfo: &str, arch: &str) -> String {
   let mut implementer: Option<u32> = None;
   let mut arm_parts: Vec<u32> = Vec::new();
   let mut name_candidate: Option<String> = None;
   for (raw_key, raw_value) in cpuinfo.lines().filter_map(|line| line.split_once(':')) {
      let (key, value) = (raw_key.trim(), raw_value.trim());
      match key {
         "model name" | "Model Name" | "cpu model" | "cpu" | "uarch" | "isa" => {
            if name_candidate.is_none() && !value.is_empty() {
               name_candidate = Some(value.to_owned());
            }
         },
         "CPU implementer" => implementer = u32::from_str_radix(strip_hex_prefix(value), 16).ok(),
         "CPU part" => {
            if let Ok(part) = u32::from_str_radix(strip_hex_prefix(value), 16) {
               arm_parts.push(part);
            }
         },
         _ => {},
      }
   }
   if let Some(impl_id) = implementer
      && !arm_parts.is_empty()
   {
      let mut names: Vec<&str> = Vec::new();
      for &part in &arm_parts {
         if let Some(name) = lookup_arm_cpu(impl_id, part)
            && !names.contains(&name)
         {
            names.push(name);
         }
      }
      if !names.is_empty() {
         return names.join(" / ");
      }
   }
   if let Some(candidate) = name_candidate {
      let cleaned = clean_cpu_name(&candidate);
      if !cleaned.is_empty() {
         return cleaned;
      }
   }
   arch.to_owned()
}

fn clean_cpu_name(name: &str) -> String {
   let mut result = name.to_owned();
   for pattern in ["(R)", "(TM)", "(tm)", "(r)"] {
      result = result.replace(pattern, "");
   }
   if let Some(at_pos) = result.find(" @ ") {
      result.truncate(at_pos);
   }
   result
      .split_whitespace()
      .filter(|word| {
         !matches!(*word, "CPU" | "Processor")
            && !word
               .strip_suffix("-Core")
               .is_some_and(|prefix| prefix.chars().all(|ch| ch.is_ascii_digit()))
      })
      .collect::<Vec<_>>()
      .join(" ")
}

const fn lookup_arm_cpu(implementer: u32, part: u32) -> Option<&'static str> {
   const ARM: u32 = 0x41;
   const CAVIUM: u32 = 0x43;
   const BROADCOM: u32 = 0x42;
   const QUALCOMM: u32 = 0x51;
   const HISILICON: u32 = 0x48;
   const APPLE: u32 = 0x61;
   const AMPERE: u32 = 0xC0;
   match (implementer, part) {
      (ARM, 0xD03) => Some("ARM Cortex-A53"),
      (ARM, 0xD04) => Some("ARM Cortex-A35"),
      (ARM, 0xD05) => Some("ARM Cortex-A55"),
      (ARM, 0xD07) => Some("ARM Cortex-A57"),
      (ARM, 0xD08) => Some("ARM Cortex-A72"),
      (ARM, 0xD09) => Some("ARM Cortex-A73"),
      (ARM, 0xD0A) => Some("ARM Cortex-A75"),
      (ARM, 0xD0B) => Some("ARM Cortex-A76"),
      (ARM, 0xD0C) => Some("ARM Neoverse-N1"),
      (ARM, 0xD0D) => Some("ARM Cortex-A77"),
      (ARM, 0xD0E) => Some("ARM Cortex-A76AE"),
      (ARM, 0xD40) => Some("ARM Neoverse-V1"),
      (ARM, 0xD41) => Some("ARM Cortex-A78"),
      (ARM, 0xD42) => Some("ARM Cortex-A78AE"),
      (ARM, 0xD44) => Some("ARM Cortex-X1"),
      (ARM, 0xD46) => Some("ARM Cortex-A510"),
      (ARM, 0xD47) => Some("ARM Cortex-A710"),
      (ARM, 0xD48) => Some("ARM Cortex-X2"),
      (ARM, 0xD49) => Some("ARM Neoverse-N2"),
      (ARM, 0xD4A) => Some("ARM Neoverse-E1"),
      (ARM, 0xD4B) => Some("ARM Cortex-A78C"),
      (ARM, 0xD4C) => Some("ARM Cortex-X1C"),
      (ARM, 0xD4D) => Some("ARM Cortex-A715"),
      (ARM, 0xD4E) => Some("ARM Cortex-X3"),
      (ARM, 0xD4F) => Some("ARM Neoverse-V2"),
      (ARM, 0xD80) => Some("ARM Cortex-A520"),
      (ARM, 0xD81) => Some("ARM Cortex-A720"),
      (ARM, 0xD82) => Some("ARM Cortex-X4"),
      (ARM, 0xD84) => Some("ARM Neoverse-V3"),
      (ARM, 0xD85) => Some("ARM Cortex-X925"),
      (ARM, 0xD87) => Some("ARM Cortex-A725"),
      (ARM, 0xD8E) => Some("ARM Neoverse-N3"),
      (ARM, 0xD8F) => Some("ARM Cortex-A320"),
      (CAVIUM, 0x0A1) => Some("Cavium ThunderX"),
      (CAVIUM, 0x0A2) => Some("Cavium ThunderX 81XX"),
      (CAVIUM, 0x0A3) => Some("Cavium ThunderX 83XX"),
      (CAVIUM, 0x0AF) => Some("Cavium ThunderX2"),
      (CAVIUM, 0x0B1) => Some("Cavium OcteonTX2 98XX"),
      (CAVIUM, 0x0B2) => Some("Cavium OcteonTX2 96XX"),
      (CAVIUM, 0x0B3) => Some("Cavium OcteonTX2 95XX"),
      (BROADCOM, 0x100) => Some("Broadcom Brahma-B53"),
      (BROADCOM, 0x516) => Some("Broadcom Vulcan"),
      (QUALCOMM, 0xC00) => Some("Qualcomm Falkor"),
      (QUALCOMM, 0x800) => Some("Qualcomm Falkor V1"),
      (QUALCOMM, 0x200) => Some("Qualcomm Kryo"),
      (QUALCOMM, 0x801) => Some("Qualcomm Kryo 2XX Silver"),
      (QUALCOMM, 0x802) => Some("Qualcomm Kryo 3XX Gold"),
      (QUALCOMM, 0x803) => Some("Qualcomm Kryo 3XX Silver"),
      (QUALCOMM, 0x804) => Some("Qualcomm Kryo 4XX Gold"),
      (QUALCOMM, 0x805) => Some("Qualcomm Kryo 4XX Silver"),
      (QUALCOMM, 0x001) => Some("Qualcomm Oryon X1"),
      (HISILICON, 0xD01) => Some("HiSilicon TSV110"),
      (HISILICON, 0xD02) => Some("HiSilicon HiP09"),
      (HISILICON, 0xD06) => Some("HiSilicon HiP12"),
      (APPLE, 0x022) => Some("Apple M1 IceStorm"),
      (APPLE, 0x023) => Some("Apple M1 Firestorm"),
      (APPLE, 0x024) => Some("Apple M1 IceStorm Pro"),
      (APPLE, 0x025) => Some("Apple M1 Firestorm Pro"),
      (APPLE, 0x028) => Some("Apple M1 IceStorm Max"),
      (APPLE, 0x029) => Some("Apple M1 Firestorm Max"),
      (APPLE, 0x032) => Some("Apple M2 Blizzard"),
      (APPLE, 0x033) => Some("Apple M2 Avalanche"),
      (APPLE, 0x034) => Some("Apple M2 Blizzard Pro"),
      (APPLE, 0x035) => Some("Apple M2 Avalanche Pro"),
      (APPLE, 0x038) => Some("Apple M2 Blizzard Max"),
      (APPLE, 0x039) => Some("Apple M2 Avalanche Max"),
      (APPLE, 0x042) => Some("Apple M3 Sawtooth"),
      (APPLE, 0x043) => Some("Apple M3 Everest"),
      (APPLE, 0x044) => Some("Apple M3 Sawtooth Pro"),
      (APPLE, 0x045) => Some("Apple M3 Everest Pro"),
      (APPLE, 0x048) => Some("Apple M3 Sawtooth Max"),
      (APPLE, 0x049) => Some("Apple M3 Everest Max"),
      (APPLE, 0x052) => Some("Apple M4 Donan E-core"),
      (APPLE, 0x053) => Some("Apple M4 Donan P-core"),
      (AMPERE, 0xAC3) => Some("Ampere AmpereOne"),
      (AMPERE, 0xAC4) => Some("Ampere AmpereOne A"),
      _ => None,
   }
}

#[must_use]
pub fn parse_proc_stat(text: &str) -> Option<(RawCpuTicks, Vec<RawCpuTicks>)> {
   let mut total: Option<RawCpuTicks> = None;
   let mut cores = Vec::new();
   for line in text.lines() {
      let mut fields = line.split_whitespace();
      let Some(label) = fields.next() else {
         continue;
      };
      if label == "cpu" {
         total = Some(parse_cpu_ticks(fields)?);
      } else if label
         .strip_prefix("cpu")
         .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|digit| digit.is_ascii_digit()))
      {
         cores.push(parse_cpu_ticks(fields)?);
      } else {
         let _ = label;
      }
   }
   total.map(|ticks| (ticks, cores))
}

fn parse_cpu_ticks<'src, Iter>(mut fields: Iter) -> Option<RawCpuTicks>
where
   Iter: Iterator<Item = &'src str>,
{
   let mut next = || fields.next()?.parse::<u64>().ok();
   Some(RawCpuTicks {
      user:    next()?,
      nice:    next()?,
      system:  next()?,
      idle:    next()?,
      iowait:  next()?,
      irq:     next()?,
      softirq: next()?,
      steal:   next()?,
   })
}

#[must_use]
pub fn parse_cpufreq_section(text: &str) -> Option<u64> {
   let (mut sum, mut count) = (0_u128, 0_u128);
   for value in text
      .lines()
      .filter_map(|line| line.trim().parse::<u64>().ok())
      .filter(|&val| val > 0)
   {
      // Darwin sysctl hw.cpufrequency reports Hz (> 100_000_000); Linux
      // scaling_cur_freq reports kHz.
      let khz = if value > 100_000_000 {
         value / 1000
      } else {
         value
      };
      sum += u128::from(khz);
      count += 1;
   }
   u64::try_from(sum.checked_div(count)?).ok()
}

#[must_use]
pub fn parse_proc_meminfo(text: &str) -> Option<RawMemSample> {
   let mut total_kb: Option<u64> = None;
   let (
      mut avail,
      mut free,
      mut buffers,
      mut cached,
      mut reclaimable,
      mut swap_total,
      mut swap_free,
   ) = (0_u64, 0_u64, 0_u64, 0_u64, 0_u64, 0_u64, 0_u64);
   for (key, rest) in text.lines().filter_map(|line| line.split_once(':')) {
      let Some(kib) = rest
         .split_whitespace()
         .next()
         .and_then(|val| val.parse::<u64>().ok())
      else {
         continue;
      };
      match key.trim() {
         "MemTotal" => total_kb = Some(kib),
         "MemAvailable" => avail = kib,
         "MemFree" => free = kib,
         "Buffers" => buffers = kib,
         "Cached" => cached = kib,
         "SReclaimable" => reclaimable = kib,
         "SwapTotal" => swap_total = kib,
         "SwapFree" => swap_free = kib,
         _ => {},
      }
   }
   Some(RawMemSample::Linux {
      total_bytes:      total_kb?.checked_mul(1024)?,
      available_bytes:  avail.checked_mul(1024)?,
      free_bytes:       free.checked_mul(1024)?,
      buffers_bytes:    buffers.checked_mul(1024)?,
      cached_bytes:     cached.saturating_add(reclaimable).checked_mul(1024)?,
      swap_total_bytes: swap_total.checked_mul(1024)?,
      swap_free_bytes:  swap_free.checked_mul(1024)?,
   })
}

#[must_use]
pub fn parse_proc_loadavg(load_text: &str, uptime_text: Option<&str>) -> Option<RawLoadAvg> {
   let cleaned = load_text
      .lines()
      .next()?
      .trim()
      .trim_start_matches('{')
      .trim_end_matches('}');
   let mut fields = cleaned.split_whitespace();
   let one_hundredths = u32::try_from(parse_scaled_decimal(fields.next()?, 2)?).ok()?;
   let five_hundredths = u32::try_from(parse_scaled_decimal(fields.next()?, 2)?).ok()?;
   let fifteen_hundredths = u32::try_from(parse_scaled_decimal(fields.next()?, 2)?).ok()?;
   let uptime_secs = uptime_text.and_then(|uptime| {
      uptime
         .split_whitespace()
         .next()?
         .split('.')
         .next()?
         .parse::<u64>()
         .ok()
   });
   Some(RawLoadAvg {
      one_hundredths,
      five_hundredths,
      fifteen_hundredths,
      uptime_secs,
   })
}

#[must_use]
pub fn parse_proc_net_dev(text: &str) -> Vec<RawNetDev> {
   text
      .lines()
      .filter_map(|line| {
         let (raw_name, rest) = line.split_once(':')?;
         let name = raw_name.trim();
         let fields: Vec<&str> = rest.split_whitespace().collect();
         if name.is_empty() || fields.len() < 16 {
            return None;
         }
         Some(RawNetDev {
            name:       name.to_owned(),
            rx_bytes:   fields[0].parse().ok()?,
            rx_packets: fields[1].parse().ok()?,
            tx_bytes:   fields[8].parse().ok()?,
            tx_packets: fields[9].parse().ok()?,
         })
      })
      .collect()
}

#[must_use]
pub fn parse_proc_diskstats(text: &str) -> Vec<RawDiskDev> {
   text
      .lines()
      .filter_map(|line| {
         let fields: Vec<&str> = line.split_whitespace().collect();
         if fields.len() < 14 {
            return None;
         }
         Some(RawDiskDev {
            name:        fields[2].to_owned(),
            label:       None,
            model:       None,
            read_bytes:  fields[5].parse::<u64>().ok()?.saturating_mul(512),
            write_bytes: fields[9].parse::<u64>().ok()?.saturating_mul(512),
            io_ms:       fields[12].parse().ok()?,
         })
      })
      .collect()
}

#[must_use]
pub fn parse_disk_labels_section(text: &str) -> HashMap<String, DiskMeta> {
   let mut meta: HashMap<String, DiskMeta> = HashMap::new();
   for line in text.lines() {
      let mut parts = line.split('\t');
      let Some(dev) = parts.next().map(str::trim).filter(|val| !val.is_empty()) else {
         continue;
      };
      let label = parts
         .next()
         .map(clean_disk_label)
         .filter(|val| !val.is_empty());
      let model = parts
         .next()
         .map(clean_disk_label)
         .filter(|val| !val.is_empty());
      if label.is_none() && model.is_none() {
         continue;
      }
      merge_disk_meta(&mut meta, dev, label.as_deref(), model.as_deref());
      if let Some(parent) = parent_block_name(dev) {
         merge_disk_meta(&mut meta, parent, label.as_deref(), model.as_deref());
      }
   }
   meta
}

pub fn merge_disk_meta<Hasher>(
   meta: &mut HashMap<String, DiskMeta, Hasher>,
   dev: &str,
   label: Option<&str>,
   model: Option<&str>,
) where
   Hasher: BuildHasher,
{
   meta.entry(dev.to_owned()).or_default().merge(label, model);
}

pub fn apply_disk_labels<Hasher>(disks: &mut [RawDiskDev], meta: &HashMap<String, DiskMeta, Hasher>)
where
   Hasher: BuildHasher,
{
   for disk in disks {
      if let Some(entry) = meta.get(&disk.name) {
         disk.label.clone_from(&entry.label);
         disk.model.clone_from(&entry.model);
      }
   }
}

#[must_use]
pub fn clean_disk_label(raw: &str) -> String {
   let cleaned = raw
      .replace('_', " ")
      .split_whitespace()
      .collect::<Vec<_>>()
      .join(" ");
   if cleaned.eq_ignore_ascii_case("none") {
      String::new()
   } else {
      cleaned
   }
}

#[must_use]
pub fn parent_block_name(name: &str) -> Option<&str> {
   let trimmed = name.trim_end_matches(|character: char| character.is_ascii_digit());
   if trimmed.len() == name.len() {
      return None;
   }
   let parent = trimmed.strip_suffix('p').unwrap_or(trimmed);
   (!parent.is_empty()).then_some(parent)
}

#[must_use]
pub fn parse_df_mounts(text: &str) -> Vec<RawMount> {
   text
      .lines()
      .skip(1)
      .filter_map(|line| {
         let fields: Vec<&str> = line.split_whitespace().collect();
         if fields.len() < 6 {
            return None;
         }
         let device = fields[0];
         let mount_point = fields[5..].join(" ");
         if mount_point != "/" && is_pseudo_mount(device, &mount_point) {
            return None;
         }
         Some(RawMount {
            mount_point,
            device: device.to_owned(),
            total_bytes: fields[1].parse::<u64>().ok()?.saturating_mul(1024),
            used_bytes: fields[2].parse::<u64>().ok()?.saturating_mul(1024),
            avail_bytes: fields[3].parse::<u64>().ok()?.saturating_mul(1024),
         })
      })
      .collect()
}

#[must_use]
pub fn is_pseudo_mount(device: &str, mount_point: &str) -> bool {
   const PSEUDO_DEVS: [&str; 22] = [
      "none",
      "ramfs",
      "tmpfs",
      "devtmpfs",
      "overlay",
      "squashfs",
      "proc",
      "sysfs",
      "devfs",
      "efivarfs",
      "nsfs",
      "pstore",
      "bpf",
      "tracefs",
      "securityfs",
      "debugfs",
      "configfs",
      "mqueue",
      "hugetlbfs",
      "fusectl",
      "portal",
      "gvfsd-fuse",
   ];
   PSEUDO_DEVS.contains(&device)
      || device.starts_with("map ")
      || device.starts_with("cgroup")
      || mount_point == "/run"
      || ["/run/", "/dev", "/proc", "/sys", "/System/Volumes/"]
         .iter()
         .any(|prefix| mount_point.starts_with(prefix))
}

#[must_use]
pub fn parse_ps_line(line: &str) -> Option<RawProc> {
   let fields: Vec<&str> = line.split_whitespace().collect();
   if fields.len() < 9 {
      return None;
   }
   let pid = fields[0].parse().ok()?;
   let parent_pid = fields[1].parse().ok()?;
   let state = fields[3].chars().next()?;
   let has_nlwp = fields.len() >= 10 && fields[4].chars().all(|digit| digit.is_ascii_digit());
   let (threads, off) = if has_nlwp {
      (fields[4].parse().ok()?, 5)
   } else {
      (1, 4)
   };
   let cpu_tenths = u32::try_from(parse_scaled_decimal(fields[off], 1)?).ok()?;
   let rss_bytes = fields[off + 1].parse::<u64>().ok()?.saturating_mul(1024);
   let vsz_bytes = fields[off + 2].parse::<u64>().ok()?.saturating_mul(1024);
   let cmd = fields[off + 4..].join(" ");
   let first_token = cmd.split_whitespace().next().unwrap_or(&cmd);
   let comm = if first_token.starts_with('[') && first_token.ends_with(']') {
      first_token
   } else {
      first_token.rsplit('/').next().unwrap_or(first_token)
   }
   .to_owned();
   Some(RawProc {
      pid,
      ppid: parent_pid,
      user: fields[2].to_owned(),
      state,
      threads,
      cpu_tenths,
      rss_bytes,
      vsz_bytes,
      comm,
      cmd,
   })
}

#[must_use]
pub fn parse_load_section(text: &str) -> Option<RawLoadAvg> {
   let (mut load_line, mut uptime_line): (Option<&str>, Option<&str>) = (None, None);
   let (mut boot_epoch, mut now_epoch): (Option<u64>, Option<u64>) = (None, None);
   for trimmed in text.lines().map(str::trim) {
      if let Some(rest) = trimmed.strip_prefix("boot=") {
         let mut parts = rest.split_whitespace();
         boot_epoch = parts.next().and_then(|val| val.parse().ok());
         now_epoch = parts
            .find_map(|part| part.strip_prefix("now="))
            .and_then(|val| val.parse().ok());
      } else if trimmed.starts_with('{') {
         load_line = Some(trimmed);
      } else if trimmed.chars().next().is_some_and(|ch| ch.is_ascii_digit()) {
         if load_line.is_none() {
            load_line = Some(trimmed);
         } else if uptime_line.is_none() {
            uptime_line = Some(trimmed);
         } else {
            let _ = trimmed;
         }
      } else {
         let _ = trimmed;
      }
   }
   let mut result = parse_proc_loadavg(load_line?, uptime_line)?;
   if let (Some(now), Some(boot)) = (now_epoch, boot_epoch)
      && boot > 1_000_000_000
   {
      result.uptime_secs = now.checked_sub(boot);
   }
   Some(result)
}

fn parse_sensors_section(text: &str) -> Vec<RawSensor> {
   text
      .lines()
      .filter_map(|line| {
         let fields: Vec<&str> = line.split('\t').collect();
         if fields.len() != 3 {
            return None;
         }
         Some(RawSensor {
            chip:       fields[0].to_owned(),
            label:      fields[1].to_owned(),
            temp_milli: fields[2].parse().ok()?,
         })
      })
      .collect()
}

fn parse_gpu_section(text: &str) -> Vec<RawGpu> {
   let mut gpus: Vec<RawGpu> = text
      .lines()
      .filter_map(|line| {
         let fields: Vec<&str> = line.split('\t').collect();
         if fields.len() != 9 {
            return None;
         }
         let vendor = fields[1].parse().unwrap_or(GpuVendor::Other);
         let opt = |idx: usize| (fields[idx] != "-").then_some(fields[idx]);
         Some(RawGpu {
            index: fields[0].parse().ok()?,
            name: resolve_gpu_name(fields[3], vendor),
            vendor,
            power_state: if fields[2] == "suspended" {
               GpuPowerState::Suspended
            } else {
               GpuPowerState::Active
            },
            busy_tenths: opt(4).and_then(|val| val.parse().ok()),
            vram_used_bytes: opt(5).and_then(|val| val.parse().ok()),
            vram_total_bytes: opt(6).and_then(|val| val.parse().ok()),
            temp_milli: opt(7).and_then(|val| val.parse().ok()),
            power_milliwatts: opt(8).and_then(|val| val.parse().ok()),
         })
      })
      .collect();
   gpus.sort_by_key(|gpu| gpu.index);
   gpus
}

fn resolve_gpu_name(raw_name: &str, vendor: GpuVendor) -> String {
   if let Some(rest) = raw_name.strip_prefix("pci:")
      && let Some((vendor_hex, device_hex)) = rest.split_once(':')
   {
      if let Some(found) = lookup_pci_device_name(vendor_hex, device_hex) {
         return found;
      }
      let short_dev = strip_hex_prefix(device_hex);
      if !short_dev.is_empty() {
         return format!("{vendor} {short_dev}");
      }
   }
   raw_name.to_owned()
}

#[must_use]
pub fn strip_hex_prefix(raw: &str) -> &str {
   let trimmed = raw.trim();
   trimmed
      .strip_prefix("0x")
      .or_else(|| trimmed.strip_prefix("0X"))
      .unwrap_or(trimmed)
}

fn pci_ids_text() -> Option<&'static str> {
   static PCI_IDS: OnceLock<Option<String>> = OnceLock::new();
   PCI_IDS
      .get_or_init(|| {
         [
            "/usr/share/hwdata/pci.ids",
            "/usr/share/misc/pci.ids",
            "/run/current-system/sw/share/hwdata/pci.ids",
         ]
         .into_iter()
         .find_map(|path| fs::read_to_string(Path::new(path)).ok())
      })
      .as_deref()
}

type PciNameCache = Mutex<HashMap<(String, String), Option<String>>>;

#[must_use]
pub fn lookup_pci_device_name(vendor_hex: &str, device_hex: &str) -> Option<String> {
   static CACHE: OnceLock<PciNameCache> = OnceLock::new();
   let vendor_id = strip_hex_prefix(vendor_hex).to_ascii_lowercase();
   let device_id = strip_hex_prefix(device_hex).to_ascii_lowercase();
   if vendor_id.is_empty() || device_id.is_empty() {
      return None;
   }
   let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
   let key = (vendor_id.clone(), device_id.clone());
   if let Ok(guard) = cache.lock()
      && let Some(hit) = guard.get(&key)
   {
      return hit.clone();
   }
   let found = lookup_pci_ids(&vendor_id, &device_id)
      .or_else(|| lookup_systemd_hwdb(&vendor_id, &device_id));
   if let Ok(mut guard) = cache.lock() {
      let _ = guard.insert(key, found.clone());
   }
   found
}

fn clean_pci_desc(raw: &str) -> Option<String> {
   let clean = raw.trim();
   let preferred = clean
      .split_once('[')
      .and_then(|(_, after)| after.split_once(']'))
      .map(|(inner, _)| inner.trim())
      .filter(|inner| !inner.is_empty())
      .unwrap_or(clean);
   (!preferred.is_empty()).then(|| preferred.to_owned())
}

fn lookup_pci_ids(vendor_id: &str, device_id: &str) -> Option<String> {
   let mut in_vendor = false;
   for line in pci_ids_text()?.lines() {
      if line.is_empty() || line.starts_with('#') {
         continue;
      }
      if !line.starts_with('\t') {
         if in_vendor {
            break;
         }
         in_vendor = line
            .split_once(' ')
            .is_some_and(|(code, _)| code.eq_ignore_ascii_case(vendor_id));
         continue;
      }
      let Some(rest) = line.strip_prefix('\t') else {
         continue;
      };
      if !in_vendor || rest.starts_with('\t') {
         continue;
      }
      if let Some((code, desc)) = rest.split_once(' ')
         && code.eq_ignore_ascii_case(device_id)
      {
         return clean_pci_desc(desc);
      }
   }
   None
}

fn lookup_systemd_hwdb(vendor_id: &str, device_id: &str) -> Option<String> {
   let vendor = u32::from_str_radix(vendor_id, 16).ok()?;
   let device = u32::from_str_radix(device_id, 16).ok()?;
   let modalias = format!("pci:v{vendor:08X}d{device:08X}");
   let output = Command::new("systemd-hwdb")
      .args(["query", &modalias])
      .output()
      .ok()?;
   if !output.status.success() {
      return None;
   }
   String::from_utf8(output.stdout)
      .ok()?
      .lines()
      .find_map(|line| line.strip_prefix("ID_MODEL_FROM_DATABASE="))
      .and_then(clean_pci_desc)
}

#[must_use]
pub fn parse_darwin_cpu(text: &str) -> Option<RawCpuSample> {
   for trimmed in text.lines().map(str::trim) {
      if let Some(rest) = trimmed.strip_prefix("CPU usage:") {
         return Some(RawCpuSample::Percent {
            user_tenths:   parse_cpu_usage_percent(rest, "user")?,
            system_tenths: parse_cpu_usage_percent(rest, "sys")?,
            idle_tenths:   parse_cpu_usage_percent(rest, "idle")?,
         });
      }
      let fields: Vec<&str> = trimmed.split_whitespace().collect();
      if (fields.len() == 3 || fields.len() == 6)
         && fields
            .iter()
            .all(|field| field.chars().all(|ch| ch.is_ascii_digit() || ch == '.'))
      {
         let parse_pct = |raw: &str| u16::try_from(parse_scaled_decimal(raw, 1)?).ok();
         return Some(RawCpuSample::Percent {
            user_tenths:   parse_pct(fields[0])?,
            system_tenths: parse_pct(fields[1])?,
            idle_tenths:   parse_pct(fields[2])?,
         });
      }
   }
   None
}

fn parse_cpu_usage_percent(text: &str, label: &str) -> Option<u16> {
   let before = text.get(..text.find(&format!("% {label}"))?)?;
   let start = before
      .rfind(|ch: char| !ch.is_ascii_digit() && ch != '.')
      .map_or(0, |offset| offset + 1);
   u16::try_from(parse_scaled_decimal(before.get(start..)?, 1)?).ok()
}

#[must_use]
pub fn parse_darwin_mem(text: &str, page_size: u64, mem_total: u64) -> RawMemSample {
   let (mut free, mut active, mut inactive, mut speculative, mut wired, mut compressed) =
      (0_u64, 0_u64, 0_u64, 0_u64, 0_u64, 0_u64);
   let (mut swap_total, mut swap_used) = (0_u64, 0_u64);
   for trimmed in text.lines().map(str::trim) {
      if let Some((key, rest)) = trimmed.split_once(':') {
         let Some(pages) = rest.trim().trim_end_matches('.').parse::<u64>().ok() else {
            continue;
         };
         match key {
            "Pages free" => free = pages,
            "Pages active" => active = pages,
            "Pages inactive" => inactive = pages,
            "Pages speculative" => speculative = pages,
            "Pages wired down" => wired = pages,
            "Pages occupied by compressor" => compressed = pages,
            _ => {},
         }
      } else if trimmed.starts_with("total = ")
         && let Some(total) = extract_swap_value(trimmed, "total")
      {
         swap_total = total;
         swap_used = extract_swap_value(trimmed, "used").unwrap_or(0);
      } else {
         let _ = trimmed;
      }
   }
   RawMemSample::Darwin {
      total_bytes:       mem_total,
      page_size:         if page_size == 0 { 4096 } else { page_size },
      active_pages:      active,
      wired_pages:       wired,
      compressed_pages:  compressed,
      inactive_pages:    inactive,
      speculative_pages: speculative,
      free_pages:        free,
      swap_total_bytes:  swap_total,
      swap_used_bytes:   swap_used,
   }
}

fn extract_swap_value(text: &str, key: &str) -> Option<u64> {
   let pattern = format!("{key} = ");
   let after = text.get(text.find(&pattern)? + pattern.len()..)?;
   let value_str = after.get(..after.find([' ', '\t']).unwrap_or(after.len()))?;
   let split_at = value_str
      .find(|ch: char| !ch.is_ascii_digit() && ch != '.')
      .unwrap_or(value_str.len());
   let (number_part, unit) = value_str.split_at(split_at);
   let scaled = parse_scaled_decimal(number_part, 2)?;
   let multiplier: u64 = match unit {
      "B" => 1,
      "K" => 1024,
      "M" => 1024 * 1024,
      "G" => 1024 * 1024 * 1024,
      "T" => 1024 * 1024 * 1024 * 1024,
      _ => return None,
   };
   u64::try_from(
      u128::from(scaled)
         .checked_mul(u128::from(multiplier))?
         .checked_div(100)?,
   )
   .ok()
}

#[must_use]
pub fn parse_darwin_net(text: &str) -> Vec<RawNetDev> {
   text
      .lines()
      .filter_map(|line| {
         let fields: Vec<&str> = line.split_whitespace().collect();
         if fields.len() < 10 || !fields[2].starts_with("<Link#") {
            return None;
         }
         let off = usize::from(fields.len() >= 11 && fields[3].contains(':'));
         Some(RawNetDev {
            name:       fields[0].to_owned(),
            rx_packets: fields[3 + off].parse().ok()?,
            rx_bytes:   fields[5 + off].parse().ok()?,
            tx_packets: fields[6 + off].parse().ok()?,
            tx_bytes:   fields[8 + off].parse().ok()?,
         })
      })
      .collect()
}

#[must_use]
pub fn parse_darwin_disk(text: &str) -> Vec<RawDiskDev> {
   let mut disk_names: Vec<String> = Vec::new();
   let mut devices = Vec::new();
   for line in text.lines() {
      let fields: Vec<&str> = line.split_whitespace().collect();
      if fields.is_empty() {
         continue;
      }
      if fields.iter().all(|field| field.starts_with("disk")) {
         disk_names = fields.into_iter().map(str::to_owned).collect();
         continue;
      }
      if disk_names.is_empty() || fields.len() != disk_names.len() * 3 {
         continue;
      }
      for (index, name) in mem::take(&mut disk_names).into_iter().enumerate() {
         if let Some(bytes) = parse_scaled_decimal(fields[index * 3 + 2], 2)
            .and_then(|val| val.checked_mul(1024 * 1024))
            .and_then(|val| val.checked_div(100))
         {
            devices.push(RawDiskDev {
               name,
               label: None,
               model: None,
               read_bytes: bytes,
               write_bytes: 0,
               io_ms: 0,
            });
         }
      }
   }
   devices
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test assertions")]
mod tests {
   use super::*;
   use crate::types::OsKind;

   #[test]
   fn frame_decoder_carries_forward_omitted_sections() {
      let mut dec = FrameDecoder::new();
      let hello_lines = [
         "@HELLO os=linux arch=x86_64 host=derecho cpus=4 mem_total=1000 page_size=4096 boot=10",
         "@CPUINFO",
         "model name\t: AMD Ryzen 9 9950X 16-Core Processor",
         "@END_HELLO",
      ];
      let hello = hello_lines.into_iter().find_map(|line| dec.push_line(line));
      assert!(matches!(
         &hello,
         Some(DecodedMessage::Hello(info))
            if info.os == OsKind::Linux && info.cpu_model == "AMD Ryzen 9 9950X"
      ));

      let frame1 = [
         "@FRAME 1",
         "@LOAD",
         "1.25 0.50 0.25 1/100 123",
         "@MOUNTS",
         "Filesystem 1024-blocks Used Available Capacity Mounted on",
         "/dev/nvme0n1p2 1000 400 600 40% /",
         "@END 1",
      ]
      .into_iter()
      .find_map(|line| dec.push_line(line));
      assert!(matches!(
         &frame1,
         Some(DecodedMessage::Frame(first)) if first.mounts.len() == 1
      ));

      let frame2 = ["@FRAME 2", "@LOAD", "2.00 1.00 0.50 2/100 124", "@END 2"]
         .into_iter()
         .find_map(|line| dec.push_line(line));
      assert!(matches!(
         &frame2,
         Some(DecodedMessage::Frame(second))
            if second.mounts.len() == 1
               && second.load.is_some_and(|load| load.one_hundredths == 200)
      ));
   }

   #[test]
   fn parse_disk_labels_filters_none_and_propagates_parent_meta() {
      let tsv = "nvme0n1\tnone\tMicron 7450\nnvme0n1p1\toptane.1\t\nsda\tCruzer Glide\tSanDisk\n";
      let map = parse_disk_labels_section(tsv);
      assert_eq!(map["nvme0n1"].label.as_deref(), Some("optane.1"));
      assert_eq!(map["nvme0n1"].model.as_deref(), Some("Micron 7450"));
      assert_eq!(map["sda"].label.as_deref(), Some("Cruzer Glide"));
   }

   #[test]
   fn parse_ps_line_handles_linux_and_darwin_formats() {
      let linux =
         "  42     1 amaanq           Sl     8  12.5  20480  102400 01:23 /usr/bin/pspsps --qsh";
      let proc_linux = parse_ps_line(linux).unwrap();
      assert_eq!(proc_linux.pid, 42);
      assert_eq!(proc_linux.threads, 8);
      assert_eq!(proc_linux.cpu_tenths, 125);
      assert_eq!(proc_linux.rss_bytes, 20_480 * 1024);
      assert_eq!(proc_linux.comm, "pspsps");

      let darwin = "  99     1 root             Ss   3.4  1024   4096 10:00 /sbin/launchd";
      let proc_darwin = parse_ps_line(darwin).unwrap();
      assert_eq!(proc_darwin.pid, 99);
      assert_eq!(proc_darwin.threads, 1);
      assert_eq!(proc_darwin.cpu_tenths, 34);
      assert_eq!(proc_darwin.comm, "launchd");
   }
}
