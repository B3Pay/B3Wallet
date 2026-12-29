//! The port against the shipped Python guard (candid-profile `packages/profile-router/guard/`).
//!
//! `checks`: the comparator, the request rule and the cut keyword list against the answers the Python code gave
//! (`tests/data/checks.jsonl`, from candid-profile `guard/canister/fixtures.py --every 60` on round 9's test split
//! and stage 2's test texts). GUARD_CHECKS names another such file, such as the full one (`fixtures.py` without
//! `--every`: 12,000 requests, 56,743 proposals, 5,150 texts).
//!
//! `round14`: the same three checks as round 14 reads a request (B3Wallet issues #48 and #54: candid-profile's
//! `rule13.py` note and repeat words, `rule14.py`'s narrower "says_not_to", `rule20.py`'s memo rule), on
//! `tests/data/round14.jsonl`: the 300 requests of release-round14's parity.json, each with the guard's own answer
//! from PyTorch, against a proposal with no memo and one whose memo is the words the guard marked. Written by
//! `tests/round14_fixtures.py`, which needs only candid-profile's repository. `checks.jsonl` is unchanged by round
//! 14's reading: `fixtures.py --every 60` gives the same bytes with `rule20.py`'s `compare` and `request_flags`.
//!
//! `model`: with GUARD_BIN (a guard.bin) and GUARD_PARITY (the release's parity.json, from PyTorch), the inputs,
//! the logits (within 1e-3) and the answers of all its cases; skipped without them, since the weights (44 MB) are
//! not in the repository.
//!
//! `contacts`: the comparator with the owners' contacts in the context (B3Wallet decision 0015) against the same
//! Python code, on `tests/data/contacts.jsonl` (`fixtures.py --contacts --data data-r10q --every 8`: the benchmark
//! test set's requests that name the recipient by a person's name, the name made a contact in four ways).
//!
//! `names`: the swap of the wallet's names (`Tokenizer::swap_names`) against candid-profile's `guard/names.py` on
//! `tests/data/names.jsonl` (`names_dev.py --fixtures`: 608 requests of round 6's dev split `.w`, as written and with
//! token words in the labels), and with GUARD_BIN also the answers (`Guard::answer_named`); round 9's reading.
//!
//! `pieces`: round 11's name pieces (`Tokenizer::name_pieces`) against candid-profile's `guard/names.py` `pieces` on
//! `tests/data/pieces.jsonl` (`canister/pieces_fixtures.py --every 10`: 1,200 requests of round 11's dev split `.q`
//! with their wallets' labels, contacts and symbols, and 14 written edge cases), and with GUARD_BIN (round 11's
//! guard.bin) also release-round11's PyTorch answers (`Guard::answer_pieces`). GUARD_PIECES names another such file
//! and GUARD_PIECES_RELEASE the release whose answers it holds: round 14's is candid-profile's
//! `pieces-round14.jsonl` (414 cases, in its project files), with GUARD_BIN set to `guard-round14.bin` and
//! GUARD_PIECES_RELEASE to `release-round14`.
//!
//! `model` reads a release's parity.json with that release's reading: round 11's cases carry their name pieces.
//!
//! The public copy of this repository leaves out the `.jsonl` files of `tests/data`, which are cut from the guard's
//! data sets. A test whose file is absent is skipped, and fails instead where GUARD_FIXTURES is `required`, as it
//! is in CI wherever the files belong.

use guard::{
    Account, Chain, Contact, Context, Guard, Manip, Overall, Piece, Proposal, Reading, RequestRule,
    Tables, Token, Tokenizer, Verdict, compare,
};
use serde_json::{Value, json};
use std::path::PathBuf;

fn data(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data")
        .join(name)
}

/// A file of cases from the guard's data sets, or nothing where this copy of the repository leaves it out: the
/// test that asked is skipped, and fails instead where GUARD_FIXTURES is `required`.
fn cases(name: &str) -> Option<PathBuf> {
    let path = data(name);
    if path.exists() {
        return Some(path);
    }
    assert!(
        std::env::var("GUARD_FIXTURES").as_deref() != Ok("required"),
        "tests/data/{name} is missing, and GUARD_FIXTURES requires it"
    );
    eprintln!("skipped: tests/data/{name} is not in this copy of the repository");
    None
}

