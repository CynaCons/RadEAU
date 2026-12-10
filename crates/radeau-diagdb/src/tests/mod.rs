//! DG-040..048 against the synthetic fixtures (fixtures/odx, fixtures/dext;
//! regenerate them with their gen_*.py scripts, never by hand).
#![allow(clippy::type_complexity)]

use super::*;
use std::time::Instant;

fn fixture(rel: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures")
        .join(rel)
}

fn load(rel: &str) -> (DiagDb, Vec<Diagnostic>) {
    import_path(&fixture(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

fn svc<'a>(db: &'a DiagDb, ecu: &str, name: &str) -> &'a Service {
    db.ecu(ecu)
        .unwrap_or_else(|| panic!("no ECU {ecu}"))
        .services
        .iter()
        .find(|s| s.name == name)
        .unwrap_or_else(|| panic!("no service {name} in {ecu}"))
}

fn param<'a>(ps: &'a [Param], name: &str) -> &'a Param {
    ps.iter()
        .find(|p| p.name == name)
        .unwrap_or_else(|| panic!("no param {name}"))
}

fn errors(ds: &[Diagnostic]) -> Vec<&Diagnostic> {
    ds.iter()
        .filter(|d| d.severity == Severity::Error)
        .collect()
}

/// Fills `{Name:N}` placeholders from `values` (hex strings), the way an
/// agent turns a template into request bytes.
fn fill(template: &str, values: &[(&str, &str)]) -> Vec<u8> {
    let mut out = Vec::new();
    for tok in template.split_whitespace() {
        if let Some(inner) = tok.strip_prefix('{').and_then(|t| t.strip_suffix('}')) {
            let name = inner.split(':').next().unwrap();
            let hex = values.iter().find(|(n, _)| *n == name).unwrap().1;
            out.extend(
                (0..hex.len())
                    .step_by(2)
                    .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap()),
            );
        } else {
            out.push(u8::from_str_radix(tok, 16).unwrap());
        }
    }
    out
}

// ---------------------------------------------------------------- DG-040

#[test]
fn pdx_layers_inheritance_and_counts() {
    let (db, ds) = load("odx/synthetic-bcm.pdx");
    assert_eq!(db.kind, DbKind::Odx);
    assert_eq!(db.version.as_deref(), Some("2.2.0"));
    assert!(errors(&ds).is_empty(), "{ds:?}");
    let ids: Vec<&str> = db.ecus.iter().map(Ecu::id).collect();
    assert_eq!(ids, ["BCM", "BCM_HW2_SW5"]);
    let bv = db.ecu("BCM").unwrap();
    let ev = db.ecu("BCM_HW2_SW5").unwrap();
    assert_eq!(ev.name, "BCM", "an ECU variant names its base variant");
    // 22 own services + 2 from the functional group.
    assert_eq!(bv.services.len(), 24);
    // NOT-INHERITED drops 2, the variant adds 1.
    assert_eq!(ev.services.len(), 23);
    assert!(ev
        .services
        .iter()
        .all(|s| s.name != "DiagnosticSessionControl_Programming"));
    assert!(ev
        .services
        .iter()
        .all(|s| s.name != "ClearDiagnosticInformation_All"));
    assert_eq!(
        svc(&db, "BCM_HW2_SW5", "AmbientLightLevel_Read").defined_in,
        "BCM_HW2_SW5"
    );
    assert_eq!(svc(&db, "BCM_HW2_SW5", "VIN_Read").defined_in, "BCM");
    assert_eq!(svc(&db, "BCM", "TesterPresent").defined_in, "FG_Body");
    assert_eq!(bv.dids.len(), 9);
    assert_eq!(ev.dids.len(), 10);
    assert_eq!(bv.routines.len(), 2);
}

