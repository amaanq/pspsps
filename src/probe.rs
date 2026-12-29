#[cfg(not(target_os = "linux"))]
use std::time::{
   SystemTime,
   UNIX_EPOCH,
};
use std::{
   collections::HashMap,
   env::consts,
   process::Command,
   time::Instant,
};
#[cfg(target_os = "linux")]
use std::{
   fs::{
      read_dir,
      read_link,
      read_to_string,
   },
   path::Path,
};

#[cfg(not(target_os = "linux"))]
use crate::parser::{
   parse_darwin_cpu,
   parse_darwin_disk,
   parse_darwin_mem,
   parse_darwin_net,
   parse_load_section,
};
use crate::{
   error::{
      Error,
      Result,
   },
   parser::{
      DiskMeta,
      parse_df_mounts,
      parse_ps_line,
   },
   types::{
      HostInfo,
      MIN_INTERVAL_MS,
      OsKind,
      RawFrame,
      RawGpu,
      RawMount,
      RawProc,
      RawSensor,
   },
};
#[cfg(target_os = "linux")]
use crate::{
   parser::{
      apply_disk_labels,
      clean_disk_label,
      lookup_pci_device_name,
      merge_disk_meta,
      parent_block_name,
      parse_cpu_name,
      parse_proc_diskstats,
      parse_proc_loadavg,
      parse_proc_meminfo,
      parse_proc_net_dev,
      parse_proc_stat,
      strip_hex_prefix,
   },
   types::{
      GpuPowerState,
      GpuVendor,
      RawCpuSample,
   },
};

#[derive(Default)]
pub struct LocalProbeCache {
   disk_labels: HashMap<String, DiskMeta>,
   mounts:      Vec<RawMount>,
   sensors:     Vec<RawSensor>,
   gpus:        Vec<RawGpu>,
   procs:       Vec<RawProc>,
}

const fn should_refresh(seq: u64, interval_ms: u64, period_ms: u64) -> bool {
   let every = period_ms.div_ceil(if interval_ms == 0 {
      MIN_INTERVAL_MS
   } else {
      interval_ms
   });
   let step = if every == 0 { 1 } else { every };
   seq <= 1 || seq.is_multiple_of(step)
}

#[must_use]
pub fn bootstrap_script(interval_ms: u64) -> String {
   let clamped = interval_ms.max(MIN_INTERVAL_MS);
   let sleep_command = format_sleep_command(clamped);
   let proc_every = 500_u64.div_ceil(clamped).max(1);
   let med_every = 1000_u64.div_ceil(clamped).max(1);
   let slow_every = 2000_u64.div_ceil(clamped).max(1);
   let label_every = 60_000_u64.div_ceil(clamped).max(1);
   SCRIPT_TEMPLATE
      .replace("@SWARM_SLEEP@", &sleep_command)
      .replace("@SWARM_PROC_EVERY@", &proc_every.to_string())
      .replace("@SWARM_MED_EVERY@", &med_every.to_string())
      .replace("@SWARM_SLOW_EVERY@", &slow_every.to_string())
      .replace("@SWARM_LABEL_EVERY@", &label_every.to_string())
}

#[must_use]
pub fn cwd_probe_command(os_kind: OsKind, pid: u32) -> String {
   match os_kind {
      OsKind::Linux => format!("readlink /proc/{pid}/cwd 2>/dev/null"),
      OsKind::Darwin => {
         format!("lsof -a -d cwd -Fn -p {pid} 2>/dev/null | sed -n 's/^n//p' | head -n 1")
      },
   }
}

#[cfg(target_os = "linux")]
pub fn collect_local_hello() -> Result<HostInfo> {
   let meminfo = read_required("/proc/meminfo", "read /proc/meminfo")?;
   let mem_total_bytes = meminfo
      .lines()
      .find_map(|line| line.strip_prefix("MemTotal:"))
      .and_then(|rest| rest.split_whitespace().next())
      .and_then(|val| val.parse::<u64>().ok())
      .map_or(0, |kib| kib.saturating_mul(1024));
   let proc_stat = read_required("/proc/stat", "read /proc/stat")?;
   let boot_time_epoch = proc_stat
      .lines()
      .find_map(|line| line.strip_prefix("btime "))
      .and_then(|value| value.trim().parse::<u64>().ok());
   let cpuinfo = read_to_string("/proc/cpuinfo").unwrap_or_default();
   let cpu_model = parse_cpu_name(&cpuinfo, consts::ARCH);
   let cpu_cores = cpuinfo
      .lines()
      .filter(|line| line.starts_with("processor"))
      .count()
      .max(1);
   let hostname = command_output("hostname", &[])
      .and_then(|text| non_empty_trimmed(&text))
      .unwrap_or_else(|| String::from("localhost"));
   let page_size = command_output("getconf", &["PAGESIZE"])
      .and_then(|text| text.trim().parse::<u64>().ok())
      .unwrap_or(4096);
   Ok(HostInfo {
      os: OsKind::Linux,
      arch: consts::ARCH.to_owned(),
      hostname,
      cpu_model,
      cpu_cores,
      mem_total_bytes,
      page_size,
      boot_time_epoch,
   })
}

