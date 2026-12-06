//! ODX-D importer (DG-040..042): PDX containers and bare `.odx-d` files,
//! ODX 2.2 and 2.0.1. References are ODXLINKs (`ID-REF` + optional
//! `DOCREF`), resolved over every document of the container.

use crate::common::{
    self, all_text, compu, hex, parse_float, parse_i64, request_template, uds_shape,
};
use crate::{
    zip, Compu, DbKind, DiagDb, Did, Ecu, Length, Nrc, Param, Routine, SecurityLevel, Service,
    Session, Timings, MAX_PDX_UNCOMPRESSED, MAX_XML_BYTES,
};
use radeau_catalog::{
    child, children, diag, own_name, parse_tree, text, Diagnostic, ImportError, Node, Severity,
};
use std::collections::{BTreeMap, HashMap, HashSet};

const MAX_LAYER_DEPTH: usize = 16;
const MAX_STRUCT_DEPTH: usize = 16;

fn is_odx_member(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    let ext = n.rsplit('.').next().unwrap_or("");
    ext.starts_with("odx")
}

/// DG-040: a PDX container (zip) — every ODX member, nothing written to disk.
pub fn import_pdx(bytes: &[u8]) -> Result<(DiagDb, Vec<Diagnostic>), ImportError> {
    let names = zip::names(bytes).map_err(ImportError::new)?;
    let members =
        zip::read(bytes, is_odx_member, MAX_PDX_UNCOMPRESSED).map_err(ImportError::new)?;
    let mut docs = Vec::new();
    for m in members {
        let text = radeau_catalog::decode_xml_text(&m.data)
            .map_err(|e| ImportError::new(format!("{}: {e}", m.name)))?;
        docs.push((m.name, text));
    }
    let (db, mut ds) = import_documents(docs)?;
    let skipped: Vec<&String> = names
        .iter()
        .filter(|n| !n.ends_with('/') && !is_odx_member(n) && n.as_str() != "index.xml")
        .collect();
    if !skipped.is_empty() {
        ds.push(Diagnostic {
            severity: Severity::Info,
            path: "PDX".into(),
            message: format!(
                "{} non-ODX member(s) not read (e.g. {})",
                skipped.len(),
                skipped[0]
            ),
        });
    }
    Ok((db, ds))
}

/// DG-040 / DG-042: parse every document, resolve layers, report per element.
pub fn import_documents(
    docs: Vec<(String, String)>,
) -> Result<(DiagDb, Vec<Diagnostic>), ImportError> {
    let mut roots = Vec::new();
    for (name, text) in &docs {
        if text.len() > MAX_XML_BYTES {
            return Err(ImportError::new(format!(
                "{name}: exceeds the 64 MiB XML limit"
            )));
        }
        let root = parse_tree(text).map_err(|e| ImportError::new(format!("{name}: {e}")))?;
        if root.name != "ODX" {
            return Err(ImportError::new(format!(
                "{name}: root element is {}, not ODX",
                root.name
            )));
        }
        roots.push(root);
    }
    drop(docs);
    let ctx = Ctx::new(&roots);
    let mut ds = Vec::new();
    let version = roots
        .iter()
        .find(|r| child(r, "DIAG-LAYER-CONTAINER").is_some())
        .and_then(|r| r.attrs.get("MODEL-VERSION").cloned());
    let mut ecus = Vec::new();
    for root in &roots {
        for dlc in children(root, "DIAG-LAYER-CONTAINER") {
            for (group, tag, layer) in [
                ("BASE-VARIANTS", "BASE-VARIANT", "baseVariant"),
                ("ECU-VARIANTS", "ECU-VARIANT", "ecuVariant"),
            ] {
                for l in child(dlc, group).into_iter().flat_map(|g| children(g, tag)) {
                    ecus.push(ctx.ecu(l, layer, &mut ds));
                }
            }
        }
    }
    if ecus.is_empty() {
        return Err(ImportError::with_diagnostics(
            "no BASE-VARIANT or ECU-VARIANT found: not an ODX-D database",
            ds,
        ));
    }
    let mut seen = HashSet::new();
    ds.retain(|d| seen.insert((d.path.clone(), d.message.clone())));
    Ok((
        DiagDb {
            kind: DbKind::Odx,
            version,
            ecus,
        },
        ds,
    ))
}

struct Ctx<'a> {
    /// Short name of each top-level ODX element (what a DOCREF names).
    docs: Vec<String>,
    ids: HashMap<&'a str, Vec<(usize, &'a Node)>>,
    shorts: HashMap<&'a str, Vec<&'a Node>>,
    /// State ID → (chart semantic, state name).
    states: HashMap<&'a str, (String, String)>,
    /// State-transition ID → target state name.
    transitions: HashMap<&'a str, String>,
}