#[test]
fn pdx_services_byte_for_byte() {
    let (db, _) = load("odx/synthetic-bcm.pdx");
    let expect = [
        ("TesterPresent", "3E 00", Some(2)),
        ("DiagnosticSessionControl_Extended", "10 03", Some(2)),
        ("ECUReset_HardReset", "11 01", Some(2)),
        ("SecurityAccess_SendKey_Level1", "27 02 {Key:4}", Some(6)),
        ("VIN_Read", "22 F1 90", Some(3)),
        ("VIN_Write", "2E F1 90 {VIN:17}", Some(20)),
        ("ReadDataByIdentifier_Measurements", "22 {DID:2}", Some(3)),
        ("RoutineControl_SelfTest_Results", "31 03 02 01", Some(4)),
        ("RoutineControl_EraseMemory_Start", "31 01 FF 00 {MemoryAddress:*}", None),
        ("CommunicationControl_DisableRxAndTx", "28 03 01", Some(3)),
        ("ClearDiagnosticInformation_All", "14 FF FF FF", Some(4)),
        ("ReadDTCInformation_ReportDTCByStatusMask", "19 02 {DTCStatusMask:1}", Some(3)),
        (
            "Authentication_VerifyCertificateUnidirectional",
            "29 01 {CommunicationConfiguration:1} {LengthOfCertificateClient:2} {CertificateClient:*}",
            None,
        ),
    ];
    for (name, template, len) in expect {
        let s = svc(&db, "BCM", name);
        assert_eq!(s.request_template, template, "{name}");
        assert_eq!(s.request_length, len, "{name}");
    }
    // One service in full: write VIN.
    let w = svc(&db, "BCM", "VIN_Write");
    assert_eq!(
        (w.sid, w.did, w.subfunction),
        (Some(0x2E), Some(0xF190), None)
    );
    assert_eq!(
        fill(
            &w.request_template,
            &[("VIN", "5741555A5A5A38563046413132333435")]
        )
        .len(),
        19,
        "a 16-byte value fills a 17-byte slot short: the template says 17"
    );
    let bytes = fill(
        &w.request_template,
        &[("VIN", "5741555A5A5A385630464131323334353A")],
    );
    assert_eq!(&bytes[..3], &[0x2E, 0xF1, 0x90]);
    assert_eq!(bytes.len(), 20);
    let vin = param(&w.params, "VIN");
    assert_eq!((vin.byte_pos, vin.bit_length), (Some(3), Some(136)));
    assert_eq!(vin.base_type.as_deref(), Some("A_ASCIISTRING"));
    assert_eq!(w.sessions, ["Extended"]);
    assert_eq!(w.security, ["Level1"]);
    let pos: Vec<(&str, Option<u32>, Option<String>)> = w
        .positive_response
        .iter()
        .map(|p| (p.name.as_str(), p.byte_pos, p.coded_value.clone()))
        .collect();
    assert_eq!(
        pos,
        [
            ("SID_PR", Some(0), Some("0x6E".into())),
            ("DataIdentifier", Some(1), Some("0xF190".into()))
        ]
    );
    let codes: Vec<u8> = w.negative_responses.iter().map(|n| n.code).collect();
    assert_eq!(
        codes,
        [0x10, 0x11, 0x12, 0x13, 0x21, 0x22, 0x31, 0x33, 0x35, 0x78, 0x7F]
    );
    assert_eq!(w.addressing.as_deref(), Some("physical"));
    assert_eq!(
        svc(&db, "BCM", "ClearDiagnosticInformation_All")
            .addressing
            .as_deref(),
        Some("functional")
    );
}

