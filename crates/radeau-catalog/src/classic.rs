//! SP-036: classic-platform System Description ingest.
//!
//! A classic extract describes a SOME/IP event's payload as an I-signal I-PDU,
//! not as a data type. The link from the wire to that PDU is the SoAd PDU
//! route: a `SOCKET-CONNECTION-IPDU-IDENTIFIER` (R4.0-4.4, inside a
//! `SOCKET-CONNECTION-BUNDLE`) or a `SO-CON-I-PDU-IDENTIFIER` (R4.5+, in a
//! `SOCKET-CONNECTION-IPDU-IDENTIFIER-SET`) whose `HEADER-ID` is the SOME/IP
//! message id (`service << 16 | method or event`) and whose
//! `PDU-TRIGGERING-REF` names the `PDU-TRIGGERING` of the I-PDU. Each routed
//! I-signal I-PDU becomes one event (notification bit set) or one method of
//! the same [`Service`] model the adaptive path builds, its
//! `I-SIGNAL-TO-I-PDU-MAPPING`s the signals:
//!
//! - `START-POSITION` counts bits as `byte * 8 + bit`, bit 0 the LSB of a
//!   byte. It names the LSB of a little-endian signal
//!   (`MOST-SIGNIFICANT-BYTE-LAST`) and the MSB of a big-endian one
//!   (`MOST-SIGNIFICANT-BYTE-FIRST`, also used for `OPAQUE`), as the System
//!   Template does. A big-endian signal runs from its MSB on into the
//!   following bytes (Motorola forward). Whole aligned bytes are plain values,
//!   anything else a [`BitSlice`].
//! - The I-signal's `LENGTH` (bits) is the width; its base type
//!   (`NETWORK-REPRESENTATION-PROPS` / `BASE-TYPE-REF`) gives sign, float and
//!   boolean; the compu method and unit come from the network representation
//!   or, failing that, from the system signal's `PHYSICAL-PROPS`.
//! - Names, instance ids, versions, event groups and endpoints come from the
//!   R4.5+ `PROVIDED-SOMEIP-SERVICE-INSTANCE` -> `SOMEIP-SERVICE-INTERFACE-DEPLOYMENT`
//!   (or a required instance), else from the R4.0-4.4
//!   `PROVIDED-SERVICE-INSTANCE` / `CONSUMED-SERVICE-INSTANCE` of an
//!   `APPLICATION-ENDPOINT`. Event groups go into the service's
//!   `eventgroups` (SC-010); event groups and endpoints are also reported as
//!   one info diagnostic per service.
//!
//! Built on synthetic fixtures only: no real classic extract was available.

use super::{
    all, child, children, diag, first_text, int_of_bits, own_name, parse_num, text, BaseType,
    BitSlice, ByteOrder, Compu, Diagnostic, Event, EventKind, Index, Method, Node, Service,
    Severity, Signal,
};
use std::collections::{HashMap, HashSet};

/// One SoAd PDU route of a SOME/IP message.
struct Route<'a> {
    node: &'a Node,
    service: u16,
    id: u16,
    pdu: Option<&'a Node>,
    endpoint: Option<String>,
}

/// What the service instances and deployments say about one service.
struct Described<'a> {
    node: &'a Node,
    name: String,
    instance: Option<u16>,
    major: Option<u8>,
    minor: Option<u32>,
    deployment: Option<&'a Node>,
    groups: Vec<crate::Eventgroup>,
    endpoints: Vec<String>,
}

/// How the import diagnostic names an eventgroup (ids of its events when known).
fn group_text(g: &crate::Eventgroup) -> String {
    if g.event_ids.is_empty() {
        format!("event group {} {}", g.eventgroup_id, g.name)
    } else {
        let ids: Vec<String> = g.event_ids.iter().map(|e| format!("0x{e:04X}")).collect();
        format!(
            "event group {} {} [{}]",
            g.eventgroup_id,
            g.name,
            ids.join(", ")
        )
    }
}

fn last(r: &str) -> String {
    r.rsplit('/').next().unwrap_or(r).to_string()
}
fn num(n: &Node, tag: &str) -> Option<u64> {
    text(n, tag).and_then(|x| parse_num(&x))
}
fn push_unique(v: &mut Vec<String>, s: String) {
    if !v.contains(&s) {
        v.push(s)
    }
}

/// `10.42.0.40 UDP 30600` for an `APPLICATION-ENDPOINT` or the
/// `SOCKET-ADDRESS` holding one.
fn endpoint(n: &Node, idx: &Index<'_>, ds: &mut Vec<Diagnostic>) -> Option<String> {
    let ep = if n.name == "APPLICATION-ENDPOINT" {
        n
    } else {
        child(n, "APPLICATION-ENDPOINT")?
    };
    let ip = text(ep, "NETWORK-ENDPOINT-REF")
        .and_then(|r| idx.resolve(&r, "network endpoint", ep, ds))
        .and_then(|ne| first_text(ne, "IPV-4-ADDRESS").or_else(|| first_text(ne, "IPV-6-ADDRESS")))
        .unwrap_or_else(|| "?".into());
    let tp = child(ep, "TP-CONFIGURATION");
    let proto = if tp.and_then(|t| child(t, "TCP-TP")).is_some() {
        "TCP"
    } else {
        "UDP"
    };
    let port = tp
        .and_then(|t| first_text(t, "PORT-NUMBER"))
        .unwrap_or_else(|| "?".into());
    Some(format!("{ip} {proto} {port}"))
}

/// The largest PDU read, in bytes: the SOME/IP message size RadEAU
/// reassembles (SP-033). A larger `LENGTH` or a signal placed past it comes
/// from a broken or hostile file; it must not become a payload length that
/// rest-bus binding or a decoder sizes buffers or offsets by.
const MAX_PDU_BYTES: usize = 1 << 20;

/// A PDU's `LENGTH` in bytes, `None` when absent or beyond [`MAX_PDU_BYTES`]
/// (diagnosed).
fn pdu_length(pdu: &Node, pdu_name: &str, ds: &mut Vec<Diagnostic>) -> Option<usize> {
    let len = num(pdu, "LENGTH")?;
    match usize::try_from(len) {
        Ok(l) if l <= MAX_PDU_BYTES => Some(l),
        _ => {
            diag(
                ds,
                Severity::Error,
                pdu,
                format!("{pdu_name}: LENGTH {len} is over the {MAX_PDU_BYTES} bytes a message can carry; ignored"),
            );
            None
        }
    }
}

/// Byte offset, byte length and bit slice of a signal of `bits` bits whose
/// `START-POSITION` is `start` in `order`; `None` when it does not fit the
/// 64-bit window a bit slice reads.
fn place(order: ByteOrder, start: u64, bits: u64) -> Option<(usize, usize, Option<BitSlice>)> {
    let byte = usize::try_from(start / 8).ok()?;
    let k = (start % 8) as u8;
    // LSB0 index of the LSB (little endian), MSB0 index of the MSB (big).
    let bit_offset = match order {
        ByteOrder::Little => k,
        ByteOrder::Big => 7 - k,
    };
    if bit_offset == 0 && matches!(bits, 8 | 16 | 32 | 64) {
        return Some((byte, bits as usize / 8, None));
    }
    if u64::from(bit_offset) + bits > 64 {
        return None;
    }
    let (slice, span) = BitSlice::new(order, bit_offset, bits as u8);
    Some((byte, span, Some(slice)))
}

