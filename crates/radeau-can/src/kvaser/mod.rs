//! CN-048, CN-049, CN-061: Kvaser adapters through the CANlib driver the user
//! installed. A channel is opened listen-only and never sends.
//!
//! A CANlib handle belongs to the thread that opened it: open and read a port
//! on the same thread.

mod clock;
mod ffi;

use std::{
    ffi::{c_int, c_long, c_uint, c_ulong, c_void, CStr},
    path::Path,
    sync::{Arc, OnceLock},
    time::Duration,
};

use crate::{now_ns, CanError, CanPort, Received};
use clock::ClockMap;
use ffi::Api;

/// §2 of SRS_can: it has passed only against the stand-in library.
pub const SUPPORT_LABEL: &str = "Experimental";
pub const DEFAULT_BITRATE: u32 = 500_000;

/// The nominal rates CANlib has settings for, with its names for them.
const BITRATES: [(u32, c_long); 9] = [
    (1_000_000, -1),
    (500_000, -2),
    (250_000, -3),
    (125_000, -4),
    (100_000, -5),
    (83_333, -8),
    (62_500, -6),
    (50_000, -7),
    (10_000, -9),
];
/// The same for CAN FD, nominal and data phase (80 % sample point; 8 Mbit/s at
/// 60 %).
const FD_BITRATES: [(u32, c_long); 5] = [
    (500_000, -1000),
    (1_000_000, -1001),
    (2_000_000, -1002),
    (4_000_000, -1003),
    (8_000_000, -1004),
];

/// One channel the driver lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Channel {
    /// Stays the same when other adapters come and go: serial number and
    /// channel on the adapter.
    pub id: String,
    pub device: String,
    pub virtual_bus: bool,
    pub fd: bool,
    index: c_int,
}

/// The loaded driver library.
#[derive(Debug, Clone)]
pub struct Canlib(Arc<Api>);

impl Canlib {
    /// The installed driver (Windows).
    ///
    /// # Errors
    /// When it is not installed, naming the file that was looked for.
    pub fn system() -> Result<Self, String> {
        // Loaded once and kept for the life of the program: the driver must
        // not be unloaded without its own shutdown call, and a listing or a
        // capture that ends is no reason to unload it. A failed load is tried
        // again, so a driver installed meanwhile is found.
        static LOADED: OnceLock<Canlib> = OnceLock::new();
        if let Some(loaded) = LOADED.get() {
            return Ok(loaded.clone());
        }
        let loaded = Self::start(ffi::system_library()?)?;
        Ok(LOADED.get_or_init(|| loaded).clone())
    }

    /// A library at a path: the stand-in of the tests.
    #[doc(hidden)]
    pub fn at(path: &Path) -> Result<Self, String> {
        Self::start(ffi::library_at(path)?)
    }

    fn start(library: libloading::Library) -> Result<Self, String> {
        let api = Api::bind(library)?;
        // SAFETY: no arguments; documented as callable any number of times.
        unsafe { (api.initialize)() };
        Ok(Self(Arc::new(api)))
    }

    /// Every channel, virtual ones included.
    ///
    /// # Errors
    /// The driver's text when it cannot list them.
    pub fn channels(&self) -> Result<Vec<Channel>, String> {
        let api = &self.0;
        if let Some(rescan) = api.enum_pnp {
            // SAFETY: no arguments. Adapters plugged in since the last look.
            unsafe { rescan() };
        }
        let mut count: c_int = 0;
        // SAFETY: a valid out-pointer.
        let status = unsafe { (api.channel_count)(&mut count) };
        if status != ffi::OK {
            return Err(api.explain("canGetNumberOfChannels", status));
        }
        let mut found: Vec<Channel> = Vec::new();
        for index in 0..count.clamp(0, 256) {
            let mut capabilities = [0_u32; 1];
            let mut on_card = [0_u32; 1];
            let mut serial = [0_u32; 2];
            let mut name = [0_u8; 256];
            self.data(index, ffi::DATA_CHANNEL_CAP, &mut capabilities)?;
            self.data(index, ffi::DATA_CHAN_NO_ON_CARD, &mut on_card)?;
            self.data(index, ffi::DATA_CARD_SERIAL_NO, &mut serial)?;
            self.data(index, ffi::DATA_DEVDESCR_ASCII, &mut name)?;
            let virtual_bus = capabilities[0] & ffi::CAP_VIRTUAL != 0;
            let mut id = if virtual_bus {
                format!("virtual-{}", on_card[0])
            } else {
                let serial = u64::from(serial[1]) << 32 | u64::from(serial[0]);
                format!("{serial}-{}", on_card[0])
            };
            if found.iter().any(|c| c.id == id) {
                id = format!("{id}-{index}");
            }
            let device = CStr::from_bytes_until_nul(&name)
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            found.push(Channel {
                id,
                device,
                virtual_bus,
                fd: capabilities[0] & ffi::CAP_CAN_FD != 0,
                index,
            });
        }
        Ok(found)
    }