#[cfg(not(target_os = "linux"))]
pub fn collect_local_hello() -> Result<HostInfo> {
   let hostname_output = Command::new("hostname").output().map_err(|cause| {
      Error::Io {
         action: "run hostname",
         cause,
      }
   })?;
   let hostname = if hostname_output.status.success() {
      String::from_utf8(hostname_output.stdout)
         .ok()
         .and_then(|text| non_empty_trimmed(&text))
         .unwrap_or_else(|| String::from("localhost"))
   } else {
      String::from("localhost")
   };
   let cpu_model = command_output("sysctl", &["-n", "machdep.cpu.brand_string"])
      .or_else(|| command_output("sysctl", &["-n", "hw.model"]))
      .and_then(|text| non_empty_trimmed(&text))
      .unwrap_or_else(|| consts::ARCH.to_owned());
   let cpu_cores = command_output("sysctl", &["-n", "hw.ncpu"])
      .and_then(|text| text.trim().parse::<usize>().ok())
      .unwrap_or(1)
      .max(1);
   let mem_total_bytes = command_output("sysctl", &["-n", "hw.memsize"])
      .and_then(|text| text.trim().parse::<u64>().ok())
      .unwrap_or(0);
   let page_size = command_output("sysctl", &["-n", "hw.pagesize"])
      .and_then(|text| text.trim().parse::<u64>().ok())
      .unwrap_or(16384);
   let boot_time_epoch = darwin_boot_time_epoch();
   Ok(HostInfo {
      os: OsKind::Darwin,
      arch: consts::ARCH.to_owned(),
      hostname,
      cpu_model,
      cpu_cores,
      mem_total_bytes,
      page_size,
      boot_time_epoch,
   })
}

#[cfg(not(target_os = "linux"))]
fn darwin_boot_time_epoch() -> Option<u64> {
   let text = command_output("sysctl", &["-n", "kern.boottime"])?;
   let after = text.split("sec = ").nth(1)?;
   let digits: String = after
      .chars()
      .take_while(|character| character.is_ascii_digit())
      .collect();
   digits.parse::<u64>().ok()
}

#[cfg(target_os = "linux")]
pub fn collect_local_frame(
   seq: u64,
   interval_ms: u64,
   cache: &mut LocalProbeCache,
) -> Result<RawFrame> {
   let proc_stat = read_required("/proc/stat", "read /proc/stat")?;
   let cpu = parse_proc_stat(&proc_stat).map(|(total, cores)| RawCpuSample::Linux { total, cores });
   let cpu_freq_khz = collect_linux_cpu_freq_khz();
   let mem = read_to_string("/proc/meminfo")
      .ok()
      .and_then(|text| parse_proc_meminfo(&text));
   let load = read_to_string("/proc/loadavg").ok().and_then(|load_text| {
      let uptime_text = read_to_string("/proc/uptime").ok();
      parse_proc_loadavg(&load_text, uptime_text.as_deref())
   });
   let net = read_to_string("/proc/net/dev")
      .ok()
      .map_or_else(Vec::new, |text| parse_proc_net_dev(&text));
   let mut disks = read_to_string("/proc/diskstats")
      .ok()
      .map_or_else(Vec::new, |text| parse_proc_diskstats(&text));
   if should_refresh(seq, interval_ms, 60_000) || cache.disk_labels.is_empty() {
      cache.disk_labels = collect_linux_disk_labels();
   }
   apply_disk_labels(&mut disks, &cache.disk_labels);
   if should_refresh(seq, interval_ms, 2000) {
      cache.mounts =
         command_output("df", &["-kP"]).map_or_else(Vec::new, |text| parse_df_mounts(&text));
   }
   if should_refresh(seq, interval_ms, 1000) {
      cache.sensors = collect_linux_sensors();
      cache.gpus = collect_linux_gpus();
   }
   if should_refresh(seq, interval_ms, 500) {
      cache.procs = collect_linux_procs();
   }
   Ok(RawFrame {
      seq,
      received_at: Instant::now(),
      cpu,
      cpu_freq_khz,
      mem,
      load,
      net,
      disks,
      mounts: cache.mounts.clone(),
      sensors: cache.sensors.clone(),
      gpus: cache.gpus.clone(),
      procs: cache.procs.clone(),
   })
}