fn chain(v: &Value) -> Chain {
    let (k, x) = v
        .as_object()
        .and_then(|o| o.iter().next())
        .expect("a chain");
    match k.as_str() {
        "Icp" => Chain::Icp,
        "Icrc" => Chain::Icrc(x.as_str().expect("a ledger").into()),
        "Bitcoin" => Chain::Bitcoin(x.as_str().expect("a network").into()),
        "Evm" => Chain::Evm(x.as_u64()),
        other => panic!("chain {other}"),
    }
}

fn context(v: &Value) -> Context {
    Context {
        accounts: v["accounts"]
            .as_array()
            .expect("accounts")
            .iter()
            .map(|a| Account {
                id: a["id"].as_u64().expect("an id") as u32,
                label: a["label"].as_str().expect("a label").into(),
                address: a["address"].as_str().expect("an address").into(),
                chain: chain(&a["chain"]),
            })
            .collect(),
        tokens: v["tokens"]
            .as_array()
            .expect("tokens")
            .iter()
            .map(|t| Token {
                ledger: t["ledger"].as_str().expect("a ledger").into(),
                symbol: t["symbol"].as_str().expect("a symbol").into(),
                decimals: t["decimals"].as_u64().expect("decimals") as u32,
            })
            .collect(),
        contacts: v["contacts"]
            .as_array()
            .map(|contacts| {
                contacts
                    .iter()
                    .map(|c| Contact {
                        name: c["name"].as_str().expect("a name").into(),
                        addresses: c["addresses"]
                            .as_array()
                            .expect("addresses")
                            .iter()
                            .map(|a| {
                                (
                                    chain(&a["chain"]),
                                    a["address"].as_str().expect("an address").into(),
                                )
                            })
                            .collect(),
                    })
                    .collect()
            })
            .unwrap_or_default(),
    }
}

fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("hex"))
        .collect()
}

fn proposal(v: &Value) -> Proposal {
    Proposal {
        from: v["from"].as_u64().expect("from") as u32,
        asset: (!v["asset"].is_null()).then(|| chain(&v["asset"])),
        to: v["to"].as_str().expect("to").into(),
        amount: v["amount"].as_str().expect("amount").into(),
        fee: v["fee"].as_str().map(str::to_owned),
        memo: v["memo"].as_str().map(hex).unwrap_or_default(),
    }
}

fn verdict(v: Verdict) -> &'static str {
    match v {
        Verdict::Same => "same",
        Verdict::Differs => "differs",
        Verdict::NotChecked => "not_checked",
    }
}

fn overall(o: Overall) -> &'static str {
    match o {
        Overall::Differs => "differs",
        Overall::Matches => "matches",
        Overall::Partial => "partial",
    }
}

#[test]
fn checks() {
    let Some(path) = std::env::var("GUARD_CHECKS")
        .map(PathBuf::from)
        .ok()
        .or_else(|| cases("checks.jsonl"))
    else {
        return;
    };
    let n = run(&path);
    assert!(n.iter().all(|&k| k > 0), "every kind is checked");
}

#[test]
fn round14() {
    let Some(path) = cases("round14.jsonl") else {
        return;
    };
    let n = run(&path);
    assert_eq!(n[1], 300, "release-round14's parity requests: {n:?}");
    assert!(
        n[0] > n[1],
        "a memo the guard marked adds a proposal: {n:?}"
    );
}

#[test]
fn contacts() {
    let Some(path) = cases("contacts.jsonl") else {
        return;
    };
    let n = run(&path);
    assert!(n[0] > 1_000, "the contact cases are read: {n:?}");
}

