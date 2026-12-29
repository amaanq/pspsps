use std::{
   collections::HashMap,
   env::consts,
   ffi::{
      CStr,
      c_char,
      c_double,
      c_int,
      c_uint,
      c_void,
   },
   mem::{
      MaybeUninit,
      size_of,
   },
   ptr,
   slice,
   sync::OnceLock,
   time::{
      Instant,
      SystemTime,
      UNIX_EPOCH,
   },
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
   error::Result,
   parser::{
      is_pseudo_mount,
      parse_scaled_decimal,
   },
   types::{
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
   },
};

const K_IO_MAIN_PORT_DEFAULT: u32 = 0;
const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const K_CF_NUMBER_SINT64_TYPE: isize = 4;

type CfTypeRef = *const c_void;
type CfDictionaryRef = *const c_void;
type CfStringRef = *const c_void;
type CfAllocatorRef = *const c_void;

#[expect(unsafe_code, reason = "macOS libSystem global task port symbol")]
unsafe extern "C" {
   static mach_task_self_: libc::mach_port_t;
}

#[link(name = "IOKit", kind = "framework")]
#[expect(unsafe_code, reason = "macOS IOKit framework FFI declarations")]
unsafe extern "C" {
   fn IOServiceMatching(name: *const c_char) -> *mut c_void;
   fn IOServiceGetMatchingServices(
      main_port: u32,
      matching: *mut c_void,
      existing: *mut u32,
   ) -> c_int;
   fn IOIteratorNext(iterator: u32) -> u32;
   fn IORegistryEntryCreateCFProperties(
      entry: u32,
      properties: *mut CfDictionaryRef,
      allocator: CfAllocatorRef,
      options: u32,
   ) -> c_int;
   fn IORegistryEntryGetChildEntry(entry: u32, plane: *const c_char, child: *mut u32) -> c_int;
   fn IOObjectRelease(object: u32) -> c_int;
}

#[link(name = "CoreFoundation", kind = "framework")]
#[expect(
   unsafe_code,
   reason = "macOS CoreFoundation framework FFI declarations"
)]
unsafe extern "C" {
   fn CFRelease(cf: CfTypeRef);
   fn CFGetTypeID(cf: CfTypeRef) -> usize;
   fn CFNumberGetTypeID() -> usize;
   fn CFStringGetTypeID() -> usize;
   fn CFDictionaryGetTypeID() -> usize;
   fn CFStringCreateWithCString(
      alloc: CfAllocatorRef,
      c_str: *const c_char,
      encoding: u32,
   ) -> CfStringRef;
   fn CFStringGetCString(
      the_string: CfStringRef,
      buffer: *mut c_char,
      buffer_size: isize,
      encoding: u32,
   ) -> u8;
   fn CFDictionaryGetValue(the_dict: CfDictionaryRef, key: CfTypeRef) -> CfTypeRef;
   fn CFNumberGetValue(number: CfTypeRef, the_type: isize, value_ptr: *mut c_void) -> u8;
}

struct IoObject(u32);

impl Drop for IoObject {
   #[expect(unsafe_code, reason = "releasing owned IOKit object handle")]
   fn drop(&mut self) {
      if self.0 != 0 {
         // SAFETY: `self.0` is an owned IOKit handle acquired from IOKit.
         let _ = unsafe { IOObjectRelease(self.0) };
      }
   }
}

struct CfRef(CfTypeRef);

impl Drop for CfRef {
   #[expect(unsafe_code, reason = "releasing owned CoreFoundation reference")]
   fn drop(&mut self) {
      if !self.0.is_null() {
         // SAFETY: `self.0` is an owned non-null CoreFoundation reference.
         unsafe {
            CFRelease(self.0);
         }
      }
   }
}

#[expect(unsafe_code, reason = "reading current Mach task port")]
fn mach_task_self_port() -> libc::mach_port_t {
   // SAFETY: `mach_task_self_` is initialized by dyld before `main`.
   unsafe { mach_task_self_ }
}

#[expect(unsafe_code, reason = "sysctlbyname C string query via libc")]
fn sysctl_string(name: &CStr) -> Option<String> {
   let mut len = 0_usize;
   // SAFETY: queries required byte length for `name`.
   let size_rc = unsafe {
      libc::sysctlbyname(
         name.as_ptr(),
         ptr::null_mut(),
         &raw mut len,
         ptr::null_mut(),
         0,
      )
   };
   if size_rc != 0_i32 || len == 0 {
      return None;
   }
   let mut buf = vec![0_u8; len];
   // SAFETY: `buf` is allocated with `len` writable bytes.
   let read_rc = unsafe {
      libc::sysctlbyname(
         name.as_ptr(),
         buf.as_mut_ptr().cast(),
         &raw mut len,
         ptr::null_mut(),
         0,
      )
   };
   if read_rc != 0_i32 {
      return None;
   }
   buf.truncate(len);
   while buf.last() == Some(&0) {
      let _ = buf.pop();
   }
   non_empty_trimmed(&String::from_utf8(buf).ok()?)
}

