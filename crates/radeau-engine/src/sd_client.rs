//! SOME/IP-SD client (docs/SRS_sd_client.md, SC-001..SC-009): RadEAU
//! subscribes to eventgroups of real ECUs.
//!
//! The user lists subscriptions (service, instance, eventgroup, major
//! version, TTL, local event port) and a local IPv4 address; the list lives
//! in `settings.json` as `sdClient` (VU-039) and comes back at the next
//! start, but the client never starts by itself: starting it sends on the
//! network. Started, it sends FindService for every subscription that has
//! not seen an offer, answers each matching OfferService with a
//! SubscribeEventgroup carrying an IPv4 endpoint option (local address, UDP,
//! event port), follows SubscribeEventgroupAck / Nack, renews before the TTL
//! runs out, counts the events that arrive on the event ports, and sends
//! StopSubscribeEventgroup when stopped. Ordinary UDP sockets: no capture
//! privilege is needed.
//!
//! [`Core`] is the protocol without I/O (unit tested); the thread in
//! [`SdClientState::start`] owns the sockets.

use std::collections::{HashMap, VecDeque};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::settings::SettingsState;

pub const DEFAULT_SD_PORT: u16 = 30490;
pub const DEFAULT_GROUP: Ipv4Addr = Ipv4Addr::new(224, 244, 224, 245);
/// SC-001: at most this many subscriptions in the list.
pub const MAX_SUBSCRIPTIONS: usize = 64;
/// TTL value meaning "until the next reboot" (24 bits all ones).
pub const TTL_INFINITE: u32 = 0x00FF_FFFF;
const ANY_INSTANCE: u16 = 0xFFFF;
const ANY_MAJOR: u8 = 0xFF;
/// SC-003: FindService repetition while a subscription has seen no offer.
const FIND_PERIOD: Duration = Duration::from_secs(1);
/// SC-004: a Subscribe with no answer is sent again after this long.
const RESEND_AFTER: Duration = Duration::from_secs(1);
const LOG_CAP: usize = 200;
const POLL: Duration = Duration::from_millis(5);

// ------------------------------------------------------------------ config

/// `settings.json` › `sdClient` (SC-001, VU-039).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SdClientConfig {
    /// IPv4 address of this machine on the ECU network; it goes into the
    /// endpoint option, so events are sent to it. Empty until chosen.
    pub local_ip: String,
    /// SD port, the source of everything sent and where offers arrive.
    pub sd_port: u16,
    /// SD multicast group (offers, finds). A unicast address instead sends
    /// the finds there and joins nothing.
    pub group: String,
    pub subscriptions: Vec<Subscription>,
}

impl Default for SdClientConfig {
    fn default() -> Self {
        Self {
            local_ip: String::new(),
            sd_port: DEFAULT_SD_PORT,
            group: DEFAULT_GROUP.to_string(),
            subscriptions: Vec::new(),
        }
    }
}

/// One eventgroup to subscribe to (SC-001).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Subscription {
    /// Free label shown in the table.
    #[serde(default)]
    pub name: String,
    #[serde(with = "hex16")]
    pub service_id: u16,
    /// 0xFFFF: any instance that is offered.
    #[serde(with = "hex16", default = "any_instance")]
    pub instance_id: u16,
    #[serde(with = "hex16")]
    pub eventgroup_id: u16,
    /// 255: any major version that is offered.
    #[serde(default = "any_major")]
    pub major_version: u8,
    /// Subscription TTL in seconds (1 ..= 0xFFFFFF, the last = no expiry).
    #[serde(default = "default_ttl")]
    pub ttl: u32,
    /// Local UDP port the ECU sends the events to.
    pub event_port: u16,
    #[serde(default = "yes")]
    pub enabled: bool,
}

fn any_instance() -> u16 {
    ANY_INSTANCE
}
fn any_major() -> u8 {
    ANY_MAJOR
}
fn default_ttl() -> u32 {
    3
}
fn yes() -> bool {
    true
}

/// Ids are written `"0x1101"` in the file and accepted as numbers or strings.
mod hex16 {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(v: &u16, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&format!("0x{v:04X}"))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<u16, D::Error> {
        let n = radeau_restbus::config::Num::deserialize(d)?.0;
        u16::try_from(n).map_err(|_| serde::de::Error::custom(format!("{n} is over 0xFFFF")))
    }
}

const CONFIG_KEYS: &[&str] = &["localIp", "sdPort", "group", "subscriptions"];
const SUB_KEYS: &[&str] = &[
    "name",
    "serviceId",
    "instanceId",
    "eventgroupId",
    "majorVersion",
    "ttl",
    "eventPort",
    "enabled",
];

/// SC-002: parses a config sent by the UI or an agent. Unknown keys are
/// refused here (a typo must not be dropped silently), while the stored
/// file is read leniently by serde defaults.
pub fn parse_config(v: &Value) -> Result<SdClientConfig, Vec<String>> {
    let mut problems = Vec::new();
    let Some(obj) = v.as_object() else {
        return Err(vec!["config must be an object".into()]);
    };
    for k in obj.keys() {
        if !CONFIG_KEYS.contains(&k.as_str()) {
            problems.push(format!("unknown key {k:?}"));
        }
    }
    if let Some(Value::Array(subs)) = obj.get("subscriptions") {
        for (i, s) in subs.iter().enumerate() {
            if let Some(o) = s.as_object() {
                for k in o.keys() {
                    if !SUB_KEYS.contains(&k.as_str()) {
                        problems.push(format!("subscriptions[{i}]: unknown key {k:?}"));
                    }
                }
            }
        }
    }
    if !problems.is_empty() {
        return Err(problems);
    }
    let config: SdClientConfig =
        serde_json::from_value(v.clone()).map_err(|e| vec![e.to_string()])?;
    let problems = validate(&config);
    if problems.is_empty() {
        Ok(config)
    } else {
        Err(problems)
    }
}