#[cfg(not(target_os = "linux"))]
pub fn collect_local_frame(
   seq: u64,
   interval_ms: u64,
   cache: &mut LocalProbeCache,
) -> Result<RawFrame> {
   let cpu = command_output("top", &["-l", "1", "-n", "0", "-s", "0"])
      .and_then(|text| parse_darwin_cpu(&text));
   let mem_total = command_output("sysctl", &["-n", "hw.memsize"])
      .and_then(|text| text.trim().parse::<u64>().ok())
      .unwrap_or(0);
   let page_size = command_output("sysctl", &["-n", "hw.pagesize"])
      .and_then(|text| text.trim().parse::<u64>().ok())
      .unwrap_or(16384);
   let mem = command_output("vm_stat", &[]).map(|mut vm_text| {
      if let Some(swap_text) = command_output("sysctl", &["-n", "vm.swapusage"]) {
         vm_text.push('\n');
         vm_text.push_str(&swap_text);
      }
      parse_darwin_mem(&vm_text, page_size, mem_total)
   });
   let load = command_output("sysctl", &["-n", "vm.loadavg"]).and_then(|mut load_text| {
      if let Some(boot) = darwin_boot_time_epoch()
         && let Ok(now) = SystemTime::now().duration_since(UNIX_EPOCH)
      {
         load_text.push_str(&format!("\nboot={boot} now={}\n", now.as_secs()));
      }
      parse_load_section(&load_text)
   });
   let net =
      command_output("netstat", &["-ibn"]).map_or_else(Vec::new, |text| parse_darwin_net(&text));
   let disks =
      command_output("iostat", &["-Id"]).map_or_else(Vec::new, |text| parse_darwin_disk(&text));
   if should_refresh(seq, interval_ms, 2000) {
      cache.mounts =
         command_output("df", &["-kP"]).map_or_else(Vec::new, |text| parse_df_mounts(&text));
   }
   if should_refresh(seq, interval_ms, 500) {
      cache.procs = command_output_lossy("ps", &[
         "-axo",
         "pid=,ppid=,user=,state=,pcpu=,rss=,vsz=,etime=,args=",
      ])
      .map_or_else(Vec::new, |text| {
         text.lines().filter_map(parse_ps_line).collect()
      });
   }
   let cpu_freq_khz = command_output("sysctl", &["-n", "hw.cpufrequency"])
      .and_then(|text| text.trim().parse::<u64>().ok())
      .and_then(|hz| hz.checked_div(1000))
      .filter(|khz| *khz > 0);
   Ok(RawFrame {
      seq,
      received_at: Instant::now(),
      cpu,
      cpu_freq_khz,
      mem,
      load,
      net,
      disks,
      mounts: cache.mounts.clone(),
      sensors: Vec::new(),
      gpus: Vec::new(),
      procs: cache.procs.clone(),
   })
}

#[cfg(target_os = "linux")]
#[must_use]
pub fn collect_local_proc_cwd(pid: u32) -> Option<String> {
   let path = read_link(format!("/proc/{pid}/cwd")).ok()?;
   path.into_os_string().into_string().ok()
}

#[cfg(not(target_os = "linux"))]
#[must_use]
pub fn collect_local_proc_cwd(pid: u32) -> Option<String> {
   let pid_text = pid.to_string();
   let output = Command::new("lsof")
      .args(["-a", "-d", "cwd", "-Fn", "-p", pid_text.as_str()])
      .output()
      .ok()?;
   if !output.status.success() {
      return None;
   }
   let text = String::from_utf8(output.stdout).ok()?;
   text
      .lines()
      .find_map(|line| line.strip_prefix('n'))
      .filter(|path| !path.is_empty())
      .map(String::from)
}

fn format_sleep_command(interval_ms: u64) -> String {
   let clamped_ms = interval_ms.max(MIN_INTERVAL_MS);
   let whole_seconds = clamped_ms.div_euclid(1000);
   let fractional_ms = clamped_ms.rem_euclid(1000);
   let fallback = whole_seconds.max(1);
   format!("sleep {whole_seconds}.{fractional_ms:03} 2>/dev/null || sleep {fallback}")
}

#[cfg(target_os = "linux")]
fn read_required(path: &str, action: &'static str) -> Result<String> {
   read_to_string(path).map_err(|cause| Error::Io { action, cause })
}

fn command_output(program: &str, args: &[&str]) -> Option<String> {
   let output = Command::new(program)
      .args(args.iter().copied())
      .output()
      .ok()?;
   if !output.status.success() {
      return None;
   }
   String::from_utf8(output.stdout).ok()
}

