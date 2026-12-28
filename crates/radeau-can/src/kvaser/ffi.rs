//! The functions of CANlib that RadEAU calls, looked up at run time (CN-048).
//! No sending function is looked up at all. Signatures and constants follow the
//! public CANlib documentation and the header of the Linux SDK, which Kvaser
//! publishes under the BSD licence; no vendor file is in this repository.
//!
//! `long` and `unsigned long` differ between Windows and Linux, as `c_long` and
//! `c_ulong` do.

use std::{
    ffi::{c_char, c_int, c_long, c_uint, c_ulong, c_void, CStr},
    path::Path,
};

use libloading::Library;

pub type Status = c_int;
pub type Handle = c_int;

pub const OK: Status = 0;
pub const ERR_NOMSG: Status = -2;
pub const ERR_TIMEOUT: Status = -7;

pub const OPEN_ACCEPT_VIRTUAL: c_int = 0x0020;
pub const OPEN_REQUIRE_INIT_ACCESS: c_int = 0x0080;
pub const OPEN_CAN_FD: c_int = 0x0400;
pub const DRIVER_SILENT: c_uint = 1;
pub const IOCTL_SET_TIMER_SCALE: c_uint = 6;

pub const DATA_CHANNEL_CAP: c_int = 1;
pub const DATA_CHAN_NO_ON_CARD: c_int = 6;
pub const DATA_CARD_SERIAL_NO: c_int = 7;
pub const DATA_DEVDESCR_ASCII: c_int = 26;
pub const CAP_VIRTUAL: u32 = 0x0001_0000;
pub const CAP_CAN_FD: u32 = 0x0008_0000;

pub const MSG_RTR: c_uint = 0x0001;
pub const MSG_EXT: c_uint = 0x0004;
pub const MSG_ERROR_FRAME: c_uint = 0x0020;
pub const MSG_OVERRUN: c_uint = 0x0600;
pub const FDMSG_FDF: c_uint = 0x01_0000;
pub const FDMSG_BRS: c_uint = 0x02_0000;
pub const FDMSG_ESI: c_uint = 0x04_0000;

macro_rules! api {
    ($($field:ident: $symbol:literal fn($($arg:ty),*) $(-> $ret:ty)?;)*) => {
        #[derive(Debug)]
        pub struct Api {
            $(pub $field: unsafe extern "system" fn($($arg),*) $(-> $ret)?,)*
            pub enum_pnp: Option<unsafe extern "system" fn() -> Status>,
            /// Unloaded last, after the pointers into it are gone.
            _library: Library,
        }

        impl Api {
            pub fn bind(library: Library) -> Result<Self, String> {
                // SAFETY: each symbol has the documented signature named here.
                unsafe {
                    Ok(Self {
                        $($field: *library.get($symbol).map_err(|e| {
                            format!("the CANlib library lacks a function: {e}")
                        })?,)*
                        enum_pnp: library.get(b"canEnumHardwarePnP\0").ok().map(|f| *f),
                        _library: library,
                    })
                }
            }
        }
    };
}

api! {
    initialize: b"canInitializeLibrary\0" fn();
    channel_count: b"canGetNumberOfChannels\0" fn(*mut c_int) -> Status;
    channel_data: b"canGetChannelData\0" fn(c_int, c_int, *mut c_void, usize) -> Status;
    open: b"canOpenChannel\0" fn(c_int, c_int) -> Handle;
    set_bus_params: b"canSetBusParams\0" fn(Handle, c_long, c_uint, c_uint, c_uint, c_uint, c_uint) -> Status;
    set_bus_params_fd: b"canSetBusParamsFd\0" fn(Handle, c_long, c_uint, c_uint, c_uint) -> Status;
    set_output: b"canSetBusOutputControl\0" fn(Handle, c_uint) -> Status;
    bus_on: b"canBusOn\0" fn(Handle) -> Status;
    bus_off: b"canBusOff\0" fn(Handle) -> Status;
    close: b"canClose\0" fn(Handle) -> Status;
    read_wait: b"canReadWait\0" fn(Handle, *mut c_long, *mut c_void, *mut c_uint, *mut c_uint, *mut c_ulong, c_ulong) -> Status;
    error_text: b"canGetErrorText\0" fn(Status, *mut c_char, c_uint) -> Status;
    ioctl: b"canIoCtl\0" fn(Handle, c_uint, *mut c_void, c_uint) -> Status;
}

impl Api {
    /// The driver's words for a status.
    pub fn explain(&self, call: &str, status: Status) -> String {
        let mut text = [0 as c_char; 128];
        // SAFETY: the buffer and its length match.
        let known = unsafe { (self.error_text)(status, text.as_mut_ptr(), text.len() as c_uint) };
        text[text.len() - 1] = 0;
        // SAFETY: terminated on the line above.
        let text = unsafe { CStr::from_ptr(text.as_ptr()) }.to_string_lossy();
        if known == OK && !text.is_empty() {
            format!("{call}: {text} ({status})")
        } else {
            format!("{call} failed with status {status}")
        }
    }
}

/// CN-048: the driver's library from the system folder only, so that a file
/// beside a capture cannot be picked up.
#[cfg(windows)]
pub fn system_library() -> Result<Library, String> {
    use libloading::os::windows::{Library as Windows, LOAD_LIBRARY_SEARCH_SYSTEM32};
    // SAFETY: loading runs the installed driver's initialiser.
    unsafe { Windows::load_with_flags("canlib32.dll", LOAD_LIBRARY_SEARCH_SYSTEM32) }
        .map(Library::from)
        .map_err(|_| "the Kvaser driver is not installed (canlib32.dll was not found)".into())
}

#[cfg(not(windows))]
pub fn system_library() -> Result<Library, String> {
    Err("Kvaser CANlib capture is available on Windows only; on Linux the adapter is a SocketCAN interface".into())
}

pub fn library_at(path: &Path) -> Result<Library, String> {
    // SAFETY: the caller names a CANlib library (the tests' stand-in).
    unsafe { Library::new(path) }.map_err(|e| format!("{}: {e}", path.display()))
}
