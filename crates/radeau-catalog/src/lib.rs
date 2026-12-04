//! Bounded AUTOSAR communication-extract import and SOME/IP signal decoding.

use quick_xml::{events::Event as XmlEvent, Reader, XmlVersion};
use serde::Serialize;
use std::{
    collections::{BTreeMap, HashMap},
    error::Error,
    fmt,
};

pub const MAX_ARXML_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warn,
    Info,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub severity: Severity,
    pub path: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportError {
    pub message: String,
    pub diagnostics: Vec<Diagnostic>,
}
impl ImportError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            diagnostics: Vec::new(),
        }
    }

    fn with_diagnostics(message: impl Into<String>, diagnostics: Vec<Diagnostic>) -> Self {
        Self {
            message: message.into(),
            diagnostics,
        }
    }
}
impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}
impl Error for ImportError {}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum BaseType {
    U8,
    U16,
    U32,
    U64,
    I8,
    S16,
    I32,
    I64,
    F32,
    F64,
    Bool,
}
impl BaseType {
    pub fn byte_len(self) -> usize {
        match self {
            Self::U8 | Self::I8 | Self::Bool => 1,
            Self::U16 | Self::S16 => 2,
            Self::U32 | Self::I32 | Self::F32 => 4,
            Self::U64 | Self::I64 | Self::F64 => 8,
        }
    }
}

/// Byte order of a signal on the wire. SOME/IP defaults to big endian; an
/// adaptive extract can switch an event to little endian through the
/// `BYTE-ORDER` of the SOME/IP transformation props mapped to it.
#[derive(Debug, Clone, Copy, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ByteOrder {
    #[default]
    Big,
    Little,
}

/// One entry of a `BITFIELD_TEXTTABLE` compu method: the label applies when
/// `raw & mask == value`. The signal itself keeps its full container width;
/// to set a flag, OR `value` into the raw container under `mask`.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BitfieldEntry {
    pub mask: u64,
    pub value: u64,
    pub label: String,
}

/// A fixed-offset field of an event payload.
///
/// `byte_offset` counts from the first byte after the 16-byte SOME/IP
/// header. `name` is the element path inside the event's data type, joined
/// with `.` and indexed with `[i]` for fixed arrays (for example
/// `Objects[2].PosX`); E2E header fields are named `E2E_CRC`, `E2E_Length`,
/// `E2E_Counter` and `E2E_DataID`.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Signal {
    pub name: String,
    pub byte_offset: usize,
    pub byte_len: usize,
    pub base: BaseType,
    #[serde(default)]
    pub byte_order: ByteOrder,
    pub factor: f64,
    pub offset: f64,
    pub unit: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub value_table: BTreeMap<i64, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bitfield: Vec<BitfieldEntry>,
}
impl Signal {
    /// True for the E2E header fields the E2E stamper writes (`E2E_*`).
    pub fn is_e2e_header(&self) -> bool {
        self.name.starts_with("E2E_")
    }
}
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum EventKind {
    Event,
    FieldNotifier,
}

/// AUTOSAR E2E profile of an event. Profiles 4 to 7 carry an explicit
/// header in the payload (see [`E2eProfile::header`]).
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
pub enum E2eProfile {
    P04,
    P05,
    P06,
    P07,
}

/// The E2E protection of one event, as declared in the extract.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct E2eProtection {
    pub profile: E2eProfile,
    /// First data ID of the protection (`DATA-IDS/DATA-ID`).
    pub data_id: u32,
    /// The E2E transformer `OFFSET` in bits, exactly as written.
    pub offset_bits: u32,
    /// Payload byte at which the header starts: `(offset_bits -
    /// upper_header_bits) / 8`, where the upper header is the 8 SOME/IP bytes
    /// from request ID to return code that the transformer chain shifts in
    /// front of the payload (`UPPER-HEADER-BITS-TO-SHIFT`, assumed 64 when
    /// absent and `offset_bits >= 64`).
    pub header_offset: usize,
    /// Header size in bytes (P04 12, P05 3, P06 5, P07 20).
    pub header_len: usize,
    /// `DATA-LENGTH` or `MAX-DATA-LENGTH` when declared, in bits.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_length_bits: Option<u32>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Event {
    pub event_id: u16,
    pub name: String,
    pub signals: Vec<Signal>,
    pub kind: EventKind,
    /// Byte order of the event's data signals.
    #[serde(default)]
    pub byte_order: ByteOrder,
    /// Bytes spanned by all signals, E2E header included: the payload length
    /// a sender must emit. A lower bound when `layout_complete` is false.
    pub payload_length: usize,
    /// False when a variable-size member (vector, string, dynamic array)
    /// stopped the layout; later members have no fixed offset.
    pub layout_complete: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub e2e: Option<E2eProtection>,
}
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Method {
    pub method_id: u16,
    pub name: String,
}
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Service {
    pub service_id: u16,
    pub name: String,
    pub instance_id: u16,
    /// SOME/IP interface version (`SERVICE-INTERFACE-VERSION`), default 1.0.
    pub major_version: u8,
    pub minor_version: u32,
    pub events: Vec<Event>,
    pub methods: Vec<Method>,
}
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Catalog {
    pub services: Vec<Service>,
}
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DecodedSignal {
    pub name: String,
    pub raw_hex: String,
    pub raw_dec: String,
    pub scaled: f64,
    pub unit: String,
    pub label: Option<String>,
}

#[derive(Default, Debug, Clone)]
struct Node {
    name: String,
    text: String,
    attrs: HashMap<String, String>,
    children: Vec<Node>,
    path: String,
}
const MAX_XML_DEPTH: usize = 256;
fn local(value: &str) -> String {
    value.rsplit(':').next().unwrap_or("").to_string()
}
fn child<'a>(n: &'a Node, name: &str) -> Option<&'a Node> {
    n.children.iter().find(|c| c.name == name)
}
fn children<'a>(n: &'a Node, name: &'a str) -> impl Iterator<Item = &'a Node> {
    n.children.iter().filter(move |c| c.name == name)
}
fn text(n: &Node, name: &str) -> Option<String> {
    child(n, name)
        .map(|x| x.text.trim().to_string())
        .filter(|x| !x.is_empty())
}
fn own_name(n: &Node) -> Option<String> {
    text(n, "SHORT-NAME")
}
fn all<'a>(n: &'a Node, name: &str, out: &mut Vec<&'a Node>) {
    let mut stack = vec![n];
    while let Some(node) = stack.pop() {
        if node.name == name {
            out.push(node);
        }
        stack.extend(node.children.iter().rev());
    }
}
fn parse_num(s: &str) -> Option<u64> {
    let s = s.trim().replace('_', "");
    if let Some(x) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u64::from_str_radix(x, 16).ok()
    } else if let Some(x) = s.strip_prefix("0b").or_else(|| s.strip_prefix("0B")) {
        u64::from_str_radix(x, 2).ok()
    } else {
        s.parse().ok()
    }
}
fn element_path(n: &Node) -> String {
    if n.path.is_empty() {
        n.name.clone()
    } else {
        n.path.clone()
    }
}
fn diag(ds: &mut Vec<Diagnostic>, sev: Severity, n: &Node, msg: impl Into<String>) {
    ds.push(Diagnostic {
        severity: sev,
        path: element_path(n),
        message: msg.into(),
    })
}

fn parse_tree(xml: &str) -> Result<Node, ImportError> {
    let mut r = Reader::from_str(xml);
    r.config_mut().trim_text(true);
    let mut buf = Vec::new();
    let mut stack: Vec<Node> = Vec::new();
    let mut root = None;
    loop {
        match r.read_event_into(&mut buf) {
            Ok(XmlEvent::Start(e)) => {
                if stack.len() >= MAX_XML_DEPTH {
                    return Err(ImportError::new(format!(
                        "XML nesting exceeds {MAX_XML_DEPTH} element limit"
                    )));
                }
                let mut n = Node {
                    name: local(e.name().as_ref()),
                    ..Default::default()
                };
                for a in e.attributes().with_checks(false) {
                    let a = a.map_err(|e| ImportError::new(format!("XML attribute error: {e}")))?;
                    n.attrs.insert(
                        local(a.key.as_ref()),
                        a.normalized_value(XmlVersion::Implicit1_0)
                            .map_err(|e| ImportError::new(e.to_string()))?
                            .into_owned(),
                    );
                }
                stack.push(n)
            }
            Ok(XmlEvent::Empty(e)) => {
                if stack.len() >= MAX_XML_DEPTH {
                    return Err(ImportError::new(format!(
                        "XML nesting exceeds {MAX_XML_DEPTH} element limit"
                    )));
                }
                let mut n = Node {
                    name: local(e.name().as_ref()),
                    ..Default::default()
                };
                for a in e.attributes().with_checks(false) {
                    let a = a.map_err(|e| ImportError::new(format!("XML attribute error: {e}")))?;
                    n.attrs.insert(
                        local(a.key.as_ref()),
                        a.normalized_value(XmlVersion::Implicit1_0)
                            .map_err(|e| ImportError::new(e.to_string()))?
                            .into_owned(),
                    );
                }
                if let Some(p) = stack.last_mut() {
                    p.children.push(n)
                } else {
                    root = Some(n)
                }
            }
            Ok(XmlEvent::Text(e)) => {
                if let Some(n) = stack.last_mut() {
                    n.text.push_str(&e.xml10_content())
                }
            }
            Ok(XmlEvent::CData(e)) => {
                if let Some(n) = stack.last_mut() {
                    n.text.push_str(e.as_ref())
                }
            }
            Ok(XmlEvent::End(_)) => {
                let n = stack
                    .pop()
                    .ok_or_else(|| ImportError::new("unbalanced XML"))?;
                if let Some(p) = stack.last_mut() {
                    p.children.push(n)
                } else {
                    root = Some(n)
                }
            }
            Ok(XmlEvent::Eof) => break,
            Err(e) => return Err(ImportError::new(format!("XML read error: {e}"))),
            _ => {}
        }
        buf.clear()
    }
    if !stack.is_empty() {
        return Err(ImportError::new("unclosed XML element"));
    }
    let mut root = root.ok_or_else(|| ImportError::new("empty XML"))?;
    assign_paths(&mut root, "");
    Ok(root)
}
fn assign_paths(n: &mut Node, parent: &str) {
    let mut stack = vec![(n, parent.to_string())];
    while let Some((node, parent)) = stack.pop() {
        let here = own_name(node)
            .map(|x| format!("{parent}/{x}"))
            .unwrap_or(parent);
        node.path = if here.is_empty() {
            node.name.clone()
        } else {
            here.clone()
        };
        stack.extend(
            node.children
                .iter_mut()
                .rev()
                .map(|child| (child, here.clone())),
        );
    }
}

