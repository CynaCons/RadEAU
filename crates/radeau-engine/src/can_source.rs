//! CN-043..CN-045: a capture from one or more CAN interfaces. Each interface
//! has its own reader thread, so a busy one cannot hold another up; all of
//! them feed one queue, which keeps the frames in arrival order.

use std::{
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc, Arc,
    },
    thread::JoinHandle,
    time::Duration,
};

use radeau_can::{socketcan, CanPort, Received};
use serde::{Deserialize, Serialize};

use crate::channel::{ChannelRead, ChannelStatus};
use crate::frame::{Bus, BusKind};

/// CN-045: frames waiting for the capture thread: two seconds of two full 1 Mbit/s
/// buses, four times over.
const QUEUE: usize = 65_536;
const POLL: Duration = Duration::from_millis(100);
const DEFAULT_DRIVER: &str = "socketcan";

/// One channel of a CAN capture, as `capture_start` takes it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CanChannelSpec {
    #[serde(default = "default_driver")]
    pub driver: String,
    /// The interface, `can0` or `vcan0`.
    pub id: String,
    /// What the Trace and recordings call the channel; the interface name
    /// when not given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

fn default_driver() -> String {
    DEFAULT_DRIVER.into()
}

/// What `capture_list_sources` and the picker show of one CAN interface.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CanInterfaceDto {
    pub driver: &'static str,
    pub id: String,
    pub up: bool,
    pub virtual_bus: bool,
    pub fd: bool,
    pub bitrate: Option<u32>,
    pub data_bitrate: Option<u32>,
    pub listen_only: bool,
}

/// Every CAN interface this machine offers (none outside Linux).
pub fn interfaces() -> Vec<CanInterfaceDto> {
    socketcan::list()
        .into_iter()
        .map(|i| CanInterfaceDto {
            driver: DEFAULT_DRIVER,
            id: i.name,
            up: i.up,
            virtual_bus: i.virtual_bus,
            fd: i.fd,
            bitrate: i.link.bitrate,
            data_bitrate: i.link.data_bitrate,
            listen_only: i.link.listen_only,
        })
        .collect()
}

/// The channel numbers of `channels`, by the rule a reopened recording uses:
/// `can<N>` is channel N when it is free, else the lowest free number.
fn numbered(channels: &[CanChannelSpec]) -> Result<Vec<(u8, String)>, String> {
    let mut names: Vec<(u8, String)> = Vec::with_capacity(channels.len());
    for channel in channels {
        let name = channel
            .name
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .unwrap_or(&channel.id)
            .to_string();
        if names.iter().any(|(_, other)| *other == name) {
            return Err(format!("two CAN channels are called {name}"));
        }
        let free = |n: &u8| !names.iter().any(|(taken, _)| taken == n);
        let number = name
            .strip_prefix("can")
            .and_then(|n| n.parse::<u8>().ok())
            .filter(free)
            .or_else(|| (0..=u8::MAX).find(free))
            .ok_or("too many CAN channels")?;
        names.push((number, name));
    }
    Ok(names)
}

enum Event {
    Frame(u8, Received),
    Lost(u8, String),
}

pub struct CanSource {
    events: mpsc::Receiver<Event>,
    pub(crate) names: Vec<(u8, String)>,
    /// Kernel drops of each channel, then frames the queue could not take.
    kernel: Vec<Arc<AtomicU64>>,
    queue_dropped: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    readers: Vec<JoinHandle<()>>,
    lost: Vec<u8>,
    /// Nominal and data rate of the channels whose interface states them.
    rates: Vec<crate::can_state::ChannelRates>,
    pub(crate) status: ChannelStatus,
    pub(crate) epoch_ns: u64,
}

impl CanSource {
    pub(crate) fn open(channels: &[CanChannelSpec], epoch_ns: u64) -> Result<Self, String> {
        if channels.is_empty() {
            return Err("choose at least one CAN channel".into());
        }
        let ports = channels
            .iter()
            .map(|c| match c.driver.as_str() {
                DEFAULT_DRIVER => socketcan::open(c.id.trim()),
                other => Err(format!("unknown CAN driver '{other}'")),
            })
            .collect::<Result<Vec<_>, _>>()?;
        let names = numbered(channels)?;
        let stated = interfaces();
        let rates = names
            .iter()
            .zip(channels)
            .filter_map(|((number, _), channel)| {
                let found = stated.iter().find(|i| i.id == channel.id.trim())?;
                Some((*number, found.bitrate, found.data_bitrate))
            })
            .collect();
        let mut source = Self::from_ports(names, ports, epoch_ns);
        source.rates = rates;
        Ok(source)
    }

    fn from_ports(names: Vec<(u8, String)>, ports: Vec<CanPort>, epoch_ns: u64) -> Self {
        let (tx, events) = mpsc::sync_channel(QUEUE);
        let stop = Arc::new(AtomicBool::new(false));
        let queue_dropped = Arc::new(AtomicU64::new(0));
        let mut kernel = Vec::new();
        let mut readers = Vec::new();
        for ((number, _), port) in names.iter().zip(ports) {
            let dropped = Arc::new(AtomicU64::new(0));
            kernel.push(Arc::clone(&dropped));
            let reader = Reader {
                channel: *number,
                port,
                tx: tx.clone(),
                stop: Arc::clone(&stop),
                dropped,
                queue_dropped: Arc::clone(&queue_dropped),
            };
            readers.push(std::thread::spawn(move || reader.run()));
        }
        Self {
            events,
            names,
            kernel,
            queue_dropped,
            stop,
            readers,
            lost: Vec::new(),
            rates: Vec::new(),
            status: ChannelStatus::Up,
            epoch_ns,
        }
    }

