use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{capture::CaptureState, codes::*, frame::GenFrame};

#[derive(Debug, Default, Clone)]
pub struct EndpointNames {
    names: Vec<String>,
}

impl EndpointNames {
    fn get(&self, index: usize) -> Option<&str> {
        self.names.get(index).map(String::as_str)
    }
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FrameRow {
    pub idx: u64,
    pub t_ns: u64,
    pub dir: &'static str,
    pub len: u32,
    pub protocol: &'static str,
    pub name: String,
    pub r#type: String,
    pub key: String,
    pub src: String,
    pub dst: String,
    /// CN-031: the bus channel and identifier of a CAN row.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub can_id: Option<String>,
    /// AU-021: absolute time of the frame on the source clock, RFC 3339 UTC
    /// with ns. Set by `trace_query`; the JSONL export leaves it out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub utc: Option<String>,
    /// SP-040: the other messages of the same packet.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub also: Vec<AlsoMessage>,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct AlsoMessage {
    pub name: String,
    pub r#type: String,
    pub key: String,
}

#[derive(Deserialize, Default, Debug)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TraceQuery {
    pub protocols: Option<Vec<String>>,
    pub name_contains: Option<String>,
    pub key: Option<String>,
    pub dir: Option<String>,
    pub from_ns: Option<u64>,
    pub to_ns: Option<u64>,
    pub after_idx: Option<u64>,
    pub limit: Option<u32>,
    /// AU-029: `{kind:"file", path}` reads a capture file instead of the ring.
    pub from: Option<TraceFrom>,
    /// TR-028: a display filter expression (TR-027), ANDed with the rest.
    pub filter: Option<String>,
}

/// AU-029: where `trace_query` / `trace_frame` read.
#[derive(Deserialize, Debug, Clone)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum TraceFrom {
    Ring,
    File { path: String },
}

/// The query's filters, lower-cased once.
pub(crate) struct QueryFilters {
    protocols: Option<Vec<String>>,
    name_contains: Option<String>,
    dir: Option<String>,
    expr: Option<crate::filter_expr::FilterExpr>,
}

impl QueryFilters {
    pub(crate) fn new(q: &TraceQuery) -> Result<Self, String> {
        let dir = match q.dir.as_deref() {
            Some("rx" | "tx" | "unknown") | None => q.dir.clone(),
            Some(_) => return Err("dir must be rx, tx, or unknown".into()),
        };
        // TR-028: an invalid expression is refused naming its position.
        let expr = q
            .filter
            .as_deref()
            .filter(|f| !f.trim().is_empty())
            .map(crate::filter_expr::parse)
            .transpose()
            .map_err(|e| format!("filter: {e}"))?;
        Ok(Self {
            expr,
            protocols: q
                .protocols
                .as_ref()
                .map(|values| values.iter().map(|v| v.to_ascii_lowercase()).collect()),
            name_contains: q.name_contains.as_ref().map(|v| v.to_ascii_lowercase()),
            dir,
        })
    }

    /// SP-040: a packet matches when any of its messages does.
    pub(crate) fn matches(&self, row: &FrameRow, frame: &GenFrame, q: &TraceQuery) -> bool {
        self.matches_message(row, frame, q)
            || frame
                .siblings()
                .any(|m| self.matches_message(&frame_row(&m, None), &m, q))
    }

    fn matches_message(&self, row: &FrameRow, frame: &GenFrame, q: &TraceQuery) -> bool {
        matches_query(
            row,
            q,
            self.protocols.as_deref(),
            self.name_contains.as_deref(),
            self.dir.as_deref(),
        ) && self.expr.as_ref().is_none_or(|e| {
            e.matches(
                frame,
                &crate::filter_expr::RowText {
                    name: &row.name,
                    info: &row.r#type,
                },
            )
        })
    }
}

#[derive(Serialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TraceQueryResult {
    pub rows: Vec<FrameRow>,
    pub total: u64,
    pub next_idx: Option<u64>,
    pub ring: RingSpan,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RingSpan {
    pub first_idx: Option<u64>,
    pub last_idx: Option<u64>,
    pub frames: u64,
    pub first_t_ns: Option<u64>,
    pub last_t_ns: Option<u64>,
}

