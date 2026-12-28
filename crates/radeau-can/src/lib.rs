//! CAN ports (docs/DESIGN_CAN_LIN.md §2.4): an in-process virtual bus on every
//! system (CN-042), SocketCAN on Linux (CN-043) and Kvaser's CANlib on Windows
//! (CN-048). Frames are link type 227
//! (SocketCAN) records, as everywhere in RadEAU. A port is an enum, so the
//! device drivers that follow are further variants and not trait objects.

mod bounded;
pub mod kvaser;
mod link_info;
pub mod socketcan;
mod virtual_bus;

pub use bounded::bounded;
pub use link_info::LinkInfo;
pub use virtual_bus::{VirtualBus, VirtualPort, QUEUE};

use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Why a port cannot be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CanError {
    /// The bus or the interface is gone.
    Lost,
    /// This port only listens: RadEAU does not send on a device (release 1).
    ReadOnly,
    /// CN-049: what the adapter's driver reported.
    Driver(String),
}

impl std::fmt::Display for CanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CanError::Lost => f.write_str("the CAN bus is gone"),
            CanError::ReadOnly => f.write_str("this CAN port only listens"),
            CanError::Driver(text) => f.write_str(text),
        }
    }
}

impl std::error::Error for CanError {}

/// A frame and when it was seen, in nanoseconds since the Unix epoch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Received {
    pub ts_ns: u64,
    pub record: Vec<u8>,
}

/// An open CAN channel.
#[derive(Debug)]
pub enum CanPort {
    Virtual(VirtualPort),
    Kvaser(kvaser::KvaserPort),
    #[cfg(target_os = "linux")]
    SocketCan(socketcan::SocketCanPort),
}

impl CanPort {
    /// Waits at most `timeout` for the next frame; `None` when none arrived.
    pub fn read(&mut self, timeout: Duration) -> Result<Option<Received>, CanError> {
        match self {
            CanPort::Virtual(port) => Ok(port.read(timeout)?.map(|record| Received {
                ts_ns: now_ns(),
                record,
            })),
            CanPort::Kvaser(port) => port.read(timeout),
            #[cfg(target_os = "linux")]
            CanPort::SocketCan(port) => port.read(timeout),
        }
    }

    /// Puts one frame on the bus. A device port refuses.
    pub fn write(&self, frame: &[u8]) -> Result<(), CanError> {
        match self {
            CanPort::Virtual(port) => port.write(frame),
            CanPort::Kvaser(_) => Err(CanError::ReadOnly),
            #[cfg(target_os = "linux")]
            CanPort::SocketCan(_) => Err(CanError::ReadOnly),
        }
    }

    /// Frames lost because this port was not read in time.
    pub fn dropped(&self) -> u64 {
        match self {
            CanPort::Virtual(port) => port.dropped(),
            CanPort::Kvaser(port) => port.dropped(),
            #[cfg(target_os = "linux")]
            CanPort::SocketCan(port) => port.dropped(),
        }
    }
}

pub(crate) fn now_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
}
