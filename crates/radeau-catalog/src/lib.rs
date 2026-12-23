//! Bounded AUTOSAR communication-extract import and SOME/IP signal decoding.

use quick_xml::{events::Event as XmlEvent, Reader, XmlVersion};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    error::Error,
    fmt,
};

mod classic;
mod dbc;
mod signal_based;
pub use dbc::{decode_dbc_text, from_dbc_bytes};

/// SP-038: the largest single ARXML, and the largest set imported together.
pub const MAX_ARXML_BYTES: usize = 256 * 1024 * 1024;
pub const MAX_ARXML_TOTAL_BYTES: usize = 512 * 1024 * 1024;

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
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            diagnostics: Vec::new(),
        }
    }

    pub fn with_diagnostics(message: impl Into<String>, diagnostics: Vec<Diagnostic>) -> Self {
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

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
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
    /// SP-035: a SOME/IP string behind its length field (BOM and NUL
    /// terminator included in the counted bytes). `byte_len` of such a
    /// signal is the length field's size; it has no numeric value.
    String,
}
impl BaseType {
    /// Bytes of a whole-byte value (0 for [`BaseType::String`]).
    pub fn byte_len(self) -> usize {
        match self {
            Self::String => 0,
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
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ByteOrder {
    #[default]
    Big,
    Little,
}

/// One entry of a `BITFIELD_TEXTTABLE` compu method: the label applies when
/// `raw & mask == value`. The signal itself keeps its full container width;
/// to set a flag, OR `value` into the raw container under `mask`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BitfieldEntry {
    pub mask: u64,
    pub value: u64,
    pub label: String,
}

/// SP-022: a packed bit slice of `bit_len` bits inside the bytes
/// `byte_offset..byte_offset + byte_len` of its signal. For a big-endian
/// signal `bit_offset` is the MSB0 index of the slice's first (most
/// significant) bit in the first byte: 0 is that byte's MSB, and the slice
/// runs on into the following bytes. For a little-endian signal it is the
/// LSB0 index of the slice's least significant bit (classic Intel packing).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BitSlice {
    pub bit_offset: u8,
    pub bit_len: u8,
    /// LSB index of the slice inside the container the signal's bytes form
    /// when read in its byte order (derived; what a rest-bus encoder needs).
    #[serde(default)]
    pub bit_position: u8,
}
impl BitSlice {
    /// The slice and the number of bytes it spans.
    pub fn new(order: ByteOrder, bit_offset: u8, bit_len: u8) -> (Self, usize) {
        let span = (usize::from(bit_offset) + usize::from(bit_len)).div_ceil(8);
        let bit_position = match order {
            ByteOrder::Big => (span * 8) as u8 - bit_offset - bit_len,
            ByteOrder::Little => bit_offset,
        };
        (
            Self {
                bit_offset,
                bit_len,
                bit_position,
            },
            span,
        )
    }
}

/// SP-035: one step of the per-message walk from the start of the payload
/// to the base a signal's `byte_offset` counts from, for members behind or
/// inside a variable-size member. Length fields count bytes and are read in
/// the step's byte order.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "op", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Step {
    /// Advance a fixed number of bytes.
    Fixed { bytes: usize },
    /// Read the length field at the cursor and advance past it and the
    /// bytes it counts (a vector, a string or a dynamic struct).
    Skip { len_size: u8, order: ByteOrder },
    /// Enter element `index` of the array whose length field is at the
    /// cursor. Elements are `stride` bytes each, or, when their size varies,
    /// each is passed by running `walk` once. Later steps and the field must
    /// stay inside the array (else the signal is missing in that message).
    Element {
        len_size: u8,
        order: ByteOrder,
        index: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stride: Option<usize>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        walk: Vec<Step>,
    },
}

/// A field of an event payload.
///
/// `byte_offset` counts from the first byte after the 16-byte SOME/IP
/// header, or, when `steps` is not empty, from the position those steps
/// reach in each message (SP-035). `name` is the element path inside the
/// event's data type, joined with `.` and indexed with `[i]` for arrays and
/// vectors (for example `Objects[2].PosX`); E2E header fields are named
/// `E2E_CRC`, `E2E_Length`, `E2E_Counter` and `E2E_DataID`, length fields
/// `_StructLength` and `_ArrayLength`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Signal {
    pub name: String,
    pub byte_offset: usize,
    pub byte_len: usize,
    pub base: BaseType,
    #[serde(default)]
    pub byte_order: ByteOrder,
    #[serde(default = "one")]
    pub factor: f64,
    #[serde(default)]
    pub offset: f64,
    #[serde(default)]
    pub unit: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub value_table: BTreeMap<i64, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bitfield: Vec<BitfieldEntry>,
    /// SP-022: a packed bit slice instead of a whole-byte value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bits: Option<BitSlice>,
    /// SP-035: where `byte_offset` counts from in each message; empty for a
    /// fixed offset.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<Step>,
    /// CN-023: present only while another signal selects it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mux: Option<Mux>,
}

/// A multiplexed signal's condition. The selector is held by value, so a
/// nested multiplexer is a chain and a loop cannot exist.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Mux {
    pub selector: Box<Signal>,
    /// Inclusive raw values of the selector.
    pub ranges: Vec<(u64, u64)>,
}
fn one() -> f64 {
    1.0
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
    /// True when `data_length_bits` is a `DATA-LENGTH` (the exact length)
    /// rather than a `MAX-DATA-LENGTH` (an upper bound).
    #[serde(skip)]
    pub data_length_exact: bool,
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
    /// a sender must emit. With variable-size members (SP-035) it is the
    /// length with every vector and string empty; a lower bound when
    /// `layout_complete` is false.
    pub payload_length: usize,
    /// False when a member the layout cannot follow (map, variant, union,
    /// an error) stopped it; later members have no offset. Vectors, strings
    /// and dynamic structs are laid out per message (SP-035).
    pub layout_complete: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub e2e: Option<E2eProtection>,
    /// The I-signal I-PDU whose bit layout is the payload: a classic routed
    /// PDU (SP-036) or the PDU of an adaptive event deployed with
    /// signal-based serialization (SP-037). `None` for a SOME/IP-serialized
    /// payload.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pdu: Option<String>,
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
    /// SC-010: the service's SOME/IP eventgroups (adaptive
    /// `SOMEIP-EVENT-GROUP`, classic `EVENT-HANDLER`), for subscribing.
    pub eventgroups: Vec<Eventgroup>,
}
/// SC-010: one eventgroup of a service: its id, name and the event ids
/// (0x8000 set) it carries, when the description lists them.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Eventgroup {
    pub eventgroup_id: u16,
    pub name: String,
    pub event_ids: Vec<u16>,
}

/// SC-010: the `SOMEIP-EVENT-GROUP`s of a deployment, events resolved
/// through their `EVENT-REF`s to the deployments' event ids.
pub(crate) fn deployment_eventgroups<'a>(
    d: &'a Node,
    idx: &Index<'a>,
    ds: &mut Vec<Diagnostic>,
) -> Vec<Eventgroup> {
    let mut out: Vec<Eventgroup> = Vec::new();
    let mut gs = Vec::new();
    all(d, "SOMEIP-EVENT-GROUP", &mut gs);
    for g in gs {
        let Some(id) = text(g, "EVENT-GROUP-ID")
            .and_then(|x| parse_num(&x))
            .and_then(|x| u16::try_from(x).ok())
        else {
            continue;
        };
        let mut refs = Vec::new();
        all(g, "EVENT-REF", &mut refs);
        let mut event_ids = Vec::new();
        for r in refs {
            if let Some(eid) = idx
                .resolve(r.text.trim(), "event deployment", g, ds)
                .and_then(|e| text(e, "EVENT-ID"))
                .and_then(|x| parse_num(&x))
                .and_then(|x| u16::try_from(x).ok())
            {
                let eid = eid | 0x8000;
                if !event_ids.contains(&eid) {
                    event_ids.push(eid);
                }
            }
        }
        if out.iter().all(|x| x.eventgroup_id != id) {
            out.push(Eventgroup {
                eventgroup_id: id,
                name: own_name(g).unwrap_or_default(),
                event_ids,
            });
        }
    }
    out.sort_by_key(|g| g.eventgroup_id);
    out
}
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Catalog {
    pub services: Vec<Service>,
    /// CN-020: CAN databases, next to the one ARXML; the first that knows an
    /// identifier on a channel decodes it (CN-024).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub databases: Vec<FrameDb>,
}

#[derive(Debug, Clone, Copy, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum FrameDbKind {
    #[default]
    Dbc,
}

/// The messages of one DBC file.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FrameDb {
    /// Stable while the database is loaded; signal keys name it.
    pub id: u16,
    pub name: String,
    /// The file it came from; empty for text given inline.
    pub source: String,
    pub kind: FrameDbKind,
    /// The CAN channels it applies to; all when absent (CN-024).
    pub channels: Option<Vec<u8>>,
    pub nodes: Vec<String>,
    pub messages: Vec<BusMessage>,
}

/// One message of a [`FrameDb`].
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BusMessage {
    /// The CAN identifier; bit 31 set for a 29-bit one, as in DBC files.
    pub frame: u32,
    pub name: String,
    pub length: u8,
    pub fd: bool,
    pub cycle_ms: Option<u32>,
    pub sender: Option<String>,
    pub comment: Option<String>,
    pub signals: Vec<Signal>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub signal_comments: BTreeMap<String, String>,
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

/// One XML element of the bounded DOM (shared with radeau-diagdb, DG-043).
#[derive(Default, Debug, Clone)]
pub struct Node {
    pub name: String,
    pub text: String,
    pub attrs: HashMap<String, String>,
    pub children: Vec<Node>,
    /// SHORT-NAME path, used for references and diagnostics.
    pub path: String,
}
const MAX_XML_DEPTH: usize = 256;
fn local(value: &str) -> String {
    value.rsplit(':').next().unwrap_or("").to_string()
}
pub fn child<'a>(n: &'a Node, name: &str) -> Option<&'a Node> {
    n.children.iter().find(|c| c.name == name)
}
pub fn children<'a>(n: &'a Node, name: &'a str) -> impl Iterator<Item = &'a Node> {
    n.children.iter().filter(move |c| c.name == name)
}
pub fn text(n: &Node, name: &str) -> Option<String> {
    child(n, name)
        .map(|x| x.text.trim().to_string())
        .filter(|x| !x.is_empty())
}
pub fn own_name(n: &Node) -> Option<String> {
    text(n, "SHORT-NAME")
}
pub fn all<'a>(n: &'a Node, name: &str, out: &mut Vec<&'a Node>) {
    let mut stack = vec![n];
    while let Some(node) = stack.pop() {
        if node.name == name {
            out.push(node);
        }
        stack.extend(node.children.iter().rev());
    }
}
pub fn parse_num(s: &str) -> Option<u64> {
    let s = s.trim().replace('_', "");
    if let Some(x) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u64::from_str_radix(x, 16).ok()
    } else if let Some(x) = s.strip_prefix("0b").or_else(|| s.strip_prefix("0B")) {
        u64::from_str_radix(x, 2).ok()
    } else {
        s.parse().ok()
    }
}
pub fn element_path(n: &Node) -> String {
    if n.path.is_empty() {
        n.name.clone()
    } else {
        n.path.clone()
    }
}
pub fn diag(ds: &mut Vec<Diagnostic>, sev: Severity, n: &Node, msg: impl Into<String>) {
    ds.push(Diagnostic {
        severity: sev,
        path: element_path(n),
        message: msg.into(),
    })
}

