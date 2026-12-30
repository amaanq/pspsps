use std::{
   collections::{
      BTreeMap,
      BTreeSet,
   },
   ffi::OsStr,
   fs::{
      File,
      read_dir,
      read_link,
      read_to_string,
   },
   os::fd::AsRawFd as _,
   path::Path,
   time::{
      Duration,
      Instant,
   },
};

use super::linux::read_optional_u64;
use crate::types::{
   GpuPowerState,
   GpuVendor,
   RawGpu,
};

#[derive(Default)]
pub struct IntelCache {
   sampled_at:    Option<Instant>,
   cards:         BTreeMap<String, Card>,
   no_local_vram: BTreeSet<String>,
}

#[derive(Default)]
struct Card {
   energy_uj: Option<u64>,
   clients:   BTreeMap<u64, Client>,
}

#[derive(Default)]
struct Client {
   engines:  BTreeMap<String, Engine>,
   resident: Option<u64>,
   shared:   u64,
}

#[derive(Default)]
struct Engine {
   busy:     Option<u64>,
   total:    Option<u64>,
   capacity: u64,
}

enum LocalVram {
   Unavailable,
   None,
   Some { total: u64, used: Option<u64> },
}

impl IntelCache {
   pub(super) fn update(&mut self, gpus: &mut [RawGpu]) {
      let mut active = gpus
         .iter_mut()
         .filter(|gpu| gpu.vendor == GpuVendor::Intel && gpu.power_state == GpuPowerState::Active)
         .peekable();
      if active.peek().is_none() {
         self.cards.clear();
         self.sampled_at = None;
         return;
      }

      let mut cards = collect_clients();
      let now = Instant::now();
      for gpu in active {
         let path = format!("/sys/class/drm/card{}", gpu.index);
         let card_path = Path::new(&path);
         let Ok(device) = read_link(card_path.join("device")) else {
            continue;
         };
         let Some(pci) = device.file_name().and_then(OsStr::to_str) else {
            continue;
         };
         let card = cards.entry(pci.to_owned()).or_default();
         card.energy_uj = energy_uj(card_path);
         if let (Some(prev), Some(at)) = (self.cards.get(pci), self.sampled_at) {
            let elapsed = now.duration_since(at);
            gpu.busy_tenths = gpu.busy_tenths.or_else(|| card.busy_tenths(prev, elapsed));
            gpu.power_milliwatts = gpu
               .power_milliwatts
               .or_else(|| card.power_mw(prev, elapsed));
         }
         if !self.no_local_vram.contains(pci) {
            match read_local_vram(card_path) {
               LocalVram::Some { total, used } => {
                  gpu.vram_total_bytes.get_or_insert(total);
                  gpu.vram_used_bytes = gpu.vram_used_bytes.or(used);
               },
               LocalVram::None => {
                  self.no_local_vram.insert(pci.to_owned());
               },
               LocalVram::Unavailable => {},
            }
         }
         gpu.vram_used_bytes = gpu.vram_used_bytes.or_else(|| card.resident_bytes());
      }
      self.cards = cards;
      self.sampled_at = Some(now);
   }
}

impl Card {
   fn power_mw(&self, prev: &Self, elapsed: Duration) -> Option<u32> {
      let delta = self.energy_uj?.checked_sub(prev.energy_uj?)?;
      let us = elapsed.as_micros();
      u32::try_from((u128::from(delta) * 1000 + us / 2).checked_div(us)?).ok()
   }

   fn busy_tenths(&self, prev: &Self, elapsed: Duration) -> Option<u16> {
      const SCALE: u128 = 1_000_000_000;
      const PER_TENTH: u128 = SCALE / 1000;

      let elapsed_ns = elapsed.as_nanos();
      let mut totals: BTreeMap<&str, (u128, u64)> = BTreeMap::new();
      for (id, client) in &self.clients {
         let Some(old) = prev.clients.get(id) else {
            continue;
         };
         for (name, eng) in &client.engines {
            let Some(prev_eng) = old.engines.get(name) else {
               continue;
            };
            let Some(busy) = eng
               .busy
               .zip(prev_eng.busy)
               .and_then(|(cur, old_v)| cur.checked_sub(old_v))
            else {
               continue;
            };
            let Some(denom) = (match (eng.total, prev_eng.total) {
               (Some(cur), Some(old_v)) => cur.checked_sub(old_v).map(u128::from),
               (None, None) => Some(elapsed_ns),
               _ => None,
            })
            .filter(|&den| den > 0) else {
               continue;
            };
            totals
               .entry(name.as_str())
               .or_insert_with(|| (0, eng.capacity.max(1)))
               .0 += (u128::from(busy) * SCALE) / denom;
         }
      }
      let tenths = totals
         .values()
         .filter_map(|&(scaled, count)| {
            let denom = PER_TENTH.checked_mul(u128::from(count))?;
            (scaled + denom / 2).checked_div(denom)
         })
         .max()?;
      u16::try_from(tenths.min(1000)).ok()
   }

