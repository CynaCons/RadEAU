//! MO-001: precise wake-ups for a timing thread on macOS (the rest-bus
//! loops RB-015, the DoIP tester's TesterPresent cadence DG-020).
//!
//! macOS coalesces the timers of ordinary threads: measured on a macOS
//! runner, `sleep(1 ms)` lasted 5 ms and `sleep(10 ms)` 27..34 ms (median),
//! with or without the user-interactive QoS class. A thread with the Mach
//! time-constraint policy wakes on time (1.09 ms and 10.15 ms). The policy
//! promises the kernel at most 0.5 ms of work per 1 ms period; the cyclic
//! loops sleep between sends and spin at most 0.2 ms before a deadline, so
//! they stay inside it (a thread that overruns is demoted by the kernel).

/// Asks for precise timer wake-ups on the calling thread. Returns whether
/// the platform granted them; elsewhere than macOS this is a no-op (Windows
/// raises the timer resolution itself, Linux sleeps precisely).
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub fn precise_wakeups() -> bool {
    #[repr(C)]
    struct Timebase {
        numer: u32,
        denom: u32,
    }
    #[repr(C)]
    struct TimeConstraint {
        period: u32,
        computation: u32,
        constraint: u32,
        preemptible: i32,
    }
    const THREAD_TIME_CONSTRAINT_POLICY: u32 = 2;
    const THREAD_TIME_CONSTRAINT_POLICY_COUNT: u32 = 4;
    extern "C" {
        fn mach_timebase_info(info: *mut Timebase) -> i32;
        fn pthread_self() -> usize;
        fn pthread_mach_thread_np(thread: usize) -> u32;
        fn thread_policy_set(thread: u32, flavor: u32, info: *mut i32, count: u32) -> i32;
    }
    let mut timebase = Timebase { numer: 0, denom: 0 };
    // SAFETY: writes the two fields of a local struct.
    if unsafe { mach_timebase_info(std::ptr::addr_of_mut!(timebase)) } != 0 || timebase.numer == 0 {
        return false;
    }
    let ticks = |ns: u64| {
        u32::try_from(ns * u64::from(timebase.denom) / u64::from(timebase.numer))
            .unwrap_or(u32::MAX)
    };
    let mut policy = TimeConstraint {
        period: ticks(1_000_000),
        computation: ticks(500_000),
        constraint: ticks(1_000_000),
        preemptible: 1,
    };
    // SAFETY: the Mach port of the calling thread (no reference taken) and a
    // policy struct of exactly THREAD_TIME_CONSTRAINT_POLICY_COUNT integers.
    unsafe {
        thread_policy_set(
            pthread_mach_thread_np(pthread_self()),
            THREAD_TIME_CONSTRAINT_POLICY,
            std::ptr::addr_of_mut!(policy).cast(),
            THREAD_TIME_CONSTRAINT_POLICY_COUNT,
        ) == 0
    }
}

/// See the macOS version: nothing to do on this platform.
#[cfg(not(target_os = "macos"))]
pub fn precise_wakeups() -> bool {
    false
}

#[cfg(test)]
mod tests {
    #[test]
    fn mo_001_precise_wakeups_on_macos() {
        // MO-001: granted on macOS (a 1 ms sleep then stays near 1 ms).
        let granted = super::precise_wakeups();
        assert_eq!(granted, cfg!(target_os = "macos"));
        if granted {
            let mut longest = std::time::Duration::ZERO;
            let mut all = Vec::new();
            for _ in 0..50 {
                let t = std::time::Instant::now();
                std::thread::sleep(std::time::Duration::from_millis(1));
                let d = t.elapsed();
                longest = longest.max(d);
                all.push(d);
            }
            all.sort();
            let median = all[all.len() / 2];
            eprintln!("MO-001: 1 ms sleep median {median:?}, max {longest:?}");
            assert!(median < std::time::Duration::from_millis(3), "{median:?}");
        }
    }
}
