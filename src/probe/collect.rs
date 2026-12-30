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
   #[cfg(target_os = "linux")]
   pub intel:         super::intel::IntelCache,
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
