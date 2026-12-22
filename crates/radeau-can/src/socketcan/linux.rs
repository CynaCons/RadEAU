//! SocketCAN over `libc`: raw socket, FD frames, every error class, kernel
//! receive timestamps and the socket's drop counter.

use std::{
    fs, io, mem,
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    time::{Duration, Instant},
};

use super::{down_message, Interface};
use crate::{link_info, now_ns, CanError, CanPort, LinkInfo, Received};

/// `/sys/class/net/<if>/type` of a CAN interface.
const ARPHRD_CAN: &str = "280";
const CAN_MTU: usize = 16;
const CANFD_MTU: usize = 72;
/// Asked for; the kernel caps it at `net.core.rmem_max` without privileges.
const RECEIVE_BUFFER: libc::c_int = 4 * 1024 * 1024;
/// How often a silent port looks whether its interface still exists.
const PRESENCE_CHECK: Duration = Duration::from_millis(500);

fn attribute(name: &str, file: &str) -> Option<String> {
    fs::read_to_string(format!("/sys/class/net/{name}/{file}"))
        .ok()
        .map(|s| s.trim().to_string())
}

fn index_of(name: &str) -> Option<u32> {
    attribute(name, "ifindex")?.parse().ok()
}

fn describe(name: &str) -> Option<Interface> {
    if attribute(name, "type")? != ARPHRD_CAN {
        return None;
    }
    let flags = attribute(name, "flags")?;
    let flags = u32::from_str_radix(flags.trim_start_matches("0x"), 16).ok()?;
    Some(Interface {
        name: name.to_string(),
        up: flags & (libc::IFF_UP as u32) != 0,
        virtual_bus: fs::read_link(format!("/sys/class/net/{name}"))
            .is_ok_and(|p| p.to_string_lossy().contains("/virtual/")),
        fd: attribute(name, "mtu").is_some_and(|m| m == CANFD_MTU.to_string()),
        link: index_of(name).map_or_else(LinkInfo::default, link_of),
    })
}

/// Every CAN interface of this machine, by name.
pub fn list() -> Vec<Interface> {
    let Ok(entries) = fs::read_dir("/sys/class/net") else {
        return Vec::new();
    };
    let mut found: Vec<Interface> = entries
        .filter_map(|e| describe(e.ok()?.file_name().to_str()?))
        .collect();
    found.sort_by(|a, b| a.name.cmp(&b.name));
    found
}