#[derive(Clone)]
struct Compu {
    factor: f64,
    offset: f64,
    unit: String,
    table: BTreeMap<i64, String>,
    bitfield: Vec<BitfieldEntry>,
}
impl Default for Compu {
    fn default() -> Self {
        Self {
            factor: 1.0,
            offset: 0.0,
            unit: String::new(),
            table: BTreeMap::new(),
            bitfield: Vec::new(),
        }
    }
}
#[derive(Clone)]
struct Proto {
    name: String,
    path: String,
    ty: String,
    field: bool,
}
struct Index<'a> {
    abs: HashMap<String, &'a Node>,
    short: HashMap<String, Vec<&'a Node>>,
}
impl<'a> Index<'a> {
    fn new(root: &'a Node) -> Self {
        fn add<'a>(n: &'a Node, i: &mut Index<'a>) {
            if let Some(sn) = own_name(n) {
                i.abs.insert(n.path.clone(), n);
                i.short.entry(sn).or_default().push(n)
            }
            for c in &n.children {
                add(c, i)
            }
        }
        let mut i = Self {
            abs: HashMap::new(),
            short: HashMap::new(),
        };
        add(root, &mut i);
        i
    }
    fn resolve(
        &self,
        r: &str,
        expected: &str,
        owner: &Node,
        ds: &mut Vec<Diagnostic>,
    ) -> Option<&'a Node> {
        if r.starts_with('/') {
            if let Some(n) = self.abs.get(r) {
                return Some(*n);
            }
        }
        let key = r.rsplit('/').next().unwrap_or(r);
        match self.short.get(key).map(Vec::as_slice) {
            Some([n]) => {
                diag(
                    ds,
                    Severity::Warn,
                    owner,
                    format!("reference {r} resolved by short-name fallback"),
                );
                Some(*n)
            }
            Some(v) if v.len() > 1 => {
                diag(
                    ds,
                    Severity::Error,
                    owner,
                    format!("ambiguous {expected} reference {r}"),
                );
                None
            }
            _ => {
                diag(
                    ds,
                    Severity::Error,
                    owner,
                    format!("unknown {expected} reference {r}"),
                );
                None
            }
        }
    }
}

/// First descendant named `tag`, not looking inside `SUB-ELEMENTS` (those
/// belong to member types, not to `n` itself).
fn scoped<'n>(n: &'n Node, tag: &str) -> Option<&'n Node> {
    let mut stack: Vec<&Node> = n.children.iter().rev().collect();
    while let Some(c) = stack.pop() {
        if c.name == tag {
            return Some(c);
        }
        if c.name != "SUB-ELEMENTS" {
            stack.extend(c.children.iter().rev());
        }
    }
    None
}
fn scoped_text(n: &Node, tag: &str) -> Option<String> {
    scoped(n, tag)
        .map(|x| x.text.trim().to_string())
        .filter(|x| !x.is_empty())
}
fn first_text(n: &Node, tag: &str) -> Option<String> {
    let mut v = Vec::new();
    all(n, tag, &mut v);
    v.into_iter()
        .map(|x| x.text.trim().to_string())
        .find(|x| !x.is_empty())
}
fn parse_int(s: &str) -> Option<i64> {
    let s = s.trim();
    if let Some(rest) = s.strip_prefix('-') {
        return parse_num(rest)
            .and_then(|v| i64::try_from(v).ok())
            .map(|v| -v);
    }
    parse_num(s)
        .and_then(|v| i64::try_from(v).ok())
        .or_else(|| {
            s.parse::<f64>()
                .ok()
                .filter(|f| f.fract() == 0.0)
                .map(|f| f as i64)
        })
}

/// `(factor, offset)` of a rational scale with a constant denominator and a
/// numerator of degree one at most.
fn rational(n: &Node) -> Option<(f64, f64)> {
    let nums = child(n, "COMPU-RATIONAL-COEFFS")?;
    let num = child(nums, "COMPU-NUMERATOR")?;
    let vals: Vec<f64> = children(num, "V")
        .filter_map(|v| v.text.trim().parse().ok())
        .collect();
    let dens: Vec<f64> = child(nums, "COMPU-DENOMINATOR")
        .map(|d| {
            children(d, "V")
                .filter_map(|v| v.text.trim().parse().ok())
                .collect()
        })
        .unwrap_or_default();
    if vals.len() > 2 || dens.len() > 1 {
        return None;
    }
    let den = dens.first().copied().unwrap_or(1.0);
    if den == 0.0 {
        return None;
    }
    Some((
        vals.get(1).copied().unwrap_or(1.0) / den,
        vals.first().copied().unwrap_or(0.0) / den,
    ))
}
fn scale_text(s: &Node) -> Option<String> {
    text(s, "VT").or_else(|| child(s, "COMPU-CONST").and_then(|c| text(c, "VT")))
}
/// SP-028: IDENTICAL, LINEAR, SCALE_LINEAR, RAT_FUNC, TEXTTABLE,
/// SCALE_LINEAR_AND_TEXTTABLE and BITFIELD_TEXTTABLE compu methods. Anything
/// else keeps raw values and says so.
fn parse_compu(n: &Node, idx: &Index<'_>, ds: &mut Vec<Diagnostic>) -> Compu {
    let unit = if let Some(r) = text(n, "UNIT-REF") {
        idx.resolve(&r, "unit", n, ds)
            .and_then(|u| text(u, "DISPLAY-NAME").or_else(|| own_name(u)))
            .unwrap_or_default()
    } else {
        text(n, "UNIT").unwrap_or_default()
    };
    let mut c = Compu {
        unit,
        ..Default::default()
    };
    if text(n, "FACTOR").is_some() || text(n, "OFFSET").is_some() {
        diag(
            ds,
            Severity::Info,
            n,
            "accepted legacy flattened COMPU-METHOD",
        );
        match (
            text(n, "FACTOR").and_then(|x| x.parse().ok()),
            text(n, "OFFSET").and_then(|x| x.parse().ok()),
        ) {
            (Some(f), Some(o)) => {
                c.factor = f;
                c.offset = o;
            }
            _ => diag(ds, Severity::Error, n, "invalid legacy scaling"),
        }
        return c;
    }
    let cat = text(n, "CATEGORY")
        .unwrap_or_else(|| "IDENTICAL".into())
        .to_ascii_uppercase();
    let mut scales = Vec::new();
    match child(n, "COMPU-INTERNAL-TO-PHYS") {
        Some(itp) => all(itp, "COMPU-SCALE", &mut scales),
        None => all(n, "COMPU-SCALE", &mut scales),
    }
    match cat.as_str() {
        "IDENTICAL" => {}
        "TEXTTABLE" => {
            for s in scales {
                if let (Some(v), Some(t)) = (
                    text(s, "LOWER-LIMIT").and_then(|x| parse_int(&x)),
                    scale_text(s),
                ) {
                    c.table.insert(v, t);
                }
            }
        }
        "BITFIELD_TEXTTABLE" => {
            for s in scales {
                let value = text(s, "LOWER-LIMIT").and_then(|x| parse_int(&x));
                let mask = text(s, "MASK").and_then(|x| parse_int(&x)).or(value);
                if let (Some(mask), Some(value), Some(label)) = (mask, value, scale_text(s)) {
                    c.bitfield.push(BitfieldEntry {
                        mask: mask as u64,
                        value: value as u64,
                        label,
                    });
                } else {
                    diag(
                        ds,
                        Severity::Warn,
                        s,
                        "bitfield scale without MASK/LOWER-LIMIT/VT",
                    );
                }
            }
        }
        "LINEAR"
        | "SCALE_LINEAR"
        | "RAT_FUNC"
        | "SCALE_RAT_FUNC"
        | "SCALE_LINEAR_AND_TEXTTABLE"
        | "SCALE_RATIONAL_AND_TEXTTABLE" => {
            let mut linear = Vec::new();
            for s in &scales {
                if child(s, "COMPU-RATIONAL-COEFFS").is_some() {
                    match rational(s) {
                        Some(r) => linear.push(r),
                        None => diag(
                            ds,
                            Severity::Warn,
                            n,
                            "rational function of degree > 1 is not supported; raw value shown",
                        ),
                    }
                } else if let (Some(v), Some(t)) = (
                    text(s, "LOWER-LIMIT").and_then(|x| parse_int(&x)),
                    scale_text(s),
                ) {
                    c.table.insert(v, t);
                }
            }
            if let Some(&(f, o)) = linear.first() {
                c.factor = f;
                c.offset = o;
                if linear.iter().any(|x| *x != (f, o)) {
                    diag(
                        ds,
                        Severity::Warn,
                        n,
                        format!(
                            "{cat} with {} different scales; the first scale is used",
                            linear.len()
                        ),
                    );
                }
            } else if c.table.is_empty() {
                diag(
                    ds,
                    Severity::Warn,
                    n,
                    format!("{cat} without a usable scale; raw value shown"),
                );
            }
        }
        _ => diag(
            ds,
            Severity::Warn,
            n,
            format!("unsupported COMPU-METHOD category {cat}; raw value shown"),
        ),
    }
    c
}
fn base_type(n: &Node, ds: &mut Vec<Diagnostic>) -> Option<BaseType> {
    let size = text(n, "BASE-TYPE-SIZE").and_then(|x| parse_num(&x));
    let enc = text(n, "BASE-TYPE-ENCODING")
        .unwrap_or_else(|| "NONE".into())
        .to_ascii_uppercase();
    let signed = matches!(enc.as_str(), "2C" | "SIGNED" | "SINT" | "1C" | "SM");
    let float = enc.contains("IEEE") || enc.contains("FLOAT");
    let boolean = enc.contains("BOOL");
    let b = match (size, signed, float, boolean) {
        (Some(1 | 8), _, _, true) => Some(BaseType::Bool),
        (Some(8), false, false, false) => Some(BaseType::U8),
        (Some(16), false, false, false) => Some(BaseType::U16),
        (Some(32), false, false, false) => Some(BaseType::U32),
        (Some(64), false, false, false) => Some(BaseType::U64),
        (Some(8), true, false, false) => Some(BaseType::I8),
        (Some(16), true, false, false) => Some(BaseType::S16),
        (Some(32), true, false, false) => Some(BaseType::I32),
        (Some(64), true, false, false) => Some(BaseType::I64),
        (Some(32), _, true, _) => Some(BaseType::F32),
        (Some(64), _, true, _) => Some(BaseType::F64),
        _ => None,
    };
    if b.is_none() {
        diag(
            ds,
            Severity::Error,
            n,
            format!("unsupported base type size/encoding {:?}/{enc}", size),
        )
    }
    b
}