fn kind_attr(n: &Node) -> &str {
    n.attrs
        .get("type")
        .map(|t| t.rsplit(':').next().unwrap_or(t))
        .unwrap_or("")
}

fn camel(kind: &str) -> String {
    let mut out = String::new();
    let mut up = false;
    for c in kind.chars() {
        if c == '-' {
            up = true;
        } else if up {
            out.push(c.to_ascii_uppercase());
            up = false
        } else {
            out.push(c.to_ascii_lowercase())
        }
    }
    out
}

impl<'a> Ctx<'a> {
    fn new(roots: &'a [Node]) -> Self {
        let mut ctx = Ctx {
            docs: Vec::new(),
            ids: HashMap::new(),
            shorts: HashMap::new(),
            states: HashMap::new(),
            transitions: HashMap::new(),
        };
        for root in roots {
            for top in &root.children {
                let doc = ctx.docs.len();
                ctx.docs.push(text(top, "SHORT-NAME").unwrap_or_default());
                let mut stack = vec![top];
                while let Some(n) = stack.pop() {
                    if let Some(id) = n.attrs.get("ID") {
                        ctx.ids.entry(id.as_str()).or_default().push((doc, n));
                    }
                    if matches!(
                        n.name.as_str(),
                        "DATA-OBJECT-PROP" | "STRUCTURE" | "DTC-DOP" | "TABLE" | "UNIT"
                    ) {
                        if let Some(sn) = child(n, "SHORT-NAME") {
                            ctx.shorts.entry(sn.text.trim()).or_default().push(n)
                        }
                    }
                    if n.name == "STATE-CHART" {
                        let sem = text(n, "SEMANTIC").unwrap_or_default();
                        for s in child(n, "STATES")
                            .into_iter()
                            .flat_map(|c| children(c, "STATE"))
                        {
                            if let (Some(id), Some(sn)) = (s.attrs.get("ID"), own_name(s)) {
                                ctx.states.insert(id.as_str(), (sem.clone(), sn));
                            }
                        }
                        for t in child(n, "STATE-TRANSITIONS")
                            .into_iter()
                            .flat_map(|c| children(c, "STATE-TRANSITION"))
                        {
                            let target = child(t, "TARGET-SNREF")
                                .and_then(|r| r.attrs.get("SHORT-NAME").cloned());
                            if let (Some(id), Some(target)) = (t.attrs.get("ID"), target) {
                                ctx.transitions.insert(id.as_str(), target);
                            }
                        }
                    }
                    stack.extend(n.children.iter());
                }
            }
        }
        ctx
    }

