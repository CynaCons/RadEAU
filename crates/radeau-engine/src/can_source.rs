//! CN-043..CN-045: a capture from one or more CAN interfaces or adapter
//! channels. Each has its own thread, which opens and reads it, so a busy or
//! hung one cannot hold another up (CN-049); all of them feed one queue, which
//! keeps the frames in arrival order.

use std::{
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc, Arc,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use radeau_can::{bounded, kvaser, socketcan, CanPort, Received};
use serde::{Deserialize, Serialize};

use crate::channel::{ChannelRead, ChannelStatus};
use crate::frame::{Bus, BusKind};

/// CN-045: frames waiting for the capture thread: two seconds of two full 1 Mbit/s
/// buses, four times over.
const QUEUE: usize = 65_536;
const POLL: Duration = Duration::from_millis(100);
const DEFAULT_DRIVER: &str = "socketcan";
const KVASER: &str = "kvaser";
/// CN-049: how long a driver may take to list its channels or to open one.
const DRIVER_LIMIT: Duration = Duration::from_secs(5);
/// CN-049: a reader silent this long is stuck in a driver call. A read itself
/// returns after [`POLL`].
const STUCK: Duration = Duration::from_secs(3);

/// One channel of a CAN capture, as `capture_start` takes it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CanChannelSpec {
    #[serde(default = "default_driver")]
    pub driver: String,
    /// The interface, `can0` or `vcan0`, or the adapter channel as the list
    /// names it.
    pub id: String,
    /// What the Trace and recordings call the channel; the interface name
    /// when not given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// CN-048: bit rate of an adapter channel; 500 kbit/s when not given.
    /// A SocketCAN interface keeps the system's rate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bitrate: Option<u32>,
    /// Data phase rate, which makes an adapter channel CAN FD.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_bitrate: Option<u32>,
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
    /// The adapter's name, when a driver gives one.
    pub device: Option<String>,
    /// SRS_can §2: how far this driver has been checked.
    pub support: &'static str,
}

/// What the picker shows: the channels, and why a driver offers none.
#[derive(Debug, Clone, Default, Serialize)]
pub struct CanInterfacesDto {
    pub interfaces: Vec<CanInterfaceDto>,
    pub notes: Vec<String>,
}

/// Every CAN interface and adapter channel this machine offers.
pub fn interfaces() -> CanInterfacesDto {
    let mut found = CanInterfacesDto {
        interfaces: socketcan_interfaces(),
        notes: Vec::new(),
    };
    // The driver exists on Windows only; elsewhere there is nothing to say.
    if cfg!(windows) {
        let listed = bounded(DRIVER_LIMIT, || kvaser::Canlib::system()?.channels());
        match listed.and_then(|r| r) {
            Ok(channels) => {
                found
                    .interfaces
                    .extend(channels.into_iter().map(|c| CanInterfaceDto {
                        driver: KVASER,
                        id: c.id,
                        up: true,
                        virtual_bus: c.virtual_bus,
                        fd: c.fd,
                        bitrate: None,
                        data_bitrate: None,
                        listen_only: true,
                        device: Some(c.device),
                        support: kvaser::SUPPORT_LABEL,
                    }))
            }
            Err(error) => found.notes.push(format!("Kvaser: {error}")),
        }
    }
    found
}

/// The SocketCAN interfaces (none outside Linux).
fn socketcan_interfaces() -> Vec<CanInterfaceDto> {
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
            device: None,
            support: "Tested on virtual channels",
        })
        .collect()
}

