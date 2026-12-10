//! Diagnostic databases for the DoIP tester (SRS_diagnostics §10,
//! DG-040..048): ODX-D (`.pdx`, `.odx-d`, ODX 2.2 and 2.0.1) and the classic
//! AUTOSAR Diagnostic Extract (DEXT ARXML) imported into one [`DiagDb`] model
//! that agents list and search.
//!
//! Absent values are `None` (JSON `null`), never guessed. Every element that
//! cannot be read becomes a [`Diagnostic`], never a silent skip.

mod common;
mod dext;
mod odx;
pub mod query;
mod zip;

pub use common::nrc_name;
pub use query::{decode_params, DecodedParam, ServiceQuery, ServiceSummary, ServicesResult};
pub use radeau_catalog::{Diagnostic, ImportError, Severity};

use serde::Serialize;

/// Largest single XML document (same as the ARXML catalog).
pub const MAX_XML_BYTES: usize = 64 * 1024 * 1024;
/// Largest database file on disk (`.pdx`, `.odx-d` or `.arxml`).
pub const MAX_FILE_BYTES: usize = 64 * 1024 * 1024;
/// Largest sum of uncompressed PDX members that are read.
pub const MAX_PDX_UNCOMPRESSED: u64 = 256 * 1024 * 1024;

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum DbKind {
    Odx,
    Dext,
}

/// One imported diagnostic database.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagDb {
    pub kind: DbKind,
    /// `2.2.0`, `2.0.1` (ODX MODEL-VERSION) or the AUTOSAR schema file.
    pub version: Option<String>,
    pub ecus: Vec<Ecu>,
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Ecu {
    /// ECU name: the ODX base variant, or the DEXT ECU instance / table.
    pub name: String,
    /// ODX ECU variant name; `None` for a base variant and for DEXT.
    pub variant: Option<String>,
    pub long_name: Option<String>,
    /// `baseVariant`, `ecuVariant` or `serviceTable`.
    pub layer: String,
    /// DoIP logical address of the ECU.
    pub logical_address: Option<u16>,
    pub functional_address: Option<u16>,
    pub gateway_address: Option<u16>,
    pub tester_address: Option<u16>,
    pub timings: Timings,
    pub sessions: Vec<Session>,
    pub security_levels: Vec<SecurityLevel>,
    pub services: Vec<Service>,
    pub dids: Vec<Did>,
    pub routines: Vec<Routine>,
}

#[derive(Debug, Clone, Copy, Serialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Timings {
    pub p2_ms: Option<f64>,
    pub p2_star_ms: Option<f64>,
    pub s3_ms: Option<f64>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    pub name: String,
    /// The 0x10 sub-function that enters it.
    pub id: Option<u8>,
    pub p2_ms: Option<f64>,
    pub p2_star_ms: Option<f64>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SecurityLevel {
    pub name: String,
    /// Level number: (requestSeed + 1) / 2.
    pub level: Option<u8>,
    /// The odd 0x27 sub-function that requests the seed.
    pub request_seed: Option<u8>,
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Service {
    pub name: String,
    pub long_name: Option<String>,
    pub description: Option<String>,
    pub sid: Option<u8>,
    pub subfunction: Option<u8>,
    pub did: Option<u16>,
    pub rid: Option<u16>,
    /// `physical`, `functional` or `functionalOrPhysical`; `None` when the
    /// database does not say.
    pub addressing: Option<String>,
    /// Request bytes in hex; `{Name:N}` is a value of N bytes the caller
    /// fills, `{Name:*}` one of variable length (SRS_diagnostics §10).
    pub request_template: String,
    /// Request length in bytes when every parameter has a fixed length.
    pub request_length: Option<u32>,
    pub params: Vec<Param>,
    pub positive_response: Vec<Param>,
    pub negative_responses: Vec<Nrc>,
    /// Sessions the service is allowed in (empty: no restriction stated).
    pub sessions: Vec<String>,
    /// Security levels needed (empty: none stated).
    pub security: Vec<String>,
    /// DID table a multiplexed read uses (ODX TABLE-KEY).
    pub did_table: Option<String>,
    /// Layer (ODX) or element path (DEXT) that defines the service.
    pub defined_in: String,
}

#[derive(Debug, Clone, Serialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Param {
    pub name: String,
    /// codedConst, value, physConst, reserved, matchingRequestParam,
    /// tableKey, tableStruct, lengthKey, nrcConst, dataElement, …
    pub kind: String,
    pub semantic: Option<String>,
    pub byte_pos: Option<u32>,
    pub bit_pos: Option<u32>,
    /// Fixed length in bits; `None` when the length varies (see `length`).
    pub bit_length: Option<u32>,
    pub length: Length,
    /// Coded base type (A_UINT32, A_ASCIISTRING, …, or the SW-BASE-TYPE).
    #[serde(rename = "type")]
    pub base_type: Option<String>,
    /// Constant coded value (hex) for codedConst / physConst / reserved.
    pub coded_value: Option<String>,
    pub unit: Option<String>,
    pub compu: Option<Compu>,
}

