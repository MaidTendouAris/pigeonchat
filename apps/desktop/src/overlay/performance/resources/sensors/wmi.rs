//! Optional local temperature providers. Do not interpret motherboard,
//! battery, ACPI thermal zone or GPU measurements as a CPU die temperature.
use super::{Extra, Load};
use windows::{
    Win32::System::{
        Com::*,
        Rpc::{RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE},
        Variant::VARIANT,
        Wmi::*,
    },
    core::{BSTR, PCWSTR, w},
};

pub(super) struct Providers {
    monitors: Vec<IWbemServices>,
    asus: Option<(IWbemServices, BSTR, IWbemClassObject)>,
    // Release COM objects before leaving this sampling thread's apartment.
    _apartment: Apartment,
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}

fn query(s: &IWbemServices, q: &str) -> Option<IEnumWbemClassObject> {
    unsafe {
        s.ExecQuery(
            &BSTR::from("WQL"),
            &BSTR::from(q),
            WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
            None,
        )
        .ok()
    }
}

fn next(iter: &IEnumWbemClassObject) -> Option<IWbemClassObject> {
    let mut out = [None];
    let mut count = 0;
    unsafe {
        iter.Next(180, &mut out, &mut count).ok().ok()?;
    }
    out[0].take()
}

fn value(row: &IWbemClassObject, key: PCWSTR) -> Option<VARIANT> {
    let mut result = VARIANT::default();
    unsafe {
        row.Get(key, 0, &mut result, None, None).ok()?;
    }
    Some(result)
}

fn text(row: &IWbemClassObject, key: PCWSTR) -> Option<String> {
    Some(
        BSTR::try_from(&value(row, key)?)
            .ok()?
            .to_string()
            .to_ascii_lowercase(),
    )
}

fn asus_input(s: IWbemServices) -> Option<(IWbemServices, BSTR, IWbemClassObject)> {
    let instance = next(&query(&s, "SELECT * FROM AsusAtkWmi_WMNB")?)?;
    let path = BSTR::try_from(&value(&instance, w!("__RELPATH"))?).ok()?;
    // OEM read-only device status, CPU temperature only. No configuration
    // setters, raw device handles, or requests to arbitrary WMI methods.
    unsafe {
        let mut class = None;
        s.GetObject(
            &BSTR::from("AsusAtkWmi_WMNB"),
            WBEM_GENERIC_FLAG_TYPE(0),
            None,
            Some(&mut class),
            None,
        )
        .ok()?;
        let mut signature = None;
        class?
            .GetMethod(w!("DSTS"), 0, &mut signature, std::ptr::null_mut())
            .ok()?;
        let input = signature?.SpawnInstance(0).ok()?;
        input
            .Put(w!("Device_ID"), 0, &VARIANT::from(0x00120094i32), 0)
            .ok()?;
        Some((s, path, input))
    }
}

impl Providers {
    pub(super) fn open() -> Option<Self> {
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().ok()?;
            let apartment = Apartment;
            let locator: IWbemLocator =
                CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER).ok()?;
            let connect = |ns: &str| {
                let empty = BSTR::new();
                let service = locator
                    .ConnectServer(&BSTR::from(ns), &empty, &empty, &empty, 0, &empty, None)
                    .ok()?;
                CoSetProxyBlanket(
                    &service,
                    RPC_C_AUTHN_WINNT,
                    RPC_C_AUTHZ_NONE,
                    None,
                    RPC_C_AUTHN_LEVEL_CALL,
                    RPC_C_IMP_LEVEL_IMPERSONATE,
                    None,
                    EOAC_NONE,
                )
                .ok()?;
                Some(service)
            };
            let monitors = [r"ROOT\LibreHardwareMonitor", r"ROOT\OpenHardwareMonitor"]
                .into_iter()
                .filter_map(connect)
                .collect();
            let asus = connect(r"ROOT\WMI").and_then(asus_input);
            Some(Self {
                monitors,
                asus,
                _apartment: apartment,
            })
        }
    }

    pub(super) fn read(&self, extra: Extra, load: &mut Load) {
        for service in &self.monitors {
            let Some(iter) = query(
                service,
                "SELECT Identifier, SensorType, Name, Value FROM Sensor WHERE SensorType='Temperature' OR SensorType='Power'",
            ) else {
                continue;
            };
            for _ in 0..512 {
                let Some(row) = next(&iter) else {
                    break;
                };
                if !text(&row, w!("Identifier"))
                    .is_some_and(|s| s.split('/').any(|part| part.ends_with("cpu")))
                {
                    continue;
                }
                let Some(name) = text(&row, w!("Name")) else {
                    continue;
                };
                let Some(v) = value(&row, w!("Value")).and_then(|v| f64::try_from(&v).ok()) else {
                    continue;
                };
                match text(&row, w!("SensorType")).as_deref() {
                    Some("temperature")
                        if extra.cpu_temp
                            && load.cpu_temp.is_none()
                            && matches!(
                                name.as_str(),
                                "cpu package"
                                    | "cpu (tctl/tdie)"
                                    | "core (tctl/tdie)"
                                    | "cpu die (average)"
                                    | "cpu core"
                                    | "core max"
                            )
                            && (1.0..=135.).contains(&v) =>
                    {
                        load.cpu_temp = Some(v.round() as u16)
                    }
                    Some("power")
                        if extra.cpu_power
                            && load.cpu_w.is_none()
                            && name == "cpu package"
                            && (0.0..=1500.).contains(&v) =>
                    {
                        load.cpu_w = Some(v.round() as u32)
                    }
                    _ => {}
                }
            }
        }
        if extra.cpu_temp
            && load.cpu_temp.is_none()
            && let Some((service, path, input)) = &self.asus
        {
            let mut result = None;
            unsafe {
                if service
                    .ExecMethod(
                        path,
                        &BSTR::from("DSTS"),
                        WBEM_GENERIC_FLAG_TYPE(0),
                        None,
                        input,
                        Some(&mut result),
                        None,
                    )
                    .is_ok()
                    && let Some(raw) = result
                        .and_then(|r| value(&r, w!("device_status")))
                        .and_then(|v| i32::try_from(&v).ok())
                    && (0x10001..=0x10087).contains(&raw)
                {
                    load.cpu_temp = Some((raw - 0x10000) as u16);
                }
            }
        }
    }
}
