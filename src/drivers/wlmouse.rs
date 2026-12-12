//! WLMOUSE mice (VID 36A7: Beast X, Beast X Mini, Mini Pro, Max) over their 2.4 GHz receivers.
//!
//! Protocol from HaloBattery (providers/wlmouse.py, MIT), which credits mouse-battery-tray (MIT).
//! The vendor collection (usage page FFFF, 65-byte feature report, report ID 0) answers a status
//! query:
//!
//!   request  (feature SET)  00 | 00 00 02 02 00 83 | 00 ... (65 bytes)
//!   reply    (feature GET)  A1|A2 ?? ?? 02 00 83 CC NN ...
//!            CC  charging (non-zero)
//!            NN  battery level 0..100 %
//!
//! The reply is found by scanning for `02 00 83` preceded by A1/A2 three bytes earlier, so a
//! leading report-ID byte does not matter. The receiver needs a moment to fetch the answer from the
//! mouse. No reply means the mouse is off or asleep.
//!
//! The Gen.1 Beast X 4K (`36A7:A887` wireless, `36A7:A888` cable) does not expose that FFFF
//! collection. Its vendor channel is `FF1C:0092` (64-byte interrupt reports) and carries battery
//! queries in report `0x04`, command `0x1A`, with a CRC-16/MODBUS over bytes `[3..32)`:
//!
//!   request  04 CRC_LO CRC_HI 1A 00 00 00 00 ...   (64 bytes, verified on an A887)
//!   reply    04 CRC_LO CRC_HI 1A 00 00 00 00 NN CC ...   NN = level 1..100 %, CC = charging
//!
//! The reply's CRC covers the same `[3..32)` range and was valid on every captured frame. Byte 8 is
//! the level and byte 9 is 1 while the mouse is on USB power (charging), 0 on battery: plugging and
//! unplugging the cable toggled it 0 -> 1 -> 0 -> 1 on hardware. Bytes 16 and 19..24 only show up
//! briefly after plugging in, so they are not the charging flag.
use crate::device::{DeviceKind, DeviceStatus, PollContext};
use crate::hid::{self, HidColl, HidDev};
use crate::util::{hex4, sleep_ms};

const VID: u16 = 0x36A7;
const QUERY: [u8; 7] = [0x00, 0x00, 0x00, 0x02, 0x02, 0x00, 0x83];

/// Gen.1 Beast X 4K: interrupt report `0x04`, battery command `0x1A`.
const W4K_REPORT: u8 = 0x04;
const W4K_BATTERY: u8 = 0x1A;

fn model(pid: u16) -> Option<&'static str> {
    Some(match pid {
        0xA887 => "WLmouse Beast X 4K",
        0xA885 => "WLmouse Beast X Mini",
        0xA868 => "WLmouse Beast X Mini Pro",
        0xA880 => "WLmouse Beast X Max",
        0xA856 => "WLmouse Beast X V2",
        0xA860 => "WLmouse Beast G",
        0xA870 => "WLmouse Beast X Pro",
        0xA878 => "WLmouse Sword X 8K",
        0xA883 => "WLmouse Beast X 8K",
        _ => return None,
    })
}

/// Finds the status reply in a feature report: Some((level, charging)).
pub fn parse(r: &[u8]) -> Option<(i32, bool)> {
    (5..r.len().saturating_sub(2)).find_map(|i| {
        let hit = r[i] == 0x83 && r[i - 1] == 0x00 && r[i - 2] == 0x02 && matches!(r[i - 5], 0xA1 | 0xA2);
        (hit && r[i + 2] <= 100).then(|| (r[i + 2] as i32, r[i + 1] != 0))
    })
}

fn query(c: &HidColl) -> Option<(i32, bool)> {
    let d = HidDev::open(c).or_else(|| HidDev::open_feature_only(c))?;
    if !d.set_feature(&QUERY) {
        return None;
    }
    // The receiver relays the query to the mouse; poll for the answer for up to ~0.8 s.
    for _ in 0..16 {
        sleep_ms(50);
        if let Some(v) = d.get_feature(0).and_then(|r| parse(&r)) {
            return Some(v);
        }
    }
    None
}