   fn resident_bytes(&self) -> Option<u64> {
      let mut private = 0_u64;
      let mut shared = None;
      for client in self.clients.values() {
         if let Some(bytes) = client.resident {
            let common = bytes.min(client.shared);
            private = private.saturating_add(bytes - common);
            shared = Some(common.max(shared.unwrap_or(0)));
         }
      }
      Some(private.saturating_add(shared?))
   }
}

fn energy_uj(card_path: &Path) -> Option<u64> {
   read_dir(card_path.join("device/hwmon"))
      .ok()?
      .flatten()
      .find_map(|entry| {
         let name = read_to_string(entry.path().join("name")).ok()?;
         matches!(name.trim(), "i915" | "xe")
            .then(|| read_optional_u64(&entry.path().join("energy1_input")))?
      })
}

fn collect_clients() -> BTreeMap<String, Card> {
   let mut cards = BTreeMap::new();
   for process in read_dir("/proc").into_iter().flatten().flatten() {
      if !process
         .file_name()
         .as_encoded_bytes()
         .iter()
         .all(u8::is_ascii_digit)
      {
         continue;
      }
      let info = process.path().join("fdinfo");
      for fd in read_dir(process.path().join("fd"))
         .into_iter()
         .flatten()
         .flatten()
      {
         if read_link(fd.path()).is_ok_and(|path| path.starts_with("/dev/dri"))
            && let Ok(text) = read_to_string(info.join(fd.file_name()))
         {
            record_client(&mut cards, &text);
         }
      }
   }
   cards
}

fn record_client(cards: &mut BTreeMap<String, Card>, text: &str) {
   let (mut intel, mut pdev, mut client_id) = (false, None, None);
   let mut client = Client::default();
   for (key, raw) in text.lines().filter_map(|line| line.split_once(':')) {
      match key {
         "drm-driver" => {
            if !matches!(raw.trim(), "i915" | "xe") {
               return;
            }
            intel = true;
         },
         "drm-pdev" => pdev = Some(raw.trim()),
         "drm-client-id" => client_id = raw.trim().parse::<u64>().ok(),
         _ => {
            let mut parts = raw.split_whitespace();
            let Some(val) = parts.next().and_then(|num| num.parse::<u64>().ok()) else {
               continue;
            };
            let unit = parts.next();
            if let Some(name) = key.strip_prefix("drm-engine-capacity-") {
               client.engines.entry(name.to_owned()).or_default().capacity = val;
            } else if let Some(name) = key
               .strip_prefix("drm-engine-")
               .filter(|_| unit == Some("ns"))
               .or_else(|| key.strip_prefix("drm-cycles-"))
            {
               client.engines.entry(name.to_owned()).or_default().busy = Some(val);
            } else if let Some(name) = key.strip_prefix("drm-total-cycles-") {
               client.engines.entry(name.to_owned()).or_default().total = Some(val);
            } else if let Some(shift) = match unit {
               None | Some("B") => Some(0_u32),
               Some("KiB") => Some(10),
               Some("MiB") => Some(20),
               Some("GiB") => Some(30),
               _ => None,
            } {
               let bytes = val.saturating_mul(1_u64 << shift);
               if key.starts_with("drm-resident-local") || key.starts_with("drm-resident-vram") {
                  client.resident = Some(client.resident.unwrap_or(0).saturating_add(bytes));
               } else if key.starts_with("drm-shared-local") || key.starts_with("drm-shared-vram") {
                  client.shared = client.shared.saturating_add(bytes);
               } else {
                  let _ = bytes;
               }
            } else {
               let _ = key;
            }
         },
      }
   }
   if let (true, Some(pci), Some(id)) = (intel, pdev, client_id) {
      cards
         .entry(pci.to_owned())
         .or_default()
         .clients
         .entry(id)
         .or_insert(client);
   }
}

fn read_local_vram(card_path: &Path) -> LocalVram {
   let Ok(driver) = read_link(card_path.join("device/driver")) else {
      return LocalVram::Unavailable;
   };
   match driver.file_name().and_then(OsStr::to_str) {
      Some("i915") => i915_vram(card_path).unwrap_or(LocalVram::Unavailable),
      Some("xe") => {
         let Ok(entries) = read_dir(card_path.join("device")) else {
            return LocalVram::Unavailable;
         };
         let total = entries
            .flatten()
            .filter(|entry| entry.file_name().as_encoded_bytes().starts_with(b"tile"))
            .filter_map(|entry| read_optional_u64(&entry.path().join("physical_vram_size_bytes")))
            .fold(0_u64, u64::saturating_add);
         if total > 0 {
            LocalVram::Some { total, used: None }
         } else {
            LocalVram::None
         }
      },
      _ => LocalVram::None,
   }
}

#[repr(C)]
struct Query {
   num_items: u32,
   flags:     u32,
   items_ptr: u64,
}

#[repr(C)]
struct QueryItem {
   query_id: u64,
   length:   i32,
   flags:    u32,
   data_ptr: u64,
}

#[repr(C)]
#[derive(Default)]
struct MemoryRegions {
   count:    u32,
   reserved: [u32; 3],
   regions:  [MemoryRegion; 8],
}

