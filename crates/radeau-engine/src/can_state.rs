//! CN-032, CN-033: what each CAN channel is doing — state, bus load, frames
//! and errors, and per identifier its rhythm — kept frame by frame like the
//! SD and gPTP models, and reported as `can_state`.
//!
//! - Bus load is counted from the real bits of every frame, stuff bits
//!   included, at the channel's bit rates (assumed when the source states
//!   none).
//! - A CAN frame names no sender: a node is "seen" only while a message its
//!   database says it sends arrives.
//! - Bounded: 4096 identifiers per channel; more are counted, not kept.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use radeau_catalog::{Catalog, FrameDb};
use radeau_proto::can;
use serde::{Deserialize, Serialize};

const MAX_IDS: usize = 4096;
/// Used when neither the interface nor anything else states a rate.
pub const DEFAULT_NOMINAL: u32 = 500_000;
pub const DEFAULT_DATA: u32 = 2_000_000;
/// A channel's number with its nominal and data rate, where stated.
pub(crate) type ChannelRates = (u8, Option<u32>, Option<u32>);
/// An interval this many times the usual one is a gap.
const GAP_FACTOR: f64 = 1.5;
/// Intervals before there is a usual one.
const SETTLE: u64 = 3;
/// A sender is seen while a message came within three of its cycles, and in
/// any case within this long.
const SEEN_AT_LEAST_S: f64 = 1.0;

/// Counts the bits of a frame and the stuff bits CAN inserts after five equal
/// ones, keeping the CRC of classical frames.
struct Bits {
    last: bool,
    run: u32,
    stuff: u32,
    count: u32,
    crc: u16,
}

impl Bits {
    fn new() -> Self {
        Self {
            last: true,
            run: 0,
            stuff: 0,
            count: 0,
            crc: 0,
        }
    }

    fn push(&mut self, bit: bool) {
        self.count += 1;
        if bit == self.last {
            self.run += 1;
        } else {
            self.last = bit;
            self.run = 1;
        }
        if self.run == 5 {
            self.stuff += 1;
            self.last = !bit;
            self.run = 1;
        }
    }

    /// `width` bits of `value`, most significant first, into the frame and
    /// its CRC.
    fn field(&mut self, value: u32, width: u32) {
        for at in (0..width).rev() {
            let bit = value >> at & 1 != 0;
            let feedback = bit ^ (self.crc & 0x4000 != 0);
            self.crc = (self.crc << 1) & 0x7FFF;
            if feedback {
                self.crc ^= 0x4599;
            }
            self.push(bit);
        }
    }

    fn total(&self) -> u32 {
        self.count + self.stuff
    }
}

/// The bits a frame takes on the wire: at the nominal rate and at the data
/// rate, interframe space included.
pub fn wire_bits(frame: &can::CanFrame<'_>) -> (u32, u32) {
    let mut bits = Bits::new();
    bits.field(0, 1); // start of frame
    let remote = u32::from(frame.remote);
    if frame.extended {
        bits.field(frame.id >> 18, 11);
        bits.field(0b11, 2); // SRR, IDE
        bits.field(frame.id & 0x3_FFFF, 18);
    } else {
        bits.field(frame.id, 11);
    }
    if !frame.fd {
        bits.field(remote, 1);
        // IDE and r0, or r1 and r0.
        bits.field(0, 2);
        bits.field(u32::from(frame.len.min(8)), 4);
        for &byte in frame.data {
            bits.field(u32::from(byte), 8);
        }
        let crc = u32::from(bits.crc);
        bits.field(crc, 15);
        // CRC delimiter, ACK and its delimiter, end of frame, interframe.
        return (bits.total() + 13, 0);
    }
    // RRS (and IDE of a standard frame), FDF, res, BRS.
    bits.field(0, if frame.extended { 1 } else { 2 });
    bits.field(0b10, 2);
    bits.field(u32::from(frame.brs), 1);
    let arbitration = bits.total();
    bits.field(u32::from(frame.esi), 1);
    let code = match frame.len {
        0..=8 => frame.len,
        9..=12 => 9,
        13..=16 => 10,
        17..=20 => 11,
        21..=24 => 12,
        25..=32 => 13,
        33..=48 => 14,
        _ => 15,
    };
    bits.field(u32::from(code), 4);
    for &byte in frame.data {
        bits.field(u32::from(byte), 8);
    }
    // Stuff count and CRC 17 or 21 with their fixed stuff bits, and the CRC
    // delimiter.
    let crc_field = if frame.data.len() <= 16 { 27 } else { 32 };
    let data = bits.total() - arbitration + crc_field + 1;
    // ACK and its delimiter, end of frame, interframe.
    let tail = 12;
    if frame.brs {
        (arbitration + tail, data)
    } else {
        (arbitration + data + tail, 0)
    }
}

