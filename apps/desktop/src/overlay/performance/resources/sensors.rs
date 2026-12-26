//! Read-only telemetry. Do not turn an ACPI thermal zone into a CPU
//! temperature, or WDDM's power percentage into a watt measurement.
mod hwinfo;
mod nvidia;
mod wmi;

use super::{Extra, Load};
use windows::{Wdk::Graphics::Direct3D::*, Win32::Foundation::LUID};

#[derive(Default)]
pub(super) struct Sensors {
    nvml: Option<Option<nvidia::Library>>,
    wmi: Option<Option<wmi::Providers>>,
    last_gpu: Option<(LUID, u32)>,
}

fn identity(key: &str) -> Option<(LUID, u32)> {
    let (id, physical) = key.strip_prefix("luid_")?.split_once("_phys_")?;
    let (high, low) = id.split_once('_')?;
    let hex = |s: &str| u32::from_str_radix(s.strip_prefix("0x")?, 16).ok();
    Some((
        LUID {
            LowPart: hex(low)?,
            HighPart: hex(high)? as i32,
        },
        physical.parse().ok()?,
    ))
}

impl Sensors {
    pub(super) fn read(&mut self, extra: Extra, adapter: Option<&str>, load: &mut Load) {
        if extra.cpu_temp || extra.cpu_power {
            hwinfo::read(extra, load);
            if ((extra.cpu_temp && load.cpu_temp.is_none())
                || (extra.cpu_power && load.cpu_w.is_none()))
                && let Some(providers) = self.wmi.get_or_insert_with(wmi::Providers::open)
            {
                providers.read(extra, load);
            }
        }
        if !extra.gpu_sensors() {
            return;
        }
        if let Some(id) = adapter.and_then(identity) {
            self.last_gpu = Some(id);
        }
        if let Some((luid, physical)) = self.last_gpu {
            wddm(luid, physical, extra, load);
        }
        if (extra.gpu_power
            || (extra.gpu_temp && load.gpu_temp.is_none())
            || (extra.gpu_frequency && load.gpu_mhz.is_none())
            || (extra.vram_frequency && load.mem_mhz.is_none()))
            && let Some(lib) = self.nvml.get_or_insert_with(nvidia::Library::open)
        {
            lib.read(self.last_gpu.map(|(id, _)| id), extra, load);
        }
    }
}

fn mhz(hz: u64) -> Option<u32> {
    (1_000_000..=100_000_000_000)
        .contains(&hz)
        .then(|| ((hz + 500_000) / 1_000_000) as u32)
}

fn wddm(luid: LUID, physical: u32, extra: Extra, load: &mut Load) {
    // SAFETY: the query type determines the concrete data buffer and size.
    // The adapter handle is kept on this sampler thread and closed below.
    unsafe {
        let mut open = D3DKMT_OPENADAPTERFROMLUID {
            AdapterLuid: luid,
            ..Default::default()
        };
        if D3DKMTOpenAdapterFromLuid(&mut open).is_err() {
            return;
        }
        let mut perf = D3DKMT_ADAPTER_PERFDATA {
            PhysicalAdapterIndex: physical,
            ..Default::default()
        };
        let mut query = D3DKMT_QUERYADAPTERINFO {
            hAdapter: open.hAdapter,
            Type: KMTQAITYPE_ADAPTERPERFDATA,
            pPrivateDriverData: std::ptr::from_mut(&mut perf).cast(),
            PrivateDriverDataSize: size_of_val(&perf) as u32,
        };
        if D3DKMTQueryAdapterInfo(&mut query).is_ok() {
            if extra.gpu_temp && (10..=1400).contains(&perf.Temperature) {
                load.gpu_temp = Some(((perf.Temperature + 5) / 10) as u16);
            }
            if extra.vram_frequency {
                load.mem_mhz = mhz(perf.MemoryFrequency);
            }
            if extra.gpu_fan && (1..=30000).contains(&perf.FanRPM) {
                load.fan_rpm = Some(perf.FanRPM);
            }
        }
        if extra.gpu_frequency {
            let mut node = D3DKMT_NODE_PERFDATA {
                PhysicalAdapterIndex: physical,
                ..Default::default()
            };
            query.Type = KMTQAITYPE_NODEPERFDATA;
            query.pPrivateDriverData = std::ptr::from_mut(&mut node).cast();
            query.PrivateDriverDataSize = size_of_val(&node) as u32;
            if D3DKMTQueryAdapterInfo(&mut query).is_ok() {
                load.gpu_mhz = mhz(node.Frequency);
            }
        }
        let _ = D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER {
            hAdapter: open.hAdapter,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pdh_luid_and_driver_clock_units() {
        let (id, phys) = identity("luid_0xfffffffe_0x00000012_phys_1").unwrap();
        assert_eq!((id.HighPart, id.LowPart, phys), (-2, 18, 1));
        assert!(identity("luid_123").is_none());
        assert_eq!(mhz(1_885_000_000), Some(1885));
        assert_eq!(mhz(0), None);
    }
}