#[test]
fn pdx_lengths_units_compu_tables_structures() {
    let (db, ds) = load("odx/synthetic-bcm.pdx");
    let auth = svc(&db, "BCM", "Authentication_VerifyCertificateUnidirectional");
    assert_eq!(
        param(&auth.params, "CertificateClient").length,
        Length::ParamLength {
            key: Some("LengthOfCertificateClient".into())
        }
    );
    assert_eq!(
        param(&auth.params, "LengthOfCertificateClient").kind,
        "lengthKey"
    );
    assert_eq!(
        param(&auth.positive_response, "ChallengeServer").length,
        Length::MinMax {
            min: Some(0),
            max: Some(4096),
            termination: Some("END-OF-PDU".into())
        }
    );
    let erase = svc(&db, "BCM", "RoutineControl_EraseMemory_Start");
    assert_eq!(
        param(&erase.params, "MemoryAddress").length,
        Length::LeadingLength { bits: Some(8) }
    );
    assert_eq!(erase.rid, Some(0xFF00));
    assert_eq!(erase.security, ["Level3"]);
    let serial = &db
        .ecu("BCM")
        .unwrap()
        .dids
        .iter()
        .find(|d| d.id == 0xF18C)
        .unwrap()
        .params[0];
    assert_eq!(
        serial.length,
        Length::MinMax {
            min: Some(4),
            max: Some(20),
            termination: Some("ZERO".into())
        }
    );
    let speed = &db
        .ecu("BCM")
        .unwrap()
        .dids
        .iter()
        .find(|d| d.id == 0x0100)
        .unwrap()
        .params[0];
    assert_eq!(speed.unit.as_deref(), Some("km/h"));
    let c = speed.compu.as_ref().unwrap();
    assert_eq!(
        (c.category.as_str(), c.factor, c.offset),
        ("LINEAR", Some(0.01), Some(0.0))
    );
    let temp = db
        .ecu("BCM")
        .unwrap()
        .dids
        .iter()
        .find(|d| d.id == 0x0102)
        .unwrap();
    assert_eq!(temp.name, "OutsideTemperature");
    assert_eq!(temp.params[0].compu.as_ref().unwrap().offset, Some(-40.0));
    let sess = &db
        .ecu("BCM")
        .unwrap()
        .dids
        .iter()
        .find(|d| d.id == 0xF186)
        .unwrap()
        .params[0];
    let table: Vec<(i64, &str)> = sess
        .compu
        .as_ref()
        .unwrap()
        .table
        .iter()
        .map(|e| (e.value, e.text.as_str()))
        .collect();
    assert_eq!(table, [(1, "Default"), (2, "Programming"), (3, "Extended")]);
    // DID table rows, structures flattened with their byte positions.
    let bat = db
        .ecu("BCM")
        .unwrap()
        .dids
        .iter()
        .find(|d| d.id == 0x0101)
        .unwrap();
    assert_eq!(bat.name, "BatteryStatus");
    assert_eq!(bat.length, Some(3));
    let p: Vec<(&str, Option<u32>, Option<u32>)> = bat
        .params
        .iter()
        .map(|p| (p.name.as_str(), p.byte_pos, p.bit_length))
        .collect();
    assert_eq!(
        p,
        [
            ("Voltage", Some(0), Some(8)),
            ("Current", Some(1), Some(16))
        ]
    );
    let m = svc(&db, "BCM", "ReadDataByIdentifier_Measurements");
    assert_eq!(m.did_table.as_deref(), Some("TAB_Measurements"));
    assert_eq!(param(&m.positive_response, "Data").length, Length::Table);
    // Bit-packed structure: four fields in one byte.
    let doors = db
        .ecu("BCM")
        .unwrap()
        .dids
        .iter()
        .find(|d| d.id == 0x0103)
        .unwrap();
    assert_eq!(doors.name, "Doors");
    let bits: Vec<(&str, Option<u32>, Option<u32>)> = doors
        .params
        .iter()
        .map(|p| (p.name.as_str(), p.bit_pos, p.bit_length))
        .collect();
    assert_eq!(
        bits,
        [
            ("Doors.DriverDoor", Some(0), Some(2)),
            ("Doors.PassengerDoor", Some(2), Some(2)),
            ("Doors.TrunkOpen", Some(4), Some(1)),
            ("Doors.Reserved", Some(5), Some(3))
        ]
    );
    assert_eq!(doors.length, Some(1));
    // PHYS-CONST coded through its (identical) compu method.
    let cc = svc(&db, "BCM", "CommunicationControl_DisableRxAndTx");
    assert_eq!(
        param(&cc.params, "CommunicationType")
            .coded_value
            .as_deref(),
        Some("0x01")
    );
    // An unsupported compu category is kept raw and said so.
    assert!(ds.iter().any(|d| d.message.contains("RAT-FUNC kept raw")));
}

#[test]
fn odx_201_bare_file_reads_the_same_services() {
    let (db, ds) = load("odx/synthetic-bcm-201.odx-d");
    assert_eq!(db.version.as_deref(), Some("2.0.1"));
    assert!(errors(&ds).is_empty(), "{ds:?}");
    let (pdx, _) = load("odx/synthetic-bcm.pdx");
    for (a, b) in db.ecus.iter().zip(&pdx.ecus) {
        let ta: Vec<&str> = a
            .services
            .iter()
            .map(|s| s.request_template.as_str())
            .collect();
        let tb: Vec<&str> = b
            .services
            .iter()
            .map(|s| s.request_template.as_str())
            .collect();
        assert_eq!(ta, tb);
    }
    // Comparams with <VALUE> and no subset document: names from the ID-REF.
    let bv = db.ecu("BCM").unwrap();
    assert_eq!(bv.timings.p2_ms, Some(50.0));
    assert_eq!(bv.logical_address, Some(0x1A01));
}

// ---------------------------------------------------------------- DG-041

