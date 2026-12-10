//! DG-055 and DG-057 vectors: DIDs and RIDs with and without the synthetic
//! ODX database (fixtures/odx/synthetic-bcm.pdx), and one vector per
//! decoded service and 0x19 sub-function.

use super::*;

/// The synthetic BCM's logical address (fixtures/odx/gen_synthetic_pdx.py).
const BCM: u16 = 0x1A01;

fn pdx() -> DiagDb {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/odx/synthetic-bcm.pdx");
    radeau_diagdb::import_path(&path).expect("synthetic pdx").0
}

fn plain(uds: &[u8]) -> UdsDecoded {
    decode(uds, &Ctx::default())
}

fn value<'a>(d: &'a UdsDecoded, name: &str) -> &'a str {
    d.fields
        .iter()
        .find(|f| f.name == name)
        .map(|f| f.value.as_str())
        .unwrap_or_else(|| panic!("no field {name} in {:?}", d.fields))
}

fn values<'a>(d: &'a UdsDecoded, name: &str) -> Vec<&'a str> {
    d.fields
        .iter()
        .filter(|f| f.name == name)
        .map(|f| f.value.as_str())
        .collect()
}

const VIN: &[u8; 17] = b"WVWZZZ1KZ6W000001";

/// 62 F1 90 <VIN> F1 8C "SN-0042" 00
fn multi_did_response() -> Vec<u8> {
    let mut r = vec![0x62, 0xF1, 0x90];
    r.extend_from_slice(VIN);
    r.extend_from_slice(&[0xF1, 0x8C]);
    r.extend_from_slice(b"SN-0042\0");
    r
}

#[test]
fn dg_055_multi_did_read_split_without_a_database() {
    let d = plain(&multi_did_response());
    assert_eq!(
        values(&d, "DID"),
        ["0xF190 · VIN", "0xF18C · ECUSerialNumber"]
    );
    assert_eq!(value(&d, "VIN"), "\"WVWZZZ1KZ6W000001\"");
    assert_eq!(value(&d, "ECUSerialNumber"), "\"SN-0042\"");
    assert_eq!(
        d.detail,
        "VIN = \"WVWZZZ1KZ6W000001\" · ECUSerialNumber = \"SN-0042\""
    );
    // Offsets cover the records exactly; nothing is left over.
    let serial = d
        .fields
        .iter()
        .find(|f| f.name == "ECUSerialNumber")
        .unwrap();
    assert_eq!((serial.offset, serial.len), (22, 8));
    assert!(d.fields.iter().all(|f| f.name != "Remaining bytes"));
    // The request names both DIDs.
    let q = plain(&[0x22, 0xF1, 0x90, 0xF1, 0x8C]);
    assert_eq!(q.detail, "VIN · ECUSerialNumber");
}

#[test]
fn dg_055_multi_did_read_split_with_the_synthetic_odx() {
    let db = pdx();
    let ctx = Ctx {
        db: Some(&db),
        ecu: Some(BCM),
        request: Some(&[0x22, 0xF1, 0x90, 0xF1, 0x8C]),
    };
    let d = decode(&multi_did_response(), &ctx);
    // Names from the database, lengths from it (17, then zero-terminated).
    assert_eq!(values(&d, "DID"), ["0xF190 · VIN", "0xF18C · SerialNumber"]);
    assert_eq!(value(&d, "SerialNumber"), "\"SN-0042\"");
    assert_eq!(
        d.detail,
        "VIN = \"WVWZZZ1KZ6W000001\" · SerialNumber = \"SN-0042\""
    );
    // Scaled values with units, a text table, bit fields.
    let mut speed = vec![0x62, 0x01, 0x00, 0x04, 0xD2];
    let doors = [0x01, 0x03, 0b0001_0110];
    speed.extend_from_slice(&doors);
    let d = decode(
        &speed,
        &Ctx {
            request: None,
            ..ctx
        },
    );
    assert_eq!(value(&d, "VehicleSpeed"), "12.34 km/h");
    assert_eq!(value(&d, "Doors.DriverDoor"), "Open");
    assert_eq!(value(&d, "Doors.PassengerDoor"), "Ajar");
    assert_eq!(value(&d, "Doors.TrunkOpen"), "1");
    assert!(d
        .detail
        .starts_with("VehicleSpeed = 12.34 km/h · Doors = DriverDoor Open"));
    // Same bytes, no database: no split is invented for unknown DIDs.
    let d = plain(&speed);
    assert_eq!(values(&d, "DID"), ["0x0100 · DID 0x0100"]);
}

