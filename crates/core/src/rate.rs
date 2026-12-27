//! Picks a bitrate the network can carry without queueing. It watches how long
//! frames spend in transit: when that rises above the best seen lately, data is
//! piling up, so it backs off; when transit stays short, it probes upwards.

use std::time::{Duration, Instant};

const WINDOW: Duration = Duration::from_millis(250);
/// How long a best-case transit time stays credible.
const BASE_LIFE: Duration = Duration::from_secs(10);
const RAISE_EVERY: Duration = Duration::from_millis(1000);
/// Added delay that triggers backing off, and that allows raising. Larger
/// frames take a few milliseconds longer even on an uncongested network.
const TOO_SLOW_US: u64 = 10_000;
const COMFORTABLE_US: u64 = 5_000;
pub const MIN_BITRATE: u32 = 8_000_000;

#[derive(Debug)]
pub struct RateControl {
    current: u32,
    max: u32,
    samples: Vec<u64>,
    bytes: u64,
    started: Instant,
    raised: Instant,
    /// Lowest typical transit time in this period and the one before it.
    base: (u64, u64),
    base_at: Instant,
}

impl RateControl {
    pub fn new(start: u32, now: Instant) -> Self {
        Self {
            current: start,
            max: start,
            samples: Vec::new(),
            bytes: 0,
            started: now,
            raised: now,
            base: (u64::MAX, u64::MAX),
            base_at: now,
        }
    }

    pub fn current(&self) -> u32 {
        self.current
    }

    /// Sets the ceiling the user chose, keeping what was learned below it.
    pub fn set_max(&mut self, max: u32) -> u32 {
        self.max = max.max(MIN_BITRATE);
        self.current = self.current.clamp(MIN_BITRATE, self.max);
        self.current
    }

    /// Records a delivered frame. Returns a bitrate if it should change.
    pub fn delivered(&mut self, transit_us: u64, bytes: usize, now: Instant) -> Option<u32> {
        self.samples.push(transit_us);
        self.bytes += bytes as u64;
        let elapsed = now.duration_since(self.started);
        if elapsed < WINDOW {
            return None;
        }
        // The median ignores lone Wi-Fi hiccups, which a lower rate won't fix.
        self.samples.sort_unstable();
        let median = self.samples[self.samples.len() / 2];
        let enough = self.samples.len() >= 5;
        let used = self.bytes as f64 * 8.0 / elapsed.as_secs_f64();
        // Tiny frames travel faster, so only busy windows set the baseline.
        let busy = used > self.current as f64 * 0.3;
        if enough && busy {
            self.base.0 = self.base.0.min(median);
        }
        let queueing = median.saturating_sub(self.base.0.min(self.base.1));
        self.samples.clear();
        self.bytes = 0;
        self.started = now;
        if now.duration_since(self.base_at) >= BASE_LIFE {
            self.base = (u64::MAX, self.base.0);
            self.base_at = now;
        }
        if !enough || !busy {
            return None;
        }
        let next = if queueing > TOO_SLOW_US {
            self.raised = now;
            // From what was really sent, in case that was below the limit.
            (used.min(self.current as f64) * 0.8) as u32
        } else if queueing < COMFORTABLE_US
            && now.duration_since(self.raised) >= RAISE_EVERY
            // Only a rate that is being used says anything about going higher.
            && used > self.current as f64 * 0.5
        {
            self.raised = now;
            self.current / 100 * 110
        } else {
            return None;
        }
        .clamp(MIN_BITRATE, self.max);
        (next != self.current).then(|| {
            self.current = next;
            next
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sends 120 fps for `secs` with the given transit time.
    fn run(r: &mut RateControl, now: &mut Instant, secs: f64, transit: impl Fn(u32) -> u64) {
        for i in 0..(secs * 120.0) as u32 {
            *now += Duration::from_micros(8333);
            let bytes = r.current() as usize / 8 / 120;
            r.delivered(transit(i), bytes, *now);
        }
    }

    #[test]
    fn backs_off_under_congestion_and_recovers() {
        let mut now = Instant::now();
        let mut r = RateControl::new(50_000_000, now);
        r.set_max(100_000_000);
        run(&mut r, &mut now, 1.0, |_| 4_000);
        run(&mut r, &mut now, 2.0, |_| 25_000);
        let low = r.current();
        assert!(low < 20_000_000, "{low}");
        run(&mut r, &mut now, 40.0, |_| 4_000);
        assert_eq!(r.current(), 100_000_000);
    }

    #[test]
    fn ignores_lone_spikes_and_respects_the_floor() {
        let mut now = Instant::now();
        let mut r = RateControl::new(50_000_000, now);
        run(&mut r, &mut now, 5.0, |i| if i % 20 == 0 { 90_000 } else { 4_000 });
        assert_eq!(r.current(), 50_000_000);
        run(&mut r, &mut now, 9.0, |_| 60_000);
        assert_eq!(r.current(), MIN_BITRATE);
    }

    #[test]
    fn accepts_a_permanently_slower_network() {
        let mut now = Instant::now();
        let mut r = RateControl::new(50_000_000, now);
        run(&mut r, &mut now, 1.0, |_| 2_000);
        run(&mut r, &mut now, 60.0, |_| 15_000);
        assert!(r.current() > 40_000_000, "{}", r.current());
    }

    #[test]
    fn an_idle_picture_does_not_raise_the_rate() {
        let mut now = Instant::now();
        let mut r = RateControl::new(20_000_000, now);
        r.set_max(100_000_000);
        for _ in 0..1000 {
            now += Duration::from_micros(8333);
            r.delivered(3_000, 500, now);
        }
        assert_eq!(r.current(), 20_000_000);
    }
}
