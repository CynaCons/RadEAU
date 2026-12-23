//! Source-neutral classified frame projection used by every capture reader.
pub const SNAP_LEN: usize = 12;

/// CN-001: the kind of bus a frame was seen on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum BusKind {
    #[default]
    Ethernet = 0,
    Can = 1,
    Lin = 2,
}

/// CN-001: travels with the wire bytes from the source to the ring, the
/// recorder and replay. Channel 0 is the only Ethernet channel.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Bus {
    pub kind: BusKind,
    pub channel: u8,
}

impl Bus {
    pub const ETHERNET: Bus = Bus {
        kind: BusKind::Ethernet,
        channel: 0,
    };

    /// Code that reads Ethernet headers checks this at its entry.
    pub fn is_ethernet(self) -> bool {
        self.kind == BusKind::Ethernet
    }

    /// The bus of a captured record. Every link type the reader turns into
    /// Ethernet II is Ethernet; a CAN record keeps its channel.
    pub fn of_record(record: &radeau_pcap::Record) -> Bus {
        let kind = match record.link_type {
            radeau_pcap::LINKTYPE_SOCKETCAN => BusKind::Can,
            radeau_pcap::LINKTYPE_LIN => BusKind::Lin,
            _ => BusKind::Ethernet,
        };
        Bus {
            kind,
            channel: if kind == BusKind::Ethernet {
                0
            } else {
                record.channel
            },
        }
    }
}

#[derive(Debug, Clone)]
pub struct GenFrame {
    pub bus: Bus,
    pub idx: u64,
    pub t_s: f64,
    pub dir: u8,
    pub src_ep: usize,
    pub proto: u8,
    pub svc: u16,
    pub method: u16,
    pub msg_type: u8,
    pub session: i32,
    pub wire_len: u32,
    pub snap: [u8; SNAP_LEN],
    pub src_ip: u32,
    pub dst_ip: u32,
    pub src_mac: u64,
    pub vlan: i16,
    pub payload_off: u16,
    /// TR-027: SOME/IP (and SD) header return code, -1 for other classes.
    pub rc: i16,
    /// SP-040: the SOME/IP messages after the first in the same packet.
    pub more: Option<std::sync::Arc<[Bundled]>>,
}

/// SP-040: what a later message of a packet has of its own.
#[derive(Debug, Clone, Copy)]
pub struct Bundled {
    pub proto: u8,
    pub svc: u16,
    pub method: u16,
    pub msg_type: u8,
    pub session: i32,
    pub rc: i16,
    /// The message's own length, header included.
    pub len: u32,
}

impl GenFrame {
    /// This frame as each of its later messages: what filters and message
    /// statistics match besides the first.
    pub fn siblings(&self) -> impl Iterator<Item = GenFrame> + '_ {
        self.more
            .iter()
            .flat_map(|all| all.iter())
            .map(|m| GenFrame {
                proto: m.proto,
                svc: m.svc,
                method: m.method,
                msg_type: m.msg_type,
                session: m.session,
                rc: m.rc,
                wire_len: m.len,
                more: None,
                ..self.clone()
            })
    }
}
