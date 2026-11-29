use super::*;
use crate::{AppService, ServiceConfig};
use ct_trace::testing::{MemoryBitcoin, addr, tx, txid};
use serde_json::json;

fn store() -> (tempfile::TempDir, CaseStore) {
    let dir = tempfile::tempdir().unwrap();
    let s = CaseStore::new(dir.path().join("cases"));
    (dir, s)
}

fn create(s: &CaseStore, title: &str) -> CaseFile {
    s.create(CaseCreateRequest {
        title: title.into(),
        notes: None,
    })
    .unwrap()
}

/// A real trace from the service (two hops on an in-memory chain) and its request.
async fn btc_trace() -> (Value, Value) {
    let t1 = tx(
        &txid(1),
        100,
        &[(&txid(900), 0, &addr(1), 100_010_000)],
        &[(&addr(2), 100_000_000)],
    );
    let t2 = tx(
        &txid(2),
        101,
        &[(&txid(1), 0, &addr(2), 100_000_000)],
        &[(&addr(3), 99_990_000)],
    );
    let s = AppService::with_provider(
        Box::new(MemoryBitcoin::new([t1, t2])),
        ServiceConfig::default(),
        None,
    )
    .unwrap();
    let request = json!({ "txid": txid(1), "vout": 0, "direction": "forward", "min_sats": 1, "check_addresses": false });
    let view = s
        .btc_trace(TraceRequest::deserialize(&request).unwrap(), &mut |_| {})
        .await
        .unwrap();
    (request, serde_json::to_value(view).unwrap())
}

fn add(s: &CaseStore, id: &str, request: &Value, view: &Value) -> Result<CaseFile> {
    s.add_trace(CaseAddTraceRequest {
        id: id.into(),
        kind: TraceKind::Bitcoin,
        request: request.clone(),
        view: view.clone(),
        view_state: Some(json!({ "lead": 0, "hideBp": 50, "simplify": true, "expanded": [] })),
        title: None,
        note: Some("first look".into()),
    })
}

#[test]
fn create_list_and_edit_notes() {
    let (_d, s) = store();
    assert!(
        s.list().cases.is_empty(),
        "no folder yet: no cases, no error"
    );
    let c = create(&s, "  Exchange hack  ");
    assert_eq!(c.title, "Exchange hack");
    assert!(c.id.len() == 17 && c.id.as_bytes()[4] == b'-', "{}", c.id);
    let other = create(&s, "Second");
    assert_ne!(c.id, other.id);
    let list = s.list();
    assert_eq!(list.cases.len(), 2);
    assert!(list.problems.is_empty());

    // Notes: saved with line breaks as \n.
    let c = s
        .update(CaseUpdateRequest {
            id: c.id.clone(),
            title: None,
            notes: Some("Victim: A\r\nReported 2026-11-01".into()),
            previous_notes: Some(String::new()),
        })
        .unwrap();
    assert_eq!(c.notes, "Victim: A\nReported 2026-11-01");
    assert_eq!(s.get(&c.id).unwrap().notes, c.notes);
    // Another window still had the old (empty) notes: refused, nothing written.
    let e = s
        .update(CaseUpdateRequest {
            id: c.id.clone(),
            title: None,
            notes: Some("overwrite".into()),
            previous_notes: Some(String::new()),
        })
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Conflict);
    assert_eq!(s.get(&c.id).unwrap().notes, c.notes);
    // The previous version of case.json is kept.
    assert!(s.dir().join(&c.id).join("case.json.bak").exists());

    // Titles: required, one line, bounded; notes: no control characters.
    for bad in ["", "   ", "two\nlines", &"x".repeat(MAX_TITLE + 1)] {
        let e = s
            .create(CaseCreateRequest {
                title: bad.into(),
                notes: None,
            })
            .unwrap_err();
        assert_eq!(e.kind, ErrorKind::InvalidInput, "{bad:?}");
    }
    let e = s
        .update(CaseUpdateRequest {
            id: c.id.clone(),
            title: None,
            notes: Some("bell \u{7} and \u{202E}reversed".into()),
            previous_notes: None,
        })
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::InvalidInput);
    // Scripts that need joiners are fine (Persian uses U+200C).
    s.update(CaseUpdateRequest {
        id: c.id.clone(),
        title: Some("پرونده\u{200C}ها".into()),
        notes: None,
        previous_notes: None,
    })
    .unwrap();
}