/// Sign, float and boolean of an I-signal from its base type encoding.
fn encoding(sig: &Node, idx: &Index<'_>, ds: &mut Vec<Diagnostic>) -> (bool, bool, bool) {
    let Some(enc) = first_text(sig, "BASE-TYPE-REF")
        .and_then(|r| idx.resolve(&r, "base type", sig, ds))
        .map(|b| {
            text(b, "BASE-TYPE-ENCODING")
                .unwrap_or_default()
                .to_ascii_uppercase()
        })
    else {
        return (false, false, false);
    };
    (
        matches!(enc.as_str(), "2C" | "SIGNED" | "SINT" | "1C" | "SM"),
        enc.contains("IEEE") || enc.contains("FLOAT"),
        enc.contains("BOOL"),
    )
}

/// The compu method and unit of an I-signal: its network representation,
/// else its system signal's physical props.
fn signal_compu(
    sig: &Node,
    idx: &Index<'_>,
    compus: &HashMap<String, Compu>,
    ds: &mut Vec<Diagnostic>,
) -> Compu {
    let sys =
        text(sig, "SYSTEM-SIGNAL-REF").and_then(|r| idx.resolve(&r, "system signal", sig, ds));
    let sources: Vec<&Node> = child(sig, "NETWORK-REPRESENTATION-PROPS")
        .into_iter()
        .chain(sys.and_then(|s| child(s, "PHYSICAL-PROPS")))
        .collect();
    let mut c = sources
        .iter()
        .find_map(|p| first_text(p, "COMPU-METHOD-REF"))
        .and_then(|r| idx.resolve(&r, "COMPU-METHOD", sig, ds))
        .map(|n| compus.get(&n.path).cloned().unwrap_or_default())
        .unwrap_or_default();
    if c.unit.is_empty() {
        if let Some(unit) = sources
            .iter()
            .find_map(|p| first_text(p, "UNIT-REF"))
            .and_then(|r| idx.resolve(&r, "unit", sig, ds))
            .and_then(|u| text(u, "DISPLAY-NAME").or_else(|| own_name(u)))
        {
            c.unit = unit;
        }
    }
    c
}

/// The signals of an I-signal I-PDU, its length in bytes and whether every
/// mapping was read.
fn pdu_layout(
    pdu: &Node,
    idx: &Index<'_>,
    compus: &HashMap<String, Compu>,
    ds: &mut Vec<Diagnostic>,
) -> (Vec<Signal>, usize, bool) {
    let (signals, len, complete, _) = pdu_layout_from(pdu, idx, compus, ds);
    (signals, len, complete)
}

/// [`pdu_layout`], with the path of the I-signal each signal comes from.
pub(super) fn pdu_layout_from(
    pdu: &Node,
    idx: &Index<'_>,
    compus: &HashMap<String, Compu>,
    ds: &mut Vec<Diagnostic>,
) -> (Vec<Signal>, usize, bool, Vec<String>) {
    let pdu_name = own_name(pdu).unwrap_or_default();
    let len = pdu_length(pdu, &pdu_name, ds);
    if len.is_none() {
        diag(
            ds,
            Severity::Warn,
            pdu,
            format!("{pdu_name}: I-PDU without LENGTH; its length is taken from its signals"),
        );
    }
    let mut signals = Vec::new();
    let mut sources = Vec::new();
    let mut complete = true;
    let mut maps = Vec::new();
    all(pdu, "I-SIGNAL-TO-I-PDU-MAPPING", &mut maps);
    for m in maps {
        let Some(sr) = text(m, "I-SIGNAL-REF") else {
            if let Some(g) = text(m, "I-SIGNAL-GROUP-REF") {
                diag(
                    ds,
                    Severity::Info,
                    m,
                    format!(
                        "{pdu_name}: signal group {} is read from its member signals' own mappings",
                        last(&g)
                    ),
                );
            } else {
                diag(ds, Severity::Error, m, "mapping without I-SIGNAL-REF");
                complete = false;
            }
            continue;
        };
        let Some(sig) = idx.resolve(&sr, "I-signal", m, ds) else {
            complete = false;
            continue;
        };
        let name = own_name(sig).unwrap_or_else(|| last(&sr));
        let skip = |ds: &mut Vec<Diagnostic>, n: &Node, sev: Severity, why: String| {
            diag(ds, sev, n, format!("{name}: {why}; signal skipped"));
        };
        if child(sig, "DATA-TRANSFORMATIONS").is_some()
            || text(sig, "DATA-TYPE-POLICY").is_some_and(|p| p.contains("TRANSFORMING"))
        {
            skip(
                ds,
                sig,
                Severity::Warn,
                "serialized by a transformer chain, which is not read".into(),
            );
            complete = false;
            continue;
        }
        let Some(start) = num(m, "START-POSITION") else {
            skip(
                ds,
                m,
                Severity::Error,
                "mapping without START-POSITION".into(),
            );
            complete = false;
            continue;
        };
        let Some(bits) = num(sig, "LENGTH").filter(|b| *b > 0) else {
            skip(ds, sig, Severity::Error, "I-signal without LENGTH".into());
            complete = false;
            continue;
        };
        let order = match text(m, "PACKING-BYTE-ORDER")
            .map(|x| x.to_ascii_uppercase())
            .as_deref()
        {
            Some("MOST-SIGNIFICANT-BYTE-LAST") => ByteOrder::Little,
            Some("MOST-SIGNIFICANT-BYTE-FIRST" | "OPAQUE") => ByteOrder::Big,
            other => {
                diag(
                    ds,
                    Severity::Warn,
                    m,
                    format!(
                        "{name}: PACKING-BYTE-ORDER {}; big endian assumed",
                        other.unwrap_or("missing")
                    ),
                );
                ByteOrder::Big
            }
        };
        if bits > 64 {
            diag(
                ds,
                Severity::Info,
                m,
                format!("{name}: a {bits}-bit signal keeps its bytes but is not expanded"),
            );
            continue;
        }
        let (signed, float, boolean) = encoding(sig, idx, ds);
        let Some((byte_offset, byte_len, slice)) = place(order, start, bits) else {
            skip(
                ds,
                m,
                Severity::Error,
                format!("{bits} bits from start position {start} do not fit a 64-bit window"),
            );
            complete = false;
            continue;
        };
        let base = match (float, boolean, slice, bits) {
            (true, _, None, 32) => BaseType::F32,
            (true, _, None, 64) => BaseType::F64,
            (true, ..) => {
                skip(
                    ds,
                    m,
                    Severity::Error,
                    "a float must be 32 or 64 bits on a byte boundary".into(),
                );
                complete = false;
                continue;
            }
            (false, true, _, 1 | 8) => BaseType::Bool,
            _ => int_of_bits(bits, signed),
        };
        if byte_offset.saturating_add(byte_len) > MAX_PDU_BYTES {
            skip(
                ds,
                m,
                Severity::Error,
                format!(
                    "{bits} bits from start position {start} run past the {MAX_PDU_BYTES} bytes a message can carry"
                ),
            );
            complete = false;
            continue;
        }
        if let Some(l) = len.filter(|l| byte_offset + byte_len > *l) {
            skip(
                ds,
                m,
                Severity::Error,
                format!("{bits} bits from start position {start} run past the {l}-byte PDU"),
            );
            complete = false;
            continue;
        }
        let c = signal_compu(sig, idx, compus, ds);
        sources.push(sig.path.clone());
        signals.push(Signal {
            name,
            byte_offset,
            byte_len,
            base,
            byte_order: order,
            factor: c.factor,
            offset: c.offset,
            unit: c.unit,
            value_table: c.table,
            bitfield: c.bitfield,
            bits: slice,
            steps: Vec::new(),
            mux: None,
        });
    }
    let end = signals
        .iter()
        .map(|s| s.byte_offset + s.byte_len)
        .max()
        .unwrap_or(0);
    (signals, len.unwrap_or(end), complete, sources)
}

