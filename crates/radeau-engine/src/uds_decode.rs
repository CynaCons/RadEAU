//! UDS payload decoding beyond SID and NRC (SRS_diagnostics DG-055, DG-057):
//! DIDs and RIDs named and their values decoded with the loaded diagnostic
//! database (else the ISO 14229-1 identification DIDs), several DIDs of one
//! 0x22 split, and the fields of 0x10, 0x11, 0x14, 0x19, 0x27, 0x28, 0x2F,
//! 0x31, 0x34..0x37 and 0x85 named. One decoder feeds the Trace detail
//! (`dissect`) and the DoIP console (`doip_console`).
//!
//! Pure: bytes and an optional database in, fields out. Offsets are relative
//! to the first UDS byte (the SID).

use std::sync::{Arc, RwLock};

use radeau_diagdb::{decode_params, DiagDb};
use radeau_proto::doip::{uds_did_fixed_len, uds_did_name, uds_nrc_name, uds_sid_display};
use serde::Serialize;

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UdsField {
    pub name: String,
    pub value: String,
    pub offset: usize,
    pub len: usize,
}

#[derive(Debug, Clone, Serialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct UdsDecoded {
    /// `Service[ positive response]`, or `Negative response · SID · NRC`.
    pub summary: String,
    /// The decoded content in one line (`VIN = "…" · ECUSerialNumber = "…"`);
    /// empty when there is nothing beyond the service.
    pub detail: String,
    pub fields: Vec<UdsField>,
}

/// What the decoder may use besides the bytes.
#[derive(Clone, Copy, Default)]
pub struct Ctx<'a> {
    pub db: Option<&'a DiagDb>,
    /// The ECU's logical address (target of a request, source of an answer).
    pub ecu: Option<u16>,
    /// The request a response answers, when known (the console pairs them):
    /// its DID list splits a multi-DID 0x22 answer.
    pub request: Option<&'a [u8]>,
}

// ------------------------------------------------------------ loaded database

static ACTIVE_DB: RwLock<Option<Arc<DiagDb>>> = RwLock::new(None);

thread_local! {
    /// Tests pin the database for their thread, whatever another test loads.
    static PINNED: std::cell::RefCell<Option<Option<Arc<DiagDb>>>> =
        const { std::cell::RefCell::new(None) };
}

/// The database the Trace detail decodes with (set when one is imported).
pub fn set_active_db(db: Option<Arc<DiagDb>>) {
    if let Ok(mut g) = ACTIVE_DB.write() {
        *g = db;
    }
}

pub fn active_db() -> Option<Arc<DiagDb>> {
    if let Some(pinned) = PINNED.with(|p| p.borrow().clone()) {
        return pinned;
    }
    ACTIVE_DB.read().ok().and_then(|g| g.clone())
}

/// Runs `f` with `db` as this thread's database (tests).
#[cfg(test)]
pub fn with_db<R>(db: Option<Arc<DiagDb>>, f: impl FnOnce() -> R) -> R {
    PINNED.with(|p| *p.borrow_mut() = Some(db));
    let out = f();
    PINNED.with(|p| *p.borrow_mut() = None);
    out
}

// ------------------------------------------------------------ names

pub fn session_name(s: u8) -> &'static str {
    match s {
        0x01 => "defaultSession",
        0x02 => "programmingSession",
        0x03 => "extendedDiagnosticSession",
        0x04 => "safetySystemDiagnosticSession",
        0x40..=0x5F => "vehicleManufacturerSpecific",
        0x60..=0x7E => "systemSupplierSpecific",
        _ => "reserved",
    }
}

pub fn reset_name(s: u8) -> &'static str {
    match s {
        0x01 => "hardReset",
        0x02 => "keyOffOnReset",
        0x03 => "softReset",
        0x04 => "enableRapidPowerShutDown",
        0x05 => "disableRapidPowerShutDown",
        0x40..=0x5F => "vehicleManufacturerSpecific",
        0x60..=0x7E => "systemSupplierSpecific",
        _ => "reserved",
    }
}

