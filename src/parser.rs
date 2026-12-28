use std::{
   mem,
   time::Instant,
};

use crate::types::{
   GpuPowerState,
   GpuVendor,
   HostInfo,
   OsKind,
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
   Mem,
   Load,
   Net,
   Disk,
   Mounts,
   Sensors,
   Gpu,
   Proc,
   DarwinCpu,
   DarwinMem,
   DarwinNet,
   DarwinDisk,
   ProcDarwin,
}

struct HelloFields {
   os:              OsKind,
   arch:            String,
   hostname:        String,
   cpu_cores:       usize,
   mem_total_bytes: u64,
   page_size:       u64,
   boot_time_epoch: Option<u64>,
}

#[derive(Default)]
struct FrameParts {
   cpu:     Option<RawCpuSample>,
   mem:     Option<RawMemSample>,
   load:    Option<RawLoadAvg>,
   net:     Vec<RawNetDev>,
   disks:   Vec<RawDiskDev>,
   mounts:  Vec<RawMount>,
   sensors: Vec<RawSensor>,
   gpus:    Vec<RawGpu>,
   procs:   Vec<RawProc>,
}

pub struct FrameDecoder {
   state:          DecodeState,
   hello:          HelloFields,
   cpuinfo_text:   String,
   seq:            u64,
   section:        Section,
   section_buffer: Vec<String>,
   frame:          FrameParts,
   page_size:      u64,
   mem_total:      u64,
}

impl Default for FrameDecoder {
   fn default() -> Self {
      Self::new()
   }
}

