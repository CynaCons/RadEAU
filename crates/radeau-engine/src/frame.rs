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

    /// The bus of a captured record, by its pcap link type. Every link type
    /// the reader turns into Ethernet II is Ethernet. CAN and LIN are
    /// channel 0 until the reader numbers their capture interfaces.
    pub fn of_link(link_type: u16) -> Bus {
        let kind = match link_type {
            radeau_pcap::LINKTYPE_SOCKETCAN => BusKind::Can,
            radeau_pcap::LINKTYPE_LIN => BusKind::Lin,
            _ => BusKind::Ethernet,
        };
        Bus { kind, channel: 0 }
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
}
