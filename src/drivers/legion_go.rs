//! Lenovo Legion Go detachable controllers (VID 17EF).
//!
//! Over USB (its own cable, the charging grip, or docked to the tablet) the controller pushes a
//! status report on its vendor collection: usage page FFA0, usage 0003, interface 2, input report
//! 04 with byte 2 = 74 at about 40 Hz. Nothing has to be sent, so the driver only listens.
//!
//!   04 3C 74 MM 00 LL LS RL RS MO ?? ?? A1 A2 ...
//!   04     report ID
//!   3C     status frame marker (19 on older firmware, not checked)
//!   74     status sub-type
//!   LL LS  left level (0..100) and state
//!   RL RS  right level and state
//!   MO     input mode (0 XInput, 1 DInput, 2 FPS)
//!   A1 A2  attachment: 02 attached, 03 detached
//!
//! States: 01 on battery, 04 docked / charging, 03 charging, 00 with 0 % asleep.
//!
//! The same interface pushes other 04 reports (byte 2 = 10, 03 or 0F) whose battery bytes read
//! zero; a plugin that did not filter them showed a wrong level one time in five to ten reads, so
//! they are rejected here too.
//!
//! Protocol from HHD (GPL-3.0, github.com/hhd-dev/hhd), InputPlumber (GPL-3.0,
//! github.com/ShadowBlip/InputPlumber, src/drivers/lego/hid_report.rs), and the layout confirmed on
//! hardware by Controller Battery for Decky (github.com/tobipjuk/decky-controller-battery).
use crate::device::{DeviceKind, DeviceStatus, PollContext};
use crate::hid::HidDev;
use crate::util::{Deadline, hex4};

const VID: u16 = 0x17EF;
/// The controller's USB modes: gen 1 with 2025 firmware, and the Legion Go 2.
const PIDS: [u16; 4] = [0x61EB, 0x61EC, 0x61ED, 0x61EE];
/// The status input report and its sub-type byte.
const REPORT: u8 = 0x04;
const STATUS_SUB: u8 = 0x74;
/// The controllers push a frame about every 40 Hz; a few hundred milliseconds is plenty.
const LISTEN_MS: u64 = 400;
const ON_BATTERY: u8 = 0x01;
const CHARGING: u8 = 0x03;
const DOCKED: u8 = 0x04;

/// One side's reading: level in percent, and the state byte.
pub type Side = Option<(i32, u8)>;

/// Decodes one input report (report ID included): (left, right), each level and state.
///
/// A side that is asleep (state 00 with 0 %) comes back as `None`, so only the sides actually
/// present are reported.
pub fn decode(r: &[u8]) -> Option<(Side, Side)> {
    // Other 04 reports share the interface and carry zeroed battery bytes.
    if r.len() < 9 || r[0] != REPORT || r[2] != STATUS_SUB {
        return None;
    }
    let side =
        |level: u8, state: u8| -> Side { if level > 100 || !matches!(state, ON_BATTERY | CHARGING | DOCKED) { None } else { Some((level as i32, state)) } };
    let left = side(r[5], r[6]);
    let right = side(r[7], r[8]);
    if left.is_none() && right.is_none() { None } else { Some((left, right)) }
}

/// The name for one side of the controller.
pub fn side_name(side: &str) -> &'static str {
    match side {
        "left" => "Legion Go controller (left)",
        _ => "Legion Go controller (right)",
    }
}

fn status(pid: u16, side: &str, level: i32, state: u8) -> DeviceStatus {
    let via = if matches!(state, CHARGING | DOCKED) { "USB cable, charging" } else { "USB cable" };
    DeviceStatus {
        key: format!("legion-go:{}:{}", hex4(pid), side),
        name: side_name(side).to_string(),
        kind: DeviceKind::Gamepad,
        percent: level,
        charging: matches!(state, CHARGING | DOCKED),
        via: via.to_string(),
        hw: Some((VID, pid)),
        // The controller keeps being enumerated when it sleeps, so do not leave a stale entry behind.
        grace_sec: 300,
        ..Default::default()
    }
}

/// Polls every known PID, listens briefly on the vendor collection and reports each side that sent
/// a reading.
pub fn poll(ctx: &mut PollContext) {
    for pid in PIDS {
        if ctx.is_claimed(VID, pid) {
            continue;
        }
        let Some(coll) = ctx.find(VID, pid, |c| c.page() >= 0xFF00 && c.in_len() >= 9).into_iter().next() else {
            continue;
        };
        let Some(dev) = HidDev::open_read_only(&coll) else { continue };
        let end = Deadline::in_ms(LISTEN_MS);
        let mut reading = None;
        while !end.passed() {
            if let Some(found) = dev.read(end.left_ms()).and_then(|r| decode(&r)) {
                // The last decodable frame wins: within the window the level does not change.
                reading = Some(found);
            }
        }
        let Some((left, right)) = reading else { continue };
        if let Some((level, state)) = left {
            ctx.add(status(pid, "left", level, state), VID, pid);
        }
        if let Some((level, state)) = right {
            ctx.add(status(pid, "right", level, state), VID, pid);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_a_frame_with_both_sides_charging() {
        // Frame captured by InputPlumber with both controllers docked and charging.
        let frame = [0x04, 0x3C, 0x74, 0x01, 0x00, 0x64, 0x04, 0x63, 0x04, 0x01, 0x01, 0x01, 0x02, 0x02];
        assert_eq!(decode(&frame), Some((Some((100, 0x04)), Some((99, 0x04)))));
    }

    #[test]
    fn decodes_a_frame_on_battery() {
        let frame = [0x04, 0x3C, 0x74, 0x01, 0x00, 0x50, 0x01, 0x4B, 0x01, 1, 1, 1, 2, 2];
        assert_eq!(decode(&frame), Some((Some((80, 0x01)), Some((75, 0x01)))));
    }

    #[test]
    fn rejects_the_other_04_reports() {
        // Byte 2 = 0x10 carries zeroed battery bytes and must not be read as "0 %".
        assert_eq!(decode(&[0x04, 0x3C, 0x10, 0x01, 0x00, 0, 0, 0, 0, 1, 0, 1, 2, 2]), None);
        assert_eq!(decode(&[0x04, 0x3C, 0x03, 0x01, 0x00, 0, 0, 0, 0, 1, 0, 1, 2, 2]), None);
        assert_eq!(decode(&[0x04, 0x3C, 0x0F, 0x01, 0x00, 0, 0, 0, 0, 1, 0, 1, 2, 2]), None);
    }

    #[test]
    fn treats_a_sleeping_side_as_absent() {
        // State 00 with 0 %: the side is asleep, there is no reading.
        let frame = [0x04, 0x3C, 0x74, 0x01, 0x00, 0x00, 0x00, 0x4B, 0x01, 1, 1, 1, 2, 2];
        assert_eq!(decode(&frame), Some((None, Some((75, 0x01)))));
        // Both asleep: nothing to report.
        let both = [0x04, 0x3C, 0x74, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 1, 1, 1, 2, 2];
        assert_eq!(decode(&both), None);
    }

    #[test]
    fn rejects_a_truncated_report() {
        assert_eq!(decode(&[0x04, 0x3C, 0x74, 0x01, 0x00, 0x64]), None);
    }

    #[test]
    fn rejects_an_impossible_level() {
        let frame = [0x04, 0x3C, 0x74, 0x01, 0x00, 0xFF, 0x01, 0x4B, 0x01, 1, 1, 1, 2, 2];
        assert_eq!(decode(&frame), Some((None, Some((75, 0x01)))));
    }
}
