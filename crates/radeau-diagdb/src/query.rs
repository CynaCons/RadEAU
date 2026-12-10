//! Agent access to a loaded database (DG-047): word search over services and
//! the full detail of one service.

use crate::{DiagDb, Did, Ecu, Length, Param, Routine, SecurityLevel, Service, Session, Timings};
use serde::{Deserialize, Serialize};

pub const DEFAULT_LIMIT: usize = 50;
pub const MAX_LIMIT: usize = 2000;

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum SidParam {
    Num(u8),
    Text(String),
}

impl SidParam {
    fn value(&self) -> Result<u8, String> {
        match self {
            SidParam::Num(n) => Ok(*n),
            SidParam::Text(t) => {
                let t = t.trim();
                let h = t
                    .strip_prefix("0x")
                    .or_else(|| t.strip_prefix("0X"))
                    .unwrap_or(t);
                u8::from_str_radix(h, 16).map_err(|_| format!("sid {t:?} is not a hex byte"))
            }
        }
    }
}

/// `diag_services` parameters.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServiceQuery {
    pub ecu: Option<String>,
    /// Every word must appear in the name, long name, description or DID /
    /// RID hex (case-insensitive); a multiplexed read also matches on the
    /// names of its table's DIDs.
    pub query: Option<String>,
    pub sid: Option<SidParam>,
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DidRef {
    pub id: u16,
    pub name: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceSummary {
    pub ecu: String,
    pub name: String,
    pub long_name: Option<String>,
    pub sid: Option<u8>,
    pub subfunction: Option<u8>,
    pub did: Option<u16>,
    pub rid: Option<u16>,
    pub request_template: String,
    pub addressing: Option<String>,
    pub sessions: Vec<String>,
    pub security: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub matched_dids: Vec<DidRef>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServicesResult {
    pub total: usize,
    pub truncated: bool,
    pub services: Vec<ServiceSummary>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EcuSummary {
    /// What to pass as `ecu`: the variant when there is one.
    pub id: String,
    pub name: String,
    pub variant: Option<String>,
    pub long_name: Option<String>,
    pub layer: String,
    pub logical_address: Option<u16>,
    pub functional_address: Option<u16>,
    pub gateway_address: Option<u16>,
    pub tester_address: Option<u16>,
    pub timings: Timings,
    pub sessions: Vec<Session>,
    pub security_levels: Vec<SecurityLevel>,
    pub service_count: usize,
    pub did_count: usize,
    pub routine_count: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceDetail {
    pub ecu: EcuSummary,
    pub service: Service,
    /// The DID record(s) the service reads or writes.
    pub dids: Vec<Did>,
}

fn did_hay(d: &Did) -> String {
    format!("{} {:04x} 0x{:04x}", d.name.to_lowercase(), d.id, d.id)
}

fn service_hay(s: &Service) -> String {
    let mut h = format!(
        "{} {} {}",
        s.name,
        s.long_name.as_deref().unwrap_or(""),
        s.description.as_deref().unwrap_or("")
    )
    .to_lowercase();
    for id in [s.did, s.rid].into_iter().flatten() {
        h.push_str(&format!(" {id:04x} 0x{id:04x}"));
    }
    h
}

impl Ecu {
    pub fn summary(&self) -> EcuSummary {
        EcuSummary {
            id: self.id().to_string(),
            name: self.name.clone(),
            variant: self.variant.clone(),
            long_name: self.long_name.clone(),
            layer: self.layer.clone(),
            logical_address: self.logical_address,
            functional_address: self.functional_address,
            gateway_address: self.gateway_address,
            tester_address: self.tester_address,
            timings: self.timings,
            sessions: self.sessions.clone(),
            security_levels: self.security_levels.clone(),
            service_count: self.services.len(),
            did_count: self.dids.len(),
            routine_count: self.routines.len(),
        }
    }
}

impl DiagDb {
    fn ecus_for(&self, ecu: Option<&str>) -> Result<Vec<&Ecu>, String> {
        match ecu {
            None => Ok(self.ecus.iter().collect()),
            Some(name) => self.ecu(name).map(|e| vec![e]).ok_or_else(|| {
                let ids: Vec<&str> = self.ecus.iter().map(Ecu::id).collect();
                format!("no ECU {name:?}; the database has {}", ids.join(", "))
            }),
        }
    }

    /// DG-047: `diag_services`.
    pub fn services(&self, q: &ServiceQuery) -> Result<ServicesResult, String> {
        let limit = q.limit.unwrap_or(DEFAULT_LIMIT);
        if limit == 0 || limit > MAX_LIMIT {
            return Err(format!("limit must be 1..={MAX_LIMIT}"));
        }
        let sid = q.sid.as_ref().map(SidParam::value).transpose()?;
        let words: Vec<String> = q
            .query
            .as_deref()
            .unwrap_or("")
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();
        let mut out = Vec::new();
        let mut total = 0;
        for e in self.ecus_for(q.ecu.as_deref())? {
            for s in &e.services {
                if sid.is_some_and(|x| s.sid != Some(x)) {
                    continue;
                }
                let hay = service_hay(s);
                let rest: Vec<&String> =
                    words.iter().filter(|w| !hay.contains(w.as_str())).collect();
                let matched_dids: Vec<DidRef> = if rest.is_empty() {
                    Vec::new()
                } else if s.did_table.is_some() {
                    let hits: Vec<DidRef> = e
                        .dids
                        .iter()
                        .filter(|d| d.table.is_some() && d.table == s.did_table)
                        .filter(|d| {
                            let dh = did_hay(d);
                            rest.iter().all(|w| dh.contains(w.as_str()))
                        })
                        .map(|d| DidRef {
                            id: d.id,
                            name: d.name.clone(),
                        })
                        .collect();
                    if hits.is_empty() {
                        continue;
                    }
                    hits
                } else {
                    continue;
                };
                total += 1;
                if out.len() < limit {
                    out.push(ServiceSummary {
                        ecu: e.id().to_string(),
                        name: s.name.clone(),
                        long_name: s.long_name.clone(),
                        sid: s.sid,
                        subfunction: s.subfunction,
                        did: s.did,
                        rid: s.rid,
                        request_template: s.request_template.clone(),
                        addressing: s.addressing.clone(),
                        sessions: s.sessions.clone(),
                        security: s.security.clone(),
                        matched_dids,
                    });
                }
            }
        }
        Ok(ServicesResult {
            total,
            truncated: total > out.len(),
            services: out,
        })
    }

    /// DG-047: `diag_service`, by short name (or long name), case-insensitive.
    pub fn service(&self, ecu: Option<&str>, name: &str) -> Result<ServiceDetail, String> {
        let mut hits = Vec::new();
        for e in self.ecus_for(ecu)? {
            if let Some(s) = e
                .services
                .iter()
                .find(|s| s.name.eq_ignore_ascii_case(name))
                .or_else(|| {
                    e.services.iter().find(|s| {
                        s.long_name
                            .as_deref()
                            .is_some_and(|l| l.eq_ignore_ascii_case(name))
                    })
                })
            {
                hits.push((e, s))
            }
        }
        match hits.as_slice() {
            [] => Err(format!(
                "no service {name:?}{}; diag_services lists the names",
                ecu.map(|e| format!(" in ECU {e:?}")).unwrap_or_default()
            )),
            [(e, s)] => Ok(self.detail(e, s)),
            many => {
                let ids: Vec<&str> = many.iter().map(|(e, _)| e.id()).collect();
                Err(format!(
                    "service {name:?} exists in several ECUs ({}); pass `ecu`",
                    ids.join(", ")
                ))
            }
        }
    }

    fn detail(&self, e: &Ecu, s: &Service) -> ServiceDetail {
        let dids = if s.did_table.is_some() {
            e.dids
                .iter()
                .filter(|d| d.table == s.did_table)
                .cloned()
                .collect()
        } else {
            s.did
                .and_then(|id| e.dids.iter().find(|d| d.id == id).cloned())
                .into_iter()
                .collect()
        };
        ServiceDetail {
            ecu: e.summary(),
            service: s.clone(),
            dids,
        }
    }
}

// ------------------------------------------------------------ decoding (DG-055)

/// One parameter of a DID record or a response, decoded with the database.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DecodedParam {
    pub name: String,
    /// Physical value as shown: a number, the text-table entry, a string in
    /// quotes or hex bytes.
    pub value: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// Byte offset in the data given and length in bytes.
    pub offset: usize,
    pub len: usize,
}

/// Parameter kinds that carry data (constants, keys and reserved bits do not).
fn carries_data(p: &Param) -> bool {
    !matches!(
        p.kind.as_str(),
        "codedConst"
            | "reserved"
            | "matchingRequestParam"
            | "nrcConst"
            | "physConst"
            | "lengthKey"
            | "tableKey"
            | "system"
            | "dynamic"
    )
}

fn type_is(p: &Param, words: &[&str]) -> bool {
    let t = p.base_type.as_deref().unwrap_or("").to_ascii_uppercase();
    words.iter().any(|w| t.contains(w))
}

fn is_text(p: &Param) -> bool {
    type_is(p, &["ASCII", "UTF8", "UNICODE", "STRING"])
}

/// Bytes a parameter takes at `start` in `data`: its fixed bit length, or a
/// MIN-MAX length up to its termination (the terminator counted), else the
/// rest of the data.
fn param_bytes(p: &Param, start: usize, data: &[u8]) -> Option<usize> {
    let rest = data.len().checked_sub(start)?;
    if let Some(bits) = p.bit_length {
        return Some(p.bit_pos.unwrap_or(0).saturating_add(bits).div_ceil(8) as usize);
    }
    match &p.length {
        Length::MinMax {
            max, termination, ..
        } => {
            let cap = max.map_or(rest, |m| (m as usize).min(rest));
            let term = termination.as_deref().unwrap_or("END-OF-PDU");
            let stop = match term {
                "ZERO" => data[start..start + cap].iter().position(|&b| b == 0),
                "HEX-FF" => data[start..start + cap].iter().position(|&b| b == 0xff),
                _ => None,
            };
            Some(stop.map_or(cap, |i| i + 1))
        }
        _ => Some(rest),
    }
}

/// `v` without trailing zeros: 12.34, 5, -40.
pub fn fmt_number(v: f64) -> String {
    if !v.is_finite() {
        return v.to_string();
    }
    let r = (v * 1e6).round() / 1e6;
    if r == r.trunc() && r.abs() < 1e15 {
        format!("{}", r as i64)
    } else {
        let s = format!("{r:.6}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

fn hex_bytes(b: &[u8]) -> String {
    b.iter()
        .map(|x| format!("{x:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Shown text: printable characters, trailing NUL / 0xFF padding dropped.
pub fn text_value(b: &[u8]) -> String {
    let end = b
        .iter()
        .rposition(|&x| x != 0 && x != 0xff)
        .map_or(0, |i| i + 1);
    let s: String = b[..end]
        .iter()
        .map(|&c| {
            if (0x20..0x7f).contains(&c) {
                c as char
            } else {
                '.'
            }
        })
        .collect();
    format!("\"{s}\"")
}

/// Decodes `params` (byte positions relative to `data`). Parameters that
/// carry no data are skipped; one past the end of `data` ends the list.
pub fn decode_params(params: &[Param], data: &[u8]) -> Vec<DecodedParam> {
    let mut out = Vec::new();
    for p in params.iter().filter(|p| carries_data(p)) {
        let Some(start) = p.byte_pos.map(|b| b as usize) else {
            continue;
        };
        let Some(n) = param_bytes(p, start, data) else {
            continue;
        };
        if n == 0 || start.saturating_add(n) > data.len() {
            continue;
        }
        let raw = &data[start..start + n];
        let value = if is_text(p) {
            text_value(raw)
        } else if type_is(p, &["BYTEFIELD"]) || p.bit_length.is_none_or(|b| b > 64) {
            hex_bytes(raw)
        } else {
            let bits = p.bit_length.unwrap_or(8);
            let mut acc: u128 = 0;
            for &b in raw {
                acc = (acc << 8) | u128::from(b);
            }
            // A hostile database's BIT-POSITION of 128 or more shifts all out.
            let shifted = acc.checked_shr(p.bit_pos.unwrap_or(0)).unwrap_or(0);
            let mask = if bits >= 128 {
                u128::MAX
            } else {
                (1u128 << bits) - 1
            };
            let u = (shifted & mask) as u64;
            let float = type_is(p, &["FLOAT"]);
            let signed = !float
                && (type_is(p, &["A_INT", "SINT"])
                    || p.base_type
                        .as_deref()
                        .is_some_and(|t| t.to_ascii_lowercase().starts_with("int")));
            let raw_num: f64 = if float && bits == 32 {
                f64::from(f32::from_bits(u as u32))
            } else if float && bits == 64 {
                f64::from_bits(u)
            } else if signed && bits > 0 && bits < 64 && u >> (bits - 1) & 1 == 1 {
                // In i128: a 63-bit value minus 2^63 overflows i64.
                (i128::from(u) - (1i128 << bits)) as f64
            } else {
                u as f64
            };
            match &p.compu {
                Some(c) if !c.table.is_empty() => c
                    .table
                    .iter()
                    .find(|e| e.value as f64 == raw_num)
                    .map_or_else(|| fmt_number(raw_num), |e| e.text.clone()),
                Some(c) if c.factor.is_some() || c.offset.is_some() => {
                    fmt_number(raw_num * c.factor.unwrap_or(1.0) + c.offset.unwrap_or(0.0))
                }
                _ => fmt_number(raw_num),
            }
        };
        out.push(DecodedParam {
            name: p.name.clone(),
            value,
            unit: p.unit.clone(),
            offset: start,
            len: n,
        });
    }
    out
}

impl Did {
    /// Bytes this DID's record takes at the start of `data`, when the
    /// database says (a fixed length, or a terminated string at the end).
    pub fn record_len(&self, data: &[u8]) -> Option<usize> {
        if let Some(n) = self.length {
            return Some(n as usize);
        }
        let mut end = 0usize;
        for p in &self.params {
            let start = p.byte_pos? as usize;
            if p.bit_length.is_none() && !matches!(p.length, Length::MinMax { .. }) {
                return None;
            }
            end = end.max(start.saturating_add(param_bytes(p, start, data)?));
        }
        (end > 0).then_some(end)
    }
}

impl DiagDb {
    fn at_address(&self, address: Option<u16>) -> impl Iterator<Item = &Ecu> {
        let first = self.ecus.iter().filter(move |e| {
            address.is_some_and(|a| e.logical_address == Some(a) || e.functional_address == Some(a))
        });
        first.chain(self.ecus.iter())
    }

    /// DG-055: the DID record `id`, from the ECUs at `address` first.
    pub fn did(&self, address: Option<u16>, id: u16) -> Option<&Did> {
        self.at_address(address)
            .find_map(|e| e.dids.iter().find(|d| d.id == id))
    }

    /// DG-055: the routine `rid` and the RoutineControl service for
    /// `control` (1 start, 2 stop, 3 results), ECUs at `address` first.
    pub fn routine(
        &self,
        address: Option<u16>,
        rid: u16,
        control: u8,
    ) -> Option<(&Routine, Option<&Service>)> {
        self.at_address(address).find_map(|e| {
            let r = e.routines.iter().find(|r| r.id == rid)?;
            let s = e.services.iter().find(|s| {
                s.sid == Some(0x31) && s.rid == Some(rid) && s.subfunction == Some(control)
            });
            Some((r, s))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn param(bit_pos: u32, bits: u32, base: &str) -> Param {
        Param {
            name: "P".into(),
            kind: "value".into(),
            byte_pos: Some(0),
            bit_pos: Some(bit_pos),
            bit_length: Some(bits),
            base_type: Some(base.into()),
            ..Param::default()
        }
    }

    #[test]
    fn hostile_positions_and_widths_do_not_panic_dg_055() {
        // DG-055: a database's positions are input too. A 63-bit signed
        // value with its sign set, a BIT-POSITION past 128 and one near
        // u32::MAX decode (or are skipped) instead of overflowing.
        let data = [0xC0, 0, 0, 0, 0, 0, 0, 0];
        let v = decode_params(&[param(0, 63, "A_INT64")], &data);
        assert_eq!(v[0].value, fmt_number(-(2f64.powi(62))));
        let long = [0xFFu8; 24];
        assert_eq!(
            decode_params(&[param(130, 8, "A_UINT32")], &long)[0].value,
            "0"
        );
        assert!(decode_params(&[param(u32::MAX - 1, 8, "A_UINT32")], &data).is_empty());
        let did = Did {
            id: 0xF190,
            name: "D".into(),
            length: None,
            params: vec![param(u32::MAX, 8, "A_UINT32")],
            table: None,
        };
        assert!(did.record_len(&data).is_some());
    }
}