fn command_output_lossy(program: &str, args: &[&str]) -> Option<String> {
   let output = Command::new(program)
      .args(args.iter().copied())
      .output()
      .ok()?;
   if !output.status.success() {
      return None;
   }
   Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn non_empty_trimmed(text: &str) -> Option<String> {
   let trimmed = text.trim();
   if trimmed.is_empty() {
      None
   } else {
      Some(trimmed.to_owned())
   }
}

#[cfg(target_os = "linux")]
fn read_optional_u64(path: &Path) -> Option<u64> {
   let text = read_to_string(path).ok()?;
   text.trim().parse::<u64>().ok()
}

#[cfg(target_os = "linux")]
fn read_non_empty(path: &Path) -> Option<String> {
   let text = read_to_string(path).ok()?;
   non_empty_trimmed(&text)
}

#[cfg(target_os = "linux")]
fn read_gpu_hwmon_value(card_path: &Path, file_name: &str) -> Option<String> {
   let hwmon_root = card_path.join("device/hwmon");
   if let Ok(text) = read_to_string(hwmon_root.join(file_name)) {
      return Some(text);
   }
   let entries = read_dir(&hwmon_root).ok()?;
   for entry in entries.flatten() {
      let path = entry.path();
      if !path.is_dir() {
         continue;
      }
      if let Ok(text) = read_to_string(path.join(file_name)) {
         return Some(text);
      }
   }
   None
}

#[cfg(target_os = "linux")]
fn parse_u64_scaled(text: &str, scale: u64) -> Option<u64> {
   let value = text.trim().parse::<u64>().ok()?;
   value.checked_mul(scale)
}

#[cfg(target_os = "linux")]
fn collect_linux_sensors() -> Vec<RawSensor> {
   let mut sensors = Vec::new();
   if let Ok(entries) = read_dir("/sys/class/hwmon") {
      for hw_path in entries
         .flatten()
         .map(|entry| entry.path())
         .filter(|path| path.is_dir())
      {
         if read_to_string(hw_path.join("device/power/runtime_status"))
            .is_ok_and(|status| status.trim() == "suspended")
         {
            continue;
         }
         let chip = read_non_empty(&hw_path.join("name")).unwrap_or_else(|| String::from("hwmon"));
         let Ok(inputs) = read_dir(&hw_path) else {
            continue;
         };
         for input in inputs.flatten() {
            let raw_name = input.file_name();
            let Some(stem) = raw_name
               .to_str()
               .and_then(|name| name.strip_suffix("_input"))
               .filter(|name| name.starts_with("temp"))
            else {
               continue;
            };
            let Some(temp_milli) = read_to_string(input.path())
               .ok()
               .and_then(|text| text.trim().parse::<i32>().ok())
            else {
               continue;
            };
            let label = read_non_empty(&hw_path.join(format!("{stem}_label")))
               .unwrap_or_else(|| stem.to_owned());
            sensors.push(RawSensor {
               chip: chip.clone(),
               label,
               temp_milli,
            });
         }
      }
   }
   if sensors.is_empty()
      && let Ok(entries) = read_dir("/sys/class/thermal")
   {
      for entry in entries.flatten() {
         let zone_path = entry.path();
         let Some(temp_milli) = read_to_string(zone_path.join("temp"))
            .ok()
            .and_then(|text| text.trim().parse::<i32>().ok())
         else {
            continue;
         };
         let raw_name = entry.file_name();
         let Some(file_name) = raw_name.to_str() else {
            continue;
         };
         sensors.push(RawSensor {
            chip: read_non_empty(&zone_path.join("type"))
               .unwrap_or_else(|| String::from("thermal")),
            label: file_name
               .strip_prefix("thermal_")
               .unwrap_or(file_name)
               .to_owned(),
            temp_milli,
         });
      }
   }
   sensors
}

#[cfg(target_os = "linux")]
fn collect_linux_gpus() -> Vec<RawGpu> {
   let mut gpus = Vec::new();
   let have_nvidia_smi = command_output("nvidia-smi", &["--version"]).is_some();
   if let Ok(entries) = read_dir("/sys/class/drm") {
      for entry in entries.flatten() {
         let card_path = entry.path();
         let raw_name = entry.file_name();
         let Some(card_name) = raw_name.to_str() else {
            continue;
         };
         let Some(index) = card_name
            .strip_prefix("card")
            .filter(|rest| !rest.contains('-'))
            .and_then(|rest| rest.parse::<u32>().ok())
         else {
            continue;
         };
         let vendor = GpuVendor::from_pci_hex(
            &read_to_string(card_path.join("device/vendor")).unwrap_or_default(),
         );
         if (vendor == GpuVendor::Other && !card_path.join("device/gpu_busy_percent").is_file())
            || (vendor == GpuVendor::Nvidia && have_nvidia_smi)
         {
            continue;
         }
         let suspended = read_to_string(card_path.join("device/power/runtime_status"))
            .is_ok_and(|status| status.trim() == "suspended");
         gpus.push(if suspended {
            RawGpu {
               index,
               name: card_name.to_owned(),
               vendor,
               power_state: GpuPowerState::Suspended,
               busy_tenths: None,
               vram_used_bytes: None,
               vram_total_bytes: None,
               temp_milli: None,
               power_milliwatts: None,
            }
         } else {
            read_active_gpu(&card_path, card_name.to_owned(), index, vendor)
         });
      }
   }
   if have_nvidia_smi
      && let Some(text) = command_output("nvidia-smi", &[
         "--query-gpu=index,name,utilization.gpu,memory.used,memory.total,temperature.gpu,power.\
          draw",
         "--format=csv,noheader,nounits",
      ])
   {
      gpus.extend(text.lines().filter_map(parse_nvidia_line));
   }
   gpus.sort_by_key(|gpu| gpu.index);
   gpus
}

#[cfg(target_os = "linux")]
fn read_active_gpu(card_path: &Path, card_name: String, index: u32, vendor: GpuVendor) -> RawGpu {
   let name = read_non_empty(&card_path.join("device/product_name"))
      .or_else(|| read_non_empty(&card_path.join("device/marketing_name")))
      .or_else(|| {
         let vendor_id = read_non_empty(&card_path.join("device/vendor"))?;
         let device_id = read_non_empty(&card_path.join("device/device"))?;
         lookup_pci_device_name(&vendor_id, &device_id).or_else(|| {
            let short = strip_hex_prefix(&device_id);
            (!short.is_empty()).then(|| format!("{vendor} {short}"))
         })
      })
      .unwrap_or(card_name);
   RawGpu {
      index,
      name,
      vendor,
      power_state: GpuPowerState::Active,
      busy_tenths: read_optional_u64(&card_path.join("device/gpu_busy_percent"))
         .and_then(|val| val.checked_mul(10))
         .and_then(|val| u16::try_from(val).ok()),
      vram_used_bytes: read_optional_u64(&card_path.join("device/mem_info_vram_used")),
      vram_total_bytes: read_optional_u64(&card_path.join("device/mem_info_vram_total")),
      temp_milli: read_gpu_hwmon_value(card_path, "temp1_input")
         .and_then(|text| text.trim().parse::<i32>().ok()),
      power_milliwatts: read_gpu_hwmon_value(card_path, "power1_average")
         .or_else(|| read_gpu_hwmon_value(card_path, "power1_input"))
         .and_then(|text| text.trim().parse::<u64>().ok())
         .and_then(|val| val.checked_div(1000))
         .and_then(|val| u32::try_from(val).ok()),
   }
}

#[cfg(target_os = "linux")]
fn parse_nvidia_line(line: &str) -> Option<RawGpu> {
   let fields: Vec<&str> = line.split(',').map(str::trim).collect();
   if fields.len() != 7 {
      return None;
   }
   Some(RawGpu {
      index:            fields[0].parse().ok()?,
      name:             fields[1].to_owned(),
      vendor:           GpuVendor::Nvidia,
      power_state:      GpuPowerState::Active,
      busy_tenths:      parse_u64_scaled(fields[2], 10).and_then(|val| u16::try_from(val).ok()),
      vram_used_bytes:  parse_u64_scaled(fields[3], 1024 * 1024),
      vram_total_bytes: parse_u64_scaled(fields[4], 1024 * 1024),
      temp_milli:       fields[5]
         .parse::<i32>()
         .ok()
         .and_then(|val| val.checked_mul(1000)),
      power_milliwatts: parse_u64_scaled(fields[6], 1000).and_then(|val| u32::try_from(val).ok()),
   })
}

#[cfg(target_os = "linux")]
fn collect_linux_cpu_freq_khz() -> Option<u64> {
   let mut sum = 0_u128;
   let mut count = 0_u128;
   if let Ok(entries) = read_dir("/sys/devices/system/cpu/cpufreq") {
      for entry in entries.flatten() {
         if let Some(khz) = read_optional_u64(&entry.path().join("scaling_cur_freq"))
            && khz > 0
         {
            sum += u128::from(khz);
            count += 1;
         }
      }
   }
   if let Some(avg) = sum.checked_div(count) {
      return u64::try_from(avg).ok();
   }
   let cpuinfo = read_to_string("/proc/cpuinfo").ok()?;
   for line in cpuinfo.lines() {
      let Some((key, value)) = line.split_once(':') else {
         continue;
      };
      if key.trim() == "cpu MHz"
         && let Some(khz) = parse_u64_scaled(value.trim(), 1000)
         && khz > 0
      {
         sum += u128::from(khz);
         count += 1;
      }
   }
   u64::try_from(sum.checked_div(count)?).ok()
}

#[cfg(target_os = "linux")]
fn collect_linux_disk_labels() -> HashMap<String, DiskMeta> {
   let mut meta: HashMap<String, DiskMeta> = HashMap::new();
   if let Ok(fs_entries) = read_dir("/sys/fs/bcachefs") {
      for dev in fs_entries
         .flatten()
         .filter_map(|entry| read_dir(entry.path()).ok())
         .flatten()
         .flatten()
      {
         let path = dev.path();
         if dev
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with("dev-"))
            && let Some(label) = read_non_empty(&path.join("label"))
            && let Ok(target) = read_link(path.join("block"))
            && let Some(block_name) = target.file_name().and_then(|part| part.to_str())
         {
            insert_disk_meta(&mut meta, block_name, Some(&label), None);
         }
      }
   }
   if let Ok(entries) = read_dir("/sys/block") {
      for entry in entries.flatten() {
         let os_name = entry.file_name();
         let Some(dev_name) = os_name.to_str() else {
            continue;
         };
         let path = entry.path();
         let label = read_non_empty(&path.join("dm/name"))
            .or_else(|| read_non_empty(&path.join("bcache/label")));
         let model = read_non_empty(&path.join("device/model"));
         insert_disk_meta(&mut meta, dev_name, label.as_deref(), model.as_deref());
      }
   }
   meta
}

