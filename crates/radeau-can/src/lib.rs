//! CAN ports (docs/DESIGN_CAN_LIN.md §2.4). CN-042: an in-process virtual bus
//! that carries frames between whoever opens it, on every system and without
//! an adapter. Frames are link type 227 (SocketCAN) records, as everywhere in
//! RadEAU. A port is an enum, so the device drivers that follow are further
//! variants and not trait objects.

mod virtual_bus;

pub use virtual_bus::{VirtualBus, VirtualPort, QUEUE};

use std::time::Duration;

/// Why a port cannot be used any more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CanError {
    /// The bus is gone.
    Lost,
}

impl std::fmt::Display for CanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CanError::Lost => f.write_str("the CAN bus is gone"),
        }
    }
}

impl std::error::Error for CanError {}

/// An open CAN channel.
#[derive(Debug)]
pub enum CanPort {
    Virtual(VirtualPort),
}

impl CanPort {
    /// Waits at most `timeout` for the next frame; `None` when none arrived.
    pub fn read(&self, timeout: Duration) -> Result<Option<Vec<u8>>, CanError> {
        match self {
            CanPort::Virtual(port) => port.read(timeout),
        }
    }

    /// Puts one frame on the bus.
    pub fn write(&self, frame: &[u8]) -> Result<(), CanError> {
        match self {
            CanPort::Virtual(port) => port.write(frame),
        }
    }

    /// Frames lost because this port was not read in time.
    pub fn dropped(&self) -> u64 {
        match self {
            CanPort::Virtual(port) => port.dropped(),
        }
    }
}
