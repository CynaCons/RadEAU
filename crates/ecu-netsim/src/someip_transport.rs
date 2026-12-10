//! SP-033, SP-034, SP-020 demo traffic: one SOME/IP-TP event, one SOME/IP
//! service over TCP, and an occasional type/method-id mismatch.
//!
//! - LidarClusters.PointCloud (0x1103:0x8002): a 5600-byte event from the
//!   lidar every 200 ms, sent as five SOME/IP-TP segments of at most 1392
//!   bytes on UDP 30501 (VLAN 10, like the lidar's other events).
//! - MapHorizon (0x1202) over TCP from fusion 10.42.0.20:30510 to dynamics
//!   10.42.0.14:40510: a handshake at start, HorizonSegment (616 bytes on
//!   the wire) every 50 ms and HorizonGeometry (3516 bytes) every second,
//!   flushed every 100 ms in segments of at most 1460 bytes: two messages
//!   share a segment, the geometry spans three. Each second's first flush
//!   starts with a magic cookie. The client acknowledges every flush.
//! - Every 10 s (at 5 s) FusedObjects sends a notification whose method id
//!   lacks the event bit (SP-020), for the Trace's flag.

use radeau_catalog::Catalog;
use radeau_proto::someip::{self, SomeIpHeader};

use crate::standard_traffic::{tcp4, ScheduledFrame};

const LIDAR: usize = 2;
const FUSION: usize = 4;
const DYNAMICS: usize = 3;
pub const POINT_CLOUD_LEN: usize = 5600;
pub const TP_SEGMENT_DATA: usize = 1392;
const HORIZON_PORT: u16 = 30510;
const CLIENT_PORT: u16 = 40510;
const MSS: usize = 1460;
const SEGMENT_LEN: usize = 600;
const GEOMETRY_LEN: usize = 3500;
const SERVER_ISN: u32 = 0x5e1f_0000;
const CLIENT_ISN: u32 = 0x0c11_0000;
const SYN: u16 = 0x02;
const ACK: u16 = 0x10;
const PSH: u16 = 0x08;

pub struct SomeIpTransport {
    cloud_session: u16,
    horizon_session: u16,
    mismatch_session: u16,
    /// Server bytes queued for the next flush.
    pending: Vec<u8>,
    server_seq: u32,
    client_seq: u32,
    rng: u64,
}

impl SomeIpTransport {
    pub fn new(seed: u64) -> Self {
        Self {
            cloud_session: 1,
            horizon_session: 1,
            mismatch_session: 1,
            pending: Vec::new(),
            server_seq: SERVER_ISN.wrapping_add(1),
            client_seq: CLIENT_ISN.wrapping_add(1),
            rng: seed ^ 0x7cb_0e5d,
        }
    }

    /// Called once per simulated millisecond in both accelerated and
    /// wall-clock paths. `events_allowed(node)` is the SD gate (SD-003): the
    /// SD-offered lidar and fusion events are sent only while a subscriber
    /// holds an Ack; MapHorizon over TCP is not offered through SD.
    pub fn frames_at(
        &mut self,
        ms: u64,
        ident: &mut u16,
        catalog: &Catalog,
        events_allowed: impl Fn(usize) -> bool,
    ) -> Vec<ScheduledFrame> {
        let mut frames = Vec::new();
        if ms == 0 {
            self.handshake(ident, &mut frames);
        }
        if ms % 200 == 150 && events_allowed(LIDAR) {
            self.point_cloud(ident, catalog, &mut frames);
        }
        if ms.is_multiple_of(50) {
            self.horizon(0x8001, SEGMENT_LEN, catalog);
        }
        if ms.is_multiple_of(1000) {
            self.horizon(0x8002, GEOMETRY_LEN, catalog);
        }
        if ms.is_multiple_of(100) && !self.pending.is_empty() {
            self.flush(ms.is_multiple_of(1000), ident, &mut frames);
        }
        if ms % 10_000 == 5_000 && events_allowed(FUSION) {
            frames.push(self.mismatch(ident));
        }
        frames
    }

    fn handshake(&mut self, ident: &mut u16, frames: &mut Vec<ScheduledFrame>) {
        let (client, server) = (crate::NODES[DYNAMICS], crate::NODES[FUSION]);
        frames.push(ScheduledFrame {
            port: client.port,
            frame: tcp_frame(
                client,
                server,
                CLIENT_PORT,
                HORIZON_PORT,
                CLIENT_ISN,
                0,
                SYN,
                &[],
                ident,
            ),
        });
        frames.push(ScheduledFrame {
            port: server.port,
            frame: tcp_frame(
                server,
                client,
                HORIZON_PORT,
                CLIENT_PORT,
                SERVER_ISN,
                self.client_seq,
                SYN | ACK,
                &[],
                ident,
            ),
        });
        frames.push(ScheduledFrame {
            port: client.port,
            frame: tcp_frame(
                client,
                server,
                CLIENT_PORT,
                HORIZON_PORT,
                self.client_seq,
                self.server_seq,
                ACK,
                &[],
                ident,
            ),
        });
    }

