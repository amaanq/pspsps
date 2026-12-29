use std::{
   io::{
      self,
      BufWriter,
      ErrorKind,
      Write,
   },
   thread,
   time::{
      Duration,
      Instant,
   },
};

use super::collect::{
   LocalProbeCache,
   collect_local_frame,
   collect_local_hello,
   collect_local_proc_cwd,
   should_refresh,
};
use crate::{
   error::{
      Error,
      Result,
   },
   types::{
      GpuPowerState,
      HostInfo,
      MIN_INTERVAL_MS,
      RawCpuSample,
      RawCpuTicks,
      RawFrame,
      RawMemSample,
   },
};

/// Prints the working directory of `pid` on stdout, if accessible.
///
/// # Errors
/// Returns an error if writing to stdout fails with a non-`BrokenPipe` I/O
/// error.
pub fn run_probe_cwd(pid: u32) -> Result<()> {
   #[cfg(target_os = "macos")]
   maybe_elevate_darwin(&["--probe-cwd", &pid.to_string()]);
   if let Some(cwd) = collect_local_proc_cwd(pid) {
      let mut out = io::stdout().lock();
      if let Err(err) = writeln!(out, "{cwd}")
         && err.kind() != ErrorKind::BrokenPipe
      {
         return Err(Error::Io {
            action: "write probe cwd",
            cause:  err,
         });
      }
   }
   Ok(())
}

/// Runs the local telemetry probe loop, writing wire frames to stdout.
///
/// # Errors
/// Returns an error if initial host metadata collection or stdout writing
/// fails.
pub fn run_probe_stdout(interval_ms: u64) -> Result<()> {
   let clamped = interval_ms.max(MIN_INTERVAL_MS);
   #[cfg(target_os = "macos")]
   maybe_elevate_darwin(&["--probe", "--interval-ms", &clamped.to_string()]);
   let period = Duration::from_millis(clamped);
   let hello = collect_local_hello()?;
   let stdout = io::stdout();
   let mut out = BufWriter::new(stdout.lock());
   if let Err(err) = write_hello(&mut out, &hello).and_then(|()| out.flush()) {
      return ignore_broken_pipe(err, "write probe hello");
   }

   let mut cache = LocalProbeCache::default();
   let mut seq = 0_u64;
   loop {
      let started = Instant::now();
      seq = seq.saturating_add(1);
      let frame = collect_local_frame(seq, clamped, &mut cache)?;
      let schedule = EmitSchedule {
         seq,
         interval_ms: clamped,
      };
      if let Err(err) = write_frame(&mut out, &frame, schedule).and_then(|()| out.flush()) {
         return ignore_broken_pipe(err, "write probe frame");
      }
      if let Some(remaining) = period.checked_sub(started.elapsed()) {
         thread::sleep(remaining);
      }
   }
}

fn ignore_broken_pipe(err: io::Error, action: &'static str) -> Result<()> {
   if err.kind() == ErrorKind::BrokenPipe {
      Ok(())
   } else {
      Err(Error::Io { action, cause: err })
   }
}

#[derive(Clone, Copy)]
pub struct EmitSchedule {
   pub seq:         u64,
   pub interval_ms: u64,
}

impl EmitSchedule {
   const fn disk_labels(self) -> bool {
      should_refresh(self.seq, self.interval_ms, 60_000)
   }

   const fn mounts(self) -> bool {
      should_refresh(self.seq, self.interval_ms, 2000)
   }

   const fn sensors_gpu(self) -> bool {
      should_refresh(self.seq, self.interval_ms, 1000)
   }

   const fn procs(self) -> bool {
      should_refresh(self.seq, self.interval_ms, 500)
   }
}

/// Encodes a `@HELLO` wire message to `out`.
///
/// # Errors
/// Returns an error if writing to `out` fails.
pub fn write_hello<Writer>(out: &mut Writer, info: &HostInfo) -> io::Result<()>
where
   Writer: Write,
{
   let boot = info.boot_time_epoch.unwrap_or(0);
   writeln!(
      out,
      "@HELLO os={} arch={} host={} cpus={} mem_total={} page_size={} boot={boot}",
      info.os,
      sanitize_field(&info.arch),
      sanitize_field(&info.hostname),
      info.cpu_cores,
      info.mem_total_bytes,
      info.page_size,
   )?;
   writeln!(out, "@CPUINFO")?;
   writeln!(out, "model name : {}", sanitize_line(&info.cpu_model))?;
   writeln!(out, "@END_HELLO")
}