#[test]
fn odx_sessions_security_timings_and_addresses() {
    let (db, _) = load("odx/synthetic-bcm.pdx");
    let bv = db.ecu("BCM").unwrap();
    let s: Vec<(&str, Option<u8>)> = bv
        .sessions
        .iter()
        .map(|s| (s.name.as_str(), s.id))
        .collect();
    assert_eq!(
        s,
        [
            ("Default", Some(1)),
            ("Programming", Some(2)),
            ("Extended", Some(3))
        ]
    );
    let l: Vec<(&str, Option<u8>, Option<u8>)> = bv
        .security_levels
        .iter()
        .map(|s| (s.name.as_str(), s.level, s.request_seed))
        .collect();
    assert_eq!(
        l,
        [("Level1", Some(1), Some(1)), ("Level3", Some(3), Some(5))]
    );
    assert_eq!(
        bv.timings,
        Timings {
            p2_ms: Some(50.0),
            p2_star_ms: Some(5000.0),
            s3_ms: Some(5000.0)
        }
    );
    assert_eq!(
        (
            bv.logical_address,
            bv.functional_address,
            bv.gateway_address,
            bv.tester_address
        ),
        (Some(0x1A01), Some(0xE400), Some(0x1001), Some(0x0E80))
    );
    // The ECU variant overrides P2 and inherits the rest.
    let ev = db.ecu("BCM_HW2_SW5").unwrap();
    assert_eq!(ev.timings.p2_ms, Some(80.0));
    assert_eq!(ev.timings.p2_star_ms, Some(5000.0));
    assert_eq!(ev.logical_address, Some(0x1A01));
    // The variant lost the service that enters Programming: its id is unknown.
    assert_eq!(
        ev.sessions
            .iter()
            .find(|s| s.name == "Programming")
            .unwrap()
            .id,
        None
    );
}

#[test]
fn odx_without_comparams_has_null_timings_and_addresses() {
    let (db, ds) = load("odx/synthetic-nocp.odx-d");
    assert!(errors(&ds).is_empty(), "{ds:?}");
    for e in &db.ecus {
        assert_eq!(e.timings, Timings::default());
        assert_eq!(
            (e.logical_address, e.functional_address, e.tester_address),
            (None, None, None)
        );
    }
    let json = serde_json::to_value(&db.ecus[0]).unwrap();
    assert!(json["timings"]["p2Ms"].is_null());
    assert!(json["logicalAddress"].is_null());
}

// ---------------------------------------------------------------- DG-042

#[test]
fn odx_broken_references_are_reported_per_element() {
    let (db, ds) = load("odx/broken-refs.odx-d");
    let errs: Vec<&str> = errors(&ds).iter().map(|d| d.message.as_str()).collect();
    for needle in [
        "unknown request reference RQ.DoesNotExist",
        "unknown DOP reference BV.BCM.DOP_Missing",
        "unknown parent layer reference BV.Missing",
        "unknown precondition state reference BV.BCM.S_Nowhere",
        "service has no readable request",
    ] {
        assert!(
            errs.iter().any(|e| e.contains(needle)),
            "missing {needle:?} in {errs:?}"
        );
    }
    // The rest still imports: the base variant keeps its services.
    assert_eq!(db.ecu("BCM").unwrap().services.len(), 24);
    assert_eq!(svc(&db, "BCM", "VIN_Read").request_template, "22 F1 90");
    // Diagnostics carry the element path.
    assert!(ds.iter().any(|d| d.path.contains("EcuSerialNumber_Read")));
}

#[test]
fn not_a_database_and_limits() {
    assert!(import_bytes("x.txt", b"hello").is_err());
    let e = import_bytes("x.odx-d", b"<ODX MODEL-VERSION=\"2.2.0\"></ODX>").unwrap_err();
    assert!(e.message.contains("no BASE-VARIANT"), "{e}");
    let e = import_bytes("x.pdx", b"PK\x03\x04garbage").unwrap_err();
    assert!(e.message.contains("ZIP"), "{e}");
    let big = vec![b' '; MAX_FILE_BYTES + 1];
    assert!(import_bytes("x.odx-d", &big)
        .unwrap_err()
        .message
        .contains("64 MiB"));
    // The uncompressed budget refuses a member that inflates past it.
    let pdx = std::fs::read(fixture("odx/synthetic-bcm.pdx")).unwrap();
    let err = zip::read(&pdx, |_| true, 1000).err().unwrap();
    assert!(err.contains("uncompressed limit"), "{err}");
}

