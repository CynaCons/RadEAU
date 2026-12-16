//! SP-037: signal-based serialization of an adaptive SOME/IP event.
//!
//! An adaptive extract can deploy a SOME/IP event, or a field's notifier,
//! with `SERIALIZER` `SIGNAL-BASED` (on the `SOMEIP-EVENT-DEPLOYMENT` or the
//! field deployment's `NOTIFIER`, AUTOSAR R22-11 and later). The payload is
//! then not laid out by the SOME/IP serializer from the event's data type:
//! it is the bytes of an I-signal I-PDU, each element of the data at the bit
//! position, length and byte order of the I-signal it is mapped to.
//!
//! The link from the event to the PDU is a `SERVICE-INSTANCE-TO-SIGNAL-MAPPING`
//! whose `SERVICE-INSTANCE-REF` names an instance of the deployment:
//!
//! - its `SIGNAL-BASED-EVENT-ELEMENT-TO-I-SIGNAL-TRIGGERING-MAPPING`s (an
//!   event) or `SIGNAL-BASED-FIELD-TO-I-SIGNAL-TRIGGERING-MAPPING`s (a
//!   field, through `NOTIFIER-SIGNAL-TRIGGERING-REF`) map one element of the
//!   data (`DATA-PROTOTYPE-IN-SERVICE-INTERFACE-REF`: the event or field as
//!   root, then context and target elements) to an `I-SIGNAL-TRIGGERING`;
//! - that triggering names an `I-SIGNAL` (or an `I-SIGNAL-GROUP`), and the
//!   `I-SIGNAL-I-PDU` whose `I-SIGNAL-TO-I-PDU-MAPPING` places it is the
//!   payload.
//!
//! The PDU is laid out exactly as a classic one (SP-036): start positions,
//! lengths, packing byte order, base type and the compu method of the
//! I-signal or its system signal. A signal mapped from an element is named by
//! that element's path inside the event (`Speed`, `Wheel.Left`), the event's
//! own name when the whole event is one signal; other signals of the PDU (an
//! update bit, a counter) keep their I-signal name.
//!
//! A mapping alone does not make an event signal-based: signal-to-service
//! translation maps SOME/IP-serialized events to signals of another bus.
//! Only the explicit `SERIALIZER` does. Built on synthetic fixtures only.

use super::{
    all, child, classic, diag, own_name, text, ByteOrder, Compu, Diagnostic, Index, Node, Severity,
    Signal,
};
use std::collections::{HashMap, HashSet};

/// One element-to-I-signal mapping of a service instance.
struct ElementMap<'a> {
    /// Path of the service interface deployment of the mapped instance;
    /// `None` when the instance could not be followed (then it applies to
    /// every deployment of the event).
    deployment: Option<String>,
    /// Paths of the root (the event or field), context and target elements.
    chain: Vec<String>,
    /// Names of the context and target elements.
    names: Vec<String>,
    /// The I-signal or I-signal group the triggering names.
    signal: Option<&'a Node>,
}

/// The signal-based mappings of an extract.
pub(super) struct SignalMaps<'a> {
    /// I-signal or I-signal group path to the I-signal I-PDUs placing it.
    carriers: HashMap<String, Vec<&'a Node>>,
    entries: Vec<ElementMap<'a>>,
}

/// Looks a reference up without a diagnostic for a miss (the importer
/// reports unresolved references where it uses them).
fn quiet<'a>(idx: &Index<'a>, r: &str, owner: &Node) -> Option<&'a Node> {
    idx.resolve(r, "", owner, &mut Vec::new())
}

