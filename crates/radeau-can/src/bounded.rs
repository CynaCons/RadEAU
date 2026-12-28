//! CN-049: a driver call that never returns must not hold up its caller.

use std::{sync::mpsc, time::Duration};

/// Runs `call` on a thread of its own and waits at most `limit` for it. A call
/// that does not come back keeps its thread; what it returns later is dropped.
///
/// # Errors
/// When the call did not return in time.
pub fn bounded<T: Send + 'static>(
    limit: Duration,
    call: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    let (tx, rx) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let _ = tx.send(call());
    });
    rx.recv_timeout(limit)
        .map_err(|_| "the driver did not answer".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cn_049_a_call_that_hangs_is_given_up() {
        assert_eq!(bounded(Duration::from_secs(5), || 7), Ok(7));
        let hung = bounded(Duration::from_millis(20), || {
            std::thread::sleep(Duration::from_secs(2));
        });
        assert!(hung.is_err());
    }
}
