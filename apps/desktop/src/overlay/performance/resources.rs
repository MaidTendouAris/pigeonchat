mod sensors;
use super::{Extra, Load, OverlayMetrics};
use std::collections::HashMap;
use windows::{
    Win32::{
        Foundation::FILETIME,
        System::{
            Performance::*,
            ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
            SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
            Threading::{
                GetProcessTimes, GetSystemTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
            },
        },
    },
    core::{Owned, PCWSTR, w},
};

#[derive(Default)]
pub(super) struct Resources {
    times: Option<(u64, u64)>,
    counters: Option<Counters>,
    initialized: bool,
    game_times: Option<(u64, u64)>,
    sensors: sensors::Sensors,
}

impl Resources {
    pub(super) fn sample_for(&mut self, metrics: OverlayMetrics, extra: Extra, pid: u32) -> Load {
        let mut load = Load::default();
        let (mut idle, mut kernel, mut user) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        let mut mem = MEMORYSTATUSEX {
            dwLength: size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        unsafe {
            if (metrics.cpu || extra.game_cpu)
                && GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)).is_ok()
            {
                let ticks =
                    |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
                let current = (ticks(idle), ticks(kernel) + ticks(user));
                if let Some(before) = self.times.replace(current)
                    && metrics.cpu
                {
                    load.cpu = cpu_percent(before, current);
                }
            }
            if metrics.ram && GlobalMemoryStatusEx(&mut mem).is_ok() {
                load.ram_mib = Some((mem.ullTotalPhys - mem.ullAvailPhys) >> 20);
            }
        }
        if (extra.game_ram || extra.game_cpu) && pid != 0 {
            self.process(pid, extra, &mut load);
        }
        if !self.initialized {
            self.counters = Counters::open(metrics, extra);
            self.initialized = true;
        }
        let mut adapter = None;
        if let Some(counters) = &mut self.counters {
            adapter = counters.sample(&mut load, pid, extra);
            if !metrics.gpu {
                load.gpu = None;
            }
        }
        self.sensors.read(extra, adapter.as_deref(), &mut load);
        load
    }

    fn process(&mut self, pid: u32, extra: Extra, load: &mut Load) {
        // No VM_READ, module inspection or debug privilege. Only OS counters.
        unsafe {
            let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
                return;
            };
            let handle = Owned::new(handle);
            if extra.game_ram {
                let mut mem = PROCESS_MEMORY_COUNTERS::default();
                if GetProcessMemoryInfo(
                    *handle,
                    &mut mem,
                    size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
                )
                .is_ok()
                {
                    load.game_ram_mib = Some((mem.WorkingSetSize >> 20) as u64);
                }
            }
            let mut creation = FILETIME::default();
            let mut exit = FILETIME::default();
            let mut kernel = FILETIME::default();
            let mut user = FILETIME::default();
            if extra.game_cpu
                && let Some((_, total)) = self.times
                && GetProcessTimes(*handle, &mut creation, &mut exit, &mut kernel, &mut user)
                    .is_ok()
            {
                let ticks =
                    |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
                let used = ticks(kernel) + ticks(user);
                if let Some((before, prev)) = self.game_times.replace((used, total))
                    && total > prev
                    && used >= before
                {
                    load.game_cpu = Some(
                        ((used - before) as f64 * 100. / (total - prev) as f64)
                            .round()
                            .min(100.) as u8,
                    );
                }
            }
        }
    }
}

fn cpu_percent(before: (u64, u64), current: (u64, u64)) -> Option<u8> {
    // Kernel time already includes idle time.
    let total = current.1.checked_sub(before.1)?;
    let busy = total.checked_sub(current.0.checked_sub(before.0)?)?;
    (total != 0).then(|| (100. * busy as f64 / total as f64).round() as u8)
}

struct Counters {
    query: Owned<PDH_HQUERY>,
    engines: PDH_HCOUNTER,
    memory: PDH_HCOUNTER,
    frequency: PDH_HCOUNTER,
    game_memory: PDH_HCOUNTER,
    buffer: Vec<PDH_FMT_COUNTERVALUE_ITEM_W>,
}

impl Counters {
    fn open(metrics: OverlayMetrics, extra: Extra) -> Option<Self> {
        let gpu =
            metrics.gpu || metrics.vram || extra.game_gpu || extra.game_vram || extra.gpu_sensors();
        if !gpu && !extra.cpu_frequency {
            return None;
        }
        let mut handle = PDH_HQUERY::default();
        unsafe {
            if PdhOpenQueryW(None, 0, &mut handle) != 0 {
                return None;
            }
            let query = Owned::new(handle);
            let add = |path: PCWSTR| {
                let mut counter = PDH_HCOUNTER::default();
                if PdhAddEnglishCounterW(handle, path, 0, &mut counter) == 0 {
                    counter
                } else {
                    PDH_HCOUNTER::default()
                }
            };
            let optional = |enabled: bool, name| {
                if enabled {
                    add(name)
                } else {
                    PDH_HCOUNTER::default()
                }
            };
            let engines = optional(gpu, w!(r"\GPU Engine(*)\Utilization Percentage"));
            let memory = optional(metrics.vram, w!(r"\GPU Adapter Memory(*)\Dedicated Usage"));
            let game_memory = optional(
                extra.game_vram,
                w!(r"\GPU Process Memory(*)\Dedicated Usage"),
            );
            let frequency = optional(
                extra.cpu_frequency,
                w!(r"\Processor Information(_Total)\Processor Frequency"),
            );
            if [engines, memory, game_memory, frequency]
                .iter()
                .all(|c| c.is_invalid())
            {
                return None;
            }
            Some(Self {
                query,
                engines,
                memory,
                frequency,
                game_memory,
                buffer: Vec::new(),
            })
        }
    }

