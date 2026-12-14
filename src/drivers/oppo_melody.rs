//! OPPO / OnePlus / realme "Melody" earbuds: one battery request on their classic serial service.
//!
//!   frame  AA len 00 00 cmd-lo cmd-hi F0 plen-lo plen-hi payload   (len = 7 + plen, total len + 2)
//!   query  cmd 0106, no payload
//!   reply  cmd 8106, or the battery event (0204 push: [01 ..], 8202: [00 01 ..]): an optional 00
//!          status byte, then a count N, then N pairs (01 left / 02 right / 03 case, percent in
//!          bits 0..6 and bit 7 charging). Some models send four pairs with no component byte:
//!          L, L charging, R, R charging, case, case charging.
//!
//! 0 % means that part is not in place (a bud in the case, an empty case), not a real level, so it
//! is left out rather than shown as empty.
//!
//! Protocol from Zhaoyi-ya's OppoPodsManager (GPL-3.0-or-later, Control/Brands/Oppo, reversed from
//! the HeyMelody app; 135 OPPO / OnePlus / realme models in its table); only this read is sent.
//! Checked on an OPPO Enco Free4 over its "enco link" node: the reply
//! `AA 0D 00 00 06 81 F0 06 00 00 02 01 64 02 64` is status 0, two parts, left 100 %, right 100 %
//! (that frame carries no case, so none is shown).
use super::bt_link::{Device, Model, Reading, Socket};
use crate::device::{Buds, DeviceKind};

pub(super) const SERVICE: u128 = 0x0000079A_D102_11E1_9B23_00025B00A5A5;

pub(super) const MODEL: Model = Model { matches, read, kind: DeviceKind::Earbuds, every: super::bt_link::SESSION_EVERY, keep: 660 };

fn matches(d: &Device) -> bool {
    let n = d.name.to_lowercase();
    d.has(SERVICE) || ["oppo", "oneplus", "enco", "realme"].iter().any(|s| n.contains(s))
}

fn frame(cmd: u16, payload: &[u8]) -> Vec<u8> {
    let len = 7 + payload.len();
    let mut f = Vec::with_capacity(len + 2);
    f.extend_from_slice(&[0xAA, len as u8, 0, 0]);
    f.extend_from_slice(&cmd.to_le_bytes());
    f.push(0xF0);
    f.extend_from_slice(&(payload.len() as u16).to_le_bytes());
    f.extend_from_slice(payload);
    f
}

/// One part's level into `buds`; 0 and above 100 are not a level.
fn put(buds: &mut Buds, component: u8, percent: u8, charging: bool) {
    if percent == 0 || percent > 100 {
        return;
    }
    let p = i32::from(percent);
    match component {
        1 => {
            buds.left = p;
            buds.left_charging = charging;
        }
        2 => {
            buds.right = p;
            buds.right_charging = charging;
        }
        3 => buds.case = Some((p, charging)),
        _ => {}
    }
}

/// The three levels of one battery payload.
pub(super) fn parse(p: &[u8]) -> Option<Buds> {
    let d = if p.len() >= 2 && p[0] == 0 { &p[1..] } else { p };
    let count = usize::from(*d.first()?);
    let mut buds = Buds { left: -1, right: -1, ..Default::default() };
    let pairs = count > 0 && count <= 8 && d.len() >= 1 + count * 2 && (0..count).all(|i| (1..=3).contains(&d[1 + i * 2]));
    if pairs {
        for i in 0..count {
            let raw = d[2 + i * 2];
            put(&mut buds, d[1 + i * 2], raw & 0x7F, raw & 0x80 != 0);
        }
    } else if count == 4 && d.len() >= 7 {
        put(&mut buds, 1, d[1], d[2] != 0);
        put(&mut buds, 2, d[3], d[4] != 0);
        put(&mut buds, 3, d[5], d[6] != 0);
    } else {
        for i in (0..d.len().saturating_sub(1)).step_by(2) {
            let raw = d[i + 1];
            put(&mut buds, d[i], raw & 0x7F, raw & 0x80 != 0);
        }
    }
    (buds.left >= 0 || buds.right >= 0 || buds.case.is_some()).then_some(buds)
}