impl FrameDecoder {
   #[must_use]
   pub const fn new() -> Self {
      Self {
         state:          DecodeState::Idle,
         hello:          HelloFields {
            os:              OsKind::Linux,
            arch:            String::new(),
            hostname:        String::new(),
            cpu_cores:       1,
            mem_total_bytes: 0,
            page_size:       0,
            boot_time_epoch: None,
         },
         cpuinfo_text:   String::new(),
         seq:            0,
         section:        Section::None,
         section_buffer: Vec::new(),
         frame:          FrameParts {
            cpu:     None,
            mem:     None,
            load:    None,
            net:     Vec::new(),
            disks:   Vec::new(),
            mounts:  Vec::new(),
            sensors: Vec::new(),
            gpus:    Vec::new(),
            procs:   Vec::new(),
         },
         page_size:      0,
         mem_total:      0,
      }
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
         DecodeState::Frame => {
            self.section_buffer.push(line.to_owned());
         },
         DecodeState::Idle | DecodeState::Hello => {},
      }
      None
   }

   fn push_marker(&mut self, line: &str) -> Option<DecodedMessage> {
      if let Some(rest) = line.strip_prefix("@HELLO ") {
         self.parse_hello_header(rest);
         self.state = DecodeState::Hello;
         return None;
      }
      if line == "@CPUINFO" {
         self.cpuinfo_text.clear();
         self.state = DecodeState::CpuInfo;
         return None;
      }
      if line == "@END_HELLO" {
         return Some(self.finish_hello());
      }
      if let Some(rest) = line.strip_prefix("@FRAME ") {
         self.seq = rest.trim().parse::<u64>().unwrap_or(0);
         self.frame = FrameParts::default();
         self.section = Section::None;
         self.section_buffer.clear();
         self.state = DecodeState::Frame;
         return None;
      }
      if let Some(rest) = line.strip_prefix("@END ") {
         let end_seq = rest.trim().parse::<u64>().unwrap_or(0);
         return self.finish_frame(end_seq);
      }
      if self.state == DecodeState::Frame {
         self.flush_section();
         self.section = parse_section_marker(line);
      }
      None
   }

   fn parse_hello_header(&mut self, header: &str) {
      for field in header.split_whitespace() {
         let Some((key, value)) = field.split_once('=') else {
            continue;
         };
         match key {
            "os" => {
               if value == "darwin" {
                  self.hello.os = OsKind::Darwin;
               }
            },
            "arch" => value.clone_into(&mut self.hello.arch),
            "host" => value.clone_into(&mut self.hello.hostname),
            "cpus" => {
               if let Ok(cores) = value.parse::<usize>() {
                  self.hello.cpu_cores = cores;
               }
            },
            "mem_total" => {
               if let Ok(bytes) = value.parse::<u64>() {
                  self.hello.mem_total_bytes = bytes;
                  self.mem_total = bytes;
               }
            },
            "page_size" => {
               if let Ok(size) = value.parse::<u64>() {
                  self.hello.page_size = size;
                  self.page_size = size;
               }
            },
            "boot" => self.hello.boot_time_epoch = value.parse::<u64>().ok(),
            _ => {},
         }
      }
   }

   fn finish_hello(&mut self) -> DecodedMessage {
      let cpu_model = parse_cpu_name(&self.cpuinfo_text, &self.hello.arch);
      self.state = DecodeState::Idle;
      self.cpuinfo_text.clear();
      DecodedMessage::Hello(HostInfo {
         os: self.hello.os,
         arch: self.hello.arch.clone(),
         hostname: self.hello.hostname.clone(),
         cpu_model,
         cpu_cores: self.hello.cpu_cores,
         mem_total_bytes: self.hello.mem_total_bytes,
         page_size: self.hello.page_size,
         boot_time_epoch: self.hello.boot_time_epoch,
      })
   }

   fn finish_frame(&mut self, end_seq: u64) -> Option<DecodedMessage> {
      self.flush_section();
      self.state = DecodeState::Idle;
      if end_seq != self.seq {
         return None;
      }
      let frame = RawFrame {
         seq:         self.seq,
         received_at: Instant::now(),
         cpu:         self.frame.cpu.take(),
         mem:         self.frame.mem.take(),
         load:        self.frame.load.take(),
         net:         mem::take(&mut self.frame.net),
         disks:       mem::take(&mut self.frame.disks),
         mounts:      mem::take(&mut self.frame.mounts),
         sensors:     mem::take(&mut self.frame.sensors),
         gpus:        mem::take(&mut self.frame.gpus),
         procs:       mem::take(&mut self.frame.procs),
      };
      Some(DecodedMessage::Frame(Box::new(frame)))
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
               self.frame.cpu = Some(RawCpuSample::Linux { total, cores });
            }
         },
         Section::Mem => {
            if let Some(sample) = parse_proc_meminfo(&text) {
               self.frame.mem = Some(sample);
            }
         },
         Section::Load => {
            if let Some(load) = parse_load_section(&text) {
               self.frame.load = Some(load);
            }
         },
         Section::Net => {
            self.frame.net = parse_proc_net_dev(&text);
         },
         Section::Disk => {
            self.frame.disks = parse_proc_diskstats(&text);
         },
         Section::Mounts => {
            self.frame.mounts = parse_df_mounts(&text);
         },
         Section::Sensors => {
            self.frame.sensors = parse_sensors_section(&text);
         },
         Section::Gpu => {
            self.frame.gpus = parse_gpu_section(&text);
         },
         Section::Proc | Section::ProcDarwin => {
            self.frame.procs = parse_proc_section(&text);
         },
         Section::DarwinCpu => {
            if let Some(sample) = parse_darwin_cpu(&text) {
               self.frame.cpu = Some(sample);
            }
         },
         Section::DarwinMem => {
            self.frame.mem = Some(parse_darwin_mem(&text, self.page_size, self.mem_total));
         },
         Section::DarwinNet => {
            self.frame.net = parse_darwin_net(&text);
         },
         Section::DarwinDisk => {
            self.frame.disks = parse_darwin_disk(&text);
         },
         Section::None => {},
      }
   }
}

fn parse_section_marker(line: &str) -> Section {
   match line {
      "@STAT" => Section::Stat,
      "@MEM" => Section::Mem,
      "@LOAD" => Section::Load,
      "@NET" => Section::Net,
      "@DISK" => Section::Disk,
      "@MOUNTS" => Section::Mounts,
      "@SENSORS" => Section::Sensors,
      "@GPU" => Section::Gpu,
      "@PROC" => Section::Proc,
      "@DARWIN_CPU" => Section::DarwinCpu,
      "@DARWIN_MEM" => Section::DarwinMem,
      "@DARWIN_NET" => Section::DarwinNet,
      "@DARWIN_DISK" => Section::DarwinDisk,
      "@PROC_DARWIN" => Section::ProcDarwin,
      _ => Section::None,
   }
}