pub fn dtc_report_name(s: u8) -> &'static str {
    match s {
        0x01 => "reportNumberOfDTCByStatusMask",
        0x02 => "reportDTCByStatusMask",
        0x03 => "reportDTCSnapshotIdentification",
        0x04 => "reportDTCSnapshotRecordByDTCNumber",
        0x05 => "reportDTCStoredDataByRecordNumber",
        0x06 => "reportDTCExtDataRecordByDTCNumber",
        0x07 => "reportNumberOfDTCBySeverityMaskRecord",
        0x08 => "reportDTCBySeverityMaskRecord",
        0x09 => "reportSeverityInformationOfDTC",
        0x0A => "reportSupportedDTC",
        0x0B => "reportFirstTestFailedDTC",
        0x0C => "reportFirstConfirmedDTC",
        0x0D => "reportMostRecentTestFailedDTC",
        0x0E => "reportMostRecentConfirmedDTC",
        0x14 => "reportDTCFaultDetectionCounter",
        0x15 => "reportDTCWithPermanentStatus",
        0x16 => "reportDTCExtDataRecordByRecordNumber",
        0x17 => "reportUserDefMemoryDTCByStatusMask",
        0x18 => "reportUserDefMemoryDTCSnapshotRecordByDTCNumber",
        0x19 => "reportUserDefMemoryDTCExtDataRecordByDTCNumber",
        0x1A => "reportSupportedDTCExtDataRecord",
        0x42 => "reportWWHOBDDTCByMaskRecord",
        0x55 => "reportWWHOBDDTCWithPermanentStatus",
        0x56 => "reportDTCInformationByDTCReadinessGroupIdentifier",
        _ => "reserved",
    }
}

/// DTC status bits 0..7 (ISO 14229-1 D.2).
pub const DTC_STATUS_BITS: [&str; 8] = [
    "testFailed",
    "testFailedThisOperationCycle",
    "pendingDTC",
    "confirmedDTC",
    "testNotCompletedSinceLastClear",
    "testFailedSinceLastClear",
    "testNotCompletedThisOperationCycle",
    "warningIndicatorRequested",
];

/// `0x2F · testFailed, testFailedThisOperationCycle, …`
pub fn dtc_status(s: u8) -> String {
    let set: Vec<&str> = (0..8)
        .filter(|b| s >> b & 1 == 1)
        .map(|b| DTC_STATUS_BITS[b])
        .collect();
    if set.is_empty() {
        format!("0x{s:02X} · none")
    } else {
        format!("0x{s:02X} · {}", set.join(", "))
    }
}

/// A 3-byte DTC as SAE J2012 text: `P0123-45` (system letter, the
/// two-byte code, the failure type byte).
pub fn dtc_code(b: [u8; 3]) -> String {
    let letter = ['P', 'C', 'B', 'U'][usize::from(b[0] >> 6)];
    format!(
        "{letter}{}{:X}{:02X}-{:02X}",
        (b[0] >> 4) & 0x3,
        b[0] & 0x0F,
        b[1],
        b[2]
    )
}

fn security_name(s: u8) -> String {
    match s {
        0x01..=0x41 if s % 2 == 1 => format!("requestSeed level {}", s.div_ceil(2)),
        0x02..=0x42 if s.is_multiple_of(2) => format!("sendKey level {}", s / 2),
        0x5F => "ISO26021-2 sendKey".into(),
        0x60..=0x7E => "systemSupplierSpecific".into(),
        _ => "reserved".into(),
    }
}

fn comm_control_name(s: u8) -> &'static str {
    match s {
        0x00 => "enableRxAndTx",
        0x01 => "enableRxAndDisableTx",
        0x02 => "disableRxAndEnableTx",
        0x03 => "disableRxAndTx",
        0x04 => "enableRxAndDisableTxWithEnhancedAddressInformation",
        0x05 => "enableRxAndTxWithEnhancedAddressInformation",
        0x40..=0x5F => "vehicleManufacturerSpecific",
        0x60..=0x7E => "systemSupplierSpecific",
        _ => "reserved",
    }
}