pub(super) fn signal_maps<'a>(
    root: &'a Node,
    idx: &Index<'a>,
    ds: &mut Vec<Diagnostic>,
) -> SignalMaps<'a> {
    let mut carriers: HashMap<String, Vec<&'a Node>> = HashMap::new();
    let mut pdus = Vec::new();
    all(root, "I-SIGNAL-I-PDU", &mut pdus);
    for p in pdus {
        let mut maps = Vec::new();
        all(p, "I-SIGNAL-TO-I-PDU-MAPPING", &mut maps);
        for m in maps {
            for tag in ["I-SIGNAL-REF", "I-SIGNAL-GROUP-REF"] {
                if let Some(s) = text(m, tag).and_then(|r| quiet(idx, &r, m)) {
                    let v = carriers.entry(s.path.clone()).or_default();
                    if !v.iter().any(|x| std::ptr::eq(*x, p)) {
                        v.push(p);
                    }
                }
            }
        }
    }
    let mut entries = Vec::new();
    let mut sets = Vec::new();
    all(root, "SERVICE-INSTANCE-TO-SIGNAL-MAPPING", &mut sets);
    for s in sets {
        let deployment = text(s, "SERVICE-INSTANCE-REF")
            .and_then(|r| idx.resolve(&r, "service instance", s, ds))
            .and_then(|i| {
                text(i, "SERVICE-INTERFACE-DEPLOYMENT-REF")
                    .and_then(|r| idx.resolve(&r, "deployment", i, ds))
            })
            .map(|d| d.path.clone());
        let mut maps = Vec::new();
        all(
            s,
            "SIGNAL-BASED-EVENT-ELEMENT-TO-I-SIGNAL-TRIGGERING-MAPPING",
            &mut maps,
        );
        all(
            s,
            "SIGNAL-BASED-FIELD-TO-I-SIGNAL-TRIGGERING-MAPPING",
            &mut maps,
        );
        for m in maps {
            let Some(dref) = child(m, "DATA-PROTOTYPE-IN-SERVICE-INTERFACE-REF") else {
                diag(
                    ds,
                    Severity::Error,
                    m,
                    "mapping without DATA-PROTOTYPE-IN-SERVICE-INTERFACE-REF",
                );
                continue;
            };
            // Root first, then contexts in order, then the target, whatever
            // order the IREF writes them in.
            let mut roots = Vec::new();
            let mut contexts = Vec::new();
            let mut targets = Vec::new();
            let mut stack = vec![dref];
            while let Some(n) = stack.pop() {
                stack.extend(n.children.iter().rev());
                match n.name.as_str() {
                    "ROOT-DATA-PROTOTYPE-REF" => roots.push(n),
                    "CONTEXT-DATA-PROTOTYPE-REF" => contexts.push(n),
                    "TARGET-DATA-PROTOTYPE-REF" => targets.push(n),
                    _ => {}
                }
            }
            let mut chain = Vec::new();
            let mut names = Vec::new();
            let mut ok = true;
            for (i, r) in roots
                .iter()
                .take(1)
                .chain(contexts.iter())
                .chain(targets.iter().take(1))
                .enumerate()
            {
                match idx.resolve(r.text.trim(), "data prototype", m, ds) {
                    Some(n) => {
                        if i > 0 {
                            names.push(own_name(n).unwrap_or_default());
                        }
                        chain.push(n.path.clone());
                    }
                    None => ok = false,
                }
            }
            if !ok || roots.is_empty() {
                if roots.is_empty() {
                    diag(
                        ds,
                        Severity::Error,
                        m,
                        "mapping without ROOT-DATA-PROTOTYPE-REF",
                    );
                }
                continue;
            }
            // A target that is the root itself names the whole event.
            if chain.len() == 2 && chain[0] == chain[1] {
                chain.pop();
                names.clear();
            }
            let signal =
                match text(m, "I-SIGNAL-TRIGGERING-REF")
                    .or_else(|| text(m, "NOTIFIER-SIGNAL-TRIGGERING-REF"))
                {
                    Some(r) => idx.resolve(&r, "I-signal triggering", m, ds).and_then(|t| {
                        match text(t, "I-SIGNAL-REF").or_else(|| text(t, "I-SIGNAL-GROUP-REF")) {
                            Some(r) => idx.resolve(&r, "I-signal", t, ds),
                            None => {
                                diag(
                                    ds,
                                    Severity::Error,
                                    t,
                                    "I-signal triggering without I-SIGNAL-REF",
                                );
                                None
                            }
                        }
                    }),
                    None => {
                        diag(
                            ds,
                            Severity::Error,
                            m,
                            "mapping without I-SIGNAL-TRIGGERING-REF",
                        );
                        None
                    }
                };
            entries.push(ElementMap {
                deployment: deployment.clone(),
                chain,
                names,
                signal,
            });
        }
    }
    SignalMaps { carriers, entries }
}