#[cfg(target_os = "linux")]
fn insert_disk_meta(
   meta: &mut HashMap<String, DiskMeta>,
   dev_name: &str,
   raw_label: Option<&str>,
   raw_model: Option<&str>,
) {
   let label = raw_label
      .map(clean_disk_label)
      .filter(|val| !val.is_empty());
   let model = raw_model
      .map(clean_disk_label)
      .filter(|val| !val.is_empty());
   if dev_name.is_empty() || (label.is_none() && model.is_none()) {
      return;
   }
   merge_disk_meta(meta, dev_name, label.as_deref(), model.as_deref());
   if let Some(parent) = parent_block_name(dev_name) {
      merge_disk_meta(meta, parent, label.as_deref(), model.as_deref());
   }
}

#[cfg(target_os = "linux")]
fn collect_linux_procs() -> Vec<RawProc> {
   const PS_FORMAT: &str = "pid=,ppid=,user:16=,stat=,nlwp=,pcpu=,rss=,vsz=,etime=,args=";
   const PS_FORMAT_FALLBACK: &str = "pid=,ppid=,user:16=,stat=,pcpu=,rss=,vsz=,etime=,args=";
   let output = command_output_lossy("ps", &["-eo", PS_FORMAT])
      .or_else(|| command_output_lossy("ps", &["-eo", PS_FORMAT_FALLBACK]));
   output.map_or_else(Vec::new, |text| {
      text.lines().filter_map(parse_ps_line).collect()
   })
}

