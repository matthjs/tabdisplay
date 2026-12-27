//! Flow control. Queued frames are pure delay, so the host caps the number of
//! frames between capture and decode. When the cap is reached it skips frames
//! *before* encoding: dropping an encoded frame would break every later frame
//! that refers to it.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// If no acknowledgement arrives for this long, assume they were lost (for
/// example the decoder was recreated) and start again from empty.
const STALL: Duration = Duration::from_millis(500);

#[derive(Debug)]
pub struct FlowControl {
    max: usize,
    /// Most frames inside the encoder at once. It works at the display's rate,
    /// so a queue that builds up there would never drain by itself.
    max_encoding: usize,
    /// Frames being encoded, which have no sequence number yet.
    encoding: usize,
    /// Sent but not yet decoded.
    sent: VecDeque<u64>,
    last_progress: Instant,
}

impl FlowControl {
    pub fn new(max: usize, max_encoding: usize) -> Self {
        Self { max: max.max(1), max_encoding: max_encoding.max(1), encoding: 0, sent: VecDeque::new(), last_progress: Instant::now() }
    }

    pub fn in_flight(&self) -> usize {
        self.encoding + self.sent.len()
    }

    /// Claims a slot for a frame about to be encoded.
    pub fn try_begin(&mut self, now: Instant) -> bool {
        if self.encoding >= self.max_encoding {
            return false;
        }
        if self.in_flight() >= self.max {
            if self.sent.is_empty() || now.duration_since(self.last_progress) < STALL {
                return false;
            }
            self.sent.clear();
            if self.encoding >= self.max {
                return false;
            }
        }
        if self.in_flight() == 0 {
            self.last_progress = now;
        }
        self.encoding += 1;
        true
    }

    /// The encoder produced frame `seq`, or `None` if it dropped the frame.
    pub fn encoded(&mut self, seq: Option<u64>) {
        self.encoding = self.encoding.saturating_sub(1);
        self.sent.extend(seq);
    }

    /// The tablet decoded `seq`; that implies every earlier frame is done too.
    pub fn decoded(&mut self, seq: u64, now: Instant) {
        while self.sent.front().is_some_and(|&s| s <= seq) {
            self.sent.pop_front();
        }
        self.last_progress = now;
    }

    pub fn reset(&mut self) {
        self.encoding = 0;
        self.sent.clear();
        self.last_progress = Instant::now();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caps_frames_in_flight() {
        let t = Instant::now();
        let mut f = FlowControl::new(2, 2);
        assert!(f.try_begin(t));
        f.encoded(Some(1));
        assert!(f.try_begin(t));
        assert!(!f.try_begin(t));
        f.encoded(Some(2));
        assert!(!f.try_begin(t));
        f.decoded(1, t);
        assert!(f.try_begin(t));
    }

    #[test]
    fn acknowledgement_covers_earlier_frames_and_dropped_frames_free_slots() {
        let t = Instant::now();
        let mut f = FlowControl::new(3, 3);
        for s in 1..=3 {
            assert!(f.try_begin(t));
            f.encoded(Some(s));
        }
        f.decoded(3, t);
        assert_eq!(f.in_flight(), 0);
        assert!(f.try_begin(t));
        f.encoded(None);
        assert_eq!(f.in_flight(), 0);
    }

    #[test]
    fn recovers_from_lost_acknowledgements() {
        let t = Instant::now();
        let mut f = FlowControl::new(1, 1);
        assert!(f.try_begin(t));
        f.encoded(Some(1));
        assert!(!f.try_begin(t + STALL / 2));
        assert!(f.try_begin(t + STALL * 2));
    }

    #[test]
    fn caps_the_encoder_separately() {
        let t = Instant::now();
        let mut f = FlowControl::new(4, 1);
        assert!(f.try_begin(t));
        assert!(!f.try_begin(t));
        f.encoded(Some(1));
        assert!(f.try_begin(t));
    }

    #[test]
    fn idle_time_is_not_a_stall() {
        let t = Instant::now();
        let mut f = FlowControl::new(1, 1);
        let later = t + Duration::from_secs(60);
        assert!(f.try_begin(later));
        f.encoded(Some(1));
        assert!(!f.try_begin(later + Duration::from_millis(10)));
    }
}
