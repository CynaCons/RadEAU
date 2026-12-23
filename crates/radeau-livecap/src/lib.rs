//! Safe, runtime-loaded Npcap/libpcap access (CP-010, CP-011, CP-012, CP-013).

mod ffi;

use std::borrow::Cow;
use std::fmt;

/// CP-033: TCP (DoIP on 13400/3496, SOME/IP over TCP) and AVTP (0x22F0) were left
/// out, so a live trace and its recording silently lacked them while a
/// remote capture (no filter) had them. `vlan` stays last: BPF reads every
/// term after it inside the tag. DG-034: the DoIP tester needs TCP 13400 in
/// the trace to match its messages to captured frames.
/// CP-046: ICMP, LLDP, MACsec and EAPOL are part of it.
pub const DEFAULT_FILTER: &str =
    "udp or tcp or icmp or icmp6 or igmp or arp or ether proto 0x88f7 or ether proto 0x22f0 or ether proto 0x88cc or ether proto 0x88e5 or ether proto 0x888e or vlan";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkType {
    Ethernet,
    NullLoopback,
    Other(i32),
}

impl From<i32> for LinkType {
    fn from(value: i32) -> Self {
        match value {
            1 => Self::Ethernet,
            0 => Self::NullLoopback,
            other => Self::Other(other),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub addresses: Vec<String>,
    pub up: bool,
    pub loopback: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Packet {
    pub ts_ns: u64,
    pub caplen_truncated: bool,
    /// CP-026: length on the wire (`pcap_pkthdr.len`); `data` holds only the
    /// captured bytes when the snap length cut the frame.
    pub orig_len: u32,
    pub data: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub recv: u64,
    pub drop: u64,
    pub ifdrop: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenError {
    message: String,
    remedy: String,
}

impl OpenError {
    fn new(message: impl Into<String>, status: Option<i32>) -> Self {
        let message = message.into();
        let remedy = remedy_for(&message, status).into_owned();
        Self { message, remedy }
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn remedy(&self) -> &str {
        &self.remedy
    }
}

impl fmt::Display for OpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.remedy)
    }
}

impl std::error::Error for OpenError {}

#[cfg(windows)]
const NOT_INSTALLED: &str = "Npcap is not installed — install it from https://npcap.com/#download (leave 'Restrict Npcap driver's access to Administrators only' unchecked)";
#[cfg(target_os = "macos")]
const NOT_INSTALLED: &str =
    "libpcap could not be loaded — macOS ships it in /usr/lib; check that the system library is intact";
#[cfg(not(any(windows, target_os = "macos")))]
const NOT_INSTALLED: &str =
    "libpcap is not installed — install the libpcap package for this Linux distribution";
#[cfg(windows)]
const NPCAP_RESTRICTED: &str = "Npcap is restricted to administrators — reinstall Npcap without that option or run RadEAU as administrator";
/// CP-045: the command that grants capture rights to this program. File
/// capabilities do not survive the mount an AppImage runs from, so an
/// AppImage is started with ambient capabilities instead. The command follows
/// the sentence on its own line.
#[cfg(target_os = "linux")]
fn linux_caps(appimage: Option<&str>, exe: &str) -> String {
    match appimage {
        Some(path) => format!(
            "No permission to capture. Quit RadEAU, then start it with capture rights:\nsudo -E setpriv --reuid=$(id -u) --regid=$(id -g) --init-groups --inh-caps=+net_raw,+net_admin --ambient-caps=+net_raw,+net_admin \"{path}\""
        ),
        None => format!(
            "No permission to capture. Grant it once, then start again:\nsudo setcap cap_net_raw,cap_net_admin+eip \"{exe}\""
        ),
    }
}
/// MO-003: macOS captures through /dev/bpf*, which only root may open until
/// the access_bpf group (Wireshark's ChmodBPF package) grants it.
#[cfg(target_os = "macos")]
const MACOS_BPF: &str = "no access to /dev/bpf* — install Wireshark's ChmodBPF package (adds you to the access_bpf group; log out and in), or run RadEAU with sudo";
const NOT_FOUND: &str = "interface not found — refresh the interface list";
const BUSY: &str = "device is in use by another capture";

fn remedy_for(message: &str, status: Option<i32>) -> Cow<'static, str> {
    let lower = message.to_ascii_lowercase();
    if lower.contains("loader failed")
        || lower.contains("not installed")
        || lower.contains("could not load")
        || lower.contains("cannot open shared object")
        || lower.contains("specified module could not be found")
    {
        return NOT_INSTALLED.into();
    }
    if lower.contains("no such device")
        || lower.contains("system cannot find the device")
        || lower.contains("device not found")
        || lower.contains("filename, directory name, or volume label syntax is incorrect")
    {
        return NOT_FOUND.into();
    }
    if lower.contains("busy") || lower.contains("in use by another") {
        return BUSY.into();
    }
    #[cfg(windows)]
    if lower.contains("restricted access")
        || lower.contains("access is denied")
        || lower.contains("access denied")
        || lower.contains("administrator")
    {
        return NPCAP_RESTRICTED.into();
    }
    #[cfg(target_os = "linux")]
    if status == Some(ffi::PCAP_ERROR_PERM_DENIED)
        || lower.contains("operation not permitted")
        || lower.contains("permission denied")
    {
        let appimage = std::env::var("APPIMAGE").ok();
        let exe =
            std::env::current_exe().map_or_else(|_| "radeau".into(), |p| p.display().to_string());
        return linux_caps(appimage.as_deref(), &exe).into();
    }
    #[cfg(target_os = "macos")]
    if status == Some(ffi::PCAP_ERROR_PERM_DENIED)
        || lower.contains("operation not permitted")
        || lower.contains("permission denied")
        || lower.contains("/dev/bpf")
    {
        return MACOS_BPF.into();
    }
    let _ = status;
    "live capture could not be opened — check the interface and capture-driver diagnostics".into()
}

/// Maps a runtime libpcap diagnostic to the same actionable text used while
/// opening a device.
pub fn capture_error_remedy(message: &str) -> String {
    remedy_for(message, None).into_owned()
}

pub fn library_version() -> Result<String, String> {
    ffi::library_version()
}

pub fn list_devices() -> Result<Vec<Device>, String> {
    // CP-011: device ids/descriptions/addresses/flags come directly from libpcap.
    let mut devices = ffi::list_devices()?;
    devices.retain(|device| carries_network_frames(&device.id));
    Ok(devices)
}

/// libpcap also lists sources that carry no network frames (D-Bus, Bluetooth,
/// netfilter, USB monitors); there is nothing RadEAU could show from them.
fn carries_network_frames(id: &str) -> bool {
    !["dbus-", "bluetooth", "nflog", "nfqueue", "usbmon"]
        .iter()
        .any(|prefix| id.starts_with(prefix))
}

pub struct LiveCapture {
    raw: ffi::RawCapture,
    pub precision_ns: bool,
    pub link_type: LinkType,
    pub warnings: Vec<String>,
}

/// CP-042: kernel buffer of a live capture. libpcap's default (2 MiB) holds
/// about 30 frames on loopback, whose 64 KiB MTU gives each frame a 64 KiB
/// slot in immediate mode: one burst of large segments (an agent's
/// `trace_query` answer on the same host) overflowed it and the capture lost
/// DoIP segments around it. 16 MiB holds about 250 such frames, and thousands
/// on a 1500-byte NIC.
pub const LIVE_BUFFER_BYTES: u32 = 16 * 1024 * 1024;

impl LiveCapture {
    pub fn open(id: &str, filter: Option<&str>) -> Result<Self, OpenError> {
        // CP-010 and CP-012: open the runtime-loaded capture library with live-session settings.
        Self::open_bulk(id, filter, Some(LIVE_BUFFER_BYTES), true)
    }

