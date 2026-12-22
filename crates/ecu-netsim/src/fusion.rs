//! NS-008: the fusion ECU's inputs. Its lead vehicle comes from the radar
//! events the switch delivered, and its quality and track count from which
//! sensors still deliver, so a sensor fault shows in the fused signals
//! however it came about (stopped, dropped, delayed, paused, link down).
//!
//! - Lead range = the radar's nearest range moved to the rear axle
//!   ([`RADAR_TO_REAR_AXLE_M`]); lead speed = the radar's nearest speed.
//! - A sensor is stale 2.5 cycles after its last event (one lost event is
//!   ridden out).
//! - Radar stale: the lead coasts on its last speed for [`COAST_NS`], then
//!   it is lost: range and speed 0 until the radar delivers again.
//! - Each stale sensor costs a third of the tracks and 25 points of quality.

use crate::topology::NODES;
use radeau_catalog::{decode_scaled, Catalog};
use radeau_proto::{ethernet::EthernetFrame, ipv4::Ipv4Packet, someip, udp::UdpDatagram};

/// Camera, radar and lidar: the first three of `NODES`.
const SENSORS: usize = 3;
const RADAR: usize = 1;
/// The radar sits in the front bumper; fused ranges start at the rear axle.
pub(crate) const RADAR_TO_REAR_AXLE_M: f64 = 3.6;
pub(crate) const COAST_NS: u64 = 500_000_000;
/// Sensors count as delivering until here at start (discovery comes first).
const STARTUP_NS: u64 = 500_000_000;
const QUALITY_PER_SENSOR: f64 = 25.0;

/// What the switch delivered to the fusion ECU last.
pub(crate) struct Inputs {
    /// Switch time of each sensor's last event, ns.
    last: [u64; SENSORS],
    /// The radar's last event frame.
    radar: Option<Vec<u8>>,
}

impl Default for Inputs {
    fn default() -> Self {
        Self {
            last: [STARTUP_NS; SENSORS],
            radar: None,
        }
    }
}

/// The fused values for one FusedObjects event.
pub(crate) struct Fused {
    lead_range: f64,
    lead_speed: f64,
    stale: usize,
}

impl Inputs {
    /// An event of node `node`'s service left the switch at `time`.
    pub(crate) fn delivered(&mut self, node: usize, time: u64, frame: &[u8]) {
        if let Some(last) = self.last.get_mut(node) {
            *last = time;
            if node == RADAR {
                self.radar = Some(frame.to_vec());
            }
        }
    }

    /// The fusion result at switch time `time`; `cycles` are the nodes'
    /// event cycles, ms.
    pub(crate) fn fuse(&self, time: u64, cycles: &[u64; 5], catalog: &Catalog) -> Fused {
        // How long each sensor has been stale, ns.
        let overdue: [Option<u64>; SENSORS] = std::array::from_fn(|i| {
            let allowed = cycles[i].saturating_mul(2_500_000);
            time.checked_sub(self.last[i].saturating_add(allowed))
                .filter(|over| *over > 0)
        });
        let lead = self.radar.as_deref().and_then(|f| radar_lead(f, catalog));
        let (lead_range, lead_speed) = match (lead, overdue[RADAR]) {
            (Some((range, speed)), None) => (range + RADAR_TO_REAR_AXLE_M, speed),
            (Some((range, speed)), Some(over)) if over <= COAST_NS => {
                let age = time.saturating_sub(self.last[RADAR]) as f64 / 1e9;
                let coasted = range + RADAR_TO_REAR_AXLE_M + speed * age;
                (coasted.max(0.0), speed)
            }
            _ => (0.0, 0.0),
        };
        Fused {
            lead_range,
            lead_speed,
            stale: overdue.iter().flatten().count(),
        }
    }
}

impl Fused {
    /// The value of FusedObjects signal `name`, `healthy` being the
    /// scenario's value with every sensor delivering.
    pub(crate) fn value(&self, name: &str, healthy: f64) -> f64 {
        match name {
            "LeadRange" => self.lead_range,
            "LeadSpeed" => self.lead_speed,
            "TrackCount" | "MatchedTracks" => {
                (healthy * (SENSORS - self.stale) as f64 / SENSORS as f64).floor()
            }
            "QualityMean" => (healthy - QUALITY_PER_SENSOR * self.stale as f64).max(0.0),
            _ => healthy,
        }
    }
}

/// (nearest range m, nearest speed m/s) of a radar event frame.
fn radar_lead(frame: &[u8], catalog: &Catalog) -> Option<(f64, f64)> {
    let ip = Ipv4Packet::parse(EthernetFrame::parse(frame).ok()?.payload).ok()?;
    let udp = UdpDatagram::parse(ip.payload).ok()?;
    let (header, payload) = someip::parse(udp.payload).ok()?;
    let event = catalog.event(NODES[RADAR].service, header.method_id)?;
    let value = |name: &str| {
        let signal = event.signals.iter().find(|s| s.name == name)?;
        decode_scaled(signal, payload)
    };
    Some((value("NearestRange")?, value("NearestSpeed")?))
}
