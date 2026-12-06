//! Pieces both importers share: compu methods, NRC names, request templates
//! and the UDS shape of a service (SID, sub-function, DID, RID).

use crate::{Compu, CompuEntry, Length, Param};
use radeau_catalog::{child, children, diag, text, Diagnostic, Node, Severity};

/// ISO 14229-1 negative response code names.
pub fn nrc_name(code: u8) -> &'static str {
    match code {
        0x10 => "generalReject",
        0x11 => "serviceNotSupported",
        0x12 => "subFunctionNotSupported",
        0x13 => "incorrectMessageLengthOrInvalidFormat",
        0x14 => "responseTooLong",
        0x21 => "busyRepeatRequest",
        0x22 => "conditionsNotCorrect",
        0x24 => "requestSequenceError",
        0x25 => "noResponseFromSubnetComponent",
        0x26 => "failurePreventsExecutionOfRequestedAction",
        0x31 => "requestOutOfRange",
        0x33 => "securityAccessDenied",
        0x34 => "authenticationRequired",
        0x35 => "invalidKey",
        0x36 => "exceedNumberOfAttempts",
        0x37 => "requiredTimeDelayNotExpired",
        0x50 => "certificateVerificationFailedInvalidTimePeriod",
        0x51 => "certificateVerificationFailedInvalidSignature",
        0x52 => "certificateVerificationFailedInvalidChainOfTrust",
        0x53 => "certificateVerificationFailedInvalidType",
        0x54 => "certificateVerificationFailedInvalidFormat",
        0x55 => "certificateVerificationFailedInvalidContent",
        0x56 => "certificateVerificationFailedInvalidScope",
        0x57 => "certificateVerificationFailedInvalidCertificate",
        0x58 => "ownershipVerificationFailed",
        0x59 => "challengeCalculationFailed",
        0x5A => "settingAccessRightsFailed",
        0x5B => "sessionKeyCreationDerivationFailed",
        0x5C => "configurationDataUsageFailed",
        0x5D => "deAuthenticationFailed",
        0x70 => "uploadDownloadNotAccepted",
        0x71 => "transferDataSuspended",
        0x72 => "generalProgrammingFailure",
        0x73 => "wrongBlockSequenceCounter",
        0x78 => "requestCorrectlyReceivedResponsePending",
        0x7E => "subFunctionNotSupportedInActiveSession",
        0x7F => "serviceNotSupportedInActiveSession",
        0x81 => "rpmTooHigh",
        0x82 => "rpmTooLow",
        0x83 => "engineIsRunning",
        0x84 => "engineIsNotRunning",
        0x85 => "engineRunTimeTooLow",
        0x86 => "temperatureTooHigh",
        0x87 => "temperatureTooLow",
        0x88 => "vehicleSpeedTooHigh",
        0x89 => "vehicleSpeedTooLow",
        0x8A => "throttlePedalTooHigh",
        0x8B => "throttlePedalTooLow",
        0x8C => "transmissionRangeNotInNeutral",
        0x8D => "transmissionRangeNotInGear",
        0x8F => "brakeSwitchesNotClosed",
        0x90 => "shifterLeverNotInPark",
        0x91 => "torqueConverterClutchLocked",
        0x92 => "voltageTooHigh",
        0x93 => "voltageTooLow",
        0x94 => "resourceTemporarilyNotAvailable",
        0x38..=0x4F => "reservedByExtendedDataLinkSecurityDocument",
        0xF0..=0xFE => "vehicleManufacturerSpecific",
        _ => "isoSAEReserved",
    }
}

/// Text of an element and all its descendants (DESC paragraphs).
pub fn all_text(n: &Node) -> String {
    let mut s = n.text.trim().to_string();
    for c in &n.children {
        let t = all_text(c);
        if !t.is_empty() {
            if !s.is_empty() {
                s.push(' ')
            }
            s.push_str(&t)
        }
    }
    s
}

/// UDS services that carry a sub-function byte (ISO 14229-1).
pub fn has_subfunction(sid: u8) -> bool {
    matches!(
        sid,
        0x10 | 0x11 | 0x19 | 0x27 | 0x28 | 0x29 | 0x31 | 0x3E | 0x83 | 0x84 | 0x85 | 0x86 | 0x87
    )
}

/// UDS services whose request carries a 16-bit DID at byte 1.
pub fn has_did(sid: u8) -> bool {
    matches!(sid, 0x22 | 0x2E | 0x2F | 0x24)
}

pub fn parse_float(s: &str) -> Option<f64> {
    let s = s.trim();
    if let Some(v) = radeau_catalog::parse_num(s) {
        return Some(v as f64);
    }
    if let Some(rest) = s.strip_prefix('-') {
        return radeau_catalog::parse_num(rest)
            .map(|v| -(v as f64))
            .or_else(|| s.parse().ok());
    }
    s.parse().ok()
}