/// The rhythm of one identifier.
#[derive(Debug, Clone, Default)]
struct IdAcc {
    count: u64,
    last_s: f64,
    length: u8,
    fd: bool,
    /// Welford over the intervals that are not gaps.
    intervals: u64,
    mean_s: f64,
    m2: f64,
    gaps: u64,
}

impl IdAcc {
    fn observe(&mut self, t_s: f64) {
        if self.count > 0 {
            let interval = (t_s - self.last_s).max(0.0);
            if self.intervals >= SETTLE && interval > self.mean_s * GAP_FACTOR {
                self.gaps += 1;
            } else {
                self.intervals += 1;
                let delta = interval - self.mean_s;
                self.mean_s += delta / self.intervals as f64;
                self.m2 += delta * (interval - self.mean_s);
            }
        }
        self.count += 1;
        self.last_s = t_s;
    }
}

#[derive(Debug, Clone, Default)]
struct ChannelAcc {
    frames: u64,
    errors: u64,
    state: Option<&'static str>,
    lost: bool,
    first_s: f64,
    /// Bus time of all frames, s; and of the second being filled and the one
    /// before it.
    busy_s: f64,
    second: u64,
    this_second_s: f64,
    last_second_s: f64,
    peak_s: f64,
    ids: BTreeMap<u32, IdAcc>,
    dropped_ids: u64,
}

impl ChannelAcc {
    fn busy(&mut self, t_s: f64, seconds: f64) {
        let second = t_s.max(0.0) as u64;
        if second != self.second {
            self.peak_s = self.peak_s.max(self.this_second_s);
            self.last_second_s = if second == self.second + 1 {
                self.this_second_s
            } else {
                0.0
            };
            self.this_second_s = 0.0;
            self.second = second;
        }
        self.this_second_s += seconds;
        self.busy_s += seconds;
    }

    /// Bus time of the last whole second before `now_s`.
    fn load_at(&self, now_s: f64) -> f64 {
        match (now_s.max(0.0) as u64).saturating_sub(self.second) {
            0 => self.last_second_s,
            1 => self.this_second_s,
            _ => 0.0,
        }
    }
}

/// CN-032: the CAN channels of one session (or file).
#[derive(Debug, Clone, Default)]
pub struct CanModel {
    channels: BTreeMap<u8, ChannelAcc>,
    names: BTreeMap<u8, String>,
    /// Nominal and data rate of the channels whose source states them.
    rates: BTreeMap<u8, (Option<u32>, Option<u32>)>,
    last_t_s: f64,
    last_wall: Option<Instant>,
}

impl CanModel {
    pub fn set_names(&mut self, names: impl IntoIterator<Item = (u8, String)>) {
        self.names.extend(names);
    }

    pub fn set_rates(&mut self, channel: u8, nominal: Option<u32>, data: Option<u32>) {
        self.rates.insert(channel, (nominal, data));
    }

    pub fn set_lost(&mut self, channel: u8) {
        self.channels.entry(channel).or_default().lost = true;
    }

    pub fn last_t_s(&self) -> f64 {
        self.last_t_s
    }

    pub fn wall_since_last(&self) -> Option<f64> {
        self.last_wall.map(|at| at.elapsed().as_secs_f64())
    }

    fn rates_of(&self, channel: u8) -> (u32, u32, bool) {
        let (nominal, data) = self.rates.get(&channel).copied().unwrap_or_default();
        (
            nominal.unwrap_or(DEFAULT_NOMINAL),
            data.unwrap_or(DEFAULT_DATA),
            nominal.is_none(),
        )
    }

