//! Named signals inside a PDU (RB-018..RB-020, RB-023): a layout (byte offset,
//! container width, byte order, optional bit field), a linear compu method and
//! an optional value table. The engine encodes the physical values into the
//! payload before the frame template is built, so a bound message sends the
//! values the user set and an unbound one keeps its raw hex.

// Raw signal values are bit patterns: sign reinterpretation and integer ↔
// float conversion are the point of this module, within the 64-bit container.
#![allow(
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    clippy::cast_lossless,
    clippy::float_cmp,
    clippy::trivially_copy_pass_by_ref
)]

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ByteOrder {
    #[default]
    Big,
    Little,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Encoding {
    #[default]
    Unsigned,
    Signed,
    Float,
    Bool,
}

/// One flag of a bitfield compu method: OR `value` under `mask` into the raw container.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BitfieldFlag {
    pub mask: u64,
    pub value: u64,
    pub label: String,
}

/// Integer-keyed maps written as JSON objects (`{"3": "Drive"}`). serde's
/// buffered (flattened/tagged) path does not parse string keys as integers,
/// so keys are read as strings and parsed here.
pub fn int_key_map<'de, D, K>(deserializer: D) -> Result<BTreeMap<K, String>, D::Error>
where
    D: serde::Deserializer<'de>,
    K: std::str::FromStr + Ord,
{
    let raw = BTreeMap::<String, String>::deserialize(deserializer)?;
    raw.into_iter()
        .map(|(k, v)| {
            k.trim()
                .parse::<K>()
                .map(|k| (k, v))
                .map_err(|_| serde::de::Error::custom(format!("'{k}' is not an integer key")))
        })
        .collect()
}

fn one() -> f64 {
    1.0
}

fn is_one(v: &f64) -> bool {
    *v == 1.0
}

fn is_zero(v: &f64) -> bool {
    *v == 0.0
}

/// A signal of a rest-bus message. Offsets are relative to the payload the
/// message's counters use (SOME/IP payload, UDP payload, container PDU data,
/// UdpNm PDU).
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SignalConfig {
    pub name: String,
    pub byte_offset: usize,
    /// Container width in bytes, 1..=8.
    pub byte_len: usize,
    #[serde(default)]
    pub encoding: Encoding,
    #[serde(default)]
    pub byte_order: ByteOrder,
    /// LSB index of a bit field inside the container (read in `byte_order`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bit_position: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bit_length: Option<u8>,
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub factor: f64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub offset: f64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub unit: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    #[serde(
        default,
        deserialize_with = "int_key_map",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub value_table: BTreeMap<i64, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bitfield: Vec<BitfieldFlag>,
    /// Physical value sent (raw × factor + offset).
    #[serde(default)]
    pub value: f64,
}

/// A signal with its current value, for the UI and automation.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignalValue {
    pub name: String,
    pub byte_offset: usize,
    pub byte_len: usize,
    pub bit_position: Option<u8>,
    pub bit_length: u8,
    pub encoding: Encoding,
    pub byte_order: ByteOrder,
    pub factor: f64,
    pub offset: f64,
    pub unit: String,
    /// Physical range the value must stay in.
    pub min: f64,
    pub max: f64,
    /// Physical step of one raw count (0 for floats).
    pub step: f64,
    pub value: f64,
    pub raw: String,
    pub label: Option<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub value_table: BTreeMap<i64, String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub bitfield: Vec<BitfieldFlag>,
    /// Who owns the value: `signal` (editable), `e2e` (stamped per send).
    pub source: &'static str,
}

/// Header signals the E2E stamper writes; the encoder leaves them alone.
pub fn is_e2e_signal(name: &str) -> bool {
    name.starts_with("E2E_")
}

impl SignalConfig {
    pub fn bits(&self) -> u8 {
        let container = (self.byte_len.min(8) * 8) as u8;
        match (self.encoding, self.bit_length) {
            (Encoding::Float, _) => container,
            (Encoding::Bool, None) if self.bit_position.is_some() => 1,
            (_, Some(n)) => n,
            _ => container,
        }
    }

