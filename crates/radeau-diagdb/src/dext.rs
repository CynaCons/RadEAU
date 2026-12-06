//! Classic AUTOSAR Diagnostic Extract importer (DG-043..045). Element names
//! follow the R4.x schema (checked against AUTOSAR_00049 and, for service
//! 0x29, AUTOSAR_00055). References are SHORT-NAME paths resolved with the
//! catalog's index. Timings and addresses usually live in ECUC/Dcm and DoIP
//! configuration, not in the DEXT: absent means `None`, not an error.

use crate::common::{all_text, compu, hex, parse_float, parse_i64, request_template};
use crate::{
    DbKind, DiagDb, Did, Ecu, Length, Param, Routine, SecurityLevel, Service, Session, Timings,
    MAX_XML_BYTES,
};
use radeau_catalog::{
    all, child, children, diag, own_name, parse_tree, text, Diagnostic, ImportError, Index, Node,
    Severity,
};

/// DG-043 / DG-045: one ECU per DIAGNOSTIC-SERVICE-TABLE, diagnostics per element.
pub fn import(xml: &str) -> Result<(DiagDb, Vec<Diagnostic>), ImportError> {
    if xml.len() > MAX_XML_BYTES {
        return Err(ImportError::new("ARXML exceeds the 64 MiB limit"));
    }
    let root = parse_tree(xml)?;
    let idx = Index::new(&root);
    let mut ds = Vec::new();
    let mut tables = Vec::new();
    all(&root, "DIAGNOSTIC-SERVICE-TABLE", &mut tables);
    if tables.is_empty() {
        return Err(ImportError::new(
            "no DIAGNOSTIC-SERVICE-TABLE found: not an AUTOSAR diagnostic extract",
        ));
    }
    let version = root
        .attrs
        .get("schemaLocation")
        .and_then(|s| s.split_whitespace().last())
        .map(str::to_string);
    let mut conns = Vec::new();
    all(&root, "DO-IP-TP-CONNECTION", &mut conns);
    let ctx = Ctx {
        idx,
        conns,
        all_sessions: {
            let mut v = Vec::new();
            all(&root, "DIAGNOSTIC-SESSION", &mut v);
            v
        },
    };
    let ecus = tables.iter().map(|t| ctx.ecu(t, &mut ds)).collect();
    Ok((
        DiagDb {
            kind: DbKind::Dext,
            version,
            ecus,
        },
        ds,
    ))
}

struct Ctx<'a> {
    idx: Index<'a>,
    conns: Vec<&'a Node>,
    all_sessions: Vec<&'a Node>,
}

fn num(n: &Node, tag: &str) -> Option<i64> {
    text(n, tag).and_then(|v| parse_i64(&v))
}

fn coded(name: &str, pos: u32, v: u64, bits: u32) -> Param {
    Param {
        name: name.into(),
        kind: "codedConst".into(),
        byte_pos: Some(pos),
        bit_length: Some(bits),
        coded_value: Some(hex(v, bits)),
        ..Default::default()
    }
}

fn value(name: &str, pos: u32, bytes: Option<u32>) -> Param {
    Param {
        name: name.into(),
        kind: "value".into(),
        byte_pos: Some(pos),
        bit_length: bytes.map(|b| b * 8),
        length: if bytes.is_some() {
            Length::Standard
        } else {
            Length::Unknown
        },
        ..Default::default()
    }
}