impl SignalMaps<'_> {
    /// The I-signal I-PDUs some mapping reaches (they are payloads, not PDUs
    /// left out of the catalog).
    pub(super) fn claimed(&self) -> HashSet<*const Node> {
        self.entries
            .iter()
            .filter_map(|e| e.signal)
            .filter_map(|s| self.carriers.get(&s.path))
            .flatten()
            .map(|p| *p as *const Node)
            .collect()
    }
}

/// The payload of a signal-based event or field notifier: its signals, the
/// PDU length, whether every mapping was read and the PDU's name. `Err`
/// says why there is no PDU.
pub(super) struct Built {
    pub signals: Vec<Signal>,
    pub length: usize,
    pub complete: bool,
    pub pdu: String,
    pub order: ByteOrder,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn layout(
    maps: &SignalMaps<'_>,
    deployment: &str,
    proto_path: &str,
    proto_name: &str,
    owner: &Node,
    idx: &Index<'_>,
    compus: &HashMap<String, Compu>,
    ds: &mut Vec<Diagnostic>,
) -> Result<Built, String> {
    let mine: Vec<&ElementMap> = maps
        .entries
        .iter()
        .filter(|e| e.chain.first().map(String::as_str) == Some(proto_path))
        .filter(|e| e.deployment.as_deref().is_none_or(|d| d == deployment))
        .collect();
    if mine.is_empty() {
        return Err(format!(
            "{proto_name}: SERIALIZER is SIGNAL-BASED but no SERVICE-INSTANCE-TO-SIGNAL-MAPPING maps it to an I-signal; the event has no signals"
        ));
    }
    // The PDU carrying most of the mapped signals is the payload.
    let mut votes: Vec<(&Node, usize)> = Vec::new();
    for e in &mine {
        for p in e
            .signal
            .and_then(|s| maps.carriers.get(&s.path))
            .into_iter()
            .flatten()
        {
            match votes.iter_mut().find(|(x, _)| std::ptr::eq(*x, *p)) {
                Some(v) => v.1 += 1,
                None => votes.push((p, 1)),
            }
        }
    }
    let Some(&(pdu, _)) = votes.iter().max_by_key(|(_, n)| *n) else {
        return Err(format!(
            "{proto_name}: SERIALIZER is SIGNAL-BASED but no I-SIGNAL-I-PDU places the I-signals it is mapped to; the event has no signals"
        ));
    };
    let pdu_name = own_name(pdu).unwrap_or_default();
    if votes.len() > 1 {
        diag(
            ds,
            Severity::Warn,
            owner,
            format!(
                "{proto_name}: its I-signals are placed in {} PDUs; {pdu_name} is the payload",
                votes.len()
            ),
        );
    }
    let (mut signals, length, complete, sources) = classic::pdu_layout_from(pdu, idx, compus, ds);
    let mut named = 0;
    for (s, src) in signals.iter_mut().zip(&sources) {
        if let Some(e) = mine
            .iter()
            .find(|e| e.signal.is_some_and(|x| &x.path == src))
        {
            s.name = if e.names.is_empty() {
                proto_name.to_string()
            } else {
                e.names.join(".")
            };
            named += 1;
        }
    }
    let unplaced = mine
        .iter()
        .filter(|e| e.signal.is_some_and(|x| x.name == "I-SIGNAL"))
        .filter(|e| !sources.contains(&e.signal.unwrap().path))
        .count();
    if unplaced > 0 {
        diag(
            ds,
            Severity::Warn,
            owner,
            format!("{proto_name}: {unplaced} mapped I-signal(s) are not in {pdu_name}; their elements are not decoded"),
        );
    }
    diag(
        ds,
        Severity::Info,
        owner,
        format!(
            "{proto_name}: signal-based payload {pdu_name}, {length} bytes, {} signals ({named} from mapped elements)",
            signals.len()
        ),
    );
    let order = signals.first().map(|s| s.byte_order).unwrap_or_default();
    Ok(Built {
        signals,
        length,
        complete,
        pdu: pdu_name,
        order,
    })
}

#[cfg(test)]
mod tests {
    use crate::*;