/// Parse a decimal string into a scaled integer with `scale` decimal places.
/// Extra digits are truncated, missing digits are zero-padded.
fn parse_scaled_decimal(text: &str, scale: u32) -> Option<u64> {
   let trimmed = text.trim();
   let (int_part, frac_part) = match trimmed.split_once('.') {
      Some((int_part, frac_part)) => (int_part, frac_part),
      None => (trimmed, ""),
   };
   if int_part.is_empty() || !int_part.chars().all(|digit| digit.is_ascii_digit()) {
      return None;
   }
   let int_value = int_part.parse::<u64>().ok()?;
   let scale_factor = 10_u64.checked_pow(scale)?;
   let mut frac_value = 0_u64;
   let mut frac_digits = 0_u32;
   for ch_digit in frac_part.chars() {
      if frac_digits >= scale {
         break;
      }
      let digit = ch_digit.to_digit(10)?;
      frac_value = frac_value * 10 + u64::from(digit);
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
   for line in cpuinfo.lines() {
      let Some((raw_key, raw_value)) = line.split_once(':') else {
         continue;
      };
      let key = raw_key.trim();
      let value = raw_value.trim();
      match key {
         "model name" | "Model Name" | "cpu model" | "cpu" | "uarch" | "isa" => {
            if name_candidate.is_none() && !value.is_empty() {
               name_candidate = Some(value.to_owned());
            }
         },
         "CPU implementer" => {
            let hex = value
               .strip_prefix("0x")
               .or_else(|| value.strip_prefix("0X"))
               .unwrap_or(value);
            implementer = u32::from_str_radix(hex, 16).ok();
         },
         "CPU part" => {
            let hex = value
               .strip_prefix("0x")
               .or_else(|| value.strip_prefix("0X"))
               .unwrap_or(value);
            if let Ok(part) = u32::from_str_radix(hex, 16) {
               arm_parts.push(part);
            }
         },
         _ => {},
      }
   }
   if let Some(impl_id) = implementer
      && !arm_parts.is_empty()
   {
      let names = arm_cpu_names(impl_id, &arm_parts);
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
      .filter(|word| *word != "CPU")
      .collect::<Vec<_>>()
      .join(" ")
}

fn arm_cpu_names(implementer: u32, parts: &[u32]) -> Vec<String> {
   let mut names: Vec<String> = Vec::new();
   for &part in parts {
      if let Some(name) = lookup_arm_cpu(implementer, part)
         && !names.iter().any(|existing| existing == name)
      {
         names.push(name.to_owned());
      }
   }
   names
}

const fn lookup_arm_cpu(implementer: u32, part: u32) -> Option<&'static str> {
   const ARM: u32 = 0x41;
   const CAVIUM: u32 = 0x43;
   const BROADCOM: u32 = 0x42;
   const QUALCOMM: u32 = 0x51;
   const HISILICON: u32 = 0x48;
   const APPLE: u32 = 0x61;
   const AMPERE: u32 = 0xC0;
   if implementer == ARM {
      return match part {
         0xD03 => Some("ARM Cortex-A53"),
         0xD04 => Some("ARM Cortex-A35"),
         0xD05 => Some("ARM Cortex-A55"),
         0xD07 => Some("ARM Cortex-A57"),
         0xD08 => Some("ARM Cortex-A72"),
         0xD09 => Some("ARM Cortex-A73"),
         0xD0A => Some("ARM Cortex-A75"),
         0xD0B => Some("ARM Cortex-A76"),
         0xD0C => Some("ARM Neoverse-N1"),
         0xD0D => Some("ARM Cortex-A77"),
         0xD0E => Some("ARM Cortex-A76AE"),
         0xD40 => Some("ARM Neoverse-V1"),
         0xD41 => Some("ARM Cortex-A78"),
         0xD42 => Some("ARM Cortex-A78AE"),
         0xD44 => Some("ARM Cortex-X1"),
         0xD46 => Some("ARM Cortex-A510"),
         0xD47 => Some("ARM Cortex-A710"),
         0xD48 => Some("ARM Cortex-X2"),
         0xD49 => Some("ARM Neoverse-N2"),
         0xD4A => Some("ARM Neoverse-E1"),
         0xD4B => Some("ARM Cortex-A78C"),
         0xD4C => Some("ARM Cortex-X1C"),
         0xD4D => Some("ARM Cortex-A715"),
         0xD4E => Some("ARM Cortex-X3"),
         0xD4F => Some("ARM Neoverse-V2"),
         0xD80 => Some("ARM Cortex-A520"),
         0xD81 => Some("ARM Cortex-A720"),
         0xD82 => Some("ARM Cortex-X4"),
         0xD84 => Some("ARM Neoverse-V3"),
         0xD85 => Some("ARM Cortex-X925"),
         0xD87 => Some("ARM Cortex-A725"),
         0xD8E => Some("ARM Neoverse-N3"),
         0xD8F => Some("ARM Cortex-A320"),
         _ => None,
      };
   }
   match (implementer, part) {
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
         continue;
      }
      if label
         .strip_prefix("cpu")
         .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|digit| digit.is_ascii_digit()))
      {
         cores.push(parse_cpu_ticks(fields)?);
      }
   }
   total.map(|ticks| (ticks, cores))
}