/// ISO 14229 sub-functions for the AUTOSAR CATEGORY values of reset,
/// communication control and read-DTC-information instances.
fn category_sub(tag: &str, cat: &str) -> Option<u8> {
    Some(match (tag, cat) {
        ("DIAGNOSTIC-ECU-RESET", "HARD_RESET") => 0x01,
        ("DIAGNOSTIC-ECU-RESET", "KEY_OFF_ON_RESET") => 0x02,
        ("DIAGNOSTIC-ECU-RESET", "SOFT_RESET") => 0x03,
        ("DIAGNOSTIC-ECU-RESET", "ENABLE_RAPID_POWER_SHUTDOWN") => 0x04,
        ("DIAGNOSTIC-ECU-RESET", "DISABLE_RAPID_POWER_SHUTDOWN") => 0x05,
        ("DIAGNOSTIC-COM-CONTROL", "ENABLE_RX_AND_TX") => 0x00,
        ("DIAGNOSTIC-COM-CONTROL", "ENABLE_RX_AND_DISABLE_TX") => 0x01,
        ("DIAGNOSTIC-COM-CONTROL", "DISABLE_RX_AND_ENABLE_TX") => 0x02,
        ("DIAGNOSTIC-COM-CONTROL", "DISABLE_RX_AND_TX") => 0x03,
        ("DIAGNOSTIC-READ-DTC-INFORMATION", "REPORT_NUMBER_OF_DTC_BY_STATUS_MASK") => 0x01,
        ("DIAGNOSTIC-READ-DTC-INFORMATION", "REPORT_DTC_BY_STATUS_MASK") => 0x02,
        ("DIAGNOSTIC-READ-DTC-INFORMATION", "REPORT_DTC_SNAPSHOT_IDENTIFICATION") => 0x03,
        ("DIAGNOSTIC-READ-DTC-INFORMATION", "REPORT_DTC_SNAPSHOT_RECORD_BY_DTC_NUMBER") => 0x04,
        ("DIAGNOSTIC-READ-DTC-INFORMATION", "REPORT_DTC_EXT_DATA_RECORD_BY_DTC_NUMBER") => 0x06,
        ("DIAGNOSTIC-READ-DTC-INFORMATION", "REPORT_SUPPORTED_DTC") => 0x0A,
        _ => return None,
    })
}