#[expect(unsafe_code, reason = "sysctlbyname typed POD query via libc")]
fn sysctl_val<Val>(name: &CStr) -> Option<Val>
where
   Val: Copy,
{
   let mut out = MaybeUninit::<Val>::uninit();
   let mut len = size_of::<Val>();
   // SAFETY: `out` is sized for `Val` and `len` is `size_of::<Val>()`.
   let rc = unsafe {
      libc::sysctlbyname(
         name.as_ptr(),
         out.as_mut_ptr().cast(),
         &raw mut len,
         ptr::null_mut(),
         0,
      )
   };
   if rc != 0_i32 || len != size_of::<Val>() {
      return None;
   }
   // SAFETY: `sysctlbyname` wrote `size_of::<Val>()` initialized bytes.
   Some(unsafe { out.assume_init() })
}

fn boot_time_epoch() -> Option<u64> {
   let tv = sysctl_val::<libc::timeval>(c"kern.boottime")?;
   u64::try_from(tv.tv_sec).ok()
}

#[expect(clippy::unnecessary_wraps, reason = "matches linux probe signature")]
pub fn collect_hello() -> Result<HostInfo> {
   let hostname = local_hostname().unwrap_or_else(|| String::from("localhost"));
   let cpu_model = sysctl_string(c"machdep.cpu.brand_string")
      .or_else(|| sysctl_string(c"hw.model"))
      .unwrap_or_else(|| consts::ARCH.to_owned());
   let cpu_cores = sysctl_val::<u32>(c"hw.ncpu")
      .and_then(|val| usize::try_from(val).ok())
      .unwrap_or(1)
      .max(1);
   let mem_total_bytes = sysctl_val::<u64>(c"hw.memsize").unwrap_or(0);
   let page_size = sysctl_val::<u64>(c"hw.pagesize").unwrap_or(0x4000);
   Ok(HostInfo {
      os: OsKind::Darwin,
      arch: consts::ARCH.to_owned(),
      hostname,
      cpu_model,
      cpu_cores,
      mem_total_bytes,
      page_size,
      boot_time_epoch: boot_time_epoch(),
   })
}

#[expect(clippy::unnecessary_wraps, reason = "matches linux probe signature")]
pub fn collect_frame(seq: u64, interval_ms: u64, cache: &mut LocalProbeCache) -> Result<RawFrame> {
   let cpu = collect_cpu();
   let cpu_freq_khz = sysctl_val::<u64>(c"hw.cpufrequency")
      .or_else(|| sysctl_val::<u64>(c"hw.cpufrequency_max"))
      .and_then(|hz| hz.checked_div(1000))
      .filter(|&khz| khz > 0);
   let mem_total = sysctl_val::<u64>(c"hw.memsize").unwrap_or(0);
   let page_size = sysctl_val::<u64>(c"hw.pagesize").unwrap_or(0x4000);
   let mem = collect_mem(mem_total, page_size);
   let load = collect_load();
   let net = collect_net();
   let disks = collect_disks();
   if should_refresh(seq, interval_ms, 2000) {
      cache.mounts = collect_mounts();
   }
   if should_refresh(seq, interval_ms, 1000) {
      cache.gpus = collect_gpus();
   }
   if should_refresh(seq, interval_ms, 500) {
      cache.procs = collect_procs(cache);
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
      sensors: Vec::new(),
      gpus: cache.gpus.clone(),
      procs: cache.procs.clone(),
   })
}

