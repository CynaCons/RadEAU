//! DBC import (CN-020 to CN-022): messages by CAN identifier, with their
//! signals in the shared [`Signal`] model.

use std::collections::{BTreeMap, HashMap, HashSet};

use can_dbc::{
    AttributeValue, ByteOrder as DbcOrder, Comment, Dbc, MessageId, MultiplexIndicator,
    SignalExtendedValueType, ValueDescription, ValueType,
};

use crate::{
    BaseType, BitSlice, BusMessage, ByteOrder, Diagnostic, FrameDb, FrameDbKind, ImportError, Mux,
    Severity, Signal,
};

/// The pseudo message DBC editors keep unassigned signals in.
const INDEPENDENT_SIGNALS: u32 = 0xC000_0000;

/// UTF-8, or Windows-1252 when the bytes are not valid UTF-8 (CN-021).
pub fn decode_dbc_text(bytes: &[u8]) -> String {
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    if let Ok(text) = std::str::from_utf8(bytes) {
        return text.to_string();
    }
    // Windows-1252 is Latin-1 except for 0x80..=0x9F.
    const HIGH: &str = "€\u{81}‚ƒ„…†‡ˆ‰Š‹Œ\u{8D}Ž\u{8F}\u{90}‘’“”•–—˜™š›œ\u{9D}žŸ";
    let high: Vec<char> = HIGH.chars().collect();
    bytes
        .iter()
        .map(|&b| match b {
            0x80..=0x9F => high[usize::from(b - 0x80)],
            _ => char::from(b),
        })
        .collect()
}

struct Report(Vec<Diagnostic>);

impl Report {
    fn add(&mut self, path: impl Into<String>, message: impl Into<String>) {
        self.0.push(Diagnostic {
            severity: Severity::Warn,
            path: path.into(),
            message: message.into(),
        });
    }
}

/// Imports one DBC file as a frame database called `name`. A signal or
/// message that is wrong is a diagnostic and the rest loads (CN-022); a file
/// with no usable message is refused.
pub fn from_dbc_bytes(name: &str, bytes: &[u8]) -> Result<(FrameDb, Vec<Diagnostic>), ImportError> {
    let text = decode_dbc_text(bytes);
    let dbc = Dbc::try_from(text.as_str())
        .map_err(|e| ImportError::new(format!("not a readable DBC file: {e}")))?;
    let mut report = Report(Vec::new());
    let mut messages: Vec<BusMessage> = Vec::new();
    let mut seen = HashSet::new();
    for message in &dbc.messages {
        let id = message.id.raw();
        if id == INDEPENDENT_SIGNALS {
            continue;
        }
        if !seen.insert(id) {
            report.add(
                &message.name,
                format!(
                    "identifier {} is already used; message skipped",
                    id_text(id)
                ),
            );
            continue;
        }
        if message.size > 64 {
            report.add(
                &message.name,
                format!("length {} exceeds 64 bytes; message skipped", message.size),
            );
            continue;
        }
        messages.push(convert(&dbc, message, &mut report));
    }
    if messages.is_empty() {
        return Err(ImportError::with_diagnostics(
            "no usable message in this DBC file",
            report.0,
        ));
    }
    let db = FrameDb {
        id: 0,
        name: name.to_string(),
        source: String::new(),
        kind: FrameDbKind::Dbc,
        channels: None,
        nodes: dbc.nodes.iter().map(|n| n.0.clone()).collect(),
        messages,
    };
    Ok((db, report.0))
}

fn id_text(raw: u32) -> String {
    if raw & 0x8000_0000 != 0 {
        format!("0x{:08X}", raw & 0x1FFF_FFFF)
    } else {
        format!("0x{raw:03X}")
    }
}

fn number(value: &AttributeValue) -> Option<u64> {
    match value {
        AttributeValue::Uint(v) => Some(*v),
        AttributeValue::Int(v) => u64::try_from(*v).ok(),
        AttributeValue::Double(v) if *v >= 0.0 => Some(v.round() as u64),
        _ => None,
    }
}

/// `VFrameFormat` marks CAN FD messages of up to 8 bytes.
fn fd_format(dbc: &Dbc, id: MessageId) -> bool {
    let value = dbc.message_attribute(id, "VFrameFormat").or_else(|| {
        dbc.attribute_defaults
            .iter()
            .find(|a| a.name == "VFrameFormat")
            .map(|a| &a.value)
    });
    match value {
        Some(AttributeValue::String(s)) => s.ends_with("_FD"),
        // As an enum index: 14 and 15 are the FD formats.
        Some(v) => matches!(number(v), Some(14 | 15)),
        None => false,
    }
}

