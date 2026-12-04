//! Putting compiled rest-bus frames on the relay host's network (RB-032, RB-033)
//! and the destination checks that guard it (RB-036).

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};

use crate::wire::Mode;

const ETH_HEADER: usize = 14;
const ETHERTYPE_VLAN: u16 = 0x8100;
const ETHERTYPE_IPV4: u16 = 0x0800;

/// What a frame is, as far as the relay cares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameInfo {
    pub dst_mac: [u8; 6],
    pub vlan: Option<u16>,
    /// `Some` for unfragmented IPv4/UDP.
    pub udp: Option<UdpInfo>,
    pub ipv4_dst: Option<Ipv4Addr>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UdpInfo {
    pub dst: SocketAddrV4,
    pub src_port: u16,
    pub ttl: u8,
    /// Byte range of the UDP payload inside the frame.
    pub payload: (usize, usize),
}

impl FrameInfo {
    pub fn is_broadcast(&self) -> bool {
        self.dst_mac == [0xff; 6] || self.ipv4_dst.is_some_and(|ip| ip.is_broadcast())
    }

    /// Group-addressed but not broadcast: the MAC I/G bit, or a 224.0.0.0/4 IPv4 destination.
    pub fn is_multicast(&self) -> bool {
        !self.is_broadcast()
            && (self.dst_mac[0] & 0x01 == 0x01 || self.ipv4_dst.is_some_and(|ip| ip.is_multicast()))
    }
}

/// Parses Ethernet II (one optional 802.1Q tag) / IPv4 / UDP far enough to route it.
pub fn classify(frame: &[u8]) -> Option<FrameInfo> {
    if frame.len() < ETH_HEADER {
        return None;
    }
    let mut dst_mac = [0u8; 6];
    dst_mac.copy_from_slice(&frame[..6]);
    let mut ethertype = u16::from_be_bytes([frame[12], frame[13]]);
    let mut off = ETH_HEADER;
    let mut vlan = None;
    if ethertype == ETHERTYPE_VLAN {
        let tag = frame.get(14..18)?;
        vlan = Some(u16::from_be_bytes([tag[0], tag[1]]) & 0x0fff);
        ethertype = u16::from_be_bytes([tag[2], tag[3]]);
        off = 18;
    }
    let mut info = FrameInfo {
        dst_mac,
        vlan,
        udp: None,
        ipv4_dst: None,
    };
    if ethertype != ETHERTYPE_IPV4 {
        return Some(info);
    }
    let ip = frame.get(off..)?;
    if ip.len() < 20 || ip[0] >> 4 != 4 {
        return Some(info);
    }
    let ihl = usize::from(ip[0] & 0x0f) * 4;
    let total = usize::from(u16::from_be_bytes([ip[2], ip[3]]));
    let dst = Ipv4Addr::new(ip[16], ip[17], ip[18], ip[19]);
    info.ipv4_dst = Some(dst);
    let flags_frag = u16::from_be_bytes([ip[6], ip[7]]);
    let fragmented = flags_frag & 0x3fff != 0;
    if ip[9] != 17 || fragmented || ihl < 20 || total < ihl + 8 || total > ip.len() {
        return Some(info);
    }
    let udp = &ip[ihl..];
    let src_port = u16::from_be_bytes([udp[0], udp[1]]);
    let dst_port = u16::from_be_bytes([udp[2], udp[3]]);
    let udp_len = usize::from(u16::from_be_bytes([udp[4], udp[5]]));
    if udp_len < 8 || ihl + udp_len > total {
        return Some(info);
    }
    let start = off + ihl + 8;
    info.udp = Some(UdpInfo {
        dst: SocketAddrV4::new(dst, dst_port),
        src_port,
        ttl: ip[8],
        payload: (start, start + udp_len - 8),
    });
    Some(info)
}

/// What the relay may send (RB-036).
#[derive(Debug, Clone, Copy, Default)]
pub struct Policy {
    pub allow_multicast: bool,
    pub allow_broadcast: bool,
}

impl Policy {
    /// `None` when the frame may go out, else why not.
    pub fn refusal(&self, info: &FrameInfo) -> Option<(crate::wire::ErrorCode, &'static str)> {
        use crate::wire::ErrorCode;
        if info.is_broadcast() && !self.allow_broadcast {
            return Some((
                ErrorCode::BroadcastRefused,
                "broadcast destination refused (start the relay with --allow-broadcast)",
            ));
        }
        if info.is_multicast() && !self.allow_multicast {
            return Some((
                ErrorCode::MulticastRefused,
                "multicast destination refused (start the relay with --allow-multicast)",
            ));
        }
        None
    }
}

/// UDP mode options.
#[derive(Debug, Clone, Copy)]
pub struct UdpOptions {
    /// Local address to send from; also picks the multicast interface. Default 0.0.0.0.
    pub bind: Ipv4Addr,
}

