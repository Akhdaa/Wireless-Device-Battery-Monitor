//! WOBKEY Rainy75 V2 on its 2.4 GHz receiver (36B0:3071) or USB cable (36B0:3075).
//!
//! Protocol as read from WOBKEY's WOBHub 2.0.13 driver and checked on the receiver by an owner
//! (issue #1126, there against the keyboard's own display).
//! Vendor collection FF60:0061 with 257-byte reports (report id 0):
//!
//!   reply    BE BB LL PP ST .. ED     LL = frame length (06, 0A or 0E), PP = level %,
//!                                     ST 0 on battery, 1 full, 2 charging
//!
//! ## Why this is a passive listener and not a request/response read
//!
//! The original implementation sent `BE BB 04 ED` and waited 2 s for the answer. On the keyboard
//! this was measured against, that does not work: it **never answers the query**. It pushes the
//! battery frame by itself about every 5 s (measured: 10 consecutive pushes in 45 s, 5.00 s apart).
//! A 2 s window is shorter than the push period, so a request/response read mostly gets nothing:
//!
//!   read window 2000 ms -> 0 of 4 attempts, 0 of 8 attempts
//!   read window 7000 ms -> 2 of 4 attempts
//!   read-only listen, no write at all -> 4 of 4, every ~5 s
//!
//! So this driver only listens. Nothing is ever written to the device, which is also why it cannot
//! hang on a wrong vendor path (a write to a stale interface blocks forever on this stack; a read
//! just times out and can be cancelled).
//!
//! A longer window is needed than for other push-only devices (~5 s here), and because the keyboard
//! is silent for most of that window, `retry_on_silent_read` keeps a missed push from being read as
//! "asleep".
use crate::device::{DeviceKind, DeviceStatus, PollContext};
use crate::hid::HidDev;

const VID: u16 = 0x36B0;
/// The cable first: both connections are one keyboard.
const PIDS: [(u16, &str); 2] = [(0x3075, "USB cable"), (0x3071, "2.4 GHz receiver")];
const KEY: &str = "rainy75v2";

/// Full poll: long enough to cover one push period (measured ~5 s) plus margin.
const LISTEN_MS: u64 = 7000;
/// Quick poll: a short peek only, so the periodic timer is not blocked.
const QUICK_MS: u64 = 300;

/// (level, state) of a battery frame, without the report id.
fn parse(r: &[u8]) -> Option<(i32, u8)> {
    let len = usize::from(*r.get(2)?);
    (r.starts_with(&[0xBE, 0xBB]) && matches!(len, 0x06 | 0x0A | 0x0E) && r.get(len - 1) == Some(&0xED) && (1..=100).contains(&r[3]) && r[4] <= 2)
        .then(|| (i32::from(r[3]), r[4]))
}

fn poll_with(ctx: &mut PollContext, listen_ms: u64) {
    for (pid, via) in PIDS {
        if ctx.is_claimed(VID, pid) {
            continue;
        }
        if ctx.out.iter().any(|o| o.key == KEY) {
            ctx.claim(VID, pid);
            continue;
        }
        let colls = ctx.find(VID, pid, |c| c.page() == 0xFF60 && c.usage() == 0x0061 && c.in_len() == 257 && c.out_len() == 257);
        // Read-only: never write, just wait for the push.
        let found = colls.iter().find_map(|c| HidDev::open_read_only(c)?.listen(listen_ms, parse));
        let Some((percent, state)) = found else { continue };
        let s = DeviceStatus {
            key: KEY.into(),
            name: "WOBKEY Rainy75 V2".into(),
            kind: DeviceKind::Keyboard,
            via: via.into(),
            hw: Some((VID, pid)),
            grace_sec: 3600,
            // The device is silent most of any window: a missed push is normal, not sleep.
            retry_on_silent_read: true,
            percent,
            charging: state == 2,
            full: state == 1,
            ..Default::default()
        };
        ctx.add(s, VID, pid);
    }
}

pub fn poll(ctx: &mut PollContext) {
    poll_with(ctx, LISTEN_MS);
}

pub fn poll_quick(ctx: &mut PollContext) {
    poll_with(ctx, QUICK_MS);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replies() {
        // The owner's: 87 %, as on the keyboard's display.
        assert_eq!(parse(&[0xBE, 0xBB, 0x06, 0x57, 0x00, 0xED, 0]), Some((87, 0)));
        assert_eq!(parse(&[0xBE, 0xBB, 0x0A, 40, 2, 0, 0, 0, 0, 0xED]), Some((40, 2)));
        assert_eq!(parse(&[0xBE, 0xBB, 0x04, 0xED]), None); // the request read back
        assert_eq!(parse(&[0xBE, 0x65, 0x05, 0x00, 0xED]), None);
        assert_eq!(parse(&[0xBE, 0xBB, 0x06, 101, 0, 0xED]), None);
        assert_eq!(parse(&[0xBE, 0xBB, 0x06, 50, 0]), None);
    }

    /// The frame this keyboard actually pushes, captured on the 2.4 GHz receiver.
    #[test]
    fn pushed_frame() {
        assert_eq!(parse(&[0xBE, 0xBB, 0x06, 0x31, 0x00, 0xED]), Some((49, 0)));
        assert_eq!(parse(&[0xBE, 0xBB, 0x06, 0x31, 0x02, 0xED]), Some((49, 2)));
    }
}