    fn point_cloud(
        &mut self,
        ident: &mut u16,
        catalog: &Catalog,
        frames: &mut Vec<ScheduledFrame>,
    ) {
        let node = crate::NODES[LIDAR];
        let payload = self.payload(
            node.service,
            0x8002,
            POINT_CLOUD_LEN,
            self.cloud_session,
            catalog,
        );
        let header = SomeIpHeader {
            service_id: node.service,
            method_id: 0x8002,
            length: 0,
            client_id: node.port,
            session_id: self.cloud_session,
            protocol_version: 1,
            interface_version: 1,
            message_type: someip::MSG_NOTIFICATION,
            return_code: 0,
        };
        for segment in someip::build_segments(&header, &payload, TP_SEGMENT_DATA) {
            frames.push(ScheduledFrame {
                port: node.port,
                frame: crate::ip_frame(node, [255; 4], &segment, ident),
            });
        }
        self.cloud_session = crate::next_id(self.cloud_session);
    }

    fn horizon(&mut self, method: u16, len: usize, catalog: &Catalog) {
        let payload = self.payload(0x1202, method, len, self.horizon_session, catalog);
        someip::build(
            &SomeIpHeader {
                service_id: 0x1202,
                method_id: method,
                length: 0,
                client_id: 0,
                session_id: self.horizon_session,
                protocol_version: 1,
                interface_version: 1,
                message_type: someip::MSG_NOTIFICATION,
                return_code: 0,
            },
            &payload,
            &mut self.pending,
        );
        self.horizon_session = crate::next_id(self.horizon_session);
    }

    fn flush(&mut self, cookie: bool, ident: &mut u16, frames: &mut Vec<ScheduledFrame>) {
        let (client, server) = (crate::NODES[DYNAMICS], crate::NODES[FUSION]);
        let mut stream = Vec::new();
        if cookie {
            someip::magic_cookie(false, &mut stream);
        }
        stream.append(&mut self.pending);
        for chunk in stream.chunks(MSS) {
            frames.push(ScheduledFrame {
                port: server.port,
                frame: tcp_frame(
                    server,
                    client,
                    HORIZON_PORT,
                    CLIENT_PORT,
                    self.server_seq,
                    self.client_seq,
                    ACK | PSH,
                    chunk,
                    ident,
                ),
            });
            self.server_seq = self.server_seq.wrapping_add(chunk.len() as u32);
        }
        frames.push(ScheduledFrame {
            port: client.port,
            frame: tcp_frame(
                client,
                server,
                CLIENT_PORT,
                HORIZON_PORT,
                self.client_seq,
                self.server_seq,
                ACK,
                &[],
                ident,
            ),
        });
    }

    /// SP-020: a notification on a method id without the event bit.
    fn mismatch(&mut self, ident: &mut u16) -> ScheduledFrame {
        let node = crate::NODES[FUSION];
        let mut message = Vec::new();
        someip::build(
            &SomeIpHeader {
                service_id: node.service,
                method_id: 0x0003,
                length: 0,
                client_id: node.port,
                session_id: self.mismatch_session,
                protocol_version: 1,
                interface_version: 1,
                message_type: someip::MSG_NOTIFICATION,
                return_code: 0,
            },
            &[0; 8],
            &mut message,
        );
        self.mismatch_session = crate::next_id(self.mismatch_session);
        ScheduledFrame {
            port: node.port,
            frame: crate::ip_frame(node, [255; 4], &message, ident),
        }
    }

    /// A payload of `len` bytes with the event's catalog signals encoded at
    /// the session's phase; the rest is a deterministic pattern.
    fn payload(
        &mut self,
        service: u16,
        method: u16,
        len: usize,
        session: u16,
        catalog: &Catalog,
    ) -> Vec<u8> {
        let mut payload: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
        if let Some(event) = catalog.event(service, method) {
            let phase = f64::from(session) / 20.0;
            for signal in &event.signals {
                let physical = crate::waveform(signal, phase, &mut self.rng);
                crate::encode_signal(signal, physical, &mut payload);
            }
        }
        payload
    }
}

#[allow(clippy::too_many_arguments)]
fn tcp_frame(
    from: crate::Node,
    to: crate::Node,
    sport: u16,
    dport: u16,
    seq: u32,
    ack: u32,
    flags: u16,
    payload: &[u8],
    ident: &mut u16,
) -> Vec<u8> {
    tcp4(
        crate::node_mac(from),
        crate::node_mac(to),
        from.ip,
        to.ip,
        sport,
        dport,
        seq,
        ack,
        flags,
        payload,
        ident,
    )
}