#[test]
fn ids_are_folder_names_only() {
    let (_d, s) = store();
    for bad in ["", "..", "../x", "a/b", "a\\b", "A", "-x", &"a".repeat(65)] {
        assert_eq!(
            s.get(bad).unwrap_err().kind,
            ErrorKind::InvalidInput,
            "{bad:?}"
        );
    }
    assert_eq!(
        s.get("2026-01-01-abcdef").unwrap_err().kind,
        ErrorKind::NotFound
    );
    let c = create(&s, "x");
    for bad in ["", "t", "t01", "x1", "t1/../..", "t12345678901"] {
        assert_eq!(
            s.trace(&c.id, bad).unwrap_err().kind,
            ErrorKind::InvalidInput,
            "{bad:?}"
        );
    }
}

#[tokio::test]
async fn saved_traces_are_kept_as_produced() {
    let (_d, s) = store();
    let c = create(&s, "Case");
    let (request, view) = btc_trace().await;
    let c = add(&s, &c.id, &request, &view).unwrap();
    let e = &c.traces[0];
    assert_eq!(e.id, "t1");
    assert_eq!(e.kind, TraceKind::Bitcoin);
    assert_eq!(e.chain, Chain::Bitcoin);
    assert_eq!(e.seed, format!("{}:0", txid(1)));
    assert_eq!(e.seed_amount, "100000000");
    assert_eq!((e.symbol.as_str(), e.decimals), ("BTC", 8));
    assert_eq!(e.leads, 1);
    assert!(!e.partial);
    assert_eq!(e.note, "first look");
    assert!(e.title.starts_with("Forward from "), "{}", e.title);
    // The data record is summarised: chain tip and label data.
    assert_eq!(e.tip_height, Some(101));
    assert_eq!(
        e.label_digest.as_deref(),
        view["data"]["labels"]["digest"].as_str()
    );
    // Reopened exactly as it was saved, with what was on screen.
    let t = s.trace(&c.id, "t1").unwrap();
    assert_eq!(t.view, view);
    assert_eq!(t.request, request);
    assert_eq!(t.view_state.unwrap()["hideBp"], 50);
    assert_eq!(t.case_title, "Case");

    // A result that is not the request's trace is refused, and so is anything else.
    let mut other = request.clone();
    other["txid"] = json!(txid(2));
    assert_eq!(
        add(&s, &c.id, &other, &view).unwrap_err().kind,
        ErrorKind::InvalidInput
    );
    let mut backward = request.clone();
    backward["direction"] = json!("backward");
    assert!(add(&s, &c.id, &backward, &view).is_err());
    assert!(add(&s, &c.id, &request, &json!({ "report": 1 })).is_err());
    let e = s
        .add_trace(CaseAddTraceRequest {
            id: c.id.clone(),
            kind: TraceKind::Account,
            request: request.clone(),
            view: view.clone(),
            view_state: None,
            title: None,
            note: None,
        })
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::InvalidInput);
    assert_eq!(s.get(&c.id).unwrap().traces.len(), 1);

    // Notes on the trace, with the same conflict check; the result never changes.
    let c = s
        .update_trace(CaseUpdateTraceRequest {
            id: c.id.clone(),
            trace: "t1".into(),
            title: Some("Main route".into()),
            note: Some("asked Exchange X".into()),
            previous_note: Some("first look".into()),
            view_state: Some(json!({ "lead": 1 })),
        })
        .unwrap();
    assert_eq!(c.traces[0].title, "Main route");
    let e = s
        .update_trace(CaseUpdateTraceRequest {
            id: c.id.clone(),
            trace: "t1".into(),
            title: None,
            note: Some("x".into()),
            previous_note: Some("first look".into()),
            view_state: None,
        })
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Conflict);
    let t = s.trace(&c.id, "t1").unwrap();
    assert_eq!(t.view, view);
    assert_eq!(t.view_state.unwrap()["lead"], 1);
    assert_eq!(t.entry.note, "asked Exchange X");

    // Removed traces are gone, and their numbers are not reused.
    let c = add(&s, &c.id, &request, &view).unwrap();
    assert_eq!(c.traces[1].id, "t2");
    let c = s.remove_trace(&c.id, "t1").unwrap();
    assert_eq!(c.traces.len(), 1);
    assert!(!s.dir().join(&c.id).join("traces/t1.json").exists());
    assert_eq!(s.trace(&c.id, "t1").unwrap_err().kind, ErrorKind::NotFound);
    let c = add(&s, &c.id, &request, &view).unwrap();
    assert_eq!(c.traces[1].id, "t3");
}

