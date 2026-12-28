use std::{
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

use crate::{
   error::{
      Error,
      Result,
   },
   parser::{
      parse_df_mounts,
      parse_ps_line,
   },
   types::{
      HostInfo,
      OsKind,
      RawFrame,
      RawProc,
   },
};
#[cfg(target_os = "linux")]
use crate::{
   parser::{
      parse_cpu_name,
      parse_proc_diskstats,
      parse_proc_loadavg,
      parse_proc_meminfo,
      parse_proc_net_dev,
      parse_proc_stat,
   },
   types::{
      GpuPowerState,
      GpuVendor,
      RawCpuSample,
      RawGpu,
      RawMemSample,
      RawSensor,
   },
};

#[must_use]
pub fn bootstrap_script(interval_ms: u64) -> String {
   let (sleep_seconds, fallback_seconds) = sleep_arguments(interval_ms);
   let sleep_command = format!("sleep {sleep_seconds} 2>/dev/null || sleep {fallback_seconds}");
   SCRIPT_TEMPLATE.replace("@SWARM_SLEEP@", &sleep_command)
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
   let mem_total_bytes = parse_proc_meminfo(&meminfo).map_or(0, |sample| {
      let RawMemSample::Linux {
         total_bytes,
         available_bytes,
         free_bytes,
         buffers_bytes,
         cached_bytes,
         swap_total_bytes,
         swap_free_bytes,
      } = sample
      else {
         return 0;
      };
      let _ = (
         available_bytes,
         free_bytes,
         buffers_bytes,
         cached_bytes,
         swap_total_bytes,
         swap_free_bytes,
      );
      total_bytes
   });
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
   let hostname_text = String::from_utf8_lossy(&hostname_output.stdout).into_owned();
   let hostname = if hostname_output.status.success() {
      non_empty_trimmed(&hostname_text).unwrap_or_else(|| String::from("localhost"))
   } else {
      String::from("localhost")
   };
   Ok(HostInfo {
      os: OsKind::Darwin,
      arch: consts::ARCH.to_owned(),
      hostname,
      cpu_model: String::new(),
      cpu_cores: 1,
      mem_total_bytes: 0,
      page_size: 16384,
      boot_time_epoch: None,
   })
}

#[cfg(target_os = "linux")]
pub fn collect_local_frame(seq: u64) -> Result<RawFrame> {
   let proc_stat = read_required("/proc/stat", "read /proc/stat")?;
   let cpu = parse_proc_stat(&proc_stat).map(|(total, cores)| RawCpuSample::Linux { total, cores });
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
   let disks = read_to_string("/proc/diskstats")
      .ok()
      .map_or_else(Vec::new, |text| parse_proc_diskstats(&text));
   let mounts = command_output("df", &["-kP"]).map_or_else(Vec::new, |text| parse_df_mounts(&text));
   let sensors = collect_linux_sensors();
   let gpus = collect_linux_gpus();
   let procs = collect_linux_procs();
   Ok(RawFrame {
      seq,
      received_at: Instant::now(),
      cpu,
      mem,
      load,
      net,
      disks,
      mounts,
      sensors,
      gpus,
      procs,
   })
}

#[cfg(not(target_os = "linux"))]
pub fn collect_local_frame(seq: u64) -> Result<RawFrame> {
   let ps_output = Command::new("ps")
      .args([
         "-axo",
         "pid=,ppid=,user=,state=,pcpu=,rss=,vsz=,etime=,args=",
      ])
      .output()
      .map_err(|cause| {
         Error::Io {
            action: "run ps",
            cause,
         }
      })?;
   let procs: Vec<RawProc> = if ps_output.status.success() {
      let ps_text = String::from_utf8_lossy(&ps_output.stdout);
      ps_text.lines().filter_map(parse_ps_line).collect()
   } else {
      Vec::new()
   };
   let mounts = command_output("df", &["-kP"]).map_or_else(Vec::new, |text| parse_df_mounts(&text));
   Ok(RawFrame {
      seq,
      received_at: Instant::now(),
      cpu: None,
      mem: None,
      load: None,
      net: Vec::new(),
      disks: Vec::new(),
      mounts,
      sensors: Vec::new(),
      gpus: Vec::new(),
      procs,
   })
}

#[cfg(target_os = "linux")]
#[must_use]
pub fn collect_local_proc_cwd(pid: u32) -> Option<String> {
   read_link(format!("/proc/{pid}/cwd"))
      .ok()
      .map(|path| path.to_string_lossy().into_owned())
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
   let text = String::from_utf8_lossy(&output.stdout);
   text
      .lines()
      .find_map(|line| line.strip_prefix('n'))
      .filter(|path| !path.is_empty())
      .map(String::from)
}

fn sleep_arguments(interval_ms: u64) -> (String, u64) {
   let clamped_ms = interval_ms.max(250);
   let whole_seconds = clamped_ms.div_euclid(1000);
   let fractional_ms = clamped_ms.rem_euclid(1000);
   let decimal = format!("{whole_seconds}.{fractional_ms:03}");
   let fallback = whole_seconds.max(1);
   (decimal, fallback)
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
      for entry in entries.flatten() {
         let hw_path = entry.path();
         if !hw_path.is_dir() {
            continue;
         }
         let runtime_status =
            read_to_string(hw_path.join("device/power/runtime_status")).unwrap_or_default();
         if runtime_status.trim() == "suspended" {
            continue;
         }
         let chip = read_non_empty(&hw_path.join("name")).unwrap_or_else(|| String::from("hwmon"));
         if let Ok(inputs) = read_dir(&hw_path) {
            for input in inputs.flatten() {
               let input_path = input.path();
               let input_name = input.file_name().to_string_lossy().into_owned();
               let Some(stem) = input_name.strip_suffix("_input") else {
                  continue;
               };
               if !stem.starts_with("temp") {
                  continue;
               }
               let label_name = format!("{stem}_label");
               let label =
                  read_non_empty(&hw_path.join(label_name)).unwrap_or_else(|| stem.to_owned());
               let Some(temp_milli) = read_to_string(input_path)
                  .ok()
                  .and_then(|text| text.trim().parse::<i32>().ok())
               else {
                  continue;
               };
               sensors.push(RawSensor {
                  chip: chip.clone(),
                  label,
                  temp_milli,
               });
            }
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
         let zone_type =
            read_non_empty(&zone_path.join("type")).unwrap_or_else(|| String::from("thermal"));
         let zone_file_name = entry.file_name().to_string_lossy().into_owned();
         let zone_label = zone_file_name
            .strip_prefix("thermal_")
            .unwrap_or(zone_file_name.as_str())
            .to_owned();
         sensors.push(RawSensor {
            chip: zone_type,
            label: zone_label,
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
         let card_name = entry.file_name().to_string_lossy().into_owned();
         if !card_name.starts_with("card") || card_name.contains('-') {
            continue;
         }
         let vendor = read_to_string(card_path.join("device/vendor")).unwrap_or_default();
         let gpu_vendor = match vendor.trim() {
            "0x1002" => GpuVendor::Amd,
            "0x8086" => GpuVendor::Intel,
            "0x10de" => GpuVendor::Nvidia,
            _ => GpuVendor::Other,
         };
         let Some(index) = card_name
            .strip_prefix("card")
            .and_then(|value| value.parse::<u32>().ok())
         else {
            continue;
         };
         let runtime_status =
            read_to_string(card_path.join("device/power/runtime_status")).unwrap_or_default();
         let has_busy = card_path.join("device/gpu_busy_percent").is_file();
         if gpu_vendor == GpuVendor::Other && !has_busy {
            continue;
         }
         if gpu_vendor == GpuVendor::Nvidia && have_nvidia_smi {
            continue;
         }
         let gpu = if runtime_status.trim() == "suspended" {
            RawGpu {
               index,
               name: card_name,
               vendor: gpu_vendor,
               power_state: GpuPowerState::Suspended,
               busy_tenths: None,
               vram_used_bytes: None,
               vram_total_bytes: None,
               temp_milli: None,
               power_milliwatts: None,
            }
         } else {
            read_active_gpu(card_path.as_path(), card_name, index, gpu_vendor)
         };
         gpus.push(gpu);
      }
   }
   if have_nvidia_smi {
      gpus.extend(collect_nvidia_gpus());
   }
   gpus.sort_by_key(|gpu| gpu.index);
   gpus
}

#[cfg(target_os = "linux")]
fn resolve_pci_gpu_name(vendor: GpuVendor, device_hex: &str) -> Option<String> {
   let trimmed = device_hex.trim();
   let clean = trimmed
      .strip_prefix("0x")
      .or_else(|| trimmed.strip_prefix("0X"))
      .unwrap_or(trimmed);
   let device_id = u16::from_str_radix(clean, 16).ok()?;
   let known = match (vendor, device_id) {
      (GpuVendor::Amd, 0x7550) => Some("RX 9070 XT"),
      (GpuVendor::Amd, 0x7551) => Some("Radeon AI PRO R9700"),
      (GpuVendor::Amd, 0x744C) => Some("RX 7900 XTX/XT"),
      (GpuVendor::Amd, 0x747E) => Some("RX 7800 XT"),
      (GpuVendor::Amd, 0x7480) => Some("RX 7600"),
      (GpuVendor::Amd, 0x13C0 | 0x164E) => Some("Radeon Graphics"),
      (GpuVendor::Amd, 0x150E | 0x15BF | 0x15C8) => Some("Radeon 890M/780M"),
      (GpuVendor::Intel, 0x56A0..=0x56AF) => Some("Arc Alchemist"),
      (GpuVendor::Intel, 0xE20B | 0xE20C) => Some("Arc Battlemage"),
      _ => None,
   };
   known.map(str::to_owned)
}

#[cfg(target_os = "linux")]
fn read_active_gpu(card_path: &Path, card_name: String, index: u32, vendor: GpuVendor) -> RawGpu {
   let busy_tenths = read_optional_u64(&card_path.join("device/gpu_busy_percent"))
      .and_then(|value| value.checked_mul(10))
      .and_then(|value| u16::try_from(value).ok());
   let vram_used_bytes = read_optional_u64(&card_path.join("device/mem_info_vram_used"));
   let vram_total_bytes = read_optional_u64(&card_path.join("device/mem_info_vram_total"));
   let temp_milli = read_gpu_hwmon_value(card_path, "temp1_input")
      .and_then(|text| text.trim().parse::<i32>().ok());
   let power_milliwatts = read_gpu_hwmon_value(card_path, "power1_average")
      .or_else(|| read_gpu_hwmon_value(card_path, "power1_input"))
      .and_then(|text| text.trim().parse::<u64>().ok())
      .and_then(|value| value.checked_div(1000))
      .and_then(|value| u32::try_from(value).ok());
   let name = read_non_empty(&card_path.join("device/product_name"))
      .or_else(|| read_non_empty(&card_path.join("device/marketing_name")))
      .or_else(|| {
         let device_id = read_non_empty(&card_path.join("device/device"))?;
         resolve_pci_gpu_name(vendor, &device_id)
      })
      .unwrap_or(card_name);
   RawGpu {
      index,
      name,
      vendor,
      power_state: GpuPowerState::Active,
      busy_tenths,
      vram_used_bytes,
      vram_total_bytes,
      temp_milli,
      power_milliwatts,
   }
}

#[cfg(target_os = "linux")]
fn collect_nvidia_gpus() -> Vec<RawGpu> {
   command_output("nvidia-smi", &[
      "--query-gpu=index,name,utilization.gpu,memory.used,memory.total,temperature.gpu,power.draw",
      "--format=csv,noheader,nounits",
   ])
   .map_or_else(Vec::new, |text| {
      text.lines().filter_map(parse_nvidia_line).collect()
   })
}

#[cfg(target_os = "linux")]
fn parse_nvidia_line(line: &str) -> Option<RawGpu> {
   let mut fields = line.split(',').map(str::trim);
   let index = fields.next()?.parse::<u32>().ok()?;
   let name = fields.next()?;
   let busy = fields.next()?;
   let used = fields.next()?;
   let total = fields.next()?;
   let temp = fields.next()?;
   let power = fields.next()?;
   if fields.next().is_some() {
      return None;
   }
   Some(RawGpu {
      index,
      name: name.to_owned(),
      vendor: GpuVendor::Nvidia,
      power_state: GpuPowerState::Active,
      busy_tenths: parse_u64_scaled(busy, 10).and_then(|value| u16::try_from(value).ok()),
      vram_used_bytes: parse_u64_scaled(used, 1024 * 1024),
      vram_total_bytes: parse_u64_scaled(total, 1024 * 1024),
      temp_milli: temp
         .trim()
         .parse::<i32>()
         .ok()
         .and_then(|value| value.checked_mul(1000)),
      power_milliwatts: parse_u64_scaled(power, 1000).and_then(|value| u32::try_from(value).ok()),
   })
}

#[cfg(target_os = "linux")]
fn collect_linux_procs() -> Vec<RawProc> {
   const PS_FORMAT: &str = "pid=,ppid=,user:16=,stat=,nlwp=,pcpu=,rss=,vsz=,etime=,args=";
   const PS_FORMAT_FALLBACK: &str = "pid=,ppid=,user:16=,stat=,pcpu=,rss=,vsz=,etime=,args=";
   let output = command_output("ps", &["-eo", PS_FORMAT])
      .or_else(|| command_output("ps", &["-eo", PS_FORMAT_FALLBACK]));
   output.map_or_else(Vec::new, |text| {
      text.lines().filter_map(parse_ps_line).collect()
   })
}

const SCRIPT_TEMPLATE: &str = r#"OS=$(uname -s)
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
      echo "@DARWIN_MEM"
      vm_stat 2>/dev/null; sysctl -n vm.swapusage 2>/dev/null
      echo "@LOAD"
      sysctl -n vm.loadavg 2>/dev/null; echo "boot=$BOOT_SEC now=$(date +%s)"
      echo "@DARWIN_NET"
      netstat -ibn 2>/dev/null
      echo "@DARWIN_DISK"
      iostat -Id 2>/dev/null
      echo "@MOUNTS"
      df -kP 2>/dev/null
      echo "@PROC_DARWIN"
      ps -axo pid=,ppid=,user=,state=,pcpu=,rss=,vsz=,etime=,args= 2>/dev/null
      echo "@END $SEQ"
      @SWARM_SLEEP@
   done
else
   echo "@HELLO os=linux arch=$(uname -m) host=$(hostname 2>/dev/null || cat /proc/sys/kernel/hostname 2>/dev/null) cpus=$(nproc 2>/dev/null || grep -c ^processor /proc/cpuinfo 2>/dev/null || echo 1) mem_total=$(awk '/^MemTotal:/{print $2*1024; exit}' /proc/meminfo 2>/dev/null || echo 0) page_size=$(getconf PAGESIZE 2>/dev/null || echo 4096) boot=$(awk '/^btime /{print $2; exit}' /proc/stat 2>/dev/null || echo 0)"
   echo "@CPUINFO"
   cat /proc/cpuinfo 2>/dev/null
   echo "@END_HELLO"
   SEQ=0
   while :; do
      SEQ=$((SEQ + 1))
      echo "@FRAME $SEQ"
      echo "@STAT"
      cat /proc/stat 2>/dev/null
      echo "@MEM"
      cat /proc/meminfo 2>/dev/null
      echo "@LOAD"
      cat /proc/loadavg 2>/dev/null; cat /proc/uptime 2>/dev/null
      echo "@NET"
      cat /proc/net/dev 2>/dev/null
      echo "@DISK"
      cat /proc/diskstats 2>/dev/null
      echo "@MOUNTS"
      df -kP 2>/dev/null
      echo "@SENSORS"
      sensor_found=0
      for hw in /sys/class/hwmon/hwmon*; do
         [ -d "$hw" ] || continue
         if [ "$(cat "$hw/device/power/runtime_status" 2>/dev/null)" = "suspended" ]; then
            continue
         fi
         chip=$(cat "$hw/name" 2>/dev/null)
         if [ -z "$chip" ]; then
            chip=hwmon
         fi
         for inp in "$hw"/temp*_input; do
            [ -f "$inp" ] || continue
            label=$(cat "${inp%_input}_label" 2>/dev/null)
            if [ -z "$label" ]; then
               label=${inp##*/}
               label=${label%_input}
            fi
            temp=$(cat "$inp" 2>/dev/null)
            if [ -z "$temp" ]; then
               continue
            fi
            printf '%s\t%s\t%s\n' "$chip" "$label" "$temp"
            sensor_found=1
         done
      done
      if [ "$sensor_found" -eq 0 ]; then
         for zone in /sys/class/thermal/thermal_zone*; do
            [ -f "$zone/temp" ] || continue
            zone_type=$(cat "$zone/type" 2>/dev/null)
            if [ -z "$zone_type" ]; then
               zone_type=thermal
            fi
            zone_name=${zone##*/}
            zone_name=${zone_name#thermal_}
            temp=$(cat "$zone/temp" 2>/dev/null)
            if [ -z "$temp" ]; then
               continue
            fi
            printf '%s\t%s\t%s\n' "$zone_type" "$zone_name" "$temp"
         done
      fi
      echo "@GPU"
      have_nvidia_smi=0
      if command -v nvidia-smi >/dev/null 2>&1; then
         have_nvidia_smi=1
      fi
      for card in /sys/class/drm/card[0-9]*; do
         [ -d "$card" ] || continue
         card_name=${card##*/}
         case "$card_name" in
            *-*) continue ;;
         esac
         vendor=$(cat "$card/device/vendor" 2>/dev/null)
         gpu_vendor=
         case "$vendor" in
            0x1002) gpu_vendor=amd ;;
            0x8086) gpu_vendor=intel ;;
            0x10de) gpu_vendor=nvidia ;;
            *) gpu_vendor= ;;
         esac
         idx=${card_name#card}
         runtime_status=$(cat "$card/device/power/runtime_status" 2>/dev/null)
         has_busy=0
         if [ -f "$card/device/gpu_busy_percent" ]; then
            has_busy=1
         fi
         if [ -z "$gpu_vendor" ] && [ "$has_busy" -eq 0 ]; then
            continue
         fi
         if [ "$gpu_vendor" = "nvidia" ] && [ "$have_nvidia_smi" -eq 1 ]; then
            continue
         fi
         if [ -z "$gpu_vendor" ]; then
            gpu_vendor=other
         fi
         if [ "$runtime_status" = "suspended" ]; then
            printf '%s\t%s\t%s\t%s\t-\t-\t-\t-\t-\n' "$idx" "$gpu_vendor" suspended "$card_name"
            continue
         fi
         busy_percent=$(cat "$card/device/gpu_busy_percent" 2>/dev/null)
         busy_tenths=-
         case "$busy_percent" in
            ''|*[!0-9]*) ;;
            *) busy_tenths=$((busy_percent * 10)) ;;
         esac
         vram_used=$(cat "$card/device/mem_info_vram_used" 2>/dev/null)
         case "$vram_used" in
            ''|*[!0-9]*) vram_used=- ;;
         esac
         vram_total=$(cat "$card/device/mem_info_vram_total" 2>/dev/null)
         case "$vram_total" in
            ''|*[!0-9]*) vram_total=- ;;
         esac
         temp_milli=-
         for temp_file in "$card"/device/hwmon/hwmon*/temp1_input "$card"/device/hwmon/temp1_input; do
            [ -f "$temp_file" ] || continue
            temp_value=$(cat "$temp_file" 2>/dev/null)
            case "$temp_value" in
               ''|*[!0-9-]*) continue ;;
            esac
            temp_milli=$temp_value
            break
         done
         power_mw=-
         for power_file in "$card"/device/hwmon/hwmon*/power1_average "$card"/device/hwmon/power1_average "$card"/device/hwmon/hwmon*/power1_input "$card"/device/hwmon/power1_input; do
            [ -f "$power_file" ] || continue
            power_value=$(cat "$power_file" 2>/dev/null)
            case "$power_value" in
               ''|*[!0-9]*) continue ;;
            esac
            power_mw=$((power_value / 1000))
            break
         done
         gpu_name=$(cat "$card/device/product_name" 2>/dev/null)
         if [ -z "$gpu_name" ]; then
            gpu_name=$(cat "$card/device/marketing_name" 2>/dev/null)
         fi
         if [ -z "$gpu_name" ]; then
            pci_dev=$(cat "$card/device/device" 2>/dev/null)
            case "$gpu_vendor:$pci_dev" in
               amd:0x7550) gpu_name="RX 9070 XT" ;;
               amd:0x7551) gpu_name="Radeon AI PRO R9700" ;;
               amd:0x744c) gpu_name="RX 7900 XTX/XT" ;;
               amd:0x13c0|amd:0x164e) gpu_name="Radeon Graphics" ;;
               amd:0x150e|amd:0x15bf|amd:0x15c8) gpu_name="Radeon 890M/780M" ;;
               *) gpu_name=$card_name ;;
            esac
         fi
         printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n' "$idx" "$gpu_vendor" active "$gpu_name" "$busy_tenths" "$vram_used" "$vram_total" "$temp_milli" "$power_mw"
      done
      if [ "$have_nvidia_smi" -eq 1 ]; then
         nvidia-smi --query-gpu=index,name,utilization.gpu,memory.used,memory.total,temperature.gpu,power.draw --format=csv,noheader,nounits 2>/dev/null | awk -F', *' '
         function is_num(value) {
            return value ~ /^[0-9]+([.][0-9]+)?$/
         }
         function scaled(value, scale) {
            return sprintf("%.0f", value * scale)
         }
         {
            idx = $1
            name = $2
            busy = $3
            used = $4
            total = $5
            temp = $6
            power = $7
            busy_tenths = is_num(busy) ? scaled(busy, 10) : "-"
            used_bytes = is_num(used) ? scaled(used, 1048576) : "-"
            total_bytes = is_num(total) ? scaled(total, 1048576) : "-"
            temp_milli = is_num(temp) ? scaled(temp, 1000) : "-"
            power_mw = is_num(power) ? scaled(power, 1000) : "-"
            printf "%s\tnvidia\tactive\t%s\t%s\t%s\t%s\t%s\t%s\n", idx, name, busy_tenths, used_bytes, total_bytes, temp_milli, power_mw
         }'
      fi
      echo "@PROC"
      ps -eo pid=,ppid=,user:16=,stat=,nlwp=,pcpu=,rss=,vsz=,etime=,args= 2>/dev/null || ps -eo pid=,ppid=,user:16=,stat=,pcpu=,rss=,vsz=,etime=,args= 2>/dev/null
      echo "@END $SEQ"
      @SWARM_SLEEP@
   done
fi
"#;