/// Parses `xml` into the bounded DOM (depth-limited, SHORT-NAME paths).
pub fn parse_tree(xml: &str) -> Result<Node, ImportError> {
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
                let mut n = stack
                    .pop()
                    .ok_or_else(|| ImportError::new("unbalanced XML"))?;
                // A large extract has millions of elements; spare capacity adds up.
                n.children.shrink_to_fit();
                n.text.shrink_to_fit();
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
/// SHORT-NAME path index used to resolve AUTOSAR references.
pub struct Index<'a> {
    abs: HashMap<String, &'a Node>,
    short: HashMap<String, Vec<&'a Node>>,
}
impl<'a> Index<'a> {
    pub fn new(root: &'a Node) -> Self {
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
    pub fn resolve(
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
/// A base type and its width in bits: a whole-byte value, or (SP-022) an
/// integer of 1 to 63 bits that is packed as a bit slice.
type Prim = (BaseType, u8);
fn int_of_bits(bits: u64, signed: bool) -> BaseType {
    match (bits, signed) {
        (..=8, false) => BaseType::U8,
        (..=16, false) => BaseType::U16,
        (..=32, false) => BaseType::U32,
        (_, false) => BaseType::U64,
        (..=8, true) => BaseType::I8,
        (..=16, true) => BaseType::S16,
        (..=32, true) => BaseType::I32,
        (_, true) => BaseType::I64,
    }
}
fn base_type(n: &Node, ds: &mut Vec<Diagnostic>) -> Option<Prim> {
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
        // SP-022: a sub-byte or odd-width integer is a packed bit slice.
        (Some(w @ 1..=63), _, false, false) => {
            return Some((int_of_bits(w, signed), w as u8));
        }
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
    b.map(|b| (b, (b.byte_len() * 8) as u8))
}

/// SOME/IP serialization settings of one event (SP-029, SP-035).
#[derive(Clone, Copy)]
struct Serialization {
    order: ByteOrder,
    /// `SIZE-OF-STRUCT-LENGTH-FIELD` in bytes (0, 1, 2 or 4).
    struct_len: usize,
    /// `SIZE-OF-ARRAY-LENGTH-FIELD` of vectors and variable arrays (1, 2 or
    /// 4; a variable-size array always has one, 4 by default).
    array_len: usize,
    /// `SIZE-OF-STRING-LENGTH-FIELD` (1, 2 or 4; 4 by default).
    string_len: usize,
}
impl Default for Serialization {
    fn default() -> Self {
        Self {
            order: ByteOrder::Big,
            struct_len: 0,
            array_len: 4,
            string_len: 4,
        }
    }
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
    let len_field = |tag: &str| {
        text(n, tag)
            .and_then(|x| parse_num(&x))
            .filter(|x| matches!(x, 1 | 2 | 4))
            .unwrap_or(4) as usize
    };
    Serialization {
        order,
        struct_len,
        array_len: len_field("SIZE-OF-ARRAY-LENGTH-FIELD"),
        string_len: len_field("SIZE-OF-STRING-LENGTH-FIELD"),
    }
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
    /// Application data type path to implementation data type reference.
    maps: &'b HashMap<String, String>,
    bases: &'b mut HashMap<String, Option<Prim>>,
    ds: &'b mut Vec<Diagnostic>,
    ser: Serialization,
    root_name: String,
    /// SP-035: the per-message walk to the base `at` counts from.
    steps: Vec<Step>,
    at: usize,
    /// SP-022: bits used of the bit-slice run that starts at `at`.
    bits: usize,
    signals: Vec<Signal>,
}
fn join(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_string()
    } else {
        format!("{prefix}.{name}")
    }
}
/// SP-032: the base type a C++ fixed-width type name stands for
/// (`uint8_t`, `std::int16_t`, ...; also `bool`, `float` and `double`).
/// Adaptive extracts often declare these standard types, or only reference
/// them, without a base type: the name alone fixes size and sign.
pub fn fixed_width_type(name: &str) -> Option<BaseType> {
    let name = name.trim();
    let name = name.strip_prefix("std::").unwrap_or(name);
    Some(match name {
        "uint8_t" => BaseType::U8,
        "uint16_t" => BaseType::U16,
        "uint32_t" => BaseType::U32,
        "uint64_t" => BaseType::U64,
        "int8_t" => BaseType::I8,
        "int16_t" => BaseType::S16,
        "int32_t" => BaseType::I32,
        "int64_t" => BaseType::I64,
        "bool" => BaseType::Bool,
        "float" => BaseType::F32,
        "double" => BaseType::F64,
        _ => return None,
    })
}
/// A data type reference: a node of the extract, or a C++ fixed-width type
/// known by name only (SP-032).
#[derive(Clone, Copy)]
enum TypeRef<'a> {
    Node(&'a Node),
    Std(BaseType),
}
fn base_len(len: usize) -> BaseType {
    match len {
        1 => BaseType::U8,
        2 => BaseType::U16,
        _ => BaseType::U32,
    }
}
impl<'a> Layout<'a, '_> {
    /// SP-032: resolves a data type reference. An exact path wins; a missing
    /// target whose last path segment is a C++ fixed-width type name (for
    /// example `/AUTOSAR/StdTypes/uint8_t` when the standard types are not
    /// part of the file) stands for that type instead of an error.
    fn type_ref(&mut self, r: &str, owner: &Node) -> Option<TypeRef<'a>> {
        if let Some(n) = self.idx.abs.get(r) {
            return Some(TypeRef::Node(n));
        }
        if let Some(b) = fixed_width_type(r.rsplit('/').next().unwrap_or(r)) {
            return Some(TypeRef::Std(b));
        }
        self.idx
            .resolve(r, "data type", owner, self.ds)
            .map(TypeRef::Node)
    }
    fn lay_ref(&mut self, t: TypeRef<'a>, name: &str, compu: Option<Compu>, depth: usize) -> bool {
        match t {
            TypeRef::Node(n) => self.lay(n, name, compu, depth),
            TypeRef::Std(b) => {
                let label = if name.is_empty() {
                    self.root_name.clone()
                } else {
                    name.to_string()
                };
                self.push(label, b, b.byte_len(), compu);
                true
            }
        }
    }
    fn base(&mut self, n: &Node) -> Option<Prim> {
        if let Some(b) = self.bases.get(&n.path) {
            return *b;
        }
        let b = base_type(n, self.ds);
        self.bases.insert(n.path.clone(), b);
        b
    }
    /// The compu method `n` references, with the unit of `n`'s own
    /// `UNIT-REF` when the compu method names none (data types usually carry
    /// the unit themselves).
    fn compu(&mut self, n: &Node) -> Option<Compu> {
        let mut compu = match scoped_text(n, "COMPU-METHOD-REF") {
            Some(r) => {
                let c = self.idx.resolve(&r, "COMPU-METHOD", n, self.ds)?;
                Some(self.compus.get(&c.path).cloned().unwrap_or_default())
            }
            None => None,
        };
        if compu.as_ref().is_none_or(|c| c.unit.is_empty()) {
            if let Some(unit) = scoped_text(n, "UNIT-REF")
                .and_then(|r| self.idx.resolve(&r, "unit", n, self.ds))
                .and_then(|u| text(u, "DISPLAY-NAME").or_else(|| own_name(u)))
            {
                compu.get_or_insert_with(Compu::default).unit = unit;
            }
        }
        compu
    }
    /// Lays out `n` (a data type or a structure member) at `self.at`. Returns
    /// false when the layout cannot go on: later offsets are unknown.
    fn lay(&mut self, n: &'a Node, name: &str, compu: Option<Compu>, depth: usize) -> bool {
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
        if n.name.starts_with("APPLICATION-") && n.name.ends_with("-DATA-TYPE") {
            return self.application(n, name, &label, compu, depth);
        }
        let cat = text(n, "CATEGORY").unwrap_or_default().to_ascii_uppercase();
        if matches!(
            cat.as_str(),
            "MAP" | "ASSOCIATIVE_MAP" | "VARIANT" | "UNION"
        ) {
            self.flush_bits();
            diag(
                self.ds,
                Severity::Warn,
                n,
                format!(
                    "{label}: variable-size {cat} ends the layout at payload byte {}",
                    self.at
                ),
            );
            return false;
        }
        if cat == "STRING" {
            self.string(label, compu);
            return true;
        }
        if cat == "VECTOR" {
            return self.vector_type(n, &label, name, compu, depth);
        }
        if cat == "ARRAY" {
            return self.array(n, &label, name, compu, depth);
        }
        if let Some(subs) = child(n, "SUB-ELEMENTS") {
            let els: Vec<&'a Node> = subs
                .children
                .iter()
                .filter(|c| c.name.ends_with("ELEMENT"))
                .collect();
            return self.structure(name, &els, depth);
        }
        if let Some(br) = scoped_text(n, "BASE-TYPE-REF") {
            let Some(bn) = self.idx.resolve(&br, "base type", n, self.ds) else {
                return false;
            };
            let Some((base, bits)) = self.base(bn) else {
                return false;
            };
            if usize::from(bits) == base.byte_len() * 8 {
                self.push(label, base, base.byte_len(), compu);
            } else {
                self.push_bits(label, base, bits, compu);
            }
            return true;
        }
        for tag in [
            "IMPLEMENTATION-DATA-TYPE-REF",
            "TYPE-REFERENCE-REF",
            "TEMPLATE-TYPE-REF",
            "TYPE-TREF",
        ] {
            if let Some(r) = scoped_text(n, tag) {
                let Some(t) = self.type_ref(&r, n) else {
                    return false;
                };
                return self.lay_ref(t, name, compu, depth + 1);
            }
        }
        // SP-032: a C++ fixed-width type declared without a base type
        // (`<STD-CPP-IMPLEMENTATION-DATA-TYPE><SHORT-NAME>uint8_t` with
        // CATEGORY VALUE and nothing else) takes its size and sign from its
        // name.
        if let Some(b) = own_name(n).as_deref().and_then(fixed_width_type) {
            self.push(label, b, b.byte_len(), compu);
            return true;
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
    /// A structure's members in order, behind its length field when the
    /// transformation props give one (SP-029). A structure holding
    /// variable-size members with a length field is passed by that length
    /// field, so a member list that grew in a newer version is skipped too
    /// (SP-035).
    fn structure(&mut self, name: &str, els: &[&'a Node], depth: usize) -> bool {
        self.flush_bits();
        let (outer, outer_at) = (self.steps.clone(), self.at);
        let len = self.ser.struct_len;
        if len > 0 {
            self.push(join(name, "_StructLength"), base_len(len), len, None);
        }
        for el in els {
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
        self.flush_bits();
        if len > 0 && self.steps != outer {
            self.skip_from(outer, outer_at, len);
        }
        true
    }
    /// The cursor `(steps, at)` as one walk.
    fn walk_to(steps: &[Step], at: usize) -> Vec<Step> {
        let mut w = steps.to_vec();
        if at > 0 {
            w.push(Step::Fixed { bytes: at });
        }
        w
    }
    /// Moves the cursor past the length-prefixed member whose length field
    /// starts at `(steps, at)`.
    fn skip_from(&mut self, steps: Vec<Step>, at: usize, len_size: usize) {
        self.steps = Self::walk_to(&steps, at);
        self.steps.push(Step::Skip {
            len_size: len_size as u8,
            order: self.ser.order,
        });
        self.at = 0;
        self.bits = 0;
    }
    /// SP-035: a string behind its length field. The signal carries the
    /// text; members after it are placed per message.
    fn string(&mut self, label: String, compu: Option<Compu>) {
        self.flush_bits();
        let (outer, outer_at) = (self.steps.clone(), self.at);
        let len = self.ser.string_len;
        self.push(label, BaseType::String, len, compu);
        self.skip_from(outer, outer_at, len);
    }
    /// A `VECTOR` implementation type: its element type is the template
    /// argument or its one sub-element; `ARRAY-SIZE` is a maximum.
    fn vector_type(
        &mut self,
        n: &'a Node,
        label: &str,
        name: &str,
        compu: Option<Compu>,
        depth: usize,
    ) -> bool {
        let item_el = child(n, "SUB-ELEMENTS").and_then(|s| s.children.first());
        let max = text(n, "ARRAY-SIZE")
            .or_else(|| item_el.and_then(|e| text(e, "ARRAY-SIZE")))
            .and_then(|x| parse_num(&x));
        let item = if let Some(r) = scoped_text(n, "TEMPLATE-TYPE-REF") {
            match self.type_ref(&r, n) {
                Some(t) => t,
                None => return false,
            }
        } else if let Some(e) = item_el {
            TypeRef::Node(e)
        } else {
            diag(
                self.ds,
                Severity::Error,
                n,
                format!("{label}: vector without element type"),
            );
            return false;
        };
        self.vector(n, item, max, label, name, compu, depth)
    }
    /// SP-035: a vector or variable-size array behind its array length
    /// field. Elements up to the declared maximum (at most
    /// [`MAX_EXPANDED_ARRAY`]) get signals placed per message; those a
    /// message does not carry are missing. Members after it are placed by
    /// skipping the length the field gives.
    #[allow(clippy::too_many_arguments)]
    fn vector(
        &mut self,
        n: &Node,
        item: TypeRef<'a>,
        max: Option<u64>,
        label: &str,
        name: &str,
        compu: Option<Compu>,
        depth: usize,
    ) -> bool {
        self.flush_bits();
        let (outer, outer_at) = (self.steps.clone(), self.at);
        let len = self.ser.array_len;
        self.push(join(name, "_ArrayLength"), base_len(len), len, None);
        // The element's size: fixed (a stride), or a walk over one element.
        let mark = (self.signals.len(), self.ds.len());
        self.steps = Vec::new();
        self.at = 0;
        let ok = self.lay_ref(item, &format!("{label}[0]"), compu.clone(), depth + 1);
        self.flush_bits();
        let (stride, walk) = if self.steps.is_empty() {
            (Some(self.at), Vec::new())
        } else {
            (None, Self::walk_to(&self.steps, self.at))
        };
        self.signals.truncate(mark.0);
        if !ok {
            return false;
        }
        self.ds.truncate(mark.1);
        let expand = max.unwrap_or(MAX_EXPANDED_ARRAY).min(MAX_EXPANDED_ARRAY);
        if max.is_none_or(|m| m > MAX_EXPANDED_ARRAY) {
            diag(
                self.ds,
                Severity::Info,
                n,
                format!(
                    "{label}: elements beyond {MAX_EXPANDED_ARRAY} of the variable-size array are not expanded into signals"
                ),
            );
        }
        let base = Self::walk_to(&outer, outer_at);
        for i in 0..expand {
            self.steps = base.clone();
            self.steps.push(Step::Element {
                len_size: len as u8,
                order: self.ser.order,
                index: i as u32,
                stride,
                walk: walk.clone(),
            });
            self.at = 0;
            let item_name = if name.is_empty() {
                format!("{label}[{i}]")
            } else {
                format!("{name}[{i}]")
            };
            if !self.lay_ref(item, &item_name, compu.clone(), depth + 1) {
                return false;
            }
            self.flush_bits();
        }
        self.skip_from(outer, outer_at, len);
        true
    }
    fn array(
        &mut self,
        n: &'a Node,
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
        let variable = [Some(n), item_el].into_iter().flatten().any(|x| {
            text(x, "ARRAY-SIZE-SEMANTICS")
                .unwrap_or_default()
                .to_ascii_uppercase()
                .contains("VARIABLE")
        });
        if variable {
            let item = match (template, item_el) {
                (Some(r), _) => match self.type_ref(&r, n) {
                    Some(t) => t,
                    None => return false,
                },
                (None, Some(e)) => TypeRef::Node(e),
                (None, None) => {
                    diag(
                        self.ds,
                        Severity::Error,
                        n,
                        format!("{label}: array without element type"),
                    );
                    return false;
                }
            };
            return self.vector(n, item, count, label, name, compu, depth);
        }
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
            match self.type_ref(&r, n) {
                Some(t) => t,
                None => return false,
            }
        } else if let Some(e) = item_el {
            TypeRef::Node(e)
        } else {
            diag(
                self.ds,
                Severity::Error,
                n,
                format!("{label}: array without element type"),
            );
            return false;
        };
        self.repeat(n, item, count, label, name, compu, depth)
    }
    /// SP-027: an application data type. Records and arrays are laid out from
    /// their own elements, which carry the compu methods and units; a
    /// primitive takes its size from the implementation type the data type
    /// mapping names.
    fn application(
        &mut self,
        n: &'a Node,
        name: &str,
        label: &str,
        compu: Option<Compu>,
        depth: usize,
    ) -> bool {
        let mapped = self.maps.get(&n.path).cloned();
        self.flush_bits();
        let mark = (
            self.at,
            self.steps.clone(),
            self.signals.len(),
            self.ds.len(),
        );
        let structural = match n.name.as_str() {
            "APPLICATION-RECORD-DATA-TYPE" => child(n, "ELEMENTS").map(|els| {
                let els: Vec<&'a Node> = children(els, "APPLICATION-RECORD-ELEMENT").collect();
                self.structure(name, &els, depth)
            }),
            "APPLICATION-ARRAY-DATA-TYPE" => child(n, "ELEMENT").map(|el| {
                let semantics = text(el, "ARRAY-SIZE-SEMANTICS")
                    .unwrap_or_default()
                    .to_ascii_uppercase();
                let count = text(el, "MAX-NUMBER-OF-ELEMENTS").and_then(|x| parse_num(&x));
                if semantics.contains("VARIABLE")
                    || child(n, "DYNAMIC-ARRAY-SIZE-PROFILE").is_some()
                {
                    return self.vector(
                        n,
                        TypeRef::Node(el),
                        count,
                        label,
                        name,
                        compu.clone(),
                        depth,
                    );
                }
                let Some(count) = count else {
                    diag(
                        self.ds,
                        Severity::Error,
                        n,
                        format!("{label}: fixed array without MAX-NUMBER-OF-ELEMENTS"),
                    );
                    return false;
                };
                self.repeat(
                    n,
                    TypeRef::Node(el),
                    count,
                    label,
                    name,
                    compu.clone(),
                    depth,
                )
            }),
            _ => None,
        };
        match structural {
            Some(true) => return true,
            // A variable-size member (a warning) ends the layout whichever
            // side describes it. An error in the application description is
            // retried from the mapped implementation type, which still gives
            // the offsets.
            Some(false) => {
                let error = self.ds[mark.3..]
                    .iter()
                    .any(|d| d.severity == Severity::Error);
                if mapped.is_none() || !error {
                    return false;
                }
                self.at = mark.0;
                self.steps = mark.1;
                self.bits = 0;
                self.signals.truncate(mark.2);
                self.ds.truncate(mark.3);
                diag(
                    self.ds,
                    Severity::Warn,
                    n,
                    format!(
                        "{label}: application data type is incomplete; laid out from its implementation type without scaling"
                    ),
                );
            }
            None => {}
        }
        let cat = text(n, "CATEGORY").unwrap_or_default().to_ascii_uppercase();
        if cat == "STRING" {
            self.string(label.to_string(), compu);
            return true;
        }
        let Some(mapped) = mapped else {
            diag(
                self.ds,
                Severity::Error,
                n,
                format!(
                    "{label}: application data type {} has no DATA-TYPE-MAP to an implementation type",
                    own_name(n).unwrap_or_default()
                ),
            );
            return false;
        };
        let Some(t) = self.type_ref(&mapped, n) else {
            return false;
        };
        self.lay_ref(t, name, compu, depth + 1)
    }
    /// `count` items of `item` in a row, named `name[i]`.
    #[allow(clippy::too_many_arguments)]
    fn repeat(
        &mut self,
        n: &Node,
        item: TypeRef<'a>,
        count: u64,
        label: &str,
        name: &str,
        compu: Option<Compu>,
        depth: usize,
    ) -> bool {
        if count > MAX_EXPANDED_ARRAY {
            self.flush_bits();
            let (start, steps, mark) = (self.at, self.steps.clone(), self.signals.len());
            let ok = self.lay_ref(item, &format!("{label}[0]"), compu, depth + 1);
            self.flush_bits();
            self.signals.truncate(mark);
            if !ok {
                return false;
            }
            if self.steps != steps {
                diag(
                    self.ds,
                    Severity::Warn,
                    n,
                    format!(
                        "{label}[{count}]: a long fixed array of variable-size elements ends the layout"
                    ),
                );
                return false;
            }
            let size = self.at - start;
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
            if !self.lay_ref(item, &item_name, compu.clone(), depth + 1) {
                return false;
            }
        }
        true
    }
    fn push(&mut self, name: String, base: BaseType, len: usize, compu: Option<Compu>) {
        self.flush_bits();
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
            bits: None,
            steps: self.steps.clone(),
            mux: None,
        });
        self.at += len;
    }
    /// SP-022: consecutive members of a width that is not a whole number of
    /// bytes are packed, in order, into one run of bits that starts at the
    /// MSB of the current byte (big endian, MSB0) or at its LSB (little
    /// endian, LSB0) and is padded to a whole byte by the next whole-byte
    /// member or the end of the structure.
    fn push_bits(&mut self, name: String, base: BaseType, width: u8, compu: Option<Compu>) {
        if (self.bits % 8) + usize::from(width) > 64 {
            self.flush_bits();
        }
        let byte = self.at + self.bits / 8;
        let (slice, span) = BitSlice::new(self.ser.order, (self.bits % 8) as u8, width);
        let c = compu.unwrap_or_default();
        self.signals.push(Signal {
            name,
            byte_offset: byte,
            byte_len: span,
            base,
            byte_order: self.ser.order,
            factor: c.factor,
            offset: c.offset,
            unit: c.unit,
            value_table: c.table,
            bitfield: c.bitfield,
            bits: Some(slice),
            steps: self.steps.clone(),
            mux: None,
        });
        self.bits += usize::from(width);
    }
    fn flush_bits(&mut self) {
        self.at += self.bits.div_ceil(8);
        self.bits = 0;
    }
}

impl E2eProfile {
    fn parse(s: &str) -> Result<Self, String> {
        let up = s.trim().to_ascii_uppercase();
        if up.ends_with('M') {
            return Err(format!("E2E profile {s} is not supported"));
        }
        // The profile number is the trailing digits: `PROFILE_04`, `P04`,
        // `E2E_PROFILE_04` (whose `2` is not part of the number).
        let head = up.trim_end_matches(|c: char| c.is_ascii_digit());
        let digits = &up[head.len()..];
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
        && !t.ends_with("PROPSS")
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
        // Adaptive event protection props are not identifiable: most tools
        // write them without a SHORT-NAME. A record is told from its wrapper
        // list by the data it carries.
        if is_protection_tag(&n.name)
            && (own_name(n).is_some()
                || n.children.iter().any(|c| {
                    matches!(c.name.as_str(), "DATA-IDS" | "DATA-ID" | "EVENT-REF")
                        || c.name.ends_with("PROFILE-CONFIGURATION-REF")
                }))
        {
            records.push(n);
        }
        stack.extend(n.children.iter().rev());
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
        let exact_length = find("DATA-LENGTH").and_then(|x| parse_num(&x));
        let data_length_bits = exact_length
            .or_else(|| find("MAX-DATA-LENGTH").and_then(|x| parse_num(&x)))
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
            data_length_exact: exact_length.is_some(),
        };
        for t in targets {
            out.insert(t, p.clone());
        }
    }
    out
}