#[test]
fn notes_on_addresses_and_transactions() {
    let (_d, s) = store();
    let c = create(&s, "Case");
    let note = |item: &str, target, text: &str, previous: Option<&str>| {
        s.annotate(CaseAnnotateRequest {
            id: c.id.clone(),
            chain: Chain::Bitcoin,
            target,
            item: item.into(),
            note: text.into(),
            previous: previous.map(Into::into),
        })
    };
    let a = "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa";
    let t = note(a, AnnotationTarget::Address, "Victim's wallet", Some("")).unwrap();
    assert_eq!(t.annotations.len(), 1);
    // Written as reports write it: lowercase transaction ids.
    let t = note(
        &txid(5).to_uppercase(),
        AnnotationTarget::Transaction,
        "ransom paid",
        None,
    )
    .unwrap();
    assert_eq!(t.annotations[1].item, txid(5));
    // Changing a note checks what it replaces.
    let e = note(a, AnnotationTarget::Address, "Suspect", Some("")).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Conflict);
    let t = note(
        a,
        AnnotationTarget::Address,
        "Victim's wallet (confirmed)",
        Some("Victim's wallet"),
    )
    .unwrap();
    assert_eq!(t.annotations[0].note, "Victim's wallet (confirmed)");
    // An empty note removes it.
    let t = note(a, AnnotationTarget::Address, "  ", None).unwrap();
    assert_eq!(t.annotations.len(), 1);
    assert_eq!(t.annotations[0].target, AnnotationTarget::Transaction);
    // Not an address of the chain, or not a transaction id: refused.
    assert!(
        note(
            "0x0000000000000000000000000000000000000001",
            AnnotationTarget::Address,
            "x",
            None
        )
        .is_err()
    );
    assert!(note("abc", AnnotationTarget::Transaction, "x", None).is_err());
}