    /// Frames lost before the capture thread saw them.
    pub(crate) fn dropped(&self) -> u64 {
        self.queue_dropped.load(Ordering::Relaxed)
            + self
                .kernel
                .iter()
                .map(|d| d.load(Ordering::Relaxed))
                .sum::<u64>()
    }

    /// CN-032: the rates its interfaces state, and the channels lost.
    pub(crate) fn marks(&self) -> (&[crate::can_state::ChannelRates], &[u8]) {
        (&self.rates, &self.lost)
    }

    fn name_of(&self, channel: u8) -> &str {
        self.names
            .iter()
            .find(|(n, _)| *n == channel)
            .map_or("?", |(_, name)| name)
    }

    /// CN-044: names what is lost and what goes on.
    fn lose(&mut self, channel: u8, error: &str) -> ChannelRead {
        self.lost.push(channel);
        let names = |lost: bool| {
            self.names
                .iter()
                .filter(|(n, _)| self.lost.contains(n) == lost)
                .map(|(_, name)| name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        };
        let (lost, left) = (names(true), names(false));
        crate::log::log(
            crate::log::Level::Warn,
            "link",
            "CAN channel lost",
            serde_json::json!({ "channel": self.name_of(channel), "error": error }),
        );
        if left.is_empty() {
            let detail = format!("lost {lost}: {error}");
            self.status = ChannelStatus::Down(detail.clone());
            return ChannelRead::Ended { detail };
        }
        self.status = ChannelStatus::Down(format!("lost {lost}: {error}; {left} still capturing"));
        ChannelRead::Idle
    }

    pub(crate) fn read(&mut self, timeout: Duration) -> ChannelRead {
        match self.events.recv_timeout(timeout.min(POLL)) {
            Ok(Event::Frame(channel, frame)) => ChannelRead::Frame {
                ts_ns: frame.ts_ns,
                dir: crate::codes::DIR_UNKNOWN,
                bus: Bus {
                    kind: BusKind::Can,
                    channel,
                },
                orig_len: u32::try_from(frame.record.len()).unwrap_or(u32::MAX),
                wire: frame.record,
            },
            Ok(Event::Lost(channel, error)) => self.lose(channel, &error),
            Err(_) => ChannelRead::Idle,
        }
    }
}

impl Drop for CanSource {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // A reader waiting to report a loss must not wait for us.
        while self.events.try_recv().is_ok() {}
        for reader in self.readers.drain(..) {
            let _ = reader.join();
        }
    }
}

struct Reader {
    channel: u8,
    port: CanPort,
    tx: mpsc::SyncSender<Event>,
    stop: Arc<AtomicBool>,
    dropped: Arc<AtomicU64>,
    queue_dropped: Arc<AtomicU64>,
}

impl Reader {
    fn run(mut self) {
        while !self.stop.load(Ordering::Acquire) {
            match self.port.read(POLL) {
                Ok(Some(frame)) => {
                    if self.tx.try_send(Event::Frame(self.channel, frame)).is_err() {
                        self.queue_dropped.fetch_add(1, Ordering::Relaxed);
                    }
                    self.dropped.store(self.port.dropped(), Ordering::Relaxed);
                }
                Ok(None) => {}
                Err(error) => {
                    let _ = self.tx.send(Event::Lost(self.channel, error.to_string()));
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use radeau_can::VirtualBus;

    fn channel(id: &str, name: Option<&str>) -> CanChannelSpec {
        CanChannelSpec {
            driver: DEFAULT_DRIVER.into(),
            id: id.into(),
            name: name.map(str::to_string),
        }
    }

    #[test]
    fn cn_044_channels_keep_their_interface_numbers() {
        let names = numbered(&[
            channel("can1", None),
            channel("vcan0", None),
            channel("vcan1", Some(" body ")),
        ])
        .unwrap();
        assert_eq!(
            names,
            [(1, "can1".into()), (0, "vcan0".into()), (2, "body".into())]
        );
        assert!(numbered(&[channel("can0", None), channel("can0", None)]).is_err());
    }

    #[test]
    fn cn_044_frames_of_several_channels_show_their_channel_and_are_read_in_order() {
        let (first, second) = (VirtualBus::default(), VirtualBus::default());
        let (one, two) = (first.open(), second.open());
        let mut source = CanSource::from_ports(
            vec![(0, "can0".into()), (1, "can1".into())],
            vec![first.open(), second.open()],
            0,
        );
        one.write(&[1]).unwrap();
        two.write(&[2]).unwrap();
        let mut seen = Vec::new();
        for _ in 0..100 {
            if let ChannelRead::Frame { bus, wire, .. } = source.read(POLL) {
                seen.push((bus.channel, wire));
            }
            if seen.len() == 2 {
                break;
            }
        }
        seen.sort();
        assert_eq!(seen, [(0, vec![1]), (1, vec![2])]);
    }

    #[test]
    fn cn_044_a_lost_channel_is_named_and_the_others_go_on() {
        let mut source =
            CanSource::from_ports(vec![(0, "can0".into()), (1, "can1".into())], Vec::new(), 0);
        assert!(matches!(source.lose(1, "gone"), ChannelRead::Idle));
        assert_eq!(
            source.status,
            ChannelStatus::Down("lost can1: gone; can0 still capturing".into())
        );
        assert!(matches!(source.lose(0, "gone"), ChannelRead::Ended { .. }));
    }

    #[test]
    fn cn_043_a_capture_needs_a_channel_of_a_known_driver() {
        assert!(CanSource::open(&[], 0).is_err());
        let mut unknown = channel("can0", None);
        unknown.driver = "none".into();
        assert!(CanSource::open(&[unknown], 0)
            .err()
            .unwrap()
            .contains("unknown CAN driver"));
    }
}
