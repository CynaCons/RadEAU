//! SD-002, SD-004, SD-005, NV-002: the passive SOME/IP-SD state machine.
//!
//! Built only from the SD messages RadEAU observes (SD-005) — live, frame by
//! frame beside the topology, or from a whole capture file — never from the
//! simulator's own state:
//!
//! - Service instance, keyed by (service, instance, server IPv4): `up` on an
//!   Offer with TTL > 0, with a TTL countdown restarted by every offer;
//!   `down` when the TTL runs out without a re-offer (SD-002), on a StopOffer
//!   (TTL 0), or when its server reboots.
//! - Subscription, keyed by (service, instance, eventgroup, client IPv4):
//!   `requested` on Subscribe, `acked` on SubscribeAck (TTL countdown from
//!   the Ack), `nacked` on a SubscribeAck with TTL 0, `expired` when its TTL
//!   runs out or its service is stopped, `stopped` on a StopSubscribe.
//!   Renewals of an acked (or retries of a nacked) subscription are not
//!   transitions.
//! - Reboot (SD-004), per sender and channel (multicast / unicast): the
//!   reboot flag rising, or staying set while the SD session id does not
//!   increase. Everything learnt from that sender — its offers and every
//!   subscription it is client or server of — is discarded, then relearnt
//!   from the messages that follow.
//!
//! Every state change is a transition carrying the frame that caused it (for
//! a TTL expiry, the last offer or Ack whose TTL ran out), so the UI can open
//! it in the Trace (NV-002). Time is the frames' own time (seconds from the
//! session's first frame); a live snapshot extrapolates past the last frame
//! with the wall clock, so silence still counts down.
//!
//! Bounded: 256 service instances, 1,024 subscriptions, 1,024 senders, the
//! newest 512 transitions; anything past a cap is counted.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::time::Instant;

use radeau_catalog::Catalog;
use radeau_proto::{sd, someip};
use serde::{Deserialize, Serialize};

use crate::{codes::PROTO_SD, frame::GenFrame};

pub const MAX_SERVICES: usize = 256;
pub const MAX_SUBSCRIPTIONS: usize = 1024;
const MAX_SENDERS: usize = 1024;
pub const MAX_TRANSITIONS: usize = 512;
/// TTL 0xFFFFFF means "until the next reboot".
const TTL_FOREVER: u32 = 0x00ff_ffff;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ServiceState {
    Up,
    Down,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SubscriptionState {
    Requested,
    Acked,
    Nacked,
    Expired,
    Stopped,
}

impl ServiceState {
    fn label(self) -> &'static str {
        match self {
            Self::Up => "up",
            Self::Down => "down",
        }
    }
}

impl SubscriptionState {
    fn label(self) -> &'static str {
        match self {
            Self::Requested => "requested",
            Self::Acked => "acked",
            Self::Nacked => "nacked",
            Self::Expired => "expired",
            Self::Stopped => "stopped",
        }
    }
}

type ServiceKey = (u16, u16, u32);
type SubscriptionKey = (u16, u16, u16, u32);

#[derive(Debug, Clone)]
struct ServiceAcc {
    major: u8,
    minor: u32,
    ttl: u32,
    state: ServiceState,
    reason: &'static str,
    since_s: f64,
    last_offer_s: f64,
    expiry_s: f64,
    offers: u64,
    frame_idx: u64,
}

#[derive(Debug, Clone)]
struct SubscriptionAcc {
    server: u32,
    state: SubscriptionState,
    reason: &'static str,
    since_s: f64,
    expiry_s: f64,
    frame_idx: u64,
}

#[derive(Debug, Clone, Copy)]
struct SenderAcc {
    session: u16,
    reboot: bool,
}

#[derive(Debug, Clone)]
struct TransitionAcc {
    t_s: f64,
    frame_idx: u64,
    service: u16,
    instance: u16,
    eventgroup: Option<u16>,
    server: u32,
    client: Option<u32>,
    from: Option<&'static str>,
    to: &'static str,
    reason: &'static str,
}

#[derive(Debug, Clone, Default)]
pub struct SdModel {
    services: BTreeMap<ServiceKey, ServiceAcc>,
    subscriptions: BTreeMap<SubscriptionKey, SubscriptionAcc>,
    senders: HashMap<(u32, bool), SenderAcc>,
    transitions: VecDeque<TransitionAcc>,
    dropped_transitions: u64,
    dropped_keys: u64,
    messages: u64,
    reboots: u64,
    last_t_s: f64,
    next_expiry_s: f64,
    last_wall: Option<Instant>,
}