pub fn parse_i64(s: &str) -> Option<i64> {
    let f = parse_float(s)?;
    (f.fract() == 0.0 && f.abs() < 9.0e18).then_some(f as i64)
}

/// A COMPU-METHOD element (ODX and AUTOSAR use the same tags).
pub fn compu(n: &Node, ds: &mut Vec<Diagnostic>) -> Compu {
    let category = text(n, "CATEGORY").unwrap_or_else(|| "IDENTICAL".into());
    let scales: Vec<&Node> = child(n, "COMPU-INTERNAL-TO-PHYS")
        .and_then(|c| child(c, "COMPU-SCALES"))
        .map(|c| children(c, "COMPU-SCALE").collect())
        .unwrap_or_default();
    let mut out = Compu {
        category: category.clone(),
        ..Default::default()
    };
    match category.as_str() {
        "IDENTICAL" => {
            out.factor = Some(1.0);
            out.offset = Some(0.0)
        }
        "LINEAR" => {
            if let Some((f, o)) = scales.first().and_then(|s| rational(s)) {
                out.factor = Some(f);
                out.offset = Some(o)
            } else {
                diag(
                    ds,
                    Severity::Warn,
                    n,
                    "LINEAR compu method without readable coefficients",
                );
            }
        }
        "TEXTTABLE" => {
            for s in &scales {
                let lo = text(s, "LOWER-LIMIT").and_then(|v| parse_i64(&v));
                let vt = child(s, "COMPU-CONST").and_then(|c| text(c, "VT"));
                match (lo, vt) {
                    (Some(value), Some(text)) => out.table.push(CompuEntry { value, text }),
                    _ => diag(
                        ds,
                        Severity::Warn,
                        s,
                        "text-table entry without LOWER-LIMIT or VT",
                    ),
                }
            }
        }
        other => diag(
            ds,
            Severity::Info,
            n,
            format!(
                "compu method {other} kept raw (only IDENTICAL, LINEAR and TEXTTABLE are read)"
            ),
        ),
    }
    out
}

/// `(factor, offset)` of a COMPU-SCALE with a degree-one numerator.
fn rational(scale: &Node) -> Option<(f64, f64)> {
    let r = child(scale, "COMPU-RATIONAL-COEFFS")?;
    let num: Vec<f64> = children(child(r, "COMPU-NUMERATOR")?, "V")
        .filter_map(|v| parse_float(&v.text))
        .collect();
    let den = child(r, "COMPU-DENOMINATOR")
        .and_then(|d| children(d, "V").next())
        .and_then(|v| parse_float(&v.text))
        .unwrap_or(1.0);
    if den == 0.0 || num.is_empty() || num.len() > 2 {
        return None;
    }
    Some((num.get(1).copied().unwrap_or(0.0) / den, num[0] / den))
}

pub fn hex_bytes(value: u64, bytes: u32, big_endian: bool) -> Vec<u8> {
    let mut v: Vec<u8> = (0..bytes)
        .rev()
        .map(|i| if i < 8 { (value >> (8 * i)) as u8 } else { 0 })
        .collect();
    if !big_endian {
        v.reverse()
    }
    v
}

pub fn hex(v: u64, bits: u32) -> String {
    let digits = bits.div_ceil(4).max(2) as usize;
    format!("0x{v:0digits$X}")
}

fn byte_len(p: &Param) -> Option<u32> {
    p.bit_length.filter(|b| b % 8 == 0).map(|b| b / 8)
}