fn convert(dbc: &Dbc, message: &can_dbc::Message, report: &mut Report) -> BusMessage {
    let id = message.id;
    let length = message.size as usize;
    let cycle = dbc
        .message_attribute(id, "GenMsgCycleTime")
        .or_else(|| {
            dbc.attribute_defaults
                .iter()
                .find(|a| a.name == "GenMsgCycleTime")
                .map(|a| &a.value)
        })
        .and_then(number)
        .filter(|&ms| ms > 0)
        .and_then(|ms| u32::try_from(ms).ok());

    // Each signal without its multiplexing condition first.
    let mut plain: HashMap<&str, Signal> = HashMap::new();
    for s in &message.signals {
        match layout(dbc, id, s, length) {
            Ok(signal) => {
                if plain.insert(s.name.as_str(), signal).is_some() {
                    report.add(
                        format!("{}.{}", message.name, s.name),
                        "the signal name is used twice; the last one counts",
                    );
                }
            }
            Err(why) => report.add(format!("{}.{}", message.name, s.name), why),
        }
    }
    let mut signals = Vec::new();
    let mut done = HashSet::new();
    for s in &message.signals {
        if !plain.contains_key(s.name.as_str()) || !done.insert(s.name.as_str()) {
            continue;
        }
        match multiplexed(dbc, message, &plain, &s.name, &mut Vec::new()) {
            Ok(signal) => signals.push(signal),
            Err(why) => report.add(format!("{}.{}", message.name, s.name), why),
        }
    }
    let signal_comments = dbc
        .comments
        .iter()
        .filter_map(|c| match c {
            Comment::Signal {
                message_id,
                name,
                comment,
            } if *message_id == id => Some((name.clone(), comment.clone())),
            _ => None,
        })
        .collect::<BTreeMap<_, _>>();
    BusMessage {
        frame: id.raw(),
        name: message.name.clone(),
        length: length as u8,
        fd: length > 8 || fd_format(dbc, id),
        cycle_ms: cycle,
        sender: message
            .transmitter
            .as_ref()
            .filter(|t| t.as_str() != "Vector__XXX")
            .cloned(),
        comment: dbc.message_comment(id).map(str::to_string),
        signals,
        signal_comments,
    }
}

/// Where the signal sits and how it reads. Intel start bits count from the
/// least significant bit; Motorola start bits name the most significant one.
fn layout(dbc: &Dbc, id: MessageId, s: &can_dbc::Signal, length: usize) -> Result<Signal, String> {
    if !(1..=64).contains(&s.size) || s.start_bit >= 512 {
        return Err(format!(
            "start bit {} with {} bits is not a CAN signal",
            s.start_bit, s.size
        ));
    }
    let (order, bit_offset) = match s.byte_order {
        DbcOrder::LittleEndian => (ByteOrder::Little, s.start_bit % 8),
        DbcOrder::BigEndian => (ByteOrder::Big, 7 - s.start_bit % 8),
    };
    let (bits, span) = BitSlice::new(order, bit_offset as u8, s.size as u8);
    let byte_offset = (s.start_bit / 8) as usize;
    if byte_offset + span > length {
        return Err(format!("lies outside the {length} bytes of its message"));
    }
    let base = match dbc.extended_value_type_for_signal(id, &s.name) {
        Some(SignalExtendedValueType::IEEEfloat32Bit) if s.size == 32 => BaseType::F32,
        Some(SignalExtendedValueType::IEEEdouble64bit) if s.size == 64 => BaseType::F64,
        Some(SignalExtendedValueType::IEEEfloat32Bit) => {
            return Err("a float signal must have 32 bits".into())
        }
        Some(SignalExtendedValueType::IEEEdouble64bit) => {
            return Err("a double signal must have 64 bits".into())
        }
        _ if s.value_type == ValueType::Signed => BaseType::I64,
        _ => BaseType::U64,
    };
    let value_table = dbc
        .value_descriptions
        .iter()
        .filter_map(|v| match v {
            ValueDescription::Signal {
                message_id,
                name,
                value_descriptions,
            } if *message_id == id && *name == s.name => Some(value_descriptions),
            _ => None,
        })
        .flatten()
        .map(|d| (d.id, d.description.clone()))
        .collect();
    Ok(Signal {
        name: s.name.clone(),
        byte_offset,
        byte_len: span,
        base,
        byte_order: order,
        factor: s.factor,
        offset: s.offset,
        unit: s.unit.clone(),
        value_table,
        bitfield: Vec::new(),
        bits: Some(bits),
        steps: Vec::new(),
        mux: None,
    })
}