/// One service instance row of [`SdSnapshot`].
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SdServiceRow {
    pub service: u16,
    pub instance: u16,
    pub name: Option<String>,
    pub server: String,
    pub server_name: Option<String>,
    pub major: u8,
    pub minor: u32,
    pub state: ServiceState,
    pub reason: String,
    /// The TTL of the last offer, seconds.
    pub ttl_s: u32,
    /// Seconds left before the service is declared down; `None` when down
    /// or offered "forever".
    pub ttl_remaining_s: Option<f64>,
    pub since_s: f64,
    pub last_offer_s: f64,
    pub offers: u64,
    /// The frame of the last offer or StopOffer.
    pub frame_idx: u64,
}

/// One subscription row of [`SdSnapshot`].
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SdSubscriptionRow {
    pub service: u16,
    pub instance: u16,
    pub eventgroup: u16,
    pub name: Option<String>,
    pub client: String,
    pub client_name: Option<String>,
    pub server: String,
    pub server_name: Option<String>,
    pub state: SubscriptionState,
    pub reason: String,
    pub ttl_remaining_s: Option<f64>,
    pub since_s: f64,
    pub frame_idx: u64,
}

/// NV-002: one state change and the frame that caused it.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SdTransition {
    pub t_s: f64,
    pub frame_idx: u64,
    pub service: u16,
    pub instance: u16,
    pub eventgroup: Option<u16>,
    pub name: Option<String>,
    pub server: String,
    pub client: Option<String>,
    pub from: Option<String>,
    pub to: String,
    pub reason: String,
}

/// `sd_state` result: the state machine at `now_s`.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SdSnapshot {
    /// "ring" (the current or last session) or "file".
    pub source: String,
    /// The file the model was built from (frame indices count its frames
    /// from 0).
    pub path: Option<String>,
    /// Whether `now_s` runs on with the wall clock (a live session).
    pub live: bool,
    pub now_s: f64,
    /// SD messages observed.
    pub messages: u64,
    pub reboots: u64,
    pub services: Vec<SdServiceRow>,
    pub subscriptions: Vec<SdSubscriptionRow>,
    /// Oldest first, the newest [`MAX_TRANSITIONS`].
    pub transitions: Vec<SdTransition>,
    pub dropped_transitions: u64,
    pub dropped_keys: u64,
}

/// `sd_state` parameters: the live session's model, or one built from a
/// whole capture file.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SdStateParams {
    pub path: Option<String>,
}

fn expiry(t_s: f64, ttl: u32) -> f64 {
    if ttl >= TTL_FOREVER {
        f64::INFINITY
    } else {
        t_s + f64::from(ttl)
    }
}

fn is_multicast(ip: u32) -> bool {
    (ip >> 28) == 0xe || ip == u32::MAX
}

impl SdModel {
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// The frames' time of the last observation, seconds.
    pub fn last_t_s(&self) -> f64 {
        self.last_t_s
    }

    /// Wall-clock seconds since the last observed SD message, if any.
    pub fn wall_since_last(&self) -> Option<f64> {
        self.last_wall.map(|at| at.elapsed().as_secs_f64())
    }

    /// Folds one classified frame (live ring or file) into the model.
    pub fn observe(&mut self, frame: &GenFrame, wire: &[u8]) {
        if !frame.bus.is_ethernet() {
            return; // CN-001
        }
        if frame.t_s > self.last_t_s {
            self.advance(frame.t_s);
        }
        if frame.proto != PROTO_SD {
            return;
        }
        let Some(message) = wire.get(usize::from(frame.payload_off)..) else {
            return;
        };
        self.observe_message(frame.t_s, frame.idx, frame.src_ip, frame.dst_ip, message);
    }

