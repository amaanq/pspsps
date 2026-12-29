use std::{
   collections::HashMap,
   ffi::CStr,
   hash::BuildHasher,
   mem::MaybeUninit,
   ptr,
   time::Instant,
};

#[cfg(target_os = "macos")] use super::darwin;
#[cfg(target_os = "linux")] use super::linux;
use crate::{
   error::Result,
   parser::DiskMeta,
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

#[derive(Debug, Clone, Copy)]
pub struct ProcCpuPrev {
   pub total_units: u64,
   pub sampled_at:  Instant,
}

#[derive(Default)]
pub struct LocalProbeCache {
   pub disk_labels:   HashMap<String, DiskMeta>,
   pub mounts:        Vec<RawMount>,
   pub sensors:       Vec<RawSensor>,
   pub gpus:          Vec<RawGpu>,
   pub procs:         Vec<RawProc>,
   pub uid_names:     HashMap<u32, String>,
   pub prev_proc_cpu: HashMap<u32, ProcCpuPrev>,
}

#[must_use]
pub const fn should_refresh(seq: u64, interval_ms: u64, period_ms: u64) -> bool {
   let every = period_ms.div_ceil(if interval_ms == 0 {
      MIN_INTERVAL_MS
   } else {
      interval_ms
   });
   let step = if every == 0 { 1 } else { every };
   seq <= 1 || seq.is_multiple_of(step)
}

#[must_use]
#[expect(unsafe_code, reason = "POSIX gethostname syscall via libc")]
pub fn local_hostname() -> Option<String> {
   let mut buf = [0_i8; 256];
   // SAFETY: `buf` is writable for `buf.len()` bytes.
   let status = unsafe { libc::gethostname(buf.as_mut_ptr().cast::<libc::c_char>(), buf.len()) };
   if status != 0_i32 {
      return None;
   }
   buf[255] = 0;
   // SAFETY: `buf` is explicitly NUL-terminated at index 255.
   let cstr = unsafe { CStr::from_ptr(buf.as_ptr().cast::<libc::c_char>()) };
   non_empty_trimmed(cstr.to_str().ok()?)
}

#[must_use]
#[expect(unsafe_code, reason = "POSIX getpwuid_r lookup via libc")]
pub fn lookup_username<Hasher>(uid: u32, cache: &mut HashMap<u32, String, Hasher>) -> String
where
   Hasher: BuildHasher,
{
   if let Some(name) = cache.get(&uid) {
      return name.clone();
   }
   let resolved = (|| -> Option<String> {
      let mut pwd = MaybeUninit::<libc::passwd>::uninit();
      let mut result: *mut libc::passwd = ptr::null_mut();
      let mut buf = vec![0_u8; 1024];
      // SAFETY: all buffers and out-pointers remain valid for the duration of
      // the call.
      let rc = unsafe {
         libc::getpwuid_r(
            uid,
            pwd.as_mut_ptr(),
            buf.as_mut_ptr().cast::<libc::c_char>(),
            buf.len(),
            &raw mut result,
         )
      };
      if rc != 0_i32 || result.is_null() {
         return None;
      }
      // SAFETY: `getpwuid_r` returned 0 with non-null `result`.
      let pwd_ref = unsafe { pwd.assume_init_ref() };
      if pwd_ref.pw_name.is_null() {
         return None;
      }
      // SAFETY: `pw_name` points to a NUL-terminated string inside `buf`.
      let name = unsafe { CStr::from_ptr(pwd_ref.pw_name) };
      non_empty_trimmed(name.to_str().ok()?)
   })()
   .unwrap_or_else(|| uid.to_string());
   cache.insert(uid, resolved.clone());
   resolved
}

#[must_use]
pub fn non_empty_trimmed(text: &str) -> Option<String> {
   let trimmed = text.trim();
   if trimmed.is_empty() {
      None
   } else {
      Some(trimmed.to_owned())
   }
}

/// Collects static hardware and OS metadata for the local host.
///
/// # Errors
/// Returns an error if the current OS is unsupported or host metadata cannot be
/// read.
pub fn collect_local_hello() -> Result<HostInfo> {
   #[cfg(target_os = "linux")]
   {
      linux::collect_hello()
   }
   #[cfg(target_os = "macos")]
   {
      darwin::collect_hello()
   }
   #[cfg(not(any(target_os = "linux", target_os = "macos")))]
   {
      Err(crate::error::Error::Io {
         action: "probe local host",
         cause:  std::io::Error::new(std::io::ErrorKind::Unsupported, "unsupported OS"),
      })
   }
}

/// Collects a single telemetry frame for the local host.
///
/// # Errors
/// Returns an error if the current OS is unsupported or local telemetry cannot
/// be read.
pub fn collect_local_frame(
   seq: u64,
   interval_ms: u64,
   cache: &mut LocalProbeCache,
) -> Result<RawFrame> {
   #[cfg(target_os = "linux")]
   {
      linux::collect_frame(seq, interval_ms, cache)
   }
   #[cfg(target_os = "macos")]
   {
      darwin::collect_frame(seq, interval_ms, cache)
   }
   #[cfg(not(any(target_os = "linux", target_os = "macos")))]
   {
      let _ = (seq, interval_ms, cache);
      Err(crate::error::Error::Io {
         action: "probe local frame",
         cause:  std::io::Error::new(std::io::ErrorKind::Unsupported, "unsupported OS"),
      })
   }
}

#[must_use]
pub fn collect_local_proc_cwd(pid: u32) -> Option<String> {
   #[cfg(target_os = "linux")]
   {
      linux::collect_proc_cwd(pid)
   }
   #[cfg(target_os = "macos")]
   {
      darwin::collect_proc_cwd(pid)
   }
   #[cfg(not(any(target_os = "linux", target_os = "macos")))]
   {
      let _ = pid;
      None
   }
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
      .replace("@PSPSPS_INTERVAL_MS@", &clamped.to_string())
      .replace("@PSPSPS_SLEEP@", &sleep_command)
      .replace("@PSPSPS_PROC_EVERY@", &proc_every.to_string())
      .replace("@PSPSPS_MED_EVERY@", &med_every.to_string())
      .replace("@PSPSPS_SLOW_EVERY@", &slow_every.to_string())
      .replace("@PSPSPS_LABEL_EVERY@", &label_every.to_string())
}

#[must_use]
pub fn cwd_probe_command(os_kind: OsKind, pid: u32) -> String {
   match os_kind {
      OsKind::Linux => format!("readlink /proc/{pid}/cwd 2>/dev/null"),
      OsKind::Darwin => {
         format!(
            "PSPSPS_BIN=$(command -v pspsps 2>/dev/null || ([ -x \
             /run/current-system/sw/bin/pspsps ] && echo /run/current-system/sw/bin/pspsps)); if \
             [ -n \"$PSPSPS_BIN\" ]; then if [ \"$(id -u)\" -ne 0 ] && sudo -n -l \"$PSPSPS_BIN\" \
             --probe-cwd {pid} >/dev/null 2>&1; then exec sudo -n \"$PSPSPS_BIN\" --probe-cwd \
             {pid}; fi; exec \"$PSPSPS_BIN\" --probe-cwd {pid}; fi; lsof -a -d cwd -Fn -p {pid} \
             2>/dev/null | sed -n 's/^n//p' | head -n 1"
         )
      },
   }
}

fn format_sleep_command(interval_ms: u64) -> String {
   let clamped_ms = interval_ms.max(MIN_INTERVAL_MS);
   let whole_seconds = clamped_ms.div_euclid(1000);
   let fractional_ms = clamped_ms.rem_euclid(1000);
   let fallback = whole_seconds.max(1);
   format!("sleep {whole_seconds}.{fractional_ms:03} 2>/dev/null || sleep {fallback}")
}

const SCRIPT_TEMPLATE: &str = r#"PSPSPS_BIN=$(command -v pspsps 2>/dev/null || ([ -x /run/current-system/sw/bin/pspsps ] && echo /run/current-system/sw/bin/pspsps))
if [ -n "$PSPSPS_BIN" ]; then
   if [ "$(uname -s)" = "Darwin" ] && [ "$(id -u)" -ne 0 ] && sudo -n -l "$PSPSPS_BIN" --probe --interval-ms @PSPSPS_INTERVAL_MS@ >/dev/null 2>&1; then
      exec sudo -n "$PSPSPS_BIN" --probe --interval-ms @PSPSPS_INTERVAL_MS@
   fi
   exec "$PSPSPS_BIN" --probe --interval-ms @PSPSPS_INTERVAL_MS@
fi
OS=$(uname -s)
PROC_EVERY=@PSPSPS_PROC_EVERY@
MED_EVERY=@PSPSPS_MED_EVERY@
SLOW_EVERY=@PSPSPS_SLOW_EVERY@
LABEL_EVERY=@PSPSPS_LABEL_EVERY@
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
      top -l 2 -n 0 -s 0 2>/dev/null | grep '^CPU usage:' | tail -n 1 || iostat -n 0 -c 2 -w 1 2>/dev/null | tail -n 1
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
      if [ "$SEQ" -eq 1 ] || [ $((SEQ % MED_EVERY)) -eq 0 ]; then
         echo "@GPU"
         ioreg -r -d 1 -w 0 -c IOAccelerator 2>/dev/null | awk '
            BEGIN { idx = 0; model = ""; util = "-"; used = "-"; alloc = "-" }
            /"model" = "/ {
               s = $0; sub(/.*"model" = "/, "", s); sub(/".*/, "", s); model = s
            }
            /"PerformanceStatistics" = / {
               s = $0
               if (match(s, /"Device Utilization %"=([0-9]+)/)) {
                  u = substr(s, RSTART, RLENGTH); sub(/.*=/, "", u); util = u * 10
               }
               if (match(s, /"In use system memory"=([0-9]+)/)) {
                  m = substr(s, RSTART, RLENGTH); sub(/.*=/, "", m); used = m
               }
               if (match(s, /"Alloc system memory"=([0-9]+)/)) {
                  a = substr(s, RSTART, RLENGTH); sub(/.*=/, "", a); alloc = a
               }
               if (model == "") model = "Apple GPU"
               printf "%d\tapple\tactive\t%s\t%s\t%s\t%s\t-\t-\n", idx, model, util, used, alloc
               idx++; model = ""; util = "-"; used = "-"; alloc = "-"
            }
         '
      fi
      if [ "$SEQ" -eq 1 ] || [ $((SEQ % SLOW_EVERY)) -eq 0 ]; then
         echo "@MOUNTS"
         df -kP 2>/dev/null
      fi
      if [ "$SEQ" -eq 1 ] || [ $((SEQ % PROC_EVERY)) -eq 0 ]; then
         echo "@PROC_DARWIN"
         ps -axo pid=,ppid=,user=,state=,pcpu=,rss=,vsz=,etime=,args= 2>/dev/null
      fi
      echo "@END $SEQ"
      @PSPSPS_SLEEP@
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
               if [ -z "$label" ]; then label=${inp##*/}; label=${label%_input}; fi
               val=; read -r val < "$inp" 2>/dev/null
               [ -n "$val" ] && printf '%s\t%s\t%s\n' "$chip" "$label" "$val" && sensor_found=1
            done
         done
         if [ "$sensor_found" -eq 0 ]; then
            for tz in /sys/class/thermal/thermal_zone*; do
               [ -r "$tz/temp" ] || continue
               ttype=; [ -r "$tz/type" ] && read -r ttype < "$tz/type" 2>/dev/null
               [ -n "$ttype" ] || ttype=thermal
               val=; read -r val < "$tz/temp" 2>/dev/null
               [ -n "$val" ] && printf '%s\t%s\t%s\n' "$ttype" "${tz##*/thermal_}" "$val"
            done
         fi
         echo "@GPU"
         for card in /sys/class/drm/card[0-9]*; do
            base=${card##*/}
            case "$base" in *-*) continue;; esac
            [ -d "$card/device" ] || continue
            vhex=; [ -r "$card/device/vendor" ] && read -r vhex < "$card/device/vendor" 2>/dev/null
            case "$vhex" in
               0x1002|0X1002) vend=amd;;
               0x8086|0X8086) vend=intel;;
               0x10de|0x10DE|0X10de|0X10DE) vend=nvidia;;
               *) [ -r "$card/device/gpu_busy_percent" ] || continue; vend=other;;
            esac
            [ "$vend" = "nvidia" ] && [ "$have_nvidia_smi" -eq 1 ] && continue
            idx=${base#card}
            rstat=; [ -r "$card/device/power/runtime_status" ] && read -r rstat < "$card/device/power/runtime_status" 2>/dev/null
            if [ "$rstat" = "suspended" ]; then
               printf '%s\t%s\tsuspended\t%s\t-\t-\t-\t-\t-\n' "$idx" "$vend" "$base"
               continue
            fi
            gname=
            [ -r "$card/device/product_name" ] && read -r gname < "$card/device/product_name" 2>/dev/null
            [ -n "$gname" ] || { [ -r "$card/device/marketing_name" ] && read -r gname < "$card/device/marketing_name" 2>/dev/null; }
            if [ -z "$gname" ]; then
               dhex=; [ -r "$card/device/device" ] && read -r dhex < "$card/device/device" 2>/dev/null
               [ -n "$dhex" ] && gname="pci:${vhex}:${dhex}"
            fi
            [ -n "$gname" ] || gname="$base"
            busy=-; if [ -r "$card/device/gpu_busy_percent" ] && read -r bval < "$card/device/gpu_busy_percent" 2>/dev/null && [ -n "$bval" ]; then busy=$((bval * 10)); fi
            vused=-; [ -r "$card/device/mem_info_vram_used" ] && read -r vused < "$card/device/mem_info_vram_used" 2>/dev/null; [ -n "$vused" ] || vused=-
            vtot=-; [ -r "$card/device/mem_info_vram_total" ] && read -r vtot < "$card/device/mem_info_vram_total" 2>/dev/null; [ -n "$vtot" ] || vtot=-
            gtemp=-; gpow=-
            for ghw in "$card"/device/hwmon/hwmon*; do
               [ -d "$ghw" ] || continue
               [ -r "$ghw/temp1_input" ] && read -r gtemp < "$ghw/temp1_input" 2>/dev/null
               if [ -r "$ghw/power1_average" ] && read -r pval < "$ghw/power1_average" 2>/dev/null && [ -n "$pval" ]; then
                  gpow=$((pval / 1000))
               elif [ -r "$ghw/power1_input" ] && read -r pval < "$ghw/power1_input" 2>/dev/null && [ -n "$pval" ]; then
                  gpow=$((pval / 1000))
               fi
               break
            done
            [ -n "$gtemp" ] || gtemp=-
            [ -n "$gpow" ] || gpow=-
            printf '%s\t%s\tactive\t%s\t%s\t%s\t%s\t%s\t%s\n' "$idx" "$vend" "$gname" "$busy" "$vused" "$vtot" "$gtemp" "$gpow"
         done
         if [ "$have_nvidia_smi" -eq 1 ]; then
            nvidia-smi --query-gpu=index,name,utilization.gpu,memory.used,memory.total,temperature.gpu,power.draw --format=csv,noheader,nounits 2>/dev/null | awk -F', ' '{printf "%s\tnvidia\tactive\t%s\t%.0f\t%.0f\t%.0f\t%.0f\t%.0f\n",$1,$2,$3*10,$4*1048576,$5*1048576,$6*1000,$7*1000}'
         fi
      fi
      if [ "$SEQ" -eq 1 ] || [ $((SEQ % PROC_EVERY)) -eq 0 ]; then
         echo "@PROC"
         ps -eo pid=,ppid=,user:16=,stat=,nlwp=,pcpu=,rss=,vsz=,etime=,args= 2>/dev/null || ps -eo pid=,ppid=,user:16=,stat=,pcpu=,rss=,vsz=,etime=,args= 2>/dev/null
      fi
      echo "@END $SEQ"
      @PSPSPS_SLEEP@
   done
fi
"#;
