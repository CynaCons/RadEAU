//! Rest-bus configuration (RB-001, RB-002): a versioned JSON document of
//! sender nodes and the messages they send. Parsing is strict (unknown fields
//! are errors) and validation reports every problem with its JSON path, so a
//! hand-edited file fails loudly and precisely instead of sending garbage.

use std::collections::HashSet;
use std::fmt;
use std::net::Ipv4Addr;

use serde::de::{self, Deserializer, Visitor};
use serde::{Deserialize, Serialize};

use crate::signals::{is_e2e_signal, SignalConfig};

/// Current config document version.
pub const CONFIG_VERSION: u32 = 1;
/// Lower bound for a cyclic message period.
pub const MIN_CYCLE_MS: f64 = 0.1;
/// Upper bound on configured messages; keeps one runner's heap and stats bounded.
pub const MAX_MESSAGES: usize = 10_000;
/// Largest Ethernet frame the builder emits (no FCS; 1500 MTU + 802.1Q tag + header).
pub const MAX_FRAME_LEN: usize = 1518;

/// A number written either as a JSON number or as a `"0x…"`/decimal string.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct Num(pub u64);

impl<'de> Deserialize<'de> for Num {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct NumVisitor;
        impl Visitor<'_> for NumVisitor {
            type Value = Num;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a non-negative integer or a \"0x…\" string")
            }
            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Num, E> {
                Ok(Num(v))
            }
            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Num, E> {
                u64::try_from(v)
                    .map(Num)
                    .map_err(|_| E::custom("must not be negative"))
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Num, E> {
                parse_num(v).map(Num).map_err(E::custom)
            }
        }
        deserializer.deserialize_any(NumVisitor)
    }
}

fn parse_num(text: &str) -> Result<u64, String> {
    let t = text.trim().replace('_', "");
    let parsed = if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16)
    } else {
        t.parse()
    };
    parsed.map_err(|_| format!("'{text}' is not a number"))
}

/// Hex payload bytes: `"01 02 0a"`, `"01020A"`, `"0x0102"`; whitespace, `:` and `-` ignored.
pub fn parse_hex(text: &str) -> Result<Vec<u8>, String> {
    let t = text.trim();
    let t = t
        .strip_prefix("0x")
        .or_else(|| t.strip_prefix("0X"))
        .unwrap_or(t);
    let digits: Vec<u8> = t
        .bytes()
        .filter(|b| !b.is_ascii_whitespace() && *b != b':' && *b != b'-' && *b != b'_')
        .collect();
    if !digits.len().is_multiple_of(2) {
        return Err("hex payload has an odd number of digits".into());
    }
    digits
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            let s =
                std::str::from_utf8(pair).map_err(|_| "hex payload is not ASCII".to_string())?;
            u8::from_str_radix(s, 16).map_err(|_| format!("'{s}' is not a hex byte"))
        })
        .collect()
}

