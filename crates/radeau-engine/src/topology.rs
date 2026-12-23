//! NV-001 / NV-005..NV-008: passive network topology derived from traffic.
//!
//! Every frame the capture reader retains is also folded into a bounded
//! accumulator keyed by MAC address: one node per station MAC that sent or
//! received a frame, one node per group (multicast / broadcast) destination,
//! and one directed edge per (source MAC, destination MAC) pair. Nodes are
//! enriched from the same frames — IPv4 addresses, VLAN ids, the protocols
//! they speak, SOME/IP services they provide or consume (from SOME/IP
//! messages and SD entries), gPTP master role, LLDP system name and bridge
//! capability — and, at snapshot time, from the scenario's endpoint names and
//! the loaded catalog's service names.
//!
//! The topology is *logical*: Ethernet switches forward without leaving a
//! trace in the frames they pass, so a switch appears only when it speaks for
//! itself (LLDP with the bridge capability, or its own management traffic).
//!
//! Bounded: at most [`MAX_NODES`] nodes and [`MAX_EDGES`] edges per session,
//! with per-node caps on addresses and services; everything past a cap is
//! counted, never silently lost. Reset when a capture session starts.

use std::collections::{BTreeSet, HashMap};

use crate::host::State;
use radeau_catalog::Catalog;
use radeau_proto::{ethernet::EthernetFrame, lldp, sd, someip};
use serde::Serialize;

use crate::{codes::*, frame::GenFrame, rows::protocol_label};

pub const MAX_NODES: usize = 1024;
pub const MAX_EDGES: usize = 8192;
const MAX_IPS_PER_NODE: usize = 8;
const MAX_VLANS: usize = 16;
const MAX_SERVICES: usize = 64;

const BROADCAST: u64 = 0xffff_ffff_ffff;
/// LLDP capability bit for a MAC bridge (IEEE 802.1AB table 8-4).
const LLDP_CAP_BRIDGE: u16 = 0x0004;

#[derive(Debug, Clone, Default)]
struct NodeAcc {
    ips: Vec<u32>,
    vlans: BTreeSet<u16>,
    frames_tx: u64,
    bytes_tx: u64,
    frames_rx: u64,
    bytes_rx: u64,
    first_s: f64,
    last_s: f64,
    protocols: u32,
    offers: BTreeSet<(u16, u16)>,
    consumes: BTreeSet<u16>,
    gptp_master: bool,
    doip: bool,
    lldp_name: Option<String>,
    lldp_port: Option<String>,
    bridge: bool,
}

#[derive(Debug, Clone, Default)]
struct EdgeAcc {
    frames: u64,
    bytes: u64,
    protocols: u32,
    vlans: BTreeSet<u16>,
    services: BTreeSet<u16>,
    first_s: f64,
    last_s: f64,
}