#[test]
fn dg_055_routine_named_and_result_decoded() {
    let db = pdx();
    let ctx = Ctx {
        db: Some(&db),
        ecu: Some(BCM),
        request: None,
    };
    let d = decode(&[0x71, 0x01, 0xFF, 0x00, 0x02], &ctx);
    assert_eq!(value(&d, "Routine control type"), "0x01 · startRoutine");
    assert_eq!(value(&d, "RID"), "0xFF00 · Start Routine Erase Memory");
    assert_eq!(value(&d, "RoutineStatus"), "2");
    assert_eq!(
        d.detail,
        "startRoutine · Start Routine Erase Memory · RoutineStatus = 2"
    );
    // Without the database: the ISO name, the status record as bytes.
    let d = plain(&[0x71, 0x01, 0xFF, 0x00, 0x02]);
    assert_eq!(value(&d, "RID"), "0xFF00 · eraseMemory");
    assert_eq!(value(&d, "Routine status record"), "02");
    // Write and IO control name their DID.
    let d = decode(&[0x6E, 0xF1, 0x90], &ctx);
    assert_eq!(value(&d, "DID"), "0xF190 · VIN");
    let d = plain(&[0x2F, 0xF1, 0x86, 0x03, 0x02]);
    assert_eq!(value(&d, "Control parameter"), "0x03 · shortTermAdjustment");
}

#[test]
fn dg_057_session_reset_clear_security_comm_dtc_setting() {
    let d = plain(&[0x50, 0x03, 0x00, 0x32, 0x01, 0xF4]);
    assert_eq!(value(&d, "Session"), "0x03 · extendedDiagnosticSession");
    assert_eq!(value(&d, "P2"), "50 ms");
    assert_eq!(value(&d, "P2*"), "5000 ms");
    assert_eq!(
        d.detail,
        "extendedDiagnosticSession · P2 50 ms, P2* 5000 ms"
    );
    let d = plain(&[0x10, 0x82]);
    assert_eq!(
        value(&d, "Session"),
        "0x02 · programmingSession · suppressPosRspMsgIndicationBit"
    );
    let d = plain(&[0x51, 0x04, 0x0A]);
    assert_eq!(value(&d, "Reset type"), "0x04 · enableRapidPowerShutDown");
    assert_eq!(value(&d, "Power down time"), "10 s");
    assert_eq!(
        value(&plain(&[0x11, 0x01]), "Reset type"),
        "0x01 · hardReset"
    );
    assert_eq!(
        value(&plain(&[0x14, 0xFF, 0xFF, 0xFF]), "Group of DTC"),
        "0xFFFFFF · all groups"
    );
    assert_eq!(
        value(&plain(&[0x14, 0x01, 0x23, 0x45]), "Group of DTC"),
        "0x012345 · P0123-45"
    );
    let d = plain(&[0x67, 0x03, 0x11, 0x22, 0x33, 0x44]);
    assert_eq!(value(&d, "Security"), "0x03 · requestSeed level 2");
    assert_eq!(value(&d, "Seed"), "11 22 33 44");
    assert_eq!(
        d.detail,
        "requestSeed level 2 · seed ECU → tester (4 bytes)"
    );
    let d = plain(&[0x27, 0x04, 0xEE, 0xDD, 0xCC, 0xBB]);
    assert_eq!(value(&d, "Security"), "0x04 · sendKey level 2");
    assert_eq!(value(&d, "Key"), "EE DD CC BB");
    let d = plain(&[0x28, 0x03, 0x01]);
    assert_eq!(value(&d, "Control type"), "0x03 · disableRxAndTx");
    assert_eq!(
        value(&d, "Communication type"),
        "0x01 · normalCommunicationMessages, all networks"
    );
    assert_eq!(
        value(&plain(&[0x85, 0x02]), "DTC setting type"),
        "0x02 · off"
    );
    assert_eq!(
        value(&plain(&[0xC5, 0x01]), "DTC setting type"),
        "0x01 · on"
    );
}