/// The signal `name` with its condition: the `SG_MUL_VAL_` line if there is
/// one, else the message's one multiplexer and the value after `m`.
fn multiplexed(
    dbc: &Dbc,
    message: &can_dbc::Message,
    plain: &HashMap<&str, Signal>,
    name: &str,
    path: &mut Vec<String>,
) -> Result<Signal, String> {
    let signal = plain
        .get(name)
        .ok_or_else(|| format!("its multiplexer {name} is not a usable signal"))?;
    let Some(source) = message.signals.iter().find(|s| s.name == name) else {
        return Ok(signal.clone());
    };
    let value = match source.multiplexer_indicator {
        MultiplexIndicator::MultiplexedSignal(v)
        | MultiplexIndicator::MultiplexorAndMultiplexedSignal(v) => v,
        MultiplexIndicator::Multiplexor | MultiplexIndicator::Plain => return Ok(signal.clone()),
    };
    if path.iter().any(|p| p == name) {
        return Err("the multiplexers form a loop".into());
    }
    path.push(name.to_string());
    let extended = dbc
        .extended_multiplex
        .iter()
        .find(|m| m.message_id == message.id && m.signal_name == name);
    let (selector, ranges) = match extended {
        Some(m) => (
            m.multiplexor_signal_name.clone(),
            m.mappings
                .iter()
                .map(|r| (r.min_value, r.max_value))
                .collect(),
        ),
        None => {
            let mut switches = message
                .signals
                .iter()
                .filter(|s| s.multiplexer_indicator == MultiplexIndicator::Multiplexor);
            match (switches.next(), switches.next()) {
                (Some(switch), None) => (switch.name.clone(), vec![(value, value)]),
                _ => return Err("no single multiplexer selects it".into()),
            }
        }
    };
    let selector = multiplexed(dbc, message, plain, &selector, path)?;
    path.pop();
    Ok(Signal {
        mux: Some(Mux {
            selector: Box::new(selector),
            ranges,
        }),
        ..signal.clone()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{decode, decode_scaled, Catalog};

    fn fixture(name: &str) -> Vec<u8> {
        std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../fixtures/can")
                .join(name),
        )
        .expect("fixture")
    }

    fn database(name: &str) -> FrameDb {
        let (db, diagnostics) = from_dbc_bytes(name, &fixture(name)).expect("import");
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        db
    }

    #[test]
    fn cn_021_messages_signals_and_text_come_through() {
        let db = database("vehicle-chassis.dbc");
        assert_eq!(db.messages.len(), 9);
        assert!(db.nodes.contains(&"Gateway".to_string()));
        let catalog = Catalog {
            databases: vec![db],
            ..Catalog::default()
        };
        let (_, motion) = catalog.message(0, 0x100).expect("VehicleMotion");
        assert_eq!((motion.name.as_str(), motion.length), ("VehicleMotion", 8));
        assert!(motion.cycle_ms.is_some());
        // Windows-1252 text.
        assert!(motion.signals.iter().any(|s| s.unit == "m/s²"));
        assert!(catalog.message(0, 0x8000_0000 | 0x1ABC_DE01).is_some());
        let fd = database("vehicle-powertrain-fd.dbc");
        assert!(fd.messages.iter().any(|m| m.fd && m.length == 64));
    }

    /// CN-021.
    #[test]
    fn cn_021_every_message_and_signal_equals_cantools() {
        let fields: Vec<serde_json::Value> =
            serde_json::from_slice(&fixture("dbc-fields.json")).expect("fields");
        let files = ["vehicle-chassis", "vehicle-powertrain-fd"];
        let databases = files.map(|name| database(&format!("{name}.dbc")));
        assert_eq!(
            fields.len(),
            databases.iter().map(|d| d.messages.len()).sum::<usize>()
        );
        for want in &fields {
            let db = want["db"].as_str().unwrap();
            let at = files.iter().position(|f| f.ends_with(db)).expect(db);
            let id = u32::try_from(want["id"].as_u64().unwrap()).unwrap();
            let frame = id
                | if want["extended"] == true {
                    0x8000_0000
                } else {
                    0
                };
            let message = databases[at]
                .messages
                .iter()
                .find(|m| m.frame == frame)
                .unwrap_or_else(|| panic!("{want}"));
            let name = &message.name;
            assert_eq!(want["name"], name.as_str());
            assert_eq!(want["length"], u64::from(message.length), "{name}");
            assert_eq!(want["fd"], message.fd, "{name}");
            assert_eq!(want["sender"].as_str(), message.sender.as_deref(), "{name}");
            let cycle = want["cycle"].as_u64().filter(|&c| c > 0);
            assert_eq!(cycle, message.cycle_ms.map(u64::from), "{name}");
            let text = |c: Option<&str>| c.unwrap_or_default().to_string();
            assert_eq!(
                text(want["comment"].as_str()),
                text(message.comment.as_deref()),
                "{name}"
            );
            let signals = want["signals"].as_array().unwrap();
            assert_eq!(signals.len(), message.signals.len(), "{name}");
            for want in signals {
                let signal = message
                    .signals
                    .iter()
                    .find(|s| want["name"] == s.name.as_str())
                    .unwrap_or_else(|| panic!("{name}: {want}"));
                let of = format!("{name}.{}", signal.name);
                if let Some(bits) = signal.bits {
                    assert_eq!(want["bits"], u64::from(bits.bit_len), "{of}");
                } else {
                    assert_eq!(want["bits"], signal.byte_len as u64 * 8, "{of}");
                }
                assert_eq!(want["factor"].as_f64(), Some(signal.factor), "{of}");
                assert_eq!(want["offset"].as_f64(), Some(signal.offset), "{of}");
                assert_eq!(want["unit"], signal.unit.as_str(), "{of}");
                let choices: std::collections::BTreeMap<i64, String> = want["choices"]
                    .as_object()
                    .unwrap()
                    .iter()
                    .map(|(k, v)| (k.parse().unwrap(), v.as_str().unwrap().to_string()))
                    .collect();
                assert_eq!(choices, signal.value_table, "{of}");
            }
        }
    }

    /// CN-022.
    #[test]
    fn cn_022_each_planted_error_is_a_diagnostic_and_the_rest_loads() {
        let (db, diagnostics) = from_dbc_bytes("broken", &fixture("broken.dbc")).expect("import");
        let paths: Vec<&str> = diagnostics.iter().map(|d| d.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "TooShort.Outside",
                "DuplicateIdentifier",
                "UnknownMultiplexer.Orphan",
                "MultiplexerLoop.Left",
                "MultiplexerLoop.Right"
            ]
        );
        let names: Vec<String> = db
            .messages
            .iter()
            .flat_map(|m| {
                m.signals
                    .iter()
                    .map(move |s| format!("{}.{}", m.name, s.name))
            })
            .collect();
        assert_eq!(
            names,
            [
                "Good.Fine",
                "TooShort.Inside",
                "First.Kept",
                "UnknownMultiplexer.Selector",
                "MultiplexerLoop.Plain",
                "AlsoGood.Value"
            ]
        );
        assert!(from_dbc_bytes("empty", b"VERSION \"\"\n\nBS_:\n\nBU_:\n").is_err());
        assert!(from_dbc_bytes("noise", &fixture("garbage.log")).is_err());
    }

    /// CN-023: every vector of cantools, raw and physical, and no value for a
    /// signal the multiplexer does not select.
    #[test]
    fn cn_023_values_equal_cantools_on_every_vector() {
        let vectors: serde_json::Value =
            serde_json::from_slice(&fixture("decode-vectors.json")).expect("json");
        let vectors = vectors.as_array().expect("array");
        assert!(vectors.len() >= 500);
        let dbs = [
            database("vehicle-chassis.dbc"),
            database("vehicle-powertrain-fd.dbc"),
        ];
        for vector in vectors {
            let db_name = vector["db"].as_str().expect("db");
            let db = dbs
                .iter()
                .find(|d| d.name.starts_with(db_name.trim_end_matches(".dbc")))
                .or_else(|| dbs.iter().find(|d| d.name.contains(db_name)))
                .expect("database");
            let id = vector["id"].as_u64().expect("id") as u32;
            let frame = if vector["extended"] == true {
                id | 0x8000_0000
            } else {
                id
            };
            let message = db
                .messages
                .iter()
                .find(|m| m.frame == frame)
                .expect("message");
            let hex = vector["data"].as_str().expect("data");
            let data: Vec<u8> = (0..hex.len() / 2)
                .map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).expect("hex"))
                .collect();
            let want = vector["signals"].as_object().expect("signals");
            let got = decode(&message.signals, &data);
            assert_eq!(
                got.len(),
                want.len(),
                "{} {hex}: {:?}",
                message.name,
                got.iter().map(|s| &s.name).collect::<Vec<_>>()
            );
            for signal in &got {
                let pair = &want[&signal.name];
                let physical = pair[1].as_f64().expect("physical");
                let layout = message
                    .signals
                    .iter()
                    .find(|s| s.name == signal.name)
                    .expect("layout");
                let value = decode_scaled(layout, &data).expect("value");
                assert!(
                    (value - physical).abs() <= 1e-9 * physical.abs().max(1.0),
                    "{}.{} {hex}: {value} != {physical}",
                    message.name,
                    signal.name
                );
                assert_eq!(signal.scaled, value);
                if let Some(raw) = pair[0].as_i64() {
                    if !matches!(layout.base, BaseType::F32 | BaseType::F64) {
                        let ours = match layout.base {
                            BaseType::I64 => signal.raw_dec.parse::<i64>().ok(),
                            _ => signal.raw_dec.parse::<u64>().ok().map(|v| v as i64),
                        };
                        assert_eq!(ours, Some(raw), "{}.{}", message.name, signal.name);
                    }
                }
            }
        }
    }
}
