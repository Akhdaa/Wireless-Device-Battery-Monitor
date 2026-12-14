//! "Try to read unknown devices" (off by default): a USB product no driver claims is asked for its
//! battery when one of its HID collections has exactly the layout of a protocol family several brands
//! share. Ported from the original BatteryHub's autodetect (GPL-3.0, src/drivers/autodetect.cpp), with
//! six of its families: Compx, Raigor, DriverCore, Sinowealth, Semico and NuPhy.
//!
//! Every query is a read, but a device of another protocol could still take a foreign frame badly, so
//! the pass is narrow: only products nobody claimed (it runs after every driver and the standard HID
//! battery check), only exact layouts, never a product that calls itself a bootloader or firmware
//! updater, never one already shown through Bluetooth, and a product that stays silent is asked less
//! and less often. A family that answered is the only one asked of that product afterwards.
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::sdi::container_of_interface;
use crate::device::{DeviceKind, DeviceStatus, PollContext};
use crate::hid::{self, HidColl};
use crate::util::hex4;

/// Settings value (DWORD): 1 = try unknown devices.
pub const VALUE: &str = "TryUnknownDevices";

pub fn enabled() -> bool {
    crate::util::reg_get_dword(crate::install::TASKBAR.settings_key, VALUE) == Some(1)
}

struct Family {
    name: &'static str,
    label: &'static str,
    kind: DeviceKind,
    matches: fn(&HidColl) -> bool,
    /// `Some(Some((level, charging)))`: the device answered; `Some(None)`: only its receiver did.
    read: fn(&HidColl) -> Option<Option<(i32, bool)>>,
}

fn compx_layout(c: &HidColl) -> bool {
    c.page() == 0xFF02 && c.usage() == 0x0002 && c.in_len() == 17 && c.out_len() == 17
}

fn raigor_layout(c: &HidColl) -> bool {
    c.page() == 0xFFB5 && c.usage() == 0x0001 && c.in_len() == 8 && c.out_len() == 8
}

fn drivercore_layout(c: &HidColl) -> bool {
    c.page() == 0xFFFF && c.usage() == 0x0000 && c.in_len() == 0 && c.out_len() == 0 && c.feat_len() == 65
}

fn sinowealth_layout(c: &HidColl) -> bool {
    c.iface == 1 && c.page() == 0xFF00 && c.usage() == 0x0001 && c.feat_len() == 8 && c.in_len() == 0 && c.out_len() == 0
}

fn semico_layout(c: &HidColl) -> bool {
    c.iface == 0 && c.page() == 0xFF02 && c.usage() == 0x0002 && c.in_len() == 65 && c.out_len() == 65
}

fn nuphy_layout(c: &HidColl) -> bool {
    c.vid == 0x19F5 && c.page() == 0x0001 && c.usage() == 0x0000 && c.in_len() == 65 && c.out_len() == 65 && c.feat_len() == 0
}

fn raigor_read(c: &HidColl) -> Option<Option<(i32, bool)>> {
    super::raigor::read(c).map(|(percent, connected)| (connected && percent > 0).then_some((percent, false)))
}

const FAMILIES: [Family; 6] = [
    Family { name: "compx", label: "Compx", kind: DeviceKind::Mouse, matches: compx_layout, read: super::compx::autodetect_read },
    Family { name: "semico", label: "Semico", kind: DeviceKind::Keyboard, matches: semico_layout, read: super::semico::autodetect_read },
    Family { name: "sinowealth", label: "Sinowealth", kind: DeviceKind::Mouse, matches: sinowealth_layout, read: super::sinowealth::autodetect_read },
    Family { name: "nuphy", label: "NuPhy", kind: DeviceKind::Keyboard, matches: nuphy_layout, read: super::nuphy::autodetect_read },
    Family { name: "raigor", label: "Raigor", kind: DeviceKind::Mouse, matches: raigor_layout, read: raigor_read },
    Family { name: "drivercore", label: "DriverCore", kind: DeviceKind::Mouse, matches: drivercore_layout, read: super::drivercore::autodetect_read },
];

/// Names of products in a mode where a frame could do harm.
fn looks_like_bootloader(name: &str) -> bool {
    let n = name.to_lowercase();
    ["boot", "firmware", "updater", "dfu", "upgrade"].iter().any(|w| n.contains(w))
}