#[expect(unsafe_code, reason = "Mach host_processor_info per-core CPU ticks")]
#[expect(
   deprecated,
   reason = "avoid extra mach2 crate for libSystem Mach calls"
)]
fn collect_cpu() -> Option<RawCpuSample> {
   let mut cpu_count: libc::natural_t = 0;
   let mut info_ptr: libc::processor_info_array_t = ptr::null_mut();
   let mut info_cnt: libc::mach_msg_type_number_t = 0;
   // SAFETY: returns the process's host name port.
   let host = unsafe { libc::mach_host_self() };
   // SAFETY: queries `PROCESSOR_CPU_LOAD_INFO` into valid out-parameters.
   let kr = unsafe {
      libc::host_processor_info(
         host,
         libc::PROCESSOR_CPU_LOAD_INFO,
         &raw mut cpu_count,
         &raw mut info_ptr,
         &raw mut info_cnt,
      )
   };
   if kr != libc::KERN_SUCCESS || info_ptr.is_null() {
      return None;
   }
   let stride = usize::try_from(libc::CPU_STATE_MAX).unwrap_or(4);
   let count = usize::try_from(cpu_count).unwrap_or(0);
   let info_len = usize::try_from(info_cnt).unwrap_or(0);
   // SAFETY: Mach allocated `info_len` elements of `integer_t` at `info_ptr`.
   let data = unsafe { slice::from_raw_parts(info_ptr, info_len) };

   let idx_user = usize::try_from(libc::CPU_STATE_USER).unwrap_or(0);
   let idx_sys = usize::try_from(libc::CPU_STATE_SYSTEM).unwrap_or(1);
   let idx_idle = usize::try_from(libc::CPU_STATE_IDLE).unwrap_or(2);
   let idx_nice = usize::try_from(libc::CPU_STATE_NICE).unwrap_or(3);

   let mut total = RawCpuTicks::default();
   let mut cores = Vec::with_capacity(count);
   for core in 0..count {
      let base = core.saturating_mul(stride);
      if base + stride > data.len() {
         break;
      }
      let ticks = RawCpuTicks {
         user:    u64::from(data[base + idx_user].cast_unsigned()),
         nice:    u64::from(data[base + idx_nice].cast_unsigned()),
         system:  u64::from(data[base + idx_sys].cast_unsigned()),
         idle:    u64::from(data[base + idx_idle].cast_unsigned()),
         iowait:  0,
         irq:     0,
         softirq: 0,
         steal:   0,
      };
      total.user = total.user.saturating_add(ticks.user);
      total.nice = total.nice.saturating_add(ticks.nice);
      total.system = total.system.saturating_add(ticks.system);
      total.idle = total.idle.saturating_add(ticks.idle);
      cores.push(ticks);
   }

   let alloc_bytes = info_len.saturating_mul(size_of::<libc::integer_t>());
   let task_port = mach_task_self_port();
   // SAFETY: frees the VM allocation returned by `host_processor_info`.
   let _ = unsafe { libc::vm_deallocate(task_port, info_ptr as libc::vm_address_t, alloc_bytes) };

   (!cores.is_empty()).then_some(RawCpuSample::Ticks { total, cores })
}

#[expect(unsafe_code, reason = "Mach host_statistics64 VM memory query")]
#[expect(
   deprecated,
   reason = "avoid extra mach2 crate for libSystem Mach calls"
)]
fn collect_mem(mem_total: u64, page_size: u64) -> Option<RawMemSample> {
   let mut vm = MaybeUninit::<libc::vm_statistics64>::zeroed();
   let mut count = libc::HOST_VM_INFO64_COUNT;
   // SAFETY: returns the process's host name port.
   let host = unsafe { libc::mach_host_self() };
   // SAFETY: `vm` holds `HOST_VM_INFO64_COUNT` `integer_t` words.
   let kr = unsafe {
      libc::host_statistics64(
         host,
         libc::HOST_VM_INFO64,
         vm.as_mut_ptr().cast::<libc::integer_t>(),
         &raw mut count,
      )
   };
   if kr != libc::KERN_SUCCESS {
      return None;
   }
   // SAFETY: `host_statistics64` returned `KERN_SUCCESS`.
   let stat = unsafe { vm.assume_init() };
   let (swap_total_bytes, swap_used_bytes) = sysctl_val::<libc::xsw_usage>(c"vm.swapusage")
      .map_or((0, 0), |swap| (swap.xsu_total, swap.xsu_used));
   Some(RawMemSample::Darwin {
      total_bytes: mem_total,
      page_size: if page_size == 0 { 0x4000 } else { page_size },
      active_pages: u64::from(stat.active_count),
      wired_pages: u64::from(stat.wire_count),
      compressed_pages: u64::from(stat.compressor_page_count),
      inactive_pages: u64::from(stat.inactive_count),
      speculative_pages: u64::from(stat.speculative_count),
      free_pages: u64::from(stat.free_count),
      swap_total_bytes,
      swap_used_bytes,
   })
}

