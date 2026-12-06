//! Vehicle discovery: one vehicle identification request over UDP (DG-006).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::codec;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Announcement {
    pub vin: String,
    pub logical_address: String,
    pub eid: String,
    pub gid: String,
    pub further_action: u8,
    pub sync_status: Option<u8>,
    pub source: String,
    pub after_ms: f64,
}

/// Sends one request to `target` (broadcast by default) and lists the
/// announcements that arrive within `timeout`.
pub fn discover(
    target: SocketAddr,
    local_ip: Option<IpAddr>,
    timeout: Duration,
) -> std::io::Result<Vec<Announcement>> {
    let bind_ip = local_ip.unwrap_or(match target {
        SocketAddr::V4(_) => IpAddr::V4(Ipv4Addr::UNSPECIFIED),
        SocketAddr::V6(_) => IpAddr::V6(Ipv6Addr::UNSPECIFIED),
    });
    let socket = UdpSocket::bind(SocketAddr::new(bind_ip, 0))?;
    if target.is_ipv4() {
        socket.set_broadcast(true)?;
    }
    let started = Instant::now();
    socket.send_to(&codec::vehicle_id_request(0xFF), target)?;
    let mut out = Vec::new();
    let mut buf = [0u8; 1500];
    loop {
        let left = timeout.saturating_sub(started.elapsed());
        if left.is_zero() {
            break;
        }
        socket.set_read_timeout(Some(left))?;
        let (n, from) = match socket.recv_from(&mut buf) {
            Ok(r) => r,
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                break
            }
            Err(e) => return Err(e),
        };
        let Ok((header, body)) = radeau_proto::doip::parse_header(&buf[..n]) else {
            continue;
        };
        if let Ok(radeau_proto::doip::DoipPayload::VehicleAnnouncement {
            vin,
            logical_address,
            eid,
            gid,
            further_action,
            sync_status,
        }) = radeau_proto::doip::parse_payload(header, body)
        {
            out.push(Announcement {
                vin: String::from_utf8_lossy(&vin).into_owned(),
                logical_address: format!("0x{logical_address:04X}"),
                eid: codec::hex(&eid),
                gid: codec::hex(&gid),
                further_action,
                sync_status,
                source: from.to_string(),
                after_ms: started.elapsed().as_secs_f64() * 1e3,
            });
        }
    }
    Ok(out)
}