fn comm_type(c: u8) -> String {
    let kind = match c & 0x03 {
        0x01 => "normalCommunicationMessages",
        0x02 => "networkManagementCommunicationMessages",
        0x03 => "normal and network management messages",
        _ => "reserved",
    };
    let net = match c >> 4 {
        0x0 => "all networks".to_string(),
        0xF => "the network the request came on".to_string(),
        n => format!("subnet {n}"),
    };
    format!("0x{c:02X} · {kind}, {net}")
}

fn dtc_setting_name(s: u8) -> &'static str {
    match s {
        0x01 => "on",
        0x02 => "off",
        0x40..=0x5F => "vehicleManufacturerSpecific",
        0x60..=0x7E => "systemSupplierSpecific",
        _ => "reserved",
    }
}

fn routine_control_name(s: u8) -> &'static str {
    match s {
        0x01 => "startRoutine",
        0x02 => "stopRoutine",
        0x03 => "requestRoutineResults",
        _ => "reserved",
    }
}

fn iocp_name(s: u8) -> &'static str {
    match s {
        0x00 => "returnControlToECU",
        0x01 => "resetToDefault",
        0x02 => "freezeCurrentState",
        0x03 => "shortTermAdjustment",
        _ => "vehicleManufacturerSpecific",
    }
}

/// ISO 14229-1 Annex F routine identifiers.
fn iso_routine_name(rid: u16) -> Option<&'static str> {
    match rid {
        0xE200 => Some("DeployLoopRoutineID"),
        0xFF00 => Some("eraseMemory"),
        0xFF01 => Some("checkProgrammingDependencies"),
        _ => None,
    }
}

// ------------------------------------------------------------ helpers