/// The payload end of `s` when every vector and string is empty; `None`
/// for an element of a vector (an empty vector has none).
fn min_end(s: &Signal) -> Option<usize> {
    let mut at = 0usize;
    for step in &s.steps {
        match step {
            Step::Fixed { bytes } => at += bytes,
            Step::Skip { len_size, .. } => at += usize::from(*len_size),
            Step::Element { .. } => return None,
        }
    }
    Some(at + s.byte_offset + s.byte_len)
}

/// Inserts the E2E header at `header_offset`, shifting data signals behind
/// it. A signal placed per message (SP-035) shifts when its walk starts at
/// or behind the header.
fn apply_e2e(signals: &mut Vec<Signal>, e2e: &E2eProtection) {
    let mut first_shifted = None;
    for (i, s) in signals.iter_mut().enumerate() {
        let lead = s
            .steps
            .iter()
            .map_while(|st| match st {
                Step::Fixed { bytes } => Some(*bytes),
                _ => None,
            })
            .sum::<usize>();
        let start = if s.steps.is_empty() {
            s.byte_offset
        } else {
            lead
        };
        if start < e2e.header_offset {
            continue;
        }
        first_shifted.get_or_insert(i);
        if s.steps.is_empty() {
            s.byte_offset += e2e.header_len;
        } else if let Some(Step::Fixed { bytes }) = s.steps.first_mut() {
            *bytes += e2e.header_len;
        } else {
            s.steps.insert(
                0,
                Step::Fixed {
                    bytes: e2e.header_len,
                },
            );
        }
    }
    let header: Vec<Signal> = e2e
        .profile
        .header()
        .iter()
        .map(|(name, at, base, order)| Signal {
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
            bits: None,
            steps: Vec::new(),
            mux: None,
        })
        .collect();
    let at = first_shifted.unwrap_or(signals.len());
    signals.splice(at..at, header);
}

pub fn from_arxml_bytes(bytes: &[u8]) -> Result<(Catalog, Vec<Diagnostic>), ImportError> {
    check_size(bytes.len(), "ARXML")?;
    from_arxml(&decode_xml_text(bytes)?)
}

/// SP-038: several ARXML files of one delivery as one description, so a
/// reference in one file finds its target in another. Errors name the file.
pub fn from_arxml_files(
    files: &[(&str, &[u8])],
) -> Result<(Catalog, Vec<Diagnostic>), ImportError> {
    let total: usize = files.iter().map(|(_, b)| b.len()).sum();
    if total > MAX_ARXML_TOTAL_BYTES {
        return Err(ImportError::new(format!(
            "these files are {} MiB together; the limit is {} MiB",
            total >> 20,
            MAX_ARXML_TOTAL_BYTES >> 20
        )));
    }
    let mut root: Option<Node> = None;
    for (name, bytes) in files {
        let tree = check_size(bytes.len(), name)
            .and_then(|()| decode_xml_text(bytes))
            .and_then(|xml| parse_tree(&xml))
            .map_err(|e| ImportError::new(format!("{name}: {}", e.message)))?;
        match root.as_mut() {
            Some(first) => first.children.extend(tree.children),
            None => root = Some(tree),
        }
    }
    from_tree(&root.ok_or_else(|| ImportError::new("no ARXML file given"))?)
}

fn check_size(len: usize, what: &str) -> Result<(), ImportError> {
    if len > MAX_ARXML_BYTES {
        return Err(ImportError::new(format!(
            "{what} is {} MiB; the limit for one file is {} MiB",
            len.div_ceil(1 << 20),
            MAX_ARXML_BYTES >> 20
        )));
    }
    Ok(())
}