#[derive(Serialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RingStats {
    pub span: RingSpan,
    pub by_protocol: BTreeMap<String, u64>,
}

/// AU-005: one compact row per frame — the same naming the JSONL export uses.
pub fn frame_row(frame: &GenFrame, endpoints: Option<&EndpointNames>) -> FrameRow {
    let (name, type_name) = display_name_and_type(frame);
    FrameRow {
        idx: frame.idx,
        t_ns: seconds_to_ns(frame.t_s),
        dir: dir_label(frame.dir),
        len: frame.wire_len,
        protocol: row_protocol(frame),
        name,
        r#type: type_name,
        key: frame_key(frame),
        channel: (!frame.bus.is_ethernet()).then_some(frame.bus.channel),
        can_id: (frame.proto == PROTO_CAN).then(|| can_id_text(frame)),
        src: endpoints
            .and_then(|names| names.get(frame.src_ep))
            .map(str::to_owned)
            .unwrap_or_else(|| source_key(frame)),
        dst: destination_key(frame),
        utc: None,
        also: frame
            .siblings()
            .map(|m| {
                let (name, r#type) = display_name_and_type(&m);
                AlsoMessage {
                    name,
                    r#type,
                    key: frame_key(&m),
                }
            })
            .collect(),
    }
}

/// AU-021: ns since the Unix epoch as RFC 3339 UTC with nanoseconds. A
/// string, because JSON numbers lose ns precision past 2^53.
pub fn utc_string(ns: u64) -> String {
    let secs = (ns / 1_000_000_000) as i64;
    let nanos = (ns % 1_000_000_000) as u32;
    chrono::DateTime::from_timestamp(secs, nanos)
        .map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true))
        .unwrap_or_default()
}

/// AU-005: filtered, paged rows straight from the core frame ring.
pub fn trace_query(state: &CaptureState, q: &TraceQuery) -> Result<TraceQueryResult, String> {
    trace_query_named(state, q, None)
}

/// CN-010: a CAN row's name is its message's in the loaded databases.
pub(crate) fn frame_row_named(
    frame: &GenFrame,
    catalog: Option<&radeau_catalog::Catalog>,
) -> FrameRow {
    let mut row = frame_row(frame, None);
    if frame.proto == PROTO_CAN && frame.msg_type & CAN_TY_KIND_MASK != CAN_TY_ERROR {
        let id = u32::from(frame.svc & !CAN_SV_EXTENDED) << 16 | u32::from(frame.method);
        let id = if frame.svc & CAN_SV_EXTENDED != 0 {
            id | 1 << 31
        } else {
            id
        };
        if let Some((_, message)) = catalog.and_then(|c| c.message(frame.bus.channel, id)) {
            row.name.clone_from(&message.name);
        }
    }
    row
}

pub fn trace_query_named(
    state: &CaptureState,
    q: &TraceQuery,
    catalog: Option<&radeau_catalog::Catalog>,
) -> Result<TraceQueryResult, String> {
    let limit = q.limit.unwrap_or(100);
    if !(1..=500).contains(&limit) {
        return Err("limit must be 1..=500".into());
    }
    let frames = state.frame_ring_snapshot()?;
    let axis_zero_ns = state.axis_zero_ns();
    let ring = ring_span(frames.iter().map(|retained| &retained.frame));
    let filters = QueryFilters::new(q)?;

    let mut rows = Vec::new();
    let mut total = 0u64;
    let mut next_idx = None;
    for retained in &frames {
        let row = frame_row_named(&retained.frame, catalog);
        if !filters.matches(&row, &retained.frame, q) {
            continue;
        }
        total += 1;
        if rows.len() < limit as usize {
            let mut row = row;
            row.utc = axis_zero_ns.map(|zero| utc_string(zero.saturating_add(row.t_ns)));
            rows.push(row);
        } else if next_idx.is_none() {
            next_idx = rows.last().map(|row| row.idx);
        }
    }

    Ok(TraceQueryResult {
        rows,
        total,
        next_idx,
        ring,
    })
}

