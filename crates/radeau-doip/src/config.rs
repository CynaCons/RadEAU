//! Connection configuration (SRS_diagnostics §3, §5). Addresses accept a
//! number or a hex string ("0x0E80" / "0E80"), so agents can write them the
//! way diagnostic tools print them.

use serde::{Deserialize, Deserializer, Serialize, Serializer};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct Timings {
    pub connect_ms: u64,
    pub routing_response_ms: u64,
    pub routing_retry_ms: u64,
    pub ack_ms: u64,
    pub p2_ms: u64,
    pub p2_star_ms: u64,
    pub retry_ms: u64,
    pub give_up_ms: u64,
    /// The entity's T_TCP_General_Inactivity (ISO 13400-2: 5 min). A clean
    /// close after this much silence from us is `idleClosedByEntity` (DG-023).
    pub entity_idle_ms: u64,
}

impl Default for Timings {
    fn default() -> Self {
        Self {
            connect_ms: 2000,
            routing_response_ms: 3000,
            routing_retry_ms: 10_000,
            ack_ms: 2000,
            p2_ms: 1000,
            p2_star_ms: 5200,
            retry_ms: 200,
            give_up_ms: 60_000,
            entity_idle_ms: 300_000,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TargetConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(with = "addr")]
    pub address: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p2_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p2_star_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct TesterConfig {
    pub protocol_version: u8,
    #[serde(with = "addr")]
    pub tester_address: u16,
    pub targets: Vec<TargetConfig>,
    #[serde(with = "addr")]
    pub functional_address: u16,
    pub activation_type: u8,
    /// Optional 4 bytes of OEM-specific routing activation data, as hex.
    #[serde(with = "oem", skip_serializing_if = "Option::is_none")]
    pub oem_data: Option<[u8; 4]>,
    pub timings: Timings,
    /// Largest UDS message sent or accepted (DG-017).
    pub max_message_bytes: usize,
    /// Reconnect after a connection loss (§8; v0.1.33).
    pub reconnect: bool,
    /// Write nothing on our own initiative (§6; v0.1.33).
    pub silent: bool,
}

impl Default for TesterConfig {
    fn default() -> Self {
        Self {
            protocol_version: 3,
            tester_address: 0x0E80,
            targets: Vec::new(),
            functional_address: 0xE400,
            activation_type: 0x00,
            oem_data: None,
            timings: Timings::default(),
            max_message_bytes: 64 * 1024,
            reconnect: true,
            silent: false,
        }
    }
}

impl TesterConfig {
    pub fn validate(&self) -> Result<(), String> {
        if !matches!(self.protocol_version, 2 | 3) {
            return Err(format!(
                "protocolVersion must be 2 or 3, not {}",
                self.protocol_version
            ));
        }
        if self.targets.is_empty() {
            return Err("targets must name at least one ECU address".into());
        }
        if !(16..=16 * 1024 * 1024).contains(&self.max_message_bytes) {
            return Err("maxMessageBytes must be 16..=16777216".into());
        }
        let t = &self.timings;
        for (name, value, min) in [
            ("connectMs", t.connect_ms, 10),
            ("routingResponseMs", t.routing_response_ms, 10),
            ("ackMs", t.ack_ms, 10),
            ("p2Ms", t.p2_ms, 1),
            ("p2StarMs", t.p2_star_ms, 1),
            ("retryMs", t.retry_ms, 10),
            ("giveUpMs", t.give_up_ms, 10),
            ("entityIdleMs", t.entity_idle_ms, 100),
        ] {
            if value < min || value > 3_600_000 {
                return Err(format!("timings.{name} must be {min}..=3600000 ms"));
            }
        }
        for (i, target) in self.targets.iter().enumerate() {
            if self.targets[..i]
                .iter()
                .any(|t| t.address == target.address)
            {
                return Err(format!(
                    "target address 0x{:04X} listed twice",
                    target.address
                ));
            }
        }
        Ok(())
    }

    pub fn target_by_name_or_address(&self, key: &str) -> Option<&TargetConfig> {
        self.targets
            .iter()
            .find(|t| {
                t.name
                    .as_deref()
                    .is_some_and(|n| n.eq_ignore_ascii_case(key))
            })
            .or_else(|| {
                parse_addr(key)
                    .ok()
                    .and_then(|a| self.targets.iter().find(|t| t.address == a))
            })
    }
}

pub fn parse_addr(text: &str) -> Result<u16, String> {
    let t = text.trim();
    let digits = t
        .strip_prefix("0x")
        .or_else(|| t.strip_prefix("0X"))
        .unwrap_or(t);
    u16::from_str_radix(digits, 16).map_err(|_| format!("not a 16-bit hex address: {text:?}"))
}

pub mod addr {
    use super::{parse_addr, Deserialize, Deserializer, Serializer};

    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Raw {
        Num(u64),
        Text(String),
    }

    pub fn serialize<S: Serializer>(value: &u16, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&format!("0x{value:04X}"))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<u16, D::Error> {
        match Raw::deserialize(d)? {
            Raw::Num(n) => u16::try_from(n).map_err(serde::de::Error::custom),
            Raw::Text(t) => parse_addr(&t).map_err(serde::de::Error::custom),
        }
    }
}

mod oem {
    use super::{Deserialize, Deserializer, Serializer};

    #[allow(clippy::ref_option, clippy::trivially_copy_pass_by_ref)]
    pub fn serialize<S: Serializer>(value: &Option<[u8; 4]>, s: S) -> Result<S::Ok, S::Error> {
        match value {
            Some(bytes) => s.serialize_str(&crate::codec::hex(bytes)),
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<[u8; 4]>, D::Error> {
        let Some(text) = Option::<String>::deserialize(d)? else {
            return Ok(None);
        };
        let bytes = crate::codec::parse_hex(&text).map_err(serde::de::Error::custom)?;
        <[u8; 4]>::try_from(bytes.as_slice())
            .map(Some)
            .map_err(|_| serde::de::Error::custom("oemData must be 4 bytes of hex"))
    }
}

#[allow(dead_code)]
fn _assert_serialize(c: &TesterConfig) -> impl Serialize + '_ {
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_accept_numbers_and_hex() {
        let cfg: TesterConfig = serde_json::from_value(serde_json::json!({
            "testerAddress": "0x0E81",
            "targets": [{"name": "ECU_A", "address": 4097}, {"address": "1002"}],
            "oemData": "01020304"
        }))
        .unwrap();
        assert_eq!(cfg.tester_address, 0x0E81);
        assert_eq!(cfg.targets[0].address, 0x1001);
        assert_eq!(cfg.targets[1].address, 0x1002);
        assert_eq!(cfg.oem_data, Some([1, 2, 3, 4]));
        assert_eq!(cfg.functional_address, 0xE400);
        assert_eq!(cfg.protocol_version, 3);
        assert!(cfg.validate().is_ok());
        assert_eq!(
            cfg.target_by_name_or_address("ecu_a").unwrap().address,
            0x1001
        );
        assert_eq!(
            cfg.target_by_name_or_address("0x1002").unwrap().address,
            0x1002
        );
        let back = serde_json::to_value(&cfg).unwrap();
        assert_eq!(back["testerAddress"], "0x0E81");
    }
}