fn parse_cpu_ticks<'a>(mut fields: impl Iterator<Item = &'a str>) -> Option<RawCpuTicks> {
   let user = fields.next()?.parse::<u64>().ok()?;
   let nice = fields.next()?.parse::<u64>().ok()?;
   let system = fields.next()?.parse::<u64>().ok()?;
   let idle = fields.next()?.parse::<u64>().ok()?;
   let iowait = fields.next()?.parse::<u64>().ok()?;
   let irq = fields.next()?.parse::<u64>().ok()?;
   let softirq = fields.next()?.parse::<u64>().ok()?;
   let steal = fields.next()?.parse::<u64>().ok()?;
   Some(RawCpuTicks {
      user,
      nice,
      system,
      idle,
      iowait,
      irq,
      softirq,
      steal,
   })
}

#[must_use]
pub fn parse_proc_meminfo(text: &str) -> Option<RawMemSample> {
   let mut total_kb: Option<u64> = None;
   let mut available_kb: Option<u64> = None;
   let mut free_kb: Option<u64> = None;
   let mut buffers_kb: Option<u64> = None;
   let mut cached_kb: Option<u64> = None;
   let mut reclaimable_kb: Option<u64> = None;
   let mut swap_total_kb: Option<u64> = None;
   let mut swap_free_kb: Option<u64> = None;
   for line in text.lines() {
      let Some((key, rest)) = line.split_once(':') else {
         continue;
      };
      let Some(value) = rest.split_whitespace().next() else {
         continue;
      };
      let Ok(kib) = value.parse::<u64>() else {
         continue;
      };
      match key.trim() {
         "MemTotal" => total_kb = Some(kib),
         "MemAvailable" => available_kb = Some(kib),
         "MemFree" => free_kb = Some(kib),
         "Buffers" => buffers_kb = Some(kib),
         "Cached" => cached_kb = Some(kib),
         "SReclaimable" => reclaimable_kb = Some(kib),
         "SwapTotal" => swap_total_kb = Some(kib),
         "SwapFree" => swap_free_kb = Some(kib),
         _ => {},
      }
   }
   let total_bytes = total_kb?.checked_mul(1024)?;
   let combined_cached_kb = cached_kb
      .unwrap_or(0)
      .saturating_add(reclaimable_kb.unwrap_or(0));
   Some(RawMemSample::Linux {
      total_bytes,
      available_bytes: available_kb.unwrap_or(0).checked_mul(1024)?,
      free_bytes: free_kb.unwrap_or(0).checked_mul(1024)?,
      buffers_bytes: buffers_kb.unwrap_or(0).checked_mul(1024)?,
      cached_bytes: combined_cached_kb.checked_mul(1024)?,
      swap_total_bytes: swap_total_kb.unwrap_or(0).checked_mul(1024)?,
      swap_free_bytes: swap_free_kb.unwrap_or(0).checked_mul(1024)?,
   })
}