/// The channel numbers of `channels`, by the rule a reopened recording uses:
/// `can<N>` is channel N when it is free, else the lowest free number.
fn numbered(channels: &[CanChannelSpec]) -> Result<Vec<(u8, String)>, String> {
    let mut names: Vec<(u8, String)> = Vec::with_capacity(channels.len());
    for channel in channels {
        let given = channel
            .name
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty());
        // An adapter channel's id is a serial number: call it can<N>.
        let name = match given {
            Some(name) => name.to_string(),
            None if channel.driver == DEFAULT_DRIVER => channel.id.clone(),
            None => (0..=u8::MAX)
                .map(|n| format!("can{n}"))
                .find(|can| {
                    !names.iter().any(|(_, other)| other == can)
                        && !channels.iter().any(|c| {
                            c.name.as_deref().map(str::trim) == Some(can)
                                || (c.driver == DEFAULT_DRIVER && c.id == *can)
                        })
                })
                .ok_or("too many CAN channels")?,
        };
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
    /// When each reader last came round, in milliseconds since `started`.
    beats: Vec<(u8, Arc<AtomicU64>)>,
    started: Instant,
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
        let openers = channels.iter().map(opener).collect::<Result<Vec<_>, _>>()?;
        let names = numbered(channels)?;
        let stated = socketcan_interfaces();
        let rates = names
            .iter()
            .zip(channels)
            .filter_map(|((number, _), channel)| {
                if channel.driver == KVASER {
                    let nominal = channel.bitrate.unwrap_or(kvaser::DEFAULT_BITRATE);
                    return Some((*number, Some(nominal), channel.data_bitrate));
                }
                let found = stated.iter().find(|i| i.id == channel.id.trim())?;
                Some((*number, found.bitrate, found.data_bitrate))
            })
            .collect();
        let mut source = Self::from_openers(names, openers, epoch_ns, DRIVER_LIMIT)?;
        source.rates = rates;
        Ok(source)
    }

    /// Opens every channel on the thread that will read it. One that fails or
    /// hangs fails the whole capture.
    fn from_openers(
        names: Vec<(u8, String)>,
        openers: Vec<Opener>,
        epoch_ns: u64,
        limit: Duration,
    ) -> Result<Self, String> {
        let (tx, events) = mpsc::sync_channel(QUEUE);
        let stop = Arc::new(AtomicBool::new(false));
        let queue_dropped = Arc::new(AtomicU64::new(0));
        let started = Instant::now();
        let mut kernel = Vec::new();
        let mut beats = Vec::new();
        let mut readers = Vec::new();
        let mut opened = Vec::new();
        for ((number, name), open) in names.iter().zip(openers) {
            let dropped = Arc::new(AtomicU64::new(0));
            kernel.push(Arc::clone(&dropped));
            let beat = Arc::new(AtomicU64::new(0));
            beats.push((*number, Arc::clone(&beat)));
            let (report, result) = mpsc::sync_channel(1);
            opened.push((name.clone(), result));
            let reader = Reader {
                channel: *number,
                tx: tx.clone(),
                stop: Arc::clone(&stop),
                dropped,
                queue_dropped: Arc::clone(&queue_dropped),
                beat,
                started,
            };
            readers.push(std::thread::spawn(move || match open() {
                Ok(port) => {
                    reader.beat();
                    if report.send(Ok(())).is_ok() {
                        reader.run(port);
                    }
                }
                Err(error) => {
                    let _ = report.send(Err(error));
                }
            }));
        }
        let source = Self {
            events,
            names,
            kernel,
            queue_dropped,
            stop,
            readers,
            beats,
            started,
            lost: Vec::new(),
            rates: Vec::new(),
            status: ChannelStatus::Up,
            epoch_ns,
        };
        for (name, result) in opened {
            // Dropping `source` on the way out stops the channels already open.
            result
                .recv_timeout(limit.saturating_sub(started.elapsed()))
                .map_err(|_| format!("{name}: the driver did not answer"))??;
        }
        Ok(source)
    }

    #[cfg(test)]
    fn from_ports(names: Vec<(u8, String)>, ports: Vec<CanPort>, epoch_ns: u64) -> Self {
        let openers = ports
            .into_iter()
            .map(|port| Box::new(move || Ok(port)) as Opener)
            .collect();
        Self::from_openers(names, openers, epoch_ns, DRIVER_LIMIT).unwrap()
    }

    /// CN-049: the channels whose reader has not come back from the driver.
    fn stuck(&self, limit: Duration) -> Option<u8> {
        let now = millis(self.started);
        let limit = u64::try_from(limit.as_millis()).unwrap_or(u64::MAX);
        self.beats
            .iter()
            .find(|(n, beat)| {
                !self.lost.contains(n) && now.saturating_sub(beat.load(Ordering::Relaxed)) > limit
            })
            .map(|(n, _)| *n)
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
        if let Some(channel) = self.stuck(STUCK) {
            return self.lose(channel, "the driver stopped answering");
        }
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
        // CN-049: Stop never waits long for a thread a driver holds; such a
        // thread is left behind and ends when the driver returns.
        let deadline = Instant::now() + 5 * POLL;
        for reader in self.readers.drain(..) {
            while !reader.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            if reader.is_finished() {
                let _ = reader.join();
            }
        }
    }
}