/// XML bytes to text: UTF-16 LE/BE by byte-order mark, else UTF-8 (BOM skipped).
pub fn decode_xml_text(bytes: &[u8]) -> Result<String, ImportError> {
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
    Ok(s)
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
    check_size(xml.len(), "ARXML")?;
    from_tree(&parse_tree(xml)?)
}

fn from_tree(root: &Node) -> Result<(Catalog, Vec<Diagnostic>), ImportError> {
    let idx = Index::new(root);
    let mut ds = Vec::new();
    let mut markers = Vec::new();
    for marker in [
        "SERVICE-INSTANCE-COLLECTION-SET",
        "SOCKET-ADDRESS",
        "PDU-TRIGGERING",
        "I-SIGNAL-I-PDU",
    ] {
        let mut v = Vec::new();
        all(root, marker, &mut v);
        if let Some(n) = v.first() {
            diag(
                &mut markers,
                Severity::Error,
                n,
                format!(
                    "classic-platform System Description marker {marker} without a SOME/IP PDU route (HEADER-ID)"
                ),
            );
        }
    }
    let mut bases: HashMap<String, Option<Prim>> = HashMap::new();
    let mut compus: HashMap<String, Compu> = HashMap::new();
    let mut nodes = Vec::new();
    all(root, "COMPU-METHOD", &mut nodes);
    for n in nodes {
        let c = parse_compu(n, &idx, &mut ds);
        compus.insert(n.path.clone(), c);
    }
    // SP-036: services a classic System Description routes over SOME/IP. A
    // deployment of one of them is classic: its payloads are the PDUs.
    // SP-037: element-to-I-signal mappings of signal-based deployments.
    let signal_maps = signal_based::signal_maps(&root, &idx, &mut ds);
    let claimed = signal_maps.claimed();
    let classic = classic::import(&root, &idx, &compus, &claimed, &mut ds);
    if !classic.is_empty() {
        markers.clear();
    }
    // SP-027: application data types reach their implementation type through
    // the data type mapping sets.
    let mut maps: HashMap<String, String> = HashMap::new();
    nodes = Vec::new();
    all(root, "DATA-TYPE-MAP", &mut nodes);
    for n in nodes {
        if let (Some(a), Some(i)) = (
            text(n, "APPLICATION-DATA-TYPE-REF"),
            text(n, "IMPLEMENTATION-DATA-TYPE-REF"),
        ) {
            if let Some(a) = idx.resolve(&a, "application data type", n, &mut ds) {
                maps.insert(a.path.clone(), i);
            }
        }
    }
    let mut interfaces: HashMap<String, Vec<Proto>> = HashMap::new();
    nodes = Vec::new();
    all(root, "SERVICE-INTERFACE", &mut nodes);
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
    // The adaptive schema names them AP-SOMEIP-TRANSFORMATION-PROPS, the
    // classic one SOMEIP-TRANSFORMATION-PROPS.
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        stack.extend(n.children.iter());
        if n.name.ends_with("SOMEIP-TRANSFORMATION-PROPS") {
            sers.insert(n.path.clone(), serialization(n));
        }
    }
    let mut ser_of: HashMap<String, Serialization> = HashMap::new();
    let mut stack = vec![root];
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
        let Some(props) = idx.resolve(&pr, "transformation props", n, &mut ds) else {
            continue;
        };
        let Some(ser) = sers.get(&props.path).copied() else {
            diag(
                &mut ds,
                Severity::Warn,
                props,
                format!(
                    "{} is not a SOME/IP transformation props element; big endian assumed",
                    props.name
                ),
            );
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
    all(root, "PROVIDED-SOMEIP-SERVICE-INSTANCE", &mut nodes);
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
    // A consumer-side extract only requires the service: take that instance
    // id unless a provided instance names one (ANY / 0xFFFF is no id).
    nodes = Vec::new();
    all(root, "REQUIRED-SOMEIP-SERVICE-INSTANCE", &mut nodes);
    for n in nodes {
        if let (Some(r), Some(id)) = (
            text(n, "SERVICE-INTERFACE-DEPLOYMENT-REF"),
            text(n, "REQUIRED-SERVICE-INSTANCE-ID")
                .and_then(|x| parse_num(&x))
                .filter(|x| *x < u16::MAX as u64),
        ) {
            if let Some(d) = idx.resolve(&r, "deployment", n, &mut ds) {
                instances.entry(d.path.clone()).or_insert(id as u16);
            }
        }
    }
    let mut services = Vec::new();
    let mut signal_based_used = false;
    nodes = Vec::new();
    all(root, "SOMEIP-SERVICE-INTERFACE-DEPLOYMENT", &mut nodes);
    for n in nodes {
        if text(n, "SERVICE-INTERFACE-ID")
            .and_then(|x| parse_num(&x))
            .is_some_and(|id| classic.iter().any(|c| u64::from(c.service_id) == id))
        {
            continue;
        }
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
            let kind = if p.field {
                EventKind::FieldNotifier
            } else {
                EventKind::Event
            };
            // SP-037: a signal-based deployment carries a PDU, not the
            // SOME/IP serialization of the data type.
            if text(idn, "SERIALIZER")
                .is_some_and(|x| x.trim().eq_ignore_ascii_case("SIGNAL-BASED"))
            {
                signal_based_used = true;
                let built = signal_based::layout(
                    &signal_maps,
                    &n.path,
                    &p.path,
                    &p.name,
                    idn,
                    &idx,
                    &compus,
                    &mut ds,
                );
                let built = match built {
                    Ok(b) => b,
                    Err(why) => {
                        diag(&mut ds, Severity::Warn, idn, why);
                        signal_based::Built {
                            signals: Vec::new(),
                            length: 0,
                            complete: false,
                            pdu: String::new(),
                            order: ByteOrder::Big,
                        }
                    }
                };
                if e2e
                    .get(&p.path)
                    .or_else(|| e2e.get(&d.path))
                    .or_else(|| e2e.get(&idn.path))
                    .is_some()
                {
                    diag(
                        &mut ds,
                        Severity::Warn,
                        idn,
                        format!(
                            "{}: E2E protection of a signal-based event is not applied; its header fields are read as the PDU's own signals",
                            p.name
                        ),
                    );
                }
                events.push(Event {
                    event_id: eid as u16 | 0x8000,
                    name: p.name.clone(),
                    signals: built.signals,
                    kind,
                    byte_order: built.order,
                    payload_length: built.length,
                    layout_complete: built.complete,
                    e2e: None,
                    pdu: (!built.pdu.is_empty()).then_some(built.pdu),
                });
                continue;
            }
            // SP-022: props mapped onto the event win; props mapped onto the
            // whole service (its interface or its deployment) override the
            // big-endian default for every event of it.
            let ser = ser_of
                .get(&p.path)
                .or_else(|| ser_of.get(&d.path))
                .copied()
                .or_else(|| {
                    first_text(d, "TRANSFORMATION-PROPS-REF")
                        .and_then(|r| idx.abs.get(&r).and_then(|x| sers.get(&x.path)).copied())
                })
                .or_else(|| {
                    ser_of
                        .get(&inode.path)
                        .or_else(|| ser_of.get(&n.path))
                        .copied()
                })
                .unwrap_or_default();
            let mut layout = Layout {
                idx: &idx,
                compus: &compus,
                maps: &maps,
                bases: &mut bases,
                ds: &mut ds,
                ser,
                root_name: p.name.clone(),
                steps: Vec::new(),
                at: 0,
                bits: 0,
                signals: Vec::new(),
            };
            let complete = match layout.type_ref(&p.ty, d) {
                Some(t) => layout.lay_ref(t, "", None, 0),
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
            // SP-035: with every vector and string empty.
            let payload_length = signals.iter().filter_map(min_end).max().unwrap_or(0);
            let fixed = signals
                .iter()
                .all(|s| s.steps.is_empty() && s.base != BaseType::String);
            if let Some((bits, exact)) = protection
                .as_ref()
                .and_then(|e| Some((e.data_length_bits? as usize, e.data_length_exact)))
            {
                // Extracts count the protected data with or without the 8
                // SOME/IP header bytes the transformer shifts in front of it.
                let spans = [payload_length * 8, (payload_length + 8) * 8];
                if complete && fixed && exact && !spans.contains(&bits) {
                    diag(
                        &mut ds,
                        Severity::Warn,
                        d,
                        format!(
                            "{}: E2E DATA-LENGTH is {bits} bits but the signals span {} bits",
                            p.name, spans[0]
                        ),
                    );
                } else if complete && fixed && !exact && bits < spans[0] {
                    diag(
                        &mut ds,
                        Severity::Warn,
                        d,
                        format!(
                            "{}: the signals span {} bits, more than the E2E MAX-DATA-LENGTH of {bits} bits",
                            p.name, spans[0]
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
                kind,
                byte_order: ser.order,
                payload_length,
                layout_complete: complete,
                e2e: protection,
                pdu: None,
            })
        }
        let mut mdeps = Vec::new();
        all(n, "SOMEIP-METHOD-DEPLOYMENT", &mut mdeps);
        for d in mdeps {
            if let (Some(mid), Some(name)) = (
                text(d, "METHOD-ID").and_then(|x| parse_num(&x)),
                // The interface operation's name; the deployment's own short
                // name is often decorated (`Calibrate_Method`).
                text(d, "METHOD-REF")
                    .map(|x| x.rsplit('/').next().unwrap_or(&x).to_string())
                    .or_else(|| own_name(d)),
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
            eventgroups: deployment_eventgroups(n, &idx, &mut ds),
        });
    }
    services.extend(classic);
    // SP-037: the PDUs and triggerings of a signal-based deployment are not
    // stray classic sections.
    if signal_based_used {
        markers.clear();
    }
    // The same type reached from several events reports once.
    let mut seen = std::collections::HashSet::new();
    ds.retain(|d| seen.insert((d.severity as u8, d.path.clone(), d.message.clone())));
    if services.is_empty() {
        markers.extend(ds);
        return Err(ImportError::with_diagnostics(no_services(root), markers));
    }
    // A full system extract may carry classic sections without SOME/IP PDU
    // routes next to the services; that is only fatal when no service was
    // found.
    for mut m in markers {
        m.severity = Severity::Info;
        ds.insert(0, m);
    }
    Ok((
        Catalog {
            services,
            databases: Vec::new(),
        },
        ds,
    ))
}

/// SP-039: why a description gives nothing, in words that name the next step.
fn no_services(root: &Node) -> &'static str {
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        if matches!(
            n.name.as_str(),
            "CAN-CLUSTER" | "CAN-FRAME" | "CAN-FRAME-TRIGGERING"
        ) {
            return "No Ethernet (SOME/IP) services: this file describes a CAN network. \
                    RadEAU reads CAN from a DBC file, so import the DBC instead.";
        }
        stack.extend(n.children.iter());
    }
    "No SOME/IP services found. RadEAU reads service deployments; if the delivery is \
     split into several ARXML files, select them all together."
}

/// Reads `b` as an unsigned integer in `order`.
fn read_uint(b: &[u8], order: ByteOrder) -> u64 {
    let fold = |a: u64, x: &u8| (a << 8) | u64::from(*x);
    match order {
        ByteOrder::Big => b.iter().fold(0, fold),
        ByteOrder::Little => b.iter().rev().fold(0, fold),
    }
}

/// Reads the length field at `at` and returns `(first byte after the field,
/// first byte after the counted bytes)`, both inside `end`.
fn length_field(
    payload: &[u8],
    at: usize,
    len_size: u8,
    order: ByteOrder,
    end: usize,
) -> Option<(usize, usize)> {
    let start = at.checked_add(usize::from(len_size))?;
    if start > end {
        return None;
    }
    let len = usize::try_from(read_uint(payload.get(at..start)?, order)).ok()?;
    let stop = start.checked_add(len)?;
    (stop <= end).then_some((start, stop))
}

/// SP-035: runs `steps` from `pos` with the limit `end`. `None` when a
/// length field points past its limit or an element is not in the message.
fn walk(steps: &[Step], payload: &[u8], pos: &mut usize, end: &mut usize) -> Option<()> {
    for step in steps {
        match step {
            Step::Fixed { bytes } => {
                *pos = pos.checked_add(*bytes)?;
                if *pos > *end {
                    return None;
                }
            }
            Step::Skip { len_size, order } => {
                *pos = length_field(payload, *pos, *len_size, *order, *end)?.1;
            }
            Step::Element {
                len_size,
                order,
                index,
                stride,
                walk: each,
            } => {
                let (start, stop) = length_field(payload, *pos, *len_size, *order, *end)?;
                *end = stop;
                *pos = start;
                match stride {
                    Some(stride) => {
                        let at = start.checked_add(stride.checked_mul(*index as usize)?)?;
                        let item_end = at.checked_add(*stride)?;
                        if item_end > stop {
                            return None;
                        }
                        *pos = at;
                        *end = item_end;
                    }
                    None => {
                        for _ in 0..*index {
                            let before = *pos;
                            walk(each, payload, pos, end)?;
                            // An element that takes no bytes (only from a
                            // hand-written catalog) would loop `index` times
                            // in place: up to 2^32 per signal per frame.
                            if *pos <= before {
                                return None;
                            }
                        }
                        if *pos >= *end {
                            return None;
                        }
                    }
                }
            }
        }
    }
    Some(())
}

