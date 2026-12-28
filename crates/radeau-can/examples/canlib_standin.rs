//! CN-049: a stand-in for CANlib. It exports the functions RadEAU calls under
//! their CANlib names, and each of its channels misbehaves in one way. The
//! tests load it (tests/kvaser.rs); it is never packaged. It shows that RadEAU
//! calls and handles the functions as this file understands them, not that a
//! real driver behaves so.

use std::{
    collections::HashMap,
    ffi::{c_char, c_int, c_long, c_uint, c_ulong, c_void},
    sync::Mutex,
    time::Duration,
};

/// Channel numbers, and what each does.
const VIRTUAL: c_int = 0;
const ADAPTER_FD: c_int = 1;
const UNPLUGS: c_int = 2;
const STALLS: c_int = 3;
const REFUSES_OPEN: c_int = 4;
const OVER_LONG: c_int = 5;
const REFUSES_SILENT: c_int = 6;
const CHANNELS: c_int = 7;

#[derive(Default)]
struct Open {
    channel: c_int,
    nominal: c_long,
    data: c_long,
    fd: bool,
    silent: bool,
    on: bool,
    scale: u32,
    sent: u32,
}

static HANDLES: Mutex<Option<HashMap<c_int, Open>>> = Mutex::new(None);
static NEXT: Mutex<c_int> = Mutex::new(0);

fn with<T>(handle: c_int, call: impl FnOnce(&mut Open) -> T) -> Option<T> {
    let mut handles = HANDLES.lock().unwrap();
    handles
        .get_or_insert_with(HashMap::new)
        .get_mut(&handle)
        .map(call)
}

#[no_mangle]
pub extern "system" fn canInitializeLibrary() {}

/// # Safety
/// `count` points at an `int`.
#[no_mangle]
pub unsafe extern "system" fn canGetNumberOfChannels(count: *mut c_int) -> c_int {
    unsafe { *count = CHANNELS };
    0
}

/// # Safety
/// `buffer` holds `size` bytes.
#[no_mangle]
pub unsafe extern "system" fn canGetChannelData(
    channel: c_int,
    item: c_int,
    buffer: *mut c_void,
    size: usize,
) -> c_int {
    let bytes: Vec<u8> = match item {
        1 => {
            let mut capabilities = 0x0008_0000_u32;
            if channel == VIRTUAL {
                capabilities |= 0x0001_0000;
            }
            capabilities.to_ne_bytes().to_vec()
        }
        6 => (channel as u32).to_ne_bytes().to_vec(),
        7 => [1000_u32, 0].iter().flat_map(|v| v.to_ne_bytes()).collect(),
        26 => b"Stand-in adapter\0".to_vec(),
        _ => return -1,
    };
    if bytes.len() > size {
        return -1;
    }
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), buffer.cast(), bytes.len()) };
    0
}

#[no_mangle]
pub extern "system" fn canOpenChannel(channel: c_int, flags: c_int) -> c_int {
    if channel == REFUSES_OPEN {
        return -31;
    }
    let mut next = NEXT.lock().unwrap();
    *next += 1;
    let handle = *next;
    HANDLES
        .lock()
        .unwrap()
        .get_or_insert_with(HashMap::new)
        .insert(
            handle,
            Open {
                channel,
                fd: flags & 0x0400 != 0,
                ..Open::default()
            },
        );
    handle
}

#[no_mangle]
pub extern "system" fn canSetBusParams(
    handle: c_int,
    frequency: c_long,
    _: c_uint,
    _: c_uint,
    _: c_uint,
    _: c_uint,
    _: c_uint,
) -> c_int {
    with(handle, |o| o.nominal = frequency).map_or(-10, |()| 0)
}

#[no_mangle]
pub extern "system" fn canSetBusParamsFd(
    handle: c_int,
    frequency: c_long,
    _: c_uint,
    _: c_uint,
    _: c_uint,
) -> c_int {
    with(handle, |o| o.data = frequency).map_or(-10, |()| 0)
}