/// The first whole frame in `buf` that carries a battery payload.
fn find(buf: &[u8]) -> Option<Buds> {
    let mut at = 0;
    while at + 9 <= buf.len() {
        if buf[at] != 0xAA {
            at += 1;
            continue;
        }
        let len = usize::from(buf[at + 1]) + 2;
        if len < 9 || at + len > buf.len() {
            at += 1;
            continue;
        }
        let cmd = u16::from_le_bytes([buf[at + 4], buf[at + 5]]);
        let plen = usize::from(u16::from_le_bytes([buf[at + 7], buf[at + 8]]));
        let payload = &buf[at + 9..(at + 9 + plen).min(at + len)];
        let battery = match (cmd, payload) {
            (0x8106, _) => Some(payload),
            (0x0204, [0x01, rest @ ..]) => Some(rest),
            (0x8202, [0x00, 0x01, rest @ ..]) => Some(rest),
            _ => None,
        };
        if let Some(b) = battery.and_then(parse) {
            return Some(b);
        }
        at += len;
    }
    None
}

fn read(d: &Device) -> Option<Reading> {
    let s = Socket::connect(d.addr, SERVICE)?;
    if !s.send(&frame(0x0106, &[])) {
        return None;
    }
    s.read_until(2500, find).and_then(Reading::earbuds)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_query_is_a_whole_frame() {
        assert_eq!(frame(0x0106, &[]), [0xAA, 0x07, 0x00, 0x00, 0x06, 0x01, 0xF0, 0x00, 0x00]);
    }

    #[test]
    fn pairs_with_the_charging_bit() {
        let b = parse(&[0x00, 0x03, 0x01, 0xD0, 0x02, 0x4B, 0x03, 0x28]).unwrap();
        assert_eq!((b.left, b.left_charging), (80, true));
        assert_eq!((b.right, b.right_charging), (75, false));
        assert_eq!(b.case, Some((40, false)));
    }

    #[test]
    fn a_part_out_of_place_is_not_zero_percent() {
        let b = parse(&[0x00, 0x02, 0x01, 0x00, 0x02, 0x55]).unwrap();
        assert_eq!(b.left, -1);
        assert_eq!(b.right, 85);
        assert_eq!(b.case, None);
    }

    #[test]
    fn four_fixed_pairs() {
        let b = parse(&[0x00, 0x04, 0x50, 0x01, 0x4B, 0x00, 0x28, 0x00]).unwrap();
        assert_eq!((b.left, b.left_charging), (80, true));
        assert_eq!((b.right, b.right_charging), (75, false));
        assert_eq!(b.case, Some((40, false)));
    }

    #[test]
    fn the_query_reply_is_read_from_its_frame() {
        let mut f = frame(0x8106, &[0x00, 0x02, 0x01, 0x50, 0x02, 0x4B]);
        f.extend_from_slice(&[0x99, 0x99]);
        let b = find(&f).unwrap();
        assert_eq!((b.left, b.right), (80, 75));
    }

    #[test]
    fn the_push_event_carries_the_battery_at_once() {
        let f = frame(0x0204, &[0x01, 0x00, 0x02, 0x01, 0x50, 0x02, 0x4B]);
        assert_eq!(find(&f).unwrap().right, 75);
    }

    #[test]
    fn the_enco_free4_frame() {
        // An OPPO Enco Free4's reply as read over its "enco link" node: two parts, no case.
        let f: [u8; 15] = [0xAA, 0x0D, 0x00, 0x00, 0x06, 0x81, 0xF0, 0x06, 0x00, 0x00, 0x02, 0x01, 0x64, 0x02, 0x64];
        let b = find(&f).unwrap();
        assert_eq!((b.left, b.right), (100, 100));
        assert_eq!((b.left_charging, b.right_charging), (false, false));
        assert_eq!(b.case, None);
    }
}