    fn sample(&mut self, load: &mut Load, pid: u32, extra: Extra) -> Option<String> {
        if unsafe { PdhCollectQueryData(*self.query) } != 0 {
            return None;
        }
        let mut usage = Usage::default();
        let mut game = Usage::default();
        let prefix = format!("pid_{pid}_");
        self.values(self.engines, |name, value| {
            usage.add_engine(name, value);
            if name.starts_with(&prefix) {
                game.add_engine(name, value);
            }
        });
        self.values(self.memory, |name, value| {
            usage.memory.insert(name.to_owned(), value as u64 >> 20);
        });
        self.values(self.game_memory, |name, value| {
            if let Some(key) = name.strip_prefix(&prefix) {
                game.memory.insert(key.to_owned(), value as u64 >> 20);
            }
        });
        self.values(self.frequency, |_, value| {
            if (1.0..=12000.).contains(&value) {
                load.cpu_mhz = Some(value.round() as u32);
            }
        });
        // On hybrid systems prefer the adapter actually rendering the game.
        let adapter = game.adapter().or_else(|| usage.adapter());
        (load.gpu, load.vram_mib) = usage.on(adapter.as_deref());
        let (busy, mem) = game.on(adapter.as_deref());
        if extra.game_gpu {
            load.game_gpu = busy;
        }
        if extra.game_vram {
            load.game_vram_mib = mem;
        }
        adapter
    }

    fn values(&mut self, counter: PDH_HCOUNTER, mut process: impl FnMut(&str, f64)) {
        if counter.is_invalid() {
            return;
        }
        let (mut bytes, mut count) = (0, 0);
        // The API packs both the item array and its UTF-16 names in a single
        // caller-owned, aligned buffer. Read only the initialized item prefix.
        unsafe {
            if PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut bytes, &mut count, None)
                != PDH_MORE_DATA
                || bytes == 0
                || bytes > 4 * 1024 * 1024
            {
                return;
            }
            let entries = (bytes as usize).div_ceil(size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>());
            self.buffer.resize(entries, Default::default());
            if PdhGetFormattedCounterArrayW(
                counter,
                PDH_FMT_DOUBLE,
                &mut bytes,
                &mut count,
                Some(self.buffer.as_mut_ptr()),
            ) != 0
                || count as usize > entries
            {
                return;
            }
            for item in &self.buffer[..count as usize] {
                if item.szName.is_null()
                    || !matches!(
                        item.FmtValue.CStatus,
                        PDH_CSTATUS_VALID_DATA | PDH_CSTATUS_NEW_DATA
                    )
                {
                    continue;
                }
                let value = item.FmtValue.Anonymous.doubleValue;
                if value.is_finite()
                    && value >= 0.
                    && let Ok(name) = item.szName.to_string()
                {
                    process(&name, value);
                }
            }
        }
    }
}

#[derive(Default)]
struct Usage {
    engines: HashMap<String, f64>,
    memory: HashMap<String, u64>,
}

impl Usage {
    fn add_engine(&mut self, name: &str, value: f64) {
        // pid_123_luid_..._phys_0_eng_2_engtype_3D
        if let Some(pos) = name.find("luid_")
            && let Some((key, _)) = name[pos..].split_once("_engtype_")
            && key.contains("_eng_")
        {
            if let Some(v) = self.engines.get_mut(key) {
                *v += value;
            } else {
                self.engines.insert(key.to_owned(), value);
            }
        }
    }

    fn adapter(&self) -> Option<String> {
        self.engines
            .iter()
            .filter(|(_, v)| **v > 0.)
            .max_by(|a, b| a.1.total_cmp(b.1).then_with(|| a.0.cmp(b.0)))
            .and_then(|(k, _)| k.split_once("_eng_"))
            .map(|(key, _)| key.to_owned())
    }

    fn on(&self, adapter: Option<&str>) -> (Option<u8>, Option<u64>) {
        let busy = self
            .engines
            .iter()
            .filter(|(k, _)| {
                adapter.is_none() || k.split_once("_eng_").map(|(gpu, _)| gpu) == adapter
            })
            .map(|(_, v)| *v)
            .max_by(f64::total_cmp)
            .map(|v| v.round().min(100.) as u8);
        let mem = match adapter {
            Some(key) => self.memory.get(key),
            None if self.memory.len() == 1 => self.memory.values().next(),
            None => None,
        };
        (busy, mem.copied())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_deltas_and_busiest_engine_match_the_adapter() {
        assert_eq!(cpu_percent((0, 0), (20, 80)), Some(75));
        assert_eq!(cpu_percent((8, 9), (8, 9)), None);
        let mut usage = Usage::default();
        usage.add_engine("pid_5_luid_abc_phys_0_eng_1_engtype_3D", 40.);
        usage.add_engine("pid_6_luid_abc_phys_0_eng_1_engtype_3D", 30.);
        usage.add_engine("pid_6_luid_abc_phys_0_eng_2_engtype_Copy", 26.);
        usage.add_engine("pid_6_luid_def_phys_0_eng_1_engtype_3D", 65.);
        usage.memory.insert("luid_abc_phys_0".into(), 1024);
        usage.memory.insert("luid_def_phys_0".into(), 512);
        assert_eq!(usage.on(usage.adapter().as_deref()), (Some(70), Some(1024)));
        assert_eq!(usage.on(Some("luid_def_phys_0")), (Some(65), Some(512)));
    }
}