/// A ZIP with stored members (what a PDX is), for the size test.
fn stored_zip(members: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in members {
        let mut crc = flate2::Crc::new();
        crc.update(data);
        let off = out.len() as u32;
        let head = |sig: u32, central: bool| {
            let mut h = sig.to_le_bytes().to_vec();
            if central {
                h.extend(20u16.to_le_bytes())
            }
            h.extend([20, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            h.extend(crc.sum().to_le_bytes());
            h.extend((data.len() as u32).to_le_bytes());
            h.extend((data.len() as u32).to_le_bytes());
            h.extend((name.len() as u16).to_le_bytes());
            h.extend(0u16.to_le_bytes());
            if central {
                h.extend([0; 8]);
                h.extend(0u32.to_le_bytes());
                h.extend(off.to_le_bytes());
            }
            h.extend(name.as_bytes());
            h
        };
        out.extend(head(0x0403_4b50, false));
        out.extend_from_slice(data);
        central.extend(head(0x0201_4b50, true));
    }
    let cd = out.len() as u32;
    out.extend(&central);
    out.extend(0x0605_4b50u32.to_le_bytes());
    out.extend([0; 4]);
    out.extend((members.len() as u16).to_le_bytes());
    out.extend((members.len() as u16).to_le_bytes());
    out.extend((central.len() as u32).to_le_bytes());
    out.extend(cd.to_le_bytes());
    out.extend(0u16.to_le_bytes());
    out
}

/// 50 MB of ODX inside a PDX, parsed under 5 s in a release build.
#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "timing budget is for release builds: cargo test --release"
)]
fn fifty_megabyte_pdx_under_five_seconds() {
    let base = std::fs::read_to_string(fixture("odx/synthetic-nocp.odx-d")).unwrap();
    let start = base.find("<DIAG-COMMS>").unwrap() + "<DIAG-COMMS>".len();
    let rq_start = base.find("<REQUESTS>").unwrap() + "<REQUESTS>".len();
    let mut svcs = String::new();
    let mut rqs = String::new();
    let mut i = 0u32;
    while svcs.len() + rqs.len() + base.len() < 50 * 1024 * 1024 {
        svcs.push_str(&format!(
            "<DIAG-SERVICE ID=\"G.S{i}\"><SHORT-NAME>Generated_{i}_Read</SHORT-NAME><LONG-NAME>Read generated value {i}</LONG-NAME><REQUEST-REF ID-REF=\"G.R{i}\"/></DIAG-SERVICE>\n"
        ));
        rqs.push_str(&format!(
            "<REQUEST ID=\"G.R{i}\"><SHORT-NAME>RQ_{i}</SHORT-NAME><PARAMS><PARAM xsi:type=\"CODED-CONST\" SEMANTIC=\"SERVICE-ID\"><SHORT-NAME>SID_RQ</SHORT-NAME><BYTE-POSITION>0</BYTE-POSITION><CODED-VALUE>34</CODED-VALUE><DIAG-CODED-TYPE xsi:type=\"STANDARD-LENGTH-TYPE\" BASE-DATA-TYPE=\"A_UINT32\"><BIT-LENGTH>8</BIT-LENGTH></DIAG-CODED-TYPE></PARAM><PARAM xsi:type=\"CODED-CONST\" SEMANTIC=\"ID\"><SHORT-NAME>DID</SHORT-NAME><BYTE-POSITION>1</BYTE-POSITION><CODED-VALUE>{}</CODED-VALUE><DIAG-CODED-TYPE xsi:type=\"STANDARD-LENGTH-TYPE\" BASE-DATA-TYPE=\"A_UINT32\"><BIT-LENGTH>16</BIT-LENGTH></DIAG-CODED-TYPE></PARAM></PARAMS></REQUEST>\n",
            i % 65536
        ));
        i += 1;
    }
    let mut doc = String::with_capacity(base.len() + svcs.len() + rqs.len());
    doc.push_str(&base[..start]);
    doc.push_str(&svcs);
    doc.push_str(&base[start..rq_start]);
    doc.push_str(&rqs);
    doc.push_str(&base[rq_start..]);
    assert!(doc.len() >= 50 * 1024 * 1024);
    let pdx = stored_zip(&[("BIG.odx-d", doc.as_bytes())]);
    drop(doc);
    let started = Instant::now();
    let (db, _) = import_bytes("big.pdx", &pdx).unwrap();
    let took = started.elapsed();
    let bv = db.ecu("BCM").unwrap();
    assert!(bv.services.len() > i as usize);
    eprintln!(
        "50 MB PDX: {} services per ECU in {took:?}",
        bv.services.len()
    );
    assert!(took.as_secs_f64() < 5.0, "took {took:?}");
}

// ---------------------------------------------------------------- DG-043

