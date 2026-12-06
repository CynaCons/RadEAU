//! Agent access to a loaded database (DG-047): word search over services and
//! the full detail of one service.

use crate::{DiagDb, Did, Ecu, SecurityLevel, Service, Session, Timings};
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