#[expect(unsafe_code, reason = "BSD getloadavg syscall via libc")]
fn collect_load() -> Option<RawLoadAvg> {
   let mut avgs = [0.0_f64; 3];
   // SAFETY: `avgs` has space for 3 `c_double` entries.
   let count = unsafe { libc::getloadavg(avgs.as_mut_ptr().cast::<c_double>(), 3) };
   if count < 3_i32 {
      return None;
   }
   let to_hundredths = |val: f64| -> u32 {
      if !val.is_finite() || val <= 0.0_f64 {
         return 0;
      }
      parse_scaled_decimal(&format!("{val:.2}"), 2)
         .and_then(|scaled| u32::try_from(scaled).ok())
         .unwrap_or(0)
   };
   let uptime_secs = boot_time_epoch().and_then(|boot| {
      let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
      Some(now.saturating_sub(boot))
   });
   Some(RawLoadAvg {
      one_hundredths: to_hundredths(avgs[0]),
      five_hundredths: to_hundredths(avgs[1]),
      fifteen_hundredths: to_hundredths(avgs[2]),
      uptime_secs,
   })
}

#[expect(
   unsafe_code,
   reason = "BSD NET_RT_IFLIST2 64-bit interface counters via sysctl"
)]
fn collect_net() -> Vec<RawNetDev> {
   let mut mib = [
      libc::CTL_NET,
      libc::PF_ROUTE,
      0_i32,
      0_i32,
      libc::NET_RT_IFLIST2,
      0_i32,
   ];
   let mut len = 0_usize;
   // SAFETY: queries required buffer size for routing interface table.
   let size_rc = unsafe {
      libc::sysctl(
         mib.as_mut_ptr(),
         6,
         ptr::null_mut(),
         &raw mut len,
         ptr::null_mut(),
         0,
      )
   };
   if size_rc != 0_i32 || len == 0 {
      return Vec::new();
   }
   let mut buf = vec![0_u8; len];
   // SAFETY: `buf` is allocated with `len` writable bytes.
   let read_rc = unsafe {
      libc::sysctl(
         mib.as_mut_ptr(),
         6,
         buf.as_mut_ptr().cast(),
         &raw mut len,
         ptr::null_mut(),
         0,
      )
   };
   if read_rc != 0_i32 {
      return Vec::new();
   }
   buf.truncate(len);

   let mut devs = Vec::new();
   let mut offset = 0_usize;
   while offset + size_of::<libc::if_msghdr2>() <= buf.len() {
      let hdr_ptr = buf[offset..].as_ptr().cast::<libc::if_msghdr2>();
      // SAFETY: bounds checked above; routing messages may be unaligned.
      let hdr = unsafe { ptr::read_unaligned(hdr_ptr) };
      let msglen = usize::from(hdr.ifm_msglen);
      if msglen == 0 || offset + msglen > buf.len() {
         break;
      }
      if i32::from(hdr.ifm_type) == libc::RTM_IFINFO2 {
         let mut name_buf = [0_i8; libc::IF_NAMESIZE + 1];
         // SAFETY: `name_buf` is at least `IF_NAMESIZE` bytes.
         let name_ptr = unsafe {
            libc::if_indextoname(
               c_uint::from(hdr.ifm_index),
               name_buf.as_mut_ptr().cast::<c_char>(),
            )
         };
         if !name_ptr.is_null() {
            // SAFETY: `if_indextoname` NUL-terminates `name_buf` on non-null
            // return.
            let cstr = unsafe { CStr::from_ptr(name_ptr) };
            if let Ok(name) = cstr.to_str()
               && !name.is_empty()
            {
               devs.push(RawNetDev {
                  name:       name.to_owned(),
                  rx_bytes:   hdr.ifm_data.ifi_ibytes,
                  tx_bytes:   hdr.ifm_data.ifi_obytes,
                  rx_packets: hdr.ifm_data.ifi_ipackets,
                  tx_packets: hdr.ifm_data.ifi_opackets,
               });
            }
         }
      }
      offset += msglen;
   }
   devs
}

