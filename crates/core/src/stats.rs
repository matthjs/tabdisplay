//! Per-stage timing over a one-second window.

#[derive(Debug, Default)]
pub struct Samples(Vec<f32>);

impl Samples {
    pub fn push_us(&mut self, us: u64) {
        // Bounded, so a missing reader can't grow it.
        if self.0.len() < 4096 {
            self.0.push(us as f32 / 1000.0);
        }
    }

    /// Returns (median, 95th percentile) in milliseconds and clears the window.
    pub fn take(&mut self) -> (f32, f32) {
        if self.0.is_empty() {
            return (0.0, 0.0);
        }
        self.0.sort_by(f32::total_cmp);
        let at = |q: usize| self.0[(self.0.len() - 1) * q / 100];
        let r = (at(50), at(95));
        self.0.clear();
        r
    }
}

#[derive(Debug, Default)]
pub struct StatsWindow {
    pub captured: u32,
    pub skipped: u32,
    pub sent: u32,
    pub rendered: u32,
    pub bytes: u64,
    /// Capture to encoded, on the host.
    pub encode: Samples,
    /// Encoded to received, plus the acknowledgement's way back.
    pub network: Samples,
    /// Received to decoded, on the tablet.
    pub decode: Samples,
    /// Capture to shown on the tablet.
    pub total: Samples,
    /// Mouse or pen movement to the pointer moving on the tablet.
    pub pointer: Samples,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Report {
    pub captured: u32,
    pub skipped: u32,
    pub sent: u32,
    pub rendered: u32,
    pub mbit: f32,
    pub encode_ms: (f32, f32),
    pub network_ms: (f32, f32),
    pub decode_ms: (f32, f32),
    pub total_ms: (f32, f32),
    pub pointer_ms: (f32, f32),
}

impl StatsWindow {
    pub fn take(&mut self, seconds: f32) -> Report {
        let rate = |n: u32| (n as f32 / seconds).round() as u32;
        let r = Report {
            captured: rate(self.captured),
            skipped: rate(self.skipped),
            sent: rate(self.sent),
            rendered: rate(self.rendered),
            mbit: self.bytes as f32 * 8.0 / 1e6 / seconds,
            encode_ms: self.encode.take(),
            network_ms: self.network.take(),
            decode_ms: self.decode.take(),
            total_ms: self.total.take(),
            pointer_ms: self.pointer.take(),
        };
        *self = Self::default();
        r
    }
}

impl std::fmt::Display for Report {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        if self.captured == 0 && self.sent == 0 && self.rendered == 0 {
            write!(f, "idle · nothing is changing on screen")?;
            return self.pointer(f);
        }
        write!(
            f,
            "{} fps shown · {} captured · {} skipped · {:.0} Mbit/s\n\
             delay {:.1} ms (95%: {:.1}) · encode {:.1} ({:.1}) · network {:.1} ({:.1}) · decode {:.1} ({:.1})",
            self.rendered,
            self.captured,
            self.skipped,
            self.mbit,
            self.total_ms.0,
            self.total_ms.1,
            self.encode_ms.0,
            self.encode_ms.1,
            self.network_ms.0,
            self.network_ms.1,
            self.decode_ms.0,
            self.decode_ms.1,
        )?;
        self.pointer(f)
    }
}

impl Report {
    fn pointer(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self.pointer_ms {
            (0.0, _) => Ok(()),
            (typical, most) => write!(f, "\npointer {typical:.1} ms (95%: {most:.1})"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentiles_and_reset() {
        let mut s = Samples::default();
        for i in 1..=100 {
            s.push_us(i * 1000);
        }
        assert_eq!(s.take(), (50.0, 95.0));
        assert_eq!(s.take(), (0.0, 0.0));
    }

    #[test]
    fn rates_scale_with_window() {
        let mut w = StatsWindow { rendered: 240, bytes: 25_000_000, ..Default::default() };
        let r = w.take(2.0);
        assert_eq!(r.rendered, 120);
        assert_eq!(r.mbit, 100.0);
        assert_eq!(w.rendered, 0);
    }
}