impl<'a> Ctx<'a> {
    fn r(
        &self,
        owner: &'a Node,
        tag: &str,
        expected: &str,
        ds: &mut Vec<Diagnostic>,
    ) -> Option<&'a Node> {
        let r = child(owner, tag)?;
        let path = r.text.trim();
        if path.is_empty() {
            diag(ds, Severity::Error, owner, format!("empty {tag}"));
            return None;
        }
        self.idx.resolve(path, expected, owner, ds)
    }

    fn refs(
        &self,
        owner: &'a Node,
        wrap: &str,
        tag: &str,
        expected: &str,
        ds: &mut Vec<Diagnostic>,
    ) -> Vec<&'a Node> {
        let mut out = Vec::new();
        for w in child(owner, wrap).into_iter() {
            let mut stack = vec![w];
            while let Some(n) = stack.pop() {
                if n.name == tag {
                    if let Some(t) = self.idx.resolve(n.text.trim(), expected, owner, ds) {
                        out.push(t)
                    }
                } else {
                    stack.extend(n.children.iter().rev())
                }
            }
        }
        out
    }

    /// The DoIP TP connection an IDENT or a PDU reference points at.
    fn doip_conn(&self, target: &'a Node) -> Option<&'a Node> {
        self.conns.iter().copied().find(|c| {
            child(c, "IDENT").is_some_and(|i| std::ptr::eq(i, target))
                || child(c, "TP-SDU-REF").is_some_and(|r| r.text.trim() == target.path)
        })
    }

    fn doip_addr(&self, conn: &'a Node, tag: &str, ds: &mut Vec<Diagnostic>) -> Option<u16> {
        let a = self.r(conn, tag, "DoIP logic address", ds)?;
        num(a, "ADDRESS").and_then(|v| u16::try_from(v).ok())
    }

    fn ecu(&self, table: &'a Node, ds: &mut Vec<Diagnostic>) -> Ecu {
        let inst = self.r(table, "ECU-INSTANCE-REF", "ECU instance", ds);
        let mut ecu = Ecu {
            name: inst
                .and_then(own_name)
                .or_else(|| own_name(table))
                .unwrap_or_default(),
            long_name: text(table, "LONG-NAME"),
            layer: "serviceTable".into(),
            logical_address: inst
                .and_then(|i| num(i, "DIAGNOSTIC-ADDRESS"))
                .and_then(|v| u16::try_from(v).ok()),
            ..Default::default()
        };
        // DG-044: addresses from the DoIP TP connections, when present.
        for conn in self.refs(
            table,
            "DIAGNOSTIC-CONNECTIONS",
            "DIAGNOSTIC-CONNECTION-REF",
            "diagnostic connection",
            ds,
        ) {
            if let Some(phys) = self.r(conn, "PHYSICAL-REQUEST-REF", "TP connection", ds) {
                match self.doip_conn(phys) {
                    Some(c) => {
                        let target = self.doip_addr(c, "DO-IP-TARGET-ADDRESS-REF", ds);
                        if ecu.logical_address.is_some()
                            && target.is_some()
                            && ecu.logical_address != target
                        {
                            diag(ds, Severity::Warn, conn, "ECU-INSTANCE diagnostic address differs from the DoIP connection's target; the connection wins");
                        }
                        ecu.logical_address = target.or(ecu.logical_address);
                        ecu.tester_address = self.doip_addr(c, "DO-IP-SOURCE-ADDRESS-REF", ds);
                    }
                    None => diag(
                        ds,
                        Severity::Info,
                        conn,
                        "physical request is not a DoIP TP connection: addresses not read",
                    ),
                }
            }
            for f in self.refs(
                conn,
                "FUNCTIONAL-REQUEST-REFS",
                "FUNCTIONAL-REQUEST-REF",
                "TP connection",
                ds,
            ) {
                if let Some(c) = self.doip_conn(f) {
                    ecu.functional_address = ecu.functional_address.or(self.doip_addr(
                        c,
                        "DO-IP-TARGET-ADDRESS-REF",
                        ds,
                    ));
                }
            }
        }
        let mut sessions: Vec<&'a Node> = Vec::new();
        let mut levels: Vec<(&'a Node, Option<u8>)> = Vec::new();
        let mut routines: Vec<Routine> = Vec::new();
        let mut dids: Vec<Did> = Vec::new();
        for inst in self.refs(
            table,
            "SERVICE-INSTANCE-REFS",
            "SERVICE-INSTANCE-REF",
            "service instance",
            ds,
        ) {
            for s in self.services(
                inst,
                &mut sessions,
                &mut levels,
                &mut routines,
                &mut dids,
                ds,
            ) {
                ecu.services.push(s)
            }
        }
        if sessions.is_empty() {
            sessions = self.all_sessions.clone();
        }
        for s in &sessions {
            let sec = |tag| {
                text(s, tag)
                    .and_then(|v| parse_float(&v))
                    .map(|v| v * 1000.0)
            };
            let session = Session {
                name: own_name(s).unwrap_or_default(),
                id: num(s, "ID").and_then(|v| u8::try_from(v).ok()),
                p2_ms: sec("P-2-SERVER-MAX"),
                p2_star_ms: sec("P-2-STAR-SERVER-MAX"),
            };
            if !ecu.sessions.contains(&session) {
                ecu.sessions.push(session)
            }
        }
        ecu.sessions.sort_by_key(|s| s.id);
        if let Some(s) = ecu
            .sessions
            .iter()
            .find(|s| s.id == Some(1) && s.p2_ms.is_some())
            .or_else(|| ecu.sessions.iter().find(|s| s.p2_ms.is_some()))
        {
            ecu.timings = Timings {
                p2_ms: s.p2_ms,
                p2_star_ms: s.p2_star_ms,
                s3_ms: None,
            };
        }
        for (l, seed) in levels {
            let name = own_name(l).unwrap_or_default();
            match ecu.security_levels.iter_mut().find(|x| x.name == name) {
                Some(x) => x.request_seed = x.request_seed.or(seed),
                None => ecu.security_levels.push(SecurityLevel {
                    name,
                    level: None,
                    request_seed: seed,
                }),
            }
        }
        for l in &mut ecu.security_levels {
            l.level = l.request_seed.map(|s| s.div_ceil(2));
        }
        dids.sort_by_key(|d| d.id);
        dids.dedup_by_key(|d| d.id);
        routines.sort_by_key(|r| r.id);
        ecu.dids = dids;
        ecu.routines = routines;
        ecu
    }

    /// Sessions and security levels of an instance's access permission
    /// (the instance's own, else its class's).
    fn permission(
        &self,
        inst: &'a Node,
        sessions: &mut Vec<&'a Node>,
        levels: &mut Vec<(&'a Node, Option<u8>)>,
        ds: &mut Vec<Diagnostic>,
    ) -> (Vec<String>, Vec<String>) {
        let ap = if child(inst, "ACCESS-PERMISSION-REF").is_some() {
            self.r(inst, "ACCESS-PERMISSION-REF", "access permission", ds)
        } else {
            inst.children
                .iter()
                .find(|c| c.name.ends_with("-CLASS-REF"))
                .and_then(|c| self.idx.resolve(c.text.trim(), "service class", inst, ds))
                .and_then(|cls| self.r(cls, "ACCESS-PERMISSION-REF", "access permission", ds))
        };
        let Some(ap) = ap else {
            return (Vec::new(), Vec::new());
        };
        let ss = self.refs(
            ap,
            "DIAGNOSTIC-SESSION-REFS",
            "DIAGNOSTIC-SESSION-REF",
            "session",
            ds,
        );
        let ls = self.refs(
            ap,
            "SECURITY-LEVEL-REFS",
            "SECURITY-LEVEL-REF",
            "security level",
            ds,
        );
        for s in &ss {
            if !sessions.iter().any(|x| std::ptr::eq(*x, *s)) {
                sessions.push(s)
            }
        }
        for l in &ls {
            if !levels.iter().any(|(x, _)| std::ptr::eq(*x, *l)) {
                levels.push((l, None))
            }
        }
        (
            ss.iter().filter_map(|s| own_name(s)).collect(),
            ls.iter().filter_map(|s| own_name(s)).collect(),
        )
    }

    /// The data elements of a DID or routine request/response, from `base`.
    fn data_params(&self, holder: &'a Node, base: u32, ds: &mut Vec<Diagnostic>) -> Vec<Param> {
        let mut out = Vec::new();
        for dp in child(holder, "DATA-ELEMENTS")
            .or_else(|| (holder.name == "REQUESTS" || holder.name == "RESPONSES").then_some(holder))
            .into_iter()
            .flat_map(|c| children(c, "DIAGNOSTIC-PARAMETER"))
        {
            let off = num(dp, "BIT-OFFSET").and_then(|v| u32::try_from(v).ok());
            let Some(de) = child(dp, "DATA-ELEMENTS")
                .and_then(|c| children(c, "DIAGNOSTIC-DATA-ELEMENT").next())
            else {
                diag(
                    ds,
                    Severity::Warn,
                    dp,
                    "diagnostic parameter without a data element",
                );
                continue;
            };
            let mut p = Param {
                name: own_name(de).unwrap_or_default(),
                kind: "dataElement".into(),
                byte_pos: off.map(|o| base + o / 8),
                bit_pos: off.map(|o| o % 8).filter(|b| *b != 0),
                ..Default::default()
            };
            let mut conds = Vec::new();
            all(de, "SW-DATA-DEF-PROPS-CONDITIONAL", &mut conds);
            let props = conds.first().copied();
            let bt = props.and_then(|c| self.r(c, "BASE-TYPE-REF", "base type", ds));
            let bits = bt
                .and_then(|b| num(b, "BASE-TYPE-SIZE"))
                .and_then(|v| u32::try_from(v).ok());
            p.base_type = bt.and_then(own_name);
            if bt.is_none() {
                diag(
                    ds,
                    Severity::Warn,
                    de,
                    "data element without a readable base type: length unknown",
                );
            }
            let cm = props.and_then(|c| self.r(c, "COMPU-METHOD-REF", "compu method", ds));
            p.compu = cm.map(|c| compu(c, ds));
            p.unit = props
                .and_then(|c| self.r(c, "UNIT-REF", "unit", ds))
                .or_else(|| cm.and_then(|c| self.r(c, "UNIT-REF", "unit", ds)))
                .and_then(|u| text(u, "DISPLAY-NAME").or_else(|| own_name(u)));
            let n = num(de, "MAX-NUMBER-OF-ELEMENTS").and_then(|v| u32::try_from(v).ok());
            let variable = text(de, "ARRAY-SIZE-SEMANTICS").as_deref() == Some("VARIABLE-SIZE");
            match (bits, n, variable) {
                (Some(b), Some(n), false) => p.bit_length = Some(b * n),
                (_, n, true) => p.length = Length::VariableArray { max: n },
                (Some(b), None, false) => p.bit_length = Some(b),
                (None, _, _) => p.length = Length::Unknown,
            }
            out.push(p);
        }
        out
    }

    fn did(&self, d: &'a Node, ds: &mut Vec<Diagnostic>) -> Option<Did> {
        let id = num(d, "ID").and_then(|v| u16::try_from(v).ok());
        let Some(id) = id else {
            diag(
                ds,
                Severity::Error,
                d,
                "data identifier without a 16-bit ID",
            );
            return None;
        };
        let params = self.data_params(d, 0, ds);
        let computed = params
            .iter()
            .map(|p| Some(p.byte_pos? + (p.bit_pos.unwrap_or(0) + p.bit_length?).div_ceil(8)))
            .try_fold(0u32, |m, e| e.map(|e| m.max(e)));
        Some(Did {
            id,
            name: own_name(d).unwrap_or_default(),
            length: num(d, "DID-SIZE")
                .and_then(|v| u32::try_from(v).ok())
                .or(computed),
            params,
            table: None,
        })
    }

    fn services(
        &self,
        inst: &'a Node,
        sessions: &mut Vec<&'a Node>,
        levels: &mut Vec<(&'a Node, Option<u8>)>,
        routines: &mut Vec<Routine>,
        dids: &mut Vec<Did>,
        ds: &mut Vec<Diagnostic>,
    ) -> Vec<Service> {
        let tag = inst.name.as_str();
        let name = own_name(inst).unwrap_or_default();
        let (allowed, security) = self.permission(inst, sessions, levels, ds);
        let make = |name: String, request: Vec<Param>, response: Vec<Param>| {
            let (request_template, request_length) = request_template(&request);
            let at = |pos: u32, bits: u32| {
                request
                    .iter()
                    .find(|p| {
                        p.byte_pos == Some(pos)
                            && p.bit_length == Some(bits)
                            && p.coded_value.is_some()
                    })
                    .and_then(|p| {
                        u64::from_str_radix(p.coded_value.as_deref()?.trim_start_matches("0x"), 16)
                            .ok()
                    })
            };
            let sid = at(0, 8).map(|v| v as u8);
            Service {
                name,
                long_name: text(inst, "LONG-NAME"),
                description: child(inst, "DESC").map(all_text).filter(|s| !s.is_empty()),
                sid,
                subfunction: sid
                    .filter(|s| crate::common::has_subfunction(*s))
                    .and_then(|_| at(1, 8))
                    .map(|v| v as u8),
                did: sid
                    .filter(|s| crate::common::has_did(*s))
                    .and_then(|_| at(1, 16))
                    .map(|v| v as u16),
                rid: sid
                    .filter(|s| *s == 0x31)
                    .and_then(|_| at(2, 16))
                    .map(|v| v as u16),
                addressing: None,
                request_template,
                request_length,
                params: request,
                positive_response: response,
                negative_responses: Vec::new(),
                sessions: allowed.clone(),
                security: security.clone(),
                did_table: None,
                defined_in: inst.path.clone(),
            }
        };
        let sid1 = |sid: u8| coded("SID", 0, sid.into(), 8);
        let sub = |v: u8| coded("SubFunction", 1, v.into(), 8);
        let mut out = Vec::new();
        let category = text(inst, "CATEGORY").unwrap_or_default();
        match tag {
            "DIAGNOSTIC-SESSION-CONTROL" => {
                let s = self.r(inst, "DIAGNOSTIC-SESSION-REF", "session", ds);
                if let Some(s) = s {
                    if !sessions.iter().any(|x| std::ptr::eq(*x, s)) {
                        sessions.push(s)
                    }
                }
                let id = s
                    .and_then(|s| num(s, "ID"))
                    .and_then(|v| u8::try_from(v).ok());
                let mut rq = vec![sid1(0x10)];
                let mut rs = vec![coded("SID", 0, 0x50, 8)];
                match id {
                    Some(id) => {
                        rq.push(sub(id));
                        rs.push(sub(id))
                    }
                    None => rq.push(value("SubFunction", 1, Some(1))),
                }
                rs.push(value("P2ServerMax", 2, Some(2)));
                rs.push(value("P2StarServerMax", 4, Some(2)));
                out.push(make(name, rq, rs))
            }
            "DIAGNOSTIC-ECU-RESET" | "DIAGNOSTIC-COM-CONTROL" => {
                let sid: u8 = if tag == "DIAGNOSTIC-ECU-RESET" {
                    0x11
                } else {
                    0x28
                };
                let v = category_sub(tag, &category).or_else(|| {
                    num(inst, "CUSTOM-SUB-FUNCTION-NUMBER").and_then(|v| u8::try_from(v).ok())
                });
                let mut rq = vec![sid1(sid)];
                let mut rs = vec![coded("SID", 0, u64::from(sid) + 0x40, 8)];
                match v {
                    Some(v) => {
                        rq.push(sub(v));
                        rs.push(sub(v))
                    }
                    None => {
                        diag(
                            ds,
                            Severity::Info,
                            inst,
                            format!("sub-function not stated (CATEGORY {category:?})"),
                        );
                        rq.push(value("SubFunction", 1, Some(1)))
                    }
                }
                if sid == 0x28 {
                    rq.push(value("CommunicationType", 2, Some(1)))
                }
                out.push(make(name, rq, rs))
            }
            "DIAGNOSTIC-SECURITY-ACCESS" => {
                let lvl = self.r(inst, "SECURITY-LEVEL-REF", "security level", ds);
                let seed = num(inst, "REQUEST-SEED-ID").and_then(|v| u8::try_from(v).ok());
                if let Some(l) = lvl {
                    match levels.iter_mut().find(|(x, _)| std::ptr::eq(*x, l)) {
                        Some(e) => e.1 = e.1.or(seed),
                        None => levels.push((l, seed)),
                    }
                }
                let size = |tag| {
                    lvl.and_then(|l| num(l, tag))
                        .and_then(|v| u32::try_from(v).ok())
                };
                match seed {
                    Some(s) => {
                        out.push(make(
                            format!("{name}_RequestSeed"),
                            vec![sid1(0x27), sub(s)],
                            vec![
                                coded("SID", 0, 0x67, 8),
                                sub(s),
                                value("Seed", 2, size("SEED-SIZE")),
                            ],
                        ));
                        out.push(make(
                            format!("{name}_SendKey"),
                            vec![sid1(0x27), sub(s + 1), value("Key", 2, size("KEY-SIZE"))],
                            vec![coded("SID", 0, 0x67, 8), sub(s + 1)],
                        ));
                    }
                    None => diag(
                        ds,
                        Severity::Warn,
                        inst,
                        "security access without REQUEST-SEED-ID",
                    ),
                }
            }
            "DIAGNOSTIC-READ-DATA-BY-IDENTIFIER"
            | "DIAGNOSTIC-WRITE-DATA-BY-IDENTIFIER"
            | "DIAGNOSTIC-IO-CONTROL"
            | "DIAGNOSTIC-READ-SCALING-DATA-BY-IDENTIFIER" => {
                let Some(d) = self
                    .r(inst, "DATA-IDENTIFIER-REF", "data identifier", ds)
                    .and_then(|d| self.did(d, ds))
                else {
                    diag(
                        ds,
                        Severity::Error,
                        inst,
                        "service skipped: its data identifier is missing",
                    );
                    return out;
                };
                let rebase = |ps: &[Param], by: u32| -> Vec<Param> {
                    ps.iter()
                        .map(|p| Param {
                            byte_pos: p.byte_pos.map(|b| b + by),
                            ..p.clone()
                        })
                        .collect()
                };
                let did = coded("DataIdentifier", 1, d.id.into(), 16);
                let (sid, rq, rs) = match tag {
                    "DIAGNOSTIC-READ-DATA-BY-IDENTIFIER" => (
                        0x22,
                        vec![did.clone()],
                        [
                            vec![coded("SID", 0, 0x62, 8), did.clone()],
                            rebase(&d.params, 3),
                        ]
                        .concat(),
                    ),
                    "DIAGNOSTIC-WRITE-DATA-BY-IDENTIFIER" => (
                        0x2E,
                        [vec![did.clone()], rebase(&d.params, 3)].concat(),
                        vec![coded("SID", 0, 0x6E, 8), did.clone()],
                    ),
                    "DIAGNOSTIC-READ-SCALING-DATA-BY-IDENTIFIER" => (
                        0x24,
                        vec![did.clone()],
                        vec![coded("SID", 0, 0x64, 8), did.clone()],
                    ),
                    _ => (
                        0x2F,
                        vec![
                            did.clone(),
                            value("InputOutputControlParameter", 3, Some(1)),
                            Param {
                                name: "ControlState".into(),
                                kind: "value".into(),
                                byte_pos: Some(4),
                                length: Length::Unknown,
                                ..Default::default()
                            },
                        ],
                        [
                            vec![
                                coded("SID", 0, 0x6F, 8),
                                did.clone(),
                                value("InputOutputControlParameter", 3, Some(1)),
                            ],
                            rebase(&d.params, 4),
                        ]
                        .concat(),
                    ),
                };
                out.push(make(name, [vec![sid1(sid)], rq].concat(), rs));
                dids.push(d) // sorted and de-duplicated per ECU
            }
            "DIAGNOSTIC-ROUTINE-CONTROL" => {
                let Some(r) = self.r(inst, "ROUTINE-REF", "routine", ds) else {
                    diag(
                        ds,
                        Severity::Error,
                        inst,
                        "service skipped: its routine is missing",
                    );
                    return out;
                };
                let Some(rid) = num(r, "ID").and_then(|v| u16::try_from(v).ok()) else {
                    diag(ds, Severity::Error, r, "routine without a 16-bit ID");
                    return out;
                };
                let rname = own_name(r).unwrap_or_default();
                let mut types = Vec::new();
                let mut names = Vec::new();
                for (part, ctl, suffix) in [
                    ("START", 1u8, "Start"),
                    ("STOP", 2, "Stop"),
                    ("REQUEST-RESULT", 3, "RequestResults"),
                ] {
                    let Some(p) = child(r, part) else { continue };
                    let rq_params = child(p, "REQUESTS")
                        .map(|q| self.data_params(q, 4, ds))
                        .unwrap_or_default();
                    let rs_params = child(p, "RESPONSES")
                        .map(|q| self.data_params(q, 4, ds))
                        .unwrap_or_default();
                    let head = |sid: u8| {
                        vec![
                            coded("SID", 0, sid.into(), 8),
                            coded("RoutineControlType", 1, ctl.into(), 8),
                            coded("RoutineIdentifier", 2, rid.into(), 16),
                        ]
                    };
                    let sname = format!("{name}_{suffix}");
                    out.push(make(
                        sname.clone(),
                        [head(0x31), rq_params].concat(),
                        [head(0x71), rs_params].concat(),
                    ));
                    types.push(ctl);
                    names.push(sname);
                }
                if !routines.iter().any(|x| x.id == rid) {
                    routines.push(Routine {
                        id: rid,
                        name: rname,
                        control_types: types,
                        services: names,
                    });
                }
            }
            "DIAGNOSTIC-READ-DTC-INFORMATION" => {
                let mut rq = vec![sid1(0x19)];
                match category_sub(tag, &category) {
                    Some(v) => {
                        rq.push(sub(v));
                        if matches!(v, 0x01 | 0x02) {
                            rq.push(value("DTCStatusMask", 2, Some(1)))
                        }
                    }
                    None => {
                        rq.push(value("ReportType", 1, Some(1)));
                        rq.push(Param {
                            name: "Parameters".into(),
                            kind: "value".into(),
                            byte_pos: Some(2),
                            length: Length::Unknown,
                            ..Default::default()
                        })
                    }
                }
                out.push(make(name, rq, vec![coded("SID", 0, 0x59, 8)]))
            }
            "DIAGNOSTIC-CLEAR-DIAGNOSTIC-INFORMATION" => out.push(make(
                name,
                vec![sid1(0x14), value("GroupOfDTC", 1, Some(3))],
                vec![coded("SID", 0, 0x54, 8)],
            )),
            "DIAGNOSTIC-CONTROL-DTC-SETTING" => {
                let v = num(inst, "DTC-SETTING-PARAMETER").and_then(|v| u8::try_from(v).ok());
                let rq = match v {
                    Some(v) => vec![sid1(0x85), sub(v)],
                    None => vec![sid1(0x85), value("DTCSettingType", 1, Some(1))],
                };
                out.push(make(name, rq, vec![coded("SID", 0, 0xC5, 8)]))
            }
            "DIAGNOSTIC-REQUEST-DOWNLOAD"
            | "DIAGNOSTIC-REQUEST-UPLOAD"
            | "DIAGNOSTIC-READ-MEMORY-BY-ADDRESS"
            | "DIAGNOSTIC-WRITE-MEMORY-BY-ADDRESS" => {
                let sid: u8 = match tag {
                    "DIAGNOSTIC-REQUEST-DOWNLOAD" => 0x34,
                    "DIAGNOSTIC-REQUEST-UPLOAD" => 0x35,
                    "DIAGNOSTIC-READ-MEMORY-BY-ADDRESS" => 0x23,
                    _ => 0x3D,
                };
                let mut rq = vec![sid1(sid)];
                if matches!(sid, 0x34 | 0x35) {
                    rq.push(value("DataFormatIdentifier", 1, Some(1)));
                    rq.push(value("AddressAndLengthFormatIdentifier", 2, Some(1)));
                    rq.push(Param {
                        name: "MemoryAddressAndSize".into(),
                        kind: "value".into(),
                        byte_pos: Some(3),
                        length: Length::Unknown,
                        ..Default::default()
                    });
                } else {
                    rq.push(value("AddressAndLengthFormatIdentifier", 1, Some(1)));
                    rq.push(Param {
                        name: "MemoryAddressAndSize".into(),
                        kind: "value".into(),
                        byte_pos: Some(2),
                        length: Length::Unknown,
                        ..Default::default()
                    });
                }
                out.push(make(
                    name,
                    rq,
                    vec![coded("SID", 0, u64::from(sid) + 0x40, 8)],
                ))
            }
            "DIAGNOSTIC-TRANSFER-DATA" | "DIAGNOSTIC-REQUEST-TRANSFER-EXIT" => {
                let sid: u8 = if tag == "DIAGNOSTIC-TRANSFER-DATA" {
                    0x36
                } else {
                    0x37
                };
                let rq = if sid == 0x36 {
                    vec![
                        sid1(sid),
                        value("BlockSequenceCounter", 1, Some(1)),
                        Param {
                            name: "TransferRequestParameterRecord".into(),
                            kind: "value".into(),
                            byte_pos: Some(2),
                            length: Length::Unknown,
                            ..Default::default()
                        },
                    ]
                } else {
                    vec![sid1(sid)]
                };
                out.push(make(
                    name,
                    rq,
                    vec![coded("SID", 0, u64::from(sid) + 0x40, 8)],
                ))
            }
            t if t.starts_with("DIAGNOSTIC-VERIFY-CERTIFICATE-")
                || t == "DIAGNOSTIC-PROOF-OF-OWNERSHIP"
                || t == "DIAGNOSTIC-DE-AUTHENTICATION"
                || t == "DIAGNOSTIC-AUTH-TRANSMIT-CERTIFICATE" =>
            {
                // Service 0x29: the agent supplies the certificate bytes (SRS_diagnostics §7).
                let var = |n: &str, pos: Option<u32>| Param {
                    name: n.into(),
                    kind: "value".into(),
                    byte_pos: pos,
                    length: Length::Unknown,
                    ..Default::default()
                };
                let (task, rest): (u8, Vec<Param>) = match t {
                    "DIAGNOSTIC-DE-AUTHENTICATION" => (0x00, vec![]),
                    "DIAGNOSTIC-VERIFY-CERTIFICATE-UNIDIRECTIONAL"
                    | "DIAGNOSTIC-VERIFY-CERTIFICATE-BIDIRECTIONAL" => (
                        if t.ends_with("UNIDIRECTIONAL") {
                            0x01
                        } else {
                            0x02
                        },
                        vec![
                            value("CommunicationConfiguration", 2, Some(1)),
                            value("LengthOfCertificateClient", 3, Some(2)),
                            var("CertificateClient", Some(5)),
                            var("LengthOfChallengeClient", None),
                            var("ChallengeClient", None),
                        ],
                    ),
                    "DIAGNOSTIC-PROOF-OF-OWNERSHIP" => (
                        0x03,
                        vec![
                            value("LengthOfProofOfOwnershipClient", 2, Some(2)),
                            var("ProofOfOwnershipClient", Some(4)),
                            var("LengthOfEphemeralPublicKeyClient", None),
                            var("EphemeralPublicKeyClient", None),
                        ],
                    ),
                    _ => (
                        0x04,
                        vec![
                            value("CertificateEvaluationId", 2, Some(2)),
                            value("LengthOfCertificateData", 4, Some(2)),
                            var("CertificateData", Some(6)),
                        ],
                    ),
                };
                out.push(make(
                    name,
                    [vec![sid1(0x29), sub(task)], rest].concat(),
                    vec![coded("SID", 0, 0x69, 8), sub(task)],
                ))
            }
            other => {
                diag(
                    ds,
                    Severity::Info,
                    inst,
                    format!("{other} listed without a request layout"),
                );
                out.push(make(name, Vec::new(), Vec::new()))
            }
        }
        out
    }
}