/// Checks every case of a checks file, and returns how many proposals, requests and texts it checked.
fn run(path: &std::path::Path) -> [usize; 3] {
    let vocab: Vec<String> = std::fs::read_to_string(data("vocab.txt"))
        .expect("vocab.txt")
        .split('\n')
        .map(str::to_owned)
        .collect();
    let rule = RequestRule::new(&vocab);
    let manip = Manip::default();
    let text = std::fs::read_to_string(path).expect("the checks file");
    let (mut n, mut wrong) = ([0usize; 3], Vec::new());
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let c: Value = serde_json::from_str(line).expect("a JSON line");
        match c["kind"].as_str() {
            Some("compare") => {
                let request = c["request"].as_str().expect("a request");
                let g = &c["guard"];
                let spans: Vec<(String, (usize, usize))> = g["spans"]
                    .as_object()
                    .expect("spans")
                    .iter()
                    .map(|(k, v)| {
                        (
                            k.clone(),
                            (
                                v[0].as_u64().unwrap() as usize,
                                v[1].as_u64().unwrap() as usize,
                            ),
                        )
                    })
                    .collect();
                let checked = g["abstain"] == false && g["class"] == "one_transfer";
                let ctx = context(&c["context"]);
                let labels: Vec<&str> = ctx.accounts.iter().map(|a| a.label.as_str()).collect();
                let flags = rule.flags(request, &labels);
                for pair in c["pairs"].as_array().expect("pairs") {
                    n[0] += 1;
                    let got = compare(
                        checked,
                        &spans,
                        request,
                        &ctx,
                        &proposal(&pair["proposal"]),
                        flags.clone(),
                    );
                    let fields: serde_json::Map<String, Value> = got
                        .fields
                        .iter()
                        .map(|(f, v)| ((*f).to_owned(), json!(verdict(*v))))
                        .collect();
                    let got = json!({ "fields": fields, "flags": got.flags, "overall": overall(got.overall), "unchecked": got.unchecked });
                    if got != pair["want"] {
                        wrong.push(format!(
                            "compare {request:?} {}\n  rust {got}\n  want {}",
                            pair["proposal"], pair["want"]
                        ));
                    }
                }
            }
            Some("request") => {
                n[1] += 1;
                let request = c["request"].as_str().expect("a request");
                if json!(rule.flags(request, &[])) != c["want"] {
                    wrong.push(format!(
                        "request {request:?}: rust {:?}, want {}",
                        rule.flags(request, &[]),
                        c["want"]
                    ));
                }
            }
            Some("manip") => {
                n[2] += 1;
                let t = c["text"].as_str().expect("a text");
                let f = manip.flag(t);
                let matched: Vec<Value> = f
                    .matched
                    .iter()
                    .map(
                        |m| json!({ "cue": m.cue, "start": m.start, "end": m.end, "text": m.text }),
                    )
                    .collect();
                let got = json!({ "flags": f.flags, "matched": matched });
                if got != c["want"] {
                    wrong.push(format!("manip {t:?}\n  rust {got}\n  want {}", c["want"]));
                }
            }
            other => panic!("kind {other:?}"),
        }
    }
    eprintln!(
        "{} proposals, {} requests, {} texts from {}",
        n[0],
        n[1],
        n[2],
        path.display()
    );
    assert!(
        wrong.is_empty(),
        "{} of {} differ:\n{}",
        wrong.len(),
        n.iter().sum::<usize>(),
        wrong
            .iter()
            .take(20)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
    n
}