#[expect(unsafe_code, reason = "BSD getfsstat mount enumeration via libc")]
fn collect_mounts() -> Vec<RawMount> {
   // SAFETY: null buffer queries mounted filesystem count.
   let count = unsafe { libc::getfsstat(ptr::null_mut(), 0, libc::MNT_NOWAIT) };
   let Ok(count_usize) = usize::try_from(count) else {
      return Vec::new();
   };
   if count_usize == 0 {
      return Vec::new();
   }
   let mut stats = vec![MaybeUninit::<libc::statfs>::zeroed(); count_usize];
   let Ok(byte_len) = c_int::try_from(count_usize.saturating_mul(size_of::<libc::statfs>())) else {
      return Vec::new();
   };
   // SAFETY: `stats` has `byte_len` writable bytes.
   let filled = unsafe { libc::getfsstat(stats.as_mut_ptr().cast(), byte_len, libc::MNT_NOWAIT) };
   let filled_usize = usize::try_from(filled).unwrap_or(0).min(count_usize);

   let mut mounts = Vec::with_capacity(filled_usize);
   for entry in stats.into_iter().take(filled_usize) {
      // SAFETY: `getfsstat` initialized the first `filled_usize` entries.
      let stat = unsafe { entry.assume_init() };
      if stat.f_blocks == 0 {
         continue;
      }
      let Some(device) = c_array_str(&stat.f_mntfromname) else {
         continue;
      };
      let Some(mount_point) = c_array_str(&stat.f_mntonname) else {
         continue;
      };
      let fs_type = c_array_str(&stat.f_fstypename).unwrap_or_default();
      if mount_point != "/"
         && (is_pseudo_mount(&device, &mount_point) || is_pseudo_mount(&fs_type, &mount_point))
      {
         continue;
      }
      let block = u64::from(stat.f_bsize);
      mounts.push(RawMount {
         mount_point,
         device,
         total_bytes: stat.f_blocks.saturating_mul(block),
         used_bytes: stat
            .f_blocks
            .saturating_sub(stat.f_bfree)
            .saturating_mul(block),
         avail_bytes: stat.f_bavail.saturating_mul(block),
      });
   }
   mounts
}

#[expect(unsafe_code, reason = "Mach timebase ratio query via libc")]
#[expect(
   deprecated,
   reason = "avoid extra mach2 crate for libSystem Mach calls"
)]
fn mach_timebase() -> (u64, u64) {
   static TIMEBASE: OnceLock<(u64, u64)> = OnceLock::new();
   *TIMEBASE.get_or_init(|| {
      let mut info = libc::mach_timebase_info { numer: 1, denom: 1 };
      // SAFETY: `info` is a writable `mach_timebase_info` out-struct.
      let rc = unsafe { libc::mach_timebase_info(&raw mut info) };
      if rc == 0_i32 && info.denom > 0 {
         (u64::from(info.numer), u64::from(info.denom))
      } else {
         (1, 1)
      }
   })
}

#[expect(
   unsafe_code,
   reason = "libproc process enumeration and inspection via libc"
)]
fn collect_procs(cache: &mut LocalProbeCache) -> Vec<RawProc> {
   // SAFETY: null buffer queries required byte count for all PIDs.
   let bytes_needed = unsafe { libc::proc_listallpids(ptr::null_mut(), 0) };
   let Ok(needed_usize) = usize::try_from(bytes_needed) else {
      return Vec::new();
   };
   let cap = (needed_usize / size_of::<libc::pid_t>()).saturating_add(32);
   let mut pids = vec![0_i32; cap];
   let Ok(buf_bytes) = c_int::try_from(cap.saturating_mul(size_of::<libc::pid_t>())) else {
      return Vec::new();
   };
   // SAFETY: `pids` holds `buf_bytes` writable bytes.
   let count = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), buf_bytes) };
   let Ok(pid_count) = usize::try_from(count) else {
      return Vec::new();
   };

   let (tb_numer, tb_denom) = mach_timebase();
   let now = Instant::now();
   let info_size = c_int::try_from(size_of::<libc::proc_taskallinfo>()).unwrap_or(0_i32);
   let mut next_prev = HashMap::with_capacity(pid_count);
   let mut procs = Vec::with_capacity(pid_count);

   for &raw_pid in pids.iter().take(pid_count) {
      let Ok(pid) = u32::try_from(raw_pid) else {
         continue;
      };
      if pid == 0 {
         continue;
      }
      let mut info = MaybeUninit::<libc::proc_taskallinfo>::zeroed();
      // SAFETY: `info` is sized for `proc_taskallinfo`.
      let ret = unsafe {
         libc::proc_pidinfo(
            raw_pid,
            libc::PROC_PIDTASKALLINFO,
            0,
            info.as_mut_ptr().cast(),
            info_size,
         )
      };
      if ret != info_size {
         continue;
      }
      // SAFETY: `proc_pidinfo` returned `info_size`.
      let all = unsafe { info.assume_init() };
      let total_mach = all
         .ptinfo
         .pti_total_user
         .saturating_add(all.ptinfo.pti_total_system);
      let total_ns = u64::try_from(
         u128::from(total_mach).saturating_mul(u128::from(tb_numer)) / u128::from(tb_denom),
      )
      .unwrap_or(u64::MAX);

      let cpu_tenths = cache.prev_proc_cpu.get(&pid).map_or(0, |prev| {
         let elapsed_ns = now.saturating_duration_since(prev.sampled_at).as_nanos();
         let delta_ns = u128::from(total_ns.saturating_sub(prev.total_units));
         delta_ns
            .saturating_mul(1000)
            .checked_div(elapsed_ns)
            .map_or(0, |tenths| u32::try_from(tenths).unwrap_or(u32::MAX))
      });
      next_prev.insert(pid, ProcCpuPrev {
         total_units: total_ns,
         sampled_at:  now,
      });

      let comm = c_array_str(&all.pbsd.pbi_name)
         .or_else(|| c_array_str(&all.pbsd.pbi_comm))
         .unwrap_or_else(|| format!("pid-{pid}"));
      let cmd = read_proc_args(raw_pid).unwrap_or_else(|| comm.clone());
      let state = match all.pbsd.pbi_status {
         1 => 'I',
         2 => 'R',
         4 => 'T',
         5 => 'Z',
         _ => 'S',
      };
      procs.push(RawProc {
         pid,
         ppid: all.pbsd.pbi_ppid,
         user: lookup_username(all.pbsd.pbi_uid, &mut cache.uid_names),
         state,
         threads: u32::try_from(all.ptinfo.pti_threadnum).unwrap_or(1).max(1),
         cpu_tenths,
         rss_bytes: all.ptinfo.pti_resident_size,
         vsz_bytes: all.ptinfo.pti_virtual_size,
         comm,
         cmd,
      });
   }
   cache.prev_proc_cpu = next_prev;
   procs
}