/// The bytes of `s` in this payload: its value bytes, or for a string the
/// counted bytes behind its length field. `None` when the message does not
/// carry the whole field (missing, never partial: SP-005, SP-035).
fn field<'p>(s: &Signal, payload: &'p [u8]) -> Option<&'p [u8]> {
    if let Some(mux) = &s.mux {
        // CN-023: a signal that is not selected is missing in this message.
        let selector = &mux.selector;
        let value = raw_bits(selector, field(selector, payload)?)?;
        if !mux.ranges.iter().any(|(a, b)| (*a..=*b).contains(&value)) {
            return None;
        }
    }
    let (mut pos, mut end) = (0usize, payload.len());
    walk(&s.steps, payload, &mut pos, &mut end)?;
    let at = pos.checked_add(s.byte_offset)?;
    if s.base == BaseType::String {
        if !matches!(s.byte_len, 1 | 2 | 4) {
            return None;
        }
        let (start, stop) = length_field(payload, at, s.byte_len as u8, s.byte_order, end)?;
        return payload.get(start..stop);
    }
    let stop = at.checked_add(s.byte_len)?;
    if stop > end {
        return None;
    }
    let bytes = payload.get(at..stop)?;
    match s.bits {
        Some(b)
            if b.bit_len == 0
                || usize::from(b.bit_offset) + usize::from(b.bit_len) > s.byte_len * 8
                || s.byte_len > 16 =>
        {
            None
        }
        Some(_) => Some(bytes),
        None if s.byte_len != s.base.byte_len() => None,
        None => Some(bytes),
    }
}

/// The raw bits of a numeric signal, a bit slice sign-extended to 64 bits
/// when its base type is signed (SP-022).
fn raw_bits(s: &Signal, bytes: &[u8]) -> Option<u64> {
    let Some(b) = s.bits else {
        return Some(read_uint(bytes, s.byte_order));
    };
    match s.base {
        BaseType::F32 if b.bit_len != 32 => return None,
        BaseType::F64 if b.bit_len != 64 => return None,
        BaseType::String => return None,
        _ => {}
    }
    // CN-023: a 64-bit signal that starts inside a byte spans nine bytes.
    let u = match s.byte_order {
        ByteOrder::Big => bytes.iter().fold(0u128, |v, &x| v << 8 | u128::from(x)),
        ByteOrder::Little => bytes
            .iter()
            .rev()
            .fold(0u128, |v, &x| v << 8 | u128::from(x)),
    };
    let lsb = match s.byte_order {
        ByteOrder::Big => bytes.len() * 8 - usize::from(b.bit_offset) - usize::from(b.bit_len),
        ByteOrder::Little => usize::from(b.bit_offset),
    };
    let width = u32::from(b.bit_len);
    let v = (u >> lsb) as u64 & (u64::MAX >> (64 - width.min(64)));
    let signed = matches!(
        s.base,
        BaseType::I8 | BaseType::S16 | BaseType::I32 | BaseType::I64
    );
    Some(if signed && width < 64 && v >> (width - 1) & 1 == 1 {
        v | (u64::MAX << width)
    } else {
        v
    })
}

/// SP-035: the text of a SOME/IP string: a UTF-8 or UTF-16 byte-order mark
/// picks the encoding (UTF-8 without one), and the NUL terminator ends it.
fn string_text(b: &[u8]) -> String {
    let text = if let Some(rest) = b.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        String::from_utf8_lossy(rest).into_owned()
    } else if b.starts_with(&[0xFE, 0xFF]) || b.starts_with(&[0xFF, 0xFE]) {
        let big = b[0] == 0xFE;
        let words: Vec<u16> = b[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|x| {
                if big {
                    u16::from_be_bytes(*x)
                } else {
                    u16::from_le_bytes(*x)
                }
            })
            .collect();
        String::from_utf16_lossy(&words)
    } else {
        String::from_utf8_lossy(b).into_owned()
    };
    match text.find('\0') {
        Some(i) => text[..i].to_string(),
        None => text,
    }
}