#[derive(Debug, Default)]
pub struct Topology {
    nodes: HashMap<u64, NodeAcc>,
    edges: HashMap<(u64, u64), EdgeAcc>,
    ip_names: HashMap<u32, String>,
    frames: u64,
    last_s: f64,
    /// SD-005 / NV-002: the passive SD state machine, fed the same frames.
    pub(crate) sd: crate::sd_state::SdModel,
    /// NV-003: the passive gPTP model, fed the same frames.
    pub(crate) ptp: crate::ptp_state::PtpModel,
    /// CN-032: the CAN channels, fed the same frames.
    pub(crate) can: crate::can_state::CanModel,
    /// Bumped whenever a node, edge, address, name or role appears — the UI
    /// relayouts only when this changes; counters alone do not bump it.
    revision: u64,
    dropped_nodes: u64,
    dropped_edges: u64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ServiceRef {
    pub id: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instance: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TopologyNode {
    /// The MAC address, lower-case colon form; stable node id.
    pub id: String,
    /// `station`, `switch`, `multicast` or `broadcast`.
    pub kind: &'static str,
    pub name: Option<String>,
    /// Where `name` came from: `scenario`, `lldp` or `well-known`.
    pub name_source: Option<&'static str>,
    pub ips: Vec<String>,
    pub vlans: Vec<u16>,
    pub frames_tx: u64,
    pub bytes_tx: u64,
    pub frames_rx: u64,
    pub bytes_rx: u64,
    pub first_s: f64,
    pub last_s: f64,
    pub protocols: Vec<&'static str>,
    pub offers: Vec<ServiceRef>,
    pub consumes: Vec<ServiceRef>,
    pub roles: Vec<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lldp_port: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TopologyEdge {
    pub from: String,
    pub to: String,
    pub frames: u64,
    pub bytes: u64,
    pub protocols: Vec<&'static str>,
    pub vlans: Vec<u16>,
    pub services: Vec<ServiceRef>,
    pub first_s: f64,
    pub last_s: f64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TopologySnapshot {
    pub revision: u64,
    pub frames: u64,
    /// Capture time of the newest frame folded in (seconds from session start).
    pub last_s: f64,
    pub nodes: Vec<TopologyNode>,
    pub edges: Vec<TopologyEdge>,
    pub dropped_nodes: u64,
    pub dropped_edges: u64,
}

impl Topology {
    pub fn clear(&mut self) {
        let revision = self.revision + 1;
        *self = Self::default();
        self.revision = revision;
    }

    /// NV-002: the SD state at `now_s`, endpoints named like the topology's.
    pub fn sd_snapshot(
        &self,
        now_s: f64,
        catalog: Option<&Catalog>,
    ) -> crate::sd_state::SdSnapshot {
        self.sd.snapshot(now_s, catalog, &self.ip_names)
    }

    /// NV-003: the gPTP model at `now_s`, clocks named like the topology's
    /// nodes (scenario name by IPv4, then LLDP system name).
    pub fn ptp_snapshot(&self, now_s: f64) -> crate::ptp_state::PtpSnapshot {
        self.ptp.snapshot(now_s, |mac| self.mac_name(mac))
    }

    /// A station's display name: the scenario's name of one of its IPv4
    /// addresses, else its LLDP system name.
    pub(crate) fn mac_name(&self, mac: u64) -> Option<String> {
        let acc = self.nodes.get(&mac)?;
        acc.ips
            .iter()
            .find_map(|ip| self.ip_names.get(ip).cloned())
            .or_else(|| acc.lldp_name.clone())
    }

    /// The scenario's endpoint names by IPv4.
    pub(crate) fn ip_names(&self) -> &HashMap<u32, String> {
        &self.ip_names
    }

    /// Scenario / catalog endpoint names keyed by IPv4 (the same hints the
    /// trace's endpoint table receives).
    pub fn set_ip_name(&mut self, ip: u32, name: String) {
        if self.ip_names.get(&ip) != Some(&name) {
            self.ip_names.insert(ip, name);
            self.revision += 1;
        }
    }

    pub fn observe(&mut self, frame: &GenFrame, wire: &[u8]) {
        if frame.bus.kind == crate::frame::BusKind::Can {
            self.can.observe(frame.bus.channel, frame.t_s, wire);
        }
        // CN-001: nodes and links are read from Ethernet headers.
        if !frame.bus.is_ethernet() {
            return;
        }
        self.sd.observe(frame, wire);
        self.ptp.observe(frame, wire);
        let Ok(eth) = EthernetFrame::parse(wire) else {
            return;
        };
        let src = mac_u64(eth.src);
        let dst = mac_u64(eth.dst);
        let t = frame.t_s;
        let len = u64::from(frame.wire_len);
        let proto_bit = 1u32 << (frame.proto as u32).min(31);
        let vlan = u16::try_from(frame.vlan).ok();
        self.frames += 1;
        self.last_s = self.last_s.max(t);

        let mut grew = false;
        if let Some(node) = self.node_mut(src, t, &mut grew) {
            node.frames_tx += 1;
            node.bytes_tx += len;
            node.last_s = t;
            node.protocols |= proto_bit;
            if let Some(v) = vlan {
                if node.vlans.len() < MAX_VLANS && node.vlans.insert(v) {
                    grew = true;
                }
            }
            if frame.src_ip != 0
                && !node.ips.contains(&frame.src_ip)
                && node.ips.len() < MAX_IPS_PER_NODE
            {
                node.ips.push(frame.src_ip);
                grew = true;
            }
        }
        if dst != src {
            if let Some(node) = self.node_mut(dst, t, &mut grew) {
                node.frames_rx += 1;
                node.bytes_rx += len;
                node.last_s = t;
                if let Some(v) = vlan {
                    if node.vlans.len() < MAX_VLANS && node.vlans.insert(v) {
                        grew = true;
                    }
                }
                // A destination's IP is learnt from the header too, so a
                // silent receiver still gets its address and a group MAC
                // shows the group address it carries (e.g. the SD multicast).
                if frame.dst_ip != 0
                    && (!is_group(dst) || is_group_ip(frame.dst_ip))
                    && !node.ips.contains(&frame.dst_ip)
                    && node.ips.len() < MAX_IPS_PER_NODE
                {
                    node.ips.push(frame.dst_ip);
                    grew = true;
                }
            }
        }

        let both_known = self.nodes.contains_key(&src) && self.nodes.contains_key(&dst);
        if both_known && dst != src {
            let edge_count = self.edges.len();
            let edge = match self.edges.get_mut(&(src, dst)) {
                Some(edge) => Some(edge),
                None if edge_count < MAX_EDGES => {
                    grew = true;
                    Some(self.edges.entry((src, dst)).or_insert(EdgeAcc {
                        first_s: t,
                        ..EdgeAcc::default()
                    }))
                }
                None => {
                    self.dropped_edges += 1;
                    None
                }
            };
            if let Some(edge) = edge {
                edge.frames += 1;
                edge.bytes += len;
                edge.last_s = t;
                if edge.protocols & proto_bit == 0 {
                    edge.protocols |= proto_bit;
                    grew = true;
                }
                if let Some(v) = vlan {
                    if edge.vlans.len() < MAX_VLANS && edge.vlans.insert(v) {
                        grew = true;
                    }
                }
                if frame.proto == PROTO_SOMEIP
                    && edge.services.len() < MAX_SERVICES
                    && edge.services.insert(frame.svc)
                {
                    grew = true;
                }
            }
        }

        grew |= self.enrich(frame, wire, &eth, src);
        if grew {
            self.revision += 1;
        }
    }

    fn node_mut(&mut self, mac: u64, t: f64, grew: &mut bool) -> Option<&mut NodeAcc> {
        let count = self.nodes.len();
        if !self.nodes.contains_key(&mac) {
            if count >= MAX_NODES {
                self.dropped_nodes += 1;
                return None;
            }
            *grew = true;
            self.nodes.insert(
                mac,
                NodeAcc {
                    first_s: t,
                    last_s: t,
                    ..NodeAcc::default()
                },
            );
        }
        self.nodes.get_mut(&mac)
    }

    /// Roles and services that need a look inside the payload.
    fn enrich(&mut self, frame: &GenFrame, wire: &[u8], eth: &EthernetFrame, src: u64) -> bool {
        let Some(node) = self.nodes.get_mut(&src) else {
            return false;
        };
        let mut grew = false;
        match frame.proto {
            PROTO_SOMEIP => {
                let svc = frame.svc;
                match crate::codes::someip_base_ty(frame.msg_type) {
                    SOMEIP_TY_NOTIFICATION | SOMEIP_TY_RESPONSE | SOMEIP_TY_ERROR => {
                        if !node.offers.iter().any(|(s, _)| *s == svc)
                            && node.offers.len() < MAX_SERVICES
                        {
                            // Instance id is not on the wire outside SD.
                            node.offers.insert((svc, u16::MAX));
                            grew = true;
                        }
                    }
                    SOMEIP_TY_REQUEST | SOMEIP_TY_REQUEST_NO_RETURN => {
                        grew |= node.consumes.len() < MAX_SERVICES && node.consumes.insert(svc);
                    }
                    _ => {}
                }
            }
            PROTO_SD => {
                let entries = wire
                    .get(frame.payload_off as usize..)
                    .and_then(|payload| someip::parse(payload).ok())
                    .and_then(|(_, body)| sd::parse(body).ok())
                    .map(|message| message.entries)
                    .unwrap_or_default();
                for entry in entries {
                    match entry.entry_type {
                        sd::ENTRY_OFFER_SERVICE if entry.ttl > 0 => {
                            // A concrete SD instance replaces the "seen on the
                            // wire, instance unknown" placeholder.
                            node.offers.remove(&(entry.service_id, u16::MAX));
                            if node.offers.len() < MAX_SERVICES
                                && node.offers.insert((entry.service_id, entry.instance_id))
                            {
                                grew = true;
                            }
                        }
                        sd::ENTRY_SUBSCRIBE_EVENTGROUP | sd::ENTRY_FIND_SERVICE
                            if entry.service_id != 0xffff =>
                        {
                            grew |= node.consumes.len() < MAX_SERVICES
                                && node.consumes.insert(entry.service_id);
                        }
                        _ => {}
                    }
                }
            }
            PROTO_GPTP if frame.msg_type == GPTP_TY_SYNC || frame.msg_type == GPTP_TY_ANNOUNCE => {
                if !node.gptp_master {
                    node.gptp_master = true;
                    grew = true;
                }
            }
            PROTO_DOIP if !node.doip => {
                node.doip = true;
                grew = true;
            }
            PROTO_LLDP => {
                if let Ok(frame) = lldp::parse(eth.payload) {
                    if frame.system_name.is_some() && node.lldp_name != frame.system_name {
                        node.lldp_name = frame.system_name;
                        grew = true;
                    }
                    let port = frame.port_description.or(frame.port_id);
                    if port.is_some() && node.lldp_port != port {
                        node.lldp_port = port;
                        grew = true;
                    }
                    let bridge = frame
                        .capabilities
                        .is_some_and(|(_, enabled)| enabled & LLDP_CAP_BRIDGE != 0);
                    if bridge && !node.bridge {
                        node.bridge = true;
                        grew = true;
                    }
                }
            }
            _ => {}
        }
        grew
    }

    pub fn snapshot(&self, catalog: Option<&Catalog>) -> TopologySnapshot {
        let service_name = |id: u16| -> Option<String> {
            catalog?
                .services
                .iter()
                .find(|service| service.service_id == id)
                .map(|service| service.name.clone())
        };
        let mut nodes: Vec<TopologyNode> = self
            .nodes
            .iter()
            .map(|(&mac, acc)| {
                let kind = if mac == BROADCAST {
                    "broadcast"
                } else if is_group(mac) {
                    "multicast"
                } else if acc.bridge {
                    "switch"
                } else {
                    "station"
                };
                let scenario_name = acc.ips.iter().find_map(|ip| self.ip_names.get(ip).cloned());
                let (name, name_source) = if let Some(name) = scenario_name {
                    (Some(name), Some("scenario"))
                } else if let Some(name) = acc.lldp_name.clone() {
                    (Some(name), Some("lldp"))
                } else if let Some(name) = well_known_group(mac) {
                    (Some(name.to_string()), Some("well-known"))
                } else {
                    (None, None)
                };
                let mut roles = Vec::new();
                if acc.gptp_master {
                    roles.push("gPTP master");
                }
                if acc.doip {
                    roles.push("DoIP");
                }
                if acc.bridge {
                    roles.push("bridge");
                }
                TopologyNode {
                    id: mac_string(mac),
                    kind,
                    name,
                    name_source,
                    ips: acc.ips.iter().map(|ip| ipv4_string(*ip)).collect(),
                    vlans: acc.vlans.iter().copied().collect(),
                    frames_tx: acc.frames_tx,
                    bytes_tx: acc.bytes_tx,
                    frames_rx: acc.frames_rx,
                    bytes_rx: acc.bytes_rx,
                    first_s: acc.first_s,
                    last_s: acc.last_s,
                    protocols: protocol_list(acc.protocols),
                    offers: acc
                        .offers
                        .iter()
                        .map(|&(id, instance)| ServiceRef {
                            id,
                            instance: (instance != u16::MAX).then_some(instance),
                            name: service_name(id),
                        })
                        .collect(),
                    consumes: acc
                        .consumes
                        .iter()
                        .map(|&id| ServiceRef {
                            id,
                            instance: None,
                            name: service_name(id),
                        })
                        .collect(),
                    roles,
                    lldp_port: acc.lldp_port.clone(),
                }
            })
            .collect();
        nodes.sort_by(|a, b| a.id.cmp(&b.id));
        let mut edges: Vec<TopologyEdge> = self
            .edges
            .iter()
            .map(|(&(from, to), acc)| TopologyEdge {
                from: mac_string(from),
                to: mac_string(to),
                frames: acc.frames,
                bytes: acc.bytes,
                protocols: protocol_list(acc.protocols),
                vlans: acc.vlans.iter().copied().collect(),
                services: acc
                    .services
                    .iter()
                    .map(|&id| ServiceRef {
                        id,
                        instance: None,
                        name: service_name(id),
                    })
                    .collect(),
                first_s: acc.first_s,
                last_s: acc.last_s,
            })
            .collect();
        edges.sort_by(|a, b| (&a.from, &a.to).cmp(&(&b.from, &b.to)));
        TopologySnapshot {
            revision: self.revision,
            frames: self.frames,
            last_s: self.last_s,
            nodes,
            edges,
            dropped_nodes: self.dropped_nodes,
            dropped_edges: self.dropped_edges,
        }
    }
}

fn protocol_list(mask: u32) -> Vec<&'static str> {
    (0..PROTO_CLASS_COUNT as u8)
        .filter(|p| mask & (1 << p) != 0)
        .map(protocol_label)
        .collect()
}

/// I/G bit: the first octet's least significant bit marks a group address.
fn is_group(mac: u64) -> bool {
    (mac >> 40) & 0x01 != 0
}

/// IPv4 multicast (224/4) or the limited broadcast.
fn is_group_ip(ip: u32) -> bool {
    ip >> 28 == 0xe || ip == u32::MAX
}

fn well_known_group(mac: u64) -> Option<&'static str> {
    if mac == BROADCAST {
        return Some("Broadcast");
    }
    match mac >> 24 {
        0x01_00_5e => return Some("IPv4 multicast"),
        0x01_1b_19 => return Some("PTP (L2)"),
        0x91_e0_f0 => return Some("AVTP stream (MAAP)"),
        _ => {}
    }
    if mac >> 32 == 0x33_33 {
        return Some("IPv6 multicast");
    }
    match mac {
        0x01_80_c2_00_00_0e => Some("Link-local (gPTP / LLDP)"),
        0x01_80_c2_00_00_00..=0x01_80_c2_00_00_0f => Some("IEEE 802.1 reserved"),
        _ => None,
    }
}

fn mac_u64(mac: [u8; 6]) -> u64 {
    mac.into_iter().fold(0, |v, b| (v << 8) | u64::from(b))
}

pub(crate) fn mac_string(value: u64) -> String {
    (0..6)
        .rev()
        .map(|n| format!("{:02x}", (value >> (n * 8)) & 0xff))
        .collect::<Vec<_>>()
        .join(":")
}

fn ipv4_string(value: u32) -> String {
    let b = value.to_be_bytes();
    format!("{}.{}.{}.{}", b[0], b[1], b[2], b[3])
}

/// NV-006: the topology accumulated by the current (or last) capture session,
/// or of a whole capture file (CP-048).
pub fn topology_snapshot(
    capture: State<'_, crate::capture::CaptureState>,
    catalog: State<'_, crate::catalog::CatalogState>,
    path: Option<String>,
) -> Result<TopologySnapshot, String> {
    let Some(path) = path else {
        return catalog.with_active(|active| capture.topology_snapshot(active));
    };
    let mut topology = Topology::default();
    crate::analysis::for_each_file_frame(&path, |frame, wire| topology.observe(frame, wire))?;
    catalog.with_active(|active| Ok(topology.snapshot(active)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{classify::classify_frame, endpoints::EndpointTable};
    use radeau_proto::{
        ethernet::ETHERTYPE_IPV4,
        ipv4::{Ipv4Packet, PROTOCOL_UDP},
        udp::UdpDatagram,
    };

    const CAM: [u8; 6] = [0x02, 0, 0, 0, 0, 0x11];
    const FUSION: [u8; 6] = [0x02, 0, 0, 0, 0, 0x22];

    fn udp_frame(
        src: [u8; 6],
        dst: [u8; 6],
        sip: [u8; 4],
        dip: [u8; 4],
        port: u16,
        payload: &[u8],
    ) -> Vec<u8> {
        let mut udp = Vec::new();
        UdpDatagram::build(sip, dip, port, port, payload, &mut udp);
        let mut ip = Vec::new();
        Ipv4Packet::build(sip, dip, PROTOCOL_UDP, 1, 64, 0, &udp, &mut ip);
        let mut wire = Vec::new();
        EthernetFrame::build(dst, src, ETHERTYPE_IPV4, &ip, &mut wire);
        wire
    }

    fn observe(topology: &mut Topology, wire: Vec<u8>, idx: u64) {
        let mut endpoints = EndpointTable::default();
        let frame = classify_frame(&wire, idx, idx as f64 * 0.01, DIR_RX, &mut endpoints);
        topology.observe(&frame, &wire);
    }

    fn someip_notification(service: u16) -> Vec<u8> {
        let mut out = Vec::new();
        someip::build(
            &someip::SomeIpHeader {
                service_id: service,
                method_id: 0x8001,
                length: 8 + 4,
                client_id: 0,
                session_id: 1,
                protocol_version: 1,
                interface_version: 1,
                message_type: someip::MSG_NOTIFICATION,
                return_code: 0,
            },
            &[1, 2, 3, 4],
            &mut out,
        );
        out
    }

    // NV-001 / NV-005: nodes per MAC, a directed edge per pair, services and IPs.
    #[test]
    fn unicast_frames_make_two_nodes_and_one_directed_edge() {
        let mut t = Topology::default();
        let wire = udp_frame(
            CAM,
            FUSION,
            [10, 0, 0, 11],
            [10, 0, 0, 20],
            30490,
            &someip_notification(0x1101),
        );
        observe(&mut t, wire.clone(), 0);
        observe(&mut t, wire, 1);
        let snap = t.snapshot(None);
        assert_eq!(snap.nodes.len(), 2);
        assert_eq!(snap.edges.len(), 1);
        let edge = &snap.edges[0];
        assert_eq!(edge.from, "02:00:00:00:00:11");
        assert_eq!(edge.to, "02:00:00:00:00:22");
        assert_eq!(edge.frames, 2);
        assert_eq!(edge.protocols, vec!["SOME/IP"]);
        assert_eq!(edge.services[0].id, 0x1101);
        let cam = snap
            .nodes
            .iter()
            .find(|n| n.id == "02:00:00:00:00:11")
            .unwrap();
        assert_eq!(cam.ips, vec!["10.0.0.11"]);
        assert_eq!(cam.offers[0].id, 0x1101);
        assert_eq!(cam.offers[0].instance, None);
        assert_eq!(cam.frames_tx, 2);
        let fusion = snap
            .nodes
            .iter()
            .find(|n| n.id == "02:00:00:00:00:22")
            .unwrap();
        assert_eq!(
            fusion.ips,
            vec!["10.0.0.20"],
            "a silent receiver learns its IP from the header"
        );
        assert_eq!(fusion.frames_rx, 2);
        assert_eq!(fusion.kind, "station");
    }

    // NV-005: group destinations.
    #[test]
    fn group_destinations_become_named_group_nodes() {
        let mut t = Topology::default();
        let mcast = [0x01, 0x00, 0x5e, 0x74, 0xe0, 0xf5];
        observe(
            &mut t,
            udp_frame(
                CAM,
                mcast,
                [10, 0, 0, 11],
                [224, 244, 224, 245],
                30490,
                &[0; 8],
            ),
            0,
        );
        observe(
            &mut t,
            udp_frame(
                CAM,
                [0xff; 6],
                [10, 0, 0, 11],
                [255, 255, 255, 255],
                68,
                &[0; 8],
            ),
            1,
        );
        let snap = t.snapshot(None);
        let kinds: Vec<_> = snap.nodes.iter().map(|n| (n.id.as_str(), n.kind)).collect();
        assert!(kinds.contains(&("01:00:5e:74:e0:f5", "multicast")));
        assert!(kinds.contains(&("ff:ff:ff:ff:ff:ff", "broadcast")));
        let group = snap.nodes.iter().find(|n| n.kind == "multicast").unwrap();
        assert_eq!(
            group.ips,
            vec!["224.244.224.245"],
            "a group node shows the group address it carries"
        );
        assert_eq!(group.name.as_deref(), Some("IPv4 multicast"));
        assert_eq!(group.name_source, Some("well-known"));
    }

    // NV-006: names from the scenario and the catalog.
    #[test]
    fn scenario_names_and_catalog_service_names_enrich_the_snapshot() {
        let mut t = Topology::default();
        t.set_ip_name(u32::from_be_bytes([10, 0, 0, 11]), "camera".into());
        observe(
            &mut t,
            udp_frame(
                CAM,
                FUSION,
                [10, 0, 0, 11],
                [10, 0, 0, 20],
                30490,
                &someip_notification(0x1101),
            ),
            0,
        );
        let catalog = Catalog {
            databases: Vec::new(),
            services: vec![radeau_catalog::Service {
                service_id: 0x1101,
                name: "FrontCamera".into(),
                instance_id: 1,
                major_version: 1,
                minor_version: 0,
                events: Vec::new(),
                methods: Vec::new(),
                eventgroups: Vec::new(),
            }],
        };
        let snap = t.snapshot(Some(&catalog));
        let cam = snap
            .nodes
            .iter()
            .find(|n| n.id == "02:00:00:00:00:11")
            .unwrap();
        assert_eq!(cam.name.as_deref(), Some("camera"));
        assert_eq!(cam.name_source, Some("scenario"));
        assert_eq!(cam.offers[0].name.as_deref(), Some("FrontCamera"));
        assert_eq!(
            snap.edges[0].services[0].name.as_deref(),
            Some("FrontCamera")
        );
    }

    // NV-006: the revision tracks structure only.
    #[test]
    fn revision_moves_on_structure_not_on_counters() {
        let mut t = Topology::default();
        let wire = udp_frame(CAM, FUSION, [10, 0, 0, 11], [10, 0, 0, 20], 4000, &[0; 8]);
        observe(&mut t, wire.clone(), 0);
        let r1 = t.snapshot(None).revision;
        observe(&mut t, wire, 1);
        let snap = t.snapshot(None);
        assert_eq!(snap.revision, r1);
        assert_eq!(snap.frames, 2);
        observe(
            &mut t,
            udp_frame(FUSION, CAM, [10, 0, 0, 20], [10, 0, 0, 11], 4000, &[0; 8]),
            2,
        );
        assert!(
            t.snapshot(None).revision > r1,
            "the reverse edge is new structure"
        );
    }

    // NV-005: bounded.
    #[test]
    fn caps_count_what_they_drop() {
        let mut t = Topology::default();
        for n in 0..(MAX_NODES as u32 + 10) {
            let b = n.to_be_bytes();
            let src = [0x02, 0, b[0], b[1], b[2], b[3]];
            observe(
                &mut t,
                udp_frame(
                    src,
                    src,
                    [10, 1, b[2], b[3]],
                    [10, 1, b[2], b[3]],
                    4000,
                    &[0; 8],
                ),
                u64::from(n),
            );
        }
        let snap = t.snapshot(None);
        assert_eq!(snap.nodes.len(), MAX_NODES);
        assert_eq!(snap.dropped_nodes, 10);
    }

    #[test]
    fn clear_empties_but_keeps_revision_monotonic() {
        let mut t = Topology::default();
        observe(
            &mut t,
            udp_frame(CAM, FUSION, [10, 0, 0, 11], [10, 0, 0, 20], 4000, &[0; 8]),
            0,
        );
        let before = t.snapshot(None).revision;
        t.clear();
        let snap = t.snapshot(None);
        assert!(snap.nodes.is_empty() && snap.edges.is_empty());
        assert!(snap.revision > before);
    }

    /// NV-001 / NV-005: the checked-in simulator recording yields every
    /// simulated ECU as a station with its IP and offered service, and the
    /// gPTP grandmaster.
    #[test]
    fn netsim_recording_yields_every_ecu_and_the_grandmaster() {
        let bytes = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../fixtures/pcap/sensor-fusion-5s.pcap"
        ))
        .expect("fixture present");
        let mut reader = radeau_pcap::PcapReader::new();
        let mut endpoints = EndpointTable::default();
        let mut t = Topology::default();
        let mut idx = 0u64;
        let mut drain = |reader: &mut radeau_pcap::PcapReader, t: &mut Topology| {
            while let Ok(Some(record)) = reader.next_record() {
                let frame = classify_frame(&record.wire, idx, 0.0, DIR_RX, &mut endpoints);
                t.observe(&frame, &record.wire);
                idx += 1;
            }
        };
        for chunk in bytes.chunks(64 * 1024) {
            reader.push(chunk);
            drain(&mut reader, &mut t);
        }
        reader.finish();
        drain(&mut reader, &mut t);
        let snap = t.snapshot(None);
        let station = |ip: &str| {
            snap.nodes
                .iter()
                .find(|n| n.kind == "station" && n.ips.iter().any(|a| a == ip))
                .unwrap_or_else(|| panic!("no station with {ip}"))
        };
        for (ip, service) in [
            ("10.42.0.11", 0x1101),
            ("10.42.0.12", 0x1102),
            ("10.42.0.13", 0x1103),
            ("10.42.0.14", 0x1104),
            ("10.42.0.20", 0x1201),
        ] {
            let node = station(ip);
            assert!(
                node.offers.iter().any(|o| o.id == service),
                "{ip} offers 0x{service:04X}"
            );
            let from = &node.id;
            assert!(snap.edges.iter().any(|e| &e.from == from), "{ip} sends");
        }
        assert!(station("10.42.0.20").roles.contains(&"gPTP master"));
        assert_eq!(snap.dropped_nodes, 0);
        assert_eq!(snap.dropped_edges, 0);
    }

    #[test]
    fn well_known_groups() {
        assert_eq!(
            well_known_group(0x01_80_c2_00_00_0e),
            Some("Link-local (gPTP / LLDP)")
        );
        assert_eq!(
            well_known_group(0x33_33_00_00_00_01),
            Some("IPv6 multicast")
        );
        assert_eq!(well_known_group(0x02_00_00_00_00_01), None);
        assert!(is_group(0x01_00_5e_00_00_01));
        assert!(!is_group(0x02_00_00_00_00_01));
    }
}