    /// Folds one SOME/IP-SD message (SOME/IP header included) sent from
    /// `src_ip` to `dst_ip` at `t_s` in frame `idx`.
    pub fn observe_message(&mut self, t_s: f64, idx: u64, src_ip: u32, dst_ip: u32, msg: &[u8]) {
        let Ok((header, body)) = someip::parse(msg) else {
            return;
        };
        if header.service_id != someip::SD_SERVICE_ID {
            return;
        }
        let Ok(message) = sd::parse(body) else {
            return;
        };
        self.advance(t_s);
        self.last_wall = Some(Instant::now());
        self.messages += 1;

        // SD-004: reboot detection per sender and channel.
        let reboot_flag = message.flags & sd::FLAG_REBOOT != 0;
        let channel = (src_ip, is_multicast(dst_ip));
        let previous = self.senders.get(&channel).copied();
        let rebooted = previous
            .is_some_and(|prev| reboot_flag && (!prev.reboot || header.session_id <= prev.session));
        if previous.is_some() || self.senders.len() < MAX_SENDERS {
            self.senders.insert(
                channel,
                SenderAcc {
                    session: header.session_id,
                    reboot: reboot_flag,
                },
            );
        } else {
            self.dropped_keys += 1;
        }
        if rebooted {
            self.discard_sender(src_ip, t_s, idx);
            // One reboot, one detection: the sender's other channel starts
            // afresh instead of reporting the same reboot again.
            self.senders
                .retain(|(ip, multicast), _| *ip != src_ip || *multicast == channel.1);
        }

        for entry in &message.entries {
            match entry.entry_type {
                sd::ENTRY_OFFER_SERVICE => self.offer(entry, src_ip, t_s, idx),
                sd::ENTRY_SUBSCRIBE_EVENTGROUP => self.subscribe(entry, src_ip, dst_ip, t_s, idx),
                sd::ENTRY_SUBSCRIBE_EVENTGROUP_ACK => self.ack(entry, src_ip, dst_ip, t_s, idx),
                _ => {}
            }
        }
    }

    fn push(&mut self, transition: TransitionAcc) {
        if self.transitions.len() >= MAX_TRANSITIONS {
            self.transitions.pop_front();
            self.dropped_transitions += 1;
        }
        self.transitions.push_back(transition);
    }

    fn offer(&mut self, entry: &sd::SdEntry, server: u32, t_s: f64, idx: u64) {
        let key = (entry.service_id, entry.instance_id, server);
        if entry.ttl == 0 {
            // StopOffer: down now, its subscriptions end with it.
            let Some(acc) = self.services.get_mut(&key) else {
                return;
            };
            acc.frame_idx = idx;
            if acc.state == ServiceState::Up {
                acc.state = ServiceState::Down;
                acc.reason = "StopOffer";
                acc.since_s = t_s;
                acc.expiry_s = f64::INFINITY;
                self.push(TransitionAcc {
                    t_s,
                    frame_idx: idx,
                    service: key.0,
                    instance: key.1,
                    eventgroup: None,
                    server,
                    client: None,
                    from: Some("up"),
                    to: "down",
                    reason: "StopOffer",
                });
            }
            // Only this instance's subscriptions (a key range, not a scan of
            // all 1,024 per StopOffer entry).
            let ended: Vec<SubscriptionKey> = self
                .subscriptions
                .range((key.0, key.1, 0, 0)..=(key.0, key.1, u16::MAX, u32::MAX))
                .filter(|(_, sub)| {
                    sub.server == server
                        && matches!(
                            sub.state,
                            SubscriptionState::Requested | SubscriptionState::Acked
                        )
                })
                .map(|(k, _)| *k)
                .collect();
            for k in ended {
                self.set_subscription(k, SubscriptionState::Expired, "StopOffer", t_s, idx);
            }
            return;
        }
        if !self.services.contains_key(&key) && self.services.len() >= MAX_SERVICES {
            self.dropped_keys += 1;
            return;
        }
        let acc = self.services.entry(key).or_insert_with(|| ServiceAcc {
            major: entry.major_version,
            minor: entry.minor_version,
            ttl: entry.ttl,
            state: ServiceState::Down,
            reason: "",
            since_s: t_s,
            last_offer_s: t_s,
            expiry_s: f64::INFINITY,
            offers: 0,
            frame_idx: idx,
        });
        acc.major = entry.major_version;
        acc.minor = entry.minor_version;
        acc.ttl = entry.ttl;
        acc.offers += 1;
        acc.last_offer_s = t_s;
        acc.expiry_s = expiry(t_s, entry.ttl);
        acc.frame_idx = idx;
        let fresh = acc.offers == 1;
        if acc.state != ServiceState::Up {
            acc.state = ServiceState::Up;
            acc.reason = "Offer";
            acc.since_s = t_s;
            self.push(TransitionAcc {
                t_s,
                frame_idx: idx,
                service: key.0,
                instance: key.1,
                eventgroup: None,
                server,
                client: None,
                from: (!fresh).then_some("down"),
                to: "up",
                reason: "Offer",
            });
        }
        self.next_expiry_s = self.next_expiry_s.min(expiry(t_s, entry.ttl));
    }