#[repr(C)]
#[derive(Default)]
struct MemoryRegion {
   class:       u16,
   instance:    u16,
   reserved:    u32,
   size:        u64,
   unallocated: u64,
   extension:   [u64; 8],
}

#[expect(unsafe_code, reason = "Linux i915 memory region query via ioctl")]
fn i915_vram(card_path: &Path) -> Option<LocalVram> {
   let render = read_dir(card_path.join("device/drm"))
      .ok()?
      .flatten()
      .find(|node| node.file_name().as_encoded_bytes().starts_with(b"renderD"))?;
   let file = File::open(Path::new("/dev/dri").join(render.file_name())).ok()?;
   let mut data = MemoryRegions::default();
   let mut item = QueryItem {
      query_id: 4,
      length:   i32::try_from(size_of::<MemoryRegions>()).ok()?,
      flags:    0,
      data_ptr: u64::try_from((&raw mut data).expose_provenance()).ok()?,
   };
   let mut query = Query {
      num_items: 1,
      flags:     0,
      items_ptr: u64::try_from((&raw mut item).expose_provenance()).ok()?,
   };
   let request = libc::_IOWR::<Query>(u32::from(b'd'), 0x40 + 0x39);
   // SAFETY: `query`, `item`, and `data` match kernel ABI and outlive ioctl.
   if unsafe { libc::ioctl(file.as_raw_fd(), request, &raw mut query) } != 0_i32
      || item.length <= 0_i32
   {
      return None;
   }
   let regions = data.regions.get(..usize::try_from(data.count).ok()?)?;
   let (total, used) = regions.iter().filter(|region| region.class == 1).fold(
      (0_u64, 0_u64),
      |(tot, used), region| {
         (
            tot.saturating_add(region.size),
            used.saturating_add(region.size.saturating_sub(region.unallocated)),
         )
      },
   );
   if total == 0 {
      return Some(LocalVram::None);
   }
   // Without CAP_PERFMON the driver reports all VRAM as unallocated.
   Some(LocalVram::Some {
      total,
      used: (used > 0).then_some(used),
   })
}

#[cfg(test)]
mod tests {
   use std::{
      collections::BTreeMap,
      time::Duration,
   };

   use super::{
      Card,
      record_client,
   };

   fn sample(driver: &str, pci: &str, body: &str) -> Card {
      let mut cards = BTreeMap::new();
      for id in [1_u64, 1, 2] {
         record_client(
            &mut cards,
            &format!("drm-driver: {driver}\ndrm-pdev: {pci}\ndrm-client-id: {id}\n{body}"),
         );
      }
      cards.remove(pci).unwrap_or_default()
   }

   #[test]
   fn i915_and_xe_utilization_residency_and_power() {
      let i915 = |render: u64, video: u64| {
         sample(
            "i915",
            "0000:09:00.0",
            &format!(
               "drm-engine-render: {render} ns\ndrm-engine-video: {video} \
                ns\ndrm-engine-capacity-video: 2\ndrm-resident-system0: 8 \
                MiB\ndrm-resident-local0: 2 MiB\ndrm-shared-local0: 512 KiB"
            ),
         )
      };
      let mut prev = i915(100, 100);
      let mut next = i915(300, 700);
      let ns_win = Duration::from_nanos(1000);
      assert_eq!(next.busy_tenths(&prev, ns_win), Some(600));
      assert_eq!(i915(500, 700).busy_tenths(&prev, ns_win), Some(800));
      assert_eq!(next.resident_bytes(), Some(3584 * 1024));
      assert_eq!(next.busy_tenths(&Card::default(), ns_win), None);
      assert_eq!(prev.busy_tenths(&next, ns_win), None);
      assert_eq!(next.busy_tenths(&prev, Duration::ZERO), None);

      let half_s = Duration::from_millis(500);
      prev.energy_uj = Some(10_000_000);
      next.energy_uj = Some(85_000_000);
      assert_eq!(next.power_mw(&prev, half_s), Some(150_000));
      assert_eq!(prev.power_mw(&next, half_s), None);
      assert_eq!(next.power_mw(&prev, Duration::ZERO), None);

      let xe = |rcs: u64, vcs: u64, total: u64| {
         sample(
            "xe",
            "0000:03:00.0",
            &format!(
               "drm-resident-system: 8 MiB\ndrm-resident-vram0: 4 MiB\ndrm-shared-vram0: 1 \
                MiB\ndrm-cycles-rcs: {rcs}\ndrm-total-cycles-rcs: {total}\ndrm-cycles-vcs: \
                {vcs}\ndrm-total-cycles-vcs: {total}\ndrm-engine-capacity-vcs: 2"
            ),
         )
      };
      let xe_prev = xe(1000, 2000, 10_000);
      let xe_next = xe(1200, 2600, 11_000);
      assert_eq!(
         xe_next.busy_tenths(&xe_prev, Duration::from_secs(1)),
         Some(600)
      );
      assert_eq!(
         xe(1450, 2600, 11_000).busy_tenths(&xe_prev, Duration::from_secs(1)),
         Some(900)
      );
      assert_eq!(xe_next.resident_bytes(), Some(7 * 1024 * 1024));
   }
}