type Opener = Box<dyn FnOnce() -> Result<CanPort, String> + Send>;

fn opener(channel: &CanChannelSpec) -> Result<Opener, String> {
    let id = channel.id.trim().to_string();
    match channel.driver.as_str() {
        DEFAULT_DRIVER => Ok(Box::new(move || socketcan::open(&id))),
        KVASER => {
            let bitrate = channel.bitrate.unwrap_or(kvaser::DEFAULT_BITRATE);
            let data = channel.data_bitrate;
            Ok(Box::new(move || {
                kvaser::Canlib::system()
                    .and_then(|driver| driver.open(&id, bitrate, data))
                    .map_err(|error| format!("Kvaser {id}: {error}"))
            }))
        }
        other => Err(format!("unknown CAN driver '{other}'")),
    }
}

fn millis(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX)
}

struct Reader {
    channel: u8,
    tx: mpsc::SyncSender<Event>,
    stop: Arc<AtomicBool>,
    dropped: Arc<AtomicU64>,
    queue_dropped: Arc<AtomicU64>,
    beat: Arc<AtomicU64>,
    started: Instant,
}

impl Reader {
    fn beat(&self) {
        self.beat.store(millis(self.started), Ordering::Relaxed);
    }

    fn run(self, mut port: CanPort) {
        while !self.stop.load(Ordering::Acquire) {
            self.beat();
            match port.read(POLL) {
                Ok(Some(frame)) => {
                    if self.tx.try_send(Event::Frame(self.channel, frame)).is_err() {
                        self.queue_dropped.fetch_add(1, Ordering::Relaxed);
                    }
                    self.dropped.store(port.dropped(), Ordering::Relaxed);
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
            bitrate: None,
            data_bitrate: None,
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
    fn cn_049_a_hung_driver_loses_its_channel_and_stop_does_not_wait_for_it() {
        let bus = VirtualBus::default();
        let mut source = CanSource::from_ports(
            vec![(0, "can0".into())],
            vec![bus.open_stalled(Duration::from_secs(30))],
            0,
        );
        std::thread::sleep(STUCK + POLL);
        let ended = source.read(POLL);
        assert!(
            matches!(&ended, ChannelRead::Ended { detail } if detail.contains("stopped answering"))
        );
        let asked = Instant::now();
        drop(source);
        assert!(asked.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn cn_049_an_open_that_hangs_or_fails_fails_the_capture() {
        let hung: Opener = Box::new(|| {
            std::thread::sleep(Duration::from_secs(30));
            Err("late".into())
        });
        let asked = Instant::now();
        let error = CanSource::from_openers(
            vec![(0, "can0".into())],
            vec![hung],
            0,
            Duration::from_millis(200),
        )
        .err()
        .unwrap();
        assert_eq!(error, "can0: the driver did not answer");
        assert!(asked.elapsed() < Duration::from_secs(2));
        let failed: Opener = Box::new(|| Err("No access (-31)".into()));
        let error =
            CanSource::from_openers(vec![(0, "can0".into())], vec![failed], 0, DRIVER_LIMIT)
                .err()
                .unwrap();
        assert_eq!(error, "No access (-31)");
    }

    #[test]
    fn cn_048_adapter_channels_are_named_can_n() {
        let mut adapter = channel("1000-0", None);
        adapter.driver = KVASER.into();
        let mut second = adapter.clone();
        second.id = "1000-1".into();
        let names = numbered(&[adapter, channel("can0", None), second]).unwrap();
        assert_eq!(
            names,
            [(1, "can1".into()), (0, "can0".into()), (2, "can2".into())]
        );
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
