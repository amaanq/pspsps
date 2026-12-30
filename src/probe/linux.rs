use std::{
   collections::HashMap,
   env::consts,
   ffi::{
      CStr,
      CString,
      c_char,
      c_int,
      c_uint,
      c_void,
   },
   fs::{
      self,
      read_dir,
      read_link,
      read_to_string,
   },
   mem::{
      MaybeUninit,
      transmute,
   },
   path::Path,
   ptr,
   sync::OnceLock,
   time::Instant,
};

use super::collect::{
   LocalProbeCache,
   ProcCpuPrev,
   local_hostname,
   lookup_username,
   non_empty_trimmed,
   should_refresh,
};
use crate::{
   error::{
      Error,
      Result,
   },
   parser::{
      DiskMeta,
      apply_disk_labels,
      clean_disk_label,
      is_pseudo_mount,
      lookup_pci_device_name,
      merge_disk_meta,
      parent_block_name,
      parse_cpu_name,
      parse_proc_diskstats,
      parse_proc_loadavg,
      parse_proc_meminfo,
      parse_proc_net_dev,
      parse_proc_stat,
      parse_scaled_decimal,
      strip_hex_prefix,
   },
   types::{
      GpuPowerState,
      GpuVendor,
      HostInfo,
      OsKind,
      RawCpuSample,
      RawFrame,
      RawGpu,
      RawMount,
      RawProc,
      RawSensor,
   },
};

