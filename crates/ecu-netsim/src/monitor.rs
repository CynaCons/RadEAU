//! The monitor link (NS-001, NS-003): handshake, serialized records, bounded
//! writer queues and gap records.

use std::{
    io::{self, Read, Write},
    net::{TcpListener, TcpStream},
    sync::mpsc,
    thread,
};

/// AU-034: frames RadEAU injects on a monitor connection enter the switch
/// on this port (one past the tester), routed like any node's traffic.
pub(crate) const INJECT_PORT: u16 = 7;
/// Largest inject record body (as RadEAU's `simlink::MAX_RECORD_LEN`).
const MAX_INJECT_RECORD: usize = 64 * 1024;

// NS-003: monitor clients have bounded writer queues; overflow is reported as a gap record.
pub(crate) const QUEUE: usize = 4096;

pub(crate) const HANDSHAKE: &str = "{\"link\":\"ecu-netsim-monitor\",\"version\":2,\"scenario\":\"sensor-fusion\",\"ports\":[{\"id\":1,\"name\":\"camera\",\"ip\":\"10.42.0.11\"},{\"id\":2,\"name\":\"radar\",\"ip\":\"10.42.0.12\"},{\"id\":3,\"name\":\"lidar\",\"ip\":\"10.42.0.13\"},{\"id\":4,\"name\":\"dynamics\",\"ip\":\"10.42.0.14\"},{\"id\":5,\"name\":\"fusion\",\"ip\":\"10.42.0.20\"},{\"id\":6,\"name\":\"tester\",\"ip\":\"10.42.0.99\"}]}\n";

/// NS-007: the handshake line, naming the control channel's port when it has
/// one that answers without a token.
pub(crate) fn handshake(control_port: Option<u16>) -> String {
    match control_port {
        Some(port) => HANDSHAKE.replacen(
            "\"ports\":",
            &format!("\"controlPort\":{port},\"ports\":"),
            1,
        ),
        None => HANDSHAKE.to_string(),
    }
}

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

pub(crate) fn accept(
    listener: &TcpListener,
    clients: &mut Vec<Client>,
    inject: &mpsc::SyncSender<Vec<u8>>,
    handshake: &str,
) {
    loop {
        match listener.accept() {
            Ok((mut stream, _)) => {
                // MO-001: on macOS (BSD) an accepted socket inherits the
                // listener's O_NONBLOCK, so the writer and inject reader
                // would fail with WouldBlock at once; both block by design.
                if stream.set_nonblocking(false).is_err() {
                    continue;
                }
                // AU-034: the same connection carries inject records back.
                if let Ok(reader) = stream.try_clone() {
                    let inject = inject.clone();
                    thread::spawn(move || read_injects(reader, inject));
                }
                // The writer owns every potentially blocking operation.  In
                // particular, a peer that does not read its handshake cannot
                // delay either the virtual switch or other monitor clients.
                let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(QUEUE);
                if tx.try_send(handshake.as_bytes().to_vec()).is_ok() {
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

/// AU-034: reads `{u32 length, u64 time, u16 port, u8 direction, frame}`
/// records from a monitor client; frame bodies go to the switch. Gap and
/// control records are skipped; a bad length ends the reader.
pub(crate) fn read_injects(mut stream: TcpStream, inject: mpsc::SyncSender<Vec<u8>>) {
    let _ = stream.set_read_timeout(None);
    let mut buf = Vec::new();
    let mut scratch = [0u8; 8192];
    loop {
        while let Some(record) = next_inject(&mut buf) {
            match record {
                Ok(Some(frame)) => {
                    // A full switch queue drops the frame, as a busy port would.
                    if let Err(mpsc::TrySendError::Disconnected(_)) = inject.try_send(frame) {
                        return;
                    }
                }
                Ok(None) => {}
                Err(()) => return,
            }
        }
        match stream.read(&mut scratch) {
            Ok(0) | Err(_) => return,
            Ok(n) => buf.extend_from_slice(&scratch[..n]),
        }
    }
}

/// The next complete record in `buf`: `Some(Ok(Some(frame)))` for a frame,
/// `Some(Ok(None))` for a gap or control record, `Some(Err)` for a bad length,
/// `None` when more bytes are needed.
#[allow(clippy::type_complexity)]
pub(crate) fn next_inject(buf: &mut Vec<u8>) -> Option<Result<Option<Vec<u8>>, ()>> {
    if buf.len() < 4 {
        return None;
    }
    let length = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
    if !(11..=MAX_INJECT_RECORD).contains(&length) {
        return Some(Err(()));
    }
    if buf.len() < 4 + length {
        return None;
    }
    let record: Vec<u8> = buf.drain(..4 + length).collect();
    let port = u16::from_be_bytes([record[12], record[13]]);
    let frame = &record[15..];
    if port >= 0xfffe || frame.len() < 14 {
        return Some(Ok(None));
    }
    Some(Ok(Some(frame.to_vec())))
}

/// CN-040: the switch port CAN records name (no Ethernet port).
const CAN_PORT: u16 = 8;

pub(crate) fn fanout(clients: &mut [Client], record: Record) {
    send(clients, record.time, &record_bytes(&record));
}

/// CN-040: one CAN frame (a link type 227 record) of `channel`.
pub(crate) fn fanout_can(clients: &mut [Client], time: u64, channel: u8, frame: &[u8]) {
    send(
        clients,
        time,
        &bus_record(time, CAN_PORT, [1, channel], frame),
    );
}

fn send(clients: &mut [Client], time: u64, bytes: &[u8]) {
    for c in clients {
        if c.dropped != 0 {
            match c
                .tx
                .try_send(gap(c.first, c.dropped, time.saturating_sub(c.first)))
            {
                Ok(()) => c.dropped = 0,
                Err(mpsc::TrySendError::Full(_)) => {
                    c.dropped = c.dropped.saturating_add(1);
                    continue;
                }
                Err(mpsc::TrySendError::Disconnected(_)) => continue,
            }
        }
        match c.tx.try_send(bytes.to_vec()) {
            Ok(()) => (),
            Err(mpsc::TrySendError::Full(_)) => {
                if c.dropped == 0 {
                    c.first = time;
                }
                c.dropped = c.dropped.saturating_add(1)
            }
            Err(mpsc::TrySendError::Disconnected(_)) => (),
        }
    }
}

pub(crate) fn record_bytes(r: &Record) -> Vec<u8> {
    bus_record(r.time, r.port, [0, 0], &r.frame)
}

/// A version 2 frame record: `{u32 length, u64 time, u16 port, u8 direction,
/// u8 bus kind, u8 channel, frame}`.
fn bus_record(time: u64, port: u16, bus: [u8; 2], frame: &[u8]) -> Vec<u8> {
    // PT-007: monitor records carry the virtual switch timestamp in ns.
    let mut out = Vec::new();
    out.extend_from_slice(&(13 + frame.len() as u32).to_be_bytes());
    out.extend_from_slice(&time.to_be_bytes());
    out.extend_from_slice(&port.to_be_bytes());
    out.push(0);
    out.extend_from_slice(&bus);
    out.extend_from_slice(frame);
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