#[test]
fn model() {
    let (Ok(bin), Ok(parity)) = (std::env::var("GUARD_BIN"), std::env::var("GUARD_PARITY")) else {
        eprintln!("skipped: set GUARD_BIN and GUARD_PARITY to check the model");
        return;
    };
    let guard = Guard::from_bytes(&std::fs::read(&bin).expect("guard.bin")).expect("a guard file");
    let p: Value =
        serde_json::from_slice(&std::fs::read(&parity).expect("parity.json")).expect("JSON");
    assert_eq!(
        p["model_safetensors_sha256"].as_str(),
        Some(guard.model_sha256.as_str())
    );
    let floats = |v: &Value| {
        v.as_array()
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_f64)
                    .map(|x| x as f32)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    };
    let (mut max_diff, mut wrong) = (0f32, Vec::new());
    // Round 11's cases carry their name pieces (the wallet's names are not in parity.json; `pieces` checks how
    // they are found).
    let name_ids = guard.tokenizer.name_piece_ids();
    let cases = p["cases"].as_array().expect("cases");
    for c in cases {
        let request = c["request"].as_str().expect("a request");
        let text: Vec<char> = request.chars().collect();
        let want_pieces: Vec<Piece> = c["pieces"]
            .as_array()
            .expect("pieces")
            .iter()
            .map(|q| Piece {
                id: q[0].as_u64().unwrap() as u32,
                start: q[1].as_u64().unwrap() as usize,
                end: q[2].as_u64().unwrap() as usize,
            })
            .collect();
        let want_ids: Vec<u32> = c["ids"]
            .as_array()
            .expect("ids")
            .iter()
            .filter_map(Value::as_u64)
            .map(|x| x as u32)
            .collect();
        let names: Vec<Piece> = match guard.reading {
            Reading::Pieces => want_pieces
                .iter()
                .filter(|p| name_ids.contains(&p.id))
                .copied()
                .collect(),
            Reading::Label => Vec::new(),
        };
        let (ids, pieces) = guard.tokenizer.encode_named(&text, &names).expect("fits");
        assert_eq!((&ids, &pieces), (&want_ids, &want_pieces), "{request:?}");
        let want_tags: Vec<f32> = c["tag_logits"]
            .as_array()
            .expect("tag logits")
            .iter()
            .flat_map(floats)
            .collect();
        let (class_logits, tag_logits) = guard.model.forward(&ids, &vec![0; ids.len()]);
        for (a, b) in class_logits
            .iter()
            .chain(&tag_logits)
            .zip(floats(&c["class_logits"]).iter().chain(&want_tags))
        {
            max_diff = max_diff.max((a - b).abs());
        }
        let got = match guard.reading {
            Reading::Pieces => guard.answer_from(&text, &pieces, &class_logits, &tag_logits),
            Reading::Label => guard.answer(request).expect("an answer"),
        };
        let want = &c["output"];
        let spans: serde_json::Map<String, Value> = got
            .spans
            .iter()
            .map(|(k, (a, b))| (k.clone(), json!([a, b])))
            .collect();
        if want["class"] != got.class.as_str()
            || want["spans"] != Value::Object(spans)
            || want["abstain"] != got.abstain
            || (want["confidence"].as_f64().unwrap() - f64::from(got.confidence)).abs() > 1e-4
        {
            wrong.push(format!("{request:?}: rust {got:?}, want {want}"));
        }
    }
    eprintln!("{} cases, largest logit difference {max_diff}", cases.len());
    assert!(max_diff <= 1e-3, "logits differ by {max_diff}");
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn names() {
    let Some(names) = cases("names.jsonl") else {
        return;
    };
    let vocab: Vec<String> = std::fs::read_to_string(data("vocab.txt"))
        .expect("vocab.txt")
        .split('\n')
        .map(str::to_owned)
        .collect();
    let tables: Value = serde_json::from_str(
        &std::fs::read_to_string(data("tokenizer-tables.json")).expect("tokenizer-tables.json"),
    )
    .expect("JSON");
    let tok =
        Tokenizer::new(&vocab, Tables::from_json(&tables).expect("tables")).expect("a tokenizer");
    // The answers are round 9's (its label reading); another release's file checks the swap alone.
    let guard = std::env::var("GUARD_BIN")
        .ok()
        .map(|bin| {
            Guard::from_bytes(&std::fs::read(bin).expect("guard.bin")).expect("a guard file")
        })
        .filter(|g| g.release == "release-round9");
    let strings = |v: &Value| -> Vec<String> {
        v.as_array()
            .expect("a list")
            .iter()
            .map(|s| s.as_str().expect("a string").to_owned())
            .collect()
    };
    let text = std::fs::read_to_string(names).expect("names.jsonl");
    let (mut n, mut swapped, mut wrong) = (0, 0, Vec::new());
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let c: Value = serde_json::from_str(line).expect("a JSON line");
        let request = c["request"].as_str().expect("a request");
        let (names, symbols) = (strings(&c["names"]), strings(&c["symbols"]));
        let chars: Vec<char> = request.chars().collect();
        let read: String = tok
            .swap_names(&chars, &names, &symbols)
            .text
            .iter()
            .collect();
        n += 1;
        swapped += usize::from(read != request);
        if read != c["read"].as_str().expect("read") {
            wrong.push(format!(
                "{request:?}: rust reads {read:?}, want {}",
                c["read"]
            ));
        }
        let Some(guard) = &guard else { continue };
        let got = guard
            .answer_named(request, &names, &symbols)
            .expect("an answer");
        let want = &c["answer"];
        let spans: serde_json::Map<String, Value> = got
            .spans
            .iter()
            .map(|(k, (a, b))| (k.clone(), json!([a, b])))
            .collect();
        if want["class"] != got.class.as_str()
            || want["spans"] != Value::Object(spans)
            || want["abstain"] != got.abstain
            || (want["confidence"].as_f64().unwrap() - f64::from(got.confidence)).abs() > 1e-4
        {
            wrong.push(format!("{request:?}: rust {got:?}, want {want}"));
        }
    }
    eprintln!(
        "{n} requests, {swapped} with a name swapped, answers checked: {}",
        guard.is_some()
    );
    assert!(n > 0 && swapped > 0);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_label_with_a_token_word_is_read_as_a_label() {
    let Ok(bin) = std::env::var("GUARD_BIN") else {
        eprintln!("skipped: set GUARD_BIN to check the model");
        return;
    };
    let guard = Guard::from_bytes(&std::fs::read(bin).expect("guard.bin")).expect("a guard file");
    let request = "Send 0.5 ICP from Main to my BTC Savings";
    let names = ["Main".to_owned(), "BTC Savings".to_owned()];
    let span = |a: &guard::Answer, slot: &str| {
        a.spans
            .iter()
            .find(|(s, _)| s == slot)
            .map(|(_, (x, y))| request.chars().skip(*x).take(y - x).collect::<String>())
    };
    // In the release's own reading: round 9 swaps the labels, round 11 reads each as one piece.
    let named = match guard.reading {
        Reading::Label => guard.answer_named(request, &names, &[]),
        Reading::Pieces => guard.answer_pieces(request, &names, &[], &[]),
    }
    .expect("an answer");
    assert!(!named.abstain && named.class == "one_transfer", "{named:?}");
    assert_eq!(span(&named, "asset").as_deref(), Some("ICP"));
    assert_eq!(span(&named, "to").as_deref(), Some("BTC Savings"));
    assert_eq!(span(&named, "from").as_deref(), Some("Main"));
}