#[expect(
   unsafe_code,
   reason = "BSD KERN_PROCARGS2 sysctl for process command line"
)]
fn read_proc_args(pid: libc::pid_t) -> Option<String> {
   let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
   let mut len = 0_usize;
   // SAFETY: queries buffer length for `KERN_PROCARGS2`.
   let size_rc = unsafe {
      libc::sysctl(
         mib.as_mut_ptr(),
         3,
         ptr::null_mut(),
         &raw mut len,
         ptr::null_mut(),
         0,
      )
   };
   if size_rc != 0_i32 || len <= size_of::<c_int>() {
      return None;
   }
   let mut buf = vec![0_u8; len];
   // SAFETY: `buf` is allocated with `len` writable bytes.
   let read_rc = unsafe {
      libc::sysctl(
         mib.as_mut_ptr(),
         3,
         buf.as_mut_ptr().cast(),
         &raw mut len,
         ptr::null_mut(),
         0,
      )
   };
   if read_rc != 0_i32 || len <= size_of::<c_int>() {
      return None;
   }
   buf.truncate(len);
   #[expect(
      clippy::host_endian_bytes,
      reason = "KERN_PROCARGS2 returns host-endian argc"
   )]
   let argc = c_int::from_ne_bytes(buf.get(..4)?.try_into().ok()?);
   if argc <= 0_i32 {
      return None;
   }
   let mut pos = 4_usize;
   while pos < buf.len() && buf[pos] != 0 {
      pos += 1;
   }
   while pos < buf.len() && buf[pos] == 0 {
      pos += 1;
   }
   let mut parts = Vec::new();
   for _ in 0_i32..argc {
      if pos >= buf.len() {
         break;
      }
      let start = pos;
      while pos < buf.len() && buf[pos] != 0 {
         pos += 1;
      }
      let arg = String::from_utf8_lossy(&buf[start..pos]);
      if !arg.is_empty() {
         parts.push(arg.into_owned());
      }
      pos += 1;
   }
   (!parts.is_empty()).then(|| parts.join(" "))
}

#[expect(unsafe_code, reason = "libproc PROC_PIDVNODEPATHINFO query via libc")]
pub fn collect_proc_cwd(pid: u32) -> Option<String> {
   let raw_pid = libc::pid_t::try_from(pid).ok()?;
   let mut info = MaybeUninit::<libc::proc_vnodepathinfo>::zeroed();
   let info_size = c_int::try_from(size_of::<libc::proc_vnodepathinfo>()).ok()?;
   // SAFETY: `info` is sized for `proc_vnodepathinfo`.
   let ret = unsafe {
      libc::proc_pidinfo(
         raw_pid,
         libc::PROC_PIDVNODEPATHINFO,
         0,
         info.as_mut_ptr().cast(),
         info_size,
      )
   };
   if ret != info_size {
      return None;
   }
   // SAFETY: `proc_pidinfo` returned `info_size`.
   let path_info = unsafe { info.assume_init() };
   // SAFETY: `vip_path` is a NUL-terminated path buffer inside `pvi_cdir`.
   let cstr = unsafe { CStr::from_ptr(path_info.pvi_cdir.vip_path.as_ptr().cast::<c_char>()) };
   non_empty_trimmed(cstr.to_str().ok()?)
}