    fn subscribe(&mut self, entry: &sd::SdEntry, client: u32, server: u32, t_s: f64, idx: u64) {
        let key = (
            entry.service_id,
            entry.instance_id,
            entry.eventgroup_id(),
            client,
        );
        if entry.ttl == 0 {
            if self.subscriptions.contains_key(&key) {
                self.set_subscription(key, SubscriptionState::Stopped, "StopSubscribe", t_s, idx);
            }
            return;
        }
        let state = self.subscriptions.get(&key).map(|sub| sub.state);
        match state {
            // A renewal (or a retry of a refused one) is not a transition.
            Some(SubscriptionState::Acked | SubscriptionState::Nacked) => {}
            Some(SubscriptionState::Requested) => {}
            _ => {
                if state.is_none() && self.subscriptions.len() >= MAX_SUBSCRIPTIONS {
                    self.dropped_keys += 1;
                    return;
                }
                self.subscriptions
                    .entry(key)
                    .or_insert_with(|| SubscriptionAcc {
                        server,
                        state: SubscriptionState::Requested,
                        reason: "",
                        since_s: t_s,
                        expiry_s: f64::INFINITY,
                        frame_idx: idx,
                    });
                self.set_subscription(key, SubscriptionState::Requested, "Subscribe", t_s, idx);
                if let Some(sub) = self.subscriptions.get_mut(&key) {
                    sub.expiry_s = expiry(t_s, entry.ttl);
                    self.next_expiry_s = self.next_expiry_s.min(sub.expiry_s);
                }
            }
        }
        if let Some(sub) = self.subscriptions.get_mut(&key) {
            sub.server = server;
        }
    }

    fn ack(&mut self, entry: &sd::SdEntry, server: u32, client: u32, t_s: f64, idx: u64) {
        let key = (
            entry.service_id,
            entry.instance_id,
            entry.eventgroup_id(),
            client,
        );
        if !self.subscriptions.contains_key(&key) {
            // Attached after the Subscribe: the Ack alone says enough.
            if self.subscriptions.len() >= MAX_SUBSCRIPTIONS {
                self.dropped_keys += 1;
                return;
            }
            self.subscriptions.insert(
                key,
                SubscriptionAcc {
                    server,
                    state: SubscriptionState::Requested,
                    reason: "",
                    since_s: t_s,
                    expiry_s: f64::INFINITY,
                    frame_idx: idx,
                },
            );
        }
        if entry.is_nack() {
            self.set_subscription(key, SubscriptionState::Nacked, "SubscribeNack", t_s, idx);
            if let Some(sub) = self.subscriptions.get_mut(&key) {
                sub.expiry_s = f64::INFINITY;
            }
            return;
        }
        self.set_subscription(key, SubscriptionState::Acked, "SubscribeAck", t_s, idx);
        if let Some(sub) = self.subscriptions.get_mut(&key) {
            sub.server = server;
            sub.expiry_s = expiry(t_s, entry.ttl);
            sub.frame_idx = idx;
            self.next_expiry_s = self.next_expiry_s.min(sub.expiry_s);
        }
    }

    fn set_subscription(
        &mut self,
        key: SubscriptionKey,
        to: SubscriptionState,
        reason: &'static str,
        t_s: f64,
        idx: u64,
    ) {
        let Some(sub) = self.subscriptions.get_mut(&key) else {
            return;
        };
        let from = sub.state;
        let new = sub.reason.is_empty();
        if from == to && !new {
            return;
        }
        sub.state = to;
        sub.reason = reason;
        sub.since_s = t_s;
        sub.frame_idx = idx;
        if !matches!(to, SubscriptionState::Requested | SubscriptionState::Acked) {
            sub.expiry_s = f64::INFINITY;
        }
        let server = sub.server;
        self.push(TransitionAcc {
            t_s,
            frame_idx: idx,
            service: key.0,
            instance: key.1,
            eventgroup: Some(key.2),
            server,
            client: Some(key.3),
            from: (!new).then_some(from.label()),
            to: to.label(),
            reason,
        });
    }

    /// SD-004: forgets what `sender` offered and every subscription it is
    /// client or server of.
    fn discard_sender(&mut self, sender: u32, t_s: f64, idx: u64) {
        self.reboots += 1;
        let services: Vec<ServiceKey> = self
            .services
            .keys()
            .filter(|key| key.2 == sender)
            .copied()
            .collect();
        for key in services {
            if let Some(acc) = self.services.remove(&key) {
                self.push(TransitionAcc {
                    t_s,
                    frame_idx: idx,
                    service: key.0,
                    instance: key.1,
                    eventgroup: None,
                    server: sender,
                    client: None,
                    from: Some(acc.state.label()),
                    to: "discarded",
                    reason: "reboot",
                });
            }
        }
        let subscriptions: Vec<SubscriptionKey> = self
            .subscriptions
            .iter()
            .filter(|(key, sub)| key.3 == sender || sub.server == sender)
            .map(|(key, _)| *key)
            .collect();
        for key in subscriptions {
            if let Some(sub) = self.subscriptions.remove(&key) {
                self.push(TransitionAcc {
                    t_s,
                    frame_idx: idx,
                    service: key.0,
                    instance: key.1,
                    eventgroup: Some(key.2),
                    server: sub.server,
                    client: Some(key.3),
                    from: Some(sub.state.label()),
                    to: "discarded",
                    reason: "reboot",
                });
            }
        }
    }