/// Every SoAd PDU route with a SOME/IP header id (SOME/IP-SD routes noted
/// once and dropped).
fn routes<'a>(root: &'a Node, idx: &Index<'a>, ds: &mut Vec<Diagnostic>) -> Vec<Route<'a>> {
    // The server port of the bundle that holds (or references) an identifier.
    let mut held: HashMap<*const Node, String> = HashMap::new();
    let mut referenced: HashMap<String, String> = HashMap::new();
    let mut bundles = Vec::new();
    all(root, "SOCKET-CONNECTION-BUNDLE", &mut bundles);
    for b in bundles {
        let Some(ep) = text(b, "SERVER-PORT-REF")
            .and_then(|r| idx.resolve(&r, "socket address", b, ds))
            .and_then(|s| endpoint(s, idx, ds))
        else {
            continue;
        };
        let mut ids = Vec::new();
        all(b, "SOCKET-CONNECTION-IPDU-IDENTIFIER", &mut ids);
        for i in ids {
            held.insert(i as *const Node, ep.clone());
        }
        let mut refs = Vec::new();
        all(b, "SO-CON-I-PDU-IDENTIFIER-REF", &mut refs);
        for r in refs {
            referenced.insert(r.text.trim().to_string(), ep.clone());
        }
    }
    let mut idents = Vec::new();
    all(root, "SOCKET-CONNECTION-IPDU-IDENTIFIER", &mut idents);
    all(root, "SO-CON-I-PDU-IDENTIFIER", &mut idents);
    let mut out = Vec::new();
    let mut sd = false;
    for n in idents {
        let Some(header) = num(n, "HEADER-ID").filter(|x| *x <= u64::from(u32::MAX)) else {
            diag(
                ds,
                Severity::Error,
                n,
                "PDU route without a valid HEADER-ID",
            );
            continue;
        };
        let (service, id) = ((header >> 16) as u16, header as u16);
        if service == 0xFFFF {
            if !std::mem::replace(&mut sd, true) {
                diag(
                    ds,
                    Severity::Info,
                    n,
                    format!("SOME/IP-SD PDU route 0x{header:08X}: SD is read from the traffic"),
                );
            }
            continue;
        }
        let pdu = match text(n, "PDU-TRIGGERING-REF") {
            Some(r) => {
                idx.resolve(&r, "PDU triggering", n, ds)
                    .and_then(|t| match text(t, "I-PDU-REF") {
                        Some(p) => idx.resolve(&p, "I-PDU", t, ds),
                        None => {
                            diag(ds, Severity::Error, t, "PDU triggering without I-PDU-REF");
                            None
                        }
                    })
            }
            None => {
                diag(
                    ds,
                    Severity::Error,
                    n,
                    format!("PDU route 0x{header:08X} without PDU-TRIGGERING-REF"),
                );
                None
            }
        };
        let endpoint = held
            .get(&(n as *const Node))
            .or_else(|| referenced.get(&n.path))
            .cloned();
        out.push(Route {
            node: n,
            service,
            id,
            pdu,
            endpoint,
        });
    }
    out
}