#[test]
fn dext_service_table_dids_routines_sessions_security() {
    let (db, ds) = load("dext/synthetic-dext.arxml");
    assert_eq!(db.kind, DbKind::Dext);
    assert_eq!(db.version.as_deref(), Some("AUTOSAR_00049.xsd"));
    assert!(errors(&ds).is_empty(), "{ds:?}");
    let e = db.ecu("BCM").unwrap();
    assert_eq!(e.services.len(), 28);
    let expect = [
        ("SessionControl_Extended", "10 03"),
        ("EcuReset_HardReset", "11 01"),
        ("EcuReset_Custom", "11 41"),
        ("SecurityAccess_Level1_RequestSeed", "27 01"),
        ("SecurityAccess_Level1_SendKey", "27 02 {Key:4}"),
        ("Read_VIN", "22 F1 90"),
        ("Write_VIN", "2E F1 90 {VIN:17}"),
        ("RoutineControl_EraseMemory_Start", "31 01 FF 00 {EraseMemory_Address:4}"),
        ("RoutineControl_SelfTest_Stop", "31 02 02 01"),
        ("IoControl_DoorStatus", "2F 01 03 {InputOutputControlParameter:1} {ControlState:*}"),
        ("ReadDtc_ByStatusMask", "19 02 {DTCStatusMask:1}"),
        ("ClearDiagnosticInformation", "14 {GroupOfDTC:3}"),
        ("CommunicationControl_DisableRxAndTx", "28 03 {CommunicationType:1}"),
        ("ControlDtcSetting_Off", "85 02"),
        ("RequestDownload", "34 {DataFormatIdentifier:1} {AddressAndLengthFormatIdentifier:1} {MemoryAddressAndSize:*}"),
    ];
    for (name, t) in expect {
        assert_eq!(svc(&db, "BCM", name).request_template, t, "{name}");
    }
    let ids: Vec<u16> = e.dids.iter().map(|d| d.id).collect();
    assert_eq!(
        ids,
        [0x0100, 0x0101, 0x0102, 0x0103, 0xF186, 0xF18C, 0xF190]
    );
    let bat = e.dids.iter().find(|d| d.id == 0x0101).unwrap();
    let p: Vec<(&str, Option<u32>, Option<u32>, Option<&str>)> = bat
        .params
        .iter()
        .map(|p| (p.name.as_str(), p.byte_pos, p.bit_length, p.unit.as_deref()))
        .collect();
    assert_eq!(
        p,
        [
            ("Voltage", Some(0), Some(8), Some("V")),
            ("Current", Some(1), Some(16), None)
        ]
    );
    assert_eq!(bat.length, Some(3));
    let vin = e.dids.iter().find(|d| d.id == 0xF190).unwrap();
    assert_eq!(vin.params[0].bit_length, Some(136));
    let serial = e.dids.iter().find(|d| d.id == 0xF18C).unwrap();
    assert_eq!(
        serial.params[0].length,
        Length::VariableArray { max: Some(20) }
    );
    let read_bat = svc(&db, "BCM", "Read_BatteryStatus");
    let rp: Vec<(&str, Option<u32>)> = read_bat
        .positive_response
        .iter()
        .map(|p| (p.name.as_str(), p.byte_pos))
        .collect();
    assert_eq!(
        rp,
        [
            ("SID", Some(0)),
            ("DataIdentifier", Some(1)),
            ("Voltage", Some(3)),
            ("Current", Some(4))
        ]
    );
    let r: Vec<(u16, &str, Vec<u8>)> = e
        .routines
        .iter()
        .map(|r| (r.id, r.name.as_str(), r.control_types.clone()))
        .collect();
    assert_eq!(
        r,
        [
            (0x0201, "SelfTest", vec![1, 2, 3]),
            (0xFF00, "EraseMemory", vec![1, 3])
        ]
    );
    let s: Vec<(&str, Option<u8>)> = e.sessions.iter().map(|s| (s.name.as_str(), s.id)).collect();
    assert_eq!(
        s,
        [
            ("Default", Some(1)),
            ("Programming", Some(2)),
            ("Extended", Some(3))
        ]
    );
    let l: Vec<(&str, Option<u8>, Option<u8>)> = e
        .security_levels
        .iter()
        .map(|s| (s.name.as_str(), s.level, s.request_seed))
        .collect();
    assert_eq!(
        l,
        [("Level1", Some(1), Some(1)), ("Level3", Some(3), Some(5))]
    );
    // Access permissions: the instance's own, else its class's.
    let w = svc(&db, "BCM", "Write_VIN");
    assert_eq!(
        (w.sessions.as_slice(), w.security.as_slice()),
        (&["Extended".to_string()][..], &["Level1".to_string()][..])
    );
    let clear = svc(&db, "BCM", "ClearDiagnosticInformation");
    assert_eq!(clear.sessions, ["Default", "Programming", "Extended"]);
}