#[test]
fn dg_057_read_dtc_information_sub_functions() {
    // 0x01: number of DTCs by status mask.
    let d = plain(&[0x19, 0x01, 0x09]);
    assert_eq!(
        value(&d, "Report type"),
        "0x01 · reportNumberOfDTCByStatusMask"
    );
    assert_eq!(
        value(&d, "DTC status mask"),
        "0x09 · testFailed, confirmedDTC"
    );
    let d = plain(&[0x59, 0x01, 0xFF, 0x01, 0x00, 0x03]);
    assert_eq!(value(&d, "DTC format"), "0x01 · ISO_14229-1_DTCFormat");
    assert_eq!(value(&d, "DTC count"), "3");
    // 0x02: three DTCs with named status bits.
    let d = plain(&[
        0x59, 0x02, 0xFF, //
        0x01, 0x23, 0x45, 0x09, //
        0x52, 0x10, 0x00, 0x2F, //
        0xC1, 0x00, 0x87, 0x04,
    ]);
    assert_eq!(values(&d, "DTC 1"), ["0x012345 · P0123-45"],);
    assert_eq!(value(&d, "DTC 2"), "0x521000 · C1210-00");
    assert_eq!(value(&d, "DTC 3"), "0xC10087 · U0100-87");
    assert_eq!(value(&d, "DTC 1 status"), "0x09 · testFailed, confirmedDTC");
    assert_eq!(
        value(&d, "DTC 2 status"),
        "0x2F · testFailed, testFailedThisOperationCycle, pendingDTC, confirmedDTC, testFailedSinceLastClear"
    );
    assert_eq!(value(&d, "DTC 3 status"), "0x04 · pendingDTC");
    assert!(d
        .detail
        .starts_with("reportDTCByStatusMask · P0123-45 [0x09 · testFailed, confirmedDTC]"));
    // 0x04: snapshot by DTC number.
    let d = plain(&[0x19, 0x04, 0x01, 0x23, 0x45, 0xFF]);
    assert_eq!(value(&d, "DTC"), "0x012345 · P0123-45");
    assert_eq!(value(&d, "Snapshot record number"), "0xFF · all");
    let d = plain(&[
        0x59, 0x04, 0x01, 0x23, 0x45, 0x09, 0x01, 0x01, 0xF1, 0x90, 0xAA,
    ]);
    assert_eq!(value(&d, "DTC status"), "0x09 · testFailed, confirmedDTC");
    assert_eq!(value(&d, "Snapshot record number"), "0x01");
    assert_eq!(value(&d, "First DID"), "0xF190 · VIN");
    assert_eq!(value(&d, "Record data"), "AA");
    // 0x06: extended data by DTC number.
    let d = plain(&[0x19, 0x06, 0x01, 0x23, 0x45, 0x01]);
    assert_eq!(value(&d, "Extended data record number"), "0x01");
    let d = plain(&[0x59, 0x06, 0x01, 0x23, 0x45, 0x09, 0x01, 0x05]);
    assert_eq!(value(&d, "Extended data record number"), "0x01");
    assert_eq!(value(&d, "Record data"), "05");
    // 0x0A: supported DTCs, same records as 0x02.
    let d = plain(&[0x59, 0x0A, 0xFF, 0x01, 0x23, 0x45, 0x00]);
    assert_eq!(value(&d, "Report type"), "0x0A · reportSupportedDTC");
    assert_eq!(value(&d, "DTC 1 status"), "0x00 · none");
}