/// Names, instances, versions, event groups and endpoints by service id.
fn described<'a>(
    root: &'a Node,
    idx: &Index<'a>,
    wanted: &HashSet<u16>,
    ds: &mut Vec<Diagnostic>,
) -> HashMap<u16, Described<'a>> {
    let mut out: HashMap<u16, Described<'a>> = HashMap::new();
    // R4.5+: deployments, then the instances that point at them.
    let mut nodes = Vec::new();
    all(root, "SOMEIP-SERVICE-INTERFACE-DEPLOYMENT", &mut nodes);
    for d in nodes {
        let Some(sid) = num(d, "SERVICE-INTERFACE-ID")
            .and_then(|x| u16::try_from(x).ok())
            .filter(|x| wanted.contains(x))
        else {
            continue;
        };
        let version = |tag: &str| {
            child(d, "SERVICE-INTERFACE-VERSION")
                .and_then(|v| num(v, tag))
                .or_else(|| num(d, tag))
        };
        let groups = crate::deployment_eventgroups(d, idx, ds);
        out.entry(sid).or_insert(Described {
            node: d,
            name: text(d, "SERVICE-INTERFACE-REF")
                .map(|r| last(&r))
                .or_else(|| own_name(d))
                .unwrap_or_else(|| format!("Service_0x{sid:04X}")),
            instance: None,
            major: version("MAJOR-VERSION").and_then(|x| u8::try_from(x).ok()),
            minor: version("MINOR-VERSION").and_then(|x| u32::try_from(x).ok()),
            deployment: Some(d),
            groups,
            endpoints: Vec::new(),
        });
    }
    for (tag, id_tag) in [
        ("PROVIDED-SOMEIP-SERVICE-INSTANCE", "SERVICE-INSTANCE-ID"),
        (
            "REQUIRED-SOMEIP-SERVICE-INSTANCE",
            "REQUIRED-SERVICE-INSTANCE-ID",
        ),
    ] {
        let mut nodes = Vec::new();
        all(root, tag, &mut nodes);
        for n in nodes {
            let Some(d) = text(n, "SERVICE-INTERFACE-DEPLOYMENT-REF")
                .and_then(|r| idx.resolve(&r, "deployment", n, ds))
            else {
                continue;
            };
            let Some(entry) = out
                .values_mut()
                .find(|x| x.deployment.is_some_and(|x| std::ptr::eq(x, d)))
            else {
                continue;
            };
            if entry.instance.is_none() {
                entry.instance = num(n, id_tag)
                    .filter(|x| *x < u64::from(u16::MAX))
                    .map(|x| x as u16);
            }
            let mut refs = Vec::new();
            all(n, "APPLICATION-ENDPOINT-REF", &mut refs);
            for r in refs {
                if let Some(ep) = idx
                    .resolve(r.text.trim(), "application endpoint", n, ds)
                    .and_then(|a| endpoint(a, idx, ds))
                {
                    push_unique(&mut entry.endpoints, ep);
                }
            }
        }
    }
    // R4.0-4.4: service instances inside an application endpoint.
    let mut eps = Vec::new();
    all(root, "APPLICATION-ENDPOINT", &mut eps);
    for ep in eps {
        for tag in ["PROVIDED-SERVICE-INSTANCE", "CONSUMED-SERVICE-INSTANCE"] {
            let mut nodes = Vec::new();
            all(ep, tag, &mut nodes);
            for n in nodes {
                let Some(sid) = num(n, "SERVICE-IDENTIFIER")
                    .and_then(|x| u16::try_from(x).ok())
                    .filter(|x| wanted.contains(x))
                else {
                    continue;
                };
                let mut groups = Vec::new();
                for h in children(n, "EVENT-HANDLERS")
                    .chain(children(n, "CONSUMED-EVENT-GROUPS"))
                    .flat_map(|x| x.children.iter())
                {
                    let Some(id) =
                        num(h, "EVENT-GROUP-IDENTIFIER").and_then(|x| u16::try_from(x).ok())
                    else {
                        continue;
                    };
                    if groups
                        .iter()
                        .all(|g: &crate::Eventgroup| g.eventgroup_id != id)
                    {
                        groups.push(crate::Eventgroup {
                            eventgroup_id: id,
                            name: own_name(h).unwrap_or_default(),
                            event_ids: Vec::new(),
                        });
                    }
                }
                let entry = out.entry(sid).or_insert(Described {
                    node: n,
                    name: own_name(n).unwrap_or_else(|| format!("Service_0x{sid:04X}")),
                    instance: None,
                    major: num(n, "MAJOR-VERSION").and_then(|x| u8::try_from(x).ok()),
                    minor: num(n, "MINOR-VERSION").and_then(|x| u32::try_from(x).ok()),
                    deployment: None,
                    groups,
                    endpoints: Vec::new(),
                });
                if entry.instance.is_none() {
                    entry.instance = num(n, "INSTANCE-IDENTIFIER")
                        .filter(|x| *x < u64::from(u16::MAX))
                        .map(|x| x as u16);
                }
                if let Some(e) = endpoint(ep, idx, ds) {
                    push_unique(&mut entry.endpoints, e);
                }
            }
        }
    }
    out
}

/// The name of event or method `id` in a deployment, by its id.
fn deployed_name(d: Option<&Node>, id: u16) -> Option<String> {
    let d = d?;
    let (tag, id_tag, ref_tag) = if id & 0x8000 != 0 {
        ("SOMEIP-EVENT-DEPLOYMENT", "EVENT-ID", "EVENT-REF")
    } else {
        ("SOMEIP-METHOD-DEPLOYMENT", "METHOD-ID", "METHOD-REF")
    };
    let mut v = Vec::new();
    all(d, tag, &mut v);
    v.into_iter()
        .find(|n| {
            num(n, id_tag)
                .and_then(|x| u16::try_from(x).ok())
                .is_some_and(|x| x | (id & 0x8000) == id)
        })
        .and_then(|n| text(n, ref_tag).map(|r| last(&r)).or_else(|| own_name(n)))
}