/// AU-007: ring span and per-protocol counts.
pub fn trace_stats_ring(state: &CaptureState) -> RingStats {
    let frames = state.frame_ring_snapshot().unwrap_or_default();
    let mut by_protocol = BTreeMap::new();
    for retained in &frames {
        *by_protocol
            .entry(row_protocol(&retained.frame).to_string())
            .or_insert(0) += 1;
    }
    RingStats {
        span: ring_span(frames.iter().map(|retained| &retained.frame)),
        by_protocol,
    }
}

fn matches_query(
    row: &FrameRow,
    q: &TraceQuery,
    protocols: Option<&[String]>,
    name_contains: Option<&str>,
    dir: Option<&str>,
) -> bool {
    if let Some(protocols) = protocols {
        let protocol = row.protocol.to_ascii_lowercase();
        if !protocols.iter().any(|value| value == &protocol) {
            return false;
        }
    }
    if let Some(needle) = name_contains {
        if !row.name.to_ascii_lowercase().contains(needle) {
            return false;
        }
    }
    if q.key.as_ref().is_some_and(|key| key != &row.key) {
        return false;
    }
    if dir.is_some_and(|dir| dir != row.dir) {
        return false;
    }
    if q.from_ns.is_some_and(|from| row.t_ns < from) {
        return false;
    }
    if q.to_ns.is_some_and(|to| row.t_ns > to) {
        return false;
    }
    if q.after_idx.is_some_and(|after| row.idx <= after) {
        return false;
    }
    true
}

fn ring_span<'a>(frames: impl Iterator<Item = &'a GenFrame>) -> RingSpan {
    let mut first_idx = None;
    let mut last_idx = None;
    let mut first_t_ns = None;
    let mut last_t_ns = None;
    let mut count = 0u64;
    for frame in frames {
        let t_ns = seconds_to_ns(frame.t_s);
        first_idx.get_or_insert(frame.idx);
        first_t_ns.get_or_insert(t_ns);
        last_idx = Some(frame.idx);
        last_t_ns = Some(t_ns);
        count += 1;
    }
    RingSpan {
        first_idx,
        last_idx,
        frames: count,
        first_t_ns,
        last_t_ns,
    }
}

pub(crate) fn seconds_to_ns(t_s: f64) -> u64 {
    if !t_s.is_finite() || t_s <= 0.0 {
        0
    } else {
        (t_s * 1_000_000_000.0).round().min(u64::MAX as f64) as u64
    }
}

pub(crate) fn dir_label(dir: u8) -> &'static str {
    match dir {
        DIR_RX => "rx",
        DIR_TX => "tx",
        _ => "unknown",
    }
}

/// The Protocol column of a row: CAN FD rows share CAN's class.
pub(crate) fn row_protocol(frame: &GenFrame) -> &'static str {
    if frame.proto == PROTO_CAN && frame.msg_type & CAN_TY_FLAG_FD != 0 {
        "CAN FD"
    } else {
        protocol_label(frame.proto)
    }
}

/// CN-010: the identifier of a CAN row: 3 hex digits, 8 when 29-bit.
pub(crate) fn can_id_text(frame: &GenFrame) -> String {
    let id = u32::from(frame.svc & !CAN_SV_EXTENDED) << 16 | u32::from(frame.method);
    if frame.svc & CAN_SV_EXTENDED != 0 {
        format!("0x{id:08X}")
    } else {
        format!("0x{id:03X}")
    }
}

/// CN-010: the Type column of a CAN row.
fn can_type_label(ty: u8) -> String {
    let mut out = match ty & CAN_TY_KIND_MASK {
        CAN_TY_REMOTE => "Remote",
        CAN_TY_ERROR => "Error",
        _ => "Data",
    }
    .to_string();
    for (flag, label) in [(CAN_TY_FLAG_BRS, " · BRS"), (CAN_TY_FLAG_ESI, " · ESI")] {
        if ty & flag != 0 {
            out.push_str(label);
        }
    }
    out
}