    /// Folds in one CAN record of `channel`, `t_s` seconds into the session.
    pub fn observe(&mut self, channel: u8, t_s: f64, record: &[u8]) {
        let Ok(frame) = can::parse(record) else {
            return;
        };
        let (nominal, data, _) = self.rates_of(channel);
        self.last_t_s = self.last_t_s.max(t_s);
        self.last_wall = Some(Instant::now());
        let acc = self.channels.entry(channel).or_default();
        if acc.frames + acc.errors == 0 {
            acc.first_s = t_s;
        }
        if frame.error {
            acc.errors += 1;
            if let Some(state) = state_of(frame.id, frame.data) {
                acc.state = Some(state);
            }
            return;
        }
        acc.frames += 1;
        let (slow, fast) = wire_bits(&frame);
        acc.busy(
            t_s,
            f64::from(slow) / f64::from(nominal) + f64::from(fast) / f64::from(data),
        );
        let key = frame.id
            | if frame.extended {
                can::FLAG_EXTENDED
            } else {
                0
            };
        if !acc.ids.contains_key(&key) && acc.ids.len() >= MAX_IDS {
            acc.dropped_ids += 1;
            return;
        }
        let id = acc.ids.entry(key).or_default();
        id.length = frame.len;
        id.fd = frame.fd;
        id.observe(t_s);
    }

    /// CN-032: the report at `now_s`, named by the databases of `catalog`.
    pub fn snapshot(&self, now_s: f64, catalog: Option<&Catalog>) -> CanSnapshot {
        let channels = self
            .channels
            .iter()
            .map(|(&channel, acc)| self.channel_state(channel, acc, now_s, catalog))
            .collect();
        CanSnapshot {
            source: "live".into(),
            path: None,
            live: false,
            channels,
        }
    }

    fn channel_state(
        &self,
        channel: u8,
        acc: &ChannelAcc,
        now_s: f64,
        catalog: Option<&Catalog>,
    ) -> CanChannelState {
        let (nominal, data, assumed) = self.rates_of(channel);
        let mut databases: BTreeMap<u16, &FrameDb> = BTreeMap::new();
        let mut seen: BTreeSet<(u16, &str)> = BTreeSet::new();
        let mut sent: BTreeMap<(u16, &str), u32> = BTreeMap::new();
        let ids = acc
            .ids
            .iter()
            .map(|(&key, id)| {
                let known = catalog.and_then(|c| c.message(channel, key));
                let cycle = (id.intervals > 0).then_some(id.mean_s * 1000.0);
                if let Some((db, message)) = known {
                    databases.insert(db.id, db);
                    if let Some(sender) = message.sender.as_deref() {
                        *sent.entry((db.id, sender)).or_default() += 1;
                        let usual_s = message
                            .cycle_ms
                            .map_or(id.mean_s, |ms| f64::from(ms) / 1000.0);
                        if now_s - id.last_s <= (usual_s * 3.0).max(SEEN_AT_LEAST_S) {
                            seen.insert((db.id, sender));
                        }
                    }
                }
                let extended = key & can::FLAG_EXTENDED != 0;
                let value = key & can::ID_MASK;
                CanIdRow {
                    id: value,
                    id_hex: if extended {
                        format!("{value:08X}")
                    } else {
                        format!("{value:03X}")
                    },
                    extended,
                    fd: id.fd,
                    length: id.length,
                    name: known.map(|(_, m)| m.name.clone()),
                    sender: known.and_then(|(_, m)| m.sender.clone()),
                    count: id.count,
                    expected_cycle_ms: known.and_then(|(_, m)| m.cycle_ms),
                    cycle_ms: cycle,
                    jitter_ms: (id.intervals > 1)
                        .then(|| (id.m2 / id.intervals as f64).sqrt() * 1000.0),
                    gaps: id.gaps,
                    age_ms: ((now_s - id.last_s).max(0.0) * 1000.0).round(),
                }
            })
            .collect();
        let nodes = databases
            .values()
            .flat_map(|db| {
                // The senders of the database; a node that only listens has
                // nothing to show for itself.
                db.nodes
                    .iter()
                    .filter(|name| db.messages.iter().any(|m| m.sender.as_ref() == Some(name)))
                    .map(|name| CanNode {
                        name: name.clone(),
                        seen: seen.contains(&(db.id, name.as_str())),
                        messages: sent.get(&(db.id, name.as_str())).copied().unwrap_or(0),
                    })
            })
            .collect();
        let span = (now_s.min(self.last_t_s) - acc.first_s).max(1.0);
        let load = acc.load_at(now_s);
        let average = acc.busy_s / span;
        CanChannelState {
            channel,
            name: self
                .names
                .get(&channel)
                .cloned()
                .unwrap_or_else(|| format!("can{channel}")),
            state: if acc.lost {
                "lost"
            } else {
                acc.state.unwrap_or("active")
            },
            bitrate: nominal,
            data_bitrate: data,
            rates_assumed: assumed,
            // A session shorter than a second has no whole one to show.
            load_percent: percent(if now_s - acc.first_s < 1.0 {
                average
            } else {
                load
            }),
            average_load_percent: percent(average),
            peak_load_percent: percent(acc.peak_s.max(acc.last_second_s).max(average)),
            frames: acc.frames,
            errors: acc.errors,
            dropped_ids: acc.dropped_ids,
            ids,
            nodes,
        }
    }
}

