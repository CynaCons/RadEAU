//! The sensor-fusion scenario's nodes (switch port, address, service, event
//! cycle): the topology a version-1 scenario file must state (NS-006).

#[derive(Clone, Copy)]
pub(crate) struct Node {
    pub(crate) port: u16,
    pub(crate) ip: [u8; 4],
    pub(crate) service: u16,
    /// Built-in event cycle, ms; the running cycles come from the scenario
    /// file (`Scenario::cycles`), whose checked-in default states these.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) cycle: u64,
    pub(crate) size: usize,
}

pub(crate) const NODES: [Node; 5] = [
    Node {
        port: 1,
        ip: [10, 42, 0, 11],
        service: 0x1101,
        cycle: 33,
        size: 128,
    },
    Node {
        port: 2,
        ip: [10, 42, 0, 12],
        service: 0x1102,
        cycle: 50,
        size: 96,
    },
    Node {
        port: 3,
        ip: [10, 42, 0, 13],
        service: 0x1103,
        cycle: 100,
        size: 160,
    },
    Node {
        port: 4,
        ip: [10, 42, 0, 14],
        service: 0x1104,
        cycle: 10,
        size: 48,
    },
    Node {
        port: 5,
        ip: [10, 42, 0, 20],
        service: 0x1201,
        cycle: 50,
        size: 144,
    },
];

/// The service each node offers, by name (in `NODES` order).
pub(crate) const SERVICE_NAMES: [&str; 5] = [
    "CameraObjects",
    "RadarTargets",
    "LidarClusters",
    "VehicleDynamics",
    "FusedObjects",
];

/// Switch port names (`link_flap`): the five nodes, then the tester (port 6).
pub(crate) const PORT_NAMES: [&str; 6] =
    ["camera", "radar", "lidar", "dynamics", "fusion", "tester"];