// SP-021/SP-005/SP-031/SP-022/SP-035: catalog decode in each signal's byte
// order, bit slices included, at the offset each message gives; fields a
// message does not wholly carry are skipped.
pub fn decode(signals: &[Signal], payload: &[u8]) -> Vec<DecodedSignal> {
    signals
        .iter()
        .filter_map(|s| {
            let b = field(s, payload)?;
            let hex = b.iter().map(|x| format!("{x:02X}")).collect::<String>();
            if s.base == BaseType::String {
                let text = string_text(b);
                return Some(DecodedSignal {
                    name: s.name.clone(),
                    raw_hex: hex,
                    raw_dec: text.clone(),
                    scaled: b.len() as f64,
                    unit: s.unit.clone(),
                    label: Some(text),
                });
            }
            let u = raw_bits(s, b)?;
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
                BaseType::String => return None,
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
/// order (SP-031), bit slices (SP-022) and per-message offsets (SP-035).
/// `None` when the payload does not carry the whole field (missing on
/// truncation, SP-005) and for strings, which have no numeric value.
pub fn decode_scaled(s: &Signal, payload: &[u8]) -> Option<f64> {
    if s.base == BaseType::String {
        return None;
    }
    let u = raw_bits(s, field(s, payload)?)?;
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
        BaseType::String => return None,
    };
    Some(raw * s.factor + s.offset)
}

/// The inverse of [`decode_scaled`] for a bit slice (every DBC signal is one):
/// writes `physical` into `payload`, rounded and clamped to the slice, and
/// leaves the other bits. `false` when the signal is not a bit slice, is not
/// selected by its multiplexer or does not fit the payload.
pub fn encode_scaled(s: &Signal, physical: f64, payload: &mut [u8]) -> bool {
    let Some(b) = s.bits else { return false };
    if s.factor == 0.0 || b.bit_len == 0 || b.bit_len > 64 || field(s, payload).is_none() {
        return false;
    }
    let width = u32::from(b.bit_len);
    let mask = u64::MAX >> (64 - width);
    let raw = (physical - s.offset) / s.factor;
    let raw = match s.base {
        BaseType::F32 => u64::from((raw as f32).to_bits()),
        BaseType::F64 => raw.to_bits(),
        BaseType::I8 | BaseType::S16 | BaseType::I32 | BaseType::I64 => {
            let max = (mask >> 1) as i64;
            (raw.round() as i64).clamp(-max - 1, max) as u64
        }
        BaseType::String => return false,
        _ => (raw.round() as u64).min(mask),
    } & mask;
    let start = s.byte_offset;
    let Some(bytes) = payload.get_mut(start..start + s.byte_len) else {
        return false;
    };
    let n = bytes.len();
    let lsb = match s.byte_order {
        ByteOrder::Big => n * 8 - usize::from(b.bit_offset) - usize::from(b.bit_len),
        ByteOrder::Little => usize::from(b.bit_offset),
    };
    for bit in 0..b.bit_len {
        let at = lsb + usize::from(bit);
        let index = match s.byte_order {
            ByteOrder::Big => n - 1 - at / 8,
            ByteOrder::Little => at / 8,
        };
        if raw >> bit & 1 == 1 {
            bytes[index] |= 1 << (at % 8);
        } else {
            bytes[index] &= !(1 << (at % 8));
        }
    }
    true
}

/// Signal sources are `(service, event)` pairs. SOME/IP ones are 16-bit; a
/// CAN database's group is `CAN_SOURCE_BASE + database id`, and its events
/// are the messages' identifiers (bit 31 for 29-bit).
pub const CAN_SOURCE_BASE: u32 = 0x1_0000;

/// The signals of one SOME/IP event or one CAN message.
#[derive(Debug, Clone, Copy)]
pub struct SignalGroup<'a> {
    pub service: u32,
    pub event: u32,
    pub service_name: &'a str,
    pub event_name: &'a str,
    pub signals: &'a [Signal],
}

impl Catalog {
    /// CN-030: every group of signals a plot can name, ARXML first.
    pub fn signal_groups(&self) -> impl Iterator<Item = SignalGroup<'_>> {
        let events = self.services.iter().flat_map(|s| {
            s.events.iter().map(move |e| SignalGroup {
                service: u32::from(s.service_id),
                event: u32::from(e.event_id),
                service_name: &s.name,
                event_name: &e.name,
                signals: &e.signals,
            })
        });
        let messages = self.databases.iter().flat_map(|db| {
            db.messages.iter().map(move |m| SignalGroup {
                service: CAN_SOURCE_BASE + u32::from(db.id),
                event: m.frame,
                service_name: &db.name,
                event_name: &m.name,
                signals: &m.signals,
            })
        });
        events.chain(messages)
    }

    /// CN-024: the message `frame` (bit 31 = 29-bit) on CAN channel
    /// `channel`, and the database that decodes it: the first that applies.
    pub fn message(&self, channel: u8, frame: u32) -> Option<(&FrameDb, &BusMessage)> {
        self.databases
            .iter()
            .filter(|db| db.channels.as_ref().is_none_or(|c| c.contains(&channel)))
            .find_map(|db| {
                db.messages
                    .iter()
                    .find(|m| m.frame == frame)
                    .map(|m| (db, m))
            })
    }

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

    // SC-010: the example catalog names eventgroup 1 of each sensor service
    // with every event of it, as ecu-netsim serves it.
    #[test]
    fn example_catalog_lists_eventgroups_with_their_events_sc_010() {
        let (c, ds) = from_arxml(XML).unwrap();
        assert!(ds.iter().all(|d| d.severity != Severity::Error), "{ds:?}");
        let lidar = c.services.iter().find(|s| s.service_id == 0x1103).unwrap();
        assert_eq!(
            lidar.eventgroups,
            [Eventgroup {
                eventgroup_id: 1,
                name: "AllEvents".into(),
                event_ids: vec![0x8001, 0x8002]
            }]
        );
        assert!(c
            .services
            .iter()
            .filter(|s| !s.events.is_empty())
            .all(|s| s.eventgroups.len() == 1));
    }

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
LidarClusters#1103@1|ClusterList#8001[ClusterCount@0:U8:1:0:,PointCount@1:U32:1:0:,MeanIntensity@5:U8:1:0:%];PointCloud#8002[ScanCounter@0:U16:1:0:,PointCount@2:U32:1:0:,MaxRange@6:U16:0.01:0:m]|\n\
VehicleDynamics#1104@1|DynamicsState#8001[VehicleSpeed@0:U16:0.01:0:m/s,YawRate@2:S16:0.001:0:rad/s,AccelX@4:S16:0.001:0:m/s^2]|\n\
FusedObjects#1201@1|FusedTrackList#8001[TrackCount@0:U8:1:0:,QualityMean@1:U8:1:0:%,LeadRange@2:U16:0.01:0:m,LeadSpeed@4:S16:0.01:0:m/s];FusionStats#8002[InputLatencyCam@0:U16:0.1:0:ms,MatchedTracks@2:U16:1:0:,UnmatchedTracks@4:U16:1:0:]|SetFusionMode#0001\n\
MapHorizon#1202@1|HorizonSegment#8001[SegmentId@0:U16:1:0:,SpeedLimit@2:U8:1:0:km/h,Curvature@3:S16:0.0001:0:1/m,Gradient@5:S16:0.01:0:%];HorizonGeometry#8002[ShapePoints@0:U16:1:0:,HorizonLength@2:U16:0.1:0:m]|"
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
        assert_eq!(catalog.services.len(), 6);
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
            bits: None,
            steps: Vec::new(),
            mux: None,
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
            bits: None,
            steps: Vec::new(),
            mux: None,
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
                bits: None,
                steps: Vec::new(),
                mux: None,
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

    /// `name@offset:Base[:le]`; a signal placed per message (SP-035) shows
    /// its walk in brackets: `n` fixed bytes, `s` a skipped length-prefixed
    /// member, `eI/S` element I of stride S (`eI/w` walked); a bit slice
    /// (SP-022) adds `.bit+width`.
    pub(crate) fn layout(event: &Event) -> String {
        event
            .signals
            .iter()
            .map(|s| {
                let walk = if s.steps.is_empty() {
                    String::new()
                } else {
                    let steps: Vec<String> = s
                        .steps
                        .iter()
                        .map(|st| match st {
                            Step::Fixed { bytes } => bytes.to_string(),
                            Step::Skip { .. } => "s".into(),
                            Step::Element { index, stride, .. } => match stride {
                                Some(st) => format!("e{index}/{st}"),
                                None => format!("e{index}/w"),
                            },
                        })
                        .collect();
                    format!("[{}]", steps.join(" "))
                };
                let bits = s
                    .bits
                    .map(|b| format!(".{}+{}", b.bit_offset, b.bit_len))
                    .unwrap_or_default();
                format!(
                    "{}@{walk}{}{bits}:{:?}{}",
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
        // SP-035: the trailing `Log` vector (no declared maximum) is laid
        // out per message, 64 elements of it.
        assert!(
            layout(diag_event).starts_with(
                "Voltage@0:U16:le,Temps[0]@2:I8:le,Temps[1]@3:I8:le,\
                 Log._ArrayLength@4:U32:le,Log[0]@[4 e0/1]0:U8:le,Log[1]@[4 e1/1]0:U8:le,"
            ),
            "{}",
            layout(diag_event)
        );
        assert_eq!(diag_event.signals.len(), 4 + 64);
        // EVENT-ID 2 in the extract: the notification bit is added.
        assert_eq!(diag_event.event_id, 0x8002);
        assert_eq!(diag_event.byte_order, ByteOrder::Little);
        assert_eq!(
            (diag_event.payload_length, diag_event.layout_complete),
            (8, true)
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
                data_length_exact: true,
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
            bits: None,
            steps: Vec::new(),
            mux: None,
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
            data_length_exact: false,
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
    fn fixed_width_cpp_types_without_base_type_import_sp_032() {
        // SP-032: the same extract with no SW-BASE-TYPE, its standard types
        // declared without a base type or only referenced, imports with no
        // errors and every signal at the same offset, size and sign.
        const FW: &str = include_str!("../../../fixtures/arxml/adaptive-fixed-width.arxml");
        let (want, _) = from_arxml(XML).unwrap();
        let (got, d) = from_arxml(FW).unwrap();
        assert!(d.iter().all(|x| x.severity != Severity::Error), "{d:#?}");
        assert_eq!(got.services.len(), want.services.len());
        for (g, w) in got.services.iter().zip(&want.services) {
            assert_eq!(g.events.len(), w.events.len());
            for (ge, we) in g.events.iter().zip(&w.events) {
                assert_eq!(layout(ge), layout(we), "{}", we.name);
                assert_eq!(ge.payload_length, we.payload_length);
                assert_eq!(ge.layout_complete, we.layout_complete);
                assert_eq!(ge.signals, we.signals);
            }
        }
        assert!(
            got.services[0]
                .events
                .iter()
                .map(|e| e.signals.len())
                .sum::<usize>()
                > 10
        );
    }

    #[test]
    fn fixed_width_type_names_give_size_and_sign_sp_032() {
        use BaseType::*;
        for (n, b) in [
            ("uint8_t", U8),
            ("std::uint16_t", U16),
            ("uint32_t", U32),
            ("uint64_t", U64),
            ("int8_t", I8),
            ("int16_t", S16),
            ("std::int32_t", I32),
            ("int64_t", I64),
            ("bool", Bool),
            ("float", F32),
            ("double", F64),
        ] {
            assert_eq!(fixed_width_type(n), Some(b), "{n}");
        }
        for n in ["uint8", "UInt8", "uint24_t", "Count_t", ""] {
            assert_eq!(fixed_width_type(n), None, "{n}");
        }
        // An event typed directly as a referenced, undeclared std type.
        let xml = XML.replace(
            "/AUTOSAR/StdTypes/uint8_t</TYPE-REFERENCE-REF></TYPE-REFERENCE></STD-CPP-IMPLEMENTATION-DATA-TYPE>\n            <STD-CPP-IMPLEMENTATION-DATA-TYPE><SHORT-NAME>ObjectCount_t",
            "/Vendor/Std/uint32_t</TYPE-REFERENCE-REF></TYPE-REFERENCE></STD-CPP-IMPLEMENTATION-DATA-TYPE>\n            <STD-CPP-IMPLEMENTATION-DATA-TYPE><SHORT-NAME>ObjectCount_t",
        );
        assert_ne!(xml, XML);
        let (_, d) = from_arxml(&xml).unwrap();
        assert!(d.iter().all(|x| x.severity != Severity::Error), "{d:#?}");
    }

    #[test]
    fn struct_length_fields_take_bytes_before_each_structure() {
        // SP-029
        let xml = XML.replace(
            "<SIZE-OF-STRUCT-LENGTH-FIELD>0</SIZE-OF-STRUCT-LENGTH-FIELD>",
            "<SIZE-OF-STRUCT-LENGTH-FIELD>2</SIZE-OF-STRUCT-LENGTH-FIELD>",
        );
        let (c, _) = from_arxml(&xml).unwrap();
        assert!(layout(&c.services[0].events[1]).starts_with(
            "_StructLength@0:U16:le,Voltage@2:U16:le,Temps[0]@4:I8:le,Temps[1]@5:I8:le,\
             Log._ArrayLength@6:U32:le,Log[0]@[6 e0/1]0:U8:le,"
        ));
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

    // A second, larger synthetic extract in the shape of a tool export; see
    // the comment at the top of the fixture.
    const CHASSIS: &str = include_str!("../../../fixtures/arxml/adaptive-chassis-extract.arxml");

    fn event(c: &Catalog, service: u16, event: u16) -> &Event {
        c.services
            .iter()
            .find(|s| s.service_id == service)
            .and_then(|s| s.events.iter().find(|e| e.event_id == event))
            .unwrap()
    }
    fn signal<'a>(e: &'a Event, name: &str) -> &'a Signal {
        e.signals.iter().find(|s| s.name == name).unwrap()
    }

    #[test]
    fn tool_shaped_extract_imports_without_errors_sp_027() {
        // SP-027, SP-029, SP-030: three services, nothing dropped, and only
        // the diagnostics the extract really calls for.
        let (c, d) = from_arxml(CHASSIS).unwrap();
        let got: Vec<_> = d
            .iter()
            .map(|x| format!("{:?} {}", x.severity, x.message))
            .collect();
        assert_eq!(
            got,
            [
                "Warn E2E profile PROFILE_11 is not supported (P04 to P07 are)",
                "Info Spectrum[128] occupies 128 bytes and is not expanded into signals",
                // SP-035: vectors are laid out per message now.
                "Info Detections: elements beyond 64 of the variable-size array are not expanded into signals",
            ],
            "{d:#?}"
        );
        let services: Vec<_> = c
            .services
            .iter()
            .map(|s| {
                (
                    s.service_id,
                    s.name.as_str(),
                    s.instance_id,
                    s.major_version,
                    s.minor_version,
                    s.events.len(),
                )
            })
            .collect();
        assert_eq!(
            services,
            [
                (0x4D01, "BrakeControl", 1, 2, 0, 2),
                (0x4D10, "RadarFront", 2, 1, 4, 4),
                // Only required on this machine: the required instance id.
                (0x4D20, "PowertrainStatus", 5, 1, 0, 2),
            ]
        );
        // Methods carry the interface operation's name, not the deployment's.
        let methods: Vec<_> = c.services[1]
            .methods
            .iter()
            .map(|m| (m.method_id, m.name.as_str()))
            .collect();
        assert_eq!(
            methods,
            [
                (16, "Mode.Get"),
                (17, "Mode.Set"),
                (18, "SensorName.Get"),
                (1, "TriggerCalibration")
            ]
        );
        let signals: usize = c
            .services
            .iter()
            .flat_map(|s| &s.events)
            .map(|e| e.signals.len())
            .sum();
        // SP-035: ActiveDtcs (length + 32 elements) and Detections (length
        // + 64 elements of 7 members) now have signals.
        assert_eq!(signals, 19 + 29 + 10 + 4 + 10 + 7 + (1 + 32) + (1 + 64 * 7));
    }

    #[test]
    fn application_data_types_lay_out_through_the_type_mapping_sp_027() {
        // SP-027, SP-028: the event is typed by an application record; sizes
        // come from the mapped C++ types, scaling and units from the
        // application primitives. E2E P07 sits in front (SP-030).
        let (c, _) = from_arxml(CHASSIS).unwrap();
        let e = event(&c, 0x4D01, 0x8001);
        assert!(e.layout_complete);
        assert_eq!(e.payload_length, 49);
        assert_eq!(
            layout(e),
            "E2E_CRC@0:U64,E2E_Length@8:U32,E2E_Counter@12:U32,E2E_DataID@16:U32,\
             Timestamp@20:U64,\
             Wheels[0].Position@28:U8,Wheels[0].Speed@29:U16,Wheels[0].Pressure@31:U16,\
             Wheels[1].Position@33:U8,Wheels[1].Speed@34:U16,Wheels[1].Pressure@36:U16,\
             Wheels[2].Position@38:U8,Wheels[2].Speed@39:U16,Wheels[2].Pressure@41:U16,\
             Wheels[3].Position@43:U8,Wheels[3].Speed@44:U16,Wheels[3].Pressure@46:U16,\
             Flags@48:U8"
        );
        let p = e.e2e.as_ref().unwrap();
        assert_eq!(
            (p.profile, p.data_id, p.header_offset, p.header_len),
            (E2eProfile::P07, 10_597_059, 0, 20)
        );
        // The unit is on the data type, not on the compu method.
        let speed = signal(e, "Wheels[2].Speed");
        assert_eq!(
            (speed.factor, speed.offset, speed.unit.as_str()),
            (0.01, 0.0, "km/h")
        );
        let pressure = signal(e, "Wheels[0].Pressure");
        assert_eq!(
            (pressure.factor, pressure.offset, pressure.unit.as_str()),
            (0.25, -5.0, "bar")
        );
        assert_eq!(signal(e, "Timestamp").unit, "ns");
        // The application type's table wins over the implementation type's
        // IDENTICAL compu method.
        assert_eq!(signal(e, "Wheels[3].Position").value_table[&3], "RearRight");
        assert_eq!(signal(e, "Flags").bitfield.len(), 4);
        assert_eq!(signal(e, "Flags").bitfield[3].mask, 0xC0);

        let mut payload = vec![0u8; 49];
        payload[39..41].copy_from_slice(&12_345u16.to_be_bytes());
        payload[31..33].copy_from_slice(&100u16.to_be_bytes());
        payload[43] = 3;
        let decoded = decode(&e.signals, &payload);
        let get = |n: &str| decoded.iter().find(|x| x.name == n).unwrap();
        assert!((get("Wheels[2].Speed").scaled - 123.45).abs() < 1e-9);
        assert!((get("Wheels[0].Pressure").scaled - 20.0).abs() < 1e-9);
        assert_eq!(
            get("Wheels[3].Position").label.as_deref(),
            Some("RearRight")
        );

        // SP-035: a variable-size application array (at most 32 elements)
        // is laid out per message behind its 4-byte length field.
        let dtcs = event(&c, 0x4D01, 0x8002);
        assert!(dtcs.layout_complete);
        assert_eq!(dtcs.signals.len(), 1 + 32);
        assert!(
            layout(dtcs).starts_with(
                "_ArrayLength@0:U32,ActiveDtcs[0]@[e0/4]0:U32,ActiveDtcs[1]@[e1/4]0:U32,"
            ),
            "{}",
            layout(dtcs)
        );
    }

    #[test]
    fn ap_transformation_props_set_byte_order_and_struct_length_sp_029() {
        // SP-029: the adaptive schema names the element
        // AP-SOMEIP-TRANSFORMATION-PROPS. Missing it left every event big
        // endian without a word.
        let (c, _) = from_arxml(CHASSIS).unwrap();
        let list = event(&c, 0x4D10, 0x8001);
        assert_eq!(list.byte_order, ByteOrder::Little);
        assert_eq!(list.payload_length, 71);
        assert!(layout(list).starts_with(
            "E2E_Length@0:U16,E2E_Counter@2:U16,E2E_DataID@4:U32,E2E_CRC@8:U32,\
             Header.SequenceCounter@12:U32:le,Header.MeasurementTime@16:U64:le,\
             Header.State@24:U8:le,NumObjects@25:U8:le,\
             Objects[0].Id@26:U16:le,Objects[0].DistX@28:F32:le,Objects[0].DistY@32:F32:le,\
             Objects[0].VelX@36:S16:le,Objects[0].Rcs@38:I8:le,Objects[0].Class@39:U8:le,\
             Objects[0].Exists@40:Bool:le,Objects[1].Id@41:U16:le,"
        ));
        assert_eq!(
            list.e2e.as_ref().map(|p| (p.profile, p.data_id)),
            Some((E2eProfile::P04, 0x0A0B_0C0D))
        );
        // The E2E header stays big endian in a little-endian event.
        assert_eq!(signal(list, "E2E_DataID").byte_order, ByteOrder::Big);
        let mut payload = vec![0u8; 71];
        payload[28..32].copy_from_slice(&42.5f32.to_le_bytes());
        payload[36..38].copy_from_slice(&(-250i16).to_le_bytes());
        payload[38] = (-7i8) as u8;
        payload[39] = 3;
        let decoded = decode(&list.signals, &payload);
        let get = |n: &str| decoded.iter().find(|x| x.name == n).unwrap();
        assert!((get("Objects[0].DistX").scaled - 42.5).abs() < 1e-6);
        assert!((get("Objects[0].VelX").scaled + 2.5).abs() < 1e-9);
        assert!((get("Objects[0].Rcs").scaled + 3.5).abs() < 1e-9);
        assert_eq!(
            get("Objects[0].Class").label.as_deref(),
            Some("kPedestrian")
        );

        // A 128-byte array keeps its bytes; the member behind it is in place.
        let cal = event(&c, 0x4D10, 0x8002);
        assert_eq!(
            layout(cal),
            "MountingYaw@0:F64:le,OffsetX@8:I32:le,UptimeNs@12:I64:le,\
             Serial[0]@20:U8:le,Serial[1]@21:U8:le,Serial[2]@22:U8:le,\
             Serial[3]@23:U8:le,Serial[4]@24:U8:le,Serial[5]@25:U8:le,\
             Checksum@154:U16:le"
        );

        // Big endian with a 16-bit length field in front of the structure,
        // classic-style implementation types, behind a P05 header.
        let torque = event(&c, 0x4D20, 0x8001);
        assert_eq!(
            layout(torque),
            "E2E_CRC@0:U16:le,E2E_Counter@2:U8,_StructLength@3:U16,\
             Actual@5:S16,Requested@7:S16,Gear@9:I8,\
             CylinderTemps[0]@10:U8,CylinderTemps[1]@11:U8,\
             CylinderTemps[2]@12:U8,CylinderTemps[3]@13:U8"
        );
        assert_eq!(signal(torque, "Gear").value_table[&-1], "Reverse");
        assert_eq!(signal(torque, "Actual").unit, "Nm");
    }

    #[test]
    fn event_protection_props_without_short_name_are_read_sp_030() {
        // SP-030: adaptive event protection props are not identifiable, so
        // most tools write no SHORT-NAME. Profiles 4, 5 and 7 here have none;
        // the profile 6 record on the field notifier has one.
        let (c, d) = from_arxml(CHASSIS).unwrap();
        let profile = |s, e| event(&c, s, e).e2e.as_ref().map(|p| (p.profile, p.data_id));
        assert_eq!(profile(0x4D01, 0x8001), Some((E2eProfile::P07, 10_597_059)));
        assert_eq!(
            profile(0x4D10, 0x8001),
            Some((E2eProfile::P04, 0x0A0B_0C0D))
        );
        assert_eq!(profile(0x4D10, 0x8010), Some((E2eProfile::P06, 0x1D2E)));
        assert_eq!(profile(0x4D20, 0x8001), Some((E2eProfile::P05, 17_493)));
        // An unsupported profile is named and the event still decodes.
        let legacy = event(&c, 0x4D20, 0x8002);
        assert!(legacy.e2e.is_none() && legacy.layout_complete);
        assert_eq!(legacy.signals[0].name, "_StructLength");
        assert!(d.iter().any(|x| x.message.contains("PROFILE_11")));
        // MAX-DATA-LENGTH is an upper bound and DATA-LENGTH matches: no
        // length complaint anywhere.
        assert!(
            !d.iter().any(|x| x.message.contains("DATA-LENGTH")),
            "{d:#?}"
        );
        let mode = event(&c, 0x4D10, 0x8010);
        assert_eq!(mode.kind, EventKind::FieldNotifier);
        assert_eq!(
            layout(mode),
            "E2E_CRC@0:U16,E2E_Length@2:U16,E2E_Counter@4:U8,Mode@5:U8:le"
        );
    }

    #[test]
    fn e2e_profile_names_parse_by_their_trailing_number_sp_030() {
        // SP-030
        for (name, profile) in [
            ("PROFILE_04", E2eProfile::P04),
            ("P05", E2eProfile::P05),
            ("E2E_PROFILE_06", E2eProfile::P06),
            ("Profile7", E2eProfile::P07),
        ] {
            assert_eq!(E2eProfile::parse(name), Ok(profile), "{name}");
        }
        for name in ["PROFILE_04M", "PROFILE_11", "PROFILE_22", "E2E", ""] {
            assert!(E2eProfile::parse(name).is_err(), "{name}");
        }
    }

    #[test]
    fn incomplete_application_types_are_diagnosed_sp_027() {
        // SP-027: an application primitive without a data type map is an
        // error that names it; a record that maps to an implementation
        // structure still gets its offsets from there.
        let broken = CHASSIS.replace(
            "<APPLICATION-DATA-TYPE-REF DEST=\"APPLICATION-PRIMITIVE-DATA-TYPE\">/Vehicle/DataTypes/Application/WheelSpeed</APPLICATION-DATA-TYPE-REF>",
            "<APPLICATION-DATA-TYPE-REF DEST=\"APPLICATION-PRIMITIVE-DATA-TYPE\">/Vehicle/DataTypes/Application/DtcNumber</APPLICATION-DATA-TYPE-REF>",
        );
        assert_ne!(broken, CHASSIS);
        let (c, d) = from_arxml(&broken).unwrap();
        let e = event(&c, 0x4D01, 0x8001);
        assert!(e.layout_complete);
        assert_eq!(e.payload_length, 49);
        assert_eq!(signal(e, "Wheels[1].Speed").byte_offset, 34);
        assert_eq!(signal(e, "Wheels[1].Speed").factor, 1.0);
        assert!(
            d.iter().any(|x| x.severity == Severity::Warn
                && x.message.contains("laid out from its implementation type")),
            "{d:#?}"
        );

        let unmapped = CHASSIS
            .replace("<DATA-TYPE-MAP>", "<DATA-TYPE-MAPX>")
            .replace("</DATA-TYPE-MAP>", "</DATA-TYPE-MAPX>");
        let (c, d) = from_arxml(&unmapped).unwrap();
        assert!(!event(&c, 0x4D01, 0x8001).layout_complete);
        assert!(
            d.iter().any(
                |x| x.severity == Severity::Error && x.message.contains("has no DATA-TYPE-MAP")
            ),
            "{d:#?}"
        );
    }
}

#[cfg(test)]
mod variable_size_tests {
    use super::adaptive_tests::layout;
    use super::*;

    // SP-035, SP-022: see the comment at the top of the fixture.
    const XML: &str = include_str!("../../../fixtures/arxml/adaptive-variable-size.arxml");

    fn event(c: &Catalog, service: u16, event: u16) -> &Event {
        c.event(service, event).unwrap()
    }
    fn hex(s: &str) -> Vec<u8> {
        let s: String = s.split_whitespace().collect();
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }
    /// `name -> decode_scaled` over every signal, checked against `decode`.
    fn values(e: &Event, payload: &[u8]) -> BTreeMap<String, Option<f64>> {
        let detail = decode(&e.signals, payload);
        e.signals
            .iter()
            .map(|s| {
                let v = decode_scaled(s, payload);
                let d = detail.iter().find(|d| d.name == s.name);
                if s.base != BaseType::String {
                    assert_eq!(v, d.map(|d| d.scaled), "{} detail/scaled", s.name);
                }
                (s.name.clone(), v)
            })
            .collect()
    }
    fn text(e: &Event, payload: &[u8], name: &str) -> Option<String> {
        decode(&e.signals, payload)
            .into_iter()
            .find(|d| d.name == name)
            .and_then(|d| d.label)
    }

    /// The Tracks message, hand-built: Seq 7; two tracks (Id 10 at
    /// (1.00, -2.00) m named "car", Id 11 at (3.00, 0.50) m named "ped",
    /// both with a UTF-8 BOM and a NUL); Status 5; Sensor "front"; an empty
    /// Spare vector; Tail 0xDEADBEEF. 2-byte array and 1-byte string length
    /// fields, big endian.
    const TRACKS: &str = "0007 001C \
        000A 0064 FF38 07 EFBBBF 636172 00 \
        000B 012C 0032 07 EFBBBF 706564 00 \
        05 09 EFBBBF 66726F6E74 00 0000 DEADBEEF";

    #[test]
    fn vector_of_structs_then_scalars_and_strings_sp_035() {
        // SP-035: a vector of structs (each with a nested struct and a
        // string), then a scalar, a string, an empty vector and a scalar.
        let (c, d) = from_arxml(XML).unwrap();
        let got: Vec<_> = d
            .iter()
            .map(|x| format!("{:?} {}", x.severity, x.message))
            .collect();
        assert_eq!(
            got,
            ["Info Spare: elements beyond 64 of the variable-size array are not expanded into signals"],
            "{d:#?}"
        );
        let e = event(&c, 0x5A01, 0x8001);
        assert!(e.layout_complete);
        // Every vector and string empty: 2 + 2 + 1 + 1 + 2 + 4.
        assert_eq!(e.payload_length, 12);
        let l = layout(e);
        assert!(
            l.starts_with(
                "Seq@0:U16,Tracks._ArrayLength@2:U16,\
                 Tracks[0].Id@[2 e0/w]0:U16,Tracks[0].Pos.X@[2 e0/w]2:S16,\
                 Tracks[0].Pos.Y@[2 e0/w]4:S16,Tracks[0].Name@[2 e0/w]6:String,\
                 Tracks[1].Id@[2 e1/w]0:U16,"
            ),
            "{l}"
        );
        assert!(
            l.contains(
                "Tracks[2].Name@[2 e2/w]6:String,Status@[2 s]0:U8,Sensor@[2 s]1:String,\
                 Spare._ArrayLength@[2 s 1 s]0:U16,Spare[0]@[2 s 1 s e0/4]0:U32,"
            ),
            "{l}"
        );
        assert!(l.ends_with(",Tail@[2 s 1 s s]0:U32"), "{l}");
        assert_eq!(e.signals.len(), 2 + 3 * 4 + 2 + 1 + 64 + 1);
        // Tracks elements hold a string, so each is passed by a walk.
        let walk = e.signals[2].steps.last().unwrap();
        assert_eq!(
            walk,
            &Step::Element {
                len_size: 2,
                order: ByteOrder::Big,
                index: 0,
                stride: None,
                walk: vec![
                    Step::Fixed { bytes: 6 },
                    Step::Skip {
                        len_size: 1,
                        order: ByteOrder::Big
                    }
                ],
            }
        );
        let x = e
            .signals
            .iter()
            .find(|s| s.name == "Tracks[1].Pos.X")
            .unwrap();
        assert_eq!((x.factor, x.unit.as_str()), (0.01, "m"));

        let p = hex(TRACKS);
        assert_eq!(p.len(), 49);
        let v = values(e, &p);
        let close = |n: &str, want: f64| {
            let got = v[n].unwrap_or_else(|| panic!("{n} missing"));
            assert!((got - want).abs() < 1e-9, "{n}: {got} != {want}");
        };
        close("Seq", 7.0);
        close("Tracks._ArrayLength", 28.0);
        close("Tracks[0].Id", 10.0);
        close("Tracks[0].Pos.X", 1.0);
        close("Tracks[0].Pos.Y", -2.0);
        close("Tracks[1].Id", 11.0);
        close("Tracks[1].Pos.X", 3.0);
        close("Tracks[1].Pos.Y", 0.5);
        close("Status", 5.0);
        close("Spare._ArrayLength", 0.0);
        close("Tail", 3_735_928_559.0);
        // The third track and every Spare element are not in this message.
        assert_eq!(v["Tracks[2].Id"], None);
        assert_eq!(v["Spare[0]"], None);
        assert_eq!(text(e, &p, "Tracks[0].Name").as_deref(), Some("car"));
        assert_eq!(text(e, &p, "Tracks[1].Name").as_deref(), Some("ped"));
        assert_eq!(text(e, &p, "Sensor").as_deref(), Some("front"));
        assert_eq!(text(e, &p, "Tracks[2].Name"), None);
        // Strings have no numeric value to plot.
        assert_eq!(v["Sensor"], None);

        // An empty Tracks vector: every later member shifts back 28 bytes.
        let empty = hex("0007 0000 05 09 EFBBBF 66726F6E74 00 0000 DEADBEEF");
        let v = values(e, &empty);
        assert_eq!(v["Tracks[0].Id"], None);
        assert_eq!(v["Status"], Some(5.0));
        assert_eq!(v["Tail"], Some(3_735_928_559.0));
        assert_eq!(text(e, &empty, "Sensor").as_deref(), Some("front"));
    }

    #[test]
    fn length_past_the_payload_makes_the_rest_missing_sp_035() {
        // SP-035: never partial. A Tracks length of 0xFF (past the end) or a
        // message cut inside the vector leaves Seq and the length itself,
        // and nothing after.
        let (c, _) = from_arxml(XML).unwrap();
        let e = event(&c, 0x5A01, 0x8001);
        let mut p = hex(TRACKS);
        p[3] = 0xFF;
        let v = values(e, &p);
        assert_eq!(v["Seq"], Some(7.0));
        assert_eq!(v["Tracks._ArrayLength"], Some(255.0));
        for n in [
            "Tracks[0].Id",
            "Tracks[1].Pos.X",
            "Status",
            "Spare._ArrayLength",
            "Tail",
        ] {
            assert_eq!(v[n], None, "{n}");
        }
        assert_eq!(text(e, &p, "Sensor"), None);
        let cut = &hex(TRACKS)[..20];
        let v = values(e, cut);
        assert_eq!(v["Seq"], Some(7.0));
        assert!(
            v.iter()
                .filter(|(n, _)| !matches!(n.as_str(), "Seq" | "Tracks._ArrayLength"))
                .all(|(_, x)| x.is_none()),
            "{v:?}"
        );
        // A string whose length runs past the payload is missing too.
        let mut p = hex(TRACKS);
        let at = p.len() - 4 - 2 - 10;
        assert_eq!(p[at], 0x09);
        p[at] = 0x40;
        assert_eq!(text(e, &p, "Sensor"), None);
        assert_eq!(values(e, &p)["Tail"], None);
        assert_eq!(values(e, &p)["Status"], Some(5.0));
    }

    #[test]
    fn dynamic_struct_is_passed_by_its_length_field_sp_035() {
        // SP-035, SP-029: 2-byte struct length fields; the inner struct holds
        // a string (4-byte length field by default) and two bytes a newer
        // version added. Uptime is read behind the inner struct's length.
        let (c, _) = from_arxml(XML).unwrap();
        let e = event(&c, 0x5A01, 0x8003);
        assert_eq!(
            layout(e),
            "_StructLength@0:U16,Build._StructLength@2:U16,Build.Version@4:String,\
             Build.Rev@[4 s]0:U8,Uptime@[2 s]0:U32"
        );
        assert_eq!(e.payload_length, 2 + 2 + 4 + 1);
        let p = hex("0011 000B 00000004 312E3200 03 AABB 00010000");
        let v = values(e, &p);
        assert_eq!(v["Build.Rev"], Some(3.0));
        assert_eq!(v["Uptime"], Some(65_536.0));
        assert_eq!(text(e, &p, "Build.Version").as_deref(), Some("1.2"));
    }

    #[test]
    fn msb0_bit_slices_pack_and_decode_sp_022() {
        // SP-022: 3 + 1 + 13 + 6 bits packed MSB0 from byte 0 (Level spans
        // three bytes), padded; a whole byte; a 5-bit slice. Big endian by
        // default. Mode 5, Active 1, Level 0x1ABC, Temp -3 (x0.5 degC),
        // Count 200, Spare 0b10110.
        let (c, _) = from_arxml(XML).unwrap();
        let e = event(&c, 0x5A01, 0x8002);
        assert_eq!(
            layout(e),
            "Mode@0.0+3:U8,Active@0.3+1:U8,Level@0.4+13:U16,Temp@2.1+6:I8,\
             Count@3:U8,Spare@4.0+5:U8"
        );
        assert_eq!(e.payload_length, 5);
        let level = e.signals.iter().find(|s| s.name == "Level").unwrap();
        assert_eq!(level.byte_len, 3);
        assert_eq!(level.bits.unwrap().bit_position, 7);
        let p = hex("BD 5E 7A C8 B0");
        let v = values(e, &p);
        assert_eq!(v["Mode"], Some(5.0));
        assert_eq!(v["Active"], Some(1.0));
        assert_eq!(v["Level"], Some(6844.0));
        assert_eq!(v["Temp"], Some(-1.5));
        assert_eq!(v["Count"], Some(200.0));
        assert_eq!(v["Spare"], Some(22.0));
        assert_eq!(text(e, &p, "Mode").as_deref(), Some("kTracking"));
        let d = decode(&e.signals, &p);
        assert_eq!(d.iter().find(|x| x.name == "Temp").unwrap().raw_dec, "-3");
        // Missing on truncation, never partial: Level needs three bytes.
        let v = values(e, &p[..2]);
        assert_eq!((v["Active"], v["Level"]), (Some(1.0), None));
    }

    #[test]
    fn per_service_byte_order_override_and_intel_slices_sp_022() {
        // SP-022: little endian mapped onto the Body service applies to
        // Pack; PackBE's own event mapping (big endian) wins over it.
        let (c, _) = from_arxml(XML).unwrap();
        let pack = event(&c, 0x5A02, 0x8001);
        assert_eq!(pack.byte_order, ByteOrder::Little);
        assert_eq!(
            layout(pack),
            "Speed@0:U16:le,Odo@2:U32:le,Gear@6.0+4:U8:le,Torque@6.4+10:S16:le,Tail@8:U8:le"
        );
        let v = values(pack, &hex("3412 A0860100 C639 7F"));
        assert_eq!(
            (v["Speed"], v["Odo"], v["Gear"], v["Torque"], v["Tail"]),
            (
                Some(4660.0),
                Some(100_000.0),
                Some(6.0),
                Some(-100.0),
                Some(127.0)
            )
        );
        let be = event(&c, 0x5A02, 0x8002);
        assert_eq!(be.byte_order, ByteOrder::Big);
        assert_eq!(
            layout(be),
            "Speed@0:U16,Odo@2:U32,Gear@6.0+4:U8,Torque@6.4+10:S16,Tail@8:U8"
        );
        let v = values(be, &hex("1234 000186A0 6E70 7F"));
        assert_eq!(
            (v["Speed"], v["Odo"], v["Gear"], v["Torque"], v["Tail"]),
            (
                Some(4660.0),
                Some(100_000.0),
                Some(6.0),
                Some(-100.0),
                Some(127.0)
            )
        );
        // The Tracker service has no service-level props: big endian.
        assert_eq!(event(&c, 0x5A01, 0x8002).byte_order, ByteOrder::Big);
    }

    #[test]
    fn e2e_header_shifts_members_placed_per_message_sp_035() {
        // SP-035, SP-030: an E2E header in front moves the walk's start, and
        // the header fields go before the first moved signal.
        let (c, _) = from_arxml(XML).unwrap();
        let mut signals = event(&c, 0x5A01, 0x8003).signals.clone();
        apply_e2e(
            &mut signals,
            &E2eProtection {
                profile: E2eProfile::P05,
                data_id: 1,
                offset_bits: 64,
                header_offset: 0,
                header_len: 3,
                data_length_bits: None,
                data_length_exact: false,
            },
        );
        let e = Event {
            signals,
            ..event(&c, 0x5A01, 0x8003).clone()
        };
        assert_eq!(
            layout(&e),
            "E2E_CRC@0:U16:le,E2E_Counter@2:U8,_StructLength@3:U16,\
             Build._StructLength@5:U16,Build.Version@7:String,\
             Build.Rev@[7 s]0:U8,Uptime@[5 s]0:U32"
        );
        let p = hex("AAAA 01 0011 000B 00000004 312E3200 03 AABB 00010000");
        let v = values(&e, &p);
        assert_eq!((v["Build.Rev"], v["Uptime"]), (Some(3.0), Some(65_536.0)));
    }

    #[test]
    fn decode_vector_corpus_sp_022() {
        // SP-022, SP-005, SP-021, SP-035: the shared corpus in fixtures/.
        let corpus: serde_json::Value =
            serde_json::from_str(include_str!("../../../fixtures/decode-vectors.json")).unwrap();
        let cases = corpus["cases"].as_array().unwrap();
        assert!(cases.len() >= 25);
        for case in cases {
            let name = case["name"].as_str().unwrap();
            let signal: Signal = serde_json::from_value(case["signal"].clone()).unwrap();
            let payload = hex(case["payload"].as_str().unwrap());
            let detail = decode(std::slice::from_ref(&signal), &payload);
            if let Some(want) = case.get("text") {
                assert_eq!(
                    detail.first().and_then(|d| d.label.clone()).as_deref(),
                    want.as_str(),
                    "{name}"
                );
                assert_eq!(decode_scaled(&signal, &payload), None, "{name}");
                continue;
            }
            let want = case["scaled"].as_f64();
            let got = decode_scaled(&signal, &payload);
            assert_eq!(
                got.map(f64::to_bits),
                want.map(f64::to_bits),
                "{name}: {got:?} != {want:?}"
            );
            assert_eq!(
                detail.first().map(|d| d.scaled.to_bits()),
                got.map(f64::to_bits),
                "{name}: decode and decode_scaled differ"
            );
        }
    }

    #[test]
    fn element_walk_that_takes_no_bytes_is_missing_sp_035() {
        // SP-035: a hand-written catalog whose element walk takes no bytes
        // and asks for element 2^32 - 1 is missing at once, not a 4-billion
        // pass loop per frame.
        let (c, _) = from_arxml(XML).unwrap();
        let mut s = event(&c, 0x5A01, 0x8001).signals[0].clone();
        s.steps = vec![Step::Element {
            len_size: 1,
            order: ByteOrder::Big,
            index: u32::MAX,
            stride: None,
            walk: vec![Step::Fixed { bytes: 0 }],
        }];
        let started = std::time::Instant::now();
        assert_eq!(decode_scaled(&s, &[8, 0, 1, 2, 3, 4, 5, 6, 7]), None);
        assert!(started.elapsed().as_secs() < 1);
    }

    #[test]
    fn signals_round_trip_through_json_sp_035() {
        // The catalog JSON (catalog_signals) carries the bit slice and the
        // per-message walk, and reads back to the same signal.
        let (c, _) = from_arxml(XML).unwrap();
        for e in c.services.iter().flat_map(|s| &s.events) {
            for s in &e.signals {
                let json = serde_json::to_value(s).unwrap();
                let back: Signal = serde_json::from_value(json).unwrap();
                assert_eq!(&back, s);
            }
        }
        let json = serde_json::to_value(&event(&c, 0x5A01, 0x8002).signals[2]).unwrap();
        assert_eq!(json["bits"]["bitOffset"], 4);
        assert_eq!(json["bits"]["bitLen"], 13);
        let json = serde_json::to_value(&event(&c, 0x5A01, 0x8001).signals[3]).unwrap();
        assert_eq!(json["steps"][0]["op"], "fixed");
        assert_eq!(json["steps"][1]["op"], "element");
        assert_eq!(json["steps"][1]["lenSize"], 2);
    }
}

#[cfg(test)]
mod delivery_tests {
    use super::*;

    const FIXTURE: &str = include_str!("../../../catalog/sensor-fusion.arxml");

    /// The fixture as two files: its top packages dealt out between them.
    fn split() -> (String, String) {
        let root = parse_tree(FIXTURE).expect("fixture");
        let count = root.children.iter().flat_map(|c| &c.children).count();
        assert!(count >= 2, "the fixture needs two top packages");
        let start = FIXTURE.find("<AR-PACKAGES>").expect("packages") + "<AR-PACKAGES>".len();
        let end = FIXTURE.rfind("</AR-PACKAGES>").expect("packages");
        let body = &FIXTURE[start..end];
        // The second top-level package starts after the first one closes.
        let mut depth = 0;
        let mut cut = 0;
        let mut at = 0;
        while let Some(i) = body[at..].find("AR-PACKAGE>") {
            let i = at + i;
            if body[..i].ends_with("</") {
                depth -= 1;
                if depth == 0 {
                    cut = i + "AR-PACKAGE>".len();
                    break;
                }
            } else if body[..i].ends_with('<') {
                depth += 1;
            }
            at = i + "AR-PACKAGE>".len();
        }
        let wrap = |part: &str| format!("{}{part}{}", &FIXTURE[..start], &FIXTURE[end..]);
        (wrap(&body[..cut]), wrap(&body[cut..]))
    }

    /// SP-038
    #[test]
    fn files_imported_together_resolve_across_each_other_sp_038() {
        let (whole, _) = from_arxml(FIXTURE).expect("whole");
        let (a, b) = split();
        let files = [("a.arxml", a.as_bytes()), ("b.arxml", b.as_bytes())];
        let (merged, _) = from_arxml_files(&files).expect("together");
        assert_eq!(merged, whole);
        let apart = [from_arxml(&a), from_arxml(&b)]
            .into_iter()
            .filter_map(Result::ok)
            .any(|(c, _)| c == whole);
        assert!(!apart, "neither half is the whole description");
    }

    /// SP-039
    #[test]
    fn a_can_description_is_refused_in_plain_words_sp_039() {
        let can = r#"<AUTOSAR><AR-PACKAGES><AR-PACKAGE><SHORT-NAME>P</SHORT-NAME>
            <ELEMENTS><CAN-CLUSTER><SHORT-NAME>Body</SHORT-NAME></CAN-CLUSTER></ELEMENTS>
            </AR-PACKAGE></AR-PACKAGES></AUTOSAR>"#;
        let e = from_arxml(can).expect_err("no services");
        assert!(
            e.message.contains("describes a CAN network"),
            "{}",
            e.message
        );
    }
}