/// CRC-16/MODBUS (reflected, polynomial `0xA001`, initial `0xFFFF`) over `bytes`.
pub fn crc16_modbus(bytes: &[u8]) -> u16 {
    let mut crc = 0xFFFFu16;
    for &b in bytes {
        crc ^= u16::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xA001 } else { crc >> 1 };
        }
    }
    crc
}

/// The 64-byte Beast X 4K battery request: report `0x04`, command `0x1A`, CRC over `[3..32)`.
pub fn battery_request() -> [u8; 64] {
    let mut p = [0u8; 64];
    p[0] = W4K_REPORT;
    p[3] = W4K_BATTERY;
    let crc = crc16_modbus(&p[3..32]);
    p[1] = (crc & 0xFF) as u8;
    p[2] = (crc >> 8) as u8;
    p
}

/// The raw (CRC-less) variant: the wired `A888` answers this one and leaves `[1..3)` as `00 00`.
pub fn battery_request_raw() -> [u8; 64] {
    let mut p = [0u8; 64];
    p[0] = W4K_REPORT;
    p[3] = W4K_BATTERY;
    p
}

/// The Gen.1 Beast X 4K's vendor collection: `FF1C:0092` in practice, `In=Out>=64` with report `0x04`.
fn is_4k_collection(c: &HidColl) -> bool {
    c.page() >= 0xFF00 && c.in_len() >= 64 && c.out_len() >= 64
}

/// Level and charging state from a Beast X 4K report-`0x04` reply.
/// Byte 9 is 1 while the mouse is on USB power (charging) and 0 on battery; byte 16 and the
/// 19..24 block only appear briefly after plugging in, so they are not used.
///
/// The receiver (`A887`) answers the CRC request and returns a valid CRC. The wired `A888`
/// answers the raw request and returns `[1..3) = 00 00`, so a zero CRC is accepted as well; a
/// raw request echo has level 0 and is still rejected by the level check.
pub fn parse_4k(r: &[u8]) -> Option<(i32, bool)> {
    if r.len() < 32 || r[0] != W4K_REPORT || r[3] != W4K_BATTERY {
        return None;
    }
    let stored = u16::from_le_bytes([r[1], r[2]]);
    let crc_ok = stored == crc16_modbus(&r[3..32]);
    if stored != 0 && !crc_ok {
        return None;
    }
    let level = i32::from(r[8]);
    (1..=100).contains(&level).then_some((level, r[9] != 0))
}

fn query_4k(c: &HidColl) -> Option<(i32, bool)> {
    let d = HidDev::open(c)?;
    // A888 (wired) only answers the raw request; A887 (receiver) accepts both, so try raw first
    // and fall back to the CRC request.
    d.ask(&battery_request_raw(), 350, parse_4k).or_else(|| d.ask(&battery_request(), 350, parse_4k))
}

/// The mouse a USB-cable id belongs to: its cable and its receiver are one device (one key).
/// Only pairs seen on hardware (#4: the Beast X Mini's cable is `A886`, its receiver `A885`).
fn receiver_of(pid: u16) -> Option<u16> {
    match pid {
        0xA886 => Some(0xA885),
        // Beast X 4K on its USB cable; its receiver is A887 (one mouse, one key).
        0xA888 => Some(0xA887),
        // Beast G: WL MOUSE HUB's device list, as recorded by the original C++ BatteryHub.
        0xA861 => Some(0xA860),
        // The original's other cable and receiver pairs.
        0xA869 => Some(0xA868),
        0xA871 => Some(0xA870),
        0xA879 => Some(0xA878),
        0xA884 => Some(0xA883),
        _ => None,
    }
}