/// SC-002: every problem of a config, each naming its place.
pub fn validate(c: &SdClientConfig) -> Vec<String> {
    let mut p = Vec::new();
    if !c.local_ip.is_empty() {
        match c.local_ip.parse::<Ipv4Addr>() {
            Ok(ip) if ip.is_unspecified() || ip.is_multicast() || ip.is_broadcast() => {
                p.push(format!("localIp {ip} cannot receive events"));
            }
            Ok(_) => {}
            Err(_) => p.push(format!("localIp {:?} is not an IPv4 address", c.local_ip)),
        }
    }
    match c.group.parse::<Ipv4Addr>() {
        Ok(ip) if ip.is_unspecified() => p.push("group 0.0.0.0 is not a destination".into()),
        Ok(_) => {}
        Err(_) => p.push(format!("group {:?} is not an IPv4 address", c.group)),
    }
    if c.sd_port == 0 {
        p.push("sdPort must be 1..65535".into());
    }
    if c.subscriptions.len() > MAX_SUBSCRIPTIONS {
        p.push(format!(
            "{} subscriptions, at most {MAX_SUBSCRIPTIONS}",
            c.subscriptions.len()
        ));
    }
    let mut seen = HashMap::new();
    for (i, s) in c.subscriptions.iter().enumerate() {
        let at = format!("subscriptions[{i}]");
        if s.service_id == 0xFFFF {
            p.push(format!("{at}: serviceId 0xFFFF is the SD service itself"));
        }
        if s.eventgroup_id == 0xFFFF {
            p.push(format!("{at}: eventgroupId 0xFFFF is reserved"));
        }
        if s.ttl == 0 || s.ttl > TTL_INFINITE {
            p.push(format!(
                "{at}: ttl must be 1..16777215 s (0 would be a StopSubscribe)"
            ));
        }
        if s.event_port == 0 {
            p.push(format!("{at}: eventPort must be 1..65535"));
        } else if s.event_port == c.sd_port {
            p.push(format!("{at}: eventPort {} is the SD port", s.event_port));
        }
        if let Some(j) = seen.insert((s.service_id, s.instance_id, s.eventgroup_id), i) {
            p.push(format!(
                "{at}: the same service, instance and eventgroup as subscriptions[{j}]"
            ));
        }
    }
    p
}

/// SC-002: what start needs on top of [`validate`].
fn validate_for_start(c: &SdClientConfig) -> Vec<String> {
    let mut p = validate(c);
    if c.local_ip.is_empty() {
        p.push("choose the local address (localIp) the ECUs send events to".into());
    }
    if !c.subscriptions.iter().any(|s| s.enabled) {
        p.push("no enabled subscription".into());
    }
    p
}

// ------------------------------------------------------------------ wire

/// SD header session counter: 1, 2, … 0xFFFF, 1 …; the reboot flag is set
/// until it wraps for the first time (SOME/IP-SD, SD-004).
#[derive(Debug, Clone, Copy)]
struct Session {
    next: u16,
    wrapped: bool,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            next: 1,
            wrapped: false,
        }
    }
}

impl Session {
    fn take(&mut self) -> (u16, bool) {
        let id = self.next;
        let reboot = !self.wrapped;
        if self.next == 0xFFFF {
            self.next = 1;
            self.wrapped = true;
        } else {
            self.next += 1;
        }
        (id, reboot)
    }
}

type Entry = [u8; 16];
type Option4 = [u8; 12];

fn find_entry(service: u16, instance: u16, major: u8) -> Entry {
    let mut e = [0u8; 16];
    e[0] = radeau_proto::sd::ENTRY_FIND_SERVICE;
    e[4..6].copy_from_slice(&service.to_be_bytes());
    e[6..8].copy_from_slice(&instance.to_be_bytes());
    e[8] = major;
    e[9..12].copy_from_slice(&3u32.to_be_bytes()[1..]);
    e[12..16].copy_from_slice(&u32::MAX.to_be_bytes()); // any minor version
    e
}

/// SubscribeEventgroup (TTL 0: StopSubscribeEventgroup) whose first option
/// run is the single option at `option`.
fn subscribe_entry(
    service: u16,
    instance: u16,
    major: u8,
    ttl: u32,
    eventgroup: u16,
    option: u8,
) -> Entry {
    let mut e = [0u8; 16];
    e[0] = radeau_proto::sd::ENTRY_SUBSCRIBE_EVENTGROUP;
    e[1] = option;
    e[3] = 0x10; // one option in the first run, none in the second
    e[4..6].copy_from_slice(&service.to_be_bytes());
    e[6..8].copy_from_slice(&instance.to_be_bytes());
    e[8] = major;
    e[9..12].copy_from_slice(&(ttl & TTL_INFINITE).to_be_bytes()[1..]);
    // [12] reserved, [13] reserved + counter 0
    e[14..16].copy_from_slice(&eventgroup.to_be_bytes());
    e
}

/// IPv4 endpoint option, UDP.
fn endpoint_option(ip: Ipv4Addr, port: u16) -> Option4 {
    let mut o = [0u8; 12];
    o[0..2].copy_from_slice(&9u16.to_be_bytes());
    o[2] = 0x04;
    o[4..8].copy_from_slice(&ip.octets());
    o[9] = 0x11;
    o[10..12].copy_from_slice(&port.to_be_bytes());
    o
}

