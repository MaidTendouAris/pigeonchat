//! Driver-supplied NVML is optional. Resolve a fixed set of read-only
//! functions from System32 only, matching the PDH adapter by its Windows LUID.
use super::{Extra, LUID, Load};
use std::ffi::c_void;
use windows::{
    Win32::{
        Foundation::{FreeLibrary, HMODULE},
        System::LibraryLoader::*,
    },
    core::{PCSTR, w},
};

// A virtual display may duplicate a physical NVIDIA adapter in DXGI.
// Prefer the bus address over counting those entries or matching names.
fn pci_address(target: LUID) -> Option<std::ffi::CString> {
    use windows::Wdk::Graphics::Direct3D::*;
    unsafe {
        let mut open = D3DKMT_OPENADAPTERFROMLUID {
            AdapterLuid: target,
            ..Default::default()
        };
        D3DKMTOpenAdapterFromLuid(&mut open).ok().ok()?;
        let mut address = D3DKMT_ADAPTERADDRESS::default();
        let result = D3DKMTQueryAdapterInfo(&mut D3DKMT_QUERYADAPTERINFO {
            hAdapter: open.hAdapter,
            Type: KMTQAITYPE_ADAPTERADDRESS,
            pPrivateDriverData: std::ptr::from_mut(&mut address).cast(),
            PrivateDriverDataSize: size_of_val(&address) as u32,
        });
        let _ = D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER {
            hAdapter: open.hAdapter,
        });
        result.ok().ok()?;
        std::ffi::CString::new(format!(
            "0000:{:02x}:{:02x}.{}",
            address.BusNumber, address.DeviceNumber, address.FunctionNumber
        ))
        .ok()
    }
}
type Device = *mut c_void;
type Init = unsafe extern "C" fn() -> i32;
type Count = unsafe extern "C" fn(*mut u32) -> i32;
type ByIndex = unsafe extern "C" fn(u32, *mut Device) -> i32;
type ByBus = unsafe extern "C" fn(*const std::ffi::c_char, *mut Device) -> i32;
type Counter = unsafe extern "C" fn(Device, u32, *mut u32) -> i32;
type Power = unsafe extern "C" fn(Device, *mut u32) -> i32;

pub(super) struct Library {
    module: HMODULE,
    bus: Option<ByBus>,
    shutdown: Option<Init>,
    count: Option<Count>,
    device: Option<ByIndex>,
    temp: Option<Counter>,
    clock: Option<Counter>,
    power: Option<Power>,
}

impl Library {
    pub(super) fn open() -> Option<Self> {
        // SAFETY: stable C signatures from nvml.h, valid until FreeLibrary.
        // Every required entry point is checked before calling nvmlInit_v2.
        unsafe {
            let module = LoadLibraryExW(w!("nvml.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
            macro_rules! symbol {
                ($name:literal,$ty:ty) => {
                    GetProcAddress(module, PCSTR($name.as_ptr().cast())).map(|p| {
                        std::mem::transmute::<unsafe extern "system" fn() -> isize, $ty>(p)
                    })
                };
            }
            let mut api = Self {
                module,
                shutdown: None,
                count: symbol!(c"nvmlDeviceGetCount_v2", Count),
                device: symbol!(c"nvmlDeviceGetHandleByIndex_v2", ByIndex),
                bus: symbol!(c"nvmlDeviceGetHandleByPciBusId_v2", ByBus),
                temp: symbol!(c"nvmlDeviceGetTemperature", Counter),
                clock: symbol!(c"nvmlDeviceGetClockInfo", Counter),
                power: symbol!(c"nvmlDeviceGetPowerUsage", Power),
            };
            let init = symbol!(c"nvmlInit_v2", Init)?;
            let shutdown = symbol!(c"nvmlShutdown", Init)?;
            if init() != 0 {
                return None;
            }
            api.shutdown = Some(shutdown);
            Some(api)
        }
    }

    unsafe fn find(&self, target: Option<LUID>) -> Option<Device> {
        let mut device = std::ptr::null_mut();
        let status = unsafe {
            if let Some(id) = target {
                let bus = pci_address(id)?;
                (self.bus?)(bus.as_ptr(), &mut device)
            } else {
                let mut count = 0;
                if (self.count?)(&mut count) != 0 || count != 1 {
                    return None;
                }
                (self.device?)(0, &mut device)
            }
        };
        (status == 0 && !device.is_null()).then_some(device)
    }

    pub(super) fn read(&self, target: Option<LUID>, extra: Extra, load: &mut Load) {
        // SAFETY: a live NVML instance owns device handles, outputs are DWORDs.
        unsafe {
            let Some(device) = self.find(target) else {
                return;
            };
            let counter = |f: Option<Counter>, kind| {
                let mut value = 0;
                ((f?)(device, kind, &mut value) == 0 && value > 0).then_some(value)
            };
            if extra.gpu_temp && load.gpu_temp.is_none() {
                load.gpu_temp = counter(self.temp, 0)
                    .filter(|v| *v <= 140)
                    .map(|v| v as u16);
            }
            if extra.gpu_frequency && load.gpu_mhz.is_none() {
                load.gpu_mhz = counter(self.clock, 0);
            }
            if extra.vram_frequency && load.mem_mhz.is_none() {
                load.mem_mhz = counter(self.clock, 2);
            }
            if extra.gpu_power
                && let Some(power) = self.power
            {
                let mut mw = 0;
                if power(device, &mut mw) == 0 && mw > 0 {
                    load.gpu_w = Some(mw.saturating_add(500) / 1000);
                }
            }
        }
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        unsafe {
            if let Some(shutdown) = self.shutdown {
                shutdown();
            }
            let _ = FreeLibrary(self.module);
        }
    }
}
