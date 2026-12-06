//! The real worker process: filtering, limits, dumps (AU-016..AU-018).

use std::path::PathBuf;
use std::time::{Duration, Instant};

use radeau_view::{take_view, Runner, ViewEngine, ViewSpec};
use serde_json::{json, Value};

fn runner() -> Runner {
    Runner::Process {
        program: PathBuf::from(env!("CARGO_BIN_EXE_radeau-view-worker")),
        args: Vec::new(),
    }
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("radeau-view-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// A `trace_query`-shaped answer with 500 rows.
fn trace_answer() -> Value {
    let rows: Vec<Value> = (0..500)
        .map(|idx| {
            json!({
                "idx": idx,
                "tNs": 1_000_000 * idx,
                "protocol": if idx % 7 == 0 { "DoIP" } else { "SOME/IP" },
                "name": format!("Service{}.Event{}", idx % 13, idx % 5),
                "len": 64 + idx % 40,
            })
        })
        .collect();
    json!({ "total": 500, "rows": rows })
}

fn spec(jq: &str) -> ViewSpec {
    ViewSpec {
        jq: Some(jq.into()),
        ..ViewSpec::default()
    }
}

// AU-017
#[test]
fn au_017_dump_equals_the_unfiltered_answer_and_the_agent_gets_three_rows() {
    let dir = temp_dir("dump");
    let engine = ViewEngine::new(runner(), Some(dir.clone()));
    let answer = trace_answer();
    let mut params = Some(json!({
        "limit": 500,
        "view": { "jq": "[.rows[] | select(.idx == 7 or .idx == 14 or .idx == 21) | {idx, name}]", "dump": true }
    }));
    let view = take_view(&mut params).unwrap().unwrap();
    view.check().unwrap();
    let shaped = engine.apply("trace_query", &view, &answer).unwrap();
    assert_eq!(shaped["result"].as_array().unwrap().len(), 3);
    assert_eq!(
        shaped["result"][2],
        json!({"idx": 21, "name": "Service8.Event1"})
    );
    let meta = &shaped["view"];
    let path = PathBuf::from(meta["dumpPath"].as_str().unwrap());
    assert!(path.starts_with(&dir));
    assert!(path
        .file_name()
        .unwrap()
        .to_string_lossy()
        .starts_with("trace_query-"));
    let dumped: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(dumped, answer, "the dump holds the unfiltered answer");
    let full = serde_json::to_vec(&answer).unwrap().len();
    assert_eq!(meta["fullBytes"], full);
    assert_eq!(meta["dumpBytes"], full);
    assert_eq!(meta["outputs"], 1);
    assert_eq!(meta["truncated"], false);
    assert_eq!(
        meta["returnedBytes"],
        serde_json::to_vec(&shaped["result"]).unwrap().len()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// AU-016
#[test]
fn au_016_examples_from_the_tool_description_work() {
    let engine = ViewEngine::new(runner(), None);
    let answer = trace_answer();
    // pick fields
    let picked = engine
        .apply("trace_query", &spec("[.rows[:2][] | {idx, tNs}]"), &answer)
        .unwrap();
    assert_eq!(
        picked["result"],
        json!([{"idx": 0, "tNs": 0}, {"idx": 1, "tNs": 1_000_000}])
    );
    // filter rows
    let doip = engine
        .apply(
            "trace_query",
            &spec(r#"[.rows[] | select(.protocol == "DoIP") | .idx] | length"#),
            &answer,
        )
        .unwrap();
    assert_eq!(doip["result"], 72);
    // count by key
    let counts = engine
        .apply(
            "trace_query",
            &spec("[.rows[] | .protocol] | group_by(.) | map({key: .[0], n: length})"),
            &answer,
        )
        .unwrap();
    assert_eq!(
        counts["result"],
        json!([{"key": "DoIP", "n": 72}, {"key": "SOME/IP", "n": 428}])
    );
    // regex
    let regex = engine
        .apply(
            "trace_query",
            &spec(r#"[.rows[] | select(.name | test("^service12\\.event4$"; "i")) | .idx]"#),
            &answer,
        )
        .unwrap();
    assert_eq!(regex["result"], json!([64, 129, 194, 259, 324, 389, 454]));
    // several outputs are collected into an array, and counted
    let many = engine
        .apply("trace_query", &spec(".rows[:3][] | .idx"), &answer)
        .unwrap();
    assert_eq!(many["result"], json!([0, 1, 2]));
    assert_eq!(many["view"]["outputs"], 3);
    let none = engine
        .apply("trace_query", &spec("empty"), &answer)
        .unwrap();
    assert_eq!(none["result"], json!([]));
    assert_eq!(none["view"]["outputs"], 0);
}

// AU-018
#[test]
fn au_018_max_bytes_cuts_after_the_program_and_says_so() {
    let engine = ViewEngine::new(runner(), None);
    let view = ViewSpec {
        jq: Some("{total, rows: [.rows[] | {idx}]}".into()),
        max_bytes: Some(120),
        dump: false,
    };
    let shaped = engine.apply("trace_query", &view, &trace_answer()).unwrap();
    assert!(serde_json::to_vec(&shaped["result"]).unwrap().len() <= 120);
    assert_eq!(shaped["result"]["total"], 500);
    assert_eq!(shaped["view"]["truncated"], true);
    assert_eq!(shaped["view"]["cut"][0]["path"], "/rows");
    assert_eq!(shaped["view"]["cut"][0]["of"], 500);
}

// AU-018
#[test]
fn au_018_a_program_that_never_ends_is_stopped_at_the_deadline() {
    let engine = ViewEngine::new(runner(), None).with_deadline(Duration::from_millis(500));
    let started = Instant::now();
    let error = engine
        .apply("trace_query", &spec("def f: f; f"), &json!({}))
        .unwrap_err();
    assert!(started.elapsed() < Duration::from_secs(3));
    assert!(error.contains("did not finish"), "{error}");
    assert!(error.contains("already ran"), "{error}");
    let error = engine
        .apply("trace_query", &spec("last(range(1e15))"), &json!({}))
        .unwrap_err();
    assert!(error.contains("did not finish"), "{error}");
}

// AU-018
#[test]
fn au_018_a_recursion_that_overflows_kills_only_the_worker() {
    let engine = ViewEngine::new(runner(), None);
    let error = engine
        .apply("trace_query", &spec("def f: 1 + f; f"), &json!({}))
        .unwrap_err();
    assert!(error.contains("without an answer"), "{error}");
    // The calling process is still here, and the next call works.
    let ok = engine
        .apply("trace_query", &spec(".a"), &json!({"a": 1}))
        .unwrap();
    assert_eq!(ok["result"], 1);
}

// AU-018
#[test]
fn au_018_runtime_errors_and_halt_are_reported_with_the_dump() {
    let dir = temp_dir("errors");
    let engine = ViewEngine::new(runner(), Some(dir.clone()));
    let view = ViewSpec {
        jq: Some(".rows | keys_unsorted | .[0] + 1".into()),
        max_bytes: None,
        dump: true,
    };
    let error = engine
        .apply("trace_query", &view, &json!({"rows": {"a": 1}}))
        .unwrap_err();
    assert!(error.starts_with("view: jq:"), "{error}");
    assert!(error.contains("full result is in"), "{error}");
    let halt = engine
        .apply("trace_query", &spec("halt"), &json!({}))
        .unwrap_err();
    assert!(halt.contains("halt"), "{halt}");
    let _ = std::fs::remove_dir_all(&dir);
}

// AU-017
#[test]
fn au_017_dump_cap_deletes_the_oldest_dumps() {
    let dir = temp_dir("cap");
    let engine = ViewEngine::new(runner(), Some(dir.clone())).with_dump_cap(25_000);
    let view = ViewSpec {
        jq: None,
        max_bytes: Some(10),
        dump: true,
    };
    let answer = trace_answer(); // ~ 40 KB, larger than the cap alone
    let mut paths = Vec::new();
    for _ in 0..3 {
        let shaped = engine.apply("trace_query", &view, &answer).unwrap();
        paths.push(PathBuf::from(shaped["view"]["dumpPath"].as_str().unwrap()));
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!paths[0].exists());
    assert!(!paths[1].exists());
    assert!(
        paths[2].exists(),
        "the newest dump is kept even over the cap"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// AU-018
#[test]
fn au_018_invalid_programs_are_refused_before_the_method_runs() {
    let engine = ViewEngine::new(runner(), None);
    let prepare = |jq: &str| engine.prepare(spec(jq)).err().unwrap_or_default();
    assert!(
        prepare(".rows[").starts_with("view: jq:"),
        "{}",
        prepare(".rows[")
    );
    assert!(prepare("nosuchfilter").contains("nosuchfilter"));
    // `env` would read the app's environment, the automation token among it.
    assert!(prepare("env").contains("env"));
    assert!(
        prepare("$ENV").starts_with("view: jq:"),
        "{}",
        prepare("$ENV")
    );
    // A nesting deep enough to overflow the compiler's stack ends the worker,
    // not the caller.
    let depth = radeau_view::MAX_PROGRAM_BYTES / 2 - 1;
    let deep = format!("{}.{}", "(".repeat(depth), ")".repeat(depth));
    let deep_error = prepare(&deep);
    assert!(deep_error.starts_with("view:"), "{deep_error}");
    assert!(engine
        .prepare(spec(
            r#"[.rows[] | select(.name | test("vin"; "i")) | {idx}]"#
        ))
        .is_ok());
}

// AU-017
#[test]
fn au_017_without_a_dump_folder_dump_is_an_error() {
    let engine = ViewEngine::new(runner(), None);
    let view = ViewSpec {
        dump: true,
        ..ViewSpec::default()
    };
    assert!(engine
        .apply("x", &view, &json!(1))
        .unwrap_err()
        .contains("dump folder"));
}