/// SP-036: the services a classic System Description routes over SOME/IP.
pub(super) fn import<'a>(
    root: &'a Node,
    idx: &Index<'a>,
    compus: &HashMap<String, Compu>,
    claimed: &HashSet<*const Node>,
    ds: &mut Vec<Diagnostic>,
) -> Vec<Service> {
    let routes = routes(root, idx, ds);
    let mut order: Vec<u16> = Vec::new();
    for r in &routes {
        if !order.contains(&r.service) {
            order.push(r.service);
        }
    }
    order.sort_unstable();
    let wanted: HashSet<u16> = order.iter().copied().collect();
    let described = described(root, idx, &wanted, ds);
    let mut routed: HashSet<*const Node> = HashSet::new();
    let mut services = Vec::new();
    for sid in order {
        let info = described.get(&sid);
        let mine: Vec<&Route> = routes.iter().filter(|r| r.service == sid).collect();
        let name = match info {
            Some(i) => i.name.clone(),
            None => {
                diag(
                    ds,
                    Severity::Warn,
                    mine[0].node,
                    format!("no service instance or deployment names service 0x{sid:04X}; named by its id"),
                );
                format!("Service_0x{sid:04X}")
            }
        };
        let deployment = info.and_then(|i| i.deployment);
        let mut events = Vec::new();
        let mut methods = Vec::new();
        let mut seen: HashMap<u16, Option<*const Node>> = HashMap::new();
        let mut endpoints = info.map(|i| i.endpoints.clone()).unwrap_or_default();
        for r in &mine {
            if let Some(e) = &r.endpoint {
                push_unique(&mut endpoints, e.clone());
            }
            let pdu_ptr = r.pdu.map(|p| p as *const Node);
            if let Some(first) = seen.get(&r.id) {
                if *first != pdu_ptr {
                    diag(
                        ds,
                        Severity::Warn,
                        r.node,
                        format!(
                            "header 0x{sid:04X}{:04X} routes a second PDU; the first is kept",
                            r.id
                        ),
                    );
                }
                continue;
            }
            seen.insert(r.id, pdu_ptr);
            if let Some(p) = pdu_ptr {
                routed.insert(p);
            }
            let pdu_name = r.pdu.and_then(own_name);
            if r.id & 0x8000 == 0 {
                methods.push(Method {
                    method_id: r.id,
                    name: deployed_name(deployment, r.id)
                        .or(pdu_name)
                        .unwrap_or_else(|| format!("Method_0x{:04X}", r.id)),
                });
                continue;
            }
            let ev_name = deployed_name(deployment, r.id)
                .or_else(|| pdu_name.clone())
                .unwrap_or_else(|| format!("Event_0x{:04X}", r.id));
            let (signals, payload_length, complete) = match r.pdu {
                Some(p) if p.name == "I-SIGNAL-I-PDU" => pdu_layout(p, idx, compus, ds),
                Some(p) => {
                    diag(
                        ds,
                        Severity::Warn,
                        p,
                        format!(
                            "{name}.{ev_name} (0x{:04X}) is carried in a {}, which is not read; the event has no signals",
                            r.id, p.name
                        ),
                    );
                    let len = pdu_length(p, &own_name(p).unwrap_or_default(), ds);
                    (Vec::new(), len.unwrap_or(0), false)
                }
                None => (Vec::new(), 0, false),
            };
            let pdu = r
                .pdu
                .filter(|p| p.name == "I-SIGNAL-I-PDU")
                .and_then(own_name);
            events.push(Event {
                event_id: r.id,
                pdu,
                name: ev_name,
                byte_order: signals.first().map(|s| s.byte_order).unwrap_or_default(),
                signals,
                kind: EventKind::Event,
                payload_length,
                layout_complete: complete,
                e2e: None,
            });
        }
        let instance_id = info.and_then(|i| i.instance).unwrap_or(0);
        let mut summary = format!(
            "classic service {name} 0x{sid:04X} instance {instance_id}: {}",
            if endpoints.is_empty() {
                "no endpoint".to_string()
            } else {
                endpoints.join(", ")
            }
        );
        if let Some(i) = info.filter(|i| !i.groups.is_empty()) {
            summary.push_str("; ");
            let text: Vec<String> = i.groups.iter().map(group_text).collect();
            summary.push_str(&text.join("; "));
        }
        diag(
            ds,
            Severity::Info,
            info.map_or(mine[0].node, |i| i.node),
            summary,
        );
        services.push(Service {
            service_id: sid,
            name,
            instance_id,
            major_version: info.and_then(|i| i.major).unwrap_or(1),
            minor_version: info.and_then(|i| i.minor).unwrap_or(0),
            events,
            methods,
            eventgroups: info.map(|i| i.groups.clone()).unwrap_or_default(),
        });
    }
    let mut pdus = Vec::new();
    all(root, "I-SIGNAL-I-PDU", &mut pdus);
    let unrouted: Vec<&Node> = pdus
        .into_iter()
        .filter(|p| {
            let p = *p as *const Node;
            !routed.contains(&p) && !claimed.contains(&p)
        })
        .collect();
    if let Some(first) = unrouted.first() {
        diag(
            ds,
            Severity::Info,
            first,
            format!(
                "{} I-signal I-PDU(s) without a SOME/IP route (HEADER-ID) are not in the catalog: {}",
                unrouted.len(),
                unrouted
                    .iter()
                    .filter_map(|p| own_name(p))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        );
    }
    services
}

#[cfg(test)]
mod tests {
    use crate::adaptive_tests::layout;
    use crate::*;

    const XML: &str = include_str!("../../../fixtures/arxml/classic-gateway-system.arxml");

    fn scaled(c: &Catalog, sid: u16, eid: u16, payload: &[u8]) -> Vec<(String, f64, String)> {
        decode(&c.event(sid, eid).unwrap().signals, payload)
            .into_iter()
            .map(|d| {
                let shown = d.label.clone().unwrap_or_else(|| d.unit.clone());
                (d.name, (d.scaled * 1000.0).round() / 1000.0, shown)
            })
            .collect()
    }
    fn v(rows: &[(&str, f64, &str)]) -> Vec<(String, f64, String)> {
        rows.iter()
            .map(|(n, x, u)| (n.to_string(), *x, u.to_string()))
            .collect()
    }

    // SP-036: two services, four events, packed signals in both byte orders,
    // ids, offsets and scaling as the synthetic classic extract states them.
    #[test]
    fn classic_system_description_imports_services_events_and_packed_signals_sp_036() {
        let (c, ds) = from_arxml(XML).unwrap();
        let ids: Vec<_> = c
            .services
            .iter()
            .map(|s| {
                (
                    s.service_id,
                    s.name.as_str(),
                    s.instance_id,
                    s.major_version,
                    s.minor_version,
                )
            })
            .collect();
        assert_eq!(
            ids,
            vec![
                (0x2101, "BodyStatus", 1, 1, 0),
                (0x2102, "PowertrainInfo", 3, 2, 1)
            ]
        );
        let events: Vec<_> = c
            .services
            .iter()
            .flat_map(|s| s.events.iter())
            .map(|e| {
                (
                    e.event_id,
                    e.name.as_str(),
                    e.payload_length,
                    e.layout_complete,
                )
            })
            .collect();
        assert_eq!(
            events,
            vec![
                (0x8001, "DoorState", 4, true),
                (0x8002, "LightState", 3, true),
                (0x8001, "EngineDataPdu", 8, true),
                (0x8005, "BatteryDataPdu", 6, true),
                (0x8009, "EngineDataSecured", 16, false),
            ]
        );
        let p = &c.services[1];
        assert_eq!(
            p.methods,
            vec![Method {
                method_id: 0x0010,
                name: "ResetTripPdu".into()
            }]
        );
        assert_eq!(
            layout(c.event(0x2101, 0x8001).unwrap()),
            "DoorFrontLeftOpen@0.0+1:Bool:le,DoorFrontRightOpen@0.1+1:Bool:le,\
             WindowPosFrontLeft@0.2+7:U8:le,LockState@1.1+2:U8:le,InteriorTemp@1.4+10:U16:le"
        );
        assert_eq!(
            layout(c.event(0x2101, 0x8002).unwrap()),
            "HeadlampMode@0.0+3:U8,AmbientLight@0.3+12:U16,FogLampOn@1.7+1:Bool,DimmerLevel@2:U8"
        );
        assert_eq!(
            layout(c.event(0x2102, 0x8001).unwrap()),
            "EngineSpeed@0:U16,CoolantTemp@2:U8,ThrottlePosition@3.0+10:U16,\
             GearSelected@4.2+4:U8,EngineTorque@5.0+12:S16,EngineAliveCounter@7.4+4:U8"
        );
        assert_eq!(
            layout(c.event(0x2102, 0x8005).unwrap()),
            "BatteryVoltage@0:U16:le,BatteryCurrent@2.0+14:S16:le,StateOfCharge@3.6+7:U8:le,\
             ChargeActive@4.5+1:Bool:le,CellTempMax@5:U8:le"
        );
        // The rest-bus encoder's view of a straddling slice: the LSB index in
        // the container its bytes form.
        let amb = &c.event(0x2101, 0x8002).unwrap().signals[1];
        assert_eq!(amb.bits.unwrap().bit_position, 1);
        let temp = &c.event(0x2101, 0x8001).unwrap().signals[4];
        assert_eq!(
            (temp.factor, temp.offset, temp.unit.as_str()),
            (0.1, -40.0, "degC")
        );
        // Every construct not read is named; nothing is an error.
        let msgs: Vec<(Severity, &str, &str)> = ds
            .iter()
            .map(|d| (d.severity, d.path.as_str(), d.message.as_str()))
            .collect();
        assert!(
            !ds.iter().any(|d| d.severity == Severity::Error),
            "{msgs:#?}"
        );
        for want in [
            (
                Severity::Info,
                "/ClassicGateway/Services/BodyStatus_Deployment",
                "classic service BodyStatus 0x2101 instance 1: 10.42.0.40 UDP 30600; event group 1 BodyEvents [0x8001, 0x8002]",
            ),
            (
                Severity::Info,
                "/ClassicGateway/Topology/VehicleEthernet/GatewayChannel/PowertrainSocket/PowertrainEndpoint/PowertrainInfo",
                "classic service PowertrainInfo 0x2102 instance 3: 10.42.0.40 UDP 30601; event group 1 EngineEvents; event group 2 BatteryEvents",
            ),
            (
                Severity::Info,
                "/ClassicGateway/Topology/VehicleEthernet/GatewayChannel/SdBundle",
                "SOME/IP-SD PDU route 0xFFFF8100: SD is read from the traffic",
            ),
            (
                Severity::Info,
                "/ClassicGateway/Pdus/BatteryDataPdu/BatteryGroup_M",
                "BatteryDataPdu: signal group BatteryGroup is read from its member signals' own mappings",
            ),
            (
                Severity::Warn,
                "/ClassicGateway/Pdus/EngineDataSecured",
                "PowertrainInfo.EngineDataSecured (0x8009) is carried in a SECURED-I-PDU, which is not read; the event has no signals",
            ),
            (
                Severity::Info,
                "/ClassicGateway/Pdus/WheelPulsePdu",
                "1 I-signal I-PDU(s) without a SOME/IP route (HEADER-ID) are not in the catalog: WheelPulsePdu",
            ),
        ] {
            assert!(msgs.contains(&want), "missing {want:?} in {msgs:#?}");
        }
    }

    // SP-036: decoded values equal the ones packed by hand (bytes computed
    // bit by bit from the AUTOSAR start positions, independent of the
    // importer's layout code).
    #[test]
    fn classic_signals_decode_hand_packed_pdus_in_both_byte_orders_sp_036() {
        let (c, _) = from_arxml(XML).unwrap();
        assert_eq!(
            scaled(&c, 0x2101, 0x8001, &[0x91, 0xa5, 0x28, 0x00]),
            v(&[
                ("DoorFrontLeftOpen", 1.0, ""),
                ("DoorFrontRightOpen", 0.0, ""),
                ("WindowPosFrontLeft", 100.0, "%"),
                ("LockState", 2.0, "SuperLocked"),
                ("InteriorTemp", 25.0, "degC"),
            ])
        );
        assert_eq!(
            scaled(&c, 0x2101, 0x8002, &[0x69, 0xa5, 0xc8]),
            v(&[
                ("HeadlampMode", 3.0, "HighBeam"),
                ("AmbientLight", 617.0, "lx"),
                ("FogLampOn", 1.0, ""),
                ("DimmerLevel", 80.0, "%"),
            ])
        );
        assert_eq!(
            scaled(
                &c,
                0x2102,
                0x8001,
                &[0x0c, 0x80, 0x82, 0xb7, 0x8c, 0xf6, 0xa0, 0x09]
            ),
            v(&[
                ("EngineSpeed", 800.0, "rpm"),
                ("CoolantTemp", 90.0, "degC"),
                ("ThrottlePosition", 73.4, "%"),
                ("GearSelected", 3.0, "D"),
                ("EngineTorque", -75.0, "Nm"),
                ("EngineAliveCounter", 9.0, ""),
            ])
        );
        assert_eq!(
            scaled(&c, 0x2102, 0x8005, &[0x73, 0x05, 0x85, 0xff, 0x35, 0x41]),
            v(&[
                ("BatteryVoltage", 13.95, "V"),
                ("BatteryCurrent", -12.3, "A"),
                ("StateOfCharge", 87.0, "%"),
                ("ChargeActive", 1.0, ""),
                ("CellTempMax", 25.0, "degC"),
            ])
        );
        // The time-series path agrees, and a short PDU makes the signals it
        // does not carry missing.
        let torque = &c.event(0x2102, 0x8001).unwrap().signals[4];
        assert_eq!(
            decode_scaled(torque, &[0x0c, 0x80, 0x82, 0xb7, 0x8c, 0xf6, 0xa0, 0x09]),
            Some(-75.0)
        );
        assert_eq!(
            decode_scaled(torque, &[0x0c, 0x80, 0x82, 0xb7, 0x8c, 0xf6]),
            None
        );
    }

    // SP-036: a file holding both flavours imports both.
    #[test]
    fn adaptive_and_classic_in_one_file_import_both_sp_036() {
        let adaptive = include_str!("../../../fixtures/arxml/adaptive-r19.arxml");
        let start = XML.find("<AR-PACKAGES>").unwrap() + "<AR-PACKAGES>".len();
        let end = XML.rfind("</AR-PACKAGES>").unwrap();
        let at = adaptive.rfind("</AR-PACKAGES>").unwrap();
        let both = format!("{}{}{}", &adaptive[..at], &XML[start..end], &adaptive[at..]);
        let (alone, _) = from_arxml(adaptive).unwrap();
        let (c, ds) = from_arxml(&both).unwrap();
        let ids: Vec<u16> = c.services.iter().map(|s| s.service_id).collect();
        let mut want: Vec<u16> = alone.services.iter().map(|s| s.service_id).collect();
        want.extend([0x2101, 0x2102]);
        assert_eq!(ids, want);
        assert_eq!(c.services[..alone.services.len()], alone.services[..]);
        assert!(!ds.iter().any(|d| d.severity == Severity::Error), "{ds:#?}");
        assert_eq!(c.event(0x2102, 0x8005).unwrap().signals.len(), 5);
    }

    // SP-036: mappings that cannot be read are diagnosed one by one and the
    // other signals stay.
    #[test]
    fn unreadable_mappings_are_diagnosed_per_element_sp_036() {
        let xml = r#"<AUTOSAR><AR-PACKAGES><AR-PACKAGE><SHORT-NAME>P</SHORT-NAME><ELEMENTS>
          <SW-BASE-TYPE><SHORT-NAME>f32</SHORT-NAME><BASE-TYPE-SIZE>32</BASE-TYPE-SIZE><BASE-TYPE-ENCODING>IEEE754</BASE-TYPE-ENCODING></SW-BASE-TYPE>
          <I-SIGNAL><SHORT-NAME>Good</SHORT-NAME><LENGTH>8</LENGTH></I-SIGNAL>
          <I-SIGNAL><SHORT-NAME>NoStart</SHORT-NAME><LENGTH>8</LENGTH></I-SIGNAL>
          <I-SIGNAL><SHORT-NAME>TooFar</SHORT-NAME><LENGTH>16</LENGTH></I-SIGNAL>
          <I-SIGNAL><SHORT-NAME>OddFloat</SHORT-NAME><LENGTH>32</LENGTH><NETWORK-REPRESENTATION-PROPS><SW-DATA-DEF-PROPS-VARIANTS><SW-DATA-DEF-PROPS-CONDITIONAL><BASE-TYPE-REF>/P/f32</BASE-TYPE-REF></SW-DATA-DEF-PROPS-CONDITIONAL></SW-DATA-DEF-PROPS-VARIANTS></NETWORK-REPRESENTATION-PROPS></I-SIGNAL>
          <I-SIGNAL><SHORT-NAME>Blob</SHORT-NAME><LENGTH>128</LENGTH></I-SIGNAL>
          <I-SIGNAL><SHORT-NAME>Serialized</SHORT-NAME><LENGTH>32</LENGTH><DATA-TYPE-POLICY>TRANSFORMING-SERIALIZED</DATA-TYPE-POLICY></I-SIGNAL>
          <I-SIGNAL-I-PDU><SHORT-NAME>Pdu</SHORT-NAME><LENGTH>4</LENGTH><I-SIGNAL-TO-PDU-MAPPINGS>
            <I-SIGNAL-TO-I-PDU-MAPPING><SHORT-NAME>M1</SHORT-NAME><I-SIGNAL-REF>/P/Good</I-SIGNAL-REF><START-POSITION>7</START-POSITION></I-SIGNAL-TO-I-PDU-MAPPING>
            <I-SIGNAL-TO-I-PDU-MAPPING><SHORT-NAME>M2</SHORT-NAME><I-SIGNAL-REF>/P/NoStart</I-SIGNAL-REF><PACKING-BYTE-ORDER>MOST-SIGNIFICANT-BYTE-LAST</PACKING-BYTE-ORDER></I-SIGNAL-TO-I-PDU-MAPPING>
            <I-SIGNAL-TO-I-PDU-MAPPING><SHORT-NAME>M3</SHORT-NAME><I-SIGNAL-REF>/P/TooFar</I-SIGNAL-REF><PACKING-BYTE-ORDER>MOST-SIGNIFICANT-BYTE-LAST</PACKING-BYTE-ORDER><START-POSITION>24</START-POSITION></I-SIGNAL-TO-I-PDU-MAPPING>
            <I-SIGNAL-TO-I-PDU-MAPPING><SHORT-NAME>M4</SHORT-NAME><I-SIGNAL-REF>/P/OddFloat</I-SIGNAL-REF><PACKING-BYTE-ORDER>MOST-SIGNIFICANT-BYTE-LAST</PACKING-BYTE-ORDER><START-POSITION>3</START-POSITION></I-SIGNAL-TO-I-PDU-MAPPING>
            <I-SIGNAL-TO-I-PDU-MAPPING><SHORT-NAME>M5</SHORT-NAME><I-SIGNAL-REF>/P/Blob</I-SIGNAL-REF><PACKING-BYTE-ORDER>OPAQUE</PACKING-BYTE-ORDER><START-POSITION>7</START-POSITION></I-SIGNAL-TO-I-PDU-MAPPING>
            <I-SIGNAL-TO-I-PDU-MAPPING><SHORT-NAME>M6</SHORT-NAME><I-SIGNAL-REF>/P/Serialized</I-SIGNAL-REF><PACKING-BYTE-ORDER>OPAQUE</PACKING-BYTE-ORDER><START-POSITION>7</START-POSITION></I-SIGNAL-TO-I-PDU-MAPPING>
            <I-SIGNAL-TO-I-PDU-MAPPING><SHORT-NAME>M7</SHORT-NAME><I-SIGNAL-REF>/P/Missing</I-SIGNAL-REF><START-POSITION>8</START-POSITION></I-SIGNAL-TO-I-PDU-MAPPING>
          </I-SIGNAL-TO-PDU-MAPPINGS></I-SIGNAL-I-PDU>
          <PDU-TRIGGERING><SHORT-NAME>T</SHORT-NAME><I-PDU-REF>/P/Pdu</I-PDU-REF></PDU-TRIGGERING>
          <SO-CON-I-PDU-IDENTIFIER><SHORT-NAME>Id</SHORT-NAME><HEADER-ID>0x31008001</HEADER-ID><PDU-TRIGGERING-REF>/P/T</PDU-TRIGGERING-REF></SO-CON-I-PDU-IDENTIFIER>
          <SO-CON-I-PDU-IDENTIFIER><SHORT-NAME>NoHeader</SHORT-NAME><PDU-TRIGGERING-REF>/P/T</PDU-TRIGGERING-REF></SO-CON-I-PDU-IDENTIFIER>
        </ELEMENTS></AR-PACKAGE></AR-PACKAGES></AUTOSAR>"#;
        let (c, ds) = from_arxml(xml).unwrap();
        let s = &c.services[0];
        assert_eq!((s.service_id, s.name.as_str()), (0x3100, "Service_0x3100"));
        let e = &s.events[0];
        assert_eq!((e.name.as_str(), e.layout_complete), ("Pdu", false));
        assert_eq!(layout(e), "Good@0:U8");
        let got: Vec<(Severity, String, String)> = ds
            .into_iter()
            .map(|d| (d.severity, d.path, d.message))
            .collect();
        let want = |sev, path: &str, msg: &str| (sev, path.to_string(), msg.to_string());
        for w in [
            want(
                Severity::Error,
                "/P/NoHeader",
                "PDU route without a valid HEADER-ID",
            ),
            want(
                Severity::Warn,
                "/P/Id",
                "no service instance or deployment names service 0x3100; named by its id",
            ),
            want(
                Severity::Warn,
                "/P/Pdu/M1",
                "Good: PACKING-BYTE-ORDER missing; big endian assumed",
            ),
            want(
                Severity::Error,
                "/P/Pdu/M2",
                "NoStart: mapping without START-POSITION; signal skipped",
            ),
            want(
                Severity::Error,
                "/P/Pdu/M3",
                "TooFar: 16 bits from start position 24 run past the 4-byte PDU; signal skipped",
            ),
            want(
                Severity::Error,
                "/P/Pdu/M4",
                "OddFloat: a float must be 32 or 64 bits on a byte boundary; signal skipped",
            ),
            want(
                Severity::Info,
                "/P/Pdu/M5",
                "Blob: a 128-bit signal keeps its bytes but is not expanded",
            ),
            want(
                Severity::Warn,
                "/P/Serialized",
                "Serialized: serialized by a transformer chain, which is not read; signal skipped",
            ),
            want(
                Severity::Error,
                "/P/Pdu/M7",
                "unknown I-signal reference /P/Missing",
            ),
        ] {
            assert!(got.contains(&w), "missing {w:?} in {got:#?}");
        }
    }

    // SP-036: hostile numbers (a PDU LENGTH of 2^64 − 1, start positions far
    // past any PDU, ids wider than 16 bits) are diagnosed, never turned into
    // payload lengths or offsets a consumer would size buffers by.
    #[test]
    fn hostile_lengths_and_positions_are_bounded_sp_036() {
        let xml = r#"<AUTOSAR><AR-PACKAGES><AR-PACKAGE><SHORT-NAME>P</SHORT-NAME><ELEMENTS>
          <I-SIGNAL><SHORT-NAME>Far</SHORT-NAME><LENGTH>8</LENGTH></I-SIGNAL>
          <I-SIGNAL><SHORT-NAME>Near</SHORT-NAME><LENGTH>8</LENGTH></I-SIGNAL>
          <I-SIGNAL><SHORT-NAME>Wide</SHORT-NAME><LENGTH>18446744073709551615</LENGTH></I-SIGNAL>
          <I-SIGNAL-I-PDU><SHORT-NAME>Huge</SHORT-NAME><LENGTH>18446744073709551615</LENGTH><I-SIGNAL-TO-PDU-MAPPINGS>
            <I-SIGNAL-TO-I-PDU-MAPPING><SHORT-NAME>M1</SHORT-NAME><I-SIGNAL-REF>/P/Far</I-SIGNAL-REF><PACKING-BYTE-ORDER>MOST-SIGNIFICANT-BYTE-FIRST</PACKING-BYTE-ORDER><START-POSITION>18446744073709551615</START-POSITION></I-SIGNAL-TO-I-PDU-MAPPING>
            <I-SIGNAL-TO-I-PDU-MAPPING><SHORT-NAME>M2</SHORT-NAME><I-SIGNAL-REF>/P/Near</I-SIGNAL-REF><PACKING-BYTE-ORDER>MOST-SIGNIFICANT-BYTE-FIRST</PACKING-BYTE-ORDER><START-POSITION>7</START-POSITION></I-SIGNAL-TO-I-PDU-MAPPING>
            <I-SIGNAL-TO-I-PDU-MAPPING><SHORT-NAME>M3</SHORT-NAME><I-SIGNAL-REF>/P/Wide</I-SIGNAL-REF><START-POSITION>0</START-POSITION></I-SIGNAL-TO-I-PDU-MAPPING>
            <I-SIGNAL-TO-I-PDU-MAPPING><SHORT-NAME>M4</SHORT-NAME><I-SIGNAL-REF>/P/Huge</I-SIGNAL-REF><START-POSITION>0</START-POSITION></I-SIGNAL-TO-I-PDU-MAPPING>
          </I-SIGNAL-TO-PDU-MAPPINGS></I-SIGNAL-I-PDU>
          <SECURED-I-PDU><SHORT-NAME>Sec</SHORT-NAME><LENGTH>99999999999</LENGTH></SECURED-I-PDU>
          <PDU-TRIGGERING><SHORT-NAME>T</SHORT-NAME><I-PDU-REF>/P/Huge</I-PDU-REF></PDU-TRIGGERING>
          <PDU-TRIGGERING><SHORT-NAME>TS</SHORT-NAME><I-PDU-REF>/P/Sec</I-PDU-REF></PDU-TRIGGERING>
          <SO-CON-I-PDU-IDENTIFIER><SHORT-NAME>Id</SHORT-NAME><HEADER-ID>0x31008001</HEADER-ID><PDU-TRIGGERING-REF>/P/T</PDU-TRIGGERING-REF></SO-CON-I-PDU-IDENTIFIER>
          <SO-CON-I-PDU-IDENTIFIER><SHORT-NAME>IdS</SHORT-NAME><HEADER-ID>0x31008002</HEADER-ID><PDU-TRIGGERING-REF>/P/TS</PDU-TRIGGERING-REF></SO-CON-I-PDU-IDENTIFIER>
          <SO-CON-I-PDU-IDENTIFIER><SHORT-NAME>Big</SHORT-NAME><HEADER-ID>0x1FFFFFFFF</HEADER-ID><PDU-TRIGGERING-REF>/P/T</PDU-TRIGGERING-REF></SO-CON-I-PDU-IDENTIFIER>
          <SOMEIP-SERVICE-INTERFACE-DEPLOYMENT><SHORT-NAME>D</SHORT-NAME><SERVICE-INTERFACE-ID>0x3100</SERVICE-INTERFACE-ID><EVENT-DEPLOYMENTS>
            <SOMEIP-EVENT-DEPLOYMENT><SHORT-NAME>Wrapped</SHORT-NAME><EVENT-ID>0x10001</EVENT-ID></SOMEIP-EVENT-DEPLOYMENT>
          </EVENT-DEPLOYMENTS></SOMEIP-SERVICE-INTERFACE-DEPLOYMENT>
        </ELEMENTS></AR-PACKAGE></AR-PACKAGES></AUTOSAR>"#;
        let (c, ds) = from_arxml(xml).unwrap();
        let s = &c.services[0];
        let e = s.events.iter().find(|e| e.event_id == 0x8001).unwrap();
        // EVENT-ID 0x10001 is not event 0x0001.
        assert_eq!(e.name, "Huge");
        assert_eq!(layout(e), "Near@0:U8");
        assert_eq!((e.payload_length, e.layout_complete), (1, false));
        let sec = s.events.iter().find(|e| e.event_id == 0x8002).unwrap();
        assert_eq!(sec.payload_length, 0);
        for e in &s.events {
            for g in &e.signals {
                assert!(g.byte_offset + g.byte_len <= super::MAX_PDU_BYTES, "{g:?}");
            }
        }
        let text: Vec<String> = ds
            .iter()
            .map(|d| format!("{} {}", d.path, d.message))
            .collect();
        for want in [
            "/P/Huge Huge: LENGTH 18446744073709551615 is over the 1048576 bytes a message can carry; ignored",
            "/P/Huge/M1 Far: 8 bits from start position 18446744073709551615 run past the 1048576 bytes a message can carry; signal skipped",
            "/P/Sec Sec: LENGTH 99999999999 is over the 1048576 bytes a message can carry; ignored",
            "/P/Big PDU route without a valid HEADER-ID",
        ] {
            assert!(text.iter().any(|t| t == want), "missing {want} in {text:#?}");
        }
    }

    // SP-036: classic markers without any SOME/IP PDU route still say why
    // nothing was imported.
    #[test]
    fn classic_markers_without_routes_stay_loud_sp_036() {
        let xml = include_str!("../../../fixtures/arxml/classic-system-description.arxml");
        let error = from_arxml(xml).unwrap_err();
        assert_eq!(error.message, "ARXML import yielded zero services");
        assert_eq!(
            error.diagnostics,
            vec![Diagnostic {
                severity: Severity::Error,
                path: "/ClassicSystem/ClassicInstances".into(),
                message: "classic-platform System Description marker SERVICE-INSTANCE-COLLECTION-SET without a SOME/IP PDU route (HEADER-ID)".into(),
            }]
        );
    }

    // SC-010: eventgroups land in the model: from a deployment with their
    // events, from R4.0 event handlers with ids and names only.
    #[test]
    fn classic_eventgroups_come_from_deployments_and_event_handlers_sc_010() {
        let (c, _) = from_arxml(XML).unwrap();
        let groups = |sid: u16| {
            c.services
                .iter()
                .find(|s| s.service_id == sid)
                .unwrap()
                .eventgroups
                .iter()
                .map(|g| (g.eventgroup_id, g.name.clone(), g.event_ids.clone()))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            groups(0x2101),
            [(1, "BodyEvents".to_string(), vec![0x8001, 0x8002])]
        );
        assert_eq!(
            groups(0x2102),
            [
                (1, "EngineEvents".to_string(), vec![]),
                (2, "BatteryEvents".to_string(), vec![])
            ]
        );
    }
}
