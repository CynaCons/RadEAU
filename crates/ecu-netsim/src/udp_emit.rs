//! Real-socket emission of the generated UDP datagrams (`--udp-target`), so a
//! live capture backend sees the simulator on a laptop (SRS_capture CP-012).

use crate::{
    diagnostic,
    monitor::Record,
    topology::{Node, NODES},
};
use radeau_proto::{
    ethernet::EthernetFrame,
    ipv4::{self, Ipv4Packet},
    udp::UdpDatagram,
};
use std::{
    io,
    net::{Ipv4Addr, UdpSocket},
};

pub(crate) struct UdpEmitter {
    pub(crate) target: Ipv4Addr,
    pub(crate) sockets: Vec<UdpSocket>,
    pub(crate) doip_socket: UdpSocket,
    pub(crate) would_block: u64,
    pub(crate) other_error_reported: bool,
}

impl UdpEmitter {
    pub(crate) fn new(target: Ipv4Addr) -> io::Result<Self> {
        let mut sockets = Vec::with_capacity(NODES.len());
        for node in NODES {
            let preferred = source_port(node);
            let socket = match UdpSocket::bind((Ipv4Addr::UNSPECIFIED, preferred)) {
                Ok(socket) => socket,
                Err(error) => {
                    eprintln!(
                        "ECU {} could not bind UDP source port {preferred} ({error}); using an ephemeral port",
                        node.port
                    );
                    UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?
                }
            };
            socket.set_nonblocking(true)?;
            sockets.push(socket);
        }
        let doip_socket = bind_udp_source(diagnostic::DOIP_PORT, "DoIP entity")?;
        Ok(Self {
            target,
            sockets,
            doip_socket,
            would_block: 0,
            other_error_reported: false,
        })
    }

    pub(crate) fn send_record(&mut self, record: &Record) {
        let Some((source_port, destination_port, payload)) = udp_ports_and_payload(&record.frame)
        else {
            return;
        };
        if source_port == diagnostic::DOIP_PORT {
            self.send_doip_datagram(destination_port, payload);
            return;
        }
        let Some(index) = record.port.checked_sub(1).map(usize::from) else {
            return;
        };
        self.send_datagram(index, destination_port, payload);
    }

    pub(crate) fn send_datagram(
        &mut self,
        ecu_index: usize,
        destination_port: u16,
        payload: &[u8],
    ) {
        let Some(socket) = self.sockets.get(ecu_index) else {
            return;
        };
        match socket.send_to(payload, (self.target, destination_port)) {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                self.would_block = self.would_block.saturating_add(1);
            }
            Err(error) if !self.other_error_reported => {
                eprintln!("UDP emission failed: {error}; further send errors are suppressed");
                self.other_error_reported = true;
            }
            Err(_) => {}
        }
    }

    fn send_doip_datagram(&mut self, destination_port: u16, payload: &[u8]) {
        match self
            .doip_socket
            .send_to(payload, (self.target, destination_port))
        {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                self.would_block = self.would_block.saturating_add(1);
            }
            Err(error) if !self.other_error_reported => {
                eprintln!("UDP emission failed: {error}; further send errors are suppressed");
                self.other_error_reported = true;
            }
            Err(_) => {}
        }
    }
}

pub(crate) fn bind_udp_source(preferred: u16, label: &str) -> io::Result<UdpSocket> {
    let socket = match UdpSocket::bind((Ipv4Addr::UNSPECIFIED, preferred)) {
        Ok(socket) => socket,
        Err(error) => {
            eprintln!(
                "{label} could not bind UDP source port {preferred} ({error}); using an ephemeral port"
            );
            UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?
        }
    };
    socket.set_nonblocking(true)?;
    Ok(socket)
}

pub(crate) fn source_port(node: Node) -> u16 {
    if node.port == 3 {
        30501
    } else {
        30490
    }
}

#[cfg(test)]
pub(crate) fn udp_destination_and_payload(frame: &[u8]) -> Option<(u16, &[u8])> {
    udp_ports_and_payload(frame).map(|(_, destination, payload)| (destination, payload))
}

pub(crate) fn udp_ports_and_payload(frame: &[u8]) -> Option<(u16, u16, &[u8])> {
    let ethernet = EthernetFrame::parse(frame).ok()?;
    if ethernet.ethertype != radeau_proto::ethernet::ETHERTYPE_IPV4 {
        return None;
    }
    let ip = Ipv4Packet::parse(ethernet.payload).ok()?;
    if ip.protocol != ipv4::PROTOCOL_UDP {
        return None;
    }
    let udp = UdpDatagram::parse(ip.payload).ok()?;
    Some((udp.src_port, udp.dst_port, udp.payload))
}