#[test]
fn two_writers_do_not_lose_each_others_notes() {
    let (_d, s) = store();
    let c = create(&s, "Case");
    let threads: Vec<_> = (0..8u32)
        .map(|i| {
            let s = s.clone();
            let id = c.id.clone();
            std::thread::spawn(move || {
                s.annotate(CaseAnnotateRequest {
                    id,
                    chain: Chain::Bitcoin,
                    target: AnnotationTarget::Transaction,
                    item: txid(i),
                    note: format!("note {i}"),
                    previous: None,
                })
                .unwrap();
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }
    assert_eq!(s.get(&c.id).unwrap().annotations.len(), 8);
}

#[tokio::test]
async fn export_and_import() {
    let (_d, s) = store();
    let c = create(&s, "Case");
    s.update(CaseUpdateRequest {
        id: c.id.clone(),
        title: None,
        notes: Some("notes".into()),
        previous_notes: None,
    })
    .unwrap();
    let (request, view) = btc_trace().await;
    add(&s, &c.id, &request, &view).unwrap();
    add(&s, &c.id, &request, &view).unwrap();
    s.remove_trace(&c.id, "t1").unwrap();
    s.annotate(CaseAnnotateRequest {
        id: c.id.clone(),
        chain: Chain::Bitcoin,
        target: AnnotationTarget::Transaction,
        item: txid(1),
        note: "seed".into(),
        previous: None,
    })
    .unwrap();
    let bundle = serde_json::to_value(s.export(&c.id).unwrap()).unwrap();
    assert_eq!(bundle["format"], EXPORT_FORMAT);
    assert_eq!(bundle["traces"].as_array().unwrap().len(), 1);

    // On another computer: a new case with everything in it.
    let (_d2, other) = store();
    let imported = other.import(bundle.clone()).unwrap();
    assert_eq!(imported.title, "Case");
    assert_eq!(imported.notes, "notes");
    assert_eq!(imported.created_at, c.created_at);
    assert_eq!(imported.traces.len(), 1);
    assert_eq!(imported.traces[0].id, "t1", "renumbered from t2");
    assert_eq!(imported.annotations[0].note, "seed");
    let t = other.trace(&imported.id, "t1").unwrap();
    assert_eq!(t.view, view);
    assert_eq!(t.request, request);
    // Importing twice gives two cases (never replaces one).
    let again = s.import(bundle.clone()).unwrap();
    assert_ne!(again.id, c.id);
    assert_eq!(s.list().cases.len(), 2);

    // Not an export, a newer format, or a damaged trace: refused, nothing created.
    let (_d3, empty) = store();
    assert!(empty.import(json!({ "format": "something" })).is_err());
    let mut newer = bundle.clone();
    newer["version"] = json!(FORMAT_VERSION + 1);
    let e = empty.import(newer).unwrap_err();
    assert!(e.message.contains("newer version"), "{}", e.message);
    let mut damaged = bundle.clone();
    damaged["traces"][0]["view"]["report"]["seed"] = json!(format!("{}:0", txid(7)));
    assert!(empty.import(damaged).is_err());
    let mut missing = bundle;
    missing["traces"] = json!([]);
    assert!(empty.import(missing).is_err());
    assert!(empty.list().cases.is_empty());
    assert!(
        std::fs::read_dir(empty.dir())
            .map(|d| d.count())
            .unwrap_or(0)
            == 0
    );
}

#[test]
fn damaged_and_newer_cases_are_reported_not_hidden() {
    let (_d, s) = store();
    let good = create(&s, "Good");
    let bad = create(&s, "Bad");
    let newer = create(&s, "Newer");
    std::fs::write(s.dir().join(&bad.id).join("case.json"), b"{ not json").unwrap();
    let path = s.dir().join(&newer.id).join("case.json");
    let mut v: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    v["version"] = json!(FORMAT_VERSION + 1);
    std::fs::write(&path, serde_json::to_vec(&v).unwrap()).unwrap();
    let list = s.list();
    assert_eq!(list.cases.len(), 1);
    assert_eq!(list.cases[0].id, good.id);
    assert_eq!(list.problems.len(), 2, "{:?}", list.problems);
    assert!(list.problems.iter().any(|p| p.contains("damaged")));
    assert!(list.problems.iter().any(|p| p.contains("newer version")));
    // A case written by a newer version is not changed either.
    assert!(
        s.update(CaseUpdateRequest {
            id: newer.id.clone(),
            title: Some("x".into()),
            notes: None,
            previous_notes: None,
        })
        .is_err()
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&std::fs::read(&path).unwrap()).unwrap(),
        v
    );
}

#[test]
fn deleted_cases_are_gone() {
    let (_d, s) = store();
    let c = create(&s, "Case");
    s.delete(&c.id).unwrap();
    assert_eq!(s.get(&c.id).unwrap_err().kind, ErrorKind::NotFound);
    assert_eq!(s.delete(&c.id).unwrap_err().kind, ErrorKind::NotFound);
    assert!(s.list().cases.is_empty());
    assert_eq!(std::fs::read_dir(s.dir()).unwrap().count(), 0);
}

/// Every trace the UI was recorded with (real and synthetic) can be saved in a case: the
/// views read as the engine's own types.
#[test]
fn ui_fixture_traces_can_be_saved() {
    let (_d, s) = store();
    let c = create(&s, "Fixtures");
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../app/ui/fixtures");
    let mut n = 0;
    for e in std::fs::read_dir(&dir).unwrap() {
        let path = e.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if !name.contains("_trace") || !name.ends_with(".json") {
            continue;
        }
        let view: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let r = &view["report"];
        let (kind, request) = match r.get("chain").and_then(Value::as_str) {
            Some(chain) => (
                TraceKind::Account,
                json!({ "chain": chain, "hash": r["seed_tx"], "to": r["seed_to"]["value"], "direction": r["direction"] }),
            ),
            None => (
                TraceKind::Bitcoin,
                json!({ "txid": &r["seed"].as_str().unwrap()[..64], "direction": r["direction"] }),
            ),
        };
        s.add_trace(CaseAddTraceRequest {
            id: c.id.clone(),
            kind,
            request,
            view: view.clone(),
            view_state: None,
            title: None,
            note: None,
        })
        .unwrap_or_else(|e| panic!("{name}: {e}"));
        n += 1;
    }
    assert!(n >= 10, "{n} fixtures");
    let c = s.get(&c.id).unwrap();
    assert!(
        c.traces
            .iter()
            .any(|t| t.chain == Chain::Tron && t.symbol == "USDT")
    );
    assert!(
        c.traces
            .iter()
            .any(|t| t.chain == Chain::Ethereum && t.direction == Direction::Backward)
    );
    assert!(
        c.traces
            .iter()
            .any(|t| t.title.starts_with("Backward on Ethereum from 0x")),
        "{:?}",
        c.traces.iter().map(|t| &t.title).collect::<Vec<_>>()
    );
}
