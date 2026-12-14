//! Thunderobot ML903 NearLink mouse on its NearLink receiver (369B:0024).
//!
//! Protocol from the original BatteryHub (GPL-3.0, src/drivers/ml903_nearlink.cpp), hardware-tested
//! there on a real ML903: a read-only 64-byte query on FFA0:0002, `A0 02` and zeros, answered by
//! `A1 02 ...` with the marker `02 25` at bytes 20-21 and the level at byte 22. Not tried here.
use crate::device::{DeviceKind, DeviceStatus, PollContext};
use crate::hid::HidDev;

const VID: u16 = 0x369B;
const PID: u16 = 0x0024;
const LEN: usize = 64;
const REPLY_MS: u64 = 1000;

/// The level from a reply (report id included).
pub fn parse(r: &[u8]) -> Option<i32> {
    (r.len() == LEN && r[..2] == [0xA1, 0x02] && r[20..22] == [0x02, 0x25] && r[22] <= 100).then(|| i32::from(r[22]))
}

pub fn poll(ctx: &mut PollContext) {
    if ctx.is_claimed(VID, PID) {
        return;
    }
    let colls = ctx.find(VID, PID, |c| c.page() == 0xFFA0 && c.usage() == 0x0002 && c.in_len() as usize == LEN && c.out_len() as usize == LEN);
    if colls.is_empty() {
        return;
    }
    let base = DeviceStatus {
        key: "thunderobot:ml903:nearlink".into(),
        name: "Thunderobot ML903".into(),
        kind: DeviceKind::Mouse,
        via: "NearLink receiver".into(),
        hw: Some((VID, PID)),
        grace_sec: 1800,
        ..Default::default()
    };
    // The receiver stays listed while the mouse sleeps; the last reading is kept for the grace time.
    let status = match colls.iter().find_map(|c| HidDev::open(c)?.ask(&[0xA0, 0x02], REPLY_MS, parse)) {
        Some(percent) => DeviceStatus { percent, ..base },
        None => DeviceStatus { connected: false, ..base },
    };
    ctx.add(status, VID, PID);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(level: u8) -> Vec<u8> {
        let mut r = vec![0u8; LEN];
        r[..2].copy_from_slice(&[0xA1, 0x02]);
        r[20..22].copy_from_slice(&[0x02, 0x25]);
        r[22] = level;
        r
    }

    #[test]
    fn replies() {
        assert_eq!(parse(&reply(73)), Some(73));
        assert_eq!(parse(&reply(101)), None);
        let mut echo = reply(73);
        echo[0] = 0xA0; // the request read back
        assert_eq!(parse(&echo), None);
        let mut no_marker = reply(73);
        no_marker[21] = 0;
        assert_eq!(parse(&no_marker), None);
        assert_eq!(parse(&reply(73)[..63]), None);
    }
}