    /// SD-002: runs the TTL clocks up to `t_s`; whatever was not renewed in
    /// time goes down (or expires) at its own expiry time.
    pub fn advance(&mut self, t_s: f64) {
        if t_s > self.last_t_s {
            self.last_t_s = t_s;
        }
        if t_s < self.next_expiry_s {
            return;
        }
        let mut due: Vec<(f64, Option<ServiceKey>, Option<SubscriptionKey>)> = Vec::new();
        for (key, acc) in &self.services {
            if acc.state == ServiceState::Up && acc.expiry_s <= t_s {
                due.push((acc.expiry_s, Some(*key), None));
            }
        }
        for (key, sub) in &self.subscriptions {
            if matches!(
                sub.state,
                SubscriptionState::Requested | SubscriptionState::Acked
            ) && sub.expiry_s <= t_s
            {
                due.push((sub.expiry_s, None, Some(*key)));
            }
        }
        due.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (at, service, subscription) in due {
            if let Some(key) = service {
                let Some(acc) = self.services.get_mut(&key) else {
                    continue;
                };
                acc.state = ServiceState::Down;
                acc.reason = "TTL expired";
                acc.since_s = at;
                let idx = acc.frame_idx;
                self.push(TransitionAcc {
                    t_s: at,
                    frame_idx: idx,
                    service: key.0,
                    instance: key.1,
                    eventgroup: None,
                    server: key.2,
                    client: None,
                    from: Some("up"),
                    to: "down",
                    reason: "TTL expired",
                });
            }
            if let Some(key) = subscription {
                let idx = self.subscriptions.get(&key).map_or(0, |sub| sub.frame_idx);
                self.set_subscription(key, SubscriptionState::Expired, "TTL expired", at, idx);
            }
        }
        self.next_expiry_s = self
            .services
            .values()
            .filter(|acc| acc.state == ServiceState::Up)
            .map(|acc| acc.expiry_s)
            .chain(
                self.subscriptions
                    .values()
                    .filter(|sub| {
                        matches!(
                            sub.state,
                            SubscriptionState::Requested | SubscriptionState::Acked
                        )
                    })
                    .map(|sub| sub.expiry_s),
            )
            .fold(f64::INFINITY, f64::min);
    }

    /// The state machine as it stands at `now_s` (never earlier than the
    /// last observation). `names` maps IPv4 addresses to endpoint names.
    pub fn snapshot(
        &self,
        now_s: f64,
        catalog: Option<&Catalog>,
        names: &HashMap<u32, String>,
    ) -> SdSnapshot {
        let mut model = self.clone();
        let now_s = now_s.max(model.last_t_s);
        model.advance(now_s);
        let service_name = |id: u16| {
            catalog.and_then(|catalog| {
                catalog
                    .services
                    .iter()
                    .find(|service| service.service_id == id)
                    .map(|service| service.name.clone())
            })
        };
        let remaining = |active: bool, expiry_s: f64| {
            (active && expiry_s.is_finite()).then(|| (expiry_s - now_s).max(0.0))
        };
        SdSnapshot {
            source: "ring".into(),
            path: None,
            live: false,
            now_s,
            messages: model.messages,
            reboots: model.reboots,
            services: model
                .services
                .iter()
                .map(|(key, acc)| SdServiceRow {
                    service: key.0,
                    instance: key.1,
                    name: service_name(key.0),
                    server: ipv4(key.2),
                    server_name: names.get(&key.2).cloned(),
                    major: acc.major,
                    minor: acc.minor,
                    state: acc.state,
                    reason: acc.reason.into(),
                    ttl_s: acc.ttl,
                    ttl_remaining_s: remaining(acc.state == ServiceState::Up, acc.expiry_s),
                    since_s: acc.since_s,
                    last_offer_s: acc.last_offer_s,
                    offers: acc.offers,
                    frame_idx: acc.frame_idx,
                })
                .collect(),
            subscriptions: model
                .subscriptions
                .iter()
                .map(|(key, sub)| SdSubscriptionRow {
                    service: key.0,
                    instance: key.1,
                    eventgroup: key.2,
                    name: service_name(key.0),
                    client: ipv4(key.3),
                    client_name: names.get(&key.3).cloned(),
                    server: ipv4(sub.server),
                    server_name: names.get(&sub.server).cloned(),
                    state: sub.state,
                    reason: sub.reason.into(),
                    ttl_remaining_s: remaining(
                        matches!(
                            sub.state,
                            SubscriptionState::Requested | SubscriptionState::Acked
                        ),
                        sub.expiry_s,
                    ),
                    since_s: sub.since_s,
                    frame_idx: sub.frame_idx,
                })
                .collect(),
            transitions: model
                .transitions
                .iter()
                .map(|t| SdTransition {
                    t_s: t.t_s,
                    frame_idx: t.frame_idx,
                    service: t.service,
                    instance: t.instance,
                    eventgroup: t.eventgroup,
                    name: service_name(t.service),
                    server: ipv4(t.server),
                    client: t.client.map(ipv4),
                    from: t.from.map(str::to_string),
                    to: t.to.into(),
                    reason: t.reason.into(),
                })
                .collect(),
            dropped_transitions: model.dropped_transitions,
            dropped_keys: model.dropped_keys,
        }
    }
}