/// A whole SOME/IP-SD message (SOME/IP header included).
fn sd_message(session: (u16, bool), entries: &[Entry], options: &[Option4]) -> Vec<u8> {
    let body = 4 + 4 + entries.len() * 16 + 4 + options.len() * 12;
    let mut m = Vec::with_capacity(16 + body);
    m.extend_from_slice(&radeau_proto::someip::SD_SERVICE_ID.to_be_bytes());
    m.extend_from_slice(&radeau_proto::someip::SD_METHOD_ID.to_be_bytes());
    m.extend_from_slice(&((8 + body) as u32).to_be_bytes());
    m.extend_from_slice(&0u16.to_be_bytes()); // client id
    m.extend_from_slice(&session.0.to_be_bytes());
    m.extend_from_slice(&[1, 1, radeau_proto::someip::MSG_NOTIFICATION, 0]);
    let flags = radeau_proto::sd::FLAG_UNICAST
        | if session.1 {
            radeau_proto::sd::FLAG_REBOOT
        } else {
            0
        };
    m.extend_from_slice(&[flags, 0, 0, 0]);
    m.extend_from_slice(&((entries.len() * 16) as u32).to_be_bytes());
    for e in entries {
        m.extend_from_slice(e);
    }
    m.extend_from_slice(&((options.len() * 12) as u32).to_be_bytes());
    for o in options {
        m.extend_from_slice(o);
    }
    m
}

/// Builds one message for a peer, sharing equal endpoint options.
#[derive(Default)]
struct Batch {
    entries: Vec<Entry>,
    options: Vec<Option4>,
}

impl Batch {
    fn subscribe(&mut self, s: &Subscription, instance: u16, major: u8, ttl: u32, local: Ipv4Addr) {
        let opt = endpoint_option(local, s.event_port);
        let idx = self
            .options
            .iter()
            .position(|o| *o == opt)
            .unwrap_or_else(|| {
                self.options.push(opt);
                self.options.len() - 1
            });
        self.entries.push(subscribe_entry(
            s.service_id,
            instance,
            major,
            ttl,
            s.eventgroup_id,
            idx as u8,
        ));
    }
}

// ------------------------------------------------------------------ core

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum RowState {
    /// Disabled, or the client is stopped.
    Off,
    /// No offer seen yet (or it went away): FindService is being sent.
    Searching,
    /// Offer seen, Subscribe sent, no answer yet.
    Subscribing,
    Acked,
    Nacked,
    /// Acked, then the TTL ran out without a renewed Ack.
    Expired,
}

impl RowState {
    fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Searching => "searching",
            Self::Subscribing => "subscribing",
            Self::Acked => "acked",
            Self::Nacked => "nacked",
            Self::Expired => "expired",
        }
    }
}

#[derive(Debug, Clone)]
struct Row {
    cfg: Subscription,
    state: RowState,
    reason: String,
    server: Option<SocketAddrV4>,
    instance: Option<u16>,
    major: Option<u8>,
    /// None while the offer has no expiry (TTL 0xFFFFFF) or none is known.
    offer_until: Option<Instant>,
    subscribed_at: Option<Instant>,
    ack_until: Option<Instant>,
    acked_at: Option<Instant>,
    last_find: Option<Instant>,
    acks: u64,
    nacks: u64,
    events: u64,
    event_bytes: u64,
    last_event: Option<Instant>,
}