fn c_array_str<const LEN: usize>(buf: &[c_char; LEN]) -> Option<String> {
   let bytes: Vec<u8> = buf
      .iter()
      .take_while(|&&ch| ch != 0)
      .map(|&ch| ch.cast_unsigned())
      .collect();
   non_empty_trimmed(&String::from_utf8(bytes).ok()?)
}

#[expect(unsafe_code, reason = "CoreFoundation UTF-8 string creation")]
fn cf_key(name: &CStr) -> Option<CfRef> {
   // SAFETY: `name` is a NUL-terminated UTF-8 string.
   let ptr =
      unsafe { CFStringCreateWithCString(ptr::null(), name.as_ptr(), K_CF_STRING_ENCODING_UTF8) };
   (!ptr.is_null()).then_some(CfRef(ptr))
}

#[expect(unsafe_code, reason = "CoreFoundation dictionary lookup")]
fn cf_dict_value(dict: CfDictionaryRef, key: &CStr) -> Option<CfTypeRef> {
   let cf_k = cf_key(key)?;
   // SAFETY: `dict` is a valid CFDictionaryRef and `cf_k.0` is a valid
   // CFStringRef.
   let val = unsafe { CFDictionaryGetValue(dict, cf_k.0) };
   (!val.is_null()).then_some(val)
}

#[expect(unsafe_code, reason = "CoreFoundation typed dictionary lookup")]
fn cf_dict_subdict(dict: CfDictionaryRef, key: &CStr) -> Option<CfDictionaryRef> {
   let val = cf_dict_value(dict, key)?;
   // SAFETY: `val` is a valid non-null CFTypeRef.
   let val_type = unsafe { CFGetTypeID(val) };
   // SAFETY: returns constant CoreFoundation dictionary type id.
   let dict_type = unsafe { CFDictionaryGetTypeID() };
   (val_type == dict_type).then_some(val)
}

#[expect(unsafe_code, reason = "CoreFoundation CFNumber extraction")]
fn cf_dict_u64(dict: CfDictionaryRef, key: &CStr) -> Option<u64> {
   let val = cf_dict_value(dict, key)?;
   // SAFETY: `val` is a valid non-null CFTypeRef.
   let val_type = unsafe { CFGetTypeID(val) };
   // SAFETY: returns constant CoreFoundation number type id.
   let num_type = unsafe { CFNumberGetTypeID() };
   if val_type != num_type {
      return None;
   }
   let mut out = 0_i64;
   // SAFETY: `val` is confirmed to be a CFNumber and `out` is a writable `i64`.
   let ok = unsafe { CFNumberGetValue(val, K_CF_NUMBER_SINT64_TYPE, (&raw mut out).cast()) };
   (ok != 0).then(|| u64::try_from(out).ok()).flatten()
}

#[expect(unsafe_code, reason = "CoreFoundation CFString extraction")]
fn cf_dict_string(dict: CfDictionaryRef, key: &CStr) -> Option<String> {
   let val = cf_dict_value(dict, key)?;
   // SAFETY: `val` is a valid non-null CFTypeRef.
   let val_type = unsafe { CFGetTypeID(val) };
   // SAFETY: returns constant CoreFoundation string type id.
   let str_type = unsafe { CFStringGetTypeID() };
   if val_type != str_type {
      return None;
   }
   let mut buf = [0_i8; 256];
   // SAFETY: `val` is confirmed to be a CFString and `buf` has 256 writable
   // bytes.
   let ok = unsafe {
      CFStringGetCString(
         val,
         buf.as_mut_ptr().cast::<c_char>(),
         256,
         K_CF_STRING_ENCODING_UTF8,
      )
   };
   if ok == 0 {
      return None;
   }
   buf[255] = 0;
   // SAFETY: `buf` is NUL-terminated at index 255.
   let cstr = unsafe { CStr::from_ptr(buf.as_ptr().cast::<c_char>()) };
   non_empty_trimmed(cstr.to_str().ok()?)
}

#[expect(unsafe_code, reason = "IOKit registry properties query")]
fn io_entry_props(entry: u32) -> Option<CfRef> {
   let mut props: CfDictionaryRef = ptr::null();
   // SAFETY: `entry` is a valid IOKit registry entry handle.
   let kr = unsafe { IORegistryEntryCreateCFProperties(entry, &raw mut props, ptr::null(), 0) };
   (kr == libc::KERN_SUCCESS && !props.is_null()).then_some(CfRef(props))
}