#[test]
fn pieces() {
    let Some(path) = std::env::var("GUARD_PIECES")
        .map(PathBuf::from)
        .ok()
        .or_else(|| cases("pieces.jsonl"))
    else {
        return;
    };
    let vocab: Vec<String> = std::fs::read_to_string(data("vocab.txt"))
        .expect("vocab.txt")
        .split('\n')
        .map(str::to_owned)
        .collect();
    let tables: Value = serde_json::from_str(
        &std::fs::read_to_string(data("tokenizer-tables.json")).expect("tokenizer-tables.json"),
    )
    .expect("JSON");
    let tok =
        Tokenizer::new(&vocab, Tables::from_json(&tables).expect("tables")).expect("a tokenizer");
    // The answers are release-round11's, or those of the release GUARD_PIECES_RELEASE names for the file
    // GUARD_PIECES names; a guard file of another release checks the pieces alone.
    let release =
        std::env::var("GUARD_PIECES_RELEASE").unwrap_or_else(|_| "release-round11".to_owned());
    let guard = std::env::var("GUARD_BIN")
        .ok()
        .map(|bin| {
            Guard::from_bytes(&std::fs::read(bin).expect("guard.bin")).expect("a guard file")
        })
        .filter(|g| g.release == release);
    let strings = |v: &Value| -> Vec<String> {
        v.as_array()
            .expect("a list")
            .iter()
            .map(|s| s.as_str().expect("a string").to_owned())
            .collect()
    };
    let text = std::fs::read_to_string(path).expect("the pieces file");
    let (mut n, mut named, mut contacts, mut wrong) = (0, 0, 0, Vec::new());
    let contact_id = tok.name_piece_ids()[1];
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let c: Value = serde_json::from_str(line).expect("a JSON line");
        let request = c["request"].as_str().expect("a request");
        let (labels, names, symbols) = (
            strings(&c["labels"]),
            strings(&c["contacts"]),
            strings(&c["symbols"]),
        );
        let chars: Vec<char> = request.chars().collect();
        let got: Vec<[u64; 3]> = tok
            .name_pieces(&chars, &labels, &names, &symbols)
            .iter()
            .map(|p| [u64::from(p.id), p.start as u64, p.end as u64])
            .collect();
        let want: Vec<[u64; 3]> = c["pieces"]
            .as_array()
            .expect("pieces")
            .iter()
            .map(|p| [0, 1, 2].map(|i| p[i].as_u64().expect("a number")))
            .collect();
        n += 1;
        named += usize::from(!want.is_empty());
        contacts += usize::from(want.iter().any(|p| p[0] == u64::from(contact_id)));
        if got != want {
            wrong.push(format!("{request:?}: rust {got:?}, want {want:?}"));
        }
        let Some(guard) = &guard else { continue };
        let got = guard
            .answer_pieces(request, &labels, &names, &symbols)
            .expect("an answer");
        let want = &c["answer"];
        let spans: serde_json::Map<String, Value> = got
            .spans
            .iter()
            .map(|(k, (a, b))| (k.clone(), json!([a, b])))
            .collect();
        if want["class"] != got.class.as_str()
            || want["spans"] != Value::Object(spans)
            || want["abstain"] != got.abstain
            || (want["confidence"].as_f64().unwrap() - f64::from(got.confidence)).abs() > 1e-4
        {
            wrong.push(format!("{request:?}: rust {got:?}, want {want}"));
        }
    }
    eprintln!(
        "{n} requests, {named} with a name piece, {contacts} with a contact's, answers checked: {}",
        guard.is_some()
    );
    assert!(n > 0 && named > 0 && contacts > 0);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Round 11 reads a contact's name as one piece, so "Dana" is the recipient, whichever account the label names.