#[test]
fn dext_authentication_services_on_newer_schemas() {
    let xml = r#"<?xml version="1.0"?>
<AUTOSAR xmlns="http://autosar.org/schema/r4.0"><AR-PACKAGES><AR-PACKAGE><SHORT-NAME>D</SHORT-NAME><ELEMENTS>
<DIAGNOSTIC-VERIFY-CERTIFICATE-UNIDIRECTIONAL><SHORT-NAME>VerifyCert</SHORT-NAME></DIAGNOSTIC-VERIFY-CERTIFICATE-UNIDIRECTIONAL>
<DIAGNOSTIC-DE-AUTHENTICATION><SHORT-NAME>DeAuth</SHORT-NAME></DIAGNOSTIC-DE-AUTHENTICATION>
<DIAGNOSTIC-SERVICE-TABLE><SHORT-NAME>T</SHORT-NAME><SERVICE-INSTANCE-REFS>
<SERVICE-INSTANCE-REF DEST="DIAGNOSTIC-VERIFY-CERTIFICATE-UNIDIRECTIONAL">/D/VerifyCert</SERVICE-INSTANCE-REF>
<SERVICE-INSTANCE-REF DEST="DIAGNOSTIC-DE-AUTHENTICATION">/D/DeAuth</SERVICE-INSTANCE-REF>
</SERVICE-INSTANCE-REFS></DIAGNOSTIC-SERVICE-TABLE></ELEMENTS></AR-PACKAGE></AR-PACKAGES></AUTOSAR>"#;
    let (db, _) = import_bytes("a.arxml", xml.as_bytes()).unwrap();
    assert_eq!(db.ecus[0].name, "T");
    let v = svc(&db, "T", "VerifyCert");
    assert_eq!((v.sid, v.subfunction), (Some(0x29), Some(0x01)));
    assert!(v.request_template.starts_with(
        "29 01 {CommunicationConfiguration:1} {LengthOfCertificateClient:2} {CertificateClient:*}"
    ));
    assert_eq!(svc(&db, "T", "DeAuth").request_template, "29 00");
}

// ---------------------------------------------------------------- DG-044

#[test]
fn dext_connection_and_timings_when_present_null_otherwise() {
    let (db, _) = load("dext/synthetic-dext.arxml");
    let e = db.ecu("BCM").unwrap();
    assert_eq!(
        (e.logical_address, e.tester_address, e.functional_address),
        (Some(0x1A01), Some(0x0E80), Some(0xE400))
    );
    assert_eq!(
        e.timings,
        Timings {
            p2_ms: Some(50.0),
            p2_star_ms: Some(5000.0),
            s3_ms: None
        }
    );
    let (min, ds) = load("dext/synthetic-dext-minimal.arxml");
    assert!(errors(&ds).is_empty(), "{ds:?}");
    let m = min.ecu("BCM").unwrap();
    assert_eq!(
        (m.logical_address, m.tester_address, m.functional_address),
        (None, None, None)
    );
    assert_eq!(m.timings, Timings::default());
    assert_eq!(m.services.len(), 28);
}

// ---------------------------------------------------------------- DG-045

#[test]
fn dext_broken_references_are_reported_per_element() {
    let (db, ds) = load("dext/broken-refs-dext.arxml");
    let errs: Vec<&str> = errors(&ds).iter().map(|d| d.message.as_str()).collect();
    for needle in [
        "unknown data identifier reference /BCM/DiagnosticExtract/DID_Missing",
        "unknown access permission reference /BCM/DiagnosticExtract/AP_Missing",
        "unknown session reference /BCM/DiagnosticExtract/Nowhere",
        "unknown TP connection reference /BCM/System/DoIpTpConfig/Conn_Missing",
        "service skipped: its data identifier is missing",
    ] {
        assert!(
            errs.iter().any(|e| e.contains(needle)),
            "missing {needle:?} in {errs:?}"
        );
    }
    let e = db.ecu("BCM").unwrap();
    assert_eq!(
        e.services.len(),
        27,
        "only the read with the missing DID is gone"
    );
    assert!(e.services.iter().all(|s| s.name != "Read_VehicleSpeed"));
    assert!(ds.iter().any(|d| d.path.contains("Read_VehicleSpeed")));
}

// ---------------------------------------------------------------- DG-047