/// One SD datagram to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Out {
    pub to: SocketAddrV4,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogEntry {
    /// Wall clock, ms since the epoch.
    pub at_ms: u64,
    pub row: usize,
    pub from: &'static str,
    pub to: &'static str,
    pub reason: String,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Counters {
    pub finds_sent: u64,
    pub subscribes_sent: u64,
    pub stop_subscribes_sent: u64,
    pub sd_received: u64,
    pub offers_received: u64,
    pub malformed: u64,
    /// Event datagrams on an event port that match no subscription's service.
    pub other_events: u64,
    pub send_errors: u64,
}

/// The client without I/O (SC-003..SC-007).
#[derive(Debug)]
pub struct Core {
    local: Ipv4Addr,
    sd_port: u16,
    find_to: SocketAddrV4,
    rows: Vec<Row>,
    multicast: Session,
    unicast: HashMap<SocketAddrV4, Session>,
    counters: Counters,
    log: VecDeque<LogEntry>,
    dropped_log: u64,
    last_error: Option<String>,
}

fn wall_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn ttl_until(now: Instant, ttl: u32) -> Option<Instant> {
    (ttl != TTL_INFINITE).then(|| now + Duration::from_secs(u64::from(ttl)))
}

impl Core {
    pub fn new(config: &SdClientConfig) -> Result<Self, Vec<String>> {
        let problems = validate_for_start(config);
        if !problems.is_empty() {
            return Err(problems);
        }
        let local: Ipv4Addr = config
            .local_ip
            .parse()
            .map_err(|_| vec!["localIp".to_string()])?;
        let group: Ipv4Addr = config
            .group
            .parse()
            .map_err(|_| vec!["group".to_string()])?;
        let rows = config
            .subscriptions
            .iter()
            .map(|s| Row {
                cfg: s.clone(),
                state: if s.enabled {
                    RowState::Searching
                } else {
                    RowState::Off
                },
                reason: if s.enabled {
                    "waiting for an offer".into()
                } else {
                    "disabled".into()
                },
                server: None,
                instance: None,
                major: None,
                offer_until: None,
                subscribed_at: None,
                ack_until: None,
                acked_at: None,
                last_find: None,
                acks: 0,
                nacks: 0,
                events: 0,
                event_bytes: 0,
                last_event: None,
            })
            .collect();
        Ok(Self {
            local,
            sd_port: config.sd_port,
            find_to: SocketAddrV4::new(group, config.sd_port),
            rows,
            multicast: Session::default(),
            unicast: HashMap::new(),
            counters: Counters::default(),
            log: VecDeque::new(),
            dropped_log: 0,
            last_error: None,
        })
    }

    fn set_state(&mut self, i: usize, to: RowState, reason: String) {
        let row = &mut self.rows[i];
        if row.state == to && row.reason == reason {
            return;
        }
        let from = row.state;
        row.state = to;
        row.reason.clone_from(&reason);
        if from == to {
            return;
        }
        if self.log.len() == LOG_CAP {
            self.log.pop_front();
            self.dropped_log += 1;
        }
        self.log.push_back(LogEntry {
            at_ms: wall_ms(),
            row: i,
            from: from.name(),
            to: to.name(),
            reason,
        });
    }

    fn unicast_out(&mut self, to: SocketAddrV4, batch: &Batch) -> Out {
        let session = self.unicast.entry(to).or_default().take();
        Out {
            to,
            bytes: sd_message(session, &batch.entries, &batch.options),
        }
    }

    /// Subscribes rows `idx` on their servers, one message per server.
    fn subscribe_rows(&mut self, now: Instant, idx: &[usize]) -> Vec<Out> {
        let mut per: Vec<(SocketAddrV4, Batch)> = Vec::new();
        for &i in idx {
            let row = &mut self.rows[i];
            let (Some(server), Some(instance), Some(major)) = (row.server, row.instance, row.major)
            else {
                continue;
            };
            let pos = per
                .iter()
                .position(|(s, _)| *s == server)
                .unwrap_or_else(|| {
                    per.push((server, Batch::default()));
                    per.len() - 1
                });
            per[pos]
                .1
                .subscribe(&row.cfg, instance, major, row.cfg.ttl, self.local);
            row.subscribed_at = Some(now);
            self.counters.subscribes_sent += 1;
        }
        per.into_iter()
            .map(|(to, b)| self.unicast_out(to, &b))
            .collect()
    }

    fn matches(cfg: &Subscription, service: u16, instance: u16, major: u8) -> bool {
        cfg.enabled
            && cfg.service_id == service
            && (cfg.instance_id == ANY_INSTANCE || cfg.instance_id == instance)
            && (cfg.major_version == ANY_MAJOR || cfg.major_version == major)
    }

    /// An SD datagram arrived from `src` (SC-004..SC-006).
    pub fn on_sd(&mut self, now: Instant, src: SocketAddrV4, datagram: &[u8]) -> Vec<Out> {
        if *src.ip() == self.local && src.port() == self.sd_port {
            return Vec::new(); // our own multicast looped back
        }
        let msg = match radeau_proto::someip::parse(datagram) {
            Ok((h, payload))
                if h.service_id == radeau_proto::someip::SD_SERVICE_ID
                    && h.method_id == radeau_proto::someip::SD_METHOD_ID =>
            {
                radeau_proto::sd::parse(payload)
            }
            _ => {
                self.counters.malformed += 1;
                return Vec::new();
            }
        };
        let Ok(msg) = msg else {
            self.counters.malformed += 1;
            return Vec::new();
        };
        self.counters.sd_received += 1;
        let mut to_subscribe = Vec::new();
        for e in &msg.entries {
            match e.entry_type {
                radeau_proto::sd::ENTRY_OFFER_SERVICE => {
                    self.counters.offers_received += 1;
                    for i in 0..self.rows.len() {
                        if !Self::matches(
                            &self.rows[i].cfg,
                            e.service_id,
                            e.instance_id,
                            e.major_version,
                        ) {
                            continue;
                        }
                        let row = &self.rows[i];
                        // A row follows one server until that offer goes away.
                        if row.server.is_some_and(|s| s.ip() != src.ip()) {
                            continue;
                        }
                        // An "any instance" row took the first instance offered
                        // there: another instance of the service must not move
                        // it, and that one's StopOffer is not this row's.
                        if row.server.is_some() && row.instance.is_some_and(|x| x != e.instance_id)
                        {
                            continue;
                        }
                        if e.ttl == 0 {
                            if row.server.is_some_and(|s| s.ip() == src.ip()) {
                                let r = &mut self.rows[i];
                                r.server = None;
                                r.offer_until = None;
                                r.ack_until = None;
                                r.last_find = None;
                                self.set_state(
                                    i,
                                    RowState::Searching,
                                    format!("StopOffer from {}", src.ip()),
                                );
                            }
                            continue;
                        }
                        let r = &mut self.rows[i];
                        r.server = Some(src);
                        r.instance = Some(e.instance_id);
                        r.major = Some(e.major_version);
                        r.offer_until = ttl_until(now, e.ttl);
                        // Acked stays acked while renewed; a Nacked row asks
                        // again quietly and moves only on the answer.
                        if !matches!(r.state, RowState::Acked | RowState::Nacked) {
                            let reason = format!("offer from {src}, Subscribe sent");
                            self.set_state(i, RowState::Subscribing, reason);
                        }
                        to_subscribe.push(i);
                    }
                }
                radeau_proto::sd::ENTRY_SUBSCRIBE_EVENTGROUP_ACK => {
                    for i in 0..self.rows.len() {
                        let row = &self.rows[i];
                        if !row.cfg.enabled
                            || row.server.is_none_or(|s| s.ip() != src.ip())
                            || row.cfg.service_id != e.service_id
                            || row.instance != Some(e.instance_id)
                            || row.cfg.eventgroup_id != e.eventgroup_id()
                        {
                            continue;
                        }
                        if e.ttl == 0 {
                            self.rows[i].nacks += 1;
                            self.rows[i].ack_until = None;
                            self.set_state(i, RowState::Nacked, format!("Nack from {}", src.ip()));
                        } else {
                            let r = &mut self.rows[i];
                            r.acks += 1;
                            r.ack_until = ttl_until(now, e.ttl);
                            r.acked_at = Some(now);
                            let ttl = if e.ttl == TTL_INFINITE {
                                "no expiry".to_string()
                            } else {
                                format!("TTL {} s", e.ttl)
                            };
                            self.set_state(
                                i,
                                RowState::Acked,
                                format!("Ack from {}, {ttl}", src.ip()),
                            );
                        }
                    }
                }
                _ => {}
            }
        }
        to_subscribe.sort_unstable();
        to_subscribe.dedup();
        self.subscribe_rows(now, &to_subscribe)
    }

    /// Timers (SC-003, SC-005, SC-006): finds, renewals, expiry.
    pub fn tick(&mut self, now: Instant) -> Vec<Out> {
        let mut out = Vec::new();
        let mut resubscribe = Vec::new();
        let mut finds: Vec<Entry> = Vec::new();
        for i in 0..self.rows.len() {
            let row = &self.rows[i];
            if row.state == RowState::Off {
                continue;
            }
            // The offer went away without a StopOffer.
            if row.server.is_some() && row.offer_until.is_some_and(|t| now >= t) {
                let r = &mut self.rows[i];
                r.server = None;
                r.offer_until = None;
                r.ack_until = None;
                r.last_find = None;
                self.set_state(i, RowState::Searching, "offer TTL ran out".into());
                continue;
            }
            let row = &self.rows[i];
            if row.state == RowState::Acked && row.ack_until.is_some_and(|t| now >= t) {
                self.set_state(
                    i,
                    RowState::Expired,
                    "TTL ran out without a renewed Ack".into(),
                );
            }
            let row = &self.rows[i];
            match row.state {
                RowState::Searching => {
                    if row
                        .last_find
                        .is_none_or(|t| now.duration_since(t) >= FIND_PERIOD)
                    {
                        let e = find_entry(
                            row.cfg.service_id,
                            row.cfg.instance_id,
                            row.cfg.major_version,
                        );
                        if !finds.contains(&e) {
                            finds.push(e);
                        }
                        self.rows[i].last_find = Some(now);
                    }
                }
                RowState::Subscribing | RowState::Expired => {
                    if row
                        .subscribed_at
                        .is_none_or(|t| now.duration_since(t) >= RESEND_AFTER)
                    {
                        resubscribe.push(i);
                    }
                }
                RowState::Acked => {
                    // Renew at half the TTL when no offer did it.
                    if row.cfg.ttl != TTL_INFINITE {
                        let half = Duration::from_millis(u64::from(row.cfg.ttl) * 500);
                        if row
                            .subscribed_at
                            .is_none_or(|t| now.duration_since(t) >= half)
                        {
                            resubscribe.push(i);
                        }
                    }
                }
                RowState::Nacked | RowState::Off => {}
            }
        }
        if !finds.is_empty() {
            self.counters.finds_sent += finds.len() as u64;
            let session = self.multicast.take();
            out.push(Out {
                to: self.find_to,
                bytes: sd_message(session, &finds, &[]),
            });
        }
        out.extend(self.subscribe_rows(now, &resubscribe));
        out
    }

    /// An event datagram arrived on `port` (SC-007). Events carry no
    /// eventgroup, so rows sharing a port and service all count it and say
    /// so (`eventsShared`).
    pub fn on_event(&mut self, now: Instant, port: u16, datagram: &[u8]) {
        let service = radeau_proto::someip::parse_cut(datagram)
            .ok()
            .map(|(h, _)| h.service_id);
        let mut hit = false;
        for r in &mut self.rows {
            if r.cfg.event_port == port
                && r.state != RowState::Off
                && service == Some(r.cfg.service_id)
            {
                r.events += 1;
                r.event_bytes += datagram.len() as u64;
                r.last_event = Some(now);
                hit = true;
            }
        }
        if !hit {
            self.counters.other_events += 1;
        }
    }

    /// StopSubscribeEventgroup for every row that holds or asked for one.
    pub fn stop(&mut self) -> Vec<Out> {
        let mut per: Vec<(SocketAddrV4, Batch)> = Vec::new();
        for i in 0..self.rows.len() {
            let row = &self.rows[i];
            let live = matches!(
                row.state,
                RowState::Subscribing | RowState::Acked | RowState::Expired
            );
            if let (true, Some(server), Some(instance), Some(major)) =
                (live, row.server, row.instance, row.major)
            {
                let pos = per
                    .iter()
                    .position(|(s, _)| *s == server)
                    .unwrap_or_else(|| {
                        per.push((server, Batch::default()));
                        per.len() - 1
                    });
                per[pos]
                    .1
                    .subscribe(&row.cfg, instance, major, 0, self.local);
                self.counters.stop_subscribes_sent += 1;
            }
            if self.rows[i].state != RowState::Off {
                self.rows[i].ack_until = None;
                self.set_state(i, RowState::Off, "client stopped".into());
            }
        }
        per.into_iter()
            .map(|(to, b)| self.unicast_out(to, &b))
            .collect()
    }

    pub fn status_rows(&self, now: Instant) -> Vec<RowStatus> {
        let secs = |t: Option<Instant>| t.map(|t| now.saturating_duration_since(t).as_secs_f64());
        self.rows
            .iter()
            .enumerate()
            .map(|(i, r)| RowStatus {
                index: i,
                name: r.cfg.name.clone(),
                service_id: format!("0x{:04X}", r.cfg.service_id),
                instance_id: format!("0x{:04X}", r.instance.unwrap_or(r.cfg.instance_id)),
                eventgroup_id: format!("0x{:04X}", r.cfg.eventgroup_id),
                major_version: r.major.unwrap_or(r.cfg.major_version),
                ttl: r.cfg.ttl,
                event_port: r.cfg.event_port,
                enabled: r.cfg.enabled,
                state: r.state.name(),
                reason: r.reason.clone(),
                server: r.server.map(|s| s.to_string()),
                acks: r.acks,
                nacks: r.nacks,
                ttl_left_s: match (r.state, r.ack_until) {
                    (RowState::Acked, Some(t)) => {
                        Some(t.saturating_duration_since(now).as_secs_f64())
                    }
                    _ => None,
                },
                acked_ago_s: secs(r.acked_at),
                events: r.events,
                events_shared: self.rows.iter().enumerate().any(|(j, o)| {
                    j != i
                        && o.cfg.enabled
                        && o.cfg.event_port == r.cfg.event_port
                        && o.cfg.service_id == r.cfg.service_id
                }),
                event_bytes: r.event_bytes,
                last_event_ago_s: secs(r.last_event),
            })
            .collect()
    }
}

// ------------------------------------------------------------------ status

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RowStatus {
    pub index: usize,
    pub name: String,
    pub service_id: String,
    /// The offered instance once one is known.
    pub instance_id: String,
    pub eventgroup_id: String,
    pub major_version: u8,
    pub ttl: u32,
    pub event_port: u16,
    pub enabled: bool,
    /// off, searching, subscribing, acked, nacked, expired.
    pub state: &'static str,
    pub reason: String,
    /// The server's SD endpoint `ip:port`.
    pub server: Option<String>,
    pub acks: u64,
    pub nacks: u64,
    /// Seconds until the Ack runs out; null without expiry or when not acked.
    pub ttl_left_s: Option<f64>,
    pub acked_ago_s: Option<f64>,
    pub events: u64,
    /// Another enabled row has the same event port and service: the count
    /// is the stream's, shared by those rows.
    pub events_shared: bool,
    pub event_bytes: u64,
    pub last_event_ago_s: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SdClientStatus {
    pub running: bool,
    pub local_ip: Option<String>,
    pub sd_port: Option<u16>,
    pub group: Option<String>,
    pub started_at_ms: Option<u64>,
    pub stopped_at_ms: Option<u64>,
    /// Socket error while running (sends keep being tried).
    pub error: Option<String>,
    pub counters: Counters,
    pub rows: Vec<RowStatus>,
    /// Transitions, newest last (at most 200 kept).
    pub log: Vec<LogEntry>,
    pub dropped_log: u64,
    /// SC-014: this run was started by a capture session and ends with it.
    pub started_by_session: bool,
    /// SC-014: why the last capture session did not start the client.
    pub session_note: Option<String>,
}

// ------------------------------------------------------------------ runner

struct Running {
    stop: Arc<AtomicBool>,
    core: Arc<Mutex<Core>>,
    thread: Option<JoinHandle<()>>,
    config: SdClientConfig,
    started_at_ms: u64,
}

#[derive(Default)]
pub struct SdClientState {
    running: Mutex<Option<Running>>,
    /// The last run's final status, readable after stop.
    last: Mutex<Option<SdClientStatus>>,
    /// SC-014: the running client was started by a capture session.
    by_session: AtomicBool,
    session_note: Mutex<Option<String>>,
}

fn open_sd_socket(local: Ipv4Addr, group: Ipv4Addr, port: u16) -> Result<UdpSocket, String> {
    use socket2::{Domain, Protocol, Socket, Type};
    let err = |what: &str, e: std::io::Error| format!("SD port {port}: {what}: {e}");
    let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))
        .map_err(|e| err("socket", e))?;
    s.set_reuse_address(true).map_err(|e| err("reuse", e))?;
    let bind = if group.is_multicast() {
        // Multicast arrives only on a socket bound to the wildcard (or the group).
        Ipv4Addr::UNSPECIFIED
    } else {
        local
    };
    s.bind(&SocketAddr::from(SocketAddrV4::new(bind, port)).into())
        .map_err(|e| err(&format!("bind {bind}"), e))?;
    if group.is_multicast() {
        s.join_multicast_v4(&group, &local)
            .map_err(|e| err(&format!("join {group} on {local}"), e))?;
        s.set_multicast_if_v4(&local)
            .map_err(|e| err("multicast interface", e))?;
        s.set_multicast_loop_v4(true)
            .map_err(|e| err("multicast loop", e))?;
    }
    s.set_nonblocking(true)
        .map_err(|e| err("non-blocking", e))?;
    Ok(s.into())
}