pub fn parse_mac(text: &str) -> Result<[u8; 6], String> {
    let bytes = parse_hex(text).map_err(|_| format!("'{text}' is not a MAC address"))?;
    bytes
        .try_into()
        .map_err(|_| format!("'{text}' is not a 6-byte MAC address"))
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RestbusConfig {
    pub version: u32,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub nodes: Vec<NodeConfig>,
    pub messages: Vec<MessageConfig>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NodeConfig {
    pub name: String,
    pub mac: String,
    #[serde(default)]
    pub ip: Option<String>,
    #[serde(default)]
    pub vlan: Option<VlanConfig>,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VlanConfig {
    pub id: u16,
    #[serde(default)]
    pub pcp: u8,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Destination {
    #[serde(default)]
    pub mac: Option<String>,
    #[serde(default)]
    pub ip: Option<String>,
    #[serde(default)]
    pub port: Option<u16>,
}

fn default_true() -> bool {
    true
}

// `deny_unknown_fields` does not combine with `flatten`; [`parse`] checks message keys instead.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageConfig {
    pub name: String,
    pub node: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Period in ms; 0 means not cyclic (sent on demand only).
    pub cycle_ms: f64,
    #[serde(default)]
    pub offset_ms: f64,
    #[serde(default)]
    pub dst: Destination,
    #[serde(default)]
    pub src_port: Option<u16>,
    /// Alive counters patched into the application payload before every send.
    #[serde(default)]
    pub counters: Vec<CounterConfig>,
    /// SecOC protection of the application payload (udp / someipEvent).
    #[serde(default)]
    pub secoc: Option<SecocConfig>,
    /// Named signals encoded into the payload (RB-018); empty = raw hex payload.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub signals: Vec<SignalConfig>,
    /// Payload length in bytes when the signals span more than `payload` (zero-filled).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload_length: Option<usize>,
    /// E2E protection stamped per send (RB-019).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub e2e: Option<E2eConfig>,
    #[serde(flatten)]
    pub kind: MessageKind,
}

/// Where a UdpNm header byte sits (RB-021).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum NmPosition {
    Byte0,
    Byte1,
    Off,
}

impl NmPosition {
    pub fn index(self) -> Option<usize> {
        match self {
            Self::Byte0 => Some(0),
            Self::Byte1 => Some(1),
            Self::Off => None,
        }
    }
}

/// UdpNm byte layout: node id and CBV positions (AUTOSAR UdpNmPduNidPosition /
/// UdpNmPduCbvPosition; defaults node id at byte 0, CBV at byte 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NmLayout {
    pub nid: Option<usize>,
    pub cbv: Option<usize>,
}

impl NmLayout {
    pub fn new(nid: Option<NmPosition>, cbv: Option<NmPosition>) -> Self {
        Self {
            nid: nid.unwrap_or(NmPosition::Byte0).index(),
            cbv: cbv.unwrap_or(NmPosition::Byte1).index(),
        }
    }

    /// Bytes before the user data.
    pub fn header_len(self) -> usize {
        self.nid
            .map_or(0, |i| i + 1)
            .max(self.cbv.map_or(0, |i| i + 1))
    }
}

/// Partial-network info in a UdpNm PDU: `length` bytes at `offset` (from the
/// PDU start), one bit per PNC (RB-021).
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PncConfig {
    pub offset: usize,
    pub length: usize,
    /// Optional names by PNC number (byte index × 8 + bit); default `PNC_<n>`.
    #[serde(
        default,
        deserialize_with = "crate::signals::int_key_map",
        skip_serializing_if = "std::collections::BTreeMap::is_empty"
    )]
    pub names: std::collections::BTreeMap<u64, String>,
}

/// E2E protection of a message or container PDU (RB-019). Profile 6 is stamped;
/// the header sits `headerOffset` bytes into the payload.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct E2eConfig {
    pub profile: String,
    pub data_id: Num,
    #[serde(default)]
    pub header_offset: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub counter_start: Option<Num>,
}

