use super::{Load, OverlayMetrics};
use std::collections::HashMap;
use windows::{
    Win32::{
        Foundation::FILETIME,
        System::{
            Performance::*,
            SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
            Threading::GetSystemTimes,
        },
    },
    core::{Owned, PCWSTR, w},
};

#[derive(Default)]
pub(super) struct Resources {
    times: Option<(u64, u64)>,
    counters: Option<Counters>,
    initialized: bool,
}

impl Resources {
    pub(super) fn sample(&mut self, metrics: OverlayMetrics) -> Load {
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
            if metrics.cpu
                && GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)).is_ok()
            {
                let ticks =
                    |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
                let current = (ticks(idle), ticks(kernel) + ticks(user));
                if let Some(before) = self.times.replace(current) {
                    load.cpu = cpu_percent(before, current);
                }
            }
            if metrics.ram && GlobalMemoryStatusEx(&mut mem).is_ok() {
                load.ram_mib = Some((mem.ullTotalPhys - mem.ullAvailPhys) >> 20);
            }
        }
        if !self.initialized && (metrics.gpu || metrics.vram) {
            self.counters = Counters::open(metrics.vram);
            self.initialized = true;
        }
        if let Some(counters) = &mut self.counters {
            counters.sample(&mut load);
            if !metrics.gpu {
                load.gpu = None;
            }
        }
        load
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
    buffer: Vec<PDH_FMT_COUNTERVALUE_ITEM_W>,
}

impl Counters {
    fn open(vram: bool) -> Option<Self> {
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
            let engines = add(w!(r"\GPU Engine(*)\Utilization Percentage"));
            let memory = if vram {
                add(w!(r"\GPU Adapter Memory(*)\Dedicated Usage"))
            } else {
                PDH_HCOUNTER::default()
            };
            if engines.is_invalid() && memory.is_invalid() {
                return None;
            }
            Some(Self {
                query,
                engines,
                memory,
                buffer: Vec::new(),
            })
        }
    }

    fn sample(&mut self, load: &mut Load) {
        if unsafe { PdhCollectQueryData(*self.query) } != 0 {
            return;
        }
        let mut usage = Usage::default();
        self.values(self.engines, |name, value| usage.add_engine(name, value));
        self.values(self.memory, |name, value| {
            usage.memory.insert(name.to_owned(), value as u64 >> 20);
        });
        (load.gpu, load.vram_mib) = usage.busiest();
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

    fn busiest(&self) -> (Option<u8>, Option<u64>) {
        // Sum processes sharing one physical engine. Different engines can
        // execute in parallel. Match dedicated usage to the chosen adapter.
        if let Some((key, value)) = self
            .engines
            .iter()
            .max_by(|a, b| a.1.total_cmp(b.1).then_with(|| a.0.cmp(b.0)))
        {
            let memory = key
                .split_once("_eng_")
                .and_then(|(gpu, _)| self.memory.get(gpu))
                .copied();
            (Some(value.round().min(100.) as u8), memory)
        } else {
            (
                None,
                if self.memory.len() == 1 {
                    self.memory.values().next().copied()
                } else {
                    None
                },
            )
        }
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
        assert_eq!(usage.busiest(), (Some(70), Some(1024)));
    }
}