    fn data<T: Copy, const N: usize>(
        &self,
        index: c_int,
        item: c_int,
        out: &mut [T; N],
    ) -> Result<(), String> {
        // SAFETY: the pointer and the size describe `out`, plain integers.
        let status = unsafe {
            (self.0.channel_data)(
                index,
                item,
                out.as_mut_ptr().cast::<c_void>(),
                std::mem::size_of_val(out),
            )
        };
        if status == ffi::OK {
            Ok(())
        } else {
            Err(self.0.explain("canGetChannelData", status))
        }
    }

    /// Opens a channel to listen (CN-061): the adapter neither sends nor
    /// acknowledges. `data_bitrate` makes it CAN FD.
    ///
    /// # Errors
    /// The missing channel, an unsupported rate, or the driver's text.
    pub fn open(
        &self,
        id: &str,
        bitrate: u32,
        data_bitrate: Option<u32>,
    ) -> Result<CanPort, String> {
        let channel = self
            .channels()?
            .into_iter()
            .find(|c| c.id == id)
            .ok_or_else(|| format!("Kvaser channel {id} is not there"))?;
        if data_bitrate.is_some() && !channel.fd {
            return Err(format!("Kvaser channel {id} has no CAN FD"));
        }
        let rates = match data_bitrate {
            None => (preset(&BITRATES, bitrate)?, None),
            Some(data) => (
                preset(&FD_BITRATES, bitrate)?,
                Some(preset(&FD_BITRATES, data)?),
            ),
        };
        let api = &self.0;
        // Init access, or another program's settings would be used and this
        // one could not ask for silence.
        let mut flags = ffi::OPEN_ACCEPT_VIRTUAL | ffi::OPEN_REQUIRE_INIT_ACCESS;
        if data_bitrate.is_some() {
            flags |= ffi::OPEN_CAN_FD;
        }
        // SAFETY: plain integers.
        let handle = unsafe { (api.open)(channel.index, flags) };
        if handle < 0 {
            return Err(format!(
                "{}. Another program may control this channel.",
                api.explain("canOpenChannel", handle)
            ));
        }
        // From here the port closes the handle, also on the errors below.
        let port = KvaserPort {
            api: Arc::clone(api),
            handle,
            clock: ClockMap::default(),
            dropped: 0,
        };
        let check = |call: &str, status: c_int| {
            if status == ffi::OK {
                Ok(())
            } else {
                Err(api.explain(call, status))
            }
        };
        // SAFETY: an open handle and plain integers; `scale` outlives its call.
        unsafe {
            check(
                "canSetBusParams",
                (api.set_bus_params)(handle, rates.0, 0, 0, 0, 0, 0),
            )?;
            if let Some(data) = rates.1 {
                check(
                    "canSetBusParamsFd",
                    (api.set_bus_params_fd)(handle, data, 0, 0, 0),
                )?;
            }
            let silent = (api.set_output)(handle, ffi::DRIVER_SILENT);
            // A virtual channel has no bus to disturb.
            if !channel.virtual_bus {
                check("canSetBusOutputControl (listen-only)", silent)?;
            }
            let mut scale: u32 = 1;
            check(
                "canIoCtl",
                (api.ioctl)(
                    handle,
                    ffi::IOCTL_SET_TIMER_SCALE,
                    (&mut scale as *mut u32).cast(),
                    4,
                ),
            )?;
            check("canBusOn", (api.bus_on)(handle))?;
        }
        Ok(CanPort::Kvaser(port))
    }
}

fn preset(table: &[(u32, c_long)], rate: u32) -> Result<c_long, String> {
    table
        .iter()
        .find(|(bits, _)| *bits == rate)
        .map(|(_, name)| *name)
        .ok_or_else(|| {
            let known: Vec<String> = table.iter().map(|(bits, _)| bits.to_string()).collect();
            format!(
                "{rate} bit/s is not one of the Kvaser rates: {}",
                known.join(", ")
            )
        })
}