pub(crate) fn protocol_label(proto: u8) -> &'static str {
    match proto {
        PROTO_SOMEIP => "SOME/IP",
        PROTO_SD => "SD",
        PROTO_GPTP => "gPTP",
        PROTO_ARP => "ARP",
        PROTO_UDP => "UDP",
        PROTO_TCP => "TCP",
        PROTO_ICMP => "ICMP",
        PROTO_IPV6 => "IPv6",
        PROTO_IPV4_OTHER => "IPv4",
        PROTO_OTHER => "Other",
        PROTO_DOIP => "DoIP",
        PROTO_MALFORMED => "Malformed",
        PROTO_ICMPV6 => "ICMPv6",
        PROTO_IGMP => "IGMP",
        PROTO_DHCP => "DHCP",
        PROTO_DNS => "DNS",
        PROTO_NTP => "NTP",
        PROTO_SSDP => "SSDP",
        PROTO_PTP => "PTP",
        PROTO_LLDP => "LLDP",
        PROTO_AVTP => "AVTP",
        PROTO_MACSEC => "MACsec",
        PROTO_EAPOL => "EAPOL",
        PROTO_HTTP => "HTTP",
        PROTO_TLS => "TLS",
        PROTO_SSH => "SSH",
        PROTO_SCTP => "SCTP",
        PROTO_TFTP => "TFTP",
        PROTO_SNMP => "SNMP",
        PROTO_CAN => "CAN",
        PROTO_LIN => "LIN",
        _ => "Unknown",
    }
}

fn display_name_and_type(frame: &GenFrame) -> (String, String) {
    match frame.proto {
        // The name is the database's (CN-010).
        PROTO_CAN => (String::new(), can_type_label(frame.msg_type)),
        PROTO_SOMEIP => (
            format!("Service 0x{:04X}.0x{:04X}", frame.svc, frame.method),
            someip_type_label(frame),
        ),
        PROTO_SD => {
            let ty = sd_type(frame.msg_type);
            (format!("{ty} · {}", source_key(frame)), ty.into())
        }
        PROTO_GPTP => {
            let ty = gptp_type(frame.msg_type);
            (format!("{ty} · {}", source_key(frame)), ty.into())
        }
        PROTO_ARP => {
            let ty = arp_type(frame.msg_type);
            (ty.into(), ty.into())
        }
        PROTO_UDP | PROTO_TCP => (
            format!(
                "{}:{} → {}:{}",
                ipv4(frame.src_ip),
                frame.svc,
                ipv4(frame.dst_ip),
                frame.method
            ),
            String::new(),
        ),
        PROTO_ICMP => (
            format!("type {} code {}", frame.svc, frame.method),
            String::new(),
        ),
        PROTO_IPV6 => (format!("next header {}", frame.svc), String::new()),
        PROTO_IPV4_OTHER => (format!("protocol {}", frame.svc), String::new()),
        PROTO_OTHER => (format!("EtherType 0x{:04X}", frame.svc), String::new()),
        PROTO_MALFORMED => (format!("runt · {} bytes", frame.wire_len), String::new()),
        PROTO_ICMPV6 | PROTO_IGMP | PROTO_AVTP | PROTO_MACSEC | PROTO_EAPOL => (
            format!("{} Type {}", protocol_label(frame.proto), frame.msg_type),
            frame.msg_type.to_string(),
        ),
        PROTO_PTP => (
            format!(
                "PTP {} · domain {}",
                gptp_type(frame.msg_type),
                frame.session
            ),
            format!("domain {}", frame.session),
        ),
        PROTO_DHCP | PROTO_DNS | PROTO_NTP | PROTO_SSDP | PROTO_HTTP | PROTO_TLS | PROTO_SSH
        | PROTO_SCTP | PROTO_TFTP | PROTO_SNMP | PROTO_DOIP => (
            format!("{} Type {}", protocol_label(frame.proto), frame.msg_type),
            frame.msg_type.to_string(),
        ),
        _ => (protocol_label(frame.proto).into(), String::new()),
    }
}