#[derive(Debug, Clone, Serialize, Default, PartialEq)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum Length {
    #[default]
    Standard,
    /// MIN-MAX-LENGTH-TYPE, bytes.
    MinMax {
        min: Option<u32>,
        max: Option<u32>,
        termination: Option<String>,
    },
    /// LEADING-LENGTH-INFO-TYPE: a length prefix of `bits` bits.
    LeadingLength { bits: Option<u32> },
    /// PARAM-LENGTH-INFO-TYPE: length given by another parameter.
    ParamLength { key: Option<String> },
    /// Variable-size array (DEXT): up to `max` elements.
    VariableArray { max: Option<u32> },
    /// Length depends on a table row (TABLE-STRUCT).
    Table,
    /// Not determined; a diagnostic says why.
    Unknown,
}

#[derive(Debug, Clone, Serialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct Compu {
    /// IDENTICAL, LINEAR, SCALE-LINEAR, TEXTTABLE, … as written.
    pub category: String,
    pub factor: Option<f64>,
    pub offset: Option<f64>,
    pub table: Vec<CompuEntry>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct CompuEntry {
    pub value: i64,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct Nrc {
    pub code: u8,
    pub name: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Did {
    pub id: u16,
    pub name: String,
    /// Record length in bytes when known.
    pub length: Option<u32>,
    /// Byte positions are relative to the data record (after the DID).
    pub params: Vec<Param>,
    /// The ODX DID table that lists it, for a multiplexed read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Routine {
    pub id: u16,
    pub name: String,
    /// Routine-control sub-functions offered: 1 start, 2 stop, 3 results.
    pub control_types: Vec<u8>,
    pub services: Vec<String>,
}

/// Imports a database file's bytes. `name` (a path or file name) picks the
/// format by extension; the content decides when the extension says nothing.
pub fn import_bytes(name: &str, bytes: &[u8]) -> Result<(DiagDb, Vec<Diagnostic>), ImportError> {
    if bytes.len() > MAX_FILE_BYTES {
        return Err(ImportError::new(format!(
            "database exceeds 64 MiB limit ({} bytes)",
            bytes.len()
        )));
    }
    let lower = name.to_ascii_lowercase();
    if bytes.starts_with(b"PK\x03\x04") || lower.ends_with(".pdx") {
        return odx::import_pdx(bytes);
    }
    let text = radeau_catalog::decode_xml_text(bytes)?;
    if lower.ends_with(".arxml") || root_is(&text, "AUTOSAR") {
        dext::import(&text)
    } else if lower.contains(".odx") || root_is(&text, "ODX") {
        odx::import_documents(vec![(name.to_string(), text)])
    } else {
        Err(ImportError::new(
            "not a diagnostic database: expected .pdx, .odx-d or DEXT .arxml",
        ))
    }
}

/// Imports a file from disk (DG-046, DG-042 size budget).
pub fn import_path(path: &std::path::Path) -> Result<(DiagDb, Vec<Diagnostic>), ImportError> {
    let meta = std::fs::metadata(path)
        .map_err(|e| ImportError::new(format!("{}: {e}", path.display())))?;
    if meta.len() > MAX_FILE_BYTES as u64 {
        return Err(ImportError::new(format!(
            "database exceeds 64 MiB limit ({} bytes)",
            meta.len()
        )));
    }
    let bytes =
        std::fs::read(path).map_err(|e| ImportError::new(format!("{}: {e}", path.display())))?;
    import_bytes(&path.to_string_lossy(), &bytes)
}

fn root_is(text: &str, tag: &str) -> bool {
    let mut rest = text;
    loop {
        let Some(i) = rest.find('<') else {
            return false;
        };
        rest = &rest[i + 1..];
        if rest.starts_with('?') || rest.starts_with('!') {
            continue;
        }
        let name: String = rest
            .chars()
            .take_while(|c| !c.is_whitespace() && *c != '>' && *c != '/')
            .collect();
        return name.rsplit(':').next() == Some(tag);
    }
}

impl DiagDb {
    pub fn service_count(&self) -> usize {
        self.ecus.iter().map(|e| e.services.len()).sum()
    }

    /// DG-048: the P2 / P2* defaults for a DoIP target address: the ECUs
    /// whose logical (else functional) address matches; a database with a
    /// single timed ECU and no address applies to every target.
    pub fn timings_for_address(&self, address: u16) -> Option<Timings> {
        let timed = || self.ecus.iter().filter(|e| e.timings != Timings::default());
        let mut hits: Vec<&Ecu> = timed()
            .filter(|e| e.logical_address == Some(address))
            .collect();
        if hits.is_empty() {
            hits = timed()
                .filter(|e| e.functional_address == Some(address))
                .collect();
        }
        if hits.is_empty() {
            let all: Vec<&Ecu> = timed().collect();
            if let [only] = all.as_slice() {
                if only.logical_address.is_none() {
                    hits.push(only)
                }
            }
        }
        // Variants of one ECU share its address: the longest wait wins, so a
        // default never turns a slow variant's answer into a timeout.
        let max = |f: fn(&Timings) -> Option<f64>| {
            hits.iter()
                .filter_map(|e| f(&e.timings))
                .fold(None, |m: Option<f64>, v| Some(m.map_or(v, |m| m.max(v))))
        };
        (!hits.is_empty()).then(|| Timings {
            p2_ms: max(|t| t.p2_ms),
            p2_star_ms: max(|t| t.p2_star_ms),
            s3_ms: max(|t| t.s3_ms),
        })
    }

    /// DG-050: the service a captured request calls, by the fixed leading
    /// bytes of each request template (`22 F1 90` beats `22`). ECUs at
    /// `address` are tried first, then every ECU. Returns (ECU id, service).
    pub fn match_request(&self, address: Option<u16>, request: &[u8]) -> Option<(String, String)> {
        let at = |e: &Ecu| {
            address.is_some_and(|a| e.logical_address == Some(a) || e.functional_address == Some(a))
        };
        let best = |only_at: bool| {
            let mut best: Option<(usize, &Ecu, &Service)> = None;
            for e in self.ecus.iter().filter(|e| !only_at || at(e)) {
                for s in &e.services {
                    let prefix = template_prefix(&s.request_template);
                    let n = if prefix.is_empty() {
                        // No template: the SID alone, the weakest match.
                        match s.sid {
                            Some(sid) if request.first() == Some(&sid) => 1,
                            _ => continue,
                        }
                    } else if request.starts_with(&prefix) {
                        prefix.len()
                    } else {
                        continue;
                    };
                    if best.is_none_or(|(m, _, _)| n > m) {
                        best = Some((n, e, s));
                    }
                }
            }
            best.map(|(_, e, s)| (e.id().to_string(), s.name.clone()))
        };
        best(true).or_else(|| best(false))
    }

    /// Finds an ECU by variant name, then by base name (base variant first).
    pub fn ecu(&self, name: &str) -> Option<&Ecu> {
        self.ecus
            .iter()
            .find(|e| {
                e.variant
                    .as_deref()
                    .is_some_and(|v| v.eq_ignore_ascii_case(name))
            })
            .or_else(|| {
                self.ecus
                    .iter()
                    .find(|e| e.variant.is_none() && e.name.eq_ignore_ascii_case(name))
            })
    }
}

/// The fixed bytes a request template starts with: hex tokens up to the
/// first `{Name:N}` parameter.
pub fn template_prefix(template: &str) -> Vec<u8> {
    template
        .split_whitespace()
        .map_while(|t| u8::from_str_radix(t, 16).ok().filter(|_| t.len() == 2))
        .collect()
}

impl Ecu {
    /// The name agents pass as `ecu`: the variant when there is one.
    pub fn id(&self) -> &str {
        self.variant.as_deref().unwrap_or(&self.name)
    }
}

#[cfg(test)]
mod tests;