/// One open channel.
#[derive(Debug)]
pub struct KvaserPort {
    api: Arc<Api>,
    handle: c_int,
    clock: ClockMap,
    dropped: u64,
}

impl KvaserPort {
    pub(crate) fn read(&mut self, timeout: Duration) -> Result<Option<Received>, CanError> {
        let mut id: c_long = 0;
        let mut data = [0_u8; 64];
        let mut length: c_uint = 0;
        let mut flags: c_uint = 0;
        let mut time: c_ulong = 0;
        let wait = c_ulong::try_from(timeout.as_millis()).unwrap_or(c_ulong::MAX);
        // SAFETY: valid out-pointers; the buffer holds the longest FD frame.
        let status = unsafe {
            (self.api.read_wait)(
                self.handle,
                &mut id,
                data.as_mut_ptr().cast(),
                &mut length,
                &mut flags,
                &mut time,
                wait,
            )
        };
        match status {
            ffi::OK => {}
            ffi::ERR_NOMSG | ffi::ERR_TIMEOUT => return Ok(None),
            error => return Err(CanError::Driver(self.api.explain("canReadWait", error))),
        }
        if flags & ffi::MSG_OVERRUN != 0 {
            // The driver says that frames were lost, not how many.
            self.dropped += 1;
        }
        let record = record(id as u32, length, flags, &data).map_err(CanError::Driver)?;
        Ok(Some(Received {
            ts_ns: self.clock.map(time as u32, now_ns()),
            record,
        }))
    }

    pub(crate) fn dropped(&self) -> u64 {
        self.dropped
    }
}

impl Drop for KvaserPort {
    fn drop(&mut self) {
        // SAFETY: the handle is open until here.
        unsafe {
            (self.api.bus_off)(self.handle);
            (self.api.close)(self.handle);
        }
    }
}

/// A CANlib message as a link type 227 record (CN-002).
fn record(id: u32, length: c_uint, flags: c_uint, data: &[u8; 64]) -> Result<Vec<u8>, String> {
    let length = length as usize;
    if flags & ffi::MSG_ERROR_FRAME != 0 {
        let mut record = vec![0x20, 0, 0, 0, 8, 0, 0, 0];
        record.resize(16, 0);
        return Ok(record);
    }
    let fd = flags & ffi::FDMSG_FDF != 0;
    if length > if fd { 64 } else { 8 } {
        return Err(format!(
            "the driver reported a {} frame of {length} bytes",
            if fd { "CAN FD" } else { "classic CAN" }
        ));
    }
    let mut word = id & 0x1FFF_FFFF;
    if flags & ffi::MSG_EXT != 0 {
        word |= 0x8000_0000;
    }
    let remote = flags & ffi::MSG_RTR != 0;
    if remote {
        word |= 0x4000_0000;
    }
    let mut fd_flags = 0;
    if fd {
        fd_flags = 0x04;
        if flags & ffi::FDMSG_BRS != 0 {
            fd_flags |= 0x01;
        }
        if flags & ffi::FDMSG_ESI != 0 {
            fd_flags |= 0x02;
        }
    }
    let mut record = word.to_be_bytes().to_vec();
    record.extend([length as u8, fd_flags, 0, 0]);
    if !remote {
        record.extend_from_slice(&data[..length]);
    }
    Ok(record)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cn_048_messages_become_link_type_227_records() {
        let mut data = [0_u8; 64];
        data[..2].copy_from_slice(&[0xAA, 0xBB]);
        assert_eq!(
            record(0x123, 2, 0x0002, &data).unwrap(),
            [0, 0, 1, 0x23, 2, 0, 0, 0, 0xAA, 0xBB]
        );
        let fd = ffi::MSG_EXT | ffi::FDMSG_FDF | ffi::FDMSG_BRS | ffi::FDMSG_ESI;
        assert_eq!(
            record(0x18FF_0001, 2, fd, &data).unwrap()[..8],
            [0x98, 0xFF, 0, 1, 2, 7, 0, 0]
        );
        assert_eq!(
            record(5, 4, ffi::MSG_RTR, &data).unwrap(),
            [0x40, 0, 0, 5, 4, 0, 0, 0]
        );
        assert_eq!(record(0, 0, ffi::MSG_ERROR_FRAME, &data).unwrap()[0], 0x20);
        assert!(record(1, 9, 0, &data).is_err());
        assert!(record(1, 65, ffi::FDMSG_FDF, &data).is_err());
    }
}