fn open_event_socket(local: Ipv4Addr, port: u16) -> Result<UdpSocket, String> {
    let s = UdpSocket::bind(SocketAddrV4::new(local, port))
        .map_err(|e| format!("event port {local}:{port}: {e}"))?;
    s.set_nonblocking(true)
        .map_err(|e| format!("event port {port}: {e}"))?;
    Ok(s)
}

fn send_all(sd: &UdpSocket, core: &Mutex<Core>, outs: Vec<Out>) {
    for o in outs {
        if let Err(e) = sd.send_to(&o.bytes, o.to) {
            if let Ok(mut c) = core.lock() {
                c.counters.send_errors += 1;
                c.last_error = Some(format!("send to {}: {e}", o.to));
            }
        }
    }
}

fn run(sd: &UdpSocket, events: &[(u16, UdpSocket)], core: &Mutex<Core>, stop: &AtomicBool) {
    let mut buf = vec![0u8; 65_536];
    loop {
        if stop.load(Ordering::Relaxed) {
            let outs = core.lock().map(|mut c| c.stop()).unwrap_or_default();
            send_all(sd, core, outs);
            return;
        }
        let now = Instant::now();
        loop {
            match sd.recv_from(&mut buf) {
                Ok((n, SocketAddr::V4(src))) => {
                    let outs = core
                        .lock()
                        .map(|mut c| c.on_sd(now, src, &buf[..n]))
                        .unwrap_or_default();
                    send_all(sd, core, outs);
                }
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                // ICMP port unreachable surfaces here on some systems.
                Err(e) => {
                    if let Ok(mut c) = core.lock() {
                        c.last_error = Some(format!("SD receive: {e}"));
                    }
                    break;
                }
            }
        }
        for (port, s) in events {
            while let Ok((n, _)) = s.recv_from(&mut buf) {
                if let Ok(mut c) = core.lock() {
                    c.on_event(now, *port, &buf[..n]);
                }
            }
        }
        let outs = core.lock().map(|mut c| c.tick(now)).unwrap_or_default();
        send_all(sd, core, outs);
        std::thread::sleep(POLL);
    }
}