pub fn collect_hello() -> Result<HostInfo> {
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
   let hostname = read_non_empty(Path::new("/proc/sys/kernel/hostname"))
      .or_else(local_hostname)
      .unwrap_or_else(|| String::from("localhost"));
   let page_size = sysconf_u64(libc::_SC_PAGESIZE).unwrap_or(4096);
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

pub fn collect_frame(seq: u64, interval_ms: u64, cache: &mut LocalProbeCache) -> Result<RawFrame> {
   let proc_stat = read_required("/proc/stat", "read /proc/stat")?;
   let cpu = parse_proc_stat(&proc_stat).map(|(total, cores)| RawCpuSample { total, cores });
   let cpu_freq_khz = collect_cpu_freq_khz();
   let mem = read_to_string("/proc/meminfo")
      .ok()
      .and_then(|text| parse_proc_meminfo(&text));
   let uptime_text = read_to_string("/proc/uptime").ok();
   let load = read_to_string("/proc/loadavg")
      .ok()
      .and_then(|load_text| parse_proc_loadavg(&load_text, uptime_text.as_deref()));
   let net = read_to_string("/proc/net/dev")
      .ok()
      .map_or_else(Vec::new, |text| parse_proc_net_dev(&text));
   let mut disks = read_to_string("/proc/diskstats")
      .ok()
      .map_or_else(Vec::new, |text| parse_proc_diskstats(&text));
   if should_refresh(seq, interval_ms, 60_000) || cache.disk_labels.is_empty() {
      cache.disk_labels = collect_disk_labels();
   }
   apply_disk_labels(&mut disks, &cache.disk_labels);
   if should_refresh(seq, interval_ms, 2000) {
      cache.mounts = collect_mounts();
   }
   if should_refresh(seq, interval_ms, 1000) {
      cache.sensors = collect_sensors();
      cache.gpus = collect_gpus();
      cache.intel.update(&mut cache.gpus);
   }
   if should_refresh(seq, interval_ms, 500) {
      let uptime_secs = uptime_text
         .as_deref()
         .and_then(|text| text.split_whitespace().next())
         .and_then(|sec| sec.split('.').next())
         .and_then(|sec| sec.parse::<u64>().ok())
         .unwrap_or(0);
      cache.procs = collect_procs(uptime_secs, cache);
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

pub fn collect_proc_cwd(pid: u32) -> Option<String> {
   let path = read_link(format!("/proc/{pid}/cwd")).ok()?;
   path.into_os_string().into_string().ok()
}

fn read_required(path: &str, action: &'static str) -> Result<String> {
   read_to_string(path).map_err(|cause| Error::Io { action, cause })
}

#[expect(unsafe_code, reason = "POSIX sysconf query via libc")]
fn sysconf_u64(name: c_int) -> Option<u64> {
   // SAFETY: `sysconf` is thread-safe and accepts constant selector
   // identifiers.
   let val = unsafe { libc::sysconf(name) };
   u64::try_from(val).ok().filter(|&num| num > 0)
}

pub fn read_optional_u64(path: &Path) -> Option<u64> {
   read_to_string(path).ok()?.trim().parse::<u64>().ok()
}

fn read_non_empty(path: &Path) -> Option<String> {
   non_empty_trimmed(&read_to_string(path).ok()?)
}

fn read_gpu_hwmon_value(card_path: &Path, filename: &str) -> Option<String> {
   let entries = read_dir(card_path.join("device/hwmon")).ok()?;
   for entry in entries.flatten() {
      let path = entry.path().join(filename);
      if let Some(value) = read_non_empty(&path) {
         return Some(value);
      }
   }
   None
}

#[expect(unsafe_code, reason = "POSIX statvfs query via libc")]
fn statvfs_bytes(mount_point: &str) -> Option<(u64, u64, u64)> {
   let c_path = CString::new(mount_point).ok()?;
   let mut stat = MaybeUninit::<libc::statvfs>::uninit();
   // SAFETY: `c_path` is NUL-terminated and `stat` is a writable out-struct.
   if unsafe { libc::statvfs(c_path.as_ptr(), stat.as_mut_ptr()) } != 0_i32 {
      return None;
   }
   // SAFETY: `statvfs` returned 0, guaranteeing `stat` is fully initialized.
   let vfs = unsafe { stat.assume_init() };
   let block = if vfs.f_frsize > 0 {
      vfs.f_frsize
   } else {
      vfs.f_bsize
   };
   let total = vfs.f_blocks.saturating_mul(block);
   if total == 0 {
      return None;
   }
   let used = vfs
      .f_blocks
      .saturating_sub(vfs.f_bfree)
      .saturating_mul(block);
   let avail = vfs.f_bavail.saturating_mul(block);
   Some((total, used, avail))
}

fn unescape_mount_path(raw: &str) -> String {
   raw.replace("\\040", " ")
      .replace("\\011", "\t")
      .replace("\\012", "\n")
      .replace("\\134", "\\")
}

fn collect_mounts() -> Vec<RawMount> {
   let Ok(text) = read_to_string("/proc/self/mounts") else {
      return Vec::new();
   };
   let mut by_device: HashMap<String, RawMount> = HashMap::new();
   let mut order = Vec::new();
   for line in text.lines() {
      let mut parts = line.split_whitespace();
      let (Some(device), Some(raw_mount), Some(fs_type)) =
         (parts.next(), parts.next(), parts.next())
      else {
         continue;
      };
      let mount_point = unescape_mount_path(raw_mount);
      if mount_point != "/"
         && (is_pseudo_mount(device, &mount_point) || is_pseudo_mount(fs_type, &mount_point))
      {
         continue;
      }
      let replace = by_device.get(device).is_none_or(|existing| {
         mount_point == "/"
            || (existing.mount_point != "/" && mount_point.len() < existing.mount_point.len())
      });
      if !replace {
         continue;
      }
      let Some((total_bytes, used_bytes, avail_bytes)) = statvfs_bytes(&mount_point) else {
         continue;
      };
      if !by_device.contains_key(device) {
         order.push(device.to_owned());
      }
      by_device.insert(device.to_owned(), RawMount {
         mount_point,
         device: device.to_owned(),
         total_bytes,
         used_bytes,
         avail_bytes,
      });
   }
   order
      .into_iter()
      .filter_map(|dev| by_device.remove(&dev))
      .collect()
}

fn collect_procs(uptime_secs: u64, cache: &mut LocalProbeCache) -> Vec<RawProc> {
   let clk_tck = sysconf_u64(libc::_SC_CLK_TCK).unwrap_or(100);
   let page_size = sysconf_u64(libc::_SC_PAGESIZE).unwrap_or(4096);
   let uptime_ticks = uptime_secs.saturating_mul(clk_tck);
   let now = Instant::now();
   let Ok(entries) = read_dir("/proc") else {
      return Vec::new();
   };
   let mut next_prev = HashMap::with_capacity(cache.prev_proc_cpu.len().max(64));
   let mut procs = Vec::new();
   for entry in entries.flatten() {
      let raw_name = entry.file_name();
      let Some(pid) = raw_name.to_str().and_then(|name| name.parse::<u32>().ok()) else {
         continue;
      };
      let proc_dir = entry.path();
      if let Some((proc_info, total_ticks)) =
         read_linux_proc(pid, &proc_dir, clk_tck, page_size, uptime_ticks, now, cache)
      {
         next_prev.insert(pid, ProcCpuPrev {
            total_units: total_ticks,
            sampled_at:  now,
         });
         procs.push(proc_info);
      }
   }
   cache.prev_proc_cpu = next_prev;
   procs
}

fn read_linux_proc(
   pid: u32,
   proc_dir: &Path,
   clk_tck: u64,
   page_size: u64,
   uptime_ticks: u64,
   now: Instant,
   cache: &mut LocalProbeCache,
) -> Option<(RawProc, u64)> {
   let stat_text = read_to_string(proc_dir.join("stat")).ok()?;
   let open = stat_text.find('(')?;
   let close = stat_text.rfind(')')?;
   let comm = stat_text.get(open + 1..close)?.trim();
   let rest = stat_text.get(close + 1..)?.trim();
   let fields: Vec<&str> = rest.split_whitespace().collect();
   if fields.len() < 22 {
      return None;
   }
   let state = fields[0].chars().next().unwrap_or('?');
   let parent_pid = fields[1].parse::<u32>().ok()?;
   let user_ticks = fields[11].parse::<u64>().ok()?;
   let sys_ticks = fields[12].parse::<u64>().ok()?;
   let threads = fields[17].parse::<u32>().unwrap_or(1).max(1);
   let starttime = fields[19].parse::<u64>().unwrap_or(0);
   let vsz_bytes = fields[20].parse::<u64>().unwrap_or(0);
   let rss_pages = fields[21].parse::<i64>().unwrap_or(0);
   let rss_bytes = u64::try_from(rss_pages)
      .unwrap_or(0)
      .saturating_mul(page_size);

   let total_ticks = user_ticks.saturating_add(sys_ticks);
   let cpu_tenths = compute_linux_proc_cpu(
      pid,
      total_ticks,
      starttime,
      uptime_ticks,
      clk_tck,
      now,
      &cache.prev_proc_cpu,
   );

   let uid = read_to_string(proc_dir.join("status"))
      .ok()
      .and_then(|status| {
         status
            .lines()
            .find_map(|line| line.strip_prefix("Uid:"))
            .and_then(|vals| vals.split_whitespace().next())
            .and_then(|val| val.parse::<u32>().ok())
      })
      .unwrap_or(0);
   let user = lookup_username(uid, &mut cache.uid_names);

   let cmd = read_proc_cmdline(&proc_dir.join("cmdline"), comm);
   let display_comm = if cmd.starts_with('[') && cmd.ends_with(']') {
      cmd.clone()
   } else {
      comm.to_owned()
   };

   Some((
      RawProc {
         pid,
         ppid: parent_pid,
         user,
         state,
         threads,
         cpu_tenths,
         rss_bytes,
         vsz_bytes,
         comm: display_comm,
         cmd,
      },
      total_ticks,
   ))
}

fn compute_linux_proc_cpu(
   pid: u32,
   total_ticks: u64,
   starttime: u64,
   uptime_ticks: u64,
   clk_tck: u64,
   now: Instant,
   prev_map: &HashMap<u32, ProcCpuPrev>,
) -> u32 {
   if let Some(prev) = prev_map.get(&pid) {
      let elapsed_ms = now.saturating_duration_since(prev.sampled_at).as_millis();
      let denom = u128::from(clk_tck).saturating_mul(elapsed_ms);
      let delta = u128::from(total_ticks.saturating_sub(prev.total_units));
      if let Some(tenths) = delta.saturating_mul(1_000_000).checked_div(denom) {
         return u32::try_from(tenths).unwrap_or(u32::MAX);
      }
   }
   let proc_age = uptime_ticks.saturating_sub(starttime).max(1);
   let tenths = u128::from(total_ticks).saturating_mul(1000) / u128::from(proc_age);
   u32::try_from(tenths).unwrap_or(u32::MAX)
}

fn read_proc_cmdline(path: &Path, comm: &str) -> String {
   let Ok(bytes) = fs::read(path) else {
      return format!("[{comm}]");
   };
   if bytes.is_empty() {
      return format!("[{comm}]");
   }
   let joined = String::from_utf8_lossy(&bytes)
      .split('\0')
      .filter(|arg| !arg.is_empty())
      .collect::<Vec<_>>()
      .join(" ");
   if joined.is_empty() {
      format!("[{comm}]")
   } else {
      joined
   }
}

fn collect_sensors() -> Vec<RawSensor> {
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

fn collect_gpus() -> Vec<RawGpu> {
   let mut gpus = Vec::new();
   let nvml = NvmlLib::get();
   let have_nvml = nvml.is_some();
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
            || (vendor == GpuVendor::Nvidia && have_nvml)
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
   if let Some(lib) = nvml {
      gpus.extend(lib.collect_gpus());
   }
   gpus.sort_by_key(|gpu| gpu.index);
   gpus
}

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

#[repr(C)]
#[derive(Default)]
struct NvmlUtilization {
   gpu:    c_uint,
   memory: c_uint,
}

#[repr(C)]
#[derive(Default)]
struct NvmlMemory {
   total: u64,
   free:  u64,
   used:  u64,
}

type NvmlInitFn = unsafe extern "C" fn() -> c_int;
type NvmlCountFn = unsafe extern "C" fn(*mut c_uint) -> c_int;
type NvmlHandleFn = unsafe extern "C" fn(c_uint, *mut *mut c_void) -> c_int;
type NvmlNameFn = unsafe extern "C" fn(*mut c_void, *mut c_char, c_uint) -> c_int;
type NvmlUtilFn = unsafe extern "C" fn(*mut c_void, *mut NvmlUtilization) -> c_int;
type NvmlMemFn = unsafe extern "C" fn(*mut c_void, *mut NvmlMemory) -> c_int;
type NvmlTempFn = unsafe extern "C" fn(*mut c_void, c_uint, *mut c_uint) -> c_int;
type NvmlPowerFn = unsafe extern "C" fn(*mut c_void, *mut c_uint) -> c_int;

struct NvmlLib {
   device_count:  NvmlCountFn,
   device_handle: NvmlHandleFn,
   device_name:   NvmlNameFn,
   utilization:   NvmlUtilFn,
   memory:        NvmlMemFn,
   temperature:   NvmlTempFn,
   power_usage:   NvmlPowerFn,
}

#[expect(
   unsafe_code,
   reason = "resolving typed NVML function pointer from dlsym"
)]
fn load_nvml_sym(handle: *mut c_void, name: &CStr) -> Option<*mut c_void> {
   // SAFETY: `handle` came from `dlopen` and `name` is NUL-terminated.
   let sym = unsafe { libc::dlsym(handle, name.as_ptr()) };
   (!sym.is_null()).then_some(sym)
}

impl NvmlLib {
   fn get() -> Option<&'static Self> {
      static NVML: OnceLock<Option<NvmlLib>> = OnceLock::new();
      NVML.get_or_init(Self::load).as_ref()
   }

   #[expect(unsafe_code, reason = "dynamic dlopen/dlsym binding to libnvidia-ml")]
   fn load() -> Option<Self> {
      // SAFETY: `libnvidia-ml.so.1` is loaded lazily if NVIDIA drivers exist.
      let handle = unsafe { libc::dlopen(c"libnvidia-ml.so.1".as_ptr(), libc::RTLD_LAZY) };
      if handle.is_null() {
         return None;
      }
      let init_ptr = load_nvml_sym(handle, c"nvmlInit_v2")?;
      // SAFETY: symbol matches NVML `nvmlInit_v2` C ABI.
      let init: NvmlInitFn = unsafe { transmute(init_ptr) };
      // SAFETY: `nvmlInit_v2` is safe to invoke once from the process.
      if unsafe { init() } != 0_i32 {
         return None;
      }
      let count_ptr = load_nvml_sym(handle, c"nvmlDeviceGetCount_v2")?;
      let handle_ptr = load_nvml_sym(handle, c"nvmlDeviceGetHandleByIndex_v2")?;
      let name_ptr = load_nvml_sym(handle, c"nvmlDeviceGetName")?;
      let util_ptr = load_nvml_sym(handle, c"nvmlDeviceGetUtilizationRates")?;
      let mem_ptr = load_nvml_sym(handle, c"nvmlDeviceGetMemoryInfo")?;
      let temp_ptr = load_nvml_sym(handle, c"nvmlDeviceGetTemperature")?;
      let power_ptr = load_nvml_sym(handle, c"nvmlDeviceGetPowerUsage")?;
      // SAFETY: each resolved symbol matches its documented NVML C ABI
      // signature.
      let device_count: NvmlCountFn = unsafe { transmute(count_ptr) };
      // SAFETY: matches `nvmlDeviceGetHandleByIndex_v2` C ABI.
      let device_handle: NvmlHandleFn = unsafe { transmute(handle_ptr) };
      // SAFETY: matches `nvmlDeviceGetName` C ABI.
      let device_name: NvmlNameFn = unsafe { transmute(name_ptr) };
      // SAFETY: matches `nvmlDeviceGetUtilizationRates` C ABI.
      let utilization: NvmlUtilFn = unsafe { transmute(util_ptr) };
      // SAFETY: matches `nvmlDeviceGetMemoryInfo` C ABI.
      let memory: NvmlMemFn = unsafe { transmute(mem_ptr) };
      // SAFETY: matches `nvmlDeviceGetTemperature` C ABI.
      let temperature: NvmlTempFn = unsafe { transmute(temp_ptr) };
      // SAFETY: matches `nvmlDeviceGetPowerUsage` C ABI.
      let power_usage: NvmlPowerFn = unsafe { transmute(power_ptr) };
      Some(Self {
         device_count,
         device_handle,
         device_name,
         utilization,
         memory,
         temperature,
         power_usage,
      })
   }

   #[expect(unsafe_code, reason = "calling NVML C ABI functions loaded via dlopen")]
   fn collect_gpus(&self) -> Vec<RawGpu> {
      let mut count = 0_u32;
      // SAFETY: `count` is a writable `c_uint` out-parameter.
      if unsafe { (self.device_count)(&raw mut count) } != 0_i32 {
         return Vec::new();
      }
      let mut gpus = Vec::with_capacity(usize::try_from(count).unwrap_or(0));
      for index in 0..count {
         let mut dev: *mut c_void = ptr::null_mut();
         // SAFETY: `dev` receives an opaque NVML device handle.
         if unsafe { (self.device_handle)(index, &raw mut dev) } != 0_i32 || dev.is_null() {
            continue;
         }
         let mut name_buf = [0_i8; 96];
         // SAFETY: `name_buf` is valid for 96 writable bytes.
         let name_ok = unsafe { (self.device_name)(dev, name_buf.as_mut_ptr().cast(), 96) };
         let name = if name_ok == 0_i32 {
            name_buf[95] = 0;
            // SAFETY: `name_buf` is NUL-terminated at index 95.
            let cstr = unsafe { CStr::from_ptr(name_buf.as_ptr().cast()) };
            cstr
               .to_str()
               .ok()
               .and_then(non_empty_trimmed)
               .unwrap_or_else(|| format!("NVIDIA GPU {index}"))
         } else {
            format!("NVIDIA GPU {index}")
         };
         let mut util = NvmlUtilization::default();
         // SAFETY: `util` is a valid mutable `NvmlUtilization` out-struct.
         let util_ok = unsafe { (self.utilization)(dev, &raw mut util) };
         let busy_tenths = (util_ok == 0_i32)
            .then(|| u16::try_from(util.gpu.saturating_mul(10)).ok())
            .flatten();
         let mut mem = NvmlMemory::default();
         // SAFETY: `mem` is a valid mutable `NvmlMemory` out-struct.
         let mem_ok = unsafe { (self.memory)(dev, &raw mut mem) };
         let (vram_used_bytes, vram_total_bytes) = if mem_ok == 0_i32 {
            (Some(mem.used), Some(mem.total))
         } else {
            (None, None)
         };
         let mut temp_c = 0_u32;
         // SAFETY: sensor id 0 selects `NVML_TEMPERATURE_GPU`.
         let temp_ok = unsafe { (self.temperature)(dev, 0, &raw mut temp_c) };
         let temp_milli = (temp_ok == 0_i32)
            .then(|| i32::try_from(temp_c).ok()?.checked_mul(1000))
            .flatten();
         let mut power_mw = 0_u32;
         // SAFETY: `power_mw` is a valid mutable `c_uint` out-parameter.
         let power_ok = unsafe { (self.power_usage)(dev, &raw mut power_mw) };
         let power_milliwatts = (power_ok == 0_i32).then_some(power_mw);
         gpus.push(RawGpu {
            index,
            name,
            vendor: GpuVendor::Nvidia,
            power_state: GpuPowerState::Active,
            busy_tenths,
            vram_used_bytes,
            vram_total_bytes,
            temp_milli,
            power_milliwatts,
         });
      }
      gpus
   }
}

fn collect_cpu_freq_khz() -> Option<u64> {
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
      if let Some(rest) = line.strip_prefix("cpu MHz")
         && let Some((_, val)) = rest.split_once(':')
         && let Some(khz) = parse_scaled_decimal(val, 3)
         && khz > 0
      {
         sum += u128::from(khz);
         count += 1;
      }
   }
   u64::try_from(sum.checked_div(count)?).ok()
}