/// SOME/IP serialization settings of one event (SP-029).
#[derive(Clone, Copy, Default)]
struct Serialization {
    order: ByteOrder,
    /// `SIZE-OF-STRUCT-LENGTH-FIELD` in bytes (0, 1, 2 or 4).
    struct_len: usize,
}
fn serialization(n: &Node) -> Serialization {
    let order = match text(n, "BYTE-ORDER")
        .unwrap_or_default()
        .to_ascii_uppercase()
        .as_str()
    {
        "MOST-SIGNIFICANT-BYTE-LAST" | "LITTLE-ENDIAN" | "LITTLE_ENDIAN" => ByteOrder::Little,
        _ => ByteOrder::Big,
    };
    let struct_len = text(n, "SIZE-OF-STRUCT-LENGTH-FIELD")
        .and_then(|x| parse_num(&x))
        .filter(|x| matches!(x, 1 | 2 | 4))
        .unwrap_or(0) as usize;
    Serialization { order, struct_len }
}

const MAX_TYPE_DEPTH: usize = 32;
/// Fixed arrays longer than this keep their bytes but are not expanded into
/// one signal per element.
const MAX_EXPANDED_ARRAY: u64 = 64;
const MAX_EVENT_SIGNALS: usize = 4096;

/// SP-027: lays one event's data type out at SOME/IP serialized offsets.
struct Layout<'a, 'b> {
    idx: &'b Index<'a>,
    compus: &'b HashMap<String, Compu>,
    bases: &'b mut HashMap<String, Option<BaseType>>,
    ds: &'b mut Vec<Diagnostic>,
    ser: Serialization,
    root_name: String,
    at: usize,
    signals: Vec<Signal>,
}
fn join(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_string()
    } else {
        format!("{prefix}.{name}")
    }
}
fn base_len(len: usize) -> BaseType {
    match len {
        1 => BaseType::U8,
        2 => BaseType::U16,
        _ => BaseType::U32,
    }
}
impl Layout<'_, '_> {
    fn base(&mut self, n: &Node) -> Option<BaseType> {
        if let Some(b) = self.bases.get(&n.path) {
            return *b;
        }
        let b = base_type(n, self.ds);
        self.bases.insert(n.path.clone(), b);
        b
    }
    fn compu(&mut self, n: &Node) -> Option<Compu> {
        let r = scoped_text(n, "COMPU-METHOD-REF")?;
        let c = self.idx.resolve(&r, "COMPU-METHOD", n, self.ds)?;
        Some(self.compus.get(&c.path).cloned().unwrap_or_default())
    }
    /// Lays out `n` (a data type or a structure member) at `self.at`. Returns
    /// false when the layout cannot go on: later offsets are unknown.
    fn lay(&mut self, n: &Node, name: &str, compu: Option<Compu>, depth: usize) -> bool {
        let label = if name.is_empty() {
            &self.root_name
        } else {
            name
        }
        .to_string();
        if depth > MAX_TYPE_DEPTH {
            diag(
                self.ds,
                Severity::Error,
                n,
                format!("{label}: type reference chain deeper than {MAX_TYPE_DEPTH} (cycle?)"),
            );
            return false;
        }
        if self.signals.len() >= MAX_EVENT_SIGNALS {
            diag(
                self.ds,
                Severity::Warn,
                n,
                format!("more than {MAX_EVENT_SIGNALS} signals; layout stopped at {label}"),
            );
            return false;
        }
        // The outermost compu method in a reference chain wins.
        let compu = compu.or_else(|| self.compu(n));
        let cat = text(n, "CATEGORY").unwrap_or_default().to_ascii_uppercase();
        let semantics = text(n, "ARRAY-SIZE-SEMANTICS")
            .unwrap_or_default()
            .to_ascii_uppercase();
        if matches!(
            cat.as_str(),
            "VECTOR" | "STRING" | "MAP" | "ASSOCIATIVE_MAP" | "VARIANT" | "UNION"
        ) || semantics.contains("VARIABLE")
        {
            diag(
                self.ds,
                Severity::Warn,
                n,
                format!(
                    "{label}: variable-size {} ends the fixed layout at payload byte {}",
                    if cat.is_empty() {
                        "array"
                    } else {
                        cat.as_str()
                    },
                    self.at
                ),
            );
            return false;
        }
        if cat == "ARRAY" {
            return self.array(n, &label, name, compu, depth);
        }
        if let Some(subs) = child(n, "SUB-ELEMENTS") {
            if self.ser.struct_len > 0 {
                let len = self.ser.struct_len;
                self.push(join(name, "_StructLength"), base_len(len), len, None);
            }
            for el in subs.children.iter().filter(|c| c.name.ends_with("ELEMENT")) {
                let Some(en) = own_name(el) else {
                    diag(
                        self.ds,
                        Severity::Error,
                        el,
                        "structure member without SHORT-NAME",
                    );
                    return false;
                };
                if !self.lay(el, &join(name, &en), None, depth + 1) {
                    return false;
                }
            }
            return true;
        }
        if let Some(br) = scoped_text(n, "BASE-TYPE-REF") {
            let Some(bn) = self.idx.resolve(&br, "base type", n, self.ds) else {
                return false;
            };
            let Some(base) = self.base(bn) else {
                return false;
            };
            self.push(label, base, base.byte_len(), compu);
            return true;
        }
        for tag in [
            "IMPLEMENTATION-DATA-TYPE-REF",
            "TYPE-REFERENCE-REF",
            "TEMPLATE-TYPE-REF",
        ] {
            if let Some(r) = scoped_text(n, tag) {
                let Some(t) = self.idx.resolve(&r, "data type", n, self.ds) else {
                    return false;
                };
                return self.lay(t, name, compu, depth + 1);
            }
        }
        let hint = if n.name.starts_with("APPLICATION") {
            " (application data types need a data type mapping; reference the implementation type)"
        } else {
            ""
        };
        diag(
            self.ds,
            Severity::Error,
            n,
            format!("{label}: no base type, members or type reference to lay out{hint}"),
        );
        false
    }
    fn array(
        &mut self,
        n: &Node,
        label: &str,
        name: &str,
        compu: Option<Compu>,
        depth: usize,
    ) -> bool {
        let template = scoped_text(n, "TEMPLATE-TYPE-REF");
        let item_el = child(n, "SUB-ELEMENTS").and_then(|s| s.children.first());
        let count = text(n, "ARRAY-SIZE")
            .or_else(|| item_el.and_then(|e| text(e, "ARRAY-SIZE")))
            .and_then(|x| parse_num(&x));
        let Some(count) = count else {
            diag(
                self.ds,
                Severity::Error,
                n,
                format!("{label}: fixed array without ARRAY-SIZE"),
            );
            return false;
        };
        let item = if let Some(r) = template {
            match self.idx.resolve(&r, "data type", n, self.ds) {
                Some(t) => t,
                None => return false,
            }
        } else if let Some(e) = item_el {
            e
        } else {
            diag(
                self.ds,
                Severity::Error,
                n,
                format!("{label}: array without element type"),
            );
            return false;
        };
        if count > MAX_EXPANDED_ARRAY {
            let (start, mark) = (self.at, self.signals.len());
            let ok = self.lay(item, &format!("{label}[0]"), compu, depth + 1);
            let size = self.at - start;
            self.signals.truncate(mark);
            if !ok {
                return false;
            }
            self.at = start + size * count as usize;
            diag(
                self.ds,
                Severity::Info,
                n,
                format!(
                    "{label}[{count}] occupies {} bytes and is not expanded into signals",
                    size * count as usize
                ),
            );
            return true;
        }
        for i in 0..count {
            let item_name = if name.is_empty() {
                format!("{label}[{i}]")
            } else {
                format!("{name}[{i}]")
            };
            if !self.lay(item, &item_name, compu.clone(), depth + 1) {
                return false;
            }
        }
        true
    }
    fn push(&mut self, name: String, base: BaseType, len: usize, compu: Option<Compu>) {
        let c = compu.unwrap_or_default();
        self.signals.push(Signal {
            name,
            byte_offset: self.at,
            byte_len: len,
            base,
            byte_order: self.ser.order,
            factor: c.factor,
            offset: c.offset,
            unit: c.unit,
            value_table: c.table,
            bitfield: c.bitfield,
        });
        self.at += len;
    }
}