impl SdClientState {
    pub fn is_running(&self) -> bool {
        self.running.lock().map(|r| r.is_some()).unwrap_or(false)
    }

    /// SC-003: opens the sockets (errors come back here, not later) and
    /// starts the client on `config`.
    pub fn start(&self, config: &SdClientConfig) -> Result<SdClientStatus, String> {
        let mut running = self.running.lock().map_err(|_| "sd client poisoned")?;
        if running.is_some() {
            return Err("the SD client is already running".into());
        }
        let core = Core::new(config).map_err(|p| p.join("; "))?;
        let local = core.local;
        let group: Ipv4Addr = config.group.parse().map_err(|_| "group")?;
        let sd = open_sd_socket(local, group, config.sd_port)?;
        let mut ports: Vec<u16> = config
            .subscriptions
            .iter()
            .filter(|s| s.enabled)
            .map(|s| s.event_port)
            .collect();
        ports.sort_unstable();
        ports.dedup();
        let events = ports
            .into_iter()
            .map(|p| open_event_socket(local, p).map(|s| (p, s)))
            .collect::<Result<Vec<_>, _>>()?;
        let core = Arc::new(Mutex::new(core));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let core = core.clone();
            let stop = stop.clone();
            std::thread::Builder::new()
                .name("sd-client".into())
                .spawn(move || run(&sd, &events, &core, &stop))
                .map_err(|e| format!("spawn SD client: {e}"))?
        };
        *running = Some(Running {
            stop,
            core,
            thread: Some(thread),
            config: config.clone(),
            started_at_ms: wall_ms(),
        });
        let status = Self::status_of(running.as_ref());
        drop(running);
        if let Ok(mut l) = self.last.lock() {
            *l = None;
        }
        crate::log::log(
            crate::log::Level::Info,
            "sd_client",
            "started",
            json!({ "localIp": config.local_ip, "subscriptions": config.subscriptions.len() }),
        );
        Ok(status)
    }

    /// SC-006: sends StopSubscribe, closes the sockets; the final status
    /// stays readable.
    pub fn stop(&self) -> SdClientStatus {
        let taken = self.running.lock().ok().and_then(|mut r| r.take());
        let Some(mut run) = taken else {
            return self.status();
        };
        run.stop.store(true, Ordering::Relaxed);
        if let Some(t) = run.thread.take() {
            let _ = t.join();
        }
        let mut status = Self::status_of(Some(&run));
        status.running = false;
        status.stopped_at_ms = Some(wall_ms());
        if let Ok(mut l) = self.last.lock() {
            *l = Some(status.clone());
        }
        crate::log::log(crate::log::Level::Info, "sd_client", "stopped", json!({}));
        status
    }

    fn status_of(run: Option<&Running>) -> SdClientStatus {
        let Some(run) = run else {
            return SdClientStatus::default();
        };
        let now = Instant::now();
        let Ok(core) = run.core.lock() else {
            return SdClientStatus::default();
        };
        SdClientStatus {
            running: true,
            local_ip: Some(run.config.local_ip.clone()),
            sd_port: Some(run.config.sd_port),
            group: Some(run.config.group.clone()),
            started_at_ms: Some(run.started_at_ms),
            stopped_at_ms: None,
            error: core.last_error.clone(),
            counters: core.counters.clone(),
            rows: core.status_rows(now),
            log: core.log.iter().cloned().collect(),
            dropped_log: core.dropped_log,
            started_by_session: false,
            session_note: None,
        }
    }

    pub fn status(&self) -> SdClientStatus {
        let mut status = self
            .running
            .lock()
            .ok()
            .and_then(|r| r.as_ref().map(|_| Self::status_of(r.as_ref())));
        if status.is_none() {
            status = self.last.lock().ok().and_then(|l| l.clone());
        }
        let mut status = status.unwrap_or_default();
        status.started_by_session = status.running && self.by_session.load(Ordering::Acquire);
        status.session_note = self.session_note.lock().ok().and_then(|n| n.clone());
        status
    }

    /// A start or stop asked for by the user or an agent: the run is
    /// theirs, not the capture session's.
    fn manual(&self) {
        self.by_session.store(false, Ordering::Release);
        if let Ok(mut n) = self.session_note.lock() {
            *n = None;
        }
    }
}