pub fn e2e_profile_supported(profile: &str) -> bool {
    matches!(
        profile.to_ascii_uppercase().as_str(),
        "P06" | "PROFILE_06" | "6"
    )
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum MessageKind {
    /// Raw Ethernet II frame: EtherType + payload, no IP.
    #[serde(rename_all = "camelCase")]
    Raw {
        ether_type: Num,
        #[serde(default)]
        payload: String,
    },
    /// UDP datagram carrying an opaque payload (a plain PDU).
    #[serde(rename_all = "camelCase")]
    Udp {
        #[serde(default)]
        payload: String,
    },
    /// SOME/IP notification (event) with an incrementing session id.
    #[serde(rename_all = "camelCase")]
    SomeipEvent {
        service_id: Num,
        event_id: Num,
        #[serde(default)]
        client_id: Option<Num>,
        #[serde(default)]
        interface_version: Option<Num>,
        #[serde(default)]
        payload: String,
    },
    /// SOME/IP-SD OfferService entries with IPv4 endpoint options.
    #[serde(rename_all = "camelCase")]
    SomeipSdOffer { services: Vec<SdServiceConfig> },
    /// AUTOSAR UdpNm PDU: source node id, control bit vector, user data.
    #[serde(rename_all = "camelCase")]
    UdpNm {
        #[serde(default)]
        node_id: Option<Num>,
        #[serde(default)]
        control_bit_vector: Option<Num>,
        #[serde(default)]
        user_data: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        nid_position: Option<NmPosition>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cbv_position: Option<NmPosition>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pnc: Option<PncConfig>,
    },
    /// SoAd PDU container: one or more PDUs each behind a 4-byte id + 4-byte length header.
    #[serde(rename_all = "camelCase")]
    PduContainer { pdus: Vec<PduConfig> },
}

impl MessageKind {
    pub fn type_name(&self) -> &'static str {
        match self {
            Self::Raw { .. } => "raw",
            Self::Udp { .. } => "udp",
            Self::SomeipEvent { .. } => "someipEvent",
            Self::SomeipSdOffer { .. } => "someipSdOffer",
            Self::UdpNm { .. } => "udpNm",
            Self::PduContainer { .. } => "pduContainer",
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SdServiceConfig {
    pub service_id: Num,
    pub instance_id: Num,
    #[serde(default)]
    pub major_version: Option<Num>,
    #[serde(default)]
    pub minor_version: Option<Num>,
    /// TTL in seconds (24-bit).
    #[serde(default)]
    pub ttl: Option<Num>,
    /// Endpoint port announced in the IPv4 endpoint option.
    pub port: u16,
    #[serde(default)]
    pub tcp: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PduConfig {
    pub id: Num,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub payload: String,
    #[serde(default)]
    pub counters: Vec<CounterConfig>,
    #[serde(default)]
    pub secoc: Option<SecocConfig>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub signals: Vec<SignalConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload_length: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub e2e: Option<E2eConfig>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CounterConfig {
    /// Byte offset within the (authentic) payload.
    pub offset: usize,
    /// 4, 8, 16 or 32 (big-endian for 16/32; 4 = low nibble unless `highNibble`).
    pub bits: u8,
    #[serde(default)]
    pub high_nibble: bool,
    #[serde(default)]
    pub start: Option<Num>,
    #[serde(default)]
    pub step: Option<Num>,
    /// Wrap after this value (inclusive); defaults to the field maximum.
    #[serde(default)]
    pub max: Option<Num>,
}

/// AUTOSAR SecOC (RB-006): Secured PDU = authentic PDU | truncated freshness | truncated MAC,
/// MAC = AES-128-CMAC(key, dataId(2 BE) | authentic PDU | full freshness(8 BE)).
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SecocConfig {
    pub data_id: Num,
    #[serde(default)]
    pub freshness_bits: Option<u8>,
    #[serde(default)]
    pub mac_bits: Option<u16>,
    /// 16-byte AES-128 key, hex.
    pub key: String,
    #[serde(default)]
    pub freshness_start: Option<Num>,
}

pub const SECOC_DEFAULT_FRESHNESS_BITS: u8 = 8;
pub const SECOC_DEFAULT_MAC_BITS: u16 = 24;

/// One validation problem: JSON-ish path + message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Problem {
    pub path: String,
    pub message: String,
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.path, self.message)
    }
}

const COMMON_MESSAGE_KEYS: &[&str] = &[
    "name",
    "node",
    "enabled",
    "cycleMs",
    "offsetMs",
    "dst",
    "srcPort",
    "counters",
    "secoc",
    "signals",
    "payloadLength",
    "e2e",
    "type",
];

fn kind_keys(kind: &str) -> Option<&'static [&'static str]> {
    Some(match kind {
        "raw" => &["etherType", "payload"],
        "udp" => &["payload"],
        "someipEvent" => &[
            "serviceId",
            "eventId",
            "clientId",
            "interfaceVersion",
            "payload",
        ],
        "someipSdOffer" => &["services"],
        "udpNm" => &[
            "nodeId",
            "controlBitVector",
            "userData",
            "nidPosition",
            "cbvPosition",
            "pnc",
        ],
        "pduContainer" => &["pdus"],
        _ => return None,
    })
}

/// Parse a JSON config text (RB-001). Syntax errors carry line/column; unknown
/// message keys (typos) are reported with their path.
pub fn parse(text: &str) -> Result<RestbusConfig, Vec<Problem>> {
    let syntax = |error: serde_json::Error| {
        vec![Problem {
            path: format!("line {} column {}", error.line(), error.column()),
            message: error.to_string(),
        }]
    };
    let value: serde_json::Value = serde_json::from_str(text).map_err(syntax)?;
    let mut problems = Vec::new();
    if let Some(messages) = value.get("messages").and_then(serde_json::Value::as_array) {
        for (i, m) in messages.iter().enumerate() {
            let Some(object) = m.as_object() else {
                continue;
            };
            let kind = object
                .get("type")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let Some(specific) = kind_keys(kind) else {
                problems.push(Problem {
                    path: format!("messages[{i}].type"),
                    message: format!(
                        "unknown type '{kind}' (raw, udp, someipEvent, someipSdOffer, udpNm, pduContainer)"
                    ),
                });
                continue;
            };
            for key in object.keys() {
                if !COMMON_MESSAGE_KEYS.contains(&key.as_str()) && !specific.contains(&key.as_str())
                {
                    problems.push(Problem {
                        path: format!("messages[{i}].{key}"),
                        message: format!("unknown field `{key}` for type '{kind}'"),
                    });
                }
            }
        }
    }
    if !problems.is_empty() {
        return Err(problems);
    }
    serde_json::from_value(value).map_err(|error| {
        vec![Problem {
            path: "config".into(),
            message: error.to_string(),
        }]
    })
}

pub(crate) fn parse_ip(text: &str) -> Result<[u8; 4], String> {
    text.trim()
        .parse::<Ipv4Addr>()
        .map(|ip| ip.octets())
        .map_err(|_| format!("'{text}' is not an IPv4 address"))
}

/// Field-level validation (RB-002). Returns every problem, not just the first.
pub fn validate(config: &RestbusConfig) -> Vec<Problem> {
    let mut problems = Vec::new();
    let mut push = |path: String, message: String| problems.push(Problem { path, message });
    if config.version != CONFIG_VERSION {
        push(
            "version".into(),
            format!(
                "unsupported version {} (expected {CONFIG_VERSION})",
                config.version
            ),
        );
    }
    if config.messages.is_empty() {
        push("messages".into(), "at least one message is required".into());
    }
    if config.messages.len() > MAX_MESSAGES {
        push(
            "messages".into(),
            format!(
                "{} messages exceed the limit of {MAX_MESSAGES}",
                config.messages.len()
            ),
        );
    }
    let mut node_names = HashSet::new();
    for (i, node) in config.nodes.iter().enumerate() {
        let p = format!("nodes[{i}]");
        if node.name.trim().is_empty() {
            push(format!("{p}.name"), "must not be empty".into());
        } else if !node_names.insert(node.name.as_str()) {
            push(
                format!("{p}.name"),
                format!("duplicate node '{}'", node.name),
            );
        }
        if let Err(e) = parse_mac(&node.mac) {
            push(format!("{p}.mac"), e);
        }
        if let Some(ip) = &node.ip {
            if let Err(e) = parse_ip(ip) {
                push(format!("{p}.ip"), e);
            }
        }
        if let Some(vlan) = node.vlan {
            if vlan.id == 0 || vlan.id >= 4095 {
                push(format!("{p}.vlan.id"), "must be 1..=4094".into());
            }
            if vlan.pcp > 7 {
                push(format!("{p}.vlan.pcp"), "must be 0..=7".into());
            }
        }
    }
    let mut message_names = HashSet::new();
    for (i, m) in config.messages.iter().enumerate() {
        let p = format!("messages[{i}]");
        if m.name.trim().is_empty() {
            push(format!("{p}.name"), "must not be empty".into());
        } else if !message_names.insert(m.name.as_str()) {
            push(
                format!("{p}.name"),
                format!("duplicate message '{}'", m.name),
            );
        }
        let node = config.nodes.iter().find(|n| n.name == m.node);
        if node.is_none() {
            push(format!("{p}.node"), format!("unknown node '{}'", m.node));
        }
        if !m.cycle_ms.is_finite()
            || m.cycle_ms < 0.0
            || (m.cycle_ms > 0.0 && m.cycle_ms < MIN_CYCLE_MS)
        {
            push(
                format!("{p}.cycleMs"),
                format!("must be 0 (on demand) or >= {MIN_CYCLE_MS}"),
            );
        }
        if !m.offset_ms.is_finite() || m.offset_ms < 0.0 {
            push(format!("{p}.offsetMs"), "must be >= 0".into());
        }
        if let Some(mac) = &m.dst.mac {
            if let Err(e) = parse_mac(mac) {
                push(format!("{p}.dst.mac"), e);
            }
        }
        let is_ip = !matches!(m.kind, MessageKind::Raw { .. });
        if is_ip {
            match &m.dst.ip {
                None => push(format!("{p}.dst.ip"), "required for IP messages".into()),
                Some(ip) => match parse_ip(ip) {
                    Err(e) => push(format!("{p}.dst.ip"), e),
                    Ok(octets) => {
                        let multicast = (224..=239).contains(&octets[0]);
                        let broadcast = octets == [255; 4];
                        if !multicast && !broadcast && m.dst.mac.is_none() {
                            push(
                                format!("{p}.dst.mac"),
                                "required for a unicast destination IP (no ARP is performed)"
                                    .into(),
                            );
                        }
                    }
                },
            }
            if m.dst.port.is_none() {
                push(format!("{p}.dst.port"), "required for IP messages".into());
            }
            if let Some(n) = node {
                if n.ip.is_none() {
                    push(format!("{p}.node"), format!("node '{}' has no ip", n.name));
                }
            }
        } else if m.dst.mac.is_none() {
            push(
                format!("{p}.dst.mac"),
                "required for raw Ethernet messages".into(),
            );
        }
        let payload_len = match &m.kind {
            MessageKind::Raw {
                ether_type,
                payload,
            } => {
                if ether_type.0 < 0x0600 || ether_type.0 > 0xFFFF {
                    push(format!("{p}.etherType"), "must be 0x0600..=0xFFFF".into());
                }
                check_hex(&mut push, format!("{p}.payload"), payload)
            }
            MessageKind::Udp { payload } => check_hex(&mut push, format!("{p}.payload"), payload),
            MessageKind::SomeipEvent {
                service_id,
                event_id,
                client_id,
                interface_version,
                payload,
            } => {
                check_width(&mut push, format!("{p}.serviceId"), *service_id, 16);
                check_width(&mut push, format!("{p}.eventId"), *event_id, 16);
                if let Some(c) = client_id {
                    check_width(&mut push, format!("{p}.clientId"), *c, 16);
                }
                if let Some(v) = interface_version {
                    check_width(&mut push, format!("{p}.interfaceVersion"), *v, 8);
                }
                check_hex(&mut push, format!("{p}.payload"), payload)
            }
            MessageKind::UdpNm {
                node_id,
                control_bit_vector,
                user_data,
                nid_position,
                cbv_position,
                pnc,
            } => {
                let layout = NmLayout::new(*nid_position, *cbv_position);
                if layout.nid.is_some() && layout.nid == layout.cbv {
                    push(
                        format!("{p}.cbvPosition"),
                        "node id and CBV cannot share a byte".into(),
                    );
                }
                match (node_id, layout.nid) {
                    (Some(n), _) => check_width(&mut push, format!("{p}.nodeId"), *n, 8),
                    (None, Some(_)) => push(
                        format!("{p}.nodeId"),
                        "required unless nidPosition is \"off\"".into(),
                    ),
                    (None, None) => {}
                }
                if let Some(c) = control_bit_vector {
                    check_width(&mut push, format!("{p}.controlBitVector"), *c, 8);
                }
                if !m.signals.is_empty() {
                    push(
                        format!("{p}.signals"),
                        "UdpNm signals (NodeId, ControlBitVector, PNC_<n>) come from the layout"
                            .into(),
                    );
                }
                let len = check_hex(&mut push, format!("{p}.userData"), user_data)
                    .map(|n| n + layout.header_len());
                if let (Some(pnc), Some(len)) = (pnc, len) {
                    if pnc.offset < layout.header_len() || pnc.offset + pnc.length > len {
                        push(
                            format!("{p}.pnc"),
                            format!(
                                "PNC bytes {}..{} must lie in the user data (bytes {}..{len})",
                                pnc.offset,
                                pnc.offset + pnc.length,
                                layout.header_len()
                            ),
                        );
                    }
                }
                // Counters on UdpNm are relative to the user data.
                len.map(|n| n - layout.header_len())
            }
            MessageKind::SomeipSdOffer { services } => {
                if services.is_empty() {
                    push(
                        format!("{p}.services"),
                        "at least one service is required".into(),
                    );
                }
                for (j, s) in services.iter().enumerate() {
                    let sp = format!("{p}.services[{j}]");
                    check_width(&mut push, format!("{sp}.serviceId"), s.service_id, 16);
                    check_width(&mut push, format!("{sp}.instanceId"), s.instance_id, 16);
                    if let Some(v) = s.major_version {
                        check_width(&mut push, format!("{sp}.majorVersion"), v, 8);
                    }
                    if let Some(v) = s.minor_version {
                        check_width(&mut push, format!("{sp}.minorVersion"), v, 32);
                    }
                    if let Some(v) = s.ttl {
                        check_width(&mut push, format!("{sp}.ttl"), v, 24);
                    }
                }
                None
            }
            MessageKind::PduContainer { pdus } => {
                if pdus.is_empty() {
                    push(format!("{p}.pdus"), "at least one PDU is required".into());
                }
                let mut total = 0usize;
                for (j, pdu) in pdus.iter().enumerate() {
                    let pp = format!("{p}.pdus[{j}]");
                    check_width(&mut push, format!("{pp}.id"), pdu.id, 32);
                    if let Some(n) = check_hex(&mut push, format!("{pp}.payload"), &pdu.payload) {
                        let n = n.max(pdu.payload_length.unwrap_or(0));
                        check_signals(&mut push, &pp, &pdu.signals, pdu.e2e.as_ref(), n);
                        check_counters(&mut push, &pp, &pdu.counters, n);
                        if let Some(s) = &pdu.secoc {
                            check_secoc(&mut push, &format!("{pp}.secoc"), s);
                        }
                        total += 8 + n + pdu.secoc.as_ref().map_or(0, secoc_overhead);
                    }
                }
                if m.secoc.is_some() {
                    push(
                        format!("{p}.secoc"),
                        "put secoc on each PDU of a container, not on the container".into(),
                    );
                }
                if !m.signals.is_empty() || m.e2e.is_some() || m.payload_length.is_some() {
                    push(
                        p.clone(),
                        "put signals, payloadLength and e2e on each PDU of a container".into(),
                    );
                }
                if !m.counters.is_empty() {
                    push(
                        format!("{p}.counters"),
                        "put counters on each PDU of a container, not on the container".into(),
                    );
                }
                check_size(&mut push, &p, m, total);
                None
            }
        };
        let bindable = matches!(
            m.kind,
            MessageKind::Udp { .. } | MessageKind::SomeipEvent { .. }
        );
        if !bindable
            && !matches!(
                m.kind,
                MessageKind::PduContainer { .. } | MessageKind::UdpNm { .. }
            )
            && (!m.signals.is_empty() || m.e2e.is_some() || m.payload_length.is_some())
        {
            push(
                p.clone(),
                "signals, payloadLength and e2e apply to udp, someipEvent and container PDUs"
                    .into(),
            );
        }
        let payload_len = if bindable {
            payload_len.map(|n| n.max(m.payload_length.unwrap_or(0)))
        } else {
            payload_len
        };
        if let (true, Some(n)) = (bindable, payload_len) {
            check_signals(&mut push, &p, &m.signals, m.e2e.as_ref(), n);
        }
        if let Some(n) = payload_len {
            check_counters(&mut push, &p, &m.counters, n);
            if let Some(s) = &m.secoc {
                if matches!(m.kind, MessageKind::Raw { .. } | MessageKind::UdpNm { .. }) {
                    push(
                        format!("{p}.secoc"),
                        "supported on udp, someipEvent and container PDUs".into(),
                    );
                }
                check_secoc(&mut push, &format!("{p}.secoc"), s);
            }
            let header = match m.kind {
                MessageKind::SomeipEvent { .. } => 16,
                _ => 0,
            };
            check_size(
                &mut push,
                &p,
                m,
                header + n + m.secoc.as_ref().map_or(0, secoc_overhead),
            );
        }
    }
    problems
}

fn check_signals(
    push: &mut impl FnMut(String, String),
    p: &str,
    signals: &[SignalConfig],
    e2e: Option<&E2eConfig>,
    payload_len: usize,
) {
    let mut names = HashSet::new();
    for (k, s) in signals.iter().enumerate() {
        let sp = format!("{p}.signals[{k}]");
        if !names.insert(s.name.as_str()) {
            push(
                format!("{sp}.name"),
                format!("duplicate signal '{}'", s.name),
            );
        }
        for (field, message) in s.problems(payload_len) {
            push(format!("{sp}.{field}"), message);
        }
        if let Some(e) = e2e {
            let hdr = e.header_offset..e.header_offset + crate::e2e::P06_HEADER_LEN;
            let span = s.byte_offset..s.byte_offset + s.byte_len;
            if !is_e2e_signal(&s.name) && span.start < hdr.end && hdr.start < span.end {
                push(
                    format!("{sp}.byteOffset"),
                    format!("overlaps the E2E header (bytes {}..{})", hdr.start, hdr.end),
                );
            }
        }
    }
    if let Some(e) = e2e {
        let ep = format!("{p}.e2e");
        if e2e_profile_supported(&e.profile) {
            check_width(push, format!("{ep}.dataId"), e.data_id, 16);
            if e.header_offset + crate::e2e::P06_HEADER_LEN > payload_len {
                push(
                    format!("{ep}.headerOffset"),
                    format!(
                        "the 5-byte Profile 6 header at byte {} overruns the {payload_len}-byte payload",
                        e.header_offset
                    ),
                );
            }
            if let Some(c) = e.counter_start {
                check_width(push, format!("{ep}.counterStart"), c, 8);
            }
        } else {
            push(
                format!("{ep}.profile"),
                format!("E2E profile '{}' is not stamped yet (P06 is)", e.profile),
            );
        }
    }
}

pub(crate) fn secoc_overhead(s: &SecocConfig) -> usize {
    usize::from(s.freshness_bits.unwrap_or(SECOC_DEFAULT_FRESHNESS_BITS)).div_ceil(8)
        + usize::from(s.mac_bits.unwrap_or(SECOC_DEFAULT_MAC_BITS)).div_ceil(8)
}

fn check_size(push: &mut impl FnMut(String, String), p: &str, m: &MessageConfig, app_len: usize) {
    let l3 = if matches!(m.kind, MessageKind::Raw { .. }) {
        0
    } else {
        28
    };
    // 18 = Ethernet header + an optional 802.1Q tag.
    if 18 + l3 + app_len > MAX_FRAME_LEN {
        push(
            p.to_string(),
            format!(
                "frame would be {} bytes, over the {MAX_FRAME_LEN}-byte limit",
                18 + l3 + app_len
            ),
        );
    }
}

fn check_hex(push: &mut impl FnMut(String, String), path: String, text: &str) -> Option<usize> {
    match parse_hex(text) {
        Ok(bytes) => Some(bytes.len()),
        Err(e) => {
            push(path, e);
            None
        }
    }
}

fn check_width(push: &mut impl FnMut(String, String), path: String, value: Num, bits: u32) {
    if bits < 64 && value.0 >> bits != 0 {
        push(path, format!("{} does not fit in {bits} bits", value.0));
    }
}

fn check_counters(
    push: &mut impl FnMut(String, String),
    p: &str,
    counters: &[CounterConfig],
    payload_len: usize,
) {
    for (k, c) in counters.iter().enumerate() {
        let cp = format!("{p}.counters[{k}]");
        if ![4, 8, 16, 32].contains(&c.bits) {
            push(format!("{cp}.bits"), "must be 4, 8, 16 or 32".into());
            continue;
        }
        let width = usize::from(c.bits).div_ceil(8);
        if c.offset + width > payload_len {
            push(
                format!("{cp}.offset"),
                format!(
                    "counter at byte {} overruns the {payload_len}-byte payload",
                    c.offset
                ),
            );
        }
        let field_max = if c.bits == 32 {
            u64::from(u32::MAX)
        } else {
            (1u64 << c.bits) - 1
        };
        if let Some(max) = c.max {
            if max.0 > field_max {
                push(
                    format!("{cp}.max"),
                    format!("exceeds the {}-bit field", c.bits),
                );
            }
        }
        if let Some(step) = c.step {
            if step.0 == 0 || step.0 > field_max {
                push(format!("{cp}.step"), format!("must be 1..={field_max}"));
            }
        }
        if let Some(start) = c.start {
            if start.0 > c.max.map_or(field_max, |m| m.0) {
                push(format!("{cp}.start"), "exceeds max".into());
            }
        }
    }
}

fn check_secoc(push: &mut impl FnMut(String, String), p: &str, s: &SecocConfig) {
    check_width(push, format!("{p}.dataId"), s.data_id, 16);
    let fv = s.freshness_bits.unwrap_or(SECOC_DEFAULT_FRESHNESS_BITS);
    if fv > 64 {
        push(format!("{p}.freshnessBits"), "must be 0..=64".into());
    }
    let mac = s.mac_bits.unwrap_or(SECOC_DEFAULT_MAC_BITS);
    if mac == 0 || mac > 128 {
        push(format!("{p}.macBits"), "must be 1..=128".into());
    }
    match parse_hex(&s.key) {
        Ok(k) if k.len() == 16 => {}
        Ok(k) => push(
            format!("{p}.key"),
            format!("AES-128 key must be 16 bytes, got {}", k.len()),
        ),
        Err(e) => push(format!("{p}.key"), e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> String {
        r#"{"version":1,"nodes":[{"name":"A","mac":"02:00:00:00:00:01","ip":"10.0.0.1"}],
            "messages":[{"name":"m","node":"A","cycleMs":10,"dst":{"ip":"239.1.1.1","port":30490},
            "type":"udp","payload":"01 02 03"}]}"#
            .to_string()
    }

    #[test]
    fn hex_and_numbers_parse_rb_001() {
        // RB-001
        assert_eq!(parse_hex("01 02:0a-FF").unwrap(), vec![1, 2, 10, 255]);
        assert_eq!(parse_hex("0x0102").unwrap(), vec![1, 2]);
        assert!(parse_hex("123").is_err());
        let cfg = parse(&base()).unwrap();
        assert!(validate(&cfg).is_empty(), "{:?}", validate(&cfg));
        let n: Num = serde_json::from_str("\"0x8001\"").unwrap();
        assert_eq!(n.0, 0x8001);
    }

    #[test]
    fn unknown_fields_are_rejected_rb_002() {
        // RB-002
        let text = base().replace("\"cycleMs\":10", "\"cycleMs\":10,\"cylce\":5");
        let problems = parse(&text).unwrap_err();
        assert_eq!(problems[0].path, "messages[0].cylce", "{problems:?}");
        let typo = base().replace("\"type\":\"udp\"", "\"type\":\"udpp\"");
        assert_eq!(parse(&typo).unwrap_err()[0].path, "messages[0].type");
    }

    #[test]
    fn every_problem_reported_with_path_rb_002() {
        // RB-002
        let text = r#"{"version":2,"nodes":[{"name":"A","mac":"zz","ip":"1.2.3"}],
            "messages":[
              {"name":"m","node":"B","cycleMs":0.01,"dst":{"ip":"10.0.0.9","port":1},"type":"udp","payload":"0","counters":[{"offset":5,"bits":7}]},
              {"name":"m","node":"A","cycleMs":10,"type":"raw","etherType":"0x10"}
            ]}"#;
        let problems = validate(&parse(text).unwrap());
        let paths: Vec<&str> = problems.iter().map(|p| p.path.as_str()).collect();
        for expected in [
            "version",
            "nodes[0].mac",
            "nodes[0].ip",
            "messages[0].node",
            "messages[0].cycleMs",
            "messages[0].dst.mac",
            "messages[0].payload",
            "messages[1].name",
            "messages[1].dst.mac",
            "messages[1].etherType",
        ] {
            assert!(paths.contains(&expected), "missing {expected} in {paths:?}");
        }
    }

    #[test]
    fn counters_and_secoc_checked_rb_002() {
        // RB-002
        let text = base().replace(
            "\"payload\":\"01 02 03\"",
            "\"payload\":\"01 02 03\",\"counters\":[{\"offset\":2,\"bits\":16}],\"secoc\":{\"dataId\":1,\"key\":\"00\"}",
        );
        let problems = validate(&parse(&text).unwrap());
        let paths: Vec<&str> = problems.iter().map(|p| p.path.as_str()).collect();
        assert!(
            paths.contains(&"messages[0].counters[0].offset"),
            "{paths:?}"
        );
        assert!(paths.contains(&"messages[0].secoc.key"), "{paths:?}");
    }

    #[test]
    fn oversize_frames_rejected_rb_002() {
        // RB-002
        let big = "00".repeat(1480);
        let text = base().replace("01 02 03", &big);
        let problems = validate(&parse(&text).unwrap());
        assert!(
            problems
                .iter()
                .any(|p| p.message.contains("over the 1518-byte limit")),
            "{problems:?}"
        );
    }
}