pub fn poll(ctx: &mut PollContext) {
    // One entry per mouse: on its cable and its receiver at the same time it is read once, the
    // cable's answer first (it also says whether it charges).
    let mut found_by: Vec<(DeviceStatus, u16)> = Vec::new();
    for (vid, pid) in ctx.products(VID) {
        if matches!(pid, 0xA887 | 0xA888) && !ctx.find(vid, pid, is_4k_collection).is_empty() {
            poll_4k(ctx, vid, pid, &mut found_by);
            continue;
        }
        let mut colls = ctx.find(vid, pid, |c| c.page() == 0xFFFF && c.feat_len() >= 64);
        if colls.is_empty() {
            continue;
        }
        colls.sort_by_key(|c| c.usage() != 0);
        let cable = receiver_of(pid);
        let mouse = cable.unwrap_or(pid);
        let name = model(mouse).map(String::from).unwrap_or_else(|| {
            let n = crate::report::clean_name(&hid::product_string(&colls[0]));
            if n.is_empty() || n == "?" { "WLmouse mouse".into() } else { n }
        });
        let found = colls.iter().find_map(query);
        // Both ids are ours, also the one whose answer is not kept.
        ctx.claim(vid, pid);
        let base = DeviceStatus {
            key: format!("wlmouse:{}", hex4(mouse)),
            name,
            kind: DeviceKind::Mouse,
            via: if cable.is_some() { "USB cable".into() } else { "2.4 GHz receiver".into() },
            hw: Some((vid, pid)),
            grace_sec: 60,
            ..Default::default()
        };
        let s = match found {
            Some((level, charging)) => DeviceStatus { percent: level, charging, ..base },
            None => DeviceStatus { connected: false, ..base },
        };
        match found_by.iter_mut().find(|(o, _)| o.key == s.key) {
            // The other one already answered (the cable before the receiver): keep the better.
            Some(slot) => {
                if (s.connected && !slot.0.connected) || (s.connected && cable.is_some()) {
                    *slot = (s, pid);
                }
            }
            None => found_by.push((s, pid)),
        }
    }
    for (s, pid) in found_by {
        ctx.add(s, VID, pid);
    }
}

