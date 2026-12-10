//! Bind a catalog (NCD) event to a rest-bus SOME/IP event message (RB-022).
//!
//! The catalog is read through its JSON form (`radeau_catalog::Service` /
//! `Event` serialized camelCase) so this crate does not depend on the importer
//! and picks up optional layout fields — `byteOrder`, `payloadLength`, `e2e`,
//! `majorVersion`, `bitfield` — when the importer provides them, with the
//! documented defaults (big-endian, signal span, no E2E, interface version 1)
//! when it does not.

use serde_json::Value;

use crate::config::{Destination, E2eConfig, MessageConfig, MessageKind, Num};
use crate::signals::{ByteOrder, Encoding, SignalConfig};

/// Where and how often the bound message is sent.
#[derive(Debug, Clone)]
pub struct BindOptions {
    pub name: Option<String>,
    pub node: String,
    pub cycle_ms: f64,
    pub dst: Destination,
    pub src_port: Option<u16>,
}

fn encoding(base: &str) -> Encoding {
    match base {
        "i8" | "s16" | "i16" | "i32" | "i64" => Encoding::Signed,
        "f32" | "f64" => Encoding::Float,
        "bool" => Encoding::Bool,
        _ => Encoding::Unsigned,
    }
}

fn byte_order(v: Option<&Value>, fallback: ByteOrder) -> ByteOrder {
    match v.and_then(Value::as_str) {
        Some("little") => ByteOrder::Little,
        Some("big") => ByteOrder::Big,
        _ => fallback,
    }
}

fn usize_of(v: &Value, key: &str) -> Option<usize> {
    v.get(key).and_then(Value::as_u64).map(|n| n as usize)
}

/// Build a `someipEvent` message from a catalog service and event. Returns the
/// message and notes about anything that could not be carried over.
pub fn someip_event_from_catalog(
    service: &Value,
    event: &Value,
    opts: &BindOptions,
) -> Result<(MessageConfig, Vec<String>), String> {
    let service_id = service
        .get("serviceId")
        .and_then(Value::as_u64)
        .ok_or("catalog service has no serviceId")?;
    let event_id = event
        .get("eventId")
        .and_then(Value::as_u64)
        .ok_or("catalog event has no eventId")?;
    let service_name = service
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("Service");
    let event_name = event.get("name").and_then(Value::as_str).unwrap_or("Event");
    let event_order = byte_order(event.get("byteOrder"), ByteOrder::Big);
    let mut notes = Vec::new();
    let mut signals = Vec::new();
    let mut span = 0usize;
    // SP-035: one note for them all — a 64-element vector of structs would
    // otherwise list hundreds of members.
    let mut per_message: Vec<String> = Vec::new();
    for s in event
        .get("signals")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice)
    {
        let name = s
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let (Some(byte_offset), Some(byte_len)) =
            (usize_of(s, "byteOffset"), usize_of(s, "byteLen"))
        else {
            notes.push(format!("{name}: no byte layout, skipped"));
            continue;
        };
        // SP-035: a member placed per message (behind or inside a vector,
        // string or dynamic struct) and a string have no fixed bytes to set.
        if s.get("steps")
            .and_then(Value::as_array)
            .is_some_and(|v| !v.is_empty())
        {
            per_message.push(name);
            continue;
        }
        if s.get("base").and_then(Value::as_str) == Some("string") {
            notes.push(format!("{name}: a string, skipped"));
            continue;
        }
        span = span.max(byte_offset + byte_len);
        if byte_len == 0 || byte_len > 8 {
            notes.push(format!(
                "{name}: {byte_len}-byte field is not a scalar, left as raw bytes"
            ));
            continue;
        }
        let mut sig = SignalConfig {
            name,
            byte_offset,
            byte_len,
            encoding: encoding(s.get("base").and_then(Value::as_str).unwrap_or("u8")),
            byte_order: byte_order(s.get("byteOrder"), event_order),
            // SP-022: the importer's bit slice (`bits.bitPosition` is the
            // LSB index in the container) or a flat hand-written one.
            bit_position: s
                .get("bits")
                .and_then(|b| b.get("bitPosition"))
                .or_else(|| s.get("bitPosition"))
                .and_then(Value::as_u64)
                .map(|n| n as u8),
            bit_length: s
                .get("bits")
                .and_then(|b| b.get("bitLen"))
                .or_else(|| s.get("bitLength"))
                .and_then(Value::as_u64)
                .map(|n| n as u8),
            factor: s
                .get("factor")
                .and_then(Value::as_f64)
                .filter(|f| *f != 0.0)
                .unwrap_or(1.0),
            offset: s.get("offset").and_then(Value::as_f64).unwrap_or(0.0),
            unit: s
                .get("unit")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            min: None,
            max: None,
            value_table: s
                .get("valueTable")
                .and_then(|t| serde_json::from_value(t.clone()).ok())
                .unwrap_or_default(),
            bitfield: s
                .get("bitfield")
                .and_then(|t| serde_json::from_value(t.clone()).ok())
                .unwrap_or_default(),
            value: 0.0,
        };
        let (lo, hi) = sig.range();
        sig.value = 0f64.clamp(lo, hi);
        signals.push(sig);
    }
    match per_message.len() {
        0 => {}
        1 => notes.push(format!(
            "{}: placed per message behind a variable-size member, skipped",
            per_message[0]
        )),
        n => notes.push(format!(
            "{n} members placed per message behind or inside a variable-size member, skipped ({}{})",
            per_message[..n.min(3)].join(", "),
            if n > 3 { ", …" } else { "" }
        )),
    }
    let payload_length = usize_of(event, "payloadLength").unwrap_or(span).max(span);
    if event.get("layoutComplete").and_then(Value::as_bool) == Some(false) {
        notes.push(format!(
            "{event_name}: a variable-size member stopped the layout; {payload_length} bytes is a lower bound"
        ));
    }
    let e2e = match event.get("e2e").filter(|v| !v.is_null()) {
        None => None,
        Some(e) => {
            let profile = e
                .get("profile")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let data_id = e.get("dataId").and_then(Value::as_u64).unwrap_or(0);
            let header_offset = usize_of(e, "headerOffset").unwrap_or(0);
            if crate::config::e2e_profile_supported(&profile) {
                Some(E2eConfig {
                    profile,
                    data_id: Num(data_id),
                    header_offset,
                    counter_start: None,
                })
            } else {
                notes.push(format!(
                    "{event_name}: E2E {profile} is not stamped yet (P06 is); its header bytes stay zero"
                ));
                None
            }
        }
    };
    let interface_version = service
        .get("majorVersion")
        .and_then(Value::as_u64)
        .unwrap_or(1);
    let message = MessageConfig {
        name: opts
            .name
            .clone()
            .unwrap_or_else(|| format!("{service_name}.{event_name}")),
        node: opts.node.clone(),
        enabled: true,
        cycle_ms: opts.cycle_ms,
        offset_ms: 0.0,
        dst: opts.dst.clone(),
        src_port: opts.src_port,
        counters: Vec::new(),
        secoc: None,
        signals,
        payload_length: Some(payload_length),
        e2e,
        kind: MessageKind::SomeipEvent {
            service_id: Num(service_id),
            event_id: Num(event_id),
            client_id: None,
            interface_version: Some(Num(interface_version)),
            payload: String::new(),
        },
    };
    Ok((message, notes))
}
