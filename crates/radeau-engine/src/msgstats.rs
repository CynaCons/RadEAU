//! Per-message statistics over the whole capture session (AU-022).
//!
//! The trace ring keeps the last few seconds of frames; cycle-time checks
//! need every frame since the start. The reader feeds each classified frame
//! here: one entry per message (protocol, ids, message type, sender,
//! receiver, direction) with its count, first and last timestamp, and the
//! min / mean / max interval between consecutive frames. Timestamps are the
//! source clock in ns since the Unix epoch, the same clock as the frame's
//! `utc`.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::codes::PROTO_GPTP;
use crate::frame::GenFrame;
use crate::rows::{frame_row, utc_string, EndpointNames};

/// Distinct messages kept per session; more are counted, not tracked.
pub const MAX_MESSAGES: usize = 65_536;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct MessageKey {
    /// CN-011: the CAN channel.
    channel: u8,
    proto: u8,
    svc: u16,
    method: u16,
    msg_type: u8,
    src_ip: u32,
    src_mac: u64,
    dst_ip: u32,
    dir: u8,
}

impl MessageKey {
    fn of(frame: &GenFrame) -> Self {
        Self {
            channel: frame.bus.channel,
            proto: frame.proto,
            svc: frame.svc,
            // The gPTP classifier keeps the sequence id in `method` for the
            // trace row; it numbers frames, it does not name a message. Keyed
            // on it, every Sync, Follow_Up and Pdelay became a message of its
            // own and filled the table to MAX_MESSAGES in about half an hour
            // of simulator capture (found by the v0.1.64 soak, PF-006), after
            // which new messages went untracked.
            method: if frame.proto == PROTO_GPTP {
                0
            } else {
                frame.method
            },
            msg_type: frame.msg_type,
            src_ip: frame.src_ip,
            // An IP sender is named by its address; only non-IP traffic by MAC.
            src_mac: if frame.src_ip == 0 { frame.src_mac } else { 0 },
            dst_ip: frame.dst_ip,
            dir: frame.dir,
        }
    }
}

#[derive(Clone, Debug)]
struct Entry {
    /// The first frame seen, to name the message the way trace rows do.
    sample: GenFrame,
    count: u64,
    bytes: u64,
    first_ns: u64,
    last_ns: u64,
    min_interval_ns: Option<u64>,
    max_interval_ns: Option<u64>,
    sum_interval_ns: u128,
}

#[derive(Default, Debug)]
pub struct MessageStats {
    entries: HashMap<MessageKey, Entry>,
    /// Frames of messages beyond `MAX_MESSAGES` (counted, not tracked).
    untracked_frames: u64,
}