fn hex(b: &[u8]) -> String {
    b.iter()
        .map(|x| format!("{x:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn be(b: &[u8]) -> u64 {
    b.iter().fold(0u64, |a, &x| (a << 8) | u64::from(x))
}

fn printable(b: &[u8]) -> bool {
    let end = b
        .iter()
        .rposition(|&x| x != 0 && x != 0xff)
        .map_or(0, |i| i + 1);
    end > 0 && b[..end].iter().all(|&c| (0x20..0x7f).contains(&c))
}

struct Out {
    fields: Vec<UdsField>,
    detail: Vec<String>,
    /// Bytes decoded so far (the rest is shown as `Remaining bytes`).
    used: usize,
}

impl Out {
    fn field(&mut self, name: impl Into<String>, value: impl Into<String>, at: usize, len: usize) {
        self.fields.push(UdsField {
            name: name.into(),
            value: value.into(),
            offset: at,
            len,
        });
        self.used = self.used.max(at + len);
    }
    fn say(&mut self, s: impl Into<String>) {
        self.detail.push(s.into());
    }
}

// ------------------------------------------------------------ entry point

/// Decodes one UDS message (request or response).
pub fn decode(uds: &[u8], ctx: &Ctx<'_>) -> UdsDecoded {
    let Some(&sid) = uds.first() else {
        return UdsDecoded {
            summary: "empty".into(),
            ..Default::default()
        };
    };
    let mut o = Out {
        fields: Vec::new(),
        detail: Vec::new(),
        used: 1,
    };
    let summary;
    if sid == 0x7f {
        let rejected = uds.get(1).copied();
        let nrc = uds.get(2).copied();
        let rejected_name = rejected
            .and_then(|s| uds_sid_display(s).map(|d| d.0))
            .unwrap_or("Unknown");
        let nrc_name = nrc
            .map(|n| uds_nrc_name(n).unwrap_or("reserved"))
            .unwrap_or("Unknown");
        summary = format!("Negative response · {rejected_name} · {nrc_name}");
        o.field("SID", "0x7F · NegativeResponse", 0, 1);
        if let Some(v) = rejected {
            o.field("Rejected SID", format!("0x{v:02X} · {rejected_name}"), 1, 1);
        }
        if let Some(v) = nrc {
            o.field("NRC", format!("0x{v:02X} · {nrc_name}"), 2, 1);
        }
    } else {
        let (name, positive) = uds_sid_display(sid).unwrap_or(("Unknown", false));
        let base = if positive { sid - 0x40 } else { sid };
        summary = if positive {
            format!("{name} positive response")
        } else {
            name.into()
        };
        o.field("SID", format!("0x{sid:02X} · {summary}"), 0, 1);
        service(&mut o, base, positive, uds, ctx);
    }
    if let Some(rest) = uds.get(o.used..) {
        if !rest.is_empty() {
            let at = o.used;
            o.field("Remaining bytes", hex(rest), at, rest.len());
        }
    }
    UdsDecoded {
        summary,
        detail: o.detail.join(" · "),
        fields: o.fields,
    }
}

fn sub_with_suppress(o: &mut Out, uds: &[u8], name: &str, f: impl Fn(u8) -> String) -> Option<u8> {
    let s = *uds.get(1)?;
    let v = s & 0x7f;
    let text = f(v);
    let suppress = if s & 0x80 != 0 {
        " · suppressPosRspMsgIndicationBit"
    } else {
        ""
    };
    o.field(name, format!("0x{v:02X} · {text}{suppress}"), 1, 1);
    o.say(text);
    Some(v)
}

fn service(o: &mut Out, base: u8, positive: bool, uds: &[u8], ctx: &Ctx<'_>) {
    match base {
        0x10 => {
            sub_with_suppress(o, uds, "Session", |v| session_name(v).into());
            if positive && uds.len() >= 6 {
                let p2 = u16::from_be_bytes([uds[2], uds[3]]);
                let p2s = u32::from(u16::from_be_bytes([uds[4], uds[5]])) * 10;
                o.field("P2", format!("{p2} ms"), 2, 2);
                o.field("P2*", format!("{p2s} ms"), 4, 2);
                o.say(format!("P2 {p2} ms, P2* {p2s} ms"));
            }
        }
        0x11 => {
            let t = sub_with_suppress(o, uds, "Reset type", |v| reset_name(v).into());
            if positive && t == Some(0x04) {
                if let Some(&s) = uds.get(2) {
                    let v = if s == 0xFF {
                        "failure or time unavailable".to_string()
                    } else {
                        format!("{s} s")
                    };
                    o.field("Power down time", v.clone(), 2, 1);
                    o.say(format!("power down {v}"));
                }
            }
        }
        0x14 if !positive => {
            if let Some(g) = uds.get(1..4) {
                let v = if g == [0xFF, 0xFF, 0xFF] {
                    "0xFFFFFF · all groups".to_string()
                } else {
                    format!("0x{:06X} · {}", be(g), dtc_code([g[0], g[1], g[2]]))
                };
                o.field("Group of DTC", v.clone(), 1, 3);
                o.say(v);
                if let Some(&m) = uds.get(4) {
                    o.field("Memory selection", format!("0x{m:02X}"), 4, 1);
                }
            }
        }
        0x19 => read_dtc(o, positive, uds),
        0x22 => {
            if positive {
                did_records(o, uds, 1, ctx);
            } else {
                for (i, pair) in uds[1..].as_chunks::<2>().0.iter().enumerate() {
                    let did = u16::from_be_bytes(*pair);
                    let name = did_name(did, ctx);
                    o.field("DID", format!("0x{did:04X} · {name}"), 1 + 2 * i, 2);
                    o.say(name);
                }
            }
        }
        0x2E => {
            if uds.len() >= 3 {
                if positive {
                    let did = u16::from_be_bytes([uds[1], uds[2]]);
                    let name = did_name(did, ctx);
                    o.field("DID", format!("0x{did:04X} · {name}"), 1, 2);
                    o.say(name);
                } else {
                    did_records(o, uds, 1, ctx);
                }
            }
        }
        0x2F => {
            if uds.len() >= 3 {
                let did = u16::from_be_bytes([uds[1], uds[2]]);
                let name = did_name(did, ctx);
                o.field("DID", format!("0x{did:04X} · {name}"), 1, 2);
                o.say(name.clone());
                if let Some(&p) = uds.get(3) {
                    o.field(
                        "Control parameter",
                        format!("0x{p:02X} · {}", iocp_name(p)),
                        3,
                        1,
                    );
                    o.say(iocp_name(p));
                }
                if uds.len() > 4 {
                    if let Some(d) = ctx.db.and_then(|db| db.did(ctx.ecu, did)) {
                        for v in decode_params(&d.params, &uds[4..]) {
                            let text = with_unit(&v.value, v.unit.as_deref());
                            o.field(v.name.clone(), text.clone(), 4 + v.offset, v.len);
                            o.say(format!("{} = {text}", v.name));
                        }
                    }
                }
            }
        }
        0x27 => {
            let Some(s) = sub_with_suppress(o, uds, "Security", security_name) else {
                return;
            };
            if let Some(data) = uds.get(2..).filter(|d| !d.is_empty()) {
                let seed = s % 2 == 1;
                let (name, dir) = match (seed, positive) {
                    (true, true) => ("Seed", "seed ECU → tester"),
                    (true, false) => ("Access data record", "seed request"),
                    (false, false) => ("Key", "key tester → ECU"),
                    (false, true) => ("Data", "key accepted"),
                };
                o.field(name, hex(data), 2, data.len());
                o.say(format!("{dir} ({} bytes)", data.len()));
            } else if positive && s % 2 == 0 {
                o.say("key accepted");
            }
        }
        0x28 => {
            sub_with_suppress(o, uds, "Control type", |v| comm_control_name(v).into());
            if !positive {
                if let Some(&c) = uds.get(2) {
                    let v = comm_type(c);
                    o.field("Communication type", v.clone(), 2, 1);
                    o.say(v);
                }
                if let Some(n) = uds.get(3..5) {
                    o.field(
                        "Node identification number",
                        format!("0x{:04X}", be(n)),
                        3,
                        2,
                    );
                }
            }
        }
        0x31 => routine(o, positive, uds, ctx),
        0x34 | 0x35 => request_transfer(o, positive, uds),
        0x36 => {
            if let Some(&c) = uds.get(1) {
                o.field("Block sequence counter", format!("0x{c:02X}"), 1, 1);
                let n = uds.len() - 2;
                if n > 0 {
                    let name = if positive {
                        "Response parameter record"
                    } else {
                        "Data"
                    };
                    o.field(name, format!("{n} bytes"), 2, n);
                }
                o.say(format!("block 0x{c:02X}, {n} bytes"));
            }
        }
        0x37 => {
            if uds.len() > 1 {
                o.field("Parameter record", hex(&uds[1..]), 1, uds.len() - 1);
            }
        }
        0x3E => {
            if let Some(&s) = uds.get(1) {
                let suppress = if s & 0x80 != 0 {
                    " · suppressPosRspMsgIndicationBit"
                } else {
                    ""
                };
                o.field("Sub-function", format!("0x{s:02X}{suppress}"), 1, 1);
            }
        }
        0x85 => {
            sub_with_suppress(o, uds, "DTC setting type", |v| dtc_setting_name(v).into());
            if !positive && uds.len() > 2 {
                o.field("Option record", hex(&uds[2..]), 2, uds.len() - 2);
            }
        }
        _ => {}
    }
}

fn with_unit(v: &str, unit: Option<&str>) -> String {
    match unit {
        Some(u) if !u.is_empty() => format!("{v} {u}"),
        _ => v.to_string(),
    }
}

fn did_name(did: u16, ctx: &Ctx<'_>) -> String {
    ctx.db
        .and_then(|db| db.did(ctx.ecu, did))
        .map(|d| d.name.clone())
        .or_else(|| uds_did_name(did).map(str::to_string))
        .unwrap_or_else(|| format!("DID 0x{did:04X}"))
}

/// The DIDs the request asked for, in order (a 0x22 request's list).
fn requested_dids(ctx: &Ctx<'_>) -> Vec<u16> {
    match ctx.request {
        Some([0x22, rest @ ..]) => rest
            .as_chunks::<2>()
            .0
            .iter()
            .map(|p| u16::from_be_bytes(*p))
            .collect(),
        _ => Vec::new(),
    }
}

/// Is `did` a DID the next record may start with, without a request?
fn plausible_did(did: u16, ctx: &Ctx<'_>) -> bool {
    uds_did_name(did).is_some() || ctx.db.and_then(|db| db.did(ctx.ecu, did)).is_some()
}

/// DG-055: `DID record [DID record …]` from `at`: each DID named and its
/// record split by the database length, the ISO length, the request's next
/// DID, or a text run followed by a plausible DID; the last takes the rest.
fn did_records(o: &mut Out, uds: &[u8], at: usize, ctx: &Ctx<'_>) {
    let asked = requested_dids(ctx);
    let mut pos = at;
    let mut k = 0usize;
    while pos + 2 <= uds.len() {
        let did = u16::from_be_bytes([uds[pos], uds[pos + 1]]);
        let data = &uds[pos + 2..];
        let db_did = ctx.db.and_then(|db| db.did(ctx.ecu, did));
        let next_asked = asked
            .iter()
            .position(|&d| d == did)
            .and_then(|i| asked.get(i + 1))
            .copied();
        let mut len = db_did
            .and_then(|d| d.record_len(data))
            .or_else(|| uds_did_fixed_len(did));
        if len.is_none() {
            if let Some(next) = next_asked {
                let nb = next.to_be_bytes();
                len = data.windows(2).position(|w| w == nb);
            } else if asked.is_empty() {
                // No request: a text record ends where a known DID starts.
                let run = data
                    .iter()
                    .position(|&c| !(0x20..0x7f).contains(&c))
                    .unwrap_or(data.len());
                let mut end = run;
                while end < data.len() && matches!(data[end], 0x00 | 0xFF) {
                    end += 1;
                }
                if run > 0
                    && end + 2 <= data.len()
                    && plausible_did(u16::from_be_bytes([data[end], data[end + 1]]), ctx)
                {
                    len = Some(end);
                }
            }
        }
        let n = len.unwrap_or(data.len()).min(data.len());
        let rec = &data[..n];
        let name = did_name(did, ctx);
        o.field("DID", format!("0x{did:04X} · {name}"), pos, 2);
        let mut parts = Vec::new();
        match db_did {
            Some(d) if !d.params.is_empty() => {
                let decoded = decode_params(&d.params, rec);
                if decoded.is_empty() && !rec.is_empty() {
                    parts.push(hex(rec));
                }
                let single = decoded.len() == 1;
                for v in decoded {
                    let text = with_unit(&v.value, v.unit.as_deref());
                    let label = if single {
                        name.clone()
                    } else {
                        format!("{name}.{}", v.name.rsplit('.').next().unwrap_or(&v.name))
                    };
                    o.field(label, text.clone(), pos + 2 + v.offset, v.len);
                    parts.push(if single {
                        text
                    } else {
                        format!("{} {text}", v.name.rsplit('.').next().unwrap_or(&v.name))
                    });
                }
            }
            _ if !rec.is_empty() => {
                let text = if printable(rec) {
                    radeau_diagdb::query::text_value(rec)
                } else {
                    hex(rec)
                };
                o.field(name.clone(), text.clone(), pos + 2, n);
                parts.push(text);
            }
            _ => {}
        }
        o.used = o.used.max(pos + 2 + n);
        o.say(if parts.is_empty() {
            name
        } else {
            format!("{name} = {}", parts.join(", "))
        });
        pos += 2 + n;
        k += 1;
        if k >= 64 {
            break;
        }
    }
}

fn read_dtc(o: &mut Out, positive: bool, uds: &[u8]) {
    let Some(&s) = uds.get(1) else { return };
    let name = dtc_report_name(s);
    o.field("Report type", format!("0x{s:02X} · {name}"), 1, 1);
    o.say(name);
    if !positive {
        match s {
            0x01 | 0x02 | 0x0F | 0x11 | 0x12 | 0x13 | 0x15 => {
                if let Some(&m) = uds.get(2) {
                    o.field("DTC status mask", dtc_status(m), 2, 1);
                    o.say(format!("mask 0x{m:02X}"));
                }
            }
            0x03..=0x06 | 0x09 => {
                if let Some(d) = uds.get(2..5) {
                    let code = dtc_code([d[0], d[1], d[2]]);
                    o.field("DTC", format!("0x{:06X} · {code}", be(d)), 2, 3);
                    o.say(code);
                }
                if let Some(&r) = uds.get(5) {
                    let n = if s == 0x06 {
                        "Extended data record number"
                    } else {
                        "Snapshot record number"
                    };
                    let v = if r == 0xFF {
                        "0xFF · all".into()
                    } else {
                        format!("0x{r:02X}")
                    };
                    o.field(n, v, 5, 1);
                }
            }
            _ => {}
        }
        return;
    }
    match s {
        0x01 | 0x07 => {
            if let Some(&m) = uds.get(2) {
                o.field("Status availability mask", dtc_status(m), 2, 1);
            }
            if let Some(&f) = uds.get(3) {
                let fmt = match f {
                    0x00 => "SAE_J2012-DA_DTCFormat_00",
                    0x01 => "ISO_14229-1_DTCFormat",
                    0x02 => "SAE_J1939-73_DTCFormat",
                    0x03 => "ISO_11992-4_DTCFormat",
                    0x04 => "SAE_J2012-DA_DTCFormat_04",
                    _ => "reserved",
                };
                o.field("DTC format", format!("0x{f:02X} · {fmt}"), 3, 1);
            }
            if let Some(c) = uds.get(4..6) {
                let n = be(c);
                o.field("DTC count", n.to_string(), 4, 2);
                o.say(format!("{n} DTCs"));
            }
        }
        0x02 | 0x0A | 0x0B..=0x0E | 0x15 | 0x17 => {
            if let Some(&m) = uds.get(2) {
                o.field("Status availability mask", dtc_status(m), 2, 1);
            }
            let mut n = 0;
            let mut pos = 3;
            while pos + 4 <= uds.len() {
                let d = [uds[pos], uds[pos + 1], uds[pos + 2]];
                let st = uds[pos + 3];
                let code = dtc_code(d);
                o.field(
                    format!("DTC {}", n + 1),
                    format!("0x{:06X} · {code}", be(&d)),
                    pos,
                    3,
                );
                o.field(format!("DTC {} status", n + 1), dtc_status(st), pos + 3, 1);
                o.say(format!("{code} [{}]", dtc_status(st)));
                n += 1;
                pos += 4;
            }
            if n == 0 {
                o.say("no DTCs");
            }
        }
        0x04 | 0x06 => {
            if let Some(d) = uds.get(2..5) {
                let code = dtc_code([d[0], d[1], d[2]]);
                o.field("DTC", format!("0x{:06X} · {code}", be(d)), 2, 3);
                o.say(code);
            }
            if let Some(&st) = uds.get(5) {
                o.field("DTC status", dtc_status(st), 5, 1);
            }
            if let Some(&r) = uds.get(6) {
                let what = if s == 0x04 {
                    "Snapshot record number"
                } else {
                    "Extended data record number"
                };
                o.field(what, format!("0x{r:02X}"), 6, 1);
                o.say(format!("record 0x{r:02X}"));
                if s == 0x04 {
                    if let Some(&k) = uds.get(7) {
                        o.field("Number of identifiers", k.to_string(), 7, 1);
                    }
                    if let Some(did) = uds.get(8..10) {
                        let did = u16::from_be_bytes([did[0], did[1]]);
                        let name = uds_did_name(did)
                            .map(str::to_string)
                            .unwrap_or_else(|| format!("DID 0x{did:04X}"));
                        o.field("First DID", format!("0x{did:04X} · {name}"), 8, 2);
                    }
                }
                let start = if s == 0x04 { 10 } else { 7 };
                if uds.len() > start {
                    o.field("Record data", hex(&uds[start..]), start, uds.len() - start);
                }
            }
        }
        _ => {}
    }
}

fn routine(o: &mut Out, positive: bool, uds: &[u8], ctx: &Ctx<'_>) {
    let Some(ct) = sub_with_suppress(o, uds, "Routine control type", |v| {
        routine_control_name(v).into()
    }) else {
        return;
    };
    let Some(r) = uds.get(2..4) else { return };
    let rid = u16::from_be_bytes([r[0], r[1]]);
    let found = ctx.db.and_then(|db| db.routine(ctx.ecu, rid, ct));
    let name = found
        .map(|(r, _)| r.name.clone())
        .or_else(|| iso_routine_name(rid).map(str::to_string))
        .unwrap_or_else(|| format!("RID 0x{rid:04X}"));
    o.field("RID", format!("0x{rid:04X} · {name}"), 2, 2);
    o.say(name);
    if uds.len() <= 4 {
        return;
    }
    let decoded = match found.and_then(|(_, s)| s) {
        Some(s) if positive => decode_params(&s.positive_response, uds),
        Some(s) => decode_params(&s.params, uds),
        None => Vec::new(),
    };
    for v in decoded {
        let text = with_unit(&v.value, v.unit.as_deref());
        o.field(v.name.clone(), text.clone(), v.offset, v.len);
        o.say(format!("{} = {text}", v.name));
    }
    if o.used < uds.len() {
        let what = if positive {
            "Routine status record"
        } else {
            "Option record"
        };
        let at = o.used;
        o.field(what, hex(&uds[at..]), at, uds.len() - at);
    }
}

/// Address-and-length format of a 0x34 / 0x35 request: (address bytes,
/// size bytes, address, size).
pub fn transfer_request(uds: &[u8]) -> Option<(u8, u8, u8, u64, u64)> {
    let dfi = *uds.get(1)?;
    let alfid = *uds.get(2)?;
    let (na, ns) = ((alfid & 0x0F) as usize, (alfid >> 4) as usize);
    if na == 0 || ns == 0 || na > 8 || ns > 8 {
        return None;
    }
    let addr = be(uds.get(3..3 + na)?);
    let size = be(uds.get(3 + na..3 + na + ns)?);
    Some((dfi, na as u8, ns as u8, addr, size))
}

/// maxNumberOfBlockLength of a 0x74 / 0x75 response.
pub fn max_block_length(uds: &[u8]) -> Option<u64> {
    let lfi = *uds.get(1)?;
    let n = (lfi >> 4) as usize;
    if n == 0 || n > 8 {
        return None;
    }
    Some(be(uds.get(2..2 + n)?))
}

fn request_transfer(o: &mut Out, positive: bool, uds: &[u8]) {
    if positive {
        if let Some(&lfi) = uds.get(1) {
            o.field(
                "Length format",
                format!("0x{lfi:02X} · {} bytes", lfi >> 4),
                1,
                1,
            );
        }
        if let Some(m) = max_block_length(uds) {
            let n = (uds[1] >> 4) as usize;
            o.field("maxNumberOfBlockLength", m.to_string(), 2, n);
            o.say(format!("max block {m} bytes"));
        }
        return;
    }
    let Some(&dfi) = uds.get(1) else { return };
    let comp = dfi >> 4;
    let enc = dfi & 0x0F;
    o.field(
        "Data format",
        format!(
            "0x{dfi:02X} · {}, {}",
            if comp == 0 {
                "no compression".to_string()
            } else {
                format!("compression {comp}")
            },
            if enc == 0 {
                "no encryption".to_string()
            } else {
                format!("encryption {enc}")
            }
        ),
        1,
        1,
    );
    if let Some(&alfid) = uds.get(2) {
        o.field(
            "Address and length format",
            format!(
                "0x{alfid:02X} · address {} bytes, size {} bytes",
                alfid & 0x0F,
                alfid >> 4
            ),
            2,
            1,
        );
    }
    if let Some((_, na, ns, addr, size)) = transfer_request(uds) {
        let (na, ns) = (na as usize, ns as usize);
        o.field(
            "Memory address",
            format!("0x{addr:0w$X}", w = na * 2),
            3,
            na,
        );
        o.field("Memory size", format!("{size} bytes"), 3 + na, ns);
        o.say(format!("0x{addr:0w$X}, {size} bytes", w = na * 2));
    }
}

#[cfg(test)]
mod tests;
