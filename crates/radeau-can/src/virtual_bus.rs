//! CN-042: the in-process virtual CAN bus. Every other open port receives a
//! frame one port writes, in the order written; each port's queue is bounded
//! and counts what it could not take.

use std::{
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc, Arc, Mutex,
    },
    time::Duration,
};

use crate::{CanError, CanPort};

/// Frames a port holds before it drops.
pub const QUEUE: usize = 4096;

#[derive(Debug)]
struct Peer {
    id: u64,
    tx: mpsc::SyncSender<Vec<u8>>,
    dropped: Arc<AtomicU64>,
}

#[derive(Debug, Default)]
struct Shared {
    peers: Vec<Peer>,
    next: u64,
}

/// A virtual bus; clones are the same bus.
#[derive(Debug, Clone, Default)]
pub struct VirtualBus(Arc<Mutex<Shared>>);

impl VirtualBus {
    /// CN-049: a port whose every read blocks for `block`, as a hung driver
    /// does; for tests of the watchdog.
    #[doc(hidden)]
    pub fn open_stalled(&self, block: Duration) -> CanPort {
        let mut port = self.open();
        if let CanPort::Virtual(virtual_port) = &mut port {
            virtual_port.stall = Some(block);
        }
        port
    }

    pub fn open(&self) -> CanPort {
        let (tx, rx) = mpsc::sync_channel(QUEUE);
        let dropped = Arc::new(AtomicU64::new(0));
        let mut shared = self.0.lock().expect("virtual bus poisoned");
        let id = shared.next;
        shared.next += 1;
        shared.peers.push(Peer {
            id,
            tx,
            dropped: dropped.clone(),
        });
        CanPort::Virtual(VirtualPort {
            id,
            bus: self.clone(),
            rx,
            dropped,
            stall: None,
        })
    }
}

/// One node on a [`VirtualBus`]; it leaves the bus when dropped.
#[derive(Debug)]
pub struct VirtualPort {
    id: u64,
    bus: VirtualBus,
    rx: mpsc::Receiver<Vec<u8>>,
    dropped: Arc<AtomicU64>,
    stall: Option<Duration>,
}

impl VirtualPort {
    pub(crate) fn read(&self, timeout: Duration) -> Result<Option<Vec<u8>>, CanError> {
        if let Some(block) = self.stall {
            std::thread::sleep(block);
        }
        match self.rx.recv_timeout(timeout) {
            Ok(frame) => Ok(Some(frame)),
            Err(mpsc::RecvTimeoutError::Timeout) => Ok(None),
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(CanError::Lost),
        }
    }

    pub(crate) fn write(&self, frame: &[u8]) -> Result<(), CanError> {
        let shared = self.bus.0.lock().map_err(|_| CanError::Lost)?;
        for peer in shared.peers.iter().filter(|p| p.id != self.id) {
            if peer.tx.try_send(frame.to_vec()).is_err() {
                peer.dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
        Ok(())
    }

    pub(crate) fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

impl Drop for VirtualPort {
    fn drop(&mut self) {
        if let Ok(mut shared) = self.bus.0.lock() {
            shared.peers.retain(|p| p.id != self.id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WAIT: Duration = Duration::from_millis(100);

    fn record(port: &mut CanPort, wait: Duration) -> Option<Vec<u8>> {
        port.read(wait).unwrap().map(|r| r.record)
    }

    #[test]
    fn cn_042_a_frame_reaches_every_other_port_in_order() {
        let bus = VirtualBus::default();
        let (mut sender, mut first, mut second) = (bus.open(), bus.open(), bus.open());
        for i in 0..10u8 {
            sender.write(&[i]).unwrap();
        }
        for port in [&mut first, &mut second] {
            for i in 0..10u8 {
                assert_eq!(record(port, WAIT), Some(vec![i]));
            }
        }
        assert_eq!(record(&mut sender, Duration::ZERO), None);
    }

    #[test]
    fn cn_042_a_port_that_is_not_read_counts_what_it_lost() {
        let bus = VirtualBus::default();
        let (sender, slow) = (bus.open(), bus.open());
        for _ in 0..QUEUE + 3 {
            sender.write(&[0]).unwrap();
        }
        assert_eq!(slow.dropped(), 3);
        drop(slow);
        sender.write(&[1]).unwrap();
    }

    #[test]
    fn cn_042_ports_work_across_threads() {
        let bus = VirtualBus::default();
        let mut receiver = bus.open();
        let sender = bus.open();
        let writer = std::thread::spawn(move || sender.write(&[7]));
        assert_eq!(record(&mut receiver, Duration::from_secs(5)), Some(vec![7]));
        writer.join().unwrap().unwrap();
    }
}
