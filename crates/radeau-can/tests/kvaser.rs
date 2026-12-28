//! CN-048, CN-049, CN-061: the CANlib port against the stand-in library
//! (examples/canlib_standin.rs), which `cargo test` builds beside this test.

use std::{path::PathBuf, time::Duration};

use radeau_can::{kvaser::Canlib, CanError, CanPort, Received};

const WAIT: Duration = Duration::from_millis(100);

fn standin() -> Canlib {
    // Cargo puts examples in target/<profile>/examples; how deep the test
    // binary itself lies below <profile> depends on the Cargo version.
    let file = format!(
        "{}canlib_standin{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    );
    let test = std::env::current_exe().unwrap();
    let path: PathBuf = test
        .ancestors()
        .map(|dir| dir.join("examples").join(&file))
        .find(|path| path.is_file())
        .expect("the stand-in library; build it with: cargo test -p radeau-can");
    Canlib::at(&path).expect("build it with: cargo test -p radeau-can")
}

fn open(channel: u8) -> CanPort {
    let id = if channel == 0 {
        "virtual-0".to_string()
    } else {
        format!("1000-{channel}")
    };
    standin().open(&id, 500_000, None).unwrap()
}

fn frame(port: &mut CanPort) -> Received {
    port.read(WAIT).unwrap().expect("a frame")
}

#[test]
fn cn_048_channels_are_listed_with_stable_names() {
    let channels = standin().channels().unwrap();
    assert_eq!(channels.len(), 7);
    assert_eq!(channels[0].id, "virtual-0");
    assert!(channels[0].virtual_bus);
    assert_eq!(channels[1].id, "1000-1");
    assert_eq!(channels[1].device, "Stand-in adapter");
    assert!(channels[1].fd);
}

#[test]
fn cn_048_classic_and_fd_frames_arrive_at_the_chosen_rates() {
    let mut classic = open(0);
    let (first, second) = (frame(&mut classic), frame(&mut classic));
    assert_eq!(first.record[..8], [0, 0, 1, 0, 8, 0, 0, 0]);
    assert!(second.ts_ns >= first.ts_ns);
    assert_eq!(classic.read(WAIT), Ok(None));

    let mut fd = standin().open("1000-1", 500_000, Some(2_000_000)).unwrap();
    let record = frame(&mut fd).record;
    assert_eq!(record[..8], [0x80, 0, 1, 1, 64, 5, 0, 0]);
    assert_eq!(record.len(), 72);
}

#[test]
fn cn_061_a_port_only_listens() {
    // The stand-in refuses to go on the bus unless silence was asked for.
    let port = open(1);
    assert_eq!(port.write(&[0; 8]), Err(CanError::ReadOnly));
    let refused = standin().open("1000-6", 500_000, None).unwrap_err();
    assert!(refused.contains("listen-only"), "{refused}");
}

#[test]
fn cn_049_driver_errors_carry_the_driver_text() {
    let refused = standin().open("1000-4", 500_000, None).unwrap_err();
    assert!(refused.contains("No access (-31)"), "{refused}");

    let mut unplugged = open(2);
    frame(&mut unplugged);
    let lost = unplugged.read(WAIT).unwrap_err().to_string();
    assert!(lost.contains("Hardware not present"), "{lost}");

    let mut long = open(5);
    let bad = long.read(WAIT).unwrap_err().to_string();
    assert!(bad.contains("200 bytes"), "{bad}");
}

#[test]
fn cn_049_what_cannot_be_opened_says_why() {
    let library = standin();
    let rate = library.open("virtual-0", 123, None).unwrap_err();
    assert!(rate.contains("500000"), "{rate}");
    assert!(library
        .open("9-9", 500_000, None)
        .unwrap_err()
        .contains("not there"));
    assert!(Canlib::at(std::path::Path::new("no-such-library")).is_err());
}

#[cfg(not(windows))]
#[test]
fn cn_048_the_installed_driver_is_looked_for_on_windows_only() {
    assert!(Canlib::system().unwrap_err().contains("Windows only"));
}