impl E2eProfile {
    fn parse(s: &str) -> Result<Self, String> {
        let up = s.trim().to_ascii_uppercase();
        let digits: String = up.chars().filter(char::is_ascii_digit).collect();
        if up.ends_with('M') {
            return Err(format!("E2E profile {s} is not supported"));
        }
        match digits.trim_start_matches('0') {
            "4" => Ok(Self::P04),
            "5" => Ok(Self::P05),
            "6" => Ok(Self::P06),
            "7" => Ok(Self::P07),
            _ => Err(format!("E2E profile {s} is not supported (P04 to P07 are)")),
        }
    }
    /// Header fields as `(name, byte offset in the header, base, order)`.
    pub fn header(self) -> &'static [(&'static str, usize, BaseType, ByteOrder)] {
        use BaseType::*;
        use ByteOrder::*;
        match self {
            Self::P04 => &[
                ("E2E_Length", 0, U16, Big),
                ("E2E_Counter", 2, U16, Big),
                ("E2E_DataID", 4, U32, Big),
                ("E2E_CRC", 8, U32, Big),
            ],
            Self::P05 => &[("E2E_CRC", 0, U16, Little), ("E2E_Counter", 2, U8, Big)],
            Self::P06 => &[
                ("E2E_CRC", 0, U16, Big),
                ("E2E_Length", 2, U16, Big),
                ("E2E_Counter", 4, U8, Big),
            ],
            Self::P07 => &[
                ("E2E_CRC", 0, U64, Big),
                ("E2E_Length", 8, U32, Big),
                ("E2E_Counter", 12, U32, Big),
                ("E2E_DataID", 16, U32, Big),
            ],
        }
    }
    pub fn header_len(self) -> usize {
        match self {
            Self::P04 => 12,
            Self::P05 => 3,
            Self::P06 => 5,
            Self::P07 => 20,
        }
    }
}

fn is_protection_tag(t: &str) -> bool {
    (t.contains("END-2-END") || t.contains("E-2-E") || t.contains("END-TO-END"))
        && t.contains("PROTECTION")
        && !t.ends_with("-SET")
        && !t.ends_with("-REF")
        && !t.ends_with("PROTECTIONS")
        && !t.ends_with("-SETS")
        && !t.contains("METHOD")
        && !t.contains("VARIABLE-PROTOTYPE")
        && !t.contains("I-SIGNAL")
}

/// SP-030: E2E protections keyed by every path their record references
/// (event or field prototype, deployment, notifier).
fn e2e_protections(
    root: &Node,
    idx: &Index<'_>,
    ds: &mut Vec<Diagnostic>,
) -> HashMap<String, E2eProtection> {
    let mut out = HashMap::new();
    let mut transformers = Vec::new();
    all(
        root,
        "END-TO-END-TRANSFORMATION-DESCRIPTION",
        &mut transformers,
    );
    let mut records = Vec::new();
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        if is_protection_tag(&n.name) && own_name(n).is_some() {
            records.push(n);
        }
        stack.extend(n.children.iter());
    }
    for rec in records {
        let mut refs = Vec::new();
        let mut walk = vec![rec];
        while let Some(n) = walk.pop() {
            if n.name.ends_with("-REF") && !n.text.trim().is_empty() {
                refs.push(n.text.trim().to_string());
            }
            walk.extend(n.children.iter());
        }
        let mut configs: Vec<&Node> = Vec::new();
        let mut targets = Vec::new();
        for r in refs {
            match idx.abs.get(&r) {
                Some(t) if text(t, "PROFILE-NAME").is_some() || t.name.contains("PROFILE") => {
                    configs.push(t)
                }
                _ => targets.push(r),
            }
        }
        let scopes: Vec<&Node> = std::iter::once(rec)
            .chain(configs.iter().copied())
            .collect();
        let find = |tag: &str| scopes.iter().find_map(|s| first_text(s, tag));
        let profile_name = find("PROFILE-NAME").or_else(|| {
            let mut p = Vec::new();
            all(rec, "END-TO-END-PROFILE", &mut p);
            p.first().and_then(|p| text(p, "CATEGORY"))
        });
        let Some(profile_name) = profile_name else {
            diag(
                ds,
                Severity::Warn,
                rec,
                "E2E protection without a profile name; ignored",
            );
            continue;
        };
        let profile = match E2eProfile::parse(&profile_name) {
            Ok(p) => p,
            Err(e) => {
                diag(ds, Severity::Warn, rec, e);
                continue;
            }
        };
        let transformer = || {
            let same: Vec<&&Node> = transformers
                .iter()
                .filter(|t| {
                    text(t, "PROFILE-NAME").and_then(|p| E2eProfile::parse(&p).ok())
                        == Some(profile)
                })
                .collect();
            same.first().map(|t| **t)
        };
        let num = |tag: &str| {
            find(tag)
                .or_else(|| transformer().and_then(|t| text(t, tag)))
                .and_then(|x| parse_num(&x))
        };
        let Some(data_id) = find("DATA-ID").and_then(|x| parse_num(&x)) else {
            diag(
                ds,
                Severity::Warn,
                rec,
                "E2E protection without DATA-ID; ignored",
            );
            continue;
        };
        let offset_bits = num("OFFSET").unwrap_or(0) as u32;
        let upper = num("UPPER-HEADER-BITS-TO-SHIFT")
            .map(|x| x as u32)
            .unwrap_or(if offset_bits >= 64 { 64 } else { 0 });
        let data_length_bits = find("DATA-LENGTH")
            .or_else(|| find("MAX-DATA-LENGTH"))
            .and_then(|x| parse_num(&x))
            .map(|x| x as u32);
        if targets.is_empty() {
            diag(
                ds,
                Severity::Warn,
                rec,
                "E2E protection references no event",
            );
        }
        let p = E2eProtection {
            profile,
            data_id: data_id as u32,
            offset_bits,
            header_offset: (offset_bits.saturating_sub(upper) / 8) as usize,
            header_len: profile.header_len(),
            data_length_bits,
        };
        for t in targets {
            out.insert(t, p.clone());
        }
    }
    out
}

/// Inserts the E2E header at `header_offset`, shifting data signals behind it.
fn apply_e2e(signals: &mut Vec<Signal>, e2e: &E2eProtection) {
    for s in signals.iter_mut() {
        if s.byte_offset >= e2e.header_offset {
            s.byte_offset += e2e.header_len;
        }
    }
    for (name, at, base, order) in e2e.profile.header() {
        signals.push(Signal {
            name: (*name).into(),
            byte_offset: e2e.header_offset + at,
            byte_len: base.byte_len(),
            base: *base,
            byte_order: *order,
            factor: 1.0,
            offset: 0.0,
            unit: String::new(),
            value_table: BTreeMap::new(),
            bitfield: Vec::new(),
        });
    }
    signals.sort_by_key(|s| (s.byte_offset, !s.is_e2e_header()));
}