    /// Like [`open`](Self::open), for throughput rather than latency (CP-030):
    /// a kernel buffer of `buffer_bytes`, and immediate mode off when
    /// `immediate` is false, so Linux uses its block-based TPACKET_V3 ring,
    /// which carries hundreds of Mbit/s with fewer wake-ups (packets then wait
    /// up to 100 ms in the kernel).
    pub fn open_bulk(
        id: &str,
        filter: Option<&str>,
        buffer_bytes: Option<u32>,
        immediate: bool,
    ) -> Result<Self, OpenError> {
        let (raw, precision_ns, datalink, warnings) =
            ffi::RawCapture::open(id, filter, buffer_bytes, immediate)
                .map_err(|(message, status)| OpenError::new(message, status))?;
        Ok(Self {
            raw,
            precision_ns,
            link_type: datalink.into(),
            warnings,
        })
    }

    pub fn datalink(&self) -> i32 {
        self.raw.datalink()
    }

    pub fn next_packet(&mut self) -> Result<Option<Packet>, String> {
        self.raw.next(self.precision_ns)
    }

    /// Reads one packet without copying it: `f` gets the timestamp (ns), the
    /// length on the wire and the captured bytes. `None` after at most 100 ms
    /// with no packet, so a reader can notice a stop request (CP-029).
    pub fn next_with<R>(
        &mut self,
        f: impl FnOnce(u64, u32, &[u8]) -> R,
    ) -> Result<Option<R>, String> {
        self.raw.next_with(self.precision_ns, f)
    }