/// Encodes a `@FRAME` wire message to `out`.
///
/// # Errors
/// Returns an error if writing to `out` fails.
pub fn write_frame<Writer>(
   out: &mut Writer,
   frame: &RawFrame,
   schedule: EmitSchedule,
) -> io::Result<()>
where
   Writer: Write,
{
   writeln!(out, "@FRAME {}", frame.seq)?;
   if let Some(cpu) = &frame.cpu {
      write_cpu(out, cpu)?;
   }
   if let Some(khz) = frame.cpu_freq_khz {
      writeln!(out, "@CPUFREQ\n{khz}")?;
   }
   if let Some(mem) = &frame.mem {
      write_mem(out, mem)?;
   }
   write_load(out, frame)?;
   write_net(out, frame)?;
   write_disks(out, frame, schedule.disk_labels())?;
   if schedule.mounts() {
      write_mounts(out, frame)?;
   }
   if schedule.sensors_gpu() {
      write_sensors_and_gpus(out, frame)?;
   }
   if schedule.procs() {
      write_procs(out, frame)?;
   }
   writeln!(out, "@END {}", frame.seq)
}

fn write_load<Writer>(out: &mut Writer, frame: &RawFrame) -> io::Result<()>
where
   Writer: Write,
{
   let Some(load) = frame.load else {
      return Ok(());
   };
   writeln!(out, "@LOAD")?;
   writeln!(
      out,
      "{}.{:02} {}.{:02} {}.{:02} 0/0 0",
      load.one_hundredths / 100,
      load.one_hundredths % 100,
      load.five_hundredths / 100,
      load.five_hundredths % 100,
      load.fifteen_hundredths / 100,
      load.fifteen_hundredths % 100,
   )?;
   if let Some(uptime) = load.uptime_secs {
      writeln!(out, "{uptime}.0 0.0")?;
   }
   Ok(())
}

fn write_net<Writer>(out: &mut Writer, frame: &RawFrame) -> io::Result<()>
where
   Writer: Write,
{
   if frame.net.is_empty() {
      return Ok(());
   }
   writeln!(out, "@NET\nInter-|\n face |")?;
   for dev in &frame.net {
      writeln!(
         out,
         "{}: {} {} 0 0 0 0 0 0 {} {} 0 0 0 0 0 0",
         sanitize_field(&dev.name),
         dev.rx_bytes,
         dev.rx_packets,
         dev.tx_bytes,
         dev.tx_packets,
      )?;
   }
   Ok(())
}

fn write_disks<Writer>(out: &mut Writer, frame: &RawFrame, emit_labels: bool) -> io::Result<()>
where
   Writer: Write,
{
   if frame.disks.is_empty() {
      return Ok(());
   }
   writeln!(out, "@DISK")?;
   for disk in &frame.disks {
      writeln!(
         out,
         "0 0 {} 0 0 {} 0 0 0 {} 0 0 {} 0",
         sanitize_field(&disk.name),
         disk.read_bytes / 512,
         disk.write_bytes / 512,
         disk.io_ms,
      )?;
   }
   if emit_labels
      && frame
         .disks
         .iter()
         .any(|disk| disk.label.is_some() || disk.model.is_some())
   {
      writeln!(out, "@DISK_LABELS")?;
      for disk in &frame.disks {
         if disk.label.is_some() || disk.model.is_some() {
            writeln!(
               out,
               "{}\t{}\t{}",
               sanitize_field(&disk.name),
               disk.label.as_deref().map_or_else(String::new, sanitize_tab),
               disk.model.as_deref().map_or_else(String::new, sanitize_tab),
            )?;
         }
      }
   }
   Ok(())
}

fn write_mounts<Writer>(out: &mut Writer, frame: &RawFrame) -> io::Result<()>
where
   Writer: Write,
{
   if frame.mounts.is_empty() {
      return Ok(());
   }
   writeln!(
      out,
      "@MOUNTS\nFilesystem 1024-blocks Used Available Capacity Mounted on"
   )?;
   for mount in &frame.mounts {
      writeln!(
         out,
         "{} {} {} {} 0% {}",
         sanitize_field(&mount.device),
         mount.total_bytes / 1024,
         mount.used_bytes / 1024,
         mount.avail_bytes / 1024,
         sanitize_line(&mount.mount_point),
      )?;
   }
   Ok(())
}