fn frame_key(frame: &GenFrame) -> String {
    let addr = source_addr_key(frame);
    match frame.proto {
        // CN-011: one key per channel and identifier; bit 15 of `svc` keeps
        // a 29-bit identifier apart from the 11-bit one of the same value.
        PROTO_CAN => format!(
            "{}:{}:{}:{}",
            frame.proto, frame.bus.channel, frame.svc, frame.method
        ),
        PROTO_SOMEIP => format!("0:{}:{}", frame.svc, frame.method),
        PROTO_SD => format!("1:{addr}"),
        PROTO_GPTP => format!("2:{addr}:{}", frame.msg_type),
        PROTO_ARP => format!("3:{addr}"),
        PROTO_UDP | PROTO_TCP => format!(
            "{}:{}:{}>{}:{}",
            frame.proto, frame.src_ip, frame.svc, frame.dst_ip, frame.method
        ),
        PROTO_ICMP => format!("6:{}>{}", frame.src_ip, frame.dst_ip),
        PROTO_IPV6 | PROTO_IPV4_OTHER | PROTO_OTHER => {
            format!("{}:{}:{}", frame.proto, frame.src_mac, frame.svc)
        }
        PROTO_MALFORMED => format!("11:{}", frame.src_mac),
        PROTO_ICMPV6 | PROTO_IGMP | PROTO_PTP => {
            format!("{}:{addr}:{}", frame.proto, frame.msg_type)
        }
        PROTO_LLDP | PROTO_MACSEC | PROTO_EAPOL => format!("{}:{}", frame.proto, frame.src_mac),
        PROTO_AVTP => format!("{}:{}:{}", frame.proto, frame.src_mac, frame.msg_type),
        _ => format!(
            "{}:{}:{}>{}:{}",
            frame.proto, frame.src_ip, frame.svc, frame.dst_ip, frame.method
        ),
    }
}

fn source_addr_key(frame: &GenFrame) -> u64 {
    if frame.src_ip == 0 {
        frame.src_mac
    } else {
        u64::from(frame.src_ip)
    }
}

fn source_key(frame: &GenFrame) -> String {
    if !frame.bus.is_ethernet() {
        String::new()
    } else if frame.src_ip == 0 {
        mac(frame.src_mac)
    } else {
        ipv4(frame.src_ip)
    }
}

fn destination_key(frame: &GenFrame) -> String {
    if frame.dst_ip == 0 {
        String::new()
    } else {
        ipv4(frame.dst_ip)
    }
}

fn ipv4(value: u32) -> String {
    let b = value.to_be_bytes();
    format!("{}.{}.{}.{}", b[0], b[1], b[2], b[3])
}

fn mac(value: u64) -> String {
    (0..6)
        .rev()
        .map(|n| format!("{:02x}", (value >> (n * 8)) & 0xff))
        .collect::<Vec<_>>()
        .join(":")
}

fn someip_type(ty: u8) -> &'static str {
    match ty {
        SOMEIP_TY_NOTIFICATION => "Notification",
        SOMEIP_TY_REQUEST => "Request",
        SOMEIP_TY_REQUEST_NO_RETURN => "RequestNoReturn",
        SOMEIP_TY_RESPONSE => "Response",
        SOMEIP_TY_ERROR => "Error",
        _ => "Other",
    }
}

/// The Type column with its flags: SP-033 `TP @offset more|last` (the
/// offset from the preview, which starts at the TP header), SP-020 `⚑
/// type/method-id mismatch`, SP-034 `TCP`.
fn someip_type_label(frame: &GenFrame) -> String {
    let ty = frame.msg_type;
    let mut out = someip_type(someip_base_ty(ty)).to_string();
    if ty == SOMEIP_TY_OTHER {
        return out;
    }
    if ty & SOMEIP_TY_FLAG_TP != 0 {
        let word = u32::from_be_bytes([frame.snap[0], frame.snap[1], frame.snap[2], frame.snap[3]]);
        let more = if ty & SOMEIP_TY_FLAG_MORE != 0 {
            "more"
        } else {
            "last"
        };
        out.push_str(&format!(" · TP @{} {more}", word & !0xF));
    }
    if ty & SOMEIP_TY_FLAG_TCP != 0 {
        out.push_str(" · TCP");
    }
    if ty & SOMEIP_TY_FLAG_MISMATCH != 0 {
        out.push_str(" · ⚑ type/method-id mismatch");
    }
    out
}