#[expect(unsafe_code, reason = "IOKit service iteration")]
fn io_matching_iter(class_name: &CStr) -> Option<IoObject> {
   // SAFETY: `class_name` is a NUL-terminated IOKit class name.
   let matching = unsafe { IOServiceMatching(class_name.as_ptr()) };
   if matching.is_null() {
      return None;
   }
   let mut iter = 0_u32;
   // SAFETY: `IOServiceGetMatchingServices` takes ownership of `matching`.
   let kr =
      unsafe { IOServiceGetMatchingServices(K_IO_MAIN_PORT_DEFAULT, matching, &raw mut iter) };
   (kr == libc::KERN_SUCCESS && iter != 0).then_some(IoObject(iter))
}

#[expect(unsafe_code, reason = "IOKit IOBlockStorageDriver disk I/O stats")]
fn collect_disks() -> Vec<RawDiskDev> {
   let Some(iter) = io_matching_iter(c"IOBlockStorageDriver") else {
      return Vec::new();
   };
   let mut disks = Vec::new();
   loop {
      // SAFETY: `iter.0` is an owned IOKit iterator.
      let driver_id = unsafe { IOIteratorNext(iter.0) };
      if driver_id == 0 {
         break;
      }
      let driver = IoObject(driver_id);
      let mut child_id = 0_u32;
      // SAFETY: queries direct IOService child (`IOMedia`) for BSD device name.
      let child_kr = unsafe {
         IORegistryEntryGetChildEntry(driver.0, c"IOService".as_ptr(), &raw mut child_id)
      };
      if child_kr != libc::KERN_SUCCESS || child_id == 0 {
         continue;
      }
      let media = IoObject(child_id);
      let Some(media_props) = io_entry_props(media.0) else {
         continue;
      };
      let Some(name) = cf_dict_string(media_props.0, c"BSD Name") else {
         continue;
      };
      let Some(driver_props) = io_entry_props(driver.0) else {
         continue;
      };
      let Some(stats) = cf_dict_subdict(driver_props.0, c"Statistics") else {
         continue;
      };
      let read_bytes = cf_dict_u64(stats, c"Bytes (Read)").unwrap_or(0);
      let write_bytes = cf_dict_u64(stats, c"Bytes (Write)").unwrap_or(0);
      let read_ns = cf_dict_u64(stats, c"Total Read Time (ns)").unwrap_or(0);
      let write_ns = cf_dict_u64(stats, c"Total Write Time (ns)").unwrap_or(0);
      disks.push(RawDiskDev {
         name,
         label: None,
         model: cf_dict_string(media_props.0, c"Model"),
         read_bytes,
         write_bytes,
         io_ms: read_ns.saturating_add(write_ns) / 1_000_000,
      });
   }
   disks.sort_by(|left, right| left.name.cmp(&right.name));
   disks
}

#[expect(unsafe_code, reason = "IOKit IOAccelerator GPU stats")]
fn collect_gpus() -> Vec<RawGpu> {
   let Some(iter) = io_matching_iter(c"IOAccelerator") else {
      return Vec::new();
   };
   let mut gpus = Vec::new();
   let mut index = 0_u32;
   loop {
      // SAFETY: `iter.0` is an owned IOKit iterator.
      let entry_id = unsafe { IOIteratorNext(iter.0) };
      if entry_id == 0 {
         break;
      }
      let entry = IoObject(entry_id);
      let Some(props) = io_entry_props(entry.0) else {
         continue;
      };
      let Some(perf) = cf_dict_subdict(props.0, c"PerformanceStatistics") else {
         continue;
      };
      let name = cf_dict_string(props.0, c"model").unwrap_or_else(|| String::from("Apple GPU"));
      let lower = name.to_ascii_lowercase();
      let vendor = if lower.contains("amd") || lower.contains("radeon") {
         GpuVendor::Amd
      } else if lower.contains("intel") {
         GpuVendor::Intel
      } else if lower.contains("nvidia") {
         GpuVendor::Nvidia
      } else {
         GpuVendor::Apple
      };
      let busy_tenths = cf_dict_u64(perf, c"Device Utilization %")
         .and_then(|pct| u16::try_from(pct.saturating_mul(10)).ok());
      let vram_used_bytes =
         cf_dict_u64(perf, c"In use system memory").or_else(|| cf_dict_u64(perf, c"vramUsedBytes"));
      let vram_total_bytes = cf_dict_u64(perf, c"Alloc system memory").or_else(|| {
         let free = cf_dict_u64(perf, c"vramFreeBytes")?;
         vram_used_bytes.map(|used| used.saturating_add(free))
      });
      gpus.push(RawGpu {
         index,
         name,
         vendor,
         power_state: GpuPowerState::Active,
         busy_tenths,
         vram_used_bytes,
         vram_total_bytes,
         temp_milli: None,
         power_milliwatts: None,
      });
      index += 1;
   }
   gpus
}