fn write_sensors_and_gpus<Writer>(out: &mut Writer, frame: &RawFrame) -> io::Result<()>
where
   Writer: Write,
{
   if !frame.sensors.is_empty() {
      writeln!(out, "@SENSORS")?;
      for sensor in &frame.sensors {
         writeln!(
            out,
            "{}\t{}\t{}",
            sanitize_tab(&sensor.chip),
            sanitize_tab(&sensor.label),
            sensor.temp_milli,
         )?;
      }
   }
   if !frame.gpus.is_empty() {
      writeln!(out, "@GPU")?;
      for gpu in &frame.gpus {
         let state = if gpu.power_state == GpuPowerState::Suspended {
            "suspended"
         } else {
            "active"
         };
         writeln!(
            out,
            "{}\t{}\t{state}\t{}\t{}\t{}\t{}\t{}\t{}",
            gpu.index,
            gpu.vendor.wire_name(),
            sanitize_tab(&gpu.name),
            opt_u16(gpu.busy_tenths),
            opt_u64(gpu.vram_used_bytes),
            opt_u64(gpu.vram_total_bytes),
            opt_i32(gpu.temp_milli),
            opt_u32(gpu.power_milliwatts),
         )?;
      }
   }
   Ok(())
}

fn write_procs<Writer>(out: &mut Writer, frame: &RawFrame) -> io::Result<()>
where
   Writer: Write,
{
   if frame.procs.is_empty() {
      return Ok(());
   }
   writeln!(out, "@PROC")?;
   for proc_info in &frame.procs {
      writeln!(
         out,
         "{} {} {} {} {} {}.{} {} {} 00:00 {}",
         proc_info.pid,
         proc_info.ppid,
         sanitize_field(&proc_info.user),
         proc_info.state,
         proc_info.threads,
         proc_info.cpu_tenths / 10,
         proc_info.cpu_tenths % 10,
         proc_info.rss_bytes / 1024,
         proc_info.vsz_bytes / 1024,
         sanitize_line(&proc_info.cmd),
      )?;
   }
   Ok(())
}

#[cfg(target_os = "macos")]
#[expect(
   unsafe_code,
   reason = "POSIX geteuid check before optional sudo elevation"
)]
fn maybe_elevate_darwin(args: &[&str]) {
   use std::{
      env,
      os::unix::process::CommandExt as _,
      path::{
         Path,
         PathBuf,
      },
      process::{
         Command,
         Stdio,
      },
   };

   // SAFETY: `geteuid` has no preconditions and returns the effective UID.
   if unsafe { libc::geteuid() } == 0 {
      return;
   }
   let system_bin = Path::new("/run/current-system/sw/bin/pspsps");
   let bin = if system_bin.is_file() {
      system_bin.to_path_buf()
   } else if let Some(arg0) = env::args_os()
      .next()
      .filter(|arg| Path::new(arg).is_absolute())
   {
      PathBuf::from(arg0)
   } else {
      let Ok(exe) = env::current_exe() else {
         return;
      };
      exe
   };
   let allowed = Command::new("sudo")
      .args(["-n", "-l"])
      .arg(&bin)
      .args(args)
      .stdin(Stdio::null())
      .stdout(Stdio::null())
      .stderr(Stdio::null())
      .status()
      .is_ok_and(|status| status.success());
   if allowed {
      let _ = Command::new("sudo").arg("-n").arg(&bin).args(args).exec();
   }
}

fn write_cpu<Writer>(out: &mut Writer, cpu: &RawCpuSample) -> io::Result<()>
where
   Writer: Write,
{
   writeln!(out, "@STAT")?;
   write_tick_row(out, "cpu", &cpu.total)?;
   for (idx, core) in cpu.cores.iter().enumerate() {
      write_tick_row(out, &format!("cpu{idx}"), core)?;
   }
   Ok(())
}

fn write_tick_row<Writer>(out: &mut Writer, label: &str, ticks: &RawCpuTicks) -> io::Result<()>
where
   Writer: Write,
{
   writeln!(
      out,
      "{label} {} {} {} {} {} {} {} {}",
      ticks.user,
      ticks.nice,
      ticks.system,
      ticks.idle,
      ticks.iowait,
      ticks.irq,
      ticks.softirq,
      ticks.steal,
   )
}