/// The relay's transmit path.
pub enum Output {
    /// RB-032: ordinary UDP sockets, one per source port, no privilege needed.
    Udp {
        options: UdpOptions,
        sockets: HashMap<u16, UdpSocket>,
    },
    /// RB-033: whole frames through libpcap (needs cap_net_raw / Npcap).
    Raw(radeau_livecap::Injector),
    /// Test sink: frames are collected.
    #[doc(hidden)]
    Collect(std::sync::Arc<std::sync::Mutex<Vec<Vec<u8>>>>),
}

impl Output {
    pub fn mode(&self) -> Mode {
        match self {
            Self::Raw(_) => Mode::Raw,
            Self::Udp { .. } | Self::Collect(_) => Mode::Udp,
        }
    }

    pub fn udp(options: UdpOptions) -> Self {
        Self::Udp {
            options,
            sockets: HashMap::new(),
        }
    }

    pub fn raw(interface: &str) -> Result<Self, String> {
        radeau_livecap::Injector::open(interface).map(Self::Raw).map_err(|e| {
            let message = e.message();
            let lower = message.to_ascii_lowercase();
            // RB-033: the relay needs only cap_net_raw to inject; say so for this binary.
            let remedy = if cfg!(target_os = "linux")
                && (lower.contains("permission") || lower.contains("not permitted"))
            {
                "raw mode needs cap_net_raw: sudo setcap cap_net_raw+ep \"$(command -v radeau-relay)\" (or use UDP mode, which needs no privilege)".to_string()
            } else {
                e.remedy().to_string()
            };
            format!("open {interface} for raw transmit: {message} — {remedy}")
        })
    }

    /// Opens what the frames of a freshly loaded config need ahead of the
    /// first send: UDP sockets per source port. Returns warnings.
    pub fn prepare<'a>(
        &mut self,
        frames: impl Iterator<Item = (&'a str, &'a [u8])>,
    ) -> Vec<String> {
        let Self::Udp { options, sockets } = self else {
            return Vec::new();
        };
        sockets.clear();
        let mut warnings = Vec::new();
        for (name, frame) in frames {
            let Some(info) = classify(frame) else {
                continue;
            };
            let Some(udp) = info.udp else {
                warnings.push(format!(
                    "{name}: not IPv4/UDP — UDP mode cannot send it (run the relay with --raw)"
                ));
                continue;
            };
            if info.vlan.is_some() {
                warnings.push(format!(
                    "{name}: VLAN {} tag is dropped in UDP mode (bind to a VLAN interface address, or use --raw)",
                    info.vlan.unwrap_or_default()
                ));
            }
            if sockets.contains_key(&udp.src_port) {
                continue;
            }
            match open_udp(options.bind, udp.src_port, &info, udp.ttl) {
                Ok(s) => {
                    sockets.insert(udp.src_port, s);
                }
                Err(e) => {
                    warnings.push(format!(
                        "{name}: cannot bind source port {} ({e}); sending from an ephemeral port",
                        udp.src_port
                    ));
                    if let Ok(s) = open_udp(options.bind, 0, &info, udp.ttl) {
                        sockets.insert(udp.src_port, s);
                    }
                }
            }
        }
        warnings
    }

    pub fn send(&mut self, frame: &[u8]) -> Result<(), String> {
        match self {
            Self::Raw(injector) => injector.send(frame),
            Self::Collect(sink) => {
                sink.lock().map_err(|_| "poisoned")?.push(frame.to_vec());
                Ok(())
            }
            Self::Udp { sockets, .. } => {
                let info = classify(frame).ok_or("frame shorter than an Ethernet header")?;
                let udp = info.udp.ok_or(
                    "UDP mode cannot send a non-IPv4/UDP frame (run the relay with --raw)",
                )?;
                let socket = sockets
                    .get(&udp.src_port)
                    .ok_or("no socket for this source port (reload the config)")?;
                let payload = &frame[udp.payload.0..udp.payload.1];
                match socket.send_to(payload, udp.dst) {
                    Ok(n) if n == payload.len() => Ok(()),
                    Ok(n) => Err(format!("short UDP send: {n} of {} bytes", payload.len())),
                    Err(e) => Err(format!("UDP send to {}: {e}", udp.dst)),
                }
            }
        }
    }
}