    const XML: &str = include_str!("../../../fixtures/arxml/adaptive-signal-based.arxml");

    /// Packs `value` into `pdu` at an AUTOSAR start position, bit by bit,
    /// independent of the importer: Intel runs from the LSB at `start`
    /// upwards; Motorola from the MSB at `start` down a byte, then on to bit
    /// 7 of the next byte.
    fn pack(pdu: &mut [u8], start: usize, len: usize, motorola: bool, value: u64) {
        let mut p = start;
        for i in 0..len {
            let bit = if motorola { len - 1 - i } else { i };
            if value >> bit & 1 == 1 {
                pdu[p / 8] |= 1 << (p % 8);
            } else {
                pdu[p / 8] &= !(1 << (p % 8));
            }
            p = if !motorola {
                p + 1
            } else if p.is_multiple_of(8) {
                p + 15
            } else {
                p - 1
            };
        }
    }

    fn rows(c: &Catalog, eid: u16, payload: &[u8]) -> Vec<(String, f64, String)> {
        decode(&c.event(0x4321, eid).unwrap().signals, payload)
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

    // SP-037: an event deployed SIGNAL-BASED is laid out from the PDU its
    // elements are mapped to; the SOME/IP-serialized event next to it is not.
    #[test]
    fn signal_based_event_is_laid_out_from_its_pdu_sp_037() {
        let (c, ds) = from_arxml(XML).unwrap();
        let s = &c.services[0];
        assert_eq!((s.service_id, s.instance_id), (0x4321, 1));
        let e = c.event(0x4321, 0x8001).unwrap();
        assert_eq!(e.pdu.as_deref(), Some("VehicleStatePdu"));
        assert_eq!((e.payload_length, e.layout_complete), (10, true));
        let names: Vec<&str> = e.signals.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "Speed",
                "Gear",
                "Climate.Temp",
                "Accel",
                "DoorOpen",
                "VehicleState_UB",
                "Odometer"
            ]
        );
        let speed = &e.signals[0];
        assert_eq!(
            (
                speed.byte_offset,
                speed.byte_len,
                speed.byte_order,
                speed.bits
            ),
            (0, 2, ByteOrder::Little, None)
        );
        let temp = &e.signals[2];
        assert_eq!(
            (temp.byte_offset, temp.byte_len, temp.byte_order),
            (4, 2, ByteOrder::Big)
        );
        assert_eq!(temp.bits.map(|b| (b.bit_offset, b.bit_len)), Some((0, 12)));
        // The SOME/IP-serialized event keeps the data type layout.
        let st = c.event(0x4321, 0x8002).unwrap();
        assert_eq!(st.pdu, None);
        assert_eq!(st.signals[0].name, "Code");
        assert_eq!(rows(&c, 0x8002, &[0x01, 0x02]), v(&[("Code", 258.0, "")]));
        // A field notifier mapped as a whole is named by the field.
        let f = c.event(0x4321, 0x8003).unwrap();
        assert_eq!(f.kind, EventKind::FieldNotifier);
        assert_eq!(f.pdu.as_deref(), Some("DriveModePdu"));
        assert_eq!(rows(&c, 0x8003, &[0x02]), v(&[("DriveMode", 2.0, "Sport")]));
        // Signal-based without a mapping: said, and no guessed layout.
        let u = c.event(0x4321, 0x8004).unwrap();
        assert!(u.signals.is_empty() && !u.layout_complete && u.pdu.is_none());
        let msgs: Vec<(Severity, &str)> = ds
            .iter()
            .map(|d| (d.severity, d.message.as_str()))
            .collect();
        assert!(msgs.contains(&(
            Severity::Warn,
            "Unmapped: SERIALIZER is SIGNAL-BASED but no SERVICE-INSTANCE-TO-SIGNAL-MAPPING maps it to an I-signal; the event has no signals"
        )), "{msgs:#?}");
        assert!(msgs.contains(&(
            Severity::Info,
            "VehicleState: signal-based payload VehicleStatePdu, 10 bytes, 7 signals (6 from mapped elements)"
        )));
        // The PDUs are payloads, not stray classic sections.
        assert!(
            !msgs
                .iter()
                .any(|(_, m)| m.contains("classic-platform")
                    || m.contains("without a SOME/IP route")),
            "{msgs:#?}"
        );
        assert_eq!(c.services[0].methods.len(), 1);
    }