const SCRIPT_TEMPLATE: &str = r#"OS=$(uname -s)
PROC_EVERY=@SWARM_PROC_EVERY@
MED_EVERY=@SWARM_MED_EVERY@
SLOW_EVERY=@SWARM_SLOW_EVERY@
LABEL_EVERY=@SWARM_LABEL_EVERY@
if [ "$OS" = "Darwin" ]; then
   BOOT_SEC=$(sysctl -n kern.boottime 2>/dev/null | sed -n 's/.*{ sec = \([0-9]*\).*/\1/p')
   [ -n "$BOOT_SEC" ] || BOOT_SEC=0
   echo "@HELLO os=darwin arch=$(uname -m) host=$(hostname -s 2>/dev/null || hostname) cpus=$(sysctl -n hw.ncpu 2>/dev/null || echo 1) mem_total=$(sysctl -n hw.memsize 2>/dev/null || echo 0) page_size=$(sysctl -n hw.pagesize 2>/dev/null || echo 16384) boot=$BOOT_SEC"
   echo "@CPUINFO"
   printf 'model name : %s\n' "$(sysctl -n machdep.cpu.brand_string 2>/dev/null || sysctl -n hw.model 2>/dev/null || echo Apple)"
   echo "@END_HELLO"
   SEQ=0
   while :; do
      SEQ=$((SEQ + 1))
      echo "@FRAME $SEQ"
      echo "@DARWIN_CPU"
      top -l 1 -n 0 -s 0 2>/dev/null | grep -m1 '^CPU usage:' || iostat -c 2 -w 1 2>/dev/null | tail -n 1
      echo "@CPUFREQ"
      sysctl -n hw.cpufrequency 2>/dev/null
      echo "@DARWIN_MEM"
      vm_stat 2>/dev/null; sysctl -n vm.swapusage 2>/dev/null
      echo "@LOAD"
      sysctl -n vm.loadavg 2>/dev/null; echo "boot=$BOOT_SEC now=$(date +%s)"
      echo "@DARWIN_NET"
      netstat -ibn 2>/dev/null
      echo "@DARWIN_DISK"
      iostat -Id 2>/dev/null
      if [ "$SEQ" -eq 1 ] || [ $((SEQ % SLOW_EVERY)) -eq 0 ]; then
         echo "@MOUNTS"
         df -kP 2>/dev/null
      fi
      if [ "$SEQ" -eq 1 ] || [ $((SEQ % PROC_EVERY)) -eq 0 ]; then
         echo "@PROC_DARWIN"
         ps -axo pid=,ppid=,user=,state=,pcpu=,rss=,vsz=,etime=,args= 2>/dev/null
      fi
      echo "@END $SEQ"
      @SWARM_SLEEP@
   done
