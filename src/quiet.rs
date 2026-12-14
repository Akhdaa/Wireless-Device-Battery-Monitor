//! Some drivers ask a device on a HID collection Windows counts as input: a headset that answers
//! on its consumer-control channel makes every reply an input report, so each read resets the idle
//! timer and the display never turns off, nor does the PC sleep (#1244).
//!
//! Nothing in user mode can stop that report from counting. What the app can do is notice that the
//! only input Windows has seen for a while came from its own reads, and then leave such devices
//! alone until someone really touches the keyboard or the mouse. Which devices answer that way is
//! listed once, in `crate::device` (`answers_as_input`): a driver that does says so there.

use std::time::Duration;

/// How long after a read starts its answer may reset the idle timer: the request, the reply and the
/// few hundred milliseconds a receiver takes.
pub const REPLY: Duration = Duration::from_millis(1500);

/// Reads in a row that reset the idle timer before the PC counts as unattended. A quick read runs
/// every ten seconds, so this is about a minute: long enough that someone at the PC making no input
/// for a moment is not taken for being away.
pub const SETTLED_READS: u32 = 6;

/// Tells apart the idle timer being reset by our own battery read and by the user.
#[derive(Clone, Debug, Default)]
pub struct InputWatch {
    /// `GetTickCount` when the read that is running, or last ran, started.
    read_at: Option<u64>,
    /// `GetLastInputInfo().dwTime` seen at the last look.
    last_input: Option<u64>,
    /// Reads in a row whose answer was the only input Windows saw.
    own_reads: u32,
    settled: bool,
}

impl InputWatch {
    /// A battery read is about to start, at `now` on the `GetTickCount` clock.
    pub fn read_started(&mut self, now: u64) {
        self.read_at = Some(now);
    }

    /// Looks at Windows' idle timer: `last_input` is `GetLastInputInfo().dwTime`, on the same
    /// `GetTickCount` clock. Returns whether the PC counts as unattended, whose devices that answer
    /// with an input report must be left alone.
    pub fn settle(&mut self, last_input: u64) -> bool {
        // Only a change of the idle timer tells anything: an unchanged one means nothing was read
        // and nothing was touched.
        if self.last_input != Some(last_input) {
            self.last_input = Some(last_input);
            // Our own read's answer lands right after the request. Anything further away is the
            // user, even if it came between two reads.
            let ours = self.read_at.is_some_and(|at| last_input.wrapping_sub(at) <= REPLY.as_millis() as u64);
            if ours {
                self.own_reads = self.own_reads.saturating_add(1);
            } else {
                self.own_reads = 0;
                self.settled = false;
            }
        }
        if self.own_reads >= SETTLED_READS {
            self.settled = true;
        }
        self.settled
    }

    /// Someone is at the PC (a menu click, a manual refresh): read again from now on.
    pub fn resume(&mut self) {
        self.own_reads = 0;
        self.settled = false;
    }

    pub fn settled(&self) -> bool {
        self.settled
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One quick read every ten seconds, each answered 100 ms later; the answer resets the idle
    /// timer, nobody else does.
    fn read_then_answer(watch: &mut InputWatch, now: u64) -> bool {
        watch.read_started(now);
        watch.settle(now + 100)
    }

    #[test]
    fn a_read_every_tick_settles_after_the_settle_count() {
        let mut watch = InputWatch::default();
        let mut now = 0;
        for tick in 1..SETTLED_READS {
            now += 10_000;
            assert!(!read_then_answer(&mut watch, now), "settled after {tick} reads");
        }
        now += 10_000;
        assert!(read_then_answer(&mut watch, now));
        // Nothing changes while nothing is read: the PC stays unattended.
        assert!(watch.settle(now + 100));
        assert!(watch.settled());
    }

    #[test]
    fn an_input_between_reads_brings_the_reads_back() {
        let mut watch = InputWatch::default();
        let mut now = 0;
        for _ in 0..SETTLED_READS {
            now += 10_000;
            read_then_answer(&mut watch, now);
        }
        assert!(watch.settled());
        // The mouse moves 3 s after the last read started: not a reply of ours.
        assert!(!watch.settle(now + 3_000));
        assert!(!watch.settled());
        // And the next read alone does not settle it again.
        now += 10_000;
        assert!(!read_then_answer(&mut watch, now));
    }

    #[test]
    fn an_answer_far_from_the_read_is_no_reply_of_ours() {
        let mut watch = InputWatch::default();
        watch.read_started(10_000);
        // A reply 2 s after the request is too late to be attributed to it.
        assert!(!watch.settle(12_000));
        // Nothing changed since: a second look must not count it again.
        assert!(!watch.settle(12_000));
    }

    #[test]
    fn resume_forgets_what_was_seen() {
        let mut watch = InputWatch::default();
        let mut now = 0;
        for _ in 0..SETTLED_READS {
            now += 10_000;
            read_then_answer(&mut watch, now);
        }
        assert!(watch.settled());
        watch.resume();
        assert!(!watch.settled());
        now += 10_000;
        assert!(!read_then_answer(&mut watch, now));
    }

    #[test]
    fn the_first_read_is_no_own_input() {
        // Without a read of ours there is nothing to attribute: the first look is the user's.
        let mut watch = InputWatch::default();
        assert!(!watch.settle(5_000));
    }
}