/// What happened with a product so far.
#[derive(Default)]
struct Memory {
    /// Family that answered with a real level or a linked receiver.
    family: Option<usize>,
    misses: u32,
    next_ask: Option<Instant>,
}

static MEMORY: Mutex<Option<HashMap<(u16, u16), Memory>>> = Mutex::new(None);

/// How long a silent product is left alone after `misses` silent asks: 1, 2, 4 ... minutes, up to 8 hours.
fn back_off(misses: u32) -> Duration {
    Duration::from_secs(60 * (1u64 << misses.min(8)))
}

pub fn poll(ctx: &mut PollContext) {
    if !enabled() {
        return;
    }
    let products: Vec<(u16, u16)> = {
        let mut v: Vec<(u16, u16)> = ctx.colls.iter().filter(|c| !ctx.is_claimed(c.vid, c.pid)).map(|c| (c.vid, c.pid)).collect();
        v.sort();
        v.dedup();
        v
    };
    for (vid, pid) in products {
        let now = Instant::now();
        let mut guard = MEMORY.lock().unwrap_or_else(|e| e.into_inner());
        let memory = guard.get_or_insert_with(HashMap::new).entry((vid, pid)).or_default();
        if memory.next_ask.is_some_and(|t| now < t) {
            continue;
        }
        let colls = ctx.find(vid, pid, |_| true);
        if colls.iter().any(|c| !ctx.bt_containers.is_empty() && container_of_interface(&c.path).is_some_and(|k| ctx.bt_containers.contains(&k))) {
            continue;
        }
        let name = colls.iter().map(hid::product_string).find(|n| !n.is_empty()).unwrap_or_default();
        if looks_like_bootloader(&name) {
            continue;
        }
        let mut answered = None;
        for (i, family) in FAMILIES.iter().enumerate() {
            if memory.family.is_some_and(|f| f != i) {
                continue;
            }
            let matching: Vec<&HidColl> = colls.iter().filter(|c| (family.matches)(c)).collect();
            if matching.is_empty() {
                continue;
            }
            if let Some(reading) = matching.iter().find_map(|c| (family.read)(c)) {
                answered = Some((i, reading));
                break;
            }
        }
        match answered {
            None => {
                memory.misses += 1;
                memory.next_ask = Some(now + back_off(memory.misses));
            }
            Some((i, reading)) => {
                memory.family = Some(i);
                memory.misses = 0;
                memory.next_ask = None;
                drop(guard);
                let family = &FAMILIES[i];
                let Some((percent, charging)) = reading else {
                    ctx.claim(vid, pid); // the receiver answers, its device is off: nothing to show yet
                    continue;
                };
                if !(1..=100).contains(&percent) {
                    continue;
                }
                let generic = name.is_empty() || name.to_lowercase().contains("receiver") || name.to_lowercase().contains("dongle");
                let shown = if name.is_empty() { "Wireless device".to_string() } else { name };
                let kind = match hid::kind_from_collections(&ctx.colls, vid, pid) {
                    DeviceKind::Other => family.kind,
                    k => k,
                };
                ctx.add(
                    DeviceStatus {
                        key: format!("auto:{}:{}:{}", family.name, hex4(vid), hex4(pid)),
                        name: if generic { format!("{shown} ({}:{})", hex4(vid), hex4(pid)) } else { shown },
                        kind,
                        via: "2.4 GHz receiver".into(),
                        detail: format!("Auto-detected ({} protocol)", family.label),
                        hw: Some((vid, pid)),
                        grace_sec: 1800,
                        percent,
                        charging,
                        ..Default::default()
                    },
                    vid,
                    pid,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silent_products_are_asked_less_and_less() {
        assert_eq!(back_off(1), Duration::from_secs(120));
        assert!(back_off(3) > back_off(2));
        assert_eq!(back_off(50), Duration::from_secs(60 * 256));
    }

    #[test]
    fn bootloaders_are_never_asked() {
        assert!(looks_like_bootloader("Mouse Bootloader"));
        assert!(looks_like_bootloader("USB Firmware Updater"));
        assert!(!looks_like_bootloader("Pulsar X2 Receiver"));
    }
}