else
   echo "@HELLO os=linux arch=$(uname -m) host=$(hostname 2>/dev/null || cat /proc/sys/kernel/hostname 2>/dev/null) cpus=$(nproc 2>/dev/null || grep -c ^processor /proc/cpuinfo 2>/dev/null || echo 1) mem_total=$(awk '/^MemTotal:/{print $2*1024; exit}' /proc/meminfo 2>/dev/null || echo 0) page_size=$(getconf PAGESIZE 2>/dev/null || echo 4096) boot=$(awk '/^btime /{print $2; exit}' /proc/stat 2>/dev/null || echo 0)"
   echo "@CPUINFO"
   cat /proc/cpuinfo 2>/dev/null
   echo "@END_HELLO"
   have_nvidia_smi=0
   command -v nvidia-smi >/dev/null 2>&1 && have_nvidia_smi=1
   SEQ=0
   while :; do
      SEQ=$((SEQ + 1))
      echo "@FRAME $SEQ"
      echo "@STAT"
      cat /proc/stat 2>/dev/null
      echo "@CPUFREQ"
      freq_found=0
      for freq_file in /sys/devices/system/cpu/cpufreq/policy*/scaling_cur_freq; do
         [ -r "$freq_file" ] || continue
         if read -r freq_val < "$freq_file" 2>/dev/null && [ -n "$freq_val" ]; then
            printf '%s\n' "$freq_val"; freq_found=1
         fi
      done
      [ "$freq_found" -eq 0 ] && awk -F: '/^cpu MHz/{s+=$2;n++} END{if(n) printf "%.0f\n", (s/n)*1000}' /proc/cpuinfo 2>/dev/null
      echo "@MEM"
      cat /proc/meminfo 2>/dev/null
      echo "@LOAD"
      cat /proc/loadavg 2>/dev/null; cat /proc/uptime 2>/dev/null
      echo "@NET"
      cat /proc/net/dev 2>/dev/null
      echo "@DISK"
      cat /proc/diskstats 2>/dev/null
      if [ "$SEQ" -eq 1 ] || [ $((SEQ % LABEL_EVERY)) -eq 0 ]; then
         echo "@DISK_LABELS"
         for dev_dir in /sys/fs/bcachefs/*/dev-*; do
            [ -d "$dev_dir" ] || continue
            blk=$(readlink "$dev_dir/block" 2>/dev/null); blk=${blk##*/}
            lbl=; [ -r "$dev_dir/label" ] && read -r lbl < "$dev_dir/label" 2>/dev/null
            [ -n "$blk" ] && [ -n "$lbl" ] && printf '%s\t%s\t\n' "$blk" "$lbl"
         done
         for blk_dir in /sys/block/*; do
            [ -d "$blk_dir" ] || continue
            lbl=; mdl=
            [ -r "$blk_dir/dm/name" ] && read -r lbl < "$blk_dir/dm/name" 2>/dev/null
            [ -n "$lbl" ] || { [ -r "$blk_dir/bcache/label" ] && read -r lbl < "$blk_dir/bcache/label" 2>/dev/null; }
            [ -r "$blk_dir/device/model" ] && read -r mdl < "$blk_dir/device/model" 2>/dev/null
            [ -n "$lbl" ] || [ -n "$mdl" ] && printf '%s\t%s\t%s\n' "${blk_dir##*/}" "$lbl" "$mdl"
         done
      fi
      if [ "$SEQ" -eq 1 ] || [ $((SEQ % SLOW_EVERY)) -eq 0 ]; then
         echo "@MOUNTS"
         df -kP 2>/dev/null
      fi
      if [ "$SEQ" -eq 1 ] || [ $((SEQ % MED_EVERY)) -eq 0 ]; then
         echo "@SENSORS"
         sensor_found=0
         for hw in /sys/class/hwmon/hwmon*; do
            [ -d "$hw" ] || continue
            rstat=; [ -r "$hw/device/power/runtime_status" ] && read -r rstat < "$hw/device/power/runtime_status" 2>/dev/null
            [ "$rstat" = "suspended" ] && continue
            chip=; [ -r "$hw/name" ] && read -r chip < "$hw/name" 2>/dev/null
            [ -n "$chip" ] || chip=hwmon
            for inp in "$hw"/temp*_input; do
               [ -r "$inp" ] || continue
               label=; [ -r "${inp%_input}_label" ] && read -r label < "${inp%_input}_label" 2>/dev/null
               [ -n "$label" ] || { label=${inp##*/}; label=${label%_input}; }
               temp=; read -r temp < "$inp" 2>/dev/null
               [ -n "$temp" ] || continue
               printf '%s\t%s\t%s\n' "$chip" "$label" "$temp"
               sensor_found=1
            done
         done
         if [ "$sensor_found" -eq 0 ]; then
            for zone in /sys/class/thermal/thermal_zone*; do
               [ -r "$zone/temp" ] || continue
               zone_type=; [ -r "$zone/type" ] && read -r zone_type < "$zone/type" 2>/dev/null
               [ -n "$zone_type" ] || zone_type=thermal
               zone_name=${zone##*/}
               temp=; read -r temp < "$zone/temp" 2>/dev/null
               [ -n "$temp" ] && printf '%s\t%s\t%s\n' "$zone_type" "${zone_name#thermal_}" "$temp"
            done
         fi
         echo "@GPU"
         for card in /sys/class/drm/card[0-9]*; do
            [ -d "$card" ] || continue
            card_name=${card##*/}
            case "$card_name" in *-*) continue ;; esac
            vendor=; [ -r "$card/device/vendor" ] && read -r vendor < "$card/device/vendor" 2>/dev/null
            case "$vendor" in
               0x1002) gpu_vendor=amd ;;
               0x8086) gpu_vendor=intel ;;
               0x10de) gpu_vendor=nvidia ;;
               *) gpu_vendor= ;;
            esac
            idx=${card_name#card}
            runtime_status=; [ -r "$card/device/power/runtime_status" ] && read -r runtime_status < "$card/device/power/runtime_status" 2>/dev/null
            has_busy=0
            [ -f "$card/device/gpu_busy_percent" ] && has_busy=1
            [ -z "$gpu_vendor" ] && [ "$has_busy" -eq 0 ] && continue
            [ "$gpu_vendor" = "nvidia" ] && [ "$have_nvidia_smi" -eq 1 ] && continue
            [ -n "$gpu_vendor" ] || gpu_vendor=other
            if [ "$runtime_status" = "suspended" ]; then
               printf '%s\t%s\tsuspended\t%s\t-\t-\t-\t-\t-\n' "$idx" "$gpu_vendor" "$card_name"
               continue
            fi
            busy_percent=; [ -r "$card/device/gpu_busy_percent" ] && read -r busy_percent < "$card/device/gpu_busy_percent" 2>/dev/null
            busy_tenths=-
            case "$busy_percent" in ''|*[!0-9]*) ;; *) busy_tenths=$((busy_percent * 10)) ;; esac
            vram_used=; [ -r "$card/device/mem_info_vram_used" ] && read -r vram_used < "$card/device/mem_info_vram_used" 2>/dev/null
            case "$vram_used" in ''|*[!0-9]*) vram_used=- ;; esac
            vram_total=; [ -r "$card/device/mem_info_vram_total" ] && read -r vram_total < "$card/device/mem_info_vram_total" 2>/dev/null
            case "$vram_total" in ''|*[!0-9]*) vram_total=- ;; esac
            temp_milli=-
            for temp_file in "$card"/device/hwmon/hwmon*/temp1_input "$card"/device/hwmon/temp1_input; do
               [ -r "$temp_file" ] || continue
               temp_value=; read -r temp_value < "$temp_file" 2>/dev/null
               case "$temp_value" in ''|*[!0-9-]*) continue ;; esac
               temp_milli=$temp_value; break
            done
            power_mw=-
            for power_file in "$card"/device/hwmon/hwmon*/power1_average "$card"/device/hwmon/power1_average "$card"/device/hwmon/hwmon*/power1_input "$card"/device/hwmon/power1_input; do
               [ -r "$power_file" ] || continue
               power_value=; read -r power_value < "$power_file" 2>/dev/null
               case "$power_value" in ''|*[!0-9]*) continue ;; esac
               power_mw=$((power_value / 1000)); break
            done
            gpu_name=
            [ -r "$card/device/product_name" ] && read -r gpu_name < "$card/device/product_name" 2>/dev/null
            [ -n "$gpu_name" ] || { [ -r "$card/device/marketing_name" ] && read -r gpu_name < "$card/device/marketing_name" 2>/dev/null; }
            if [ -z "$gpu_name" ]; then
               pci_dev=; [ -r "$card/device/device" ] && read -r pci_dev < "$card/device/device" 2>/dev/null
               if [ -n "$vendor" ] && [ -n "$pci_dev" ]; then gpu_name="pci:$vendor:$pci_dev"; else gpu_name=$card_name; fi
            fi
            printf '%s\t%s\tactive\t%s\t%s\t%s\t%s\t%s\t%s\n' "$idx" "$gpu_vendor" "$gpu_name" "$busy_tenths" "$vram_used" "$vram_total" "$temp_milli" "$power_mw"
         done
         if [ "$have_nvidia_smi" -eq 1 ]; then
            nvidia-smi --query-gpu=index,name,utilization.gpu,memory.used,memory.total,temperature.gpu,power.draw --format=csv,noheader,nounits 2>/dev/null | awk -F', *' '
            function sc(v, k) { return v ~ /^[0-9]+([.][0-9]+)?$/ ? sprintf("%.0f", v * k) : "-" }
            { printf "%s\tnvidia\tactive\t%s\t%s\t%s\t%s\t%s\t%s\n", $1, $2, sc($3,10), sc($4,1048576), sc($5,1048576), sc($6,1000), sc($7,1000) }'
         fi
      fi
      if [ "$SEQ" -eq 1 ] || [ $((SEQ % PROC_EVERY)) -eq 0 ]; then
         echo "@PROC"
         ps -eo pid=,ppid=,user:16=,stat=,nlwp=,pcpu=,rss=,vsz=,etime=,args= 2>/dev/null || ps -eo pid=,ppid=,user:16=,stat=,pcpu=,rss=,vsz=,etime=,args= 2>/dev/null
      fi
      echo "@END $SEQ"
      @SWARM_SLEEP@
   done
fi
"#;
