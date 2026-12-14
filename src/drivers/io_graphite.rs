//! IO Graphite 2 Pro Wireless over its 2.4 GHz receiver (see issue #683).
//!
//! Like the ATK Mercury, this headset answers a request on FF22 via SetFeature followed by
//! GetFeature 300 ms later. The frames below are fixed reads for the tested build 0309.
//! The full version and power-structure pointer must match before requesting charge data.

use crate::device::{DeviceKind, DeviceStatus, PollContext};
use crate::hid::{HidColl, HidDev, product_string};
use crate::util::sleep_ms;

const VID: u16 = 0x4C4A;
const PID: u16 = 0x4155;
const USB_REVISION: u16 = 0x0012;
const PRODUCT: &str = "Graphite 2 Pro Wireless";
const REPORT: u8 = 0xAA;
const LEN: usize = 64;
const VERSION_REQUEST: &[u8] = &[REPORT, 0x01, 0x00];
const POINTER_REQUEST: &[u8] = &[REPORT, 0x03, 0x00, 0x01, 0x04, 0x01, 0x00, 0xF9, 0xF8];
const POWER_REQUEST: &[u8] = &[REPORT, 0x03, 0x00, 0x01, 0x10, 0x01, 0x00, 0xF9, 0xD0];
const VERSION_REPLY: &[u8] = &[REPORT, 0x01, 0x00, 0x00, 0x03, 0x09, 0xFF, 0x25, 0x12, 0x04, 0x17, 0x08];
const POINTER_REPLY: &[u8] = &[REPORT, 0x03, 0x04, 0xC0, 0xF9, 0x00, 0x01, 0xF9, 0xF8];

#[derive(Debug, PartialEq, Eq)]
struct Reading {
    percent: i32,
    millivolts: i32,
}

fn request(prefix: &[u8]) -> [u8; LEN] {
    let mut buffer = [0; LEN];
    buffer[..prefix.len()].copy_from_slice(prefix);
    buffer
}

fn read_power(mut exchange: impl FnMut(&[u8; LEN]) -> Option<Vec<u8>>) -> Option<Reading> {
    let version = exchange(&request(VERSION_REQUEST))?;
    if version.len() != LEN || !version.starts_with(VERSION_REPLY) {
        return None;
    }
    let pointer = exchange(&request(POINTER_REQUEST))?;
    if pointer.len() != LEN || !pointer.starts_with(POINTER_REPLY) {
        return None;
    }

    let reply = exchange(&request(POWER_REQUEST))?;
    if reply.len() != LEN || !reply.starts_with(&[REPORT, 0x03, 0x10]) {
        return None;
    }
    let [cutoff, low, voltage_uv, percent] = [3, 7, 11, 15].map(|i| u32::from_le_bytes([reply[i], reply[i + 1], reply[i + 2], reply[i + 3]]));
    if (cutoff, low) != (3_400_000, 3_600_000) || !(2_600_000..=4_550_000).contains(&voltage_uv) || percent > 100 {
        return None;
    }
    Some(Reading { percent: percent as i32, millivolts: (voltage_uv / 1000) as i32 })
}

fn collection_matches(c: &HidColl) -> bool {
    c.iface == 0
        && (c.page(), c.usage()) == (0xFF22, 1)
        && (c.in_len(), c.out_len(), usize::from(c.feat_len())) == (0, 0, LEN)
        && c.n_feature_value_caps == 1
        && c.path.to_ascii_lowercase().contains("&mi_00&col02#")
}

pub fn poll(ctx: &mut PollContext) {
    if ctx.is_claimed(VID, PID) {
        return;
    }
    let collections = ctx.find(VID, PID, collection_matches);
    let mut matches = collections.iter().filter_map(|coll| {
        let device = HidDev::open_feature_only(coll)?;
        (device.supports_feature_report(USB_REVISION, REPORT) && product_string(coll) == PRODUCT).then_some(device)
    });
    let Some(device) = matches.next() else {
        return;
    };
    if matches.next().is_some() {
        return;
    }
    let reading = read_power(|frame| {
        if !device.set_feature(frame) {
            return None;
        }
        sleep_ms(300);
        device.get_feature(REPORT)
    });
    let base = DeviceStatus {
        key: "io_graphite:4155".into(),
        name: "IO Graphite 2 Pro Wireless".into(),
        kind: DeviceKind::Headset,
        via: "2.4 GHz receiver".into(),
        hw: Some((VID, PID)),
        grace_sec: 600,
        ..Default::default()
    };
    let status = match reading {
        Some(Reading { percent, millivolts }) => DeviceStatus { percent, millivolts, ..base },
        None => DeviceStatus { connected: false, ..base },
    };
    ctx.add(status, VID, PID);
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAPTURE_90: &[u8] = &[0xAA, 0x03, 0x10, 0x40, 0xE1, 0x33, 0, 0x80, 0xEE, 0x36, 0, 0xC8, 0xB8, 0x3D, 0, 0x5A, 0, 0, 0];

    #[test]
    fn reads_captured_report_and_only_uses_fixed_frames() {
        let mut frames = [(VERSION_REQUEST, VERSION_REPLY), (POINTER_REQUEST, POINTER_REPLY), (POWER_REQUEST, CAPTURE_90)].into_iter();
        let reading = read_power(|frame| {
            let (prefix, reply) = frames.next().expect("unexpected request");
            assert_eq!(frame, &request(prefix));
            Some(request(reply).to_vec())
        });
        assert!(frames.next().is_none());
        assert_eq!(reading, Some(Reading { percent: 90, millivolts: 4045 }));
    }

    #[test]
    fn stops_at_unrecognised_version_or_pointer() {
        let mut wrong_version = request(VERSION_REPLY);
        wrong_version[5] = 0x08;
        let mut wrong_pointer = request(POINTER_REPLY);
        wrong_pointer[3] = 0xC4;
        for mut frames in [vec![wrong_version], vec![request(VERSION_REPLY), wrong_pointer]] {
            let mut replies = frames.drain(..);
            assert!(read_power(|_| Some(replies.next().expect("sent a request after a mismatch").to_vec())).is_none());
            assert!(replies.next().is_none());
        }
    }

    #[test]
    fn rejects_stale_and_invalid_reports() {
        let mut invalid = request(CAPTURE_90);
        invalid[15] = 101;
        for report in [request(POWER_REQUEST).to_vec(), invalid.to_vec(), CAPTURE_90.to_vec()] {
            let mut replies = [request(VERSION_REPLY).to_vec(), request(POINTER_REPLY).to_vec(), report].into_iter();
            assert!(read_power(|_| replies.next()).is_none());
        }
    }
}