/// The Gen.1 Beast X 4K path: read report `0x04` from its `FF1C:0092` vendor collection. The cable
/// (`A888`) and the receiver (`A887`) are one mouse with one key, the cable's answer preferred.
fn poll_4k(ctx: &mut PollContext, vid: u16, pid: u16, found_by: &mut Vec<(DeviceStatus, u16)>) {
    let colls = ctx.find(vid, pid, is_4k_collection);
    if colls.is_empty() {
        return;
    }
    let cable = receiver_of(pid);
    let mouse = cable.unwrap_or(pid);
    // Both ids are ours, also the one whose answer is not kept.
    ctx.claim(vid, pid);
    let Some((level, charging)) = colls.iter().find_map(query_4k) else {
        // Asleep or off: no entry, so the app keeps the last level dimmed for `grace_sec`.
        return;
    };
    let name = model(mouse).map(String::from).unwrap_or_else(|| {
        let n = crate::report::clean_name(&hid::product_string(&colls[0]));
        if n.is_empty() || n == "?" { "WLmouse mouse".into() } else { n }
    });
    let base = DeviceStatus {
        key: format!("wlmouse:{}", hex4(mouse)),
        name,
        kind: DeviceKind::Mouse,
        via: if cable.is_some() { "USB cable".into() } else { "2.4 GHz receiver".into() },
        hw: Some((vid, pid)),
        grace_sec: 1800,
        ..Default::default()
    };
    let s = DeviceStatus { percent: level, charging, ..base };
    match found_by.iter_mut().find(|(o, _)| o.key == s.key) {
        // The other one already answered (the cable before the receiver): keep the better.
        Some(slot) => {
            if (s.connected && !slot.0.connected) || (s.connected && cable.is_some()) {
                *slot = (s, pid);
            }
        }
        None => found_by.push((s, pid)),
    }
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn cable_and_receiver_are_one_mouse() {
        assert_eq!(super::receiver_of(0xA886), Some(0xA885));
        assert_eq!(super::receiver_of(0xA888), Some(0xA887));
        assert_eq!(super::receiver_of(0xA885), None);
    }

    #[test]
    fn reply() {
        let mut r = vec![0u8; 65];
        r[..8].copy_from_slice(&[0xA1, 0x00, 0x02, 0x02, 0x00, 0x83, 0x00, 0x4D]);
        assert_eq!(parse(&r), Some((77, false)));
        // With a leading report-ID byte, charging.
        let mut r = vec![0u8; 65];
        r[..9].copy_from_slice(&[0x00, 0xA2, 0x00, 0x02, 0x02, 0x00, 0x83, 0x01, 0x32]);
        assert_eq!(parse(&r), Some((50, true)));
    }

    #[test]
    fn not_a_reply() {
        // Our own query echoed back, and a level out of range.
        let mut q = vec![0u8; 65];
        q[1..7].copy_from_slice(&[0x00, 0x00, 0x02, 0x02, 0x00, 0x83]);
        assert_eq!(parse(&q), None);
        let mut r = vec![0u8; 65];
        r[..8].copy_from_slice(&[0xA1, 0x00, 0x02, 0x02, 0x00, 0x83, 0x00, 0xFF]);
        assert_eq!(parse(&r), None);
    }

    #[test]
    fn beast_x_4k_request_and_reply() {
        // Captured on an A887 (fw 0x0111): 04 6B AF 1A ... asks for the level.
        assert_eq!(&super::battery_request()[..5], &[0x04, 0x6B, 0xAF, 0x1A, 0x00]);
        // Its captured answer (second capture, tail zeroed): 04 C0 13 1A 00 ... 60 00 -> 96 %, battery.
        let mut r = vec![0u8; 64];
        r[..10].copy_from_slice(&[0x04, 0xC0, 0x13, 0x1A, 0x00, 0x00, 0x00, 0x00, 0x60, 0x00]);
        assert_eq!(super::parse_4k(&r), Some((96, false)));

        // Byte 9 becomes 1 while the mouse is on USB power; plugging/unplugging toggled it
        // 0 -> 1 -> 0 -> 1 on hardware. Recompute the CRC for that byte.
        let mut charging = r.clone();
        charging[9] = 0x01;
        let crc = super::crc16_modbus(&charging[3..32]);
        charging[1] = (crc & 0xFF) as u8;
        charging[2] = (crc >> 8) as u8;
        assert_eq!(super::parse_4k(&charging), Some((96, true)));

        // A888 (wired) answers the raw request and leaves [1..3) as 00 00; accept that reply.
        assert_eq!(&super::battery_request_raw()[..5], &[0x04, 0x00, 0x00, 0x1A, 0x00]);
        let mut raw = vec![0u8; 64];
        raw[..10].copy_from_slice(&[0x04, 0x00, 0x00, 0x1A, 0x00, 0x00, 0x00, 0x00, 0x60, 0x01]);
        assert_eq!(super::parse_4k(&raw), Some((96, true)));
        // A raw request echo has level 0, so it is not a reading.
        raw[8] = 0;
        assert_eq!(super::parse_4k(&raw), None);

        // A wrong command, a damaged CRC and an out-of-range level are not readings.
        let mut other = r.clone();
        other[3] = 0x50;
        assert_eq!(super::parse_4k(&other), None);
        let mut damaged = r.clone();
        damaged[1] ^= 0x01;
        assert_eq!(super::parse_4k(&damaged), None);
        let mut zero = r.clone();
        zero[8] = 0;
        let crc = super::crc16_modbus(&zero[3..32]);
        zero[1] = (crc & 0xFF) as u8;
        zero[2] = (crc >> 8) as u8;
        assert_eq!(super::parse_4k(&zero), None);
    }

    #[test]
    fn beast_x_4k_collection_and_name() {
        let mut c = crate::hid::HidColl::default();
        c.usage_page = 0xFF1C;
        c.input_len = 64;
        c.output_len = 64;
        assert!(super::is_4k_collection(&c));
        c.usage_page = 0xFFFF;
        c.input_len = 0;
        c.output_len = 0;
        c.feature_len = 65;
        assert!(!super::is_4k_collection(&c));
        assert_eq!(super::model(0xA887), Some("WLmouse Beast X 4K"));
        assert_eq!(super::receiver_of(0xA888), Some(0xA887));
    }
}