    // SP-037: decoded values equal the ones packed by hand (bytes worked out
    // bit by bit from the start positions in the fixture's header comment).
    #[test]
    fn signal_based_payload_decodes_bit_positions_byte_orders_and_compu_sp_037() {
        let (c, _) = from_arxml(XML).unwrap();
        let payload = [0x39, 0x30, 0xC0, 0x00, 0x2A, 0x5F, 0x9F, 0x00, 0x12, 0x34];
        assert_eq!(
            rows(&c, 0x8001, &payload),
            v(&[
                ("Speed", 123.45, "km/h"),
                ("Gear", 3.0, "D"),
                ("Climate.Temp", 27.7, "degC"),
                ("Accel", -0.25, "m/s2"),
                ("DoorOpen", 1.0, ""),
                ("VehicleState_UB", 1.0, ""),
                ("Odometer", 4660.0, "km"),
            ])
        );
        // The time-series path agrees, and a short payload drops only the
        // signals it does not carry.
        let e = c.event(0x4321, 0x8001).unwrap();
        assert_eq!(decode_scaled(&e.signals[3], &payload), Some(-0.25));
        let short: Vec<String> = decode(&e.signals, &payload[..6])
            .into_iter()
            .map(|d| d.name)
            .collect();
        assert_eq!(short, ["Speed", "Gear", "Climate.Temp"]);
    }

    // SP-037: every raw value of every signal survives an independent
    // Intel/Motorola bit packer, signed values included.
    #[test]
    fn signal_based_decode_matches_an_independent_packer_sp_037() {
        let (c, _) = from_arxml(XML).unwrap();
        let e = c.event(0x4321, 0x8001).unwrap();
        // (start, length, motorola, signed) per signal, from the fixture.
        let spec = [
            (0, 16, false, false),
            (22, 3, false, false),
            (39, 12, true, false),
            (43, 10, true, true),
            (49, 1, false, false),
            (48, 1, false, false),
            (71, 16, true, false),
        ];
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        for _ in 0..500 {
            let mut pdu = [0u8; 10];
            let mut raws = Vec::new();
            for &(start, len, moto, _) in &spec {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                let raw = seed & ((1u64 << len) - 1);
                pack(&mut pdu, start, len, moto, raw);
                raws.push(raw);
            }
            let got = decode(&e.signals, &pdu);
            for (i, &(_, len, _, signed)) in spec.iter().enumerate() {
                let want = if signed && raws[i] >> (len - 1) == 1 {
                    raws[i] as i64 - (1i64 << len)
                } else {
                    raws[i] as i64
                };
                let raw = match got[i].raw_dec.as_str() {
                    "true" => "1",
                    "false" => "0",
                    x => x,
                };
                assert_eq!(raw, want.to_string(), "{} in {pdu:02X?}", e.signals[i].name);
            }
        }
    }