#[derive(Deserialize, Default, Debug)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MessageStatsQuery {
    /// Protocol labels as in trace rows (SOME/IP, SD, gPTP, ...), any case.
    pub protocols: Option<Vec<String>>,
    pub name_contains: Option<String>,
    /// A trace row `key` (e.g. `0:4660:32769`).
    pub key: Option<String>,
    pub dir: Option<String>,
    pub min_count: Option<u64>,
    pub limit: Option<u32>,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct MessageStatsRow {
    pub key: String,
    pub name: String,
    pub r#type: String,
    pub protocol: &'static str,
    pub src: String,
    pub dst: String,
    pub dir: &'static str,
    pub count: u64,
    pub bytes: u64,
    pub first_utc: String,
    pub last_utc: String,
    /// ns since the trace axis zero, as trace rows' `tNs`.
    pub first_t_ns: u64,
    pub last_t_ns: u64,
    /// Interval stats need two frames; null for a message seen once.
    pub interval_min_ns: Option<u64>,
    pub interval_mean_ns: Option<u64>,
    pub interval_max_ns: Option<u64>,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct MessageStatsResult {
    pub messages: Vec<MessageStatsRow>,
    /// Messages matching the query (before `limit`).
    pub total: u64,
    /// Distinct messages tracked this session.
    pub tracked: u64,
    pub untracked_frames: u64,
    /// UTC of the session's first frame (trace axis zero), if any.
    pub since_utc: Option<String>,
}

impl MessageStats {
    pub fn clear(&mut self) {
        self.entries.clear();
        self.untracked_frames = 0;
    }

    /// One classified frame at `ts_ns` (source clock, ns since the epoch).
    pub fn observe(&mut self, frame: &GenFrame, ts_ns: u64) {
        // SP-040: each message of a packet counts as itself.
        for message in frame.siblings() {
            self.observe(&message, ts_ns);
        }
        let key = MessageKey::of(frame);
        let len = u64::from(frame.wire_len);
        if let Some(entry) = self.entries.get_mut(&key) {
            let interval = ts_ns.saturating_sub(entry.last_ns);
            entry.min_interval_ns =
                Some(entry.min_interval_ns.map_or(interval, |m| m.min(interval)));
            entry.max_interval_ns =
                Some(entry.max_interval_ns.map_or(interval, |m| m.max(interval)));
            entry.sum_interval_ns += u128::from(interval);
            entry.count += 1;
            entry.bytes += len;
            entry.last_ns = ts_ns.max(entry.last_ns);
            return;
        }
        if self.entries.len() >= MAX_MESSAGES {
            self.untracked_frames += 1;
            return;
        }
        self.entries.insert(
            key,
            Entry {
                sample: frame.clone(),
                count: 1,
                bytes: len,
                first_ns: ts_ns,
                last_ns: ts_ns,
                min_interval_ns: None,
                max_interval_ns: None,
                sum_interval_ns: 0,
            },
        );
    }

    pub fn query(
        &self,
        q: &MessageStatsQuery,
        axis_zero_ns: Option<u64>,
    ) -> Result<MessageStatsResult, String> {
        let limit = q.limit.unwrap_or(500);
        if !(1..=5_000).contains(&limit) {
            return Err("limit must be 1..=5000".into());
        }
        let dir = match q.dir.as_deref() {
            Some("rx" | "tx" | "unknown") | None => q.dir.as_deref(),
            Some(_) => return Err("dir must be rx, tx, or unknown".into()),
        };
        let protocols: Option<Vec<String>> = q
            .protocols
            .as_ref()
            .map(|p| p.iter().map(|v| v.to_ascii_lowercase()).collect());
        let needle = q.name_contains.as_ref().map(|v| v.to_ascii_lowercase());
        let zero = axis_zero_ns.unwrap_or(0);
        let names: Option<&EndpointNames> = None;
        let mut rows: Vec<MessageStatsRow> = self
            .entries
            .values()
            .filter(|e| q.min_count.is_none_or(|min| e.count >= min))
            .filter_map(|e| {
                let row = frame_row(&e.sample, names);
                if protocols
                    .as_ref()
                    .is_some_and(|p| !p.iter().any(|v| v == &row.protocol.to_ascii_lowercase()))
                {
                    return None;
                }
                if needle
                    .as_ref()
                    .is_some_and(|n| !row.name.to_ascii_lowercase().contains(n.as_str()))
                {
                    return None;
                }
                if q.key.as_ref().is_some_and(|k| k != &row.key) {
                    return None;
                }
                if dir.is_some_and(|d| d != row.dir) {
                    return None;
                }
                let intervals = e.count.saturating_sub(1);
                Some(MessageStatsRow {
                    key: row.key,
                    name: row.name,
                    r#type: row.r#type,
                    protocol: row.protocol,
                    src: row.src,
                    dst: row.dst,
                    dir: row.dir,
                    count: e.count,
                    bytes: e.bytes,
                    first_utc: utc_string(e.first_ns),
                    last_utc: utc_string(e.last_ns),
                    first_t_ns: e.first_ns.saturating_sub(zero),
                    last_t_ns: e.last_ns.saturating_sub(zero),
                    interval_min_ns: e.min_interval_ns,
                    interval_mean_ns: (intervals > 0)
                        .then(|| (e.sum_interval_ns / u128::from(intervals)) as u64),
                    interval_max_ns: e.max_interval_ns,
                })
            })
            .collect();
        rows.sort_by(|a, b| {
            (a.protocol, &a.key, &a.src, &a.dst, a.dir, &a.r#type)
                .cmp(&(b.protocol, &b.key, &b.src, &b.dst, b.dir, &b.r#type))
        });
        let total = rows.len() as u64;
        rows.truncate(limit as usize);
        Ok(MessageStatsResult {
            messages: rows,
            total,
            tracked: self.entries.len() as u64,
            untracked_frames: self.untracked_frames,
            since_utc: axis_zero_ns.map(utc_string),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codes::PROTO_SOMEIP;
    use crate::frame::SNAP_LEN;

    fn someip(svc: u16, method: u16, src_ip: u32) -> GenFrame {
        GenFrame {
            bus: Default::default(),
            idx: 0,
            t_s: 0.0,
            dir: 1,
            src_ep: 0,
            proto: PROTO_SOMEIP,
            svc,
            method,
            msg_type: 0,
            session: 1,
            wire_len: 100,
            snap: [0; SNAP_LEN],
            src_ip,
            dst_ip: 0xEF00_0001,
            src_mac: 0,
            vlan: -1,
            payload_off: 0,
            rc: -1,
            more: None,
        }
    }

    const T0: u64 = 1_765_000_000_000_000_000;

    #[test]
    fn au_022_counts_and_intervals_over_every_frame() {
        // AU-022: count, first/last and interval stats.
        let mut stats = MessageStats::default();
        let f = someip(0x1234, 0x8001, 0x0A00_0001);
        for (n, gap_ms) in [0u64, 10, 12, 8, 10]
            .iter()
            .scan(0u64, |t, g| {
                *t += g;
                Some(*t)
            })
            .enumerate()
        {
            let _ = n;
            stats.observe(&f, T0 + gap_ms * 1_000_000);
        }
        let out = stats
            .query(&MessageStatsQuery::default(), Some(T0))
            .unwrap();
        assert_eq!(out.messages.len(), 1);
        let row = &out.messages[0];
        assert_eq!(row.count, 5);
        assert_eq!(row.bytes, 500);
        assert_eq!(row.key, "0:4660:32769");
        assert_eq!(row.first_t_ns, 0);
        assert_eq!(row.last_t_ns, 40_000_000);
        assert_eq!(row.interval_min_ns, Some(8_000_000));
        assert_eq!(row.interval_max_ns, Some(12_000_000));
        assert_eq!(row.interval_mean_ns, Some(10_000_000));
        assert_eq!(row.first_utc, utc_string(T0));
        assert_eq!(out.since_utc.as_deref(), Some(row.first_utc.as_str()));
    }

    #[test]
    fn au_022_gptp_sequence_ids_are_one_message() {
        // AU-022 / PF-006: a gPTP sender's Syncs are one message whatever
        // their sequence id (the soak found one entry per sequence id).
        let mut stats = MessageStats::default();
        let sync = |seq: u16, msg_type: u8| GenFrame {
            proto: PROTO_GPTP,
            svc: 0,
            method: seq,
            msg_type,
            src_ip: 0,
            dst_ip: 0,
            src_mac: 0x0252_4144_0001,
            ..someip(0, 0, 0)
        };
        for seq in 0..1_000u16 {
            stats.observe(&sync(seq, 0), T0 + u64::from(seq) * 125_000_000);
            stats.observe(&sync(seq, 1), T0 + u64::from(seq) * 125_000_000 + 1);
        }
        let out = stats
            .query(&MessageStatsQuery::default(), Some(T0))
            .unwrap();
        assert_eq!(out.tracked, 2, "one message per gPTP type and sender");
        assert!(out.messages.iter().all(|m| m.count == 1_000));
        assert_eq!(out.untracked_frames, 0);
    }

    #[test]
    fn au_022_senders_are_separate_messages_and_filters_apply() {
        // AU-022: message identity and filters.
        let mut stats = MessageStats::default();
        stats.observe(&someip(0x1234, 0x8001, 1), T0);
        stats.observe(&someip(0x1234, 0x8001, 2), T0 + 5);
        stats.observe(&someip(0x4321, 0x0001, 1), T0 + 9);
        let all = stats
            .query(&MessageStatsQuery::default(), Some(T0))
            .unwrap();
        assert_eq!(all.total, 3);
        assert!(all.messages.iter().all(|m| m.interval_mean_ns.is_none()));
        let one = stats
            .query(
                &MessageStatsQuery {
                    key: Some("0:4660:32769".into()),
                    ..Default::default()
                },
                Some(T0),
            )
            .unwrap();
        assert_eq!(one.total, 2);
        let limited = stats
            .query(
                &MessageStatsQuery {
                    limit: Some(1),
                    ..Default::default()
                },
                Some(T0),
            )
            .unwrap();
        assert_eq!((limited.total, limited.messages.len()), (3, 1));
        assert!(stats
            .query(
                &MessageStatsQuery {
                    dir: Some("up".into()),
                    ..Default::default()
                },
                None
            )
            .is_err());
        stats.clear();
        assert_eq!(
            stats
                .query(&MessageStatsQuery::default(), None)
                .unwrap()
                .total,
            0
        );
    }
}
