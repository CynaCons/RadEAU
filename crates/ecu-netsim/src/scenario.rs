//! NS-006: the scenario file. A versioned, seeded YAML document: the
//! simulator's own sensor-fusion scenario is `fixtures/scenarios/
//! sensor-fusion.yaml`, built into the binary and used without
//! `--scenario PATH`.
//!
//! Schema version 1:
//! - `version` (1), `name`, `seed` (`--seed` overrides it);
//! - `nodes`: the five nodes of the sensor-fusion topology, each once, with
//!   `name`, `port`, `ip`, `service` (id), `service_name` and `cycle_ms`
//!   (its event cycle, 1..=60000). Topology (port, address, service) is fixed
//!   in v1: the file states it, and a different value is an error naming the
//!   expected one; the event cycles are the file's to choose;
//! - `faults` (optional): `at` (seconds from the start), `verb` and that
//!   verb's parameters as on the control channel (`control::parse_verb`).
//!
//! Every error names its field: `nodes[2].cycle_ms: must be 1..=60000, got 0`.

use crate::{
    control,
    sd_lifecycle::{Fault, NODE_NAMES},
    topology::{NODES, SERVICE_NAMES},
};
use serde::Deserialize;
use serde_json::{Map, Value};
use std::{net::Ipv4Addr, path::Path};

pub const VERSION: u64 = 1;
pub const DEFAULT_YAML: &str = include_str!("../../../fixtures/scenarios/sensor-fusion.yaml");

/// A validated scenario.
#[derive(Clone, Debug, PartialEq)]
pub struct Scenario {
    pub name: String,
    pub version: u64,
    pub seed: u64,
    /// Event cycle per node, ms (in `NODES` order).
    pub cycles: [u64; 5],
    pub faults: Vec<Fault>,
    /// SP-036: the classic gateway's traffic (`--profile classic`); not part
    /// of the file.
    pub classic: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    version: Option<u64>,
    name: Option<String>,
    seed: Option<u64>,
    nodes: Option<Vec<NodeEntry>>,
    #[serde(default)]
    faults: Vec<Map<String, Value>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NodeEntry {
    name: Option<String>,
    port: Option<u16>,
    ip: Option<String>,
    service: Option<u64>,
    service_name: Option<String>,
    cycle_ms: Option<u64>,
}

impl Scenario {
    /// The built-in scenario (the checked-in file).
    pub fn builtin() -> Self {
        Self::parse(DEFAULT_YAML).expect("the checked-in scenario is valid")
    }

    /// The built-in topology and cycles with `seed` and `faults` (tests).
    #[cfg(test)]
    pub fn with(seed: u64, faults: Vec<Fault>) -> Self {
        Self {
            name: "sensor-fusion".into(),
            version: VERSION,
            seed,
            cycles: NODES.map(|n| n.cycle),
            faults,
            classic: false,
        }
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("{}: cannot read: {e}", path.display()))?;
        Self::parse(&text).map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let file: File = serde_yaml_ng::from_str(text).map_err(|e| e.to_string())?;
        let version = file.version.ok_or("version: required (1)")?;
        if version != VERSION {
            return Err(format!(
                "version: unsupported {version} (this ecu-netsim reads version {VERSION})"
            ));
        }
        let name = file.name.unwrap_or_default();
        if name.trim().is_empty() {
            return Err("name: required, a non-empty string".into());
        }
        let seed = file.seed.ok_or("seed: required, an unsigned integer")?;
        let nodes = file
            .nodes
            .ok_or("nodes: required, the five nodes of the topology")?;
        let mut cycles = [0u64; 5];
        let mut seen = [false; 5];
        for (i, entry) in nodes.iter().enumerate() {
            let at = |field: &str| format!("nodes[{i}].{field}");
            let given = entry
                .name
                .as_deref()
                .ok_or_else(|| format!("{}: required", at("name")))?;
            let n = NODE_NAMES
                .iter()
                .position(|known| *known == given)
                .ok_or_else(|| {
                    format!(
                        "{}: unknown node {given:?} (expected one of {})",
                        at("name"),
                        NODE_NAMES.join(", ")
                    )
                })?;
            if std::mem::replace(&mut seen[n], true) {
                return Err(format!("{}: {given} is listed twice", at("name")));
            }
            let node = NODES[n];
            let fixed = |field: &str, got: Option<String>, want: String| {
                match got {
                None => Err(format!("{}: required ({want} for {given})", at(field))),
                Some(got) if got != want => Err(format!(
                    "{}: {got} differs from the {given} node's {want} (the topology is fixed in version 1)",
                    at(field)
                )),
                _ => Ok(()),
            }
            };
            fixed(
                "port",
                entry.port.map(|p| p.to_string()),
                node.port.to_string(),
            )?;
            let ip = match &entry.ip {
                Some(text) => Some(
                    text.parse::<Ipv4Addr>()
                        .map_err(|_| format!("{}: {text:?} is not an IPv4 address", at("ip")))?
                        .to_string(),
                ),
                None => None,
            };
            fixed("ip", ip, Ipv4Addr::from(node.ip).to_string())?;
            fixed(
                "service",
                entry.service.map(|s| format!("0x{s:04x}")),
                format!("0x{:04x}", node.service),
            )?;
            fixed(
                "service_name",
                entry.service_name.clone(),
                SERVICE_NAMES[n].to_string(),
            )?;
            let cycle = entry
                .cycle_ms
                .ok_or_else(|| format!("{}: required, the event cycle in ms", at("cycle_ms")))?;
            if !(1..=60_000).contains(&cycle) {
                return Err(format!(
                    "{}: must be 1..=60000, got {cycle}",
                    at("cycle_ms")
                ));
            }
            cycles[n] = cycle;
        }
        if let Some(missing) = seen.iter().position(|s| !s) {
            return Err(format!(
                "nodes: {} is missing (the topology has {})",
                NODE_NAMES[missing],
                NODE_NAMES.join(", ")
            ));
        }
        let mut faults = Vec::new();
        for (i, entry) in file.faults.into_iter().enumerate() {
            let mut params = entry;
            let at_value = params
                .remove("at")
                .ok_or_else(|| format!("faults[{i}].at: required, seconds from the start"))?;
            let at = at_value
                .as_f64()
                .filter(|s| s.is_finite() && *s >= 0.0)
                .ok_or_else(|| {
                    format!("faults[{i}].at: must be a number of seconds ≥ 0, got {at_value}")
                })?;
            let verb = match params.remove("verb") {
                Some(Value::String(verb)) => verb,
                Some(other) => {
                    return Err(format!("faults[{i}].verb: must be a string, got {other}"))
                }
                None => {
                    return Err(format!(
                        "faults[{i}].verb: required (one of {})",
                        control::VERBS.join(", ")
                    ))
                }
            };
            let (kind, node) = control::parse_verb(&verb, &params).map_err(|e| {
                if e.starts_with("unknown verb") {
                    format!("faults[{i}].verb: {e}")
                } else {
                    format!("faults[{i}].{e}")
                }
            })?;
            faults.push(Fault {
                kind,
                node,
                at_ms: (at * 1000.0).round() as u64,
            });
        }
        Ok(Self {
            name,
            version,
            seed,
            cycles,
            faults,
            classic: false,
        })
    }
}