fn write_mem<Writer>(out: &mut Writer, mem: &RawMemSample) -> io::Result<()>
where
   Writer: Write,
{
   match *mem {
      RawMemSample::Linux {
         total_bytes,
         available_bytes,
         free_bytes,
         buffers_bytes,
         cached_bytes,
         swap_total_bytes,
         swap_free_bytes,
      } => {
         writeln!(out, "@MEM")?;
         writeln!(out, "MemTotal: {} kB", total_bytes / 1024)?;
         writeln!(out, "MemFree: {} kB", free_bytes / 1024)?;
         writeln!(out, "MemAvailable: {} kB", available_bytes / 1024)?;
         writeln!(out, "Buffers: {} kB", buffers_bytes / 1024)?;
         writeln!(out, "Cached: {} kB", cached_bytes / 1024)?;
         writeln!(out, "SwapTotal: {} kB", swap_total_bytes / 1024)?;
         writeln!(out, "SwapFree: {} kB", swap_free_bytes / 1024)
      },
      RawMemSample::Darwin {
         total_bytes: _total_bytes,
         page_size: _page_size,
         active_pages,
         wired_pages,
         compressed_pages,
         inactive_pages,
         speculative_pages,
         free_pages,
         swap_total_bytes,
         swap_used_bytes,
      } => {
         writeln!(out, "@DARWIN_MEM")?;
         writeln!(out, "Pages free: {free_pages}.")?;
         writeln!(out, "Pages active: {active_pages}.")?;
         writeln!(out, "Pages inactive: {inactive_pages}.")?;
         writeln!(out, "Pages speculative: {speculative_pages}.")?;
         writeln!(out, "Pages wired down: {wired_pages}.")?;
         writeln!(out, "Pages occupied by compressor: {compressed_pages}.")?;
         writeln!(
            out,
            "total = {}  used = {}  free = 0.00M",
            format_mib_hundredths(swap_total_bytes),
            format_mib_hundredths(swap_used_bytes),
         )
      },
   }
}

fn format_mib_hundredths(bytes: u64) -> String {
   const MIB: u64 = 1024 * 1024;
   format!("{}.{:02}M", bytes / MIB, ((bytes % MIB) * 100) / MIB)
}

fn opt_u16(val: Option<u16>) -> String {
   val.map_or_else(|| String::from("-"), |num| num.to_string())
}

fn opt_u32(val: Option<u32>) -> String {
   val.map_or_else(|| String::from("-"), |num| num.to_string())
}

fn opt_u64(val: Option<u64>) -> String {
   val.map_or_else(|| String::from("-"), |num| num.to_string())
}

fn opt_i32(val: Option<i32>) -> String {
   val.map_or_else(|| String::from("-"), |num| num.to_string())
}

fn sanitize_field(raw: &str) -> String {
   let cleaned: String = raw
      .chars()
      .map(|ch| if ch.is_whitespace() { '_' } else { ch })
      .collect();
   if cleaned.is_empty() {
      String::from("-")
   } else {
      cleaned
   }
}

fn sanitize_tab(raw: &str) -> String {
   raw.chars()
      .map(|ch| {
         if matches!(ch, '\t' | '\n' | '\r') {
            ' '
         } else {
            ch
         }
      })
      .collect()
}

fn sanitize_line(raw: &str) -> String {
   raw.chars()
      .map(|ch| if matches!(ch, '\n' | '\r') { ' ' } else { ch })
      .collect()
}

#[cfg(test)]
mod tests {
   use std::time::Instant;

   use super::*;
   use crate::{
      parser::{
         DecodedMessage,
         FrameDecoder,
      },
      types::{
         GpuVendor,
         OsKind,
         RawDiskDev,
         RawGpu,
         RawLoadAvg,
         RawMount,
         RawNetDev,
         RawProc,
      },
   };