// ------------------------------------------------------------------ methods

pub fn is_sd_client_method(method: &str) -> bool {
    matches!(
        method,
        "sd_client_get"
            | "sd_client_set"
            | "sd_client_start"
            | "sd_client_stop"
            | "sd_client_status"
            | "sd_client_presets"
            | "sd_client_preset_save"
            | "sd_client_preset_load"
            | "sd_client_preset_delete"
            | "sd_client_preset_import"
            | "sd_client_preset_export"
            | "sd_client_options"
    )
}

fn get(state: &SdClientState, settings: &SettingsState) -> Value {
    let s = settings.get();
    json!({ "config": s.sd_client, "options": s.sd_client_options, "status": state.status() })
}

/// SC-008: the methods shared by the UI, automation and MCP. `None` for a
/// method that is not the SD client's.
pub fn dispatch(
    method: &str,
    params: Value,
    state: &SdClientState,
    settings: &SettingsState,
) -> Option<Result<Value, String>> {
    let params = if params.is_null() { json!({}) } else { params };
    let only = |keys: &[&str]| -> Result<(), String> {
        match params.as_object() {
            Some(o) => match o.keys().find(|k| !keys.contains(&k.as_str())) {
                Some(k) => Err(format!("invalid params: unknown key {k:?}")),
                None => Ok(()),
            },
            None => Err("invalid params: expected an object".into()),
        }
    };
    Some(match method {
        "sd_client_get" => only(&[]).map(|()| get(state, settings)),
        "sd_client_status" => {
            only(&[]).and_then(|()| serde_json::to_value(state.status()).map_err(|e| e.to_string()))
        }
        "sd_client_set" => only(&["config"]).and_then(|()| {
            let Some(v) = params.get("config") else {
                return Err("invalid params: config is required".into());
            };
            let config =
                parse_config(v).map_err(|p| format!("invalid params: {}", p.join("; ")))?;
            if state.is_running() {
                return Err("stop the SD client before changing its subscriptions".into());
            }
            settings.update(|s| s.sd_client = config)?;
            Ok(get(state, settings))
        }),
        "sd_client_start" => only(&[]).and_then(|()| {
            state.start(&settings.get().sd_client)?;
            state.manual();
            serde_json::to_value(state.status()).map_err(|e| e.to_string())
        }),
        "sd_client_stop" => only(&[]).and_then(|()| {
            state.stop();
            state.manual();
            serde_json::to_value(state.status()).map_err(|e| e.to_string())
        }),
        "sd_client_presets" => only(&[]).and_then(|()| {
            Ok(json!({
                "presets": presets::list(settings)?,
                "default": settings.get().sd_client_options.default_preset,
            }))
        }),
        "sd_client_preset_save" => only(&["name", "overwrite"]).and_then(|()| {
            let info = presets::save(
                settings,
                str_param(&params, "name")?,
                bool_param(&params, "overwrite")?,
            )?;
            serde_json::to_value(info).map_err(|e| e.to_string())
        }),
        "sd_client_preset_load" => only(&["name"]).and_then(|()| {
            if state.is_running() {
                return Err("stop the SD client before loading a subscription set".into());
            }
            presets::load(settings, str_param(&params, "name")?)?;
            Ok(get(state, settings))
        }),
        "sd_client_preset_delete" => only(&["name"]).and_then(|()| {
            presets::delete(settings, str_param(&params, "name")?)?;
            Ok(json!({ "deleted": true }))
        }),
        "sd_client_preset_import" => only(&["path", "name", "overwrite"]).and_then(|()| {
            let name = opt_str_param(&params, "name")?;
            let info = presets::import(
                settings,
                str_param(&params, "path")?,
                name,
                bool_param(&params, "overwrite")?,
            )?;
            serde_json::to_value(info).map_err(|e| e.to_string())
        }),
        "sd_client_preset_export" => only(&["name", "path"]).and_then(|()| {
            presets::export(
                settings,
                opt_str_param(&params, "name")?,
                str_param(&params, "path")?,
            )
        }),
        "sd_client_options" => only(&["startWithSession", "defaultPreset"]).and_then(|()| {
            let start = match params.get("startWithSession") {
                None => None,
                Some(Value::Bool(b)) => Some(*b),
                Some(_) => {
                    return Err("invalid params: startWithSession must be true or false".into())
                }
            };
            let default = match params.get("defaultPreset") {
                None => None,
                Some(Value::Null) => Some(None),
                Some(Value::String(n)) => Some(Some(n.clone())),
                Some(_) => {
                    return Err("invalid params: defaultPreset must be a set name or null".into())
                }
            };
            let options = presets::set_options(settings, start, default)?;
            serde_json::to_value(options).map_err(|e| e.to_string())
        }),
        _ => return None,
    })
}

fn str_param<'a>(params: &'a Value, key: &str) -> Result<&'a str, String> {
    params
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("invalid params: {key} is required (a string)"))
}

fn opt_str_param<'a>(params: &'a Value, key: &str) -> Result<Option<&'a str>, String> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s)),
        Some(_) => Err(format!("invalid params: {key} must be a string")),
    }
}

fn bool_param(params: &Value, key: &str) -> Result<bool, String> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(format!("invalid params: {key} must be true or false")),
    }
}

/// The UI's door to the same methods (Protocols › SOME/IP-SD › Subscriptions).
pub async fn sd_client_call(
    app: crate::host::Engine,
    method: String,
    params: Option<Value>,
) -> Result<Value, String> {
    crate::host::spawn_blocking(move || {
        let state = app.state::<SdClientState>();
        let settings = app.state::<SettingsState>();
        dispatch(&method, params.unwrap_or(Value::Null), &state, &settings)
            .unwrap_or_else(|| Err(format!("unknown SD client method {method:?}")))
    })
    .await?
}

pub mod presets;
pub use presets::SdClientOptions;

#[cfg(test)]
mod tests;