fn open_udp(bind: Ipv4Addr, port: u16, info: &FrameInfo, ttl: u8) -> std::io::Result<UdpSocket> {
    use socket2::{Domain, Protocol, Socket, Type};
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    // Several relays or a local receiver may share the port, as SOME/IP stacks do.
    socket.set_reuse_address(true)?;
    socket.bind(&SocketAddrV4::new(bind, port).into())?;
    if info.is_broadcast() {
        socket.set_broadcast(true)?;
    }
    if info.is_multicast() {
        if !bind.is_unspecified() {
            socket.set_multicast_if_v4(&bind)?;
        }
        socket.set_multicast_ttl_v4(u32::from(ttl.max(1)))?;
    } else if ttl > 0 {
        socket.set_ttl_v4(u32::from(ttl))?;
    }
    Ok(socket.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn udp_frame(dst_mac: [u8; 6], dst_ip: [u8; 4], vlan: bool) -> Vec<u8> {
        let mut f = Vec::new();
        f.extend_from_slice(&dst_mac);
        f.extend_from_slice(&[2, 0, 0, 0, 0, 1]);
        if vlan {
            f.extend_from_slice(&[0x81, 0x00, 0x60, 0x0a]);
        }
        f.extend_from_slice(&[0x08, 0x00]);
        let payload = [0xde, 0xad, 0xbe, 0xef];
        let total = 20 + 8 + payload.len();
        f.extend_from_slice(&[
            0x45,
            0,
            0,
            total as u8,
            0,
            1,
            0x40,
            0,
            64,
            17,
            0,
            0,
            10,
            0,
            0,
            1,
        ]);
        f.extend_from_slice(&dst_ip);
        f.extend_from_slice(&[0x77, 0x35, 0x77, 0x36, 0, 12, 0, 0]);
        f.extend_from_slice(&payload);
        f
    }

    // RB-032: UDP mode finds the datagram inside the compiled frame.
    #[test]
    fn rb032_classify_finds_udp_payload_through_vlan() {
        let f = udp_frame([2, 0, 0, 0, 0, 9], [10, 0, 0, 9], true);
        let info = classify(&f).unwrap();
        assert_eq!(info.vlan, Some(10));
        let udp = info.udp.unwrap();
        assert_eq!(udp.dst, "10.0.0.9:30518".parse().unwrap());
        assert_eq!(udp.src_port, 0x7735);
        assert_eq!(&f[udp.payload.0..udp.payload.1], &[0xde, 0xad, 0xbe, 0xef]);
        assert!(!info.is_multicast() && !info.is_broadcast());
    }

    // RB-036
    #[test]
    fn rb036_policy_refuses_group_destinations_unless_allowed() {
        let mc = classify(&udp_frame([1, 0, 0x5e, 0, 0, 1], [239, 0, 0, 1], false)).unwrap();
        let bc = classify(&udp_frame([0xff; 6], [255, 255, 255, 255], false)).unwrap();
        let raw_mc =
            classify(&[1, 0x80, 0xc2, 0, 0, 0x0e, 2, 0, 0, 0, 0, 1, 0x88, 0xf7, 0]).unwrap();
        let strict = Policy::default();
        assert!(mc.is_multicast() && bc.is_broadcast() && raw_mc.is_multicast());
        assert!(strict.refusal(&mc).is_some());
        assert!(strict.refusal(&bc).is_some());
        assert!(strict.refusal(&raw_mc).is_some());
        let open = Policy {
            allow_multicast: true,
            allow_broadcast: true,
        };
        assert!(open.refusal(&mc).is_none() && open.refusal(&bc).is_none());
        let only_mc = Policy {
            allow_multicast: true,
            allow_broadcast: false,
        };
        assert!(only_mc.refusal(&bc).is_some());
    }

    // RB-032: sent through an ordinary socket, no privilege.
    #[test]
    fn rb032_udp_output_sends_the_payload_unprivileged() {
        let rx = UdpSocket::bind("127.0.0.1:0").unwrap();
        rx.set_read_timeout(Some(std::time::Duration::from_secs(2)))
            .unwrap();
        let port = rx.local_addr().unwrap().port();
        let mut f = udp_frame([2, 0, 0, 0, 0, 9], [127, 0, 0, 1], false);
        // Point the frame at the receiver; source port 0 → ephemeral.
        let udp_at = 14 + 20;
        f[udp_at..udp_at + 2].copy_from_slice(&0u16.to_be_bytes());
        f[udp_at + 2..udp_at + 4].copy_from_slice(&port.to_be_bytes());
        let mut out = Output::udp(UdpOptions {
            bind: Ipv4Addr::LOCALHOST,
        });
        let warnings = out.prepare([("m", f.as_slice())].into_iter());
        assert!(warnings.is_empty(), "{warnings:?}");
        out.send(&f).unwrap();
        let mut buf = [0u8; 64];
        let (n, _) = rx.recv_from(&mut buf).unwrap();
        assert_eq!(&buf[..n], &[0xde, 0xad, 0xbe, 0xef]);
        // A non-UDP frame is reported, not sent.
        let raw = [2u8, 0, 0, 0, 0, 9, 2, 0, 0, 0, 0, 1, 0x88, 0xb5, 1, 2];
        let w = out.prepare([("r", raw.as_slice())].into_iter());
        assert_eq!(w.len(), 1);
        assert!(out.send(&raw).is_err());
    }
}