pub fn from_arxml_bytes(bytes: &[u8]) -> Result<(Catalog, Vec<Diagnostic>), ImportError> {
    if bytes.len() > MAX_ARXML_BYTES {
        return Err(ImportError::new(format!(
            "ARXML exceeds 64 MiB limit ({} bytes)",
            bytes.len()
        )));
    }
    let s = if bytes.starts_with(&[0xff, 0xfe]) {
        let words: Vec<u16> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|x| u16::from_le_bytes(*x))
            .collect();
        String::from_utf16(&words)
            .map_err(|e| ImportError::new(format!("invalid UTF-16LE: {e}")))?
    } else if bytes.starts_with(&[0xfe, 0xff]) {
        let words: Vec<u16> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|x| u16::from_be_bytes(*x))
            .collect();
        String::from_utf16(&words)
            .map_err(|e| ImportError::new(format!("invalid UTF-16BE: {e}")))?
    } else {
        String::from_utf8(
            bytes
                .strip_prefix(&[0xef, 0xbb, 0xbf])
                .unwrap_or(bytes)
                .to_vec(),
        )
        .map_err(|e| ImportError::new(format!("invalid UTF-8: {e}")))?
    };
    from_arxml(&s)
}

fn match_proto<'p>(
    protos: &'p [Proto],
    r: Option<String>,
    d: &Node,
    ds: &mut Vec<Diagnostic>,
) -> Option<&'p Proto> {
    if let Some(r) = r {
        protos.iter().find(|p| p.path == r).or_else(|| {
            let sn = r.rsplit('/').next()?;
            let hits: Vec<_> = protos.iter().filter(|p| p.name == sn).collect();
            if hits.len() == 1 {
                diag(
                    ds,
                    Severity::Warn,
                    d,
                    format!("deployment reference {r} matched by short-name fallback"),
                );
                hits.first().copied()
            } else {
                diag(
                    ds,
                    Severity::Error,
                    d,
                    format!("unknown or ambiguous deployment reference {r}"),
                );
                None
            }
        })
    } else {
        let name = own_name(d)?;
        let hits: Vec<_> = protos.iter().filter(|p| p.name == name).collect();
        if hits.len() == 1 {
            diag(
                ds,
                Severity::Warn,
                d,
                "deployment lacks EVENT-REF/FIELD-REF; matched by short name",
            );
            hits.first().copied()
        } else {
            None
        }
    }
}

pub fn from_arxml(xml: &str) -> Result<(Catalog, Vec<Diagnostic>), ImportError> {
    if xml.len() > MAX_ARXML_BYTES {
        return Err(ImportError::new("ARXML exceeds 64 MiB limit"));
    }
    let root = parse_tree(xml)?;
    let idx = Index::new(&root);
    let mut ds = Vec::new();
    let mut markers = Vec::new();
    for marker in [
        "SERVICE-INSTANCE-COLLECTION-SET",
        "SOCKET-ADDRESS",
        "PDU-TRIGGERING",
    ] {
        let mut v = Vec::new();
        all(&root, marker, &mut v);
        if let Some(n) = v.first() {
            diag(
                &mut markers,
                Severity::Error,
                n,
                format!("classic-platform System Description marker {marker}"),
            );
        }
    }
    let mut bases: HashMap<String, Option<BaseType>> = HashMap::new();
    let mut compus: HashMap<String, Compu> = HashMap::new();
    let mut nodes = Vec::new();
    all(&root, "COMPU-METHOD", &mut nodes);
    for n in nodes {
        let c = parse_compu(n, &idx, &mut ds);
        compus.insert(n.path.clone(), c);
    }
    let mut interfaces: HashMap<String, Vec<Proto>> = HashMap::new();
    nodes = Vec::new();
    all(&root, "SERVICE-INTERFACE", &mut nodes);
    for n in nodes {
        let mut p = Vec::new();
        if let Some(es) = child(n, "EVENTS") {
            for e in children(es, "VARIABLE-DATA-PROTOTYPE") {
                if let (Some(name), Some(ty)) = (own_name(e), text(e, "TYPE-TREF")) {
                    p.push(Proto {
                        name,
                        path: e.path.clone(),
                        ty,
                        field: false,
                    })
                } else {
                    diag(&mut ds, Severity::Error, e, "incomplete event prototype")
                }
            }
        }
        if let Some(fs) = child(n, "FIELDS") {
            for f in children(fs, "FIELD").chain(children(fs, "VARIABLE-DATA-PROTOTYPE")) {
                if let (Some(name), Some(ty)) = (own_name(f), text(f, "TYPE-TREF")) {
                    p.push(Proto {
                        name,
                        path: f.path.clone(),
                        ty,
                        field: true,
                    })
                } else {
                    diag(&mut ds, Severity::Error, f, "incomplete field prototype")
                }
            }
        }
        interfaces.insert(n.path.clone(), p);
    }
    // SP-029: SOME/IP transformation props mapped onto interface elements.
    let mut sers: HashMap<String, Serialization> = HashMap::new();
    nodes = Vec::new();
    all(&root, "SOMEIP-TRANSFORMATION-PROPS", &mut nodes);
    for n in nodes {
        sers.insert(n.path.clone(), serialization(n));
    }
    let mut ser_of: HashMap<String, Serialization> = HashMap::new();
    let mut stack = vec![&root];
    while let Some(n) = stack.pop() {
        stack.extend(n.children.iter());
        if !n
            .name
            .contains("TRANSFORMATION-PROPS-TO-SERVICE-INTERFACE-ELEMENT-MAPPING")
            || n.name.ends_with("-SET")
            || n.name.ends_with("MAPPINGS")
            || n.name.ends_with("-REF")
        {
            continue;
        }
        let Some(pr) = first_text(n, "TRANSFORMATION-PROPS-REF") else {
            continue;
        };
        let Some(ser) = idx
            .resolve(&pr, "transformation props", n, &mut ds)
            .and_then(|p| sers.get(&p.path))
            .copied()
        else {
            continue;
        };
        let mut walk = vec![n];
        while let Some(c) = walk.pop() {
            if c.name.ends_with("-REF") && c.name != "TRANSFORMATION-PROPS-REF" {
                ser_of.insert(c.text.trim().to_string(), ser);
            }
            walk.extend(c.children.iter());
        }
    }
    let e2e = e2e_protections(&root, &idx, &mut ds);
    let mut instances = HashMap::new();
    nodes = Vec::new();
    all(&root, "PROVIDED-SOMEIP-SERVICE-INSTANCE", &mut nodes);
    for n in nodes {
        if let (Some(r), Some(id)) = (
            text(n, "SERVICE-INTERFACE-DEPLOYMENT-REF"),
            text(n, "SERVICE-INSTANCE-ID").and_then(|x| parse_num(&x)),
        ) {
            if let Some(d) = idx.resolve(&r, "deployment", n, &mut ds) {
                instances.insert(d.path.clone(), id as u16);
            }
        } else {
            diag(
                &mut ds,
                Severity::Error,
                n,
                "incomplete provided service instance",
            )
        }
    }
    let mut services = Vec::new();
    nodes = Vec::new();
    all(&root, "SOMEIP-SERVICE-INTERFACE-DEPLOYMENT", &mut nodes);
    for n in nodes {
        let Some(ir) = text(n, "SERVICE-INTERFACE-REF") else {
            diag(&mut ds, Severity::Error, n, "missing SERVICE-INTERFACE-REF");
            continue;
        };
        let Some(inode) = idx.resolve(&ir, "service interface", n, &mut ds) else {
            continue;
        };
        let Some(id) = text(n, "SERVICE-INTERFACE-ID")
            .and_then(|x| parse_num(&x))
            .filter(|x| *x <= u16::MAX as u64)
        else {
            diag(&mut ds, Severity::Error, n, "invalid service id");
            continue;
        };
        let version = |tag: &str| {
            child(n, "SERVICE-INTERFACE-VERSION")
                .and_then(|v| text(v, tag))
                .or_else(|| text(n, tag))
                .or_else(|| text(inode, tag))
                .and_then(|x| parse_num(&x))
        };
        let major_version = version("MAJOR-VERSION")
            .and_then(|x| u8::try_from(x).ok())
            .unwrap_or(1);
        let minor_version = version("MINOR-VERSION")
            .and_then(|x| u32::try_from(x).ok())
            .unwrap_or(0);
        let protos = interfaces.get(&inode.path).cloned().unwrap_or_default();
        let mut events = Vec::new();
        let mut methods = Vec::new();
        // (deployment node, node carrying EVENT-ID, prototype reference)
        let mut deps: Vec<(&Node, &Node, Option<String>)> = Vec::new();
        let mut v = Vec::new();
        all(n, "SOMEIP-EVENT-DEPLOYMENT", &mut v);
        for d in v {
            deps.push((d, d, text(d, "EVENT-REF").or_else(|| text(d, "FIELD-REF"))));
        }
        let mut fields = Vec::new();
        all(n, "SOMEIP-FIELD-DEPLOYMENT", &mut fields);
        for f in &fields {
            let fname = text(f, "FIELD-REF")
                .map(|r| r.rsplit('/').next().unwrap_or(&r).to_string())
                .or_else(|| own_name(f))
                .unwrap_or_default();
            if let Some(notifier) = child(f, "NOTIFIER") {
                deps.push((f, notifier, text(f, "FIELD-REF")));
            }
            for (tag, suffix) in [("GET", "Get"), ("SET", "Set")] {
                if let Some(mid) = child(f, tag)
                    .and_then(|g| text(g, "METHOD-ID"))
                    .and_then(|x| parse_num(&x))
                {
                    methods.push(Method {
                        method_id: mid as u16,
                        name: format!("{fname}.{suffix}"),
                    });
                }
            }
        }
        for (d, idn, r) in deps {
            let Some(p) = match_proto(&protos, r, d, &mut ds) else {
                continue;
            };
            let Some(eid) = text(idn, "EVENT-ID")
                .and_then(|x| parse_num(&x))
                .filter(|x| *x <= u16::MAX as u64)
            else {
                diag(&mut ds, Severity::Error, idn, "invalid event id");
                continue;
            };
            let ser = ser_of
                .get(&p.path)
                .or_else(|| ser_of.get(&d.path))
                .copied()
                .or_else(|| {
                    first_text(d, "TRANSFORMATION-PROPS-REF")
                        .and_then(|r| idx.abs.get(&r).and_then(|x| sers.get(&x.path)).copied())
                })
                .unwrap_or_default();
            let mut layout = Layout {
                idx: &idx,
                compus: &compus,
                bases: &mut bases,
                ds: &mut ds,
                ser,
                root_name: p.name.clone(),
                at: 0,
                signals: Vec::new(),
            };
            let complete = match layout.idx.resolve(&p.ty, "data type", d, layout.ds) {
                Some(t) => layout.lay(t, "", None, 0),
                None => false,
            };
            let mut signals = layout.signals;
            let protection = e2e
                .get(&p.path)
                .or_else(|| e2e.get(&d.path))
                .or_else(|| e2e.get(&idn.path))
                .cloned();
            if let Some(e) = &protection {
                apply_e2e(&mut signals, e);
            }
            let payload_length = signals
                .iter()
                .map(|s| s.byte_offset + s.byte_len)
                .max()
                .unwrap_or(0);
            if let Some(bits) = protection.as_ref().and_then(|e| e.data_length_bits) {
                if complete && bits as usize != payload_length * 8 {
                    diag(
                        &mut ds,
                        Severity::Warn,
                        d,
                        format!(
                            "{}: E2E DATA-LENGTH is {bits} bits but the signals span {} bits",
                            p.name,
                            payload_length * 8
                        ),
                    );
                }
            }
            events.push(Event {
                // SP-027: events and field notifiers carry the notification
                // bit on the wire; extracts write the id with or without it.
                event_id: eid as u16 | 0x8000,
                name: p.name.clone(),
                signals,
                kind: if p.field {
                    EventKind::FieldNotifier
                } else {
                    EventKind::Event
                },
                byte_order: ser.order,
                payload_length,
                layout_complete: complete,
                e2e: protection,
            })
        }
        let mut mdeps = Vec::new();
        all(n, "SOMEIP-METHOD-DEPLOYMENT", &mut mdeps);
        for d in mdeps {
            if let (Some(mid), Some(name)) = (
                text(d, "METHOD-ID").and_then(|x| parse_num(&x)),
                own_name(d).or_else(|| {
                    text(d, "METHOD-REF").map(|x| x.rsplit('/').next().unwrap_or(&x).to_string())
                }),
            ) {
                methods.push(Method {
                    method_id: mid as u16,
                    name,
                })
            } else {
                diag(&mut ds, Severity::Error, d, "incomplete method deployment")
            }
        }
        let name = own_name(inode).unwrap_or_else(|| inode.path.clone());
        services.push(Service {
            service_id: id as u16,
            name,
            instance_id: *instances.get(&n.path).unwrap_or(&0),
            major_version,
            minor_version,
            events,
            methods,
        });
    }
    // The same type reached from several events reports once.
    let mut seen = std::collections::HashSet::new();
    ds.retain(|d| seen.insert((d.severity as u8, d.path.clone(), d.message.clone())));
    if services.is_empty() {
        markers.extend(ds);
        return Err(ImportError::with_diagnostics(
            "ARXML import yielded zero services",
            markers,
        ));
    }
    // A full system extract may carry classic sections next to the adaptive
    // deployments; that is only fatal when nothing adaptive was found.
    for mut m in markers {
        m.severity = Severity::Info;
        ds.insert(0, m);
    }
    Ok((Catalog { services }, ds))
}