    // SP-037: only the explicit SERIALIZER switches the layout; a mapping
    // for another deployment's instance does not apply.
    #[test]
    fn mapping_alone_or_for_another_instance_does_not_apply_sp_037() {
        let plain = XML.replacen("<SERIALIZER>SIGNAL-BASED</SERIALIZER>", "", 1);
        let (c, _) = from_arxml(&plain).unwrap();
        let e = c.event(0x4321, 0x8001).unwrap();
        assert_eq!(e.pdu, None);
        assert_eq!(e.signals[0].name, "Speed");
        assert_eq!(
            (e.signals[0].byte_order, e.signals[1].byte_offset),
            (ByteOrder::Big, 2)
        );

        let other = XML.replace(
            "<SERVICE-INSTANCE-REF DEST=\"PROVIDED-SOMEIP-SERVICE-INSTANCE\">/Body/Instances/BodyInfo_Gateway</SERVICE-INSTANCE-REF>",
            "<SERVICE-INSTANCE-REF DEST=\"PROVIDED-SOMEIP-SERVICE-INSTANCE\">/Body/Instances/Other</SERVICE-INSTANCE-REF>",
        )
        .replace(
            "</PROVIDED-SOMEIP-SERVICE-INSTANCE>",
            "</PROVIDED-SOMEIP-SERVICE-INSTANCE><PROVIDED-SOMEIP-SERVICE-INSTANCE><SHORT-NAME>Other</SHORT-NAME><SERVICE-INTERFACE-DEPLOYMENT-REF DEST=\"SOMEIP-SERVICE-INTERFACE-DEPLOYMENT\">/Body/Deployments/Elsewhere</SERVICE-INTERFACE-DEPLOYMENT-REF><SERVICE-INSTANCE-ID>2</SERVICE-INSTANCE-ID></PROVIDED-SOMEIP-SERVICE-INSTANCE>",
        )
        .replace(
            "</SOMEIP-SERVICE-INTERFACE-DEPLOYMENT>",
            "</SOMEIP-SERVICE-INTERFACE-DEPLOYMENT><SOMEIP-SERVICE-INTERFACE-DEPLOYMENT><SHORT-NAME>Elsewhere</SHORT-NAME><SERVICE-INTERFACE-REF DEST=\"SERVICE-INTERFACE\">/Body/ServiceInterfaces/BodyInfo</SERVICE-INTERFACE-REF><SERVICE-INTERFACE-ID>0x4322</SERVICE-INTERFACE-ID></SOMEIP-SERVICE-INTERFACE-DEPLOYMENT>",
        );
        let (c, ds) = from_arxml(&other).unwrap();
        let e = c.event(0x4321, 0x8001).unwrap();
        assert!(e.signals.is_empty() && e.pdu.is_none());
        assert!(ds.iter().any(|d| d.severity == Severity::Warn
            && d.message
                .starts_with("VehicleState: SERIALIZER is SIGNAL-BASED but no")));
    }

    // SP-037: broken links are diagnosed per element, never a panic or a
    // guessed layout.
    #[test]
    fn broken_signal_based_links_are_diagnosed_sp_037() {
        let broken = XML
            .replace("/Body/Topology/BodyEth/BodyChannel/T_Odometer", "/Body/Topology/BodyEth/BodyChannel/T_Missing")
            .replace(
                "<I-SIGNAL-TRIGGERING><SHORT-NAME>T_DriveMode</SHORT-NAME><I-SIGNAL-REF DEST=\"I-SIGNAL\">/Body/Signals/DriveMode_Notif</I-SIGNAL-REF></I-SIGNAL-TRIGGERING>",
                "<I-SIGNAL-TRIGGERING><SHORT-NAME>T_DriveMode</SHORT-NAME></I-SIGNAL-TRIGGERING>",
            );
        let (c, ds) = from_arxml(&broken).unwrap();
        // Odometer's element lost its signal: the PDU still decodes it, under
        // the I-signal's own name.
        let e = c.event(0x4321, 0x8001).unwrap();
        assert_eq!(e.signals[6].name, "VehicleState_Odometer");
        let f = c.event(0x4321, 0x8003).unwrap();
        assert!(f.signals.is_empty());
        let msgs: Vec<&str> = ds.iter().map(|d| d.message.as_str()).collect();
        assert!(msgs.iter().any(|m| m.contains("T_Missing")), "{msgs:#?}");
        assert!(
            msgs.contains(&"I-signal triggering without I-SIGNAL-REF"),
            "{msgs:#?}"
        );
        assert!(msgs.contains(&"DriveMode: SERIALIZER is SIGNAL-BASED but no I-SIGNAL-I-PDU places the I-signals it is mapped to; the event has no signals"), "{msgs:#?}");
    }
}