fn percent(share: f64) -> f64 {
    (share * 1000.0).round() / 10.0
}

/// The controller state an error frame reports, in Linux's classes.
fn state_of(class: u32, data: &[u8]) -> Option<&'static str> {
    if class & 0x40 != 0 {
        return Some("bus-off");
    }
    if class & 0x04 != 0 {
        let status = data.get(1).copied().unwrap_or(0);
        if status & 0x30 != 0 {
            return Some("passive");
        }
        if status & 0x0C != 0 {
            return Some("warning");
        }
        if status & 0x40 != 0 {
            return Some("active");
        }
    }
    // Restarted after bus-off.
    (class & 0x100 != 0).then_some("active")
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CanSnapshot {
    /// `live` or `file`.
    pub source: String,
    pub path: Option<String>,
    pub live: bool,
    pub channels: Vec<CanChannelState>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CanChannelState {
    pub channel: u8,
    pub name: String,
    /// `active`, `warning`, `passive`, `bus-off` or `lost`.
    pub state: &'static str,
    pub bitrate: u32,
    pub data_bitrate: u32,
    /// The source states no rate, so the load rests on an assumed one.
    pub rates_assumed: bool,
    pub load_percent: f64,
    pub average_load_percent: f64,
    pub peak_load_percent: f64,
    pub frames: u64,
    pub errors: u64,
    pub dropped_ids: u64,
    pub ids: Vec<CanIdRow>,
    /// CN-033: the senders of the databases that decode this channel.
    pub nodes: Vec<CanNode>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CanIdRow {
    pub id: u32,
    pub id_hex: String,
    pub extended: bool,
    pub fd: bool,
    pub length: u8,
    pub name: Option<String>,
    pub sender: Option<String>,
    pub count: u64,
    pub expected_cycle_ms: Option<u32>,
    pub cycle_ms: Option<f64>,
    pub jitter_ms: Option<f64>,
    pub gaps: u64,
    pub age_ms: f64,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CanNode {
    pub name: String,
    pub seen: bool,
    /// Identifiers seen whose database sender is this node.
    pub messages: u32,
}

/// `can_state` params: none for the running (or last) session, `path` for a
/// whole capture file.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CanStateParams {
    pub path: Option<String>,
}

/// CN-032: the report `can_state` returns, for the desktop shell.
pub fn can_state(
    capture: crate::host::State<'_, crate::capture::CaptureState>,
    catalog: crate::host::State<'_, crate::catalog::CatalogState>,
    params: CanStateParams,
) -> Result<CanSnapshot, String> {
    catalog.with_active(|active| capture.can_state(&params, active))
}

/// CN-032: the model of a whole capture file, at its last frame.
pub fn from_file(path: &str, catalog: Option<&Catalog>) -> Result<CanSnapshot, String> {
    let mut model = CanModel::default();
    let names = crate::analysis::for_each_file_frame(path, |frame, wire| {
        if frame.bus.kind == crate::frame::BusKind::Can {
            model.observe(frame.bus.channel, frame.t_s, wire);
        }
    })?;
    model.set_names(names);
    let mut snapshot = model.snapshot(model.last_t_s(), catalog);
    snapshot.source = "file".into();
    snapshot.path = Some(path.to_string());
    Ok(snapshot)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(id: u32, data: &[u8]) -> Vec<u8> {
        let mut out = id.to_be_bytes().to_vec();
        out.extend_from_slice(&[data.len() as u8, 0, 0, 0]);
        out.extend_from_slice(data);
        out
    }

    fn bits(id: u32, data: &[u8]) -> u32 {
        wire_bits(&can::parse(&record(id, data)).unwrap()).0
    }

    #[test]
    fn cn_032_frame_bits_are_counted_with_their_stuff_bits() {
        // All 34 bits from the start to the end of the CRC are zero: a stuff
        // bit after every five, then 13 bits that are never stuffed.
        assert_eq!(bits(0, &[]), 34 + 6 + 13);
        // An 8-byte standard frame is 111 bits plus at most 24 stuff bits.
        for data in [[0x00; 8], [0xFF; 8], [0x55; 8]] {
            assert!((111..=135).contains(&bits(0x555, &data)));
        }
        assert!(bits(0x555, &[0x55; 8]) < bits(0, &[0; 8]));
        // 29-bit identifiers add 20 bits.
        let extended = bits(can::FLAG_EXTENDED | 0x1555_5555, &[0x55; 8]);
        assert!((131..=145).contains(&extended), "{extended}");
    }

    #[test]
    fn cn_032_an_fd_frame_with_bit_rate_switch_splits_its_bits() {
        let mut fd = record(0x155, &[0x55; 64]);
        fd[5] = can::FD_FDF | can::FD_BRS;
        let (slow, fast) = wire_bits(&can::parse(&fd).unwrap());
        assert!((28..=34).contains(&slow), "{slow}");
        // ESI, DLC, 512 data bits, the CRC field and its delimiter.
        assert!((1 + 4 + 512 + 33..560).contains(&fast), "{fast}");
        fd[5] = can::FD_FDF;
        assert_eq!(wire_bits(&can::parse(&fd).unwrap()), (slow + fast, 0));
    }

    #[test]
    fn cn_032_cycle_jitter_gaps_and_load_follow_the_schedule() {
        let mut model = CanModel::default();
        // 10 ms for 3 s with one hole of 50 ms.
        for n in 0..300_u32 {
            if !(100..104).contains(&n) {
                model.observe(0, f64::from(n) * 0.010, &record(0x100, &[0; 8]));
            }
        }
        let snapshot = model.snapshot(2.99, None);
        let channel = &snapshot.channels[0];
        let id = &channel.ids[0];
        assert_eq!((id.count, id.gaps, id.id_hex.as_str()), (296, 1, "100"));
        assert!((id.cycle_ms.unwrap() - 10.0).abs() < 0.1);
        assert!(id.jitter_ms.unwrap() < 0.01);
        let one = f64::from(bits(0x100, &[0; 8])) / f64::from(DEFAULT_NOMINAL);
        // 100 frames a second.
        assert!((channel.load_percent - one * 10_000.0).abs() <= 0.2);
        assert!(channel.rates_assumed);
    }

    #[test]
    fn cn_032_error_frames_count_and_set_the_state_and_add_no_load() {
        let mut model = CanModel::default();
        model.observe(
            1,
            0.0,
            &record(can::FLAG_ERROR | 0x04, &[0, 0x10, 0, 0, 0, 0, 0, 0]),
        );
        let channel = &model.snapshot(0.5, None).channels[0];
        assert_eq!(
            (channel.errors, channel.frames, channel.state),
            (1, 0, "passive")
        );
        assert_eq!(channel.load_percent, 0.0);
        model.observe(1, 1.0, &record(can::FLAG_ERROR | 0x40, &[0; 8]));
        assert_eq!(model.snapshot(1.0, None).channels[0].state, "bus-off");
        model.set_lost(1);
        assert_eq!(model.snapshot(1.0, None).channels[0].state, "lost");
    }

    /// A second, plain count of the same bits: the whole bit string first,
    /// its stuff bits afterwards.
    fn plain_bits(frame: &can::CanFrame<'_>) -> (f64, f64) {
        let mut text = String::from("0");
        if frame.extended {
            text += &format!("{:011b}11{:018b}", frame.id >> 18, frame.id & 0x3_FFFF);
        } else {
            text += &format!("{:011b}", frame.id);
        }
        let mut switch = 0;
        if frame.fd {
            // RRS, (IDE), FDF, res, BRS; then ESI, DLC and data.
            text += if frame.extended { "0" } else { "00" };
            text += &format!("10{}", u8::from(frame.brs));
            switch = text.len();
            let code = [12, 16, 20, 24, 32, 48, 64]
                .iter()
                .position(|&n| n == frame.len)
                .map_or(usize::from(frame.len), |at| at + 9);
            text += &format!("{}{code:04b}", u8::from(frame.esi));
        } else {
            text += &format!("000{:04b}", frame.len);
        }
        for byte in frame.data {
            text += &format!("{byte:08b}");
        }
        if !frame.fd {
            let mut crc = 0_u16;
            for bit in text.bytes() {
                let top = (crc >> 14 & 1) as u8 ^ (bit - b'0');
                crc = (crc << 1 & 0x7FFF) ^ (u16::from(top) * 0x4599);
            }
            text += &format!("{crc:015b}");
        }
        let (mut slow, mut fast) = (0_u32, 0_u32);
        let (mut last, mut run) = (' ', 0);
        for (at, bit) in text.chars().enumerate() {
            let count = if frame.brs && at >= switch && frame.fd {
                &mut fast
            } else {
                &mut slow
            };
            *count += 1;
            run = if bit == last { run + 1 } else { 1 };
            last = bit;
            if run == 5 {
                *count += 1;
                last = if bit == '0' { '1' } else { '0' };
                run = 1;
            }
        }
        if frame.fd {
            let crc = if frame.data.len() <= 16 { 28 } else { 33 };
            *if frame.brs { &mut fast } else { &mut slow } += crc;
            slow += 12;
        } else {
            slow += 13;
        }
        (f64::from(slow), f64::from(fast))
    }

    /// The databases of the two simulated buses, on their channels.
    fn demo_catalog() -> Catalog {
        let files: [&[u8]; 2] = [
            include_bytes!("../../../fixtures/can/vehicle-chassis.dbc"),
            include_bytes!("../../../fixtures/can/vehicle-powertrain-fd.dbc"),
        ];
        let databases = (0_u8..)
            .zip(files)
            .map(|(channel, bytes)| {
                let (mut db, _) = radeau_catalog::from_dbc_bytes("vehicle", bytes).unwrap();
                db.id = u16::from(channel) + 1;
                db.channels = Some(vec![channel]);
                db
            })
            .collect();
        Catalog {
            databases,
            ..Catalog::default()
        }
    }

    #[test]
    fn cn_032_periods_and_load_match_the_simulators_schedule() {
        let mut bus = ecu_netsim::CanBus::new(&[]);
        let mut model = CanModel::default();
        let mut busy = [0.0_f64; 2];
        let seconds = 10_u32;
        for ms in 0..u64::from(seconds) * 1000 {
            for (channel, record) in bus.frames_at(ms) {
                let (slow, fast) = plain_bits(&can::parse(&record).unwrap());
                busy[usize::from(channel)] += slow / 500_000.0 + fast / 2_000_000.0;
                model.observe(channel, ms as f64 / 1000.0, &record);
            }
        }
        let catalog = demo_catalog();
        let snapshot = model.snapshot(model.last_t_s(), Some(&catalog));
        assert_eq!(snapshot.channels.len(), 2);
        for channel in &snapshot.channels {
            let exact = busy[usize::from(channel.channel)] / f64::from(seconds) * 100.0;
            assert!(exact > 1.0, "{exact}");
            for load in [channel.load_percent, channel.average_load_percent] {
                assert!((load - exact).abs() <= 2.0, "{load} against {exact}");
            }
            for id in &channel.ids {
                let expected = f64::from(id.expected_cycle_ms.expect("a scheduled message"));
                let cycle = id.cycle_ms.unwrap();
                assert!((cycle - expected).abs() <= expected / 100.0, "{id:?}");
                assert_eq!(id.gaps, 0, "{id:?}");
                assert!(id.name.is_some() && id.sender.is_some(), "{id:?}");
            }
            assert!(channel.nodes.iter().any(|n| n.seen && n.messages > 0));
        }
    }

    #[test]
    fn cn_033_a_sender_is_seen_only_while_its_messages_arrive() {
        let catalog = demo_catalog();
        let message = &catalog.databases[0].messages[0];
        let sender = message.sender.clone().unwrap();
        let data = vec![0; usize::from(message.length)];
        let mut model = CanModel::default();
        model.observe(0, 0.0, &record(message.frame, &data));
        let seen = |now_s: f64| {
            let nodes = model.snapshot(now_s, Some(&catalog)).channels[0]
                .nodes
                .clone();
            assert!(nodes.iter().any(|n| !n.seen), "a silent node is listed too");
            nodes.iter().find(|n| n.name == sender).unwrap().seen
        };
        assert!(seen(0.5));
        assert!(!seen(5.0));
    }
}