/// Builds the request template and its fixed length (None when variable).
pub fn request_template(params: &[Param]) -> (String, Option<u32>) {
    let mut sorted: Vec<&Param> = params.iter().collect();
    sorted.sort_by_key(|p| (p.byte_pos.unwrap_or(u32::MAX), p.bit_pos.unwrap_or(0)));
    let mut tokens: Vec<String> = Vec::new();
    let mut cursor: u32 = 0;
    let mut fixed = true;
    let mut i = 0;
    while i < sorted.len() {
        let p = sorted[i];
        let Some(pos) = p.byte_pos else {
            tokens.push(format!("{{{}:*}}", p.name));
            fixed = false;
            i += 1;
            continue;
        };
        if pos > cursor {
            tokens.push(format!("{{?:{}}}", pos - cursor));
        }
        // Parameters packed into the same byte(s) with bit positions.
        let group: Vec<&Param> = sorted[i..]
            .iter()
            .take_while(|q| {
                q.byte_pos == Some(pos)
                    && (q.bit_pos.unwrap_or(0) > 0 || q.bit_length.is_some_and(|b| b % 8 != 0))
            })
            .copied()
            .collect();
        if group.len() > 1 || (group.len() == 1 && group[0].bit_pos.unwrap_or(0) > 0) {
            let bits = group
                .iter()
                .map(|q| q.bit_pos.unwrap_or(0) + q.bit_length.unwrap_or(8))
                .max()
                .unwrap_or(8);
            let width = bits.div_ceil(8);
            if group.iter().all(|q| q.coded_value.is_some()) {
                let mut v = 0u64;
                for q in &group {
                    let c = q
                        .coded_value
                        .as_deref()
                        .and_then(|h| u64::from_str_radix(h.trim_start_matches("0x"), 16).ok())
                        .unwrap_or(0);
                    v |= c << q.bit_pos.unwrap_or(0);
                }
                tokens.extend(hex_bytes(v, width, true).iter().map(|b| format!("{b:02X}")));
            } else {
                let names: Vec<&str> = group.iter().map(|q| q.name.as_str()).collect();
                tokens.push(format!("{{{}:{width}}}", names.join("+")));
            }
            cursor = pos + width;
            i += group.len();
            continue;
        }
        match (byte_len(p), &p.coded_value) {
            (Some(n), Some(h)) => {
                let v = u64::from_str_radix(h.trim_start_matches("0x"), 16).unwrap_or(0);
                tokens.extend(hex_bytes(v, n, true).iter().map(|b| format!("{b:02X}")));
                cursor = pos + n;
            }
            (Some(n), None) => {
                tokens.push(format!("{{{}:{n}}}", p.name));
                cursor = pos + n;
            }
            (None, _) => {
                let detail = match &p.length {
                    Length::MinMax { max: Some(m), .. } => format!("..{m}"),
                    _ => "*".into(),
                };
                tokens.push(format!("{{{}:{detail}}}", p.name));
                fixed = false;
            }
        }
        i += 1;
    }
    (tokens.join(" "), fixed.then_some(cursor))
}

/// SID, sub-function, DID and RID from the request's coded constants.
pub fn uds_shape(request: &[Param]) -> (Option<u8>, Option<u8>, Option<u16>, Option<u16>) {
    let coded_at = |pos: u32, bits: u32| {
        request
            .iter()
            .find(|p| {
                p.byte_pos == Some(pos)
                    && p.bit_pos.unwrap_or(0) == 0
                    && p.bit_length == Some(bits)
                    && p.coded_value.is_some()
            })
            .and_then(|p| {
                u64::from_str_radix(p.coded_value.as_deref()?.trim_start_matches("0x"), 16).ok()
            })
    };
    let sid = coded_at(0, 8).map(|v| v as u8);
    let sub = sid
        .filter(|s| has_subfunction(*s))
        .and_then(|_| coded_at(1, 8))
        .map(|v| v as u8);
    let did = sid
        .filter(|s| has_did(*s))
        .and_then(|_| coded_at(1, 16))
        .map(|v| v as u16);
    let rid = sid
        .filter(|s| *s == 0x31)
        .and_then(|_| coded_at(2, 16))
        .map(|v| v as u16);
    (sid, sub, did, rid)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn coded(name: &str, pos: u32, v: u64, bits: u32) -> Param {
        Param {
            name: name.into(),
            kind: "codedConst".into(),
            byte_pos: Some(pos),
            bit_length: Some(bits),
            coded_value: Some(hex(v, bits)),
            ..Default::default()
        }
    }

    #[test]
    fn templates_name_the_bytes_to_fill() {
        let p = vec![
            coded("SID", 0, 0x2E, 8),
            coded("DID", 1, 0xF190, 16),
            Param {
                name: "VIN".into(),
                byte_pos: Some(3),
                bit_length: Some(136),
                ..Default::default()
            },
        ];
        assert_eq!(request_template(&p), ("2E F1 90 {VIN:17}".into(), Some(20)));
        assert_eq!(uds_shape(&p), (Some(0x2E), None, Some(0xF190), None));
    }

    #[test]
    fn packed_bits_and_variable_lengths() {
        let mut a = coded("A", 1, 1, 2);
        a.bit_pos = Some(0);
        let mut b = coded("B", 1, 2, 2);
        b.bit_pos = Some(2);
        let tail = Param {
            name: "Data".into(),
            byte_pos: Some(2),
            length: Length::MinMax {
                min: Some(0),
                max: Some(8),
                termination: None,
            },
            ..Default::default()
        };
        let p = vec![coded("SID", 0, 0x31, 8), a, b, tail];
        assert_eq!(request_template(&p), ("31 09 {Data:..8}".into(), None));
    }

    #[test]
    fn nrc_names_follow_iso_14229() {
        assert_eq!(nrc_name(0x78), "requestCorrectlyReceivedResponsePending");
        assert_eq!(nrc_name(0x7F), "serviceNotSupportedInActiveSession");
        assert_eq!(nrc_name(0x40), "reservedByExtendedDataLinkSecurityDocument");
    }
}