fn collect_disk_labels() -> HashMap<String, DiskMeta> {
   let mut meta = HashMap::new();
   if let Ok(fs_entries) = read_dir("/sys/fs/bcachefs") {
      for fs_entry in fs_entries.flatten() {
         let Ok(dev_entries) = read_dir(fs_entry.path()) else {
            continue;
         };
         for dev_entry in dev_entries.flatten() {
            let path = dev_entry.path();
            let raw_name = dev_entry.file_name();
            if !raw_name
               .to_str()
               .is_some_and(|name| name.starts_with("dev-"))
            {
               continue;
            }
            let Some(block_name) = read_link(path.join("block")).ok().and_then(|target| {
               target
                  .file_name()
                  .and_then(|name| name.to_str())
                  .map(str::to_owned)
            }) else {
               continue;
            };
            let Some(label) = read_non_empty(&path.join("label")).and_then(|raw| {
               let cleaned = clean_disk_label(&raw);
               (!cleaned.is_empty()).then_some(cleaned)
            }) else {
               continue;
            };
            merge_disk_meta(&mut meta, &block_name, Some(&label), None);
            if let Some(parent) = parent_block_name(&block_name) {
               merge_disk_meta(&mut meta, parent, Some(&label), None);
            }
         }
      }
   }
   if let Ok(entries) = read_dir("/sys/block") {
      for entry in entries.flatten() {
         record_sys_block_meta(&entry.path(), &mut meta);
      }
   }
   meta
}

fn record_sys_block_meta(path: &Path, meta: &mut HashMap<String, DiskMeta>) {
   let Some(dev_name) = path.file_name().and_then(|name| name.to_str()) else {
      return;
   };
   let label = read_non_empty(&path.join("dm/name"))
      .or_else(|| read_non_empty(&path.join("bcache/label")))
      .and_then(|raw| {
         let cleaned = clean_disk_label(&raw);
         (!cleaned.is_empty()).then_some(cleaned)
      });
   let model = read_non_empty(&path.join("device/model")).and_then(|raw| {
      let cleaned = clean_disk_label(&raw);
      (!cleaned.is_empty()).then_some(cleaned)
   });
   if label.is_none() && model.is_none() {
      return;
   }
   merge_disk_meta(meta, dev_name, label.as_deref(), model.as_deref());
   if let Some(parent) = parent_block_name(dev_name) {
      merge_disk_meta(meta, parent, label.as_deref(), model.as_deref());
   }
}