   fn sample_darwin_frame() -> RawFrame {
      RawFrame {
         seq:          1,
         received_at:  Instant::now(),
         cpu:          Some(RawCpuSample {
            total: RawCpuTicks {
               user: 300,
               nice: 0,
               system: 100,
               idle: 600,
               ..RawCpuTicks::default()
            },
            cores: vec![
               RawCpuTicks {
                  user: 150,
                  system: 50,
                  idle: 300,
                  ..RawCpuTicks::default()
               },
               RawCpuTicks {
                  user: 150,
                  system: 50,
                  idle: 300,
                  ..RawCpuTicks::default()
               },
            ],
         }),
         cpu_freq_khz: None,
         mem:          Some(RawMemSample::Darwin {
            total_bytes:       64 * 1024 * 1024 * 1024,
            page_size:         0x4000,
            active_pages:      1000,
            wired_pages:       500,
            compressed_pages:  200,
            inactive_pages:    300,
            speculative_pages: 50,
            free_pages:        400,
            swap_total_bytes:  2 * 1024 * 1024 * 1024,
            swap_used_bytes:   512 * 1024 * 1024,
         }),
         load:         Some(RawLoadAvg {
            one_hundredths:     245,
            five_hundredths:    180,
            fifteen_hundredths: 120,
            uptime_secs:        Some(86_400),
         }),
         net:          vec![RawNetDev {
            name:       String::from("en0"),
            rx_bytes:   1_234_567,
            tx_bytes:   765_432,
            rx_packets: 100,
            tx_packets: 90,
         }],
         disks:        vec![RawDiskDev {
            name:        String::from("disk0"),
            label:       None,
            model:       Some(String::from("APPLE SSD")),
            read_bytes:  1024 * 1024,
            write_bytes: 512 * 1024,
            io_ms:       42,
         }],
         mounts:       vec![RawMount {
            mount_point: String::from("/"),
            device:      String::from("/dev/disk3s1s1"),
            total_bytes: 1_000_000 * 1024,
            used_bytes:  400_000 * 1024,
            avail_bytes: 600_000 * 1024,
         }],
         sensors:      Vec::new(),
         gpus:         vec![RawGpu {
            index:            0,
            name:             String::from("Apple M3 Max"),
            vendor:           GpuVendor::Apple,
            power_state:      GpuPowerState::Active,
            busy_tenths:      Some(350),
            vram_used_bytes:  Some(4_000_000_000),
            vram_total_bytes: Some(8_000_000_000),
            temp_milli:       None,
            power_milliwatts: None,
         }],
         procs:        vec![RawProc {
            pid:        123,
            ppid:       1,
            user:       String::from("amaanq"),
            state:      'R',
            threads:    4,
            cpu_tenths: 125,
            rss_bytes:  20_480 * 1024,
            vsz_bytes:  102_400 * 1024,
            comm:       String::from("pspsps"),
            cmd:        String::from("/usr/local/bin/pspsps --probe"),
         }],
      }
   }

   #[test]
   fn wire_round_trip_preserves_darwin_per_core_ticks_and_apple_gpu() {
      let hello = HostInfo {
         os:              OsKind::Darwin,
         arch:            String::from("aarch64"),
         hostname:        String::from("macbook"),
         cpu_model:       String::from("Apple M3 Max"),
         cpu_cores:       16,
         mem_total_bytes: 64 * 1024 * 1024 * 1024,
         page_size:       0x4000,
         boot_time_epoch: Some(1_700_000_000),
      };
      let frame = sample_darwin_frame();

      let mut wire = Vec::new();
      write_hello(&mut wire, &hello).unwrap();
      write_frame(&mut wire, &frame, EmitSchedule {
         seq:         1,
         interval_ms: 1000,
      })
      .unwrap();

      let mut dec = FrameDecoder::new();
      let mut decoded_hello = None;
      let mut decoded_frame = None;
      for line in String::from_utf8(wire).unwrap().lines() {
         match dec.push_line(line) {
            Some(DecodedMessage::Hello(info)) => decoded_hello = Some(info),
            Some(DecodedMessage::Frame(frm)) => decoded_frame = Some(*frm),
            None => {},
         }
      }

      let got_hello = decoded_hello.unwrap();
      assert_eq!(got_hello.os, OsKind::Darwin);
      assert_eq!(got_hello.cpu_model, "Apple M3 Max");
      assert_eq!(got_hello.cpu_cores, 16);

      let got_frame = decoded_frame.unwrap();
      assert!(matches!(
         &got_frame.cpu,
         Some(RawCpuSample {
            cores,
            total: _total,
         }) if cores.len() == 2
      ));
      assert_eq!(got_frame.gpus.len(), 1);
      assert_eq!(got_frame.gpus[0].vendor, GpuVendor::Apple);
      assert_eq!(got_frame.gpus[0].busy_tenths, Some(350));
      assert_eq!(got_frame.net[0].rx_bytes, 1_234_567);
      assert_eq!(got_frame.disks[0].model.as_deref(), Some("APPLE SSD"));
      assert_eq!(got_frame.procs[0].pid, 123);
      assert_eq!(got_frame.procs[0].cpu_tenths, 125);
   }
}