    /// Resolves an ODXLINK element (`ID-REF`, optional `DOCREF`).
    fn link(&self, r: &Node, expected: &str, ds: &mut Vec<Diagnostic>) -> Option<&'a Node> {
        let Some(id) = r.attrs.get("ID-REF") else {
            diag(
                ds,
                Severity::Error,
                r,
                format!("{expected} reference without ID-REF"),
            );
            return None;
        };
        self.find(id, r.attrs.get("DOCREF").map(String::as_str))
            .or_else(|| {
                diag(
                    ds,
                    Severity::Error,
                    r,
                    format!("unknown {expected} reference {id}"),
                );
                None
            })
    }

    fn find(&self, id: &str, docref: Option<&str>) -> Option<&'a Node> {
        let hits = self.ids.get(id)?;
        if hits.len() > 1 {
            if let Some(d) = docref {
                if let Some((_, n)) = hits.iter().find(|(doc, _)| self.docs[*doc] == d) {
                    return Some(n);
                }
            }
        }
        hits.first().map(|(_, n)| *n)
    }

    fn snref(&self, r: &Node, ds: &mut Vec<Diagnostic>) -> Option<&'a Node> {
        let sn = r.attrs.get("SHORT-NAME")?;
        match self.shorts.get(sn.as_str()).map(Vec::as_slice) {
            Some([n, ..]) => Some(*n),
            _ => {
                diag(
                    ds,
                    Severity::Error,
                    r,
                    format!("unknown short-name reference {sn}"),
                );
                None
            }
        }
    }

    fn parents(
        &self,
        layer: &'a Node,
        ds: &mut Vec<Diagnostic>,
    ) -> Vec<(&'a Node, HashSet<String>)> {
        let mut out = Vec::new();
        for pr in child(layer, "PARENT-REFS")
            .into_iter()
            .flat_map(|c| children(c, "PARENT-REF"))
        {
            let Some(p) = self.link(pr, "parent layer", ds) else {
                continue;
            };
            let not: HashSet<String> = child(pr, "NOT-INHERITED-DIAG-COMMS")
                .into_iter()
                .flat_map(|c| children(c, "NOT-INHERITED-DIAG-COMM"))
                .filter_map(|n| child(n, "DIAG-COMM-SNREF"))
                .filter_map(|r| r.attrs.get("SHORT-NAME").cloned())
                .collect();
            out.push((p, not));
        }
        out
    }

    /// The layer and its ancestors, nearest first.
    fn chain(&self, layer: &'a Node, ds: &mut Vec<Diagnostic>) -> Vec<&'a Node> {
        let mut out = vec![layer];
        let mut i = 0;
        while i < out.len() && out.len() < 64 {
            for (p, _) in self.parents(out[i], ds) {
                if !out.iter().any(|x| std::ptr::eq(*x, p)) {
                    out.push(p)
                }
            }
            i += 1
        }
        out
    }

    /// Effective DIAG-COMMS: inherited (minus NOT-INHERITED) then own,
    /// own overriding by short name. Returns (service, defining layer).
    fn comms(
        &self,
        layer: &'a Node,
        depth: usize,
        ds: &mut Vec<Diagnostic>,
    ) -> Vec<(&'a Node, &'a Node)> {
        let mut order: Vec<String> = Vec::new();
        let mut map: HashMap<String, (&'a Node, &'a Node)> = HashMap::new();
        let mut put = |sn: String, v: (&'a Node, &'a Node)| {
            if map.insert(sn.clone(), v).is_none() {
                order.push(sn)
            }
        };
        if depth > MAX_LAYER_DEPTH {
            diag(
                ds,
                Severity::Error,
                layer,
                "layer inheritance deeper than 16 (cycle?)",
            );
            return Vec::new();
        }
        for (p, not) in self.parents(layer, ds) {
            for (svc, def) in self.comms(p, depth + 1, ds) {
                let sn = own_name(svc).unwrap_or_default();
                if !not.contains(&sn) {
                    put(sn, (svc, def))
                }
            }
        }
        for c in child(layer, "DIAG-COMMS")
            .map(|c| c.children.as_slice())
            .unwrap_or(&[])
        {
            match c.name.as_str() {
                "DIAG-SERVICE" => put(own_name(c).unwrap_or_default(), (c, layer)),
                "DIAG-COMM-REF" => {
                    if let Some(s) = self.link(c, "diag-comm", ds) {
                        put(own_name(s).unwrap_or_default(), (s, layer))
                    }
                }
                "SINGLE-ECU-JOB" => diag(
                    ds,
                    Severity::Info,
                    c,
                    "single-ECU job not imported (a job is tool code, not request bytes)",
                ),
                _ => {}
            }
        }
        order.into_iter().filter_map(|k| map.remove(&k)).collect()
    }

    /// DG-041: comparam refs (P2/P2*/S3, DoIP addresses), child overriding parent.
    fn comparams(
        &self,
        layer: &'a Node,
        depth: usize,
        ds: &mut Vec<Diagnostic>,
    ) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        if depth > MAX_LAYER_DEPTH {
            return out;
        }
        for (p, _) in self.parents(layer, ds) {
            out.extend(self.comparams(p, depth + 1, ds));
        }
        for r in child(layer, "COMPARAM-REFS")
            .into_iter()
            .flat_map(|c| children(c, "COMPARAM-REF"))
        {
            let Some(id) = r.attrs.get("ID-REF") else {
                continue;
            };
            let name = self
                .find(id, r.attrs.get("DOCREF").map(String::as_str))
                .and_then(own_name)
                .unwrap_or_else(|| id.rsplit('.').next().unwrap_or(id).to_string());
            let value = text(r, "SIMPLE-VALUE")
                .or_else(|| text(r, "VALUE"))
                .or_else(|| {
                    self.find(id, None)
                        .and_then(|cp| text(cp, "PHYSICAL-DEFAULT-VALUE"))
                });
            match value {
                Some(v) => {
                    out.insert(name, v);
                }
                None => diag(
                    ds,
                    Severity::Info,
                    r,
                    format!("comparam {name} has no simple value"),
                ),
            }
        }
        out
    }

    fn ecu(&self, layer: &'a Node, kind: &str, ds: &mut Vec<Diagnostic>) -> Ecu {
        let sn = own_name(layer).unwrap_or_default();
        let base = if kind == "ecuVariant" {
            self.parents(layer, ds)
                .into_iter()
                .find(|(p, _)| p.name == "BASE-VARIANT")
                .and_then(|(p, _)| own_name(p))
        } else {
            None
        };
        let cps = self.comparams(layer, 0, ds);
        let us = |k: &str| cps.get(k).and_then(|v| parse_float(v)).map(|v| v / 1000.0);
        let addr = |k: &str| {
            cps.get(k)
                .and_then(|v| parse_i64(v))
                .and_then(|v| u16::try_from(v).ok())
        };
        let chain = self.chain(layer, ds);
        let mut ecu = Ecu {
            name: base.clone().unwrap_or_else(|| sn.clone()),
            variant: base.map(|_| sn.clone()),
            long_name: text(layer, "LONG-NAME"),
            layer: kind.into(),
            logical_address: addr("CP_DoIPLogicalEcuAddress"),
            functional_address: addr("CP_DoIPLogicalFunctionalAddress"),
            gateway_address: addr("CP_DoIPLogicalGatewayAddress"),
            tester_address: addr("CP_DoIPLogicalTesterAddress"),
            timings: Timings {
                p2_ms: us("CP_P2Max"),
                p2_star_ms: us("CP_P2Star").or_else(|| us("CP_P2StarMax")),
                s3_ms: us("CP_S3Server").or_else(|| us("CP_S3Client")),
            },
            ..Default::default()
        };
        let global_nrcs = {
            let mut v = Vec::new();
            for l in &chain {
                for g in child(l, "GLOBAL-NEG-RESPONSES")
                    .into_iter()
                    .flat_map(|c| children(c, "GLOBAL-NEG-RESPONSE"))
                {
                    v.extend(self.nrcs(g, ds));
                }
            }
            v
        };
        let mut session_ids: HashMap<String, u8> = HashMap::new();
        let mut seed_ids: HashMap<String, u8> = HashMap::new();
        let mut tables: Vec<&'a Node> = Vec::new();
        for (svc, def) in self.comms(layer, 0, ds) {
            let (service, table) = self.service(svc, def, &global_nrcs, ds);
            for t in child(svc, "STATE-TRANSITION-REFS")
                .into_iter()
                .flat_map(|c| children(c, "STATE-TRANSITION-REF"))
            {
                let target = t
                    .attrs
                    .get("ID-REF")
                    .and_then(|id| self.transitions.get(id.as_str()));
                match (service.sid, service.subfunction, target) {
                    (Some(0x10), Some(sub), Some(target)) => {
                        session_ids.insert(target.clone(), sub);
                    }
                    (Some(0x27), Some(sub), Some(target)) => {
                        seed_ids.insert(target.clone(), if sub % 2 == 0 { sub - 1 } else { sub });
                    }
                    (_, _, None) => {
                        diag(ds, Severity::Warn, t, "unknown state transition reference")
                    }
                    _ => {}
                }
            }
            if let Some(t) = table {
                if !tables.iter().any(|x| std::ptr::eq(*x, t)) {
                    tables.push(t)
                }
            }
            ecu.services.push(service);
        }
        // DG-041: sessions and security levels from the state charts.
        for l in &chain {
            for sc in child(l, "STATE-CHARTS")
                .into_iter()
                .flat_map(|c| children(c, "STATE-CHART"))
            {
                let sem = text(sc, "SEMANTIC").unwrap_or_default();
                let start =
                    child(sc, "START-STATE-SNREF").and_then(|r| r.attrs.get("SHORT-NAME").cloned());
                for st in child(sc, "STATES")
                    .into_iter()
                    .flat_map(|c| children(c, "STATE"))
                {
                    let name = own_name(st).unwrap_or_default();
                    match sem.as_str() {
                        "SESSION" if !ecu.sessions.iter().any(|s| s.name == name) => {
                            ecu.sessions.push(Session {
                                id: session_ids.get(&name).copied(),
                                name,
                                p2_ms: None,
                                p2_star_ms: None,
                            })
                        }
                        "SECURITY"
                            if start.as_deref() != Some(name.as_str())
                                && !ecu.security_levels.iter().any(|s| s.name == name) =>
                        {
                            let seed = seed_ids.get(&name).copied();
                            ecu.security_levels.push(SecurityLevel {
                                level: seed.map(|s| s.div_ceil(2)),
                                request_seed: seed,
                                name,
                            })
                        }
                        _ => {}
                    }
                }
            }
        }
        self.dids_and_routines(&mut ecu, &tables, ds);
        ecu
    }

    fn dids_and_routines(&self, ecu: &mut Ecu, tables: &[&'a Node], ds: &mut Vec<Diagnostic>) {
        let mut dids: Vec<Did> = Vec::new();
        let mut at: HashMap<u16, usize> = HashMap::new();
        for s in &ecu.services {
            if let (Some(0x22), Some(id)) = (s.sid, s.did) {
                if at.contains_key(&id) {
                    continue;
                }
                at.insert(id, dids.len());
                let params: Vec<Param> = s
                    .positive_response
                    .iter()
                    .filter(|p| p.byte_pos.is_some_and(|b| b >= 3))
                    .map(|p| Param {
                        byte_pos: p.byte_pos.map(|b| b - 3),
                        ..p.clone()
                    })
                    .collect();
                // The data parameter's name, or the structure's when the
                // record is one flattened structure.
                let heads: HashSet<&str> = params
                    .iter()
                    .map(|p| p.name.split('.').next().unwrap_or(&p.name))
                    .collect();
                let name = match (params.as_slice(), heads.len()) {
                    ([one], _) => one.name.clone(),
                    (_, 1) => heads.into_iter().next().unwrap_or_default().to_string(),
                    _ => s.name.clone(),
                };
                dids.push(Did {
                    id,
                    name,
                    length: record_len(&params),
                    params,
                    table: None,
                });
            }
        }
        for t in tables {
            let tname = own_name(t);
            for row in children(t, "TABLE-ROW") {
                let Some(id) = text(row, "KEY")
                    .and_then(|k| parse_i64(&k))
                    .and_then(|k| u16::try_from(k).ok())
                else {
                    diag(ds, Severity::Warn, row, "table row without a 16-bit KEY");
                    continue;
                };
                let name = own_name(row).unwrap_or_default();
                let mut params = Vec::new();
                if let Some(r) = child(row, "STRUCTURE-REF") {
                    if let Some(st) = self.link(r, "structure", ds) {
                        let mut tbl = None;
                        self.params(st, Some(0), "", 0, &mut params, &mut tbl, ds);
                    }
                } else if let Some(r) = child(row, "DOP-REF") {
                    if let Some(dop) = self.link(r, "DOP", ds) {
                        let mut p = self.dop_param(dop, ds);
                        p.name = name.clone();
                        p.kind = "value".into();
                        p.byte_pos = Some(0);
                        params.push(p);
                    }
                }
                match at.get(&id).map(|&i| &mut dids[i]) {
                    // Also read by its own service: keep that record, note the table.
                    Some(d) => d.table = d.table.clone().or_else(|| tname.clone()),
                    None => {
                        at.insert(id, dids.len());
                        dids.push(Did {
                            id,
                            name,
                            length: record_len(&params),
                            params,
                            table: tname.clone(),
                        })
                    }
                }
            }
        }
        dids.sort_by_key(|d| d.id);
        ecu.dids = dids;
        let mut routines: Vec<Routine> = Vec::new();
        let mut rat: HashMap<u16, usize> = HashMap::new();
        for s in &ecu.services {
            let Some(rid) = s.rid else { continue };
            let r = match rat.get(&rid) {
                Some(&i) => &mut routines[i],
                None => {
                    rat.insert(rid, routines.len());
                    routines.push(Routine {
                        id: rid,
                        name: s.long_name.clone().unwrap_or_else(|| s.name.clone()),
                        control_types: Vec::new(),
                        services: Vec::new(),
                    });
                    routines.last_mut().expect("just pushed")
                }
            };
            if let Some(sub) = s.subfunction {
                if !r.control_types.contains(&sub) {
                    r.control_types.push(sub)
                }
            }
            r.services.push(s.name.clone());
        }
        routines.sort_by_key(|r| r.id);
        ecu.routines = routines;
    }

    fn service(
        &self,
        svc: &'a Node,
        layer: &'a Node,
        global_nrcs: &[Nrc],
        ds: &mut Vec<Diagnostic>,
    ) -> (Service, Option<&'a Node>) {
        let mut table = None;
        let mut params = Vec::new();
        match child(svc, "REQUEST-REF").and_then(|r| self.link(r, "request", ds)) {
            Some(rq) => self.params(rq, Some(0), "", 0, &mut params, &mut table, ds),
            None => diag(ds, Severity::Error, svc, "service has no readable request"),
        }
        let mut positive = Vec::new();
        if let Some(pr) = child(svc, "POS-RESPONSE-REFS")
            .and_then(|c| children(c, "POS-RESPONSE-REF").next())
            .and_then(|r| self.link(r, "positive response", ds))
        {
            let mut t2 = None;
            self.params(pr, Some(0), "", 0, &mut positive, &mut t2, ds);
            table = table.or(t2);
        }
        let mut nrcs: Vec<Nrc> = global_nrcs.to_vec();
        for r in child(svc, "NEG-RESPONSE-REFS")
            .into_iter()
            .flat_map(|c| children(c, "NEG-RESPONSE-REF"))
        {
            if let Some(nr) = self.link(r, "negative response", ds) {
                nrcs.extend(self.nrcs(nr, ds));
            }
        }
        nrcs.sort();
        nrcs.dedup_by_key(|n| n.code);
        let (mut sessions, mut security) = (Vec::new(), Vec::new());
        for r in child(svc, "PRE-CONDITION-STATE-REFS")
            .into_iter()
            .flat_map(|c| children(c, "PRE-CONDITION-STATE-REF"))
        {
            match r
                .attrs
                .get("ID-REF")
                .and_then(|id| self.states.get(id.as_str()))
            {
                Some((sem, name)) if sem == "SECURITY" => security.push(name.clone()),
                Some((_, name)) => sessions.push(name.clone()),
                None => diag(
                    ds,
                    Severity::Error,
                    r,
                    format!(
                        "unknown precondition state reference {}",
                        r.attrs.get("ID-REF").map(String::as_str).unwrap_or("")
                    ),
                ),
            }
        }
        let (sid, subfunction, did, rid) = uds_shape(&params);
        let (request_template, request_length) = request_template(&params);
        let addressing = Some(
            match svc.attrs.get("ADDRESSING").map(String::as_str) {
                Some("FUNCTIONAL") => "functional",
                Some("FUNCTIONAL-OR-PHYSICAL") => "functionalOrPhysical",
                _ => "physical", // the ODX schema default
            }
            .to_string(),
        );
        (
            Service {
                name: own_name(svc).unwrap_or_default(),
                long_name: text(svc, "LONG-NAME"),
                description: child(svc, "DESC").map(all_text).filter(|s| !s.is_empty()),
                sid,
                subfunction,
                did,
                rid,
                addressing,
                request_template,
                request_length,
                params,
                positive_response: positive,
                negative_responses: nrcs,
                sessions,
                security,
                did_table: table.and_then(own_name),
                defined_in: own_name(layer).unwrap_or_default(),
            },
            table,
        )
    }

    /// NRCs a negative response can carry.
    fn nrcs(&self, resp: &'a Node, ds: &mut Vec<Diagnostic>) -> Vec<Nrc> {
        let mut out = Vec::new();
        let named = |code: u8| Nrc {
            code,
            name: common::nrc_name(code).into(),
        };
        for p in child(resp, "PARAMS")
            .into_iter()
            .flat_map(|c| children(c, "PARAM"))
        {
            let at2 = text(p, "BYTE-POSITION").and_then(|b| parse_i64(&b)) == Some(2);
            match kind_attr(p) {
                "NRC-CONST" => out.extend(
                    child(p, "CODED-VALUES")
                        .into_iter()
                        .flat_map(|c| children(c, "CODED-VALUE"))
                        .filter_map(|v| parse_i64(&v.text))
                        .filter_map(|v| u8::try_from(v).ok())
                        .map(named),
                ),
                "CODED-CONST" if at2 => {
                    if let Some(v) = text(p, "CODED-VALUE")
                        .and_then(|v| parse_i64(&v))
                        .and_then(|v| u8::try_from(v).ok())
                    {
                        out.push(named(v))
                    }
                }
                "VALUE" if at2 => {
                    let dop = child(p, "DOP-REF")
                        .and_then(|r| self.link(r, "DOP", ds))
                        .or_else(|| child(p, "DOP-SNREF").and_then(|r| self.snref(r, ds)));
                    if let Some(c) = dop.and_then(|d| child(d, "COMPU-METHOD")) {
                        let c = compu(c, ds);
                        out.extend(c.table.iter().filter_map(|e| {
                            Some(Nrc {
                                code: u8::try_from(e.value).ok()?,
                                name: e.text.clone(),
                            })
                        }));
                    }
                }
                _ => {}
            }
        }
        out
    }

    fn unit(&self, dop: &'a Node, ds: &mut Vec<Diagnostic>) -> Option<String> {
        let u = child(dop, "UNIT-REF").and_then(|r| self.link(r, "unit", ds))?;
        text(u, "DISPLAY-NAME").or_else(|| own_name(u))
    }

    /// A DATA-OBJECT-PROP / DTC-DOP as a parameter (name and position unset).
    fn dop_param(&self, dop: &'a Node, ds: &mut Vec<Diagnostic>) -> Param {
        let mut p = Param::default();
        match child(dop, "DIAG-CODED-TYPE") {
            Some(t) => self.coded_type(t, &mut p, ds),
            None => {
                p.length = Length::Unknown;
                diag(ds, Severity::Warn, dop, "DOP without DIAG-CODED-TYPE")
            }
        }
        p.compu = child(dop, "COMPU-METHOD").map(|c| compu(c, ds));
        p.unit = self.unit(dop, ds);
        p
    }

    fn coded_type(&self, t: &'a Node, p: &mut Param, ds: &mut Vec<Diagnostic>) {
        p.base_type = t.attrs.get("BASE-DATA-TYPE").cloned();
        let num = |tag: &str| {
            text(t, tag)
                .and_then(|v| parse_i64(&v))
                .and_then(|v| u32::try_from(v).ok())
        };
        match kind_attr(t) {
            "STANDARD-LENGTH-TYPE" => {
                p.bit_length = num("BIT-LENGTH");
                p.length = Length::Standard;
                if p.bit_length.is_none() {
                    diag(
                        ds,
                        Severity::Warn,
                        t,
                        "STANDARD-LENGTH-TYPE without BIT-LENGTH",
                    );
                    p.length = Length::Unknown
                }
            }
            "MIN-MAX-LENGTH-TYPE" => {
                p.length = Length::MinMax {
                    min: num("MIN-LENGTH"),
                    max: num("MAX-LENGTH"),
                    termination: t.attrs.get("TERMINATION").cloned(),
                }
            }
            "LEADING-LENGTH-INFO-TYPE" => {
                p.length = Length::LeadingLength {
                    bits: num("BIT-LENGTH"),
                }
            }
            "PARAM-LENGTH-INFO-TYPE" => {
                p.length = Length::ParamLength {
                    key: child(t, "LENGTH-KEY-REF")
                        .and_then(|r| self.link(r, "length key", ds))
                        .and_then(own_name),
                }
            }
            other => {
                p.length = Length::Unknown;
                diag(
                    ds,
                    Severity::Warn,
                    t,
                    format!("unknown coded type {other:?}"),
                )
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn params(
        &self,
        holder: &'a Node,
        base: Option<u32>,
        prefix: &str,
        depth: usize,
        out: &mut Vec<Param>,
        table: &mut Option<&'a Node>,
        ds: &mut Vec<Diagnostic>,
    ) {
        if depth > MAX_STRUCT_DEPTH {
            diag(
                ds,
                Severity::Error,
                holder,
                "structure nesting deeper than 16",
            );
            return;
        }
        let mut cursor = base;
        for pn in child(holder, "PARAMS")
            .into_iter()
            .flat_map(|c| children(c, "PARAM"))
        {
            let name = format!("{prefix}{}", own_name(pn).unwrap_or_default());
            let rel = text(pn, "BYTE-POSITION")
                .and_then(|v| parse_i64(&v))
                .and_then(|v| u32::try_from(v).ok());
            let byte_pos = match rel {
                Some(r) => base.map(|b| b + r),
                None => cursor,
            };
            let kind = kind_attr(pn);
            let mut p = Param {
                name: name.clone(),
                kind: camel(kind),
                semantic: pn.attrs.get("SEMANTIC").cloned(),
                byte_pos,
                bit_pos: text(pn, "BIT-POSITION")
                    .and_then(|v| parse_i64(&v))
                    .and_then(|v| u32::try_from(v).ok()),
                ..Default::default()
            };
            match kind {
                "CODED-CONST" | "NRC-CONST" => {
                    match child(pn, "DIAG-CODED-TYPE") {
                        Some(t) => self.coded_type(t, &mut p, ds),
                        None => diag(
                            ds,
                            Severity::Warn,
                            pn,
                            "coded constant without DIAG-CODED-TYPE",
                        ),
                    }
                    if kind == "CODED-CONST" {
                        let bits = p.bit_length.unwrap_or(8);
                        p.coded_value = text(pn, "CODED-VALUE").and_then(|v| match parse_i64(&v) {
                            Some(n) => Some(hex(n as u64, bits)),
                            None => {
                                diag(
                                    ds,
                                    Severity::Warn,
                                    pn,
                                    format!("non-numeric CODED-VALUE {v:?}"),
                                );
                                None
                            }
                        });
                    }
                }
                "VALUE" | "PHYS-CONST" | "LENGTH-KEY" | "SYSTEM" => {
                    let target = child(pn, "DOP-REF")
                        .and_then(|r| self.link(r, "DOP", ds))
                        .or_else(|| child(pn, "DOP-SNREF").and_then(|r| self.snref(r, ds)));
                    match target.map(|t| (t, t.name.as_str())) {
                        Some((t, "DATA-OBJECT-PROP" | "DTC-DOP")) => {
                            let d = self.dop_param(t, ds);
                            p.bit_length = d.bit_length;
                            p.length = d.length;
                            p.base_type = d.base_type;
                            p.unit = d.unit;
                            p.compu = d.compu;
                            if kind == "PHYS-CONST" {
                                p.coded_value = text(pn, "PHYS-CONSTANT-VALUE")
                                    .and_then(|v| parse_float(&v))
                                    .and_then(|v| inverse(p.compu.as_ref(), v))
                                    .map(|c| hex(c, p.bit_length.unwrap_or(8)));
                            }
                        }
                        Some((t, "STRUCTURE")) => {
                            let before = out.len();
                            self.params(
                                t,
                                byte_pos,
                                &format!("{name}."),
                                depth + 1,
                                out,
                                table,
                                ds,
                            );
                            cursor = text(t, "BYTE-SIZE")
                                .and_then(|v| parse_i64(&v))
                                .and_then(|v| u32::try_from(v).ok())
                                .and_then(|n| byte_pos.map(|b| b + n))
                                .or_else(|| end_of(&out[before..]));
                            continue;
                        }
                        Some((t, other)) => {
                            p.length = Length::Unknown;
                            diag(ds, Severity::Info, t, format!("{other} kept as raw bytes"));
                        }
                        None => p.length = Length::Unknown,
                    }
                }
                "RESERVED" => {
                    p.bit_length = text(pn, "BIT-LENGTH")
                        .and_then(|v| parse_i64(&v))
                        .and_then(|v| u32::try_from(v).ok());
                    p.coded_value = p.bit_length.map(|b| hex(0, b));
                }
                "MATCHING-REQUEST-PARAM" => {
                    p.bit_length = text(pn, "BYTE-LENGTH")
                        .and_then(|v| parse_i64(&v))
                        .and_then(|v| u32::try_from(v).ok())
                        .map(|b| b * 8);
                }
                "TABLE-KEY" => {
                    let t = child(pn, "TABLE-REF").and_then(|r| self.link(r, "table", ds));
                    let row =
                        child(pn, "TABLE-ROW-REF").and_then(|r| self.link(r, "table row", ds));
                    if let Some(t) = t {
                        *table = Some(t);
                        if let Some(dop) =
                            child(t, "KEY-DOP-REF").and_then(|r| self.link(r, "DOP", ds))
                        {
                            let d = self.dop_param(dop, ds);
                            p.bit_length = d.bit_length;
                            p.base_type = d.base_type;
                        }
                    }
                    if let Some(row) = row {
                        p.coded_value = text(row, "KEY")
                            .and_then(|k| parse_i64(&k))
                            .map(|k| hex(k as u64, p.bit_length.unwrap_or(16)));
                    }
                    if t.is_none() && row.is_none() {
                        p.length = Length::Unknown;
                    }
                }
                "TABLE-STRUCT" => p.length = Length::Table,
                other => {
                    p.length = Length::Unknown;
                    diag(
                        ds,
                        Severity::Info,
                        pn,
                        format!("parameter type {other:?} kept as raw bytes"),
                    );
                }
            }
            cursor = match (byte_pos, p.bit_length) {
                (Some(b), Some(bits)) => Some(b + (p.bit_pos.unwrap_or(0) + bits).div_ceil(8)),
                _ => None,
            };
            out.push(p);
        }
    }
}

/// Coded value of a physical constant (IDENTICAL and LINEAR only).
fn inverse(c: Option<&Compu>, phys: f64) -> Option<u64> {
    let c = c?;
    let (f, o) = (c.factor?, c.offset?);
    if f == 0.0 {
        return None;
    }
    let v = (phys - o) / f;
    (v >= 0.0 && (v - v.round()).abs() < 1e-9).then_some(v.round() as u64)
}

fn end_of(ps: &[Param]) -> Option<u32> {
    ps.iter()
        .map(|p| Some(p.byte_pos? + (p.bit_pos.unwrap_or(0) + p.bit_length?).div_ceil(8)))
        .try_fold(0u32, |m, e| e.map(|e| m.max(e)))
}

fn record_len(ps: &[Param]) -> Option<u32> {
    if ps.is_empty() {
        return None;
    }
    end_of(ps)
}
