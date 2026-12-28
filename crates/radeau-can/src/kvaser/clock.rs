//! Maps a driver's timer, in microseconds and possibly 32 bits wide, onto the
//! host clock (docs/DESIGN_CAN_LIN.md §2.4).

/// A device and the host this far apart have lost each other: a wrapped timer
/// after a long silence, or a host clock that was set.
const LOST_NS: u64 = 1_000_000_000;
/// How often the slow drift between the two clocks is taken out.
const WINDOW_NS: u64 = 1_000_000_000;

#[derive(Debug, Default)]
pub struct ClockMap {
    last_raw: u32,
    wraps: u64,
    /// Host time of device time zero.
    offset: Option<i128>,
    window_start: u64,
    least_delay: Option<i128>,
    last_ns: u64,
}

impl ClockMap {
    /// The host time of a frame the device stamped `raw_us` and the host read
    /// at `host_ns`. Never later than `host_ns`, never earlier than the frame
    /// before.
    pub fn map(&mut self, raw_us: u32, host_ns: u64) -> u64 {
        if self.offset.is_some() && raw_us < self.last_raw && self.last_raw - raw_us > u32::MAX / 2
        {
            self.wraps += 1;
        }
        self.last_raw = raw_us;
        let device = i128::from((self.wraps << 32) | u64::from(raw_us)) * 1000;
        let host = i128::from(host_ns);
        let mut offset = *self.offset.get_or_insert(host - device);
        let mut delay = host - device - offset;
        if delay < 0 || delay > i128::from(LOST_NS) {
            offset = host - device;
            delay = 0;
            self.window_start = host_ns;
            self.least_delay = None;
        }
        // The frames read soonest after they arrived show the clocks' drift.
        let least = self.least_delay.map_or(delay, |d| d.min(delay));
        self.least_delay = Some(least);
        if host_ns.saturating_sub(self.window_start) >= WINDOW_NS {
            offset += least;
            self.window_start = host_ns;
            self.least_delay = None;
        }
        self.offset = Some(offset);
        let ts = u64::try_from(device + offset)
            .unwrap_or(host_ns)
            .min(host_ns)
            .max(self.last_ns);
        self.last_ns = ts;
        ts
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: u64 = 1_700_000_000_000_000_000;

    #[test]
    fn cn_048_device_times_keep_their_spacing_on_the_host_clock() {
        let mut clock = ClockMap::default();
        assert_eq!(clock.map(1_000, T), T);
        // Read late: the device's spacing wins over the time of reading.
        assert_eq!(clock.map(2_000, T + 9_000_000), T + 1_000_000);
    }

    #[test]
    fn cn_048_a_32_bit_timer_that_wraps_goes_on_counting() {
        let mut clock = ClockMap::default();
        clock.map(u32::MAX - 499, T);
        assert_eq!(clock.map(500, T + 2_000_000), T + 1_000_000);
    }

    #[test]
    fn cn_048_a_lost_clock_is_taken_again() {
        let mut clock = ClockMap::default();
        clock.map(1_000, T);
        let later = T + 10_000_000_000;
        assert_eq!(clock.map(2_000, later), later);
    }
}