fn sd_type(ty: u8) -> &'static str {
    match ty {
        SD_TY_OFFER => "Offer",
        SD_TY_FIND => "Find",
        SD_TY_STOP_OFFER => "StopOffer",
        SD_TY_SUBSCRIBE => "Subscribe",
        SD_TY_STOP_SUBSCRIBE => "StopSubscribe",
        SD_TY_SUBSCRIBE_ACK => "SubscribeAck",
        SD_TY_SUBSCRIBE_NACK => "SubscribeNack",
        SD_TY_EMPTY => "Empty",
        _ => "Other",
    }
}

fn gptp_type(ty: u8) -> &'static str {
    match ty {
        GPTP_TY_SYNC => "Sync",
        GPTP_TY_FOLLOW_UP => "FollowUp",
        GPTP_TY_PDELAY_REQ => "PdelayReq",
        GPTP_TY_PDELAY_RESP => "PdelayResp",
        GPTP_TY_PDELAY_RESP_FOLLOW_UP => "PdelayRespFollowUp",
        GPTP_TY_ANNOUNCE => "Announce",
        GPTP_TY_SIGNALING => "Signaling",
        _ => "Other",
    }
}

fn arp_type(ty: u8) -> &'static str {
    match ty {
        ARP_TY_REQUEST => "Request",
        ARP_TY_REPLY => "Reply",
        _ => "Other",
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    fn frame(idx: u64, proto: u8, t_s: f64, dir: u8, name_seed: u16) -> GenFrame {
        GenFrame {
            bus: Default::default(),
            idx,
            t_s,
            dir,
            src_ep: 0,
            proto,
            svc: name_seed,
            method: name_seed + 1,
            msg_type: if proto == PROTO_SOMEIP {
                SOMEIP_TY_REQUEST
            } else {
                0
            },
            session: -1,
            wire_len: 64,
            snap: [0; crate::frame::SNAP_LEN],
            src_ip: u32::from_be_bytes([10, 42, 0, (idx + 1) as u8]),
            dst_ip: u32::from_be_bytes([10, 42, 1, (idx + 1) as u8]),
            src_mac: idx + 1,
            vlan: -1,
            payload_off: 42,
            rc: -1,
            more: None,
        }
    }

    fn state_with_frames(frames: Vec<GenFrame>) -> CaptureState {
        let state = CaptureState::default();
        for frame in frames {
            state.retain_frame_for_test(frame, vec![0; 64]);
        }
        state
    }

    #[test]
    fn au_005_empty_ring_returns_empty_result() {
        let result = trace_query(&CaptureState::default(), &TraceQuery::default()).unwrap();
        assert!(result.rows.is_empty());
        assert_eq!(result.total, 0);
        assert_eq!(result.next_idx, None);
        assert_eq!(result.ring.frames, 0);
    }

    #[test]
    fn au_005_filters_are_and_combined_case_insensitively() {
        let state = state_with_frames(vec![
            frame(0, PROTO_SOMEIP, 0.001, DIR_RX, 0x1000),
            frame(1, PROTO_SOMEIP, 0.002, DIR_TX, 0x2000),
            frame(2, PROTO_TCP, 0.003, DIR_RX, 0x1000),
        ]);
        let key = frame_row(&frame(0, PROTO_SOMEIP, 0.001, DIR_RX, 0x1000), None).key;
        let result = trace_query(
            &state,
            &TraceQuery {
                protocols: Some(vec!["some/ip".into()]),
                name_contains: Some("0x1000".into()),
                key: Some(key),
                dir: Some("rx".into()),
                from_ns: Some(1_000_000),
                to_ns: Some(1_000_000),
                ..TraceQuery::default()
            },
        )
        .unwrap();
        assert_eq!(result.total, 1);
        assert_eq!(result.rows[0].idx, 0);
    }

    #[test]
    fn tr_028_trace_query_filter_expression_and_its_refusal() {
        // TR-028: `trace_query {filter}` takes a TR-027 expression, ANDed
        // with the other filters; a bad one is refused naming its position.
        let state = state_with_frames(vec![
            frame(0, PROTO_SOMEIP, 0.001, DIR_RX, 0x1000),
            frame(1, PROTO_SOMEIP, 0.002, DIR_TX, 0x2000),
            frame(2, PROTO_TCP, 0.003, DIR_RX, 0x1000),
            frame(3, PROTO_SD, 0.004, DIR_RX, 0x1000),
        ]);
        let query = |filter: &str, dir: Option<&str>| {
            trace_query(
                &state,
                &TraceQuery {
                    filter: Some(filter.into()),
                    dir: dir.map(Into::into),
                    ..TraceQuery::default()
                },
            )
        };
        let idx = |r: TraceQueryResult| r.rows.iter().map(|row| row.idx).collect::<Vec<_>>();
        assert_eq!(idx(query("someip || tcp", None).unwrap()), vec![0, 1, 2]);
        assert_eq!(idx(query("someip || tcp", Some("rx")).unwrap()), vec![0, 2]);
        assert_eq!(
            idx(query("name contains \"0x2000\" || !dir == rx", None).unwrap()),
            vec![1]
        );
        assert_eq!(idx(query("  ", None).unwrap()), vec![0, 1, 2, 3]);
        assert_eq!(
            query("someip && len >", None).unwrap_err(),
            "filter: expected a value after '>' at column 16"
        );
        let parsed: Result<TraceQuery, _> =
            serde_json::from_value(serde_json::json!({ "filter": "sd" }));
        assert_eq!(trace_query(&state, &parsed.unwrap()).unwrap().total, 1);
    }

    #[test]
    fn au_005_paging_visits_every_match_once_and_reports_total() {
        let state = state_with_frames(
            (0..7)
                .map(|idx| frame(idx, PROTO_UDP, idx as f64, DIR_RX, 10))
                .collect(),
        );
        let mut seen = Vec::new();
        let mut after_idx = None;
        loop {
            let result = trace_query(
                &state,
                &TraceQuery {
                    protocols: Some(vec!["udp".into()]),
                    after_idx,
                    limit: Some(3),
                    ..TraceQuery::default()
                },
            )
            .unwrap();
            assert_eq!(result.total, 7 - after_idx.map_or(0, |idx| idx + 1));
            seen.extend(result.rows.iter().map(|row| row.idx));
            after_idx = result.next_idx;
            if after_idx.is_none() {
                break;
            }
        }
        assert_eq!(seen, vec![0, 1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn au_005_evicted_frames_are_absent() {
        let state = CaptureState::default();
        let cap = crate::dissect::FRAME_RING_CAP as u64;
        for idx in 0..cap + 2 {
            state
                .retain_frame_for_test(frame(idx, PROTO_TCP, idx as f64, DIR_RX, 100), vec![0; 64]);
        }
        let result = trace_query(&state, &TraceQuery::default()).unwrap();
        assert_eq!(result.ring.frames, cap);
        assert_eq!(result.ring.first_idx, Some(2));
        assert!(!result.rows.iter().any(|row| row.idx < 2));
    }

    #[test]
    fn au_007_ring_stats_counts_by_protocol() {
        let state = state_with_frames(vec![
            frame(0, PROTO_TCP, 0.0, DIR_RX, 10),
            frame(1, PROTO_TCP, 0.5, DIR_RX, 10),
            frame(2, PROTO_UDP, 1.0, DIR_TX, 10),
        ]);
        let stats = trace_stats_ring(&state);
        assert_eq!(stats.span.frames, 3);
        assert_eq!(stats.by_protocol["TCP"], 2);
        assert_eq!(stats.by_protocol["UDP"], 1);
    }

    #[test]
    fn au_005_rejects_invalid_limit() {
        let err = trace_query(
            &CaptureState::default(),
            &TraceQuery {
                limit: Some(501),
                ..TraceQuery::default()
            },
        )
        .unwrap_err();
        assert_eq!(err, "limit must be 1..=500");
    }

    #[test]
    #[ignore]
    fn au_005_full_ring_query_is_under_50_ms_in_release() {
        let state = state_with_frames(
            (0..65_536)
                .map(|idx| frame(idx, PROTO_SOMEIP, idx as f64 / 1_000_000.0, DIR_RX, 0x1000))
                .collect(),
        );
        let start = Instant::now();
        let result = trace_query(
            &state,
            &TraceQuery {
                protocols: Some(vec!["some/ip".into()]),
                limit: Some(500),
                ..TraceQuery::default()
            },
        )
        .unwrap();
        assert_eq!(result.total, 65_536);
        assert!(start.elapsed().as_millis() < 50);
    }
}