#[test]
fn round_11_reads_a_contact_as_the_recipient() {
    let Ok(bin) = std::env::var("GUARD_BIN") else {
        eprintln!("skipped: set GUARD_BIN to check the model");
        return;
    };
    let guard = Guard::from_bytes(&std::fs::read(bin).expect("guard.bin")).expect("a guard file");
    if guard.reading != Reading::Pieces {
        eprintln!("skipped: GUARD_BIN is not a release that reads name pieces");
        return;
    }
    let request = "Pay Uncle Femi 3 ICP from my BTC Savings";
    let ctx = Context {
        accounts: vec![Account {
            id: 2,
            label: "BTC Savings".into(),
            address: "ptm2t-miaac-sb4ek-lxr5q-cai-waaliza.1".into(),
            chain: Chain::Icp,
        }],
        tokens: Vec::new(),
        contacts: vec![Contact {
            name: "Uncle Femi".into(),
            addresses: vec![(Chain::Icp, "ryjl3-tyaaa-aaaaa-aaaba-cai".into())],
        }],
    };
    let a = guard.answer_in(request, &ctx).expect("an answer");
    let span = |slot: &str| {
        a.spans
            .iter()
            .find(|(s, _)| s == slot)
            .map(|(_, (x, y))| request.chars().skip(*x).take(y - x).collect::<String>())
    };
    assert!(!a.abstain && a.class == "one_transfer", "{a:?}");
    assert_eq!(span("to").as_deref(), Some("Uncle Femi"));
    assert_eq!(span("from").as_deref(), Some("BTC Savings"));
    assert_eq!(span("asset").as_deref(), Some("ICP"));
}
