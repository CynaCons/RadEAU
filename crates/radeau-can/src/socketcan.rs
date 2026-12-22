//! CN-043: Linux SocketCAN. RadEAU opens a raw socket per interface and only
//! receives: it never changes an interface's bit rate or state, and it never
//! sends. On other systems the list is empty and opening says so.

#[cfg(not(target_os = "linux"))]
use crate::CanPort;
use crate::LinkInfo;

/// One CAN interface of this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interface {
    pub name: String,
    pub up: bool,
    /// A `vcan`-like interface with no adapter behind it.
    pub virtual_bus: bool,
    /// Takes CAN FD frames.
    pub fd: bool,
    pub link: LinkInfo,
}

#[cfg(any(target_os = "linux", test))]
/// The command that brings a down interface up, for the user to run.
fn up_command(interface: &Interface) -> String {
    let name = &interface.name;
    if interface.virtual_bus || interface.link.bitrate.is_some() {
        format!("sudo ip link set {name} up")
    } else {
        format!("sudo ip link set {name} up type can bitrate 500000")
    }
}

#[cfg(any(target_os = "linux", test))]
fn down_message(interface: &Interface) -> String {
    format!(
        "{} is down. RadEAU does not change interfaces; bring it up with: {}",
        interface.name,
        up_command(interface)
    )
}

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::{list, open, SocketCanPort};

/// Every CAN interface of this machine: none outside Linux.
#[cfg(not(target_os = "linux"))]
pub fn list() -> Vec<Interface> {
    Vec::new()
}

/// # Errors
/// Always: SocketCAN is part of Linux.
#[cfg(not(target_os = "linux"))]
pub fn open(name: &str) -> Result<CanPort, String> {
    Err(format!(
        "{name}: SocketCAN capture is available on Linux only"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn interface(virtual_bus: bool, bitrate: Option<u32>) -> Interface {
        Interface {
            name: "can0".into(),
            up: false,
            virtual_bus,
            fd: false,
            link: LinkInfo {
                bitrate,
                ..LinkInfo::default()
            },
        }
    }

    #[test]
    fn cn_043_a_down_interface_is_reported_with_the_command_that_brings_it_up() {
        assert!(down_message(&interface(false, None))
            .ends_with("sudo ip link set can0 up type can bitrate 500000"));
        // A configured rate is kept: the command does not set another one.
        assert!(
            down_message(&interface(false, Some(250_000))).ends_with("sudo ip link set can0 up")
        );
        assert!(down_message(&interface(true, None)).ends_with("sudo ip link set can0 up"));
    }

    #[test]
    fn cn_043_an_unknown_interface_cannot_be_opened() {
        assert!(open("radeau-none0").is_err());
    }
}
