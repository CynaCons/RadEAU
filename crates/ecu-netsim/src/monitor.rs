//! The monitor link (NS-001, NS-003): handshake, serialized records, bounded
//! writer queues and gap records.

use std::{
    io::{self, Write},
    net::TcpListener,
    sync::mpsc,
    thread,
};

// NS-003: monitor clients have bounded writer queues; overflow is reported as a gap record.
pub(crate) const QUEUE: usize = 4096;

pub(crate) const HANDSHAKE: &str = "{\"link\":\"ecu-netsim-monitor\",\"version\":1,\"scenario\":\"sensor-fusion\",\"ports\":[{\"id\":1,\"name\":\"camera\",\"ip\":\"10.42.0.11\"},{\"id\":2,\"name\":\"radar\",\"ip\":\"10.42.0.12\"},{\"id\":3,\"name\":\"lidar\",\"ip\":\"10.42.0.13\"},{\"id\":4,\"name\":\"dynamics\",\"ip\":\"10.42.0.14\"},{\"id\":5,\"name\":\"fusion\",\"ip\":\"10.42.0.20\"},{\"id\":6,\"name\":\"tester\",\"ip\":\"10.42.0.99\"}]}\n";

#[derive(Clone)]
pub(crate) struct Record {
    // PT-007: virtual switch timestamp in ns, serialized on the monitor link and pcap export.
    pub(crate) time: u64,
    pub(crate) port: u16,
    pub(crate) frame: Vec<u8>,
}

pub(crate) struct Client {
    pub(crate) tx: mpsc::SyncSender<Vec<u8>>,
    pub(crate) dropped: u32,
    pub(crate) first: u64,
}

pub(crate) fn accept(listener: &TcpListener, clients: &mut Vec<Client>) {
    loop {
        match listener.accept() {
            Ok((mut stream, _)) => {
                // The writer owns every potentially blocking operation.  In
                // particular, a peer that does not read its handshake cannot
                // delay either the virtual switch or other monitor clients.
                let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(QUEUE);
                if tx.try_send(HANDSHAKE.as_bytes().to_vec()).is_ok() {
                    thread::spawn(move || {
                        while let Ok(bytes) = rx.recv() {
                            if stream.write_all(&bytes).is_err() {
                                break;
                            }
                        }
                    });
                    clients.push(Client {
                        tx,
                        dropped: 0,
                        first: 0,
                    });
                }
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return,
            Err(_) => return,
        }
    }
}

pub(crate) fn fanout(clients: &mut [Client], record: Record) {
    for c in clients {
        if c.dropped != 0 {
            match c
                .tx
                .try_send(gap(c.first, c.dropped, record.time.saturating_sub(c.first)))
            {
                Ok(()) => c.dropped = 0,
                Err(mpsc::TrySendError::Full(_)) => {
                    c.dropped = c.dropped.saturating_add(1);
                    continue;
                }
                Err(mpsc::TrySendError::Disconnected(_)) => continue,
            }
        }
        match c.tx.try_send(record_bytes(&record)) {
            Ok(()) => (),
            Err(mpsc::TrySendError::Full(_)) => {
                if c.dropped == 0 {
                    c.first = record.time;
                }
                c.dropped = c.dropped.saturating_add(1)
            }
            Err(mpsc::TrySendError::Disconnected(_)) => (),
        }
    }
}

pub(crate) fn record_bytes(r: &Record) -> Vec<u8> {
    // PT-007: monitor records carry the virtual switch timestamp in ns.
    let mut out = Vec::new();
    out.extend_from_slice(&(11 + r.frame.len() as u32).to_be_bytes());
    out.extend_from_slice(&r.time.to_be_bytes());
    out.extend_from_slice(&r.port.to_be_bytes());
    out.push(0);
    out.extend_from_slice(&r.frame);
    out
}

pub(crate) fn gap(time: u64, dropped: u32, span: u64) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&23u32.to_be_bytes());
    out.extend_from_slice(&time.to_be_bytes());
    out.extend_from_slice(&0xffffu16.to_be_bytes());
    out.push(0xff);
    out.extend_from_slice(&dropped.to_be_bytes());
    out.extend_from_slice(&span.to_be_bytes());
    out
}