#[must_use]
pub fn parse_proc_loadavg(load_text: &str, uptime_text: Option<&str>) -> Option<RawLoadAvg> {
   let raw_line = load_text.lines().next()?;
   let cleaned = raw_line
      .trim()
      .trim_start_matches('{')
      .trim_end_matches('}');
   let mut fields = cleaned.split_whitespace();
   let one = parse_scaled_decimal(fields.next()?, 2)?;
   let five = parse_scaled_decimal(fields.next()?, 2)?;
   let fifteen = parse_scaled_decimal(fields.next()?, 2)?;
   let one_hundredths = u32::try_from(one).ok()?;
   let five_hundredths = u32::try_from(five).ok()?;
   let fifteen_hundredths = u32::try_from(fifteen).ok()?;
   let uptime_secs = uptime_text.and_then(|uptime| {
      uptime
         .split_whitespace()
         .next()
         .and_then(|value| value.split('.').next())
         .and_then(|value| value.parse::<u64>().ok())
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
   let mut devices = Vec::new();
   for line in text.lines() {
      let Some((raw_name, rest)) = line.split_once(':') else {
         continue;
      };
      let iface_name = raw_name.trim();
      if iface_name.is_empty() {
         continue;
      }
      let fields: Vec<&str> = rest.split_whitespace().collect();
      if fields.len() < 16 {
         continue;
      }
      let (Ok(rx_bytes), Ok(rx_packets), Ok(tx_bytes), Ok(tx_packets)) = (
         fields[0].parse::<u64>(),
         fields[1].parse::<u64>(),
         fields[8].parse::<u64>(),
         fields[9].parse::<u64>(),
      ) else {
         continue;
      };
      devices.push(RawNetDev {
         name: iface_name.to_owned(),
         rx_bytes,
         tx_bytes,
         rx_packets,
         tx_packets,
      });
   }
   devices
}

#[must_use]
pub fn parse_proc_diskstats(text: &str) -> Vec<RawDiskDev> {
   let mut devices = Vec::new();
   for line in text.lines() {
      let fields: Vec<&str> = line.split_whitespace().collect();
      if fields.len() < 14 {
         continue;
      }
      let (Ok(sectors_read), Ok(sectors_written), Ok(io_ms)) = (
         fields[5].parse::<u64>(),
         fields[9].parse::<u64>(),
         fields[12].parse::<u64>(),
      ) else {
         continue;
      };
      devices.push(RawDiskDev {
         name: fields[2].to_owned(),
         read_bytes: sectors_read.saturating_mul(512),
         write_bytes: sectors_written.saturating_mul(512),
         io_ms,
      });
   }
   devices
}

#[must_use]
pub fn parse_df_mounts(text: &str) -> Vec<RawMount> {
   let mut mounts = Vec::new();
   for (index, line) in text.lines().enumerate() {
      if index == 0 {
         continue;
      }
      let fields: Vec<&str> = line.split_whitespace().collect();
      if fields.len() < 6 {
         continue;
      }
      let (Ok(total_kb), Ok(used_kb), Ok(avail_kb)) = (
         fields[1].parse::<u64>(),
         fields[2].parse::<u64>(),
         fields[3].parse::<u64>(),
      ) else {
         continue;
      };
      let device = fields[0];
      let mount_point = fields[5..].join(" ");
      if mount_point != "/" && is_pseudo_mount(device, &mount_point) {
         continue;
      }
      mounts.push(RawMount {
         mount_point,
         device: device.to_owned(),
         total_bytes: total_kb.saturating_mul(1024),
         used_bytes: used_kb.saturating_mul(1024),
         avail_bytes: avail_kb.saturating_mul(1024),
      });
   }
   mounts
}

fn is_pseudo_mount(device: &str, mount_point: &str) -> bool {
   if matches!(
      device,
      "none"
         | "ramfs"
         | "tmpfs"
         | "devtmpfs"
         | "overlay"
         | "squashfs"
         | "proc"
         | "sysfs"
         | "devfs"
         | "efivarfs"
         | "nsfs"
         | "pstore"
         | "bpf"
         | "tracefs"
         | "securityfs"
         | "debugfs"
         | "configfs"
         | "mqueue"
         | "hugetlbfs"
         | "fusectl"
         | "portal"
         | "gvfsd-fuse"
   ) || device.starts_with("map ")
      || device.starts_with("cgroup")
   {
      return true;
   }
   mount_point.starts_with("/run/")
      || mount_point == "/run"
      || mount_point.starts_with("/dev")
      || mount_point.starts_with("/proc")
      || mount_point.starts_with("/sys")
      || mount_point.starts_with("/System/Volumes/")
}

#[must_use]
pub fn parse_ps_line(line: &str) -> Option<RawProc> {
   let fields: Vec<&str> = line.split_whitespace().collect();
   if fields.len() < 9 {
      return None;
   }
   let pid = fields[0].parse::<u32>().ok()?;
   let parent_pid = fields[1].parse::<u32>().ok()?;
   let user = fields[2].to_owned();
   // The nlwp column is a bare integer count; pcpu is always a decimal
   // float, so an all-digit field 4 means the nlwp layout is in use.
   let has_nlwp = fields.len() >= 10 && fields[4].chars().all(|digit| digit.is_ascii_digit());
   let (state, threads, pcpu_idx, rss_idx, vsz_idx, etime_idx, args_idx) = if has_nlwp {
      (
         fields[3].chars().next()?,
         fields[4].parse::<u32>().ok()?,
         5,
         6,
         7,
         8,
         9,
      )
   } else {
      (fields[3].chars().next()?, 1, 4, 5, 6, 7, 8)
   };
   let cpu_tenths = u32::try_from(parse_scaled_decimal(fields[pcpu_idx], 1)?).ok()?;
   let rss_bytes = fields[rss_idx].parse::<u64>().ok()?.saturating_mul(1024);
   let vsz_bytes = fields[vsz_idx].parse::<u64>().ok()?.saturating_mul(1024);
   let elapsed = fields[etime_idx].to_owned();
   let cmd = fields[args_idx..].join(" ");
   let first_token = cmd.split_whitespace().next().unwrap_or(&cmd);
   let comm = if first_token.starts_with('[') && first_token.ends_with(']') {
      first_token.to_owned()
   } else {
      first_token
         .rsplit('/')
         .next()
         .unwrap_or(first_token)
         .to_owned()
   };
   Some(RawProc {
      pid,
      ppid: parent_pid,
      user,
      state,
      threads,
      cpu_tenths,
      rss_bytes,
      vsz_bytes,
      elapsed,
      comm,
      cmd,
   })
}

fn parse_load_section(text: &str) -> Option<RawLoadAvg> {
   let mut load_line: Option<&str> = None;
   let mut uptime_line: Option<&str> = None;
   let mut boot_epoch: Option<u64> = None;
   let mut now_epoch: Option<u64> = None;
   for line in text.lines() {
      let trimmed = line.trim();
      if let Some(rest) = trimmed.strip_prefix("boot=") {
         let mut parts = rest.split_whitespace();
         boot_epoch = parts.next().and_then(|val| val.parse::<u64>().ok());
         if let Some(now) = parts.find_map(|part| part.strip_prefix("now=")) {
            now_epoch = now.parse::<u64>().ok();
         }
         continue;
      }
      if trimmed.starts_with('{') {
         load_line = Some(trimmed);
         continue;
      }
      if trimmed
         .chars()
         .next()
         .is_some_and(|first_char| first_char.is_ascii_digit())
      {
         if load_line.is_none() {
            load_line = Some(trimmed);
            continue;
         }
         if uptime_line.is_none() {
            uptime_line = Some(trimmed);
         }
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
   let mut sensors = Vec::new();
   for line in text.lines() {
      let fields: Vec<&str> = line.split('\t').collect();
      if fields.len() != 3 {
         continue;
      }
      let Ok(temp_milli) = fields[2].parse::<i32>() else {
         continue;
      };
      sensors.push(RawSensor {
         chip: fields[0].to_owned(),
         label: fields[1].to_owned(),
         temp_milli,
      });
   }
   sensors
}

fn parse_gpu_section(text: &str) -> Vec<RawGpu> {
   let mut gpus = Vec::new();
   for line in text.lines() {
      let fields: Vec<&str> = line.split('\t').collect();
      if fields.len() != 9 {
         continue;
      }
      let Ok(index) = fields[0].parse::<u32>() else {
         continue;
      };
      let vendor = match fields[1] {
         "amd" => GpuVendor::Amd,
         "nvidia" => GpuVendor::Nvidia,
         "intel" => GpuVendor::Intel,
         "apple" => GpuVendor::Apple,
         _ => GpuVendor::Other,
      };
      let power_state = if fields[2] == "suspended" {
         GpuPowerState::Suspended
      } else {
         GpuPowerState::Active
      };
      gpus.push(RawGpu {
         index,
         name: fields[3].to_owned(),
         vendor,
         power_state,
         busy_tenths: parse_gpu_opt(fields[4], |val| val.parse::<u16>().ok()),
         vram_used_bytes: parse_gpu_opt(fields[5], |val| val.parse::<u64>().ok()),
         vram_total_bytes: parse_gpu_opt(fields[6], |val| val.parse::<u64>().ok()),
         temp_milli: parse_gpu_opt(fields[7], |val| val.parse::<i32>().ok()),
         power_milliwatts: parse_gpu_opt(fields[8], |val| val.parse::<u32>().ok()),
      });
   }
   gpus.sort_by_key(|gpu| gpu.index);
   gpus
}

fn parse_gpu_opt<T>(text: &str, parse: impl FnOnce(&str) -> Option<T>) -> Option<T> {
   if text == "-" {
      return None;
   }
   parse(text)
}

fn parse_proc_section(text: &str) -> Vec<RawProc> {
   text.lines().filter_map(parse_ps_line).collect()
}

fn parse_darwin_cpu(text: &str) -> Option<RawCpuSample> {
   for line in text.lines() {
      let trimmed = line.trim();
      if let Some(rest) = trimmed.strip_prefix("CPU usage:") {
         let user = parse_cpu_usage_percent(rest, "user")?;
         let system = parse_cpu_usage_percent(rest, "sys")?;
         let idle = parse_cpu_usage_percent(rest, "idle")?;
         return Some(RawCpuSample::Darwin {
            user_tenths:   user,
            system_tenths: system,
            idle_tenths:   idle,
         });
      }
      // The iostat CPU fallback prints three bare percentages: user sys idle.
      let fields: Vec<&str> = trimmed.split_whitespace().collect();
      if fields.len() == 3
         && fields.iter().all(|field| {
            field
               .chars()
               .all(|digit| digit.is_ascii_digit() || digit == '.')
         })
      {
         let user = parse_scaled_decimal(fields[0], 1).and_then(|val| u16::try_from(val).ok())?;
         let system = parse_scaled_decimal(fields[1], 1).and_then(|val| u16::try_from(val).ok())?;
         let idle = parse_scaled_decimal(fields[2], 1).and_then(|val| u16::try_from(val).ok())?;
         return Some(RawCpuSample::Darwin {
            user_tenths:   user,
            system_tenths: system,
            idle_tenths:   idle,
         });
      }
   }
   None
}

fn parse_cpu_usage_percent(text: &str, label: &str) -> Option<u16> {
   let pattern = format!("% {label}");
   let pos = text.find(&pattern)?;
   let before = text.get(..pos)?;
   let number_start = before
      .rfind(|character: char| !character.is_ascii_digit() && character != '.')
      .map_or(0, |offset| offset + 1);
   let tenths = parse_scaled_decimal(before.get(number_start..)?, 1)?;
   u16::try_from(tenths).ok()
}

fn parse_darwin_mem(text: &str, page_size: u64, mem_total: u64) -> RawMemSample {
   let resolved_page_size = if page_size == 0 { 4096 } else { page_size };
   let mut free_pages: Option<u64> = None;
   let mut active_pages: Option<u64> = None;
   let mut inactive_pages: Option<u64> = None;
   let mut speculative_pages: Option<u64> = None;
   let mut wired_pages: Option<u64> = None;
   let mut compressed_pages: Option<u64> = None;
   let mut swap_total_bytes: Option<u64> = None;
   let mut swap_used_bytes: Option<u64> = None;
   for line in text.lines() {
      let trimmed = line.trim();
      if let Some(rest) = trimmed.strip_prefix("Pages free:") {
         free_pages = parse_vm_stat_pages(rest);
         continue;
      }
      if let Some(rest) = trimmed.strip_prefix("Pages active:") {
         active_pages = parse_vm_stat_pages(rest);
         continue;
      }
      if let Some(rest) = trimmed.strip_prefix("Pages inactive:") {
         inactive_pages = parse_vm_stat_pages(rest);
         continue;
      }
      if let Some(rest) = trimmed.strip_prefix("Pages speculative:") {
         speculative_pages = parse_vm_stat_pages(rest);
         continue;
      }
      if let Some(rest) = trimmed.strip_prefix("Pages wired down:") {
         wired_pages = parse_vm_stat_pages(rest);
         continue;
      }
      if let Some(rest) = trimmed.strip_prefix("Pages occupied by compressor:") {
         compressed_pages = parse_vm_stat_pages(rest);
         continue;
      }
      if trimmed.starts_with("total = ")
         && let Some((total, used)) = parse_swapusage(trimmed)
      {
         swap_total_bytes = Some(total);
         swap_used_bytes = Some(used);
      }
   }
   RawMemSample::Darwin {
      total_bytes:       mem_total,
      page_size:         resolved_page_size,
      active_pages:      active_pages.unwrap_or(0),
      wired_pages:       wired_pages.unwrap_or(0),
      compressed_pages:  compressed_pages.unwrap_or(0),
      inactive_pages:    inactive_pages.unwrap_or(0),
      speculative_pages: speculative_pages.unwrap_or(0),
      free_pages:        free_pages.unwrap_or(0),
      swap_total_bytes:  swap_total_bytes.unwrap_or(0),
      swap_used_bytes:   swap_used_bytes.unwrap_or(0),
   }
}

fn parse_vm_stat_pages(text: &str) -> Option<u64> {
   text.trim().trim_end_matches('.').parse::<u64>().ok()
}

fn parse_swapusage(text: &str) -> Option<(u64, u64)> {
   let total = extract_swap_value(text, "total")?;
   let used = extract_swap_value(text, "used").unwrap_or(0);
   Some((total, used))
}

fn extract_swap_value(text: &str, key: &str) -> Option<u64> {
   let pattern = format!("{key} = ");
   let pos = text.find(&pattern)?;
   let after = text.get(pos + pattern.len()..)?;
   let end = after.find([' ', '\t']).unwrap_or(after.len());
   let value_str = after.get(..end)?;
   let split_at = value_str
      .find(|character: char| !character.is_ascii_digit() && character != '.')
      .unwrap_or(value_str.len());
   let (number_part, unit) = value_str.split_at(split_at);
   let scaled = parse_scaled_decimal(number_part, 2)?;
   // vm.swapusage uses binary suffixes: K=1024, M=1024^2, G=1024^3.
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

fn parse_darwin_net(text: &str) -> Vec<RawNetDev> {
   let mut devices = Vec::new();
   for line in text.lines() {
      let fields: Vec<&str> = line.split_whitespace().collect();
      if fields.len() < 10 || !fields[2].starts_with("<Link#") {
         continue;
      }
      let has_mac = fields.len() >= 11 && fields[3].contains(':');
      let (rx_pkts_idx, rx_bytes_idx, tx_pkts_idx, tx_bytes_idx) =
         if has_mac { (4, 6, 7, 9) } else { (3, 5, 6, 8) };
      let (Ok(rx_packets), Ok(rx_bytes), Ok(tx_packets), Ok(tx_bytes)) = (
         fields[rx_pkts_idx].parse::<u64>(),
         fields[rx_bytes_idx].parse::<u64>(),
         fields[tx_pkts_idx].parse::<u64>(),
         fields[tx_bytes_idx].parse::<u64>(),
      ) else {
         continue;
      };
      devices.push(RawNetDev {
         name: fields[0].to_owned(),
         rx_bytes,
         tx_bytes,
         rx_packets,
         tx_packets,
      });
   }
   devices
}

fn parse_darwin_disk(text: &str) -> Vec<RawDiskDev> {
   // iostat -Id prints disk names as a header, then rows of KB/t, xfrs, MB
   // triples. Only the MB total is available; read/write split is not.
   let mut disk_names: Vec<String> = Vec::new();
   let mut devices = Vec::new();
   for line in text.lines() {
      let fields: Vec<&str> = line.split_whitespace().collect();
      if fields.is_empty() {
         continue;
      }
      if fields.iter().all(|field| field.starts_with("disk")) {
         disk_names = fields.iter().copied().map(str::to_owned).collect();
         continue;
      }
      if disk_names.is_empty() || fields.len() != disk_names.len() * 3 {
         continue;
      }
      for (index, name) in disk_names.iter().enumerate() {
         let mb_str = fields[index * 3 + 2];
         let Some(mb_hundredths) = parse_scaled_decimal(mb_str, 2) else {
            continue;
         };
         let total_bytes = mb_hundredths
            .checked_mul(1024 * 1024)
            .and_then(|val| val.checked_div(100));
         if let Some(bytes) = total_bytes {
            devices.push(RawDiskDev {
               name:        name.clone(),
               read_bytes:  bytes,
               write_bytes: 0,
               io_ms:       0,
            });
         }
      }
      disk_names.clear();
   }
   devices
}