#[test]
fn dg_056_dg_057_transfer_fields_and_nrc_names() {
    let d = plain(&[
        0x34, 0x00, 0x44, 0x00, 0x08, 0x00, 0x00, 0x00, 0x00, 0x40, 0x00,
    ]);
    assert_eq!(
        value(&d, "Data format"),
        "0x00 · no compression, no encryption"
    );
    assert_eq!(
        value(&d, "Address and length format"),
        "0x44 · address 4 bytes, size 4 bytes"
    );
    assert_eq!(value(&d, "Memory address"), "0x00080000");
    assert_eq!(value(&d, "Memory size"), "16384 bytes");
    let d = plain(&[0x74, 0x20, 0x01, 0x02]);
    assert_eq!(value(&d, "maxNumberOfBlockLength"), "258");
    assert_eq!(max_block_length(&[0x74, 0x20, 0x01, 0x02]), Some(258));
    let d = plain(&[0x36, 0x05, 1, 2, 3]);
    assert_eq!(value(&d, "Block sequence counter"), "0x05");
    assert_eq!(value(&d, "Data"), "3 bytes");
    // Every ISO NRC is named, not just the common ones.
    let d = plain(&[0x7F, 0x36, 0x73]);
    assert_eq!(value(&d, "NRC"), "0x73 · wrongBlockSequenceCounter");
    assert_eq!(
        d.summary,
        "Negative response · TransferData · wrongBlockSequenceCounter"
    );
    assert_eq!(
        value(&plain(&[0x7F, 0x34, 0x70]), "NRC"),
        "0x70 · uploadDownloadNotAccepted"
    );
    assert_eq!(value(&plain(&[0x7F, 0x22, 0x01]), "NRC"), "0x01 · reserved");
}

#[test]
fn dg_055_names_without_database_and_short_input_never_panics() {
    for did in 0xF180..=0xF19Fu16 {
        assert!(uds_did_name(did).is_some(), "{did:04X}");
    }
    assert_eq!(uds_did_name(0xF17F), None);
    // Every prefix of every vector decodes without a panic.
    let vectors: [&[u8]; 6] = [
        &multi_did_response(),
        &[0x59, 0x02, 0xFF, 0x01, 0x23, 0x45, 0x09],
        &[0x34, 0x00, 0x44, 0, 8, 0, 0, 0, 0, 0x40, 0],
        &[0x50, 0x03, 0x00, 0x32, 0x01, 0xF4],
        &[0x71, 0x01, 0xFF, 0x00, 0x02],
        &[0x6F, 0xF1, 0x86, 0x03, 0x02],
    ];
    let db = pdx();
    for v in vectors {
        for n in 0..=v.len() {
            let _ = plain(&v[..n]);
            let _ = decode(
                &v[..n],
                &Ctx {
                    db: Some(&db),
                    ecu: Some(BCM),
                    request: Some(&[0x22, 0xF1]),
                },
            );
        }
    }
}

#[test]
fn every_truncation_and_random_payload_decodes_without_panic_dg_055_dg_057() {
    // DG-055, DG-057: truncated and hostile messages of every SID (request,
    // positive response, negative response), with and without the database
    // and a paired request, never panic and never claim bytes they lack.
    let db = pdx();
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let request = [0x22, 0xF1, 0x90, 0xF1, 0x8C];
    for sid in 0..=255u8 {
        for len in 0..24usize {
            for _ in 0..8 {
                let mut uds = vec![sid];
                uds.extend((1..len).map(|_| next() as u8));
                for ctx in [
                    Ctx::default(),
                    Ctx {
                        db: Some(&db),
                        ecu: Some(BCM),
                        request: Some(&request),
                    },
                ] {
                    let d = decode(&uds, &ctx);
                    for f in &d.fields {
                        assert!(f.offset + f.len <= uds.len().max(1), "{uds:02X?}: {f:?}");
                    }
                }
            }
        }
    }
}