#[no_mangle]
pub extern "system" fn canSetBusOutputControl(handle: c_int, driver: c_uint) -> c_int {
    with(handle, |o| {
        if o.channel == REFUSES_SILENT {
            return -1;
        }
        o.silent = driver == 1;
        0
    })
    .unwrap_or(-10)
}

/// Goes on the bus only as a listener, as RadEAU must.
#[no_mangle]
pub extern "system" fn canBusOn(handle: c_int) -> c_int {
    with(handle, |o| {
        if !o.silent && o.channel != VIRTUAL {
            return -1;
        }
        o.on = true;
        0
    })
    .unwrap_or(-10)
}

#[no_mangle]
pub extern "system" fn canBusOff(handle: c_int) -> c_int {
    with(handle, |o| o.on = false).map_or(-10, |()| 0)
}

#[no_mangle]
pub extern "system" fn canClose(handle: c_int) -> c_int {
    let mut handles = HANDLES.lock().unwrap();
    handles
        .get_or_insert_with(HashMap::new)
        .remove(&handle)
        .map_or(-10, |_| 0)
}

/// # Safety
/// Every pointer is valid and `message` holds 64 bytes.
#[no_mangle]
pub unsafe extern "system" fn canReadWait(
    handle: c_int,
    id: *mut c_long,
    message: *mut c_void,
    length: *mut c_uint,
    flags: *mut c_uint,
    time: *mut c_ulong,
    timeout: c_ulong,
) -> c_int {
    let Some((channel, ready, sent, fd_ok)) = with(handle, |o| {
        o.sent += 1;
        // FD frames only at the rates asked for: 500 kbit/s and 2 Mbit/s.
        let fd_ok = o.fd && o.nominal == -1000 && o.data == -1002;
        (o.channel, o.on && o.scale == 1, o.sent, fd_ok)
    }) else {
        return -10;
    };
    if !ready {
        return -10;
    }
    if channel == STALLS {
        std::thread::sleep(Duration::from_secs(30));
    }
    if channel == UNPLUGS && sent > 1 {
        return -15;
    }
    if sent > 2 {
        // `unsigned long` is 32 bits on Windows and 64 on Linux.
        #[allow(clippy::unnecessary_cast)]
        let wait = timeout.min(100) as u64;
        std::thread::sleep(Duration::from_millis(wait));
        return -2;
    }
    let (bytes, size, flag): (u8, c_uint, c_uint) = match channel {
        OVER_LONG => (0, 200, 0x01_0000),
        ADAPTER_FD if fd_ok => (0x5A, 64, 0x03_0000 | 0x0004),
        _ => (0x11, 8, 0x0002),
    };
    unsafe {
        *id = 0x100 + channel as c_long;
        std::ptr::write_bytes(message.cast::<u8>(), bytes, size.min(64) as usize);
        *length = size;
        *flags = flag;
        *time = 1_000 * c_ulong::from(sent);
    }
    0
}

/// # Safety
/// `buffer` holds `size` bytes.
#[no_mangle]
pub unsafe extern "system" fn canGetErrorText(
    status: c_int,
    buffer: *mut c_char,
    size: c_uint,
) -> c_int {
    let text: &[u8] = match status {
        -15 => b"Hardware not present\0",
        -31 => b"No access\0",
        -1 => b"Error in parameter\0",
        _ => return -1,
    };
    if text.len() > size as usize {
        return -1;
    }
    unsafe { std::ptr::copy_nonoverlapping(text.as_ptr(), buffer.cast(), text.len()) };
    0
}

/// # Safety
/// `buffer` holds `size` bytes.
#[no_mangle]
pub unsafe extern "system" fn canIoCtl(
    handle: c_int,
    function: c_uint,
    buffer: *mut c_void,
    size: c_uint,
) -> c_int {
    if function != 6 || size != 4 {
        return -1;
    }
    let scale = unsafe { buffer.cast::<u32>().read_unaligned() };
    with(handle, |o| o.scale = scale).map_or(-10, |()| 0)
}