fn socket(domain: libc::c_int, protocol: libc::c_int) -> io::Result<OwnedFd> {
    // SAFETY: no pointers; a non-negative result is a descriptor we own.
    let fd = unsafe { libc::socket(domain, libc::SOCK_RAW | libc::SOCK_CLOEXEC, protocol) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `fd` was just opened and has no other owner.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// The interface's settings from netlink; none when that fails.
fn link_of(index: u32) -> LinkInfo {
    let Ok(socket) = socket(libc::AF_NETLINK, libc::NETLINK_ROUTE) else {
        return LinkInfo::default();
    };
    // `nlmsghdr` (length, RTM_GETLINK, NLM_F_REQUEST), then `ifinfomsg`.
    let mut request = [0_u8; 32];
    request[0..4].copy_from_slice(&32_u32.to_ne_bytes());
    request[4..6].copy_from_slice(&libc::RTM_GETLINK.to_ne_bytes());
    request[6..8].copy_from_slice(&1_u16.to_ne_bytes());
    request[20..24].copy_from_slice(&index.to_ne_bytes());
    let mut reply = vec![0_u8; 16 * 1024];
    // SAFETY: both buffers are valid for the lengths passed.
    let received = unsafe {
        if libc::send(
            socket.as_raw_fd(),
            request.as_ptr().cast(),
            request.len(),
            0,
        ) < 0
        {
            return LinkInfo::default();
        }
        libc::recv(
            socket.as_raw_fd(),
            reply.as_mut_ptr().cast(),
            reply.len(),
            0,
        )
    };
    usize::try_from(received).map_or_else(
        |_| LinkInfo::default(),
        |n| link_info::parse(&reply[..n.min(reply.len())]),
    )
}

fn set_option<T>(
    socket: &OwnedFd,
    level: libc::c_int,
    name: libc::c_int,
    value: &T,
) -> io::Result<()> {
    // SAFETY: `value` is valid for `size_of::<T>()` bytes.
    let status = unsafe {
        libc::setsockopt(
            socket.as_raw_fd(),
            level,
            name,
            std::ptr::from_ref(value).cast(),
            mem::size_of::<T>() as libc::socklen_t,
        )
    };
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Opens `name` for listening.
///
/// # Errors
/// The interface is not there, is not CAN, is down, or the socket fails.
pub fn open(name: &str) -> Result<CanPort, String> {
    let interface =
        describe(name).ok_or_else(|| format!("{name}: no CAN interface of that name"))?;
    if !interface.up {
        return Err(down_message(&interface));
    }
    let index = index_of(name).ok_or_else(|| format!("{name}: the interface is gone"))?;
    let fail = |what: &str, e: io::Error| format!("{name}: {what}: {e}");
    let socket = socket(libc::PF_CAN, libc::CAN_RAW).map_err(|e| fail("open a CAN socket", e))?;
    let on: libc::c_int = 1;
    let every_error: libc::can_err_mask_t = libc::CAN_ERR_MASK;
    set_option(
        &socket,
        libc::SOL_CAN_RAW,
        libc::CAN_RAW_ERR_FILTER,
        &every_error,
    )
    .map_err(|e| fail("ask for error frames", e))?;
    set_option(&socket, libc::SOL_CAN_RAW, libc::CAN_RAW_FD_FRAMES, &on)
        .map_err(|e| fail("ask for FD frames", e))?;
    set_option(&socket, libc::SOL_SOCKET, libc::SO_TIMESTAMPNS, &on)
        .map_err(|e| fail("ask for timestamps", e))?;
    set_option(&socket, libc::SOL_SOCKET, libc::SO_RXQ_OVFL, &on)
        .map_err(|e| fail("ask for the drop counter", e))?;
    // The forced size needs CAP_NET_ADMIN; without it the plain request is capped.
    if set_option(
        &socket,
        libc::SOL_SOCKET,
        libc::SO_RCVBUFFORCE,
        &RECEIVE_BUFFER,
    )
    .is_err()
    {
        let _ = set_option(&socket, libc::SOL_SOCKET, libc::SO_RCVBUF, &RECEIVE_BUFFER);
    }
    // SAFETY: all-zero is a valid `sockaddr_can`.
    let mut address: libc::sockaddr_can = unsafe { mem::zeroed() };
    address.can_family = libc::AF_CAN as libc::sa_family_t;
    address.can_ifindex = index as libc::c_int;
    // SAFETY: `address` is a `sockaddr_can` of the length passed.
    let status = unsafe {
        libc::bind(
            socket.as_raw_fd(),
            std::ptr::from_ref(&address).cast(),
            mem::size_of::<libc::sockaddr_can>() as libc::socklen_t,
        )
    };
    if status != 0 {
        return Err(fail("bind", io::Error::last_os_error()));
    }
    Ok(CanPort::SocketCan(SocketCanPort {
        socket,
        name: name.to_string(),
        index,
        dropped: 0,
        checked: Instant::now(),
    }))
}

/// An interface being listened to.
#[derive(Debug)]
pub struct SocketCanPort {
    socket: OwnedFd,
    name: String,
    index: u32,
    dropped: u32,
    checked: Instant,
}

impl SocketCanPort {
    /// Frames the kernel dropped on this socket, as of the last frame read.
    pub(crate) fn dropped(&self) -> u64 {
        u64::from(self.dropped)
    }

    fn present(&self) -> Result<(), CanError> {
        if index_of(&self.name) == Some(self.index) {
            Ok(())
        } else {
            Err(CanError::Lost)
        }
    }

    pub(crate) fn read(&mut self, timeout: Duration) -> Result<Option<Received>, CanError> {
        if let Some(frame) = self.receive()? {
            return Ok(Some(frame));
        }
        let mut poll = libc::pollfd {
            fd: self.socket.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let millis = libc::c_int::try_from(timeout.as_millis()).unwrap_or(libc::c_int::MAX);
        // SAFETY: one valid `pollfd`.
        let ready = unsafe { libc::poll(&mut poll, 1, millis) };
        if ready > 0 {
            return self.receive();
        }
        if self.checked.elapsed() >= PRESENCE_CHECK {
            self.checked = Instant::now();
            self.present()?;
        }
        Ok(None)
    }

    /// One frame from the socket without waiting.
    fn receive(&mut self) -> Result<Option<Received>, CanError> {
        let mut frame = [0_u8; CANFD_MTU];
        // `u64` elements align the control messages.
        let mut control = [0_u64; 16];
        let mut iov = libc::iovec {
            iov_base: frame.as_mut_ptr().cast(),
            iov_len: frame.len(),
        };
        // SAFETY: all-zero is a valid `msghdr`.
        let mut message: libc::msghdr = unsafe { mem::zeroed() };
        message.msg_iov = &mut iov;
        message.msg_iovlen = 1;
        message.msg_control = control.as_mut_ptr().cast();
        message.msg_controllen = mem::size_of_val(&control) as _;
        // SAFETY: `message` points at buffers that outlive the call.
        let n = unsafe { libc::recvmsg(self.socket.as_raw_fd(), &mut message, libc::MSG_DONTWAIT) };
        let Ok(n) = usize::try_from(n) else {
            return match io::Error::last_os_error().raw_os_error() {
                Some(libc::EAGAIN | libc::EINTR) => Ok(None),
                // Reported once when the interface goes down; it may come back.
                Some(libc::ENETDOWN) => self.present().map(|()| None),
                _ => Err(CanError::Lost),
            };
        };
        let mut ts_ns = None;
        // SAFETY: the kernel filled `message`; the macros stay inside its
        // control buffer and the payloads are read unaligned.
        unsafe {
            let mut header = libc::CMSG_FIRSTHDR(&message);
            while !header.is_null() {
                let data = libc::CMSG_DATA(header);
                match ((*header).cmsg_level, (*header).cmsg_type) {
                    (libc::SOL_SOCKET, libc::SCM_TIMESTAMPNS) => {
                        let time = data.cast::<libc::timespec>().read_unaligned();
                        ts_ns = u64::try_from(time.tv_sec)
                            .ok()
                            .zip(u64::try_from(time.tv_nsec).ok())
                            .map(|(s, ns)| s * 1_000_000_000 + ns);
                    }
                    (libc::SOL_SOCKET, libc::SO_RXQ_OVFL) => {
                        self.dropped = data.cast::<u32>().read_unaligned();
                    }
                    _ => {}
                }
                header = libc::CMSG_NXTHDR(&message, header);
            }
        }
        Ok(
            to_record(&frame[..n.min(CANFD_MTU)]).map(|record| Received {
                ts_ns: ts_ns.unwrap_or_else(now_ns),
                record,
            }),
        )
    }
}

/// A `can_frame` (16 bytes) or `canfd_frame` (72) as a link type 227 record:
/// the identifier big-endian and the data without padding.
fn to_record(frame: &[u8]) -> Option<Vec<u8>> {
    let fd = match frame.len() {
        CAN_MTU => false,
        CANFD_MTU => true,
        _ => return None,
    };
    let id = u32::from_ne_bytes(*frame.first_chunk::<4>()?);
    let len = frame[4];
    // A remote frame states a length and has no data.
    let remote = id & libc::CAN_RTR_FLAG != 0;
    let data = if remote {
        0
    } else {
        usize::from(len).min(if fd { 64 } else { 8 })
    };
    let mut record = Vec::with_capacity(8 + data);
    record.extend_from_slice(&id.to_be_bytes());
    // BRS and ESI as the kernel has them, plus FDF.
    let flags = if fd { frame[5] & 0x03 | 0x04 } else { 0 };
    let len8_dlc = if fd { 0 } else { frame[7] };
    record.extend_from_slice(&[len, flags, 0, len8_dlc]);
    record.extend_from_slice(&frame[8..8 + data]);
    Some(record)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kernel(id: u32, len: u8, flags: u8, data: &[u8], size: usize) -> Vec<u8> {
        let mut frame = id.to_ne_bytes().to_vec();
        frame.extend_from_slice(&[len, flags, 0, 0]);
        frame.extend_from_slice(data);
        frame.resize(size, 0);
        frame
    }

    #[test]
    fn cn_043_kernel_frames_become_link_type_227_records() {
        assert_eq!(
            to_record(&kernel(0x123, 2, 0, &[1, 2], CAN_MTU)).unwrap(),
            [0, 0, 1, 0x23, 2, 0, 0, 0, 1, 2]
        );
        let remote = kernel(0x8000_0001 | libc::CAN_RTR_FLAG, 8, 0, &[], CAN_MTU);
        assert_eq!(to_record(&remote).unwrap(), [0xC0, 0, 0, 1, 8, 0, 0, 0]);
        let fd = to_record(&kernel(0x7, 12, 0x01, &[9; 12], CANFD_MTU)).unwrap();
        assert_eq!((fd.len(), fd[4], fd[5]), (20, 12, 0x05));
        assert_eq!(to_record(&[0; 12]), None);
    }
}