fn ipv4(value: u32) -> String {
    let b = value.to_be_bytes();
    format!("{}.{}.{}.{}", b[0], b[1], b[2], b[3])
}

/// NV-002: the `sd_state` entry point for the desktop shell.
pub fn sd_state(
    capture: crate::host::State<'_, crate::capture::CaptureState>,
    catalog: crate::host::State<'_, crate::catalog::CatalogState>,
    params: SdStateParams,
) -> Result<SdSnapshot, String> {
    catalog.with_active(|active| capture.sd_state(&params, active))
}

/// NV-002: builds the model from a whole capture file (frame indices count
/// the file's frames from 0) and reports it at the file's last frame.
pub fn from_file(
    path: &str,
    catalog: Option<&Catalog>,
    names: &HashMap<u32, String>,
) -> Result<SdSnapshot, String> {
    let mut model = SdModel::default();
    crate::analysis::for_each_file_frame(path, |frame, wire| model.observe(frame, wire))?;
    let mut snapshot = model.snapshot(model.last_t_s, catalog, names);
    snapshot.source = "file".into();
    snapshot.path = Some(path.to_string());
    Ok(snapshot)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAM: u32 = u32::from_be_bytes([10, 42, 0, 11]);
    const FUSION: u32 = u32::from_be_bytes([10, 42, 0, 20]);
    const GROUP: u32 = u32::from_be_bytes([224, 244, 224, 245]);

    fn message(flags: u8, session: u16, entries: &[sd::SdEntry]) -> Vec<u8> {
        let mut body = Vec::new();
        sd::build_entries(flags, entries, &mut body);
        let mut out = Vec::new();
        someip::build(
            &someip::SomeIpHeader {
                service_id: someip::SD_SERVICE_ID,
                method_id: someip::SD_METHOD_ID,
                length: 0,
                client_id: 0,
                session_id: session,
                protocol_version: 1,
                interface_version: 1,
                message_type: someip::MSG_NOTIFICATION,
                return_code: 0,
            },
            &body,
            &mut out,
        );
        out
    }

    fn offer(ttl: u32) -> sd::SdEntry {
        sd::SdEntry {
            entry_type: sd::ENTRY_OFFER_SERVICE,
            service_id: 0x1101,
            instance_id: 1,
            major_version: 1,
            ttl,
            minor_version: 0,
        }
    }

    fn eventgroup(entry_type: u8, ttl: u32, eg: u16) -> sd::SdEntry {
        sd::SdEntry::eventgroup(entry_type, 0x1101, 1, 1, ttl, eg)
    }

    fn snap(model: &SdModel, now: f64) -> SdSnapshot {
        model.snapshot(now, None, &HashMap::new())
    }

    // SD-002: no re-offer within the TTL takes the service down at
    // last offer + TTL, linked to that offer's frame; a re-offer brings it back.
    #[test]
    fn ttl_expiry_takes_a_service_down_sd_002() {
        let mut m = SdModel::default();
        for (i, t) in [0.0, 1.0, 2.0].into_iter().enumerate() {
            m.observe_message(
                t,
                i as u64,
                CAM,
                GROUP,
                &message(0xc0, i as u16 + 1, &[offer(3)]),
            );
        }
        let s = snap(&m, 4.5);
        assert_eq!(s.services[0].state, ServiceState::Up);
        assert_eq!(s.services[0].ttl_remaining_s, Some(0.5));
        let s = snap(&m, 5.0);
        assert_eq!(s.services[0].state, ServiceState::Down);
        assert_eq!(s.services[0].reason, "TTL expired");
        let last = s.transitions.last().unwrap();
        assert_eq!(
            (last.t_s, last.frame_idx, last.to.as_str()),
            (5.0, 2, "down")
        );
        // The snapshot is a copy: the model itself still says up.
        assert_eq!(snap(&m, 2.0).services[0].state, ServiceState::Up);
        m.observe_message(9.0, 9, CAM, GROUP, &message(0xc0, 4, &[offer(3)]));
        let s = snap(&m, 9.0);
        assert_eq!(s.services[0].state, ServiceState::Up);
        let tos: Vec<_> = s.transitions.iter().map(|t| t.to.as_str()).collect();
        assert_eq!(tos, ["up", "down", "up"]);
    }

    // SD-002: a StopOffer takes the service down at once and ends its
    // acknowledged subscriptions.
    #[test]
    fn stop_offer_is_down_now_sd_002() {
        let mut m = SdModel::default();
        m.observe_message(0.0, 0, CAM, GROUP, &message(0xc0, 1, &[offer(3)]));
        m.observe_message(
            0.001,
            1,
            FUSION,
            CAM,
            &message(0xc0, 1, &[eventgroup(sd::ENTRY_SUBSCRIBE_EVENTGROUP, 3, 1)]),
        );
        m.observe_message(
            0.002,
            2,
            CAM,
            FUSION,
            &message(
                0xc0,
                2,
                &[eventgroup(sd::ENTRY_SUBSCRIBE_EVENTGROUP_ACK, 3, 1)],
            ),
        );
        assert_eq!(
            snap(&m, 0.5).subscriptions[0].state,
            SubscriptionState::Acked
        );
        m.observe_message(0.6, 3, CAM, GROUP, &message(0xc0, 3, &[offer(0)]));
        let s = snap(&m, 0.6);
        assert_eq!(s.services[0].state, ServiceState::Down);
        assert_eq!(s.services[0].reason, "StopOffer");
        assert_eq!(s.services[0].frame_idx, 3);
        assert_eq!(s.subscriptions[0].state, SubscriptionState::Expired);
        assert_eq!(s.subscriptions[0].reason, "StopOffer");
    }

    // SD-003 / NV-002: requested -> acked, renewals are no transitions, a
    // Nack is an error state, an unrenewed Ack expires.
    #[test]
    fn subscription_states_and_transitions_nv_002() {
        let mut m = SdModel::default();
        let subscribe = |session, eg| {
            message(
                0xc0,
                session,
                &[eventgroup(sd::ENTRY_SUBSCRIBE_EVENTGROUP, 3, eg)],
            )
        };
        m.observe_message(0.0, 0, FUSION, CAM, &subscribe(1, 1));
        assert_eq!(
            snap(&m, 0.0).subscriptions[0].state,
            SubscriptionState::Requested
        );
        m.observe_message(
            0.001,
            1,
            CAM,
            FUSION,
            &message(
                0xc0,
                2,
                &[eventgroup(sd::ENTRY_SUBSCRIBE_EVENTGROUP_ACK, 3, 1)],
            ),
        );
        m.observe_message(1.0, 2, FUSION, CAM, &subscribe(2, 1));
        m.observe_message(
            1.001,
            3,
            CAM,
            FUSION,
            &message(
                0xc0,
                3,
                &[eventgroup(sd::ENTRY_SUBSCRIBE_EVENTGROUP_ACK, 3, 1)],
            ),
        );
        m.observe_message(1.0, 4, FUSION, CAM, &subscribe(3, 2));
        m.observe_message(
            1.002,
            5,
            CAM,
            FUSION,
            &message(
                0xc0,
                4,
                &[eventgroup(sd::ENTRY_SUBSCRIBE_EVENTGROUP_ACK, 0, 2)],
            ),
        );
        let s = snap(&m, 2.0);
        assert_eq!(s.subscriptions[0].state, SubscriptionState::Acked);
        assert_eq!(s.subscriptions[0].frame_idx, 3);
        assert_eq!(s.subscriptions[1].state, SubscriptionState::Nacked);
        assert_eq!(s.subscriptions[1].reason, "SubscribeNack");
        let path: Vec<_> = s
            .transitions
            .iter()
            .map(|t| (t.frame_idx, t.from.clone(), t.to.clone()))
            .collect();
        assert_eq!(
            path,
            [
                (0, None, "requested".to_string()),
                (1, Some("requested".to_string()), "acked".to_string()),
                (4, None, "requested".to_string()),
                (5, Some("requested".to_string()), "nacked".to_string()),
            ]
        );
        let s = snap(&m, 4.001);
        assert_eq!(s.subscriptions[0].state, SubscriptionState::Expired);
        assert_eq!(s.subscriptions[1].state, SubscriptionState::Nacked);
    }

    // SD-004: the reboot flag rising, or a session id regression while it is
    // set, discards the sender's services and subscriptions; they are
    // relearnt from what follows.
    #[test]
    fn reboot_by_flag_and_session_regression_sd_004() {
        let mut m = SdModel::default();
        m.observe_message(0.0, 0, CAM, GROUP, &message(0xc0, 10, &[offer(3)]));
        m.observe_message(
            0.0,
            1,
            CAM,
            FUSION,
            &message(
                0xc0,
                11,
                &[eventgroup(sd::ENTRY_SUBSCRIBE_EVENTGROUP_ACK, 3, 1)],
            ),
        );
        // Increasing session with the flag set: no reboot.
        m.observe_message(1.0, 2, CAM, GROUP, &message(0xc0, 12, &[offer(3)]));
        assert_eq!(snap(&m, 1.0).reboots, 0);
        // Regression with the flag set: reboot.
        m.observe_message(2.0, 3, CAM, GROUP, &message(0xc0, 1, &[offer(3)]));
        let s = snap(&m, 2.0);
        assert_eq!(s.reboots, 1);
        assert!(s.subscriptions.is_empty(), "no stale subscription");
        assert_eq!(s.services.len(), 1);
        assert_eq!(s.services[0].state, ServiceState::Up);
        assert_eq!(s.services[0].offers, 1, "relearnt from the reboot's offer");
        assert!(s
            .transitions
            .iter()
            .any(|t| t.to == "discarded" && t.reason == "reboot" && t.frame_idx == 3));
        // Flag rising after a cleared flag: reboot too.
        let mut m = SdModel::default();
        m.observe_message(0.0, 0, CAM, GROUP, &message(0x40, 500, &[offer(3)]));
        m.observe_message(1.0, 1, CAM, GROUP, &message(0xc0, 501, &[offer(3)]));
        assert_eq!(snap(&m, 1.0).reboots, 1);
        // The unicast channel has its own session counter.
        let mut m = SdModel::default();
        m.observe_message(0.0, 0, CAM, GROUP, &message(0xc0, 50, &[offer(3)]));
        m.observe_message(0.1, 1, CAM, FUSION, &message(0xc0, 2, &[]));
        assert_eq!(snap(&m, 1.0).reboots, 0);
    }

    // SD-005: an observer attached late, within one TTL, converges to the
    // same states as one attached from the start.
    #[test]
    fn late_attach_converges_sd_005() {
        let mut stream = Vec::new();
        for second in 0..8u16 {
            let t = f64::from(second);
            stream.push((t, CAM, GROUP, message(0xc0, 3 * second + 1, &[offer(3)])));
            stream.push((
                t + 0.001,
                FUSION,
                CAM,
                message(
                    0xc0,
                    second + 1,
                    &[eventgroup(sd::ENTRY_SUBSCRIBE_EVENTGROUP, 3, 1)],
                ),
            ));
            stream.push((
                t + 0.002,
                CAM,
                FUSION,
                message(
                    0xc0,
                    3 * second + 2,
                    &[eventgroup(sd::ENTRY_SUBSCRIBE_EVENTGROUP_ACK, 3, 1)],
                ),
            ));
        }
        let build = |from: f64| {
            let mut m = SdModel::default();
            for (i, (t, src, dst, msg)) in stream.iter().enumerate() {
                if *t >= from {
                    m.observe_message(*t, i as u64, *src, *dst, msg);
                }
            }
            m
        };
        let states = |s: SdSnapshot| {
            (
                s.services
                    .iter()
                    .map(|r| (r.service, r.server.clone(), r.state))
                    .collect::<Vec<_>>(),
                s.subscriptions
                    .iter()
                    .map(|r| (r.service, r.eventgroup, r.client.clone(), r.state))
                    .collect::<Vec<_>>(),
            )
        };
        assert_eq!(
            states(snap(&build(0.0), 7.5)),
            states(snap(&build(5.5), 7.5))
        );
    }

    #[test]
    fn transitions_are_bounded() {
        let mut m = SdModel::default();
        for i in 0..(MAX_TRANSITIONS as u64) {
            let t = (i * 10) as f64;
            m.observe_message(t, i, CAM, GROUP, &message(0xc0, i as u16 + 1, &[offer(3)]));
        }
        let s = snap(&m, 1e9);
        assert_eq!(s.transitions.len(), MAX_TRANSITIONS);
        assert!(s.dropped_transitions > 0);
    }
}