    fn shift(&self) -> u8 {
        self.bit_position.unwrap_or(0)
    }

    /// Raw integer range as f64 (inclusive).
    fn raw_range(&self) -> (f64, f64) {
        let bits = u32::from(self.bits());
        match self.encoding {
            Encoding::Signed => {
                let half = 2f64.powi(bits as i32 - 1);
                (-half, half - 1.0)
            }
            Encoding::Bool => (0.0, 1.0),
            Encoding::Unsigned => (0.0, 2f64.powi(bits as i32) - 1.0),
            Encoding::Float => {
                if self.byte_len == 4 {
                    (f64::from(f32::MIN), f64::from(f32::MAX))
                } else {
                    (f64::MIN, f64::MAX)
                }
            }
        }
    }

    /// Physical range: explicit min/max when given, else the raw range scaled.
    pub fn range(&self) -> (f64, f64) {
        let (lo, hi) = self.raw_range();
        let (a, b) = if self.encoding == Encoding::Float {
            (lo, hi)
        } else {
            (
                lo * self.factor + self.offset,
                hi * self.factor + self.offset,
            )
        };
        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
        (
            self.min.unwrap_or(lo).max(lo),
            self.max.unwrap_or(hi).min(hi),
        )
    }

    /// Structural problems (field-level, for validation).
    pub fn problems(&self, payload_len: usize) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let mut push = |field: &str, msg: String| out.push((field.to_string(), msg));
        if self.name.trim().is_empty() {
            push("name", "must not be empty".into());
        }
        if !(1..=8).contains(&self.byte_len) {
            push("byteLen", "must be 1..=8".into());
            return out;
        }
        if self.byte_offset + self.byte_len > payload_len {
            push(
                "byteOffset",
                format!(
                    "signal at byte {} ({} bytes) overruns the {payload_len}-byte payload",
                    self.byte_offset, self.byte_len
                ),
            );
        }
        if self.encoding == Encoding::Float {
            if self.byte_len != 4 && self.byte_len != 8 {
                push("byteLen", "a float signal is 4 or 8 bytes".into());
            }
            if self.bit_position.is_some() || self.bit_length.is_some() {
                push("bitPosition", "a float signal cannot be a bit field".into());
            }
        }
        let container = self.byte_len * 8;
        let bits = usize::from(self.bits());
        if bits == 0 || usize::from(self.shift()) + bits > container {
            push(
                "bitLength",
                format!("bit field does not fit the {container}-bit container"),
            );
        }
        if !self.factor.is_finite() || self.factor == 0.0 {
            push("factor", "must be finite and non-zero".into());
        }
        if !self.offset.is_finite() {
            push("offset", "must be finite".into());
        }
        let structural_ok = out.is_empty();
        if structural_ok && !is_e2e_signal(&self.name) {
            if let Err(e) = self.to_raw(self.value) {
                out.push(("value".into(), e));
            }
        }
        out
    }

    /// Physical value → raw bit pattern (right-aligned), or why it does not fit.
    pub fn to_raw(&self, physical: f64) -> Result<u64, String> {
        if !physical.is_finite() {
            return Err(format!("{}: value must be finite", self.name));
        }
        let (lo, hi) = self.range();
        let tolerance = (self.factor.abs() / 2.0).max(1e-9);
        if physical < lo - tolerance || physical > hi + tolerance {
            return Err(format!(
                "{}: {physical} is outside {lo}..={hi}{}",
                self.name,
                if self.unit.is_empty() {
                    String::new()
                } else {
                    format!(" {}", self.unit)
                }
            ));
        }
        let physical = physical.clamp(lo, hi);
        if self.encoding == Encoding::Float {
            return Ok(if self.byte_len == 4 {
                u64::from((physical as f32).to_bits())
            } else {
                physical.to_bits()
            });
        }
        let raw = ((physical - self.offset) / self.factor).round();
        let (rlo, rhi) = self.raw_range();
        let raw = raw.clamp(rlo, rhi) as i64;
        Ok((raw as u64) & mask(self.bits()))
    }

    /// Raw bit pattern → physical value.
    pub fn to_physical(&self, raw: u64) -> f64 {
        match self.encoding {
            Encoding::Float if self.byte_len == 4 => f64::from(f32::from_bits(raw as u32)),
            Encoding::Float => f64::from_bits(raw),
            Encoding::Signed => {
                let bits = self.bits();
                let v = if bits < 64 && raw & (1 << (bits - 1)) != 0 {
                    (raw | !mask(bits)) as i64
                } else {
                    raw as i64
                };
                v as f64 * self.factor + self.offset
            }
            _ => raw as f64 * self.factor + self.offset,
        }
    }

    fn read_container(&self, payload: &[u8]) -> Option<u64> {
        let bytes = payload.get(self.byte_offset..self.byte_offset + self.byte_len)?;
        let mut v = 0u64;
        match self.byte_order {
            ByteOrder::Big => bytes.iter().for_each(|b| v = (v << 8) | u64::from(*b)),
            ByteOrder::Little => bytes
                .iter()
                .rev()
                .for_each(|b| v = (v << 8) | u64::from(*b)),
        }
        Some(v)
    }

    fn write_container(&self, payload: &mut [u8], v: u64) {
        let n = self.byte_len;
        let Some(bytes) = payload.get_mut(self.byte_offset..self.byte_offset + n) else {
            return;
        };
        for (i, b) in bytes.iter_mut().enumerate() {
            let k = match self.byte_order {
                ByteOrder::Big => n - 1 - i,
                ByteOrder::Little => i,
            };
            *b = (v >> (8 * k)) as u8;
        }
    }

    pub fn read_raw(&self, payload: &[u8]) -> Option<u64> {
        Some((self.read_container(payload)? >> self.shift()) & mask(self.bits()))
    }

    pub fn write_raw(&self, payload: &mut [u8], raw: u64) {
        let Some(container) = self.read_container(payload) else {
            return;
        };
        let m = mask(self.bits()) << self.shift();
        self.write_container(payload, (container & !m) | ((raw << self.shift()) & m));
    }

    /// Encode the configured physical value into `payload`.
    pub fn encode(&self, payload: &mut [u8]) -> Result<(), String> {
        let raw = self.to_raw(self.value)?;
        self.write_raw(payload, raw);
        Ok(())
    }

    pub fn value_view(&self, payload: &[u8], source: &'static str) -> SignalValue {
        let raw = self.read_raw(payload).unwrap_or(0);
        let value = if source == "signal" {
            self.value
        } else {
            self.to_physical(raw)
        };
        let label = if self.encoding == Encoding::Float {
            None
        } else {
            let as_int = match self.encoding {
                Encoding::Signed => ((value - self.offset) / self.factor).round() as i64,
                _ => raw as i64,
            };
            self.value_table.get(&as_int).cloned()
        };
        let (min, max) = self.range();
        let hex_digits = usize::from(self.bits()).div_ceil(4).max(1);
        SignalValue {
            name: self.name.clone(),
            byte_offset: self.byte_offset,
            byte_len: self.byte_len,
            bit_position: self.bit_position,
            bit_length: self.bits(),
            encoding: self.encoding,
            byte_order: self.byte_order,
            factor: self.factor,
            offset: self.offset,
            unit: self.unit.clone(),
            min,
            max,
            step: if self.encoding == Encoding::Float {
                0.0
            } else {
                self.factor.abs()
            },
            value,
            raw: format!("0x{raw:0hex_digits$X}"),
            label,
            value_table: self.value_table.clone(),
            bitfield: self.bitfield.clone(),
            source,
        }
    }

    /// Resolve a value-table label to its physical value.
    pub fn label_value(&self, label: &str) -> Option<f64> {
        self.value_table
            .iter()
            .find(|(_, l)| l.as_str() == label)
            .map(|(raw, _)| *raw as f64 * self.factor + self.offset)
    }
}