#[test]
fn word_search_and_service_detail() {
    let (db, _) = load("odx/synthetic-bcm.pdx");
    let r = db
        .services(&ServiceQuery {
            query: Some("read VIN".into()),
            ..Default::default()
        })
        .unwrap();
    let names: Vec<(&str, &str)> = r
        .services
        .iter()
        .map(|s| (s.ecu.as_str(), s.name.as_str()))
        .collect();
    assert_eq!(names, [("BCM", "VIN_Read"), ("BCM_HW2_SW5", "VIN_Read")]);
    let r = db
        .services(&ServiceQuery {
            ecu: Some("bcm".into()),
            query: Some("Vehicle identification".into()),
            ..Default::default()
        })
        .unwrap();
    let names: Vec<&str> = r.services.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["VIN_Read", "VIN_Write"]);
    // DID hex finds the service.
    let r = db
        .services(&ServiceQuery {
            ecu: Some("BCM".into()),
            query: Some("f190".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(r.total, 2);
    // A multiplexed read matches on its table's DID names.
    let r = db
        .services(&ServiceQuery {
            ecu: Some("BCM".into()),
            query: Some("read battery".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(r.services.len(), 1);
    assert_eq!(r.services[0].name, "ReadDataByIdentifier_Measurements");
    assert_eq!(r.services[0].matched_dids[0].id, 0x0101);
    // SID filter, hex or number, and the limit.
    let r = db
        .services(&ServiceQuery {
            ecu: Some("BCM".into()),
            sid: Some(query::SidParam::Text("0x27".into())),
            limit: Some(3),
            ..Default::default()
        })
        .unwrap();
    assert_eq!((r.total, r.services.len(), r.truncated), (4, 3, true));
    let r = db
        .services(&ServiceQuery {
            sid: Some(query::SidParam::Num(0x31)),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(r.total, 4);
    assert!(db
        .services(&ServiceQuery {
            limit: Some(0),
            ..Default::default()
        })
        .is_err());
    assert!(db
        .services(&ServiceQuery {
            ecu: Some("Nope".into()),
            ..Default::default()
        })
        .unwrap_err()
        .contains("BCM_HW2_SW5"));
    // Detail.
    let d = db.service(Some("BCM_HW2_SW5"), "VIN_Read").unwrap();
    assert_eq!(d.ecu.timings.p2_ms, Some(80.0));
    assert_eq!(d.ecu.logical_address, Some(0x1A01));
    assert_eq!(d.dids.len(), 1);
    assert_eq!(d.dids[0].id, 0xF190);
    assert!(db
        .service(None, "VIN_Read")
        .unwrap_err()
        .contains("pass `ecu`"));
    assert_eq!(
        db.service(None, "AmbientLightLevel_Read").unwrap().ecu.id,
        "BCM_HW2_SW5"
    );
    assert_eq!(
        db.service(Some("BCM"), "read vehicle identification number")
            .unwrap()
            .service
            .name,
        "VIN_Read"
    );
    let m = db
        .service(Some("BCM"), "ReadDataByIdentifier_Measurements")
        .unwrap();
    let ids: Vec<u16> = m.dids.iter().map(|d| d.id).collect();
    assert_eq!(ids, [0x0101, 0x0102, 0x0103], "the table's rows only");
    let json = serde_json::to_value(&d).unwrap();
    assert_eq!(json["service"]["requestTemplate"], "22 F1 90");
    assert_eq!(
        json["service"]["positiveResponse"][2]["type"],
        "A_ASCIISTRING"
    );
}

// ---------------------------------------------------------------- DG-048

#[test]
fn database_timings_by_target_address() {
    let (db, _) = load("odx/synthetic-bcm.pdx");
    // Base and variant share 0x1A01: the longer P2 wins.
    let t = db.timings_for_address(0x1A01).unwrap();
    assert_eq!((t.p2_ms, t.p2_star_ms), (Some(80.0), Some(5000.0)));
    assert_eq!(db.timings_for_address(0xE400).unwrap().p2_ms, Some(80.0));
    assert!(db.timings_for_address(0x1234).is_none());
    let (dext, _) = load("dext/synthetic-dext.arxml");
    assert_eq!(dext.timings_for_address(0x1A01).unwrap().p2_ms, Some(50.0));
    let (nocp, _) = load("odx/synthetic-nocp.odx-d");
    assert!(nocp.timings_for_address(0x1A01).is_none());
}

#[test]
// DG-050: the DoIP console names a captured request from the database.
fn dg_050_captured_request_matches_the_longest_template() {
    let (db, _) = load("odx/synthetic-bcm.pdx");
    assert_eq!(template_prefix("2E F1 90 {VIN:17}"), [0x2e, 0xf1, 0x90]);
    assert_eq!(template_prefix("{X:2} 01"), Vec::<u8>::new());
    let vin = svc(&db, "BCM", "VIN_Read").request_template.clone();
    let bytes = template_prefix(&vin);
    let addr = db.ecu("BCM").unwrap().logical_address;
    let (_, name) = db.match_request(addr, &bytes).unwrap();
    assert_eq!(name, "VIN_Read");
    // Unknown address: every ECU is searched.
    let (_, name) = db.match_request(Some(0x7777), &[0x3e, 0x00]).unwrap();
    assert_eq!(name, "TesterPresent");
    assert!(db.match_request(None, &[0xba]).is_none());
}
