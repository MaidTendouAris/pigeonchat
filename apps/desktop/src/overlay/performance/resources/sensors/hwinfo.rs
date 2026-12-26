//! HWiNFO local Sensors SM2. Read a bounded copy under the producer's
//! mutex, then release the mapping before parsing. Offsets and strides
//! come from the packed header, never from native struct alignment.
use super::{Extra, Load};
use std::time::{SystemTime, UNIX_EPOCH};
use windows::{
    Win32::{
        Foundation::{WAIT_ABANDONED, WAIT_OBJECT_0},
        System::{Memory::*, Threading::*},
    },
    core::{Owned, w},
};

fn word(data: &[u8], offset: usize) -> Option<usize> {
    Some(u32::from_le_bytes(data.get(offset..offset + 4)?.try_into().ok()?) as usize)
}

fn snapshot() -> Option<Vec<u8>> {
    // SAFETY: map only read-only, size-checked views. The OS refuses a
    // mapping beyond the backing section. Never retain shared references.
    unsafe {
        let mapping = Owned::new(
            OpenFileMappingW(FILE_MAP_READ.0, false, w!(r"Global\HWiNFO_SENS_SM2")).ok()?,
        );
        let mutex = Owned::new(
            OpenMutexW(
                SYNCHRONIZATION_SYNCHRONIZE | MUTEX_MODIFY_STATE,
                false,
                w!(r"Global\HWiNFO_SM2_MUTEX"),
            )
            .ok()?,
        );
        match WaitForSingleObject(*mutex, 10) {
            WAIT_OBJECT_0 => (),
            WAIT_ABANDONED => {
                let _ = ReleaseMutex(*mutex);
                return None;
            }
            _ => return None,
        }
        let copy = |len: usize| -> Option<Vec<u8>> {
            let view = MapViewOfFile(*mapping, FILE_MAP_READ, 0, 0, len);
            if view.Value.is_null() {
                return None;
            }
            let mut out = vec![0; len];
            std::ptr::copy_nonoverlapping(view.Value.cast::<u8>(), out.as_mut_ptr(), len);
            let _ = UnmapViewOfFile(view);
            Some(out)
        };
        let result = copy(44).and_then(|header| {
            let end = word(&header, 32)?
                .checked_add(word(&header, 36)?.checked_mul(word(&header, 40)?)?)?;
            (44..=4 * 1024 * 1024).contains(&end).then(|| copy(end))?
        });
        let _ = ReleaseMutex(*mutex);
        result
    }
}

pub(super) fn read(extra: Extra, load: &mut Load) {
    if let Some(data) = snapshot()
        && let Ok(time) = SystemTime::now().duration_since(UNIX_EPOCH)
    {
        parse(&data, time.as_secs(), extra, load);
    }
}

fn parse(data: &[u8], now: u64, extra: Extra, load: &mut Load) -> Option<()> {
    let signature = data.get(..4)?;
    if signature != b"SiWH" && signature != b"HWiS" {
        return None;
    }
    let poll = u64::from_le_bytes(data.get(12..20)?.try_into().ok()?);
    if poll.abs_diff(now) > 30 {
        return None;
    }
    let (offset, stride, count) = (word(data, 32)?, word(data, 36)?, word(data, 40)?);
    if offset < 44 || stride < 292 || count > 8192 {
        return None;
    }
    let readings = data.get(offset..offset.checked_add(stride.checked_mul(count)?)?)?;
    let text = |bytes: &[u8]| {
        String::from_utf8_lossy(bytes.split(|&b| b == 0).next().unwrap_or_default())
            .trim()
            .to_ascii_lowercase()
    };
    let mut rank = 0;
    for row in readings.chunks_exact(stride) {
        let kind = word(row, 0)?;
        if !matches!(kind, 1 | 5) {
            continue;
        }
        let label = text(&row[12..140]);
        let unit = text(&row[268..284]);
        let mut value = f64::from_le_bytes(row[284..292].try_into().ok()?);
        if !value.is_finite() {
            continue;
        }
        if kind == 1 && extra.cpu_temp && (unit.ends_with('c') || unit.ends_with('f')) {
            if unit.ends_with('f') {
                value = (value - 32.) / 1.8;
            }
            let priority = match label.as_str() {
                "cpu package" | "cpu (tctl/tdie)" => 3,
                "cpu die (average)" | "cpu (tdie)" | "cpu tdie" => 2,
                "core max" | "cpu cores (average)" => 1,
                _ => 0,
            };
            if priority > rank && (1.0..=135.).contains(&value) {
                rank = priority;
                load.cpu_temp = Some(value.round() as u16);
            }
        } else if kind == 5
            && extra.cpu_power
            && unit == "w"
            && label.starts_with("cpu package power")
            && (0.0..=1500.).contains(&value)
        {
            load.cpu_w = Some(value.round() as u32);
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shared_readings_are_bounded_and_stale_or_unrelated_sensors_are_ignored() {
        let extra = Extra {
            cpu_temp: true,
            cpu_power: true,
            ..Default::default()
        };
        let mut bytes = vec![0u8; 64 + 3 * 320];
        bytes[..4].copy_from_slice(b"SiWH");
        bytes[12..20].copy_from_slice(&42u64.to_le_bytes());
        for (offset, n) in [(32, 64u32), (36, 320), (40, 3)] {
            bytes[offset..offset + 4].copy_from_slice(&n.to_le_bytes());
        }
        for (i, (label, kind, unit, value)) in [
            ("CPU Package", 1, b'C', 61.5f64),
            ("GPU Temperature", 1, b'C', 97.),
            ("CPU Package Power", 5, b'W', 25.),
        ]
        .into_iter()
        .enumerate()
        {
            let row = &mut bytes[64 + i * 320..];
            row[0] = kind;
            row[268] = unit;
            row[12..12 + label.len()].copy_from_slice(label.as_bytes());
            row[284..292].copy_from_slice(&value.to_le_bytes());
        }
        let mut load = Load::default();
        assert!(parse(&bytes, 100, extra, &mut load).is_none());
        assert!(parse(&bytes[..250], 42, extra, &mut load).is_none());
        assert_eq!(load, Load::default());
        parse(&bytes, 42, extra, &mut load).unwrap();
        assert_eq!((load.cpu_temp, load.cpu_w), (Some(62), Some(25)));
    }
}