fn mask(bits: u8) -> u64 {
    if bits >= 64 {
        u64::MAX
    } else {
        (1u64 << bits) - 1
    }
}

/// Encode every non-E2E signal into `payload`.
pub fn encode_all(signals: &[SignalConfig], payload: &mut [u8]) -> Result<(), String> {
    for s in signals.iter().filter(|s| !is_e2e_signal(&s.name)) {
        s.encode(payload)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::float_cmp)]
    use super::*;

    fn sig(json: &str) -> SignalConfig {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn encodes_and_reads_back_rb_018() {
        // RB-018: (12.34 + 10) / 0.01 = 2234 = 0x08BA.
        let mut s = sig(
            r#"{"name":"Speed","byteOffset":1,"byteLen":2,"factor":0.01,"offset":-10,"value":12.34}"#,
        );
        let mut p = [0u8; 4];
        s.encode(&mut p).unwrap();
        assert_eq!(p, [0, 0x08, 0xBA, 0]);
        s.byte_order = ByteOrder::Little;
        let mut p = [0u8; 4];
        s.encode(&mut p).unwrap();
        assert_eq!(p, [0, 0xBA, 0x08, 0]);
        assert!((s.to_physical(s.read_raw(&p).unwrap()) - 12.34).abs() < 1e-9);
    }

    #[test]
    fn signed_float_bool_and_bitfields_rb_018() {
        // RB-018
        let s = sig(r#"{"name":"T","byteOffset":0,"byteLen":2,"encoding":"signed","value":-2}"#);
        let mut p = [0u8; 2];
        s.encode(&mut p).unwrap();
        assert_eq!(p, [0xFF, 0xFE]);
        assert_eq!(s.to_physical(s.read_raw(&p).unwrap()), -2.0);
        let f = sig(
            r#"{"name":"F","byteOffset":0,"byteLen":4,"encoding":"float","byteOrder":"little","value":1.5}"#,
        );
        let mut p = [0u8; 4];
        f.encode(&mut p).unwrap();
        assert_eq!(p, 1.5f32.to_le_bytes());
        // Two bit fields sharing one byte do not disturb each other.
        let lo = sig(
            r#"{"name":"Lo","byteOffset":0,"byteLen":1,"bitPosition":0,"bitLength":3,"value":5}"#,
        );
        let hi = sig(
            r#"{"name":"Hi","byteOffset":0,"byteLen":1,"bitPosition":6,"bitLength":2,"value":2}"#,
        );
        let mut p = [0x38u8];
        lo.encode(&mut p).unwrap();
        hi.encode(&mut p).unwrap();
        assert_eq!(p, [0b1011_1101]);
        let b = sig(
            r#"{"name":"B","byteOffset":0,"byteLen":1,"encoding":"bool","bitPosition":3,"value":1}"#,
        );
        let mut p = [0u8];
        b.encode(&mut p).unwrap();
        assert_eq!(p, [0x08]);
    }

    #[test]
    fn out_of_range_is_refused_with_range_rb_018() {
        // RB-018
        let s = sig(r#"{"name":"P","byteOffset":0,"byteLen":1,"factor":0.5,"unit":"%","value":0}"#);
        assert_eq!(s.range(), (0.0, 127.5));
        let e = s.to_raw(200.0).unwrap_err();
        assert!(e.contains("0..=127.5 %"), "{e}");
        assert!(s.problems(0).iter().any(|(f, _)| f == "byteOffset"));
        let t =
            sig(r#"{"name":"G","byteOffset":0,"byteLen":1,"valueTable":{"0":"Park","1":"Drive"}}"#);
        assert_eq!(t.label_value("Drive"), Some(1.0));
        assert_eq!(t.value_view(&[1], "wire").label.as_deref(), Some("Drive"));
    }
}