/// Reads `b` as an unsigned integer in `order`.
fn read_uint(b: &[u8], order: ByteOrder) -> u64 {
    let fold = |a: u64, x: &u8| (a << 8) | u64::from(*x);
    match order {
        ByteOrder::Big => b.iter().fold(0, fold),
        ByteOrder::Little => b.iter().rev().fold(0, fold),
    }
}

// SP-021/SP-005/SP-031: fixed-offset catalog decode in each signal's byte
// order; truncated fields are skipped.
pub fn decode(signals: &[Signal], payload: &[u8]) -> Vec<DecodedSignal> {
    signals
        .iter()
        .filter_map(|s| {
            if s.byte_len != s.base.byte_len() {
                return None;
            }
            let b = payload.get(s.byte_offset..s.byte_offset + s.byte_len)?;
            let hex = b.iter().map(|x| format!("{x:02X}")).collect::<String>();
            let u = read_uint(b, s.byte_order);
            let (raw_dec, raw, lookup) = match s.base {
                BaseType::U8 | BaseType::U16 | BaseType::U32 | BaseType::U64 => {
                    (u.to_string(), u as f64, i64::try_from(u).ok())
                }
                BaseType::I8 => {
                    let v = u as u8 as i8;
                    (v.to_string(), v as f64, Some(v as i64))
                }
                BaseType::S16 => {
                    let v = u as u16 as i16;
                    (v.to_string(), v as f64, Some(v as i64))
                }
                BaseType::I32 => {
                    let v = u as u32 as i32;
                    (v.to_string(), v as f64, Some(v as i64))
                }
                BaseType::I64 => {
                    let v = u as i64;
                    (v.to_string(), v as f64, Some(v))
                }
                BaseType::F32 => {
                    let v = f32::from_bits(u as u32) as f64;
                    (v.to_string(), v, None)
                }
                BaseType::F64 => {
                    let v = f64::from_bits(u);
                    (v.to_string(), v, None)
                }
                BaseType::Bool => {
                    let v = u != 0;
                    (v.to_string(), if v { 1.0 } else { 0.0 }, Some(i64::from(v)))
                }
            };
            let label = lookup
                .and_then(|v| s.value_table.get(&v).cloned())
                .or_else(|| {
                    let hits: Vec<&str> = s
                        .bitfield
                        .iter()
                        .filter(|e| u & e.mask == e.value)
                        .map(|e| e.label.as_str())
                        .collect();
                    (!hits.is_empty()).then(|| hits.join("|"))
                });
            Some(DecodedSignal {
                name: s.name.clone(),
                raw_hex: hex,
                raw_dec,
                scaled: raw * s.factor + s.offset,
                unit: s.unit.clone(),
                label,
            })
        })
        .collect()
}
/// Scaled physical value of one signal, without the string formatting
/// `decode` does for the detail panel. The time-series path calls this once
/// per signal per frame, so it allocates nothing. Reads in the signal's byte
/// order (SP-031). `None` when the payload is too short for the signal
/// (missing on truncation, SP-005).
pub fn decode_scaled(s: &Signal, payload: &[u8]) -> Option<f64> {
    if s.byte_len != s.base.byte_len() {
        return None;
    }
    let b = payload.get(s.byte_offset..s.byte_offset.checked_add(s.byte_len)?)?;
    let u = read_uint(b, s.byte_order);
    let raw = match s.base {
        BaseType::U8 | BaseType::U16 | BaseType::U32 | BaseType::U64 => u as f64,
        BaseType::I8 => f64::from(u as u8 as i8),
        BaseType::S16 => f64::from(u as u16 as i16),
        BaseType::I32 => f64::from(u as u32 as i32),
        BaseType::I64 => u as i64 as f64,
        BaseType::F32 => f64::from(f32::from_bits(u as u32)),
        BaseType::F64 => f64::from_bits(u),
        BaseType::Bool => {
            if u != 0 {
                1.0
            } else {
                0.0
            }
        }
    };
    Some(raw * s.factor + s.offset)
}