    pub fn stats(&mut self) -> Result<Stats, String> {
        self.raw.stats()
    }
}

/// Transmit handle on one interface (RB-012). Frames are complete Ethernet II
/// frames without FCS; the driver pads short frames.
pub struct Injector {
    raw: ffi::RawInjector,
}

impl Injector {
    pub fn open(id: &str) -> Result<Self, OpenError> {
        let raw = ffi::RawInjector::open(id)
            .map_err(|(message, status)| OpenError::new(message, status))?;
        Ok(Self { raw })
    }

    pub fn send(&mut self, frame: &[u8]) -> Result<(), String> {
        self.raw.send(frame)
    }
}

/// Converts a DLT_NULL record to the Ethernet II shape consumed downstream.
/// Records too short to contain the loopback family header remain malformed.
pub fn null_loopback_to_ethernet(data: Vec<u8>) -> Vec<u8> {
    let Some(family_bytes) = data.get(..4).and_then(|bytes| bytes.try_into().ok()) else {
        return data;
    };
    let ether_type = match u32::from_ne_bytes(family_bytes) {
        2 => 0x0800_u16,
        23 | 24 | 28 | 30 => 0x86dd_u16,
        _ => 0xffff_u16,
    };
    let mut ethernet = Vec::with_capacity(14 + data.len() - 4);
    ethernet.extend_from_slice(&[0; 6]);
    ethernet.extend_from_slice(&[0x02, 0, 0, 0, 0, 1]);
    ethernet.extend_from_slice(&ether_type.to_be_bytes());
    ethernet.extend_from_slice(&data[4..]);
    ethernet
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CP-042: the live buffer holds at least 250 loopback-sized slots (64 KiB
    /// MTU), where libpcap's 2 MiB default held about 30 and dropped frames.
    #[test]
    fn cp_042_live_buffer_holds_a_loopback_burst() {
        const LOOPBACK_SLOT: u32 = 65_536;
        const { assert!(LIVE_BUFFER_BYTES / LOOPBACK_SLOT >= 250) };
        const { assert!(LIVE_BUFFER_BYTES / (2 * 1024 * 1024) >= 8) };
    }

    #[test]
    fn cp_033_default_filter_keeps_tcp_and_avtp() {
        // CP-033: DoIP (TCP) and AVTP reach a live trace and its recording;
        // `vlan` last, since BPF reads every term after it inside the tag.
        let terms: Vec<&str> = DEFAULT_FILTER.split(" or ").collect();
        assert!(terms.contains(&"tcp"));
        assert!(terms.contains(&"ether proto 0x22f0"));
        // CP-046
        assert!(terms.contains(&"ether proto 0x88cc") && terms.contains(&"icmp"));
        assert_eq!(terms.last(), Some(&"vlan"));
    }

    #[test]
    fn failure_remedies_are_specific() {
        // CP-013: privilege, missing-driver, not-found, and busy failures map to remedies.
        assert_eq!(remedy_for("loader failed: missing", None), NOT_INSTALLED);
        assert_eq!(remedy_for("No such device exists", None), NOT_FOUND);
        assert_eq!(remedy_for("device busy", None), BUSY);
        #[cfg(windows)]
        assert_eq!(remedy_for("Restricted access", None), NPCAP_RESTRICTED);
        #[cfg(target_os = "linux")]
        assert!(
            remedy_for("Operation not permitted", Some(ffi::PCAP_ERROR_PERM_DENIED))
                .contains("cap_net_raw")
        );
        // MO-003: the BPF permission failure names ChmodBPF or sudo.
        #[cfg(target_os = "macos")]
        assert_eq!(
            remedy_for(
                "(cannot open BPF device) /dev/bpf0: Permission denied",
                Some(ffi::PCAP_ERROR_PERM_DENIED)
            ),
            MACOS_BPF
        );
    }

    #[test]
    fn null_loopback_ipv4_becomes_ethernet() {
        let mut raw = 2_u32.to_ne_bytes().to_vec();
        raw.extend_from_slice(&[0x45, 0, 0, 20]);
        let frame = null_loopback_to_ethernet(raw);
        assert_eq!(&frame[..6], &[0; 6]);
        assert_eq!(&frame[6..12], &[0x02, 0, 0, 0, 0, 1]);
        assert_eq!(&frame[12..14], &[0x08, 0x00]);
        assert_eq!(&frame[14..], &[0x45, 0, 0, 20]);
    }

    #[test]
    fn null_loopback_ipv6_families_become_ethernet() {
        for family in [23_u32, 24, 28, 30] {
            let mut raw = family.to_ne_bytes().to_vec();
            raw.extend_from_slice(&[0x60, 0, 0, 0]);
            let frame = null_loopback_to_ethernet(raw);
            assert_eq!(&frame[12..14], &[0x86, 0xdd], "family {family}");
            assert_eq!(&frame[14..], &[0x60, 0, 0, 0]);
        }
    }

    #[test]
    fn unknown_null_loopback_family_becomes_other_ether_type() {
        let mut raw = 999_u32.to_ne_bytes().to_vec();
        raw.extend_from_slice(&[1, 2, 3]);
        let frame = null_loopback_to_ethernet(raw);
        assert_eq!(&frame[12..14], &[0xff, 0xff]);
        assert_eq!(&frame[14..], &[1, 2, 3]);
    }

    #[test]
    fn short_null_loopback_record_stays_malformed_sized() {
        for raw in [vec![], vec![2], vec![2, 0], vec![2, 0, 0]] {
            assert_eq!(null_loopback_to_ethernet(raw.clone()), raw);
        }
    }

    #[test]
    fn enumeration_never_panics() {
        // CP-010 and CP-011: absence of the runtime library is a diagnostic, not a panic.
        match list_devices() {
            Ok(_) => {}
            Err(error) => assert_eq!(remedy_for(&error, None), NOT_INSTALLED),
        }
    }

    #[test]
    fn bogus_device_has_refresh_remedy_when_library_is_present() {
        if library_version().is_err() {
            eprintln!("capture library absent; bogus-device test skipped");
            return;
        }
        let error = match LiveCapture::open("radeau-device-that-does-not-exist", None) {
            Ok(_) => panic!("bogus capture device unexpectedly opened"),
            Err(error) => error,
        };
        // MO-003: macOS opens /dev/bpf* before it looks up the interface, so
        // without BPF access the permission remedy comes first.
        #[cfg(target_os = "macos")]
        if error.remedy() == MACOS_BPF {
            eprintln!("no /dev/bpf access: the permission remedy comes before the lookup");
            return;
        }
        assert_eq!(error.remedy(), NOT_FOUND, "raw error: {}", error.message());
    }

    #[test]
    fn injector_frames_reach_a_live_capture_rb_012() {
        // RB-012: a frame sent through the injector is seen by a capture on the
        // same interface. Skips where libpcap or capture privileges are missing.
        use std::time::{Duration, Instant};
        let Ok(devices) = list_devices() else {
            eprintln!("capture library absent; injector test skipped");
            return;
        };
        let Some(lo) = devices.iter().find(|d| d.loopback) else {
            eprintln!("loopback device absent; injector test skipped");
            return;
        };
        let mut capture = match LiveCapture::open(&lo.id, Some("ether proto 0x88b5")) {
            Ok(capture) if capture.link_type == LinkType::Ethernet => capture,
            Ok(_) => {
                eprintln!("loopback is not Ethernet-framed here; injector test skipped");
                return;
            }
            Err(error) => {
                eprintln!("no capture privilege; injector test skipped: {error}");
                return;
            }
        };
        let mut injector = Injector::open(&lo.id).expect("open injector on loopback");
        let mut frame = vec![0xFF; 6];
        frame.extend_from_slice(&[0x02, 0x52, 0x42, 0, 0, 0x30, 0x88, 0xB5]);
        frame.extend_from_slice(b"RadEAU rest-bus injector");
        injector.send(&frame).expect("send");
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if let Ok(Some(packet)) = capture.next_packet() {
                if packet.data == frame {
                    return;
                }
            }
        }
        panic!("injected frame was not captured");
    }

    #[test]
    fn quiet_interface_read_returns_cp_029() {
        // CP-029: a read on an interface with no traffic returns within its
        // wait, so stopping a capture never hangs until the next packet.
        use std::time::{Duration, Instant};
        let Ok(devices) = list_devices() else {
            eprintln!("capture library absent; quiet-read test skipped");
            return;
        };
        let Some(lo) = devices.iter().find(|d| d.loopback) else {
            eprintln!("loopback device absent; quiet-read test skipped");
            return;
        };
        // A filter nothing matches makes any interface quiet.
        let mut capture = match LiveCapture::open(&lo.id, Some("ether proto 0x88b6")) {
            Ok(capture) => capture,
            Err(error) => {
                eprintln!("no capture privilege; quiet-read test skipped: {error}");
                return;
            }
        };
        for _ in 0..3 {
            let t = Instant::now();
            assert!(capture.next_with(|_, _, _| ()).unwrap().is_none());
            assert!(
                t.elapsed() < Duration::from_millis(600),
                "quiet read blocked for {:?}",
                t.elapsed()
            );
        }
    }

    #[test]
    #[ignore = "requires an installed capture library and loopback adapter"]
    fn live_loopback_udp_smoke() {
        // CP-012: manual live loopback verification for real UDP traffic.
        use std::net::UdpSocket;
        use std::time::{Duration, Instant};

        let devices = match list_devices() {
            Ok(devices) => devices,
            Err(error) => {
                eprintln!("capture library absent; loopback smoke skipped: {error}");
                return;
            }
        };
        for device in &devices {
            eprintln!(
                "device id={:?} description={:?} loopback={}",
                device.id, device.description, device.loopback
            );
        }
        let Some(loopback) = devices.iter().find(|device| device.loopback) else {
            eprintln!("loopback device absent; loopback smoke skipped");
            return;
        };
        let mut capture =
            LiveCapture::open(&loopback.id, Some(DEFAULT_FILTER)).unwrap_or_else(|error| {
                panic!(
                    "could not open loopback: {}; raw: {}",
                    error,
                    error.message()
                )
            });
        eprintln!(
            "loopback datalink={} link_type={:?}",
            capture.datalink(),
            capture.link_type
        );
        assert_eq!(capture.link_type, LinkType::NullLoopback);
        let socket = UdpSocket::bind("127.0.0.1:0").expect("bind UDP sender");
        socket
            .send_to(b"RadEAU live capture smoke", "127.0.0.1:30490")
            .expect("send UDP datagram");

        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            match capture.next_packet() {
                Ok(Some(packet)) => {
                    let frame = null_loopback_to_ethernet(packet.data);
                    assert!(
                        frame.len() >= 34,
                        "captured frame too short: {}",
                        frame.len()
                    );
                    assert_eq!(&frame[12..14], &[0x08, 0x00]);
                    assert_eq!(&frame[26..30], &[127, 0, 0, 1]);
                    return;
                }
                Ok(None) => {}
                Err(error) => panic!("loopback read failed: {error}"),
            }
        }
        panic!("no loopback packet received within 2 seconds");
    }
}

#[cfg(all(test, target_os = "linux"))]
mod caps_tests {
    use super::*;

    /// CP-045
    #[test]
    fn the_capture_rights_command_names_this_program_cp_045() {
        let tarball = linux_caps(None, "/opt/radeau/radeau");
        assert!(
            tarball.ends_with("\nsudo setcap cap_net_raw,cap_net_admin+eip \"/opt/radeau/radeau\"")
        );
        let image = linux_caps(
            Some("/home/u/RadEAU.AppImage"),
            "/tmp/.mount_x/usr/bin/radeau",
        );
        assert!(image.contains("--ambient-caps=+net_raw,+net_admin \"/home/u/RadEAU.AppImage\""));
        assert!(!image.contains("setcap") && !image.contains(".mount_"));
    }
}