impl Catalog {
    pub fn event(&self, service_id: u16, event_id: u16) -> Option<&Event> {
        self.services
            .iter()
            .find(|s| s.service_id == service_id)
            .and_then(|s| s.events.iter().find(|e| e.event_id == event_id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    const XML: &str = include_str!("../../../catalog/sensor-fusion.arxml");

    #[test]
    fn rejects_excessive_xml_nesting_without_building_the_tree() {
        let depth = 10_000;
        let mut xml = String::with_capacity(depth * 7);
        xml.push_str(&"<N>".repeat(depth));
        xml.push_str(&"</N>".repeat(depth));

        let err = from_arxml(&xml).unwrap_err();
        assert_eq!(
            err.message,
            format!("XML nesting exceeds {MAX_XML_DEPTH} element limit")
        );
    }

    fn snapshot(catalog: &Catalog) -> String {
        catalog
            .services
            .iter()
            .map(|service| {
                let events = service
                    .events
                    .iter()
                    .map(|event| {
                        let signals = event
                            .signals
                            .iter()
                            .map(|signal| {
                                format!(
                                    "{}@{}:{:?}:{}:{}:{}",
                                    signal.name,
                                    signal.byte_offset,
                                    signal.base,
                                    signal.factor,
                                    signal.offset,
                                    signal.unit
                                )
                            })
                            .collect::<Vec<_>>()
                            .join(",");
                        format!("{}#{:04X}[{}]", event.name, event.event_id, signals)
                    })
                    .collect::<Vec<_>>()
                    .join(";");
                let methods = service
                    .methods
                    .iter()
                    .map(|method| format!("{}#{:04X}", method.name, method.method_id))
                    .collect::<Vec<_>>()
                    .join(",");
                format!(
                    "{}#{:04X}@{}|{}|{}",
                    service.name, service.service_id, service.instance_id, events, methods
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn reference_extract() {
        let (c, d) = from_arxml(XML).unwrap();
        assert!(
            d.iter()
                .all(|x| !matches!(x.severity, Severity::Warn | Severity::Error)),
            "{d:?}"
        );
        assert_eq!(
            snapshot(&c),
            "CameraObjects#1101@1|ObjectList#8001[ObjectCount@0:U8:1:0:,FrameCounter@1:U16:1:0:,ExposureTime@3:U16:0.01:0:ms]|\n\
RadarTargets#1102@1|TargetList#8001[TargetCount@0:U8:1:0:,NearestRange@1:U16:0.01:0:m,NearestSpeed@3:S16:0.01:0:m/s]|\n\
LidarClusters#1103@1|ClusterList#8001[ClusterCount@0:U8:1:0:,PointCount@1:U32:1:0:,MeanIntensity@5:U8:1:0:%]|\n\
VehicleDynamics#1104@1|DynamicsState#8001[VehicleSpeed@0:U16:0.01:0:m/s,YawRate@2:S16:0.001:0:rad/s,AccelX@4:S16:0.001:0:m/s^2]|\n\
FusedObjects#1201@1|FusedTrackList#8001[TrackCount@0:U8:1:0:,QualityMean@1:U8:1:0:%,LeadRange@2:U16:0.01:0:m,LeadSpeed@4:S16:0.01:0:m/s];FusionStats#8002[InputLatencyCam@0:U16:0.1:0:ms,MatchedTracks@2:U16:1:0:,UnmatchedTracks@4:U16:1:0:]|SetFusionMode#0001"
        );
    }

    #[test]
    fn real_style_fixture_has_fields_tables_wide_types_and_no_diagnostics() {
        let xml = include_str!("../../../fixtures/arxml/real-style.arxml");
        let (catalog, diagnostics) = from_arxml(xml).unwrap();
        assert_eq!(diagnostics, vec![]);
        let service = &catalog.services[0];
        assert_eq!((service.service_id, service.instance_id), (0x4321, 0x2a));
        let event = &service.events[0];
        assert_eq!(
            (event.event_id, event.kind),
            (0x800a, EventKind::FieldNotifier)
        );
        assert_eq!(event.signals[0].base, BaseType::F32);
        assert_eq!(
            (event.signals[0].factor, event.signals[0].offset),
            (0.5, -0.5)
        );
        assert_eq!(event.signals[1].base, BaseType::U64);
        assert_eq!(
            event.signals[2].value_table.get(&1).map(String::as_str),
            Some("on")
        );
    }

    #[test]
    fn classic_system_description_is_loud_and_fatal() {
        let xml = include_str!("../../../fixtures/arxml/classic-system-description.arxml");
        let error = from_arxml(xml).unwrap_err();
        assert_eq!(error.message, "ARXML import yielded zero services");
        assert_eq!(
            error.diagnostics,
            vec![Diagnostic {
                severity: Severity::Error,
                path: "/ClassicSystem/ClassicInstances".into(),
                message:
                    "classic-platform System Description marker SERVICE-INSTANCE-COLLECTION-SET"
                        .into(),
            }]
        );
    }

    #[test]
    fn utf16_bom_fixture_imports() {
        let source =
            include_str!("../../../fixtures/arxml/utf16-bom.arxml").trim_start_matches('\u{feff}');
        let mut bytes = vec![0xff, 0xfe];
        bytes.extend(source.encode_utf16().flat_map(u16::to_le_bytes));
        let (catalog, diagnostics) = from_arxml_bytes(&bytes).unwrap();
        assert_eq!(diagnostics, vec![]);
        assert_eq!(
            catalog.event(3, 0x8004).unwrap().signals[0].base,
            BaseType::U8
        );
    }

    #[test]
    fn legacy_flattened_fixture_has_exact_info_diagnostic() {
        let xml = include_str!("../../../fixtures/arxml/legacy-flattened.arxml");
        let (catalog, diagnostics) = from_arxml(xml).unwrap();
        assert_eq!(catalog.event(1, 0x8002).unwrap().signals[0].factor, 2.0);
        assert_eq!(
            diagnostics,
            vec![Diagnostic {
                severity: Severity::Info,
                path: "/C/Legacy".into(),
                message: "accepted legacy flattened COMPU-METHOD".into(),
            }]
        );
    }

    #[test]
    fn ten_megabyte_debug_parse_budget() {
        let closing = "</AUTOSAR>";
        let split = XML.rfind(closing).unwrap();
        let padding_len = 10 * 1024 * 1024 - XML.len() - 7;
        let mut xml = String::with_capacity(10 * 1024 * 1024);
        xml.push_str(&XML[..split]);
        xml.push_str("<!--");
        xml.extend(std::iter::repeat_n('x', padding_len));
        xml.push_str("-->");
        xml.push_str(&XML[split..]);
        assert_eq!(xml.len(), 10 * 1024 * 1024);
        let started = Instant::now();
        let (catalog, diagnostics) = from_arxml(&xml).unwrap();
        assert_eq!(catalog.services.len(), 5);
        assert!(diagnostics.iter().all(|d| d.severity == Severity::Info));
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "10 MiB parse took {:?}",
            started.elapsed()
        );
    }
    #[test]
    fn numeric_decode_sp_004() {
        // SP-021
        let mk = |base: BaseType| Signal {
            name: "x".into(),
            byte_offset: 0,
            byte_len: base.byte_len(),
            base,
            factor: 1.0,
            offset: 0.0,
            unit: String::new(),
            value_table: BTreeMap::new(),
            byte_order: ByteOrder::Big,
            bitfield: Vec::new(),
        };
        assert_eq!(
            decode(&[mk(BaseType::I32)], &(-7i32).to_be_bytes())[0].raw_dec,
            "-7"
        );
        assert_eq!(
            decode(&[mk(BaseType::F32)], &1.5f32.to_be_bytes())[0].scaled,
            1.5
        )
    }

    #[test]
    fn truncated_payload_skips_field_sp_005() {
        // SP-005
        let signal = Signal {
            name: "speed".into(),
            byte_offset: 1,
            byte_len: 2,
            base: BaseType::U16,
            factor: 0.01,
            offset: -1.0,
            unit: "m/s".into(),
            value_table: BTreeMap::new(),
            byte_order: ByteOrder::Big,
            bitfield: Vec::new(),
        };
        assert!(decode(std::slice::from_ref(&signal), &[0]).is_empty());
        let decoded = decode(&[signal], &[0, 0x01, 0x2c]);
        assert_eq!(decoded[0].raw_dec, "300");
        assert_eq!(decoded[0].scaled, 2.0);
    }
    #[test]
    fn decode_scaled_matches_decode_gr_009() {
        // GR-009: the allocation-free time-series path agrees with the detail path.
        for base in [
            BaseType::U8,
            BaseType::U16,
            BaseType::U32,
            BaseType::U64,
            BaseType::I8,
            BaseType::S16,
            BaseType::I32,
            BaseType::I64,
            BaseType::F32,
            BaseType::F64,
            BaseType::Bool,
        ] {
            let s = Signal {
                name: "x".into(),
                byte_offset: 1,
                byte_len: base.byte_len(),
                base,
                factor: 0.5,
                offset: -3.0,
                unit: String::new(),
                value_table: BTreeMap::new(),
                byte_order: ByteOrder::Big,
                bitfield: Vec::new(),
            };
            let payload = [0x00, 0x3f, 0x80, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06];
            // SP-031: both byte orders agree with the detail path.
            for order in [ByteOrder::Big, ByteOrder::Little] {
                let s = Signal {
                    byte_order: order,
                    ..s.clone()
                };
                assert_eq!(
                    decode_scaled(&s, &payload),
                    Some(decode(std::slice::from_ref(&s), &payload)[0].scaled),
                    "{base:?} {order:?}"
                );
                assert_eq!(decode_scaled(&s, &payload[..1]), None, "{base:?} truncated");
            }
        }
    }
    #[test]
    fn zero_services_is_fatal() {
        assert!(from_arxml("<AUTOSAR/>").is_err())
    }
}

#[cfg(test)]
mod adaptive_tests {
    use super::*;

    const XML: &str = include_str!("../../../fixtures/arxml/adaptive-r19.arxml");

    fn layout(event: &Event) -> String {
        event
            .signals
            .iter()
            .map(|s| {
                format!(
                    "{}@{}:{:?}{}",
                    s.name,
                    s.byte_offset,
                    s.base,
                    if s.byte_order == ByteOrder::Little {
                        ":le"
                    } else {
                        ""
                    }
                )
            })
            .collect::<Vec<_>>()
            .join(",")
    }

    #[test]
    fn adaptive_extract_lays_out_signals_at_serialized_offsets_sp_027() {
        // SP-027, SP-028
        let (c, d) = from_arxml(XML).unwrap();
        assert!(d.iter().all(|x| x.severity != Severity::Error), "{d:#?}");
        assert_eq!(d.len(), 2, "{d:#?}");
        let s = &c.services[0];
        assert_eq!(
            (
                s.service_id,
                s.instance_id,
                s.major_version,
                s.minor_version
            ),
            (0x1234, 1, 3, 1)
        );
        let methods: Vec<_> = s
            .methods
            .iter()
            .map(|m| (m.method_id, m.name.as_str()))
            .collect();
        assert_eq!(
            methods,
            [(16, "Mode.Get"), (17, "Mode.Set"), (1, "Calibrate")]
        );
        let list = &s.events[0];
        assert_eq!(
            layout(list),
            "E2E_Length@0:U16,E2E_Counter@2:U16,E2E_DataID@4:U32,E2E_CRC@8:U32,\
Header.Timestamp@12:U64,Header.Status@20:U8,Count@21:U8,Objects[0].PosX@22:S16,\
Objects[0].Class@24:U8,Objects[1].PosX@25:S16,Objects[1].Class@27:U8,Crc@284:U16"
        );
        assert_eq!((list.payload_length, list.layout_complete), (286, true));
        let pos = &list.signals[7];
        assert_eq!((pos.factor, pos.unit.as_str()), (0.01, "m"));
        assert_eq!(
            list.signals[8].value_table.get(&2).map(String::as_str),
            Some("kPedestrian")
        );
        assert_eq!(list.signals[5].bitfield.len(), 3);

        let diag_event = &s.events[1];
        assert_eq!(
            layout(diag_event),
            "Voltage@0:U16:le,Temps[0]@2:I8:le,Temps[1]@3:I8:le"
        );
        // EVENT-ID 2 in the extract: the notification bit is added.
        assert_eq!(diag_event.event_id, 0x8002);
        assert_eq!(diag_event.byte_order, ByteOrder::Little);
        assert_eq!(
            (diag_event.payload_length, diag_event.layout_complete),
            (4, false)
        );
        assert_eq!(diag_event.signals[0].unit, "V");

        let mode = &s.events[2];
        assert_eq!(
            (mode.event_id, mode.kind),
            (0x8003, EventKind::FieldNotifier)
        );
        assert_eq!(
            layout(mode),
            "E2E_CRC@0:U16,E2E_Length@2:U16,E2E_Counter@4:U8,Mode@5:U8"
        );
        assert_eq!(mode.payload_length, 6);
    }

    #[test]
    fn e2e_protection_is_kept_per_event_sp_030() {
        // SP-030
        let (c, _) = from_arxml(XML).unwrap();
        let s = &c.services[0];
        assert_eq!(
            s.events[0].e2e,
            Some(E2eProtection {
                profile: E2eProfile::P04,
                data_id: 0x1234,
                offset_bits: 64,
                header_offset: 0,
                header_len: 12,
                data_length_bits: Some(2288),
            })
        );
        assert_eq!(s.events[1].e2e, None);
        let p06 = s.events[2].e2e.as_ref().unwrap();
        assert_eq!(
            (p06.profile, p06.data_id, p06.offset_bits),
            (E2eProfile::P06, 0x0BEE, 64)
        );
        let json = serde_json::to_value(&s.events[2]).unwrap();
        assert_eq!(json["e2e"]["profile"], "P06");
        assert_eq!(json["byteOrder"], "big");
        assert_eq!(json["payloadLength"], 6);
    }

    #[test]
    fn e2e_header_lands_after_the_upper_header_offset() {
        // SP-030
        let mut signals = vec![Signal {
            name: "A".into(),
            byte_offset: 0,
            byte_len: 4,
            base: BaseType::U32,
            byte_order: ByteOrder::Big,
            factor: 1.0,
            offset: 0.0,
            unit: String::new(),
            value_table: BTreeMap::new(),
            bitfield: Vec::new(),
        }];
        signals.push(Signal {
            name: "B".into(),
            byte_offset: 4,
            ..signals[0].clone()
        });
        let e2e = E2eProtection {
            profile: E2eProfile::P05,
            data_id: 1,
            offset_bits: 96,
            header_offset: 4,
            header_len: 3,
            data_length_bits: None,
        };
        apply_e2e(&mut signals, &e2e);
        let names: Vec<_> = signals
            .iter()
            .map(|s| {
                format!(
                    "{}@{}{}",
                    s.name,
                    s.byte_offset,
                    if s.byte_order == ByteOrder::Little {
                        "le"
                    } else {
                        ""
                    }
                )
            })
            .collect();
        assert_eq!(names, ["A@0", "E2E_CRC@4le", "E2E_Counter@6", "B@7"]);
    }

    #[test]
    fn decode_honours_byte_order_bitfields_and_tables_sp_031() {
        // SP-031, SP-028, SP-029
        let (c, _) = from_arxml(XML).unwrap();
        let s = &c.services[0];
        let diag_event = &s.events[1];
        let decoded = decode(&diag_event.signals, &[0x10, 0x27, 0xFE, 0x05]);
        assert_eq!(decoded[0].raw_dec, "10000");
        assert_eq!(decoded[0].scaled, 10.0);
        assert_eq!(decoded[1].raw_dec, "-2");
        let list = &s.events[0];
        let mut payload = vec![0u8; list.payload_length];
        payload[20] = 0b0101; // Valid + Blocked
        payload[24] = 1;
        let decoded = decode(&list.signals, &payload);
        let get = |n: &str| decoded.iter().find(|d| d.name == n).unwrap();
        assert_eq!(get("Header.Status").label.as_deref(), Some("Valid|Blocked"));
        assert_eq!(get("Objects[0].Class").label.as_deref(), Some("kCar"));
    }

    #[test]
    fn struct_length_fields_take_bytes_before_each_structure() {
        // SP-029
        let xml = XML.replace(
            "<SIZE-OF-STRUCT-LENGTH-FIELD>0</SIZE-OF-STRUCT-LENGTH-FIELD>",
            "<SIZE-OF-STRUCT-LENGTH-FIELD>2</SIZE-OF-STRUCT-LENGTH-FIELD>",
        );
        let (c, _) = from_arxml(&xml).unwrap();
        assert_eq!(
            layout(&c.services[0].events[1]),
            "_StructLength@0:U16:le,Voltage@2:U16:le,Temps[0]@4:I8:le,Temps[1]@5:I8:le"
        );
    }

    #[test]
    fn cyclic_type_references_stop_with_an_error() {
        // SP-027
        let xml = XML.replace(
            "<TYPE-REFERENCE-REF DEST=\"IMPLEMENTATION-DATA-TYPE\">/AUTOSAR/StdTypes/uint8_t</TYPE-REFERENCE-REF></TYPE-REFERENCE></STD-CPP-IMPLEMENTATION-DATA-TYPE>\n            <STD-CPP-IMPLEMENTATION-DATA-TYPE><SHORT-NAME>ObjectCount_t",
            "<TYPE-REFERENCE-REF DEST=\"IMPLEMENTATION-DATA-TYPE\">/Perception/DataTypes/ObjectCount_t</TYPE-REFERENCE-REF></TYPE-REFERENCE></STD-CPP-IMPLEMENTATION-DATA-TYPE>\n            <STD-CPP-IMPLEMENTATION-DATA-TYPE><SHORT-NAME>ObjectCount_t",
        );
        assert_ne!(xml, XML);
        let (c, d) = from_arxml(&xml).unwrap();
        assert!(d
            .iter()
            .any(|x| x.severity == Severity::Error && x.message.contains("deeper")));
        let list = &c.services[0].events[0];
        assert!(!list.layout_complete);
        assert_eq!(list.signals.last().unwrap().name, "Header.Status");
    }
}
