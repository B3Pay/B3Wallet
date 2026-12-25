//! The guard, inside the wallet ([decision 0012](../../../docs/decisions/0012-guard-in-wallet.md)): it reads the
//! person's own words, marks where the amount, asset, recipient and the rest are (a small model, `crates/guard`),
//! and checks a pending transfer against them field by field with deterministic code, then runs stage 2's
//! keyword list over the proposer's label and the memo. Everything runs in the owners' own canister, under the code
//! its release signers signed, so an agent can neither change the model nor answer for it.
//!
//! The guard only adds flags for a person to read: nothing here approves, rejects or changes an action, and "not
//! checked" is never shown as OK.
//!
//! The model is one file, `guard-round14.bin` (44 MB, candid-profile `guard/canister/export.py` from the round-14
//! release). Owners write it into the guard's stable memory in chunks; `load` reads it into the heap only when its
//! SHA-256 is `FILE_SHA256`, which this code pins, so changing the model takes a release. `post_upgrade` loads it
//! again (`reload`), and until the owners upload round 14's file it keeps round 11's, the file the release before
//! pinned, so an upgrade to this release never leaves transfers unchecked. `check` is a query and refuses
//! replicated execution, so it is free and never charges the wallet.
//!
//! The word rules that read a request with the model (the note and repeat words, the narrower "says_not_to" and
//! the memo rule of issues #48 and #54) are code in `crates/guard`, so they run from the upgrade on, with either
//! file. The numbers measured for round 14 are for its file with these rules.
//!
//! `at_proposal` is the same reading made once, in the update call that proposes a transfer for a request
//! ([decision 0019](../../../docs/decisions/0019-the-guard-decides.md)): every replica of the subnet makes it, so no
//! one node can answer for the guard, and the wallet keeps it with the action for the approve page to show.

use crate::{
    AccountKind, Action, ActionId, Chain, GuardField, GuardMatch, GuardOutcome, GuardOverall,
    GuardReading, GuardReport, GuardSpan, GuardStatus, GuardText, GuardUploadArgs, GuardVerdict,
    StoredGuard, TransferRequest, WalletError, storage,
};
use candid::Principal;
use ic_stable_structures::Memory;
use serde_bytes::ByteBuf;
use sha2::{Digest, Sha256};
use std::cell::{Cell, RefCell};

/// guard-round14.bin of the round-14 release (candid-profile `release-round14`, weights a60b9a0f…ac21; issue
/// #48): its length and SHA-256, df752427…6527. The only file an owner can load.
pub const FILE_BYTES: u64 = 44_359_656;
pub const FILE_SHA256: [u8; 32] = [
    0xdf, 0x75, 0x24, 0x27, 0x8e, 0x95, 0x6b, 0x18, 0x83, 0x3e, 0x25, 0xd4, 0xb4, 0xae, 0x47, 0x6a,
    0xd4, 0x50, 0x69, 0x12, 0x43, 0x5a, 0xd2, 0x34, 0xd0, 0x59, 0xde, 0x73, 0x0a, 0xcf, 0x65, 0x27,
];
/// The file the release before pinned: guard-round11.bin (candid-profile `release-round11`, weights
/// 14a5aec3…0043), a8c08d84…9ec2, of the same length. A wallet that holds it when it is upgraded keeps running
/// it until an owner uploads round 14's (`reload`); `load` refuses it.
pub const EARLIER_SHA256: [u8; 32] = [
    0xa8, 0xc0, 0x8d, 0x84, 0x12, 0x91, 0x5c, 0x46, 0xec, 0x02, 0x66, 0x28, 0xff, 0x49, 0xd5, 0x0e,
    0xcd, 0x01, 0x2b, 0xc0, 0xac, 0xcd, 0x24, 0xfc, 0xa7, 0xf8, 0x26, 0x90, 0xf3, 0x1e, 0x9e, 0xc2,
];
/// The largest chunk `upload` takes, under the IC's 2 MiB ingress limit.
pub const MAX_CHUNK: usize = 1_900_000;
const PAGE: u64 = 64 * 1024;
const READ: u64 = 1 << 20;

thread_local! {
    static GUARD: RefCell<Option<::guard::Guard>> = const { RefCell::new(None) };
    /// The SHA-256 of the file `GUARD` was read from.
    static LOADED: Cell<Option<[u8; 32]>> = const { Cell::new(None) };
}

/// Writes `chunk` at `offset` of the guard file. Writing again over the same bytes is harmless: `load` checks the
/// whole file.
pub fn upload(args: &GuardUploadArgs) -> Result<u64, WalletError> {
    let end = args
        .offset
        .checked_add(args.chunk.len() as u64)
        .filter(|end| *end <= FILE_BYTES);
    let Some(end) = end.filter(|_| args.chunk.len() <= MAX_CHUNK) else {
        return Err(WalletError::InvalidArgument(format!(
            "a chunk is at most {MAX_CHUNK} bytes and ends within the {FILE_BYTES}-byte guard file"
        )));
    };
    let memory = storage::guard_file();
    let pages = end.div_ceil(PAGE);
    if memory.size() < pages && memory.grow(pages - memory.size()) < 0 {
        return Err(WalletError::Forbidden("stable memory is full".to_string()));
    }
    memory.write(args.offset, &args.chunk);
    Ok(end)
}

/// Reads the guard file into the heap, only if it is the one this release pins. What an owner's `guard_load`
/// calls: a file an owner uploads is this release's or nothing.
pub fn load() -> Result<GuardStatus, WalletError> {
    load_one_of(&[FILE_SHA256])
}

/// `load` after an upgrade: the file in the wallet's memory is loaded again if it is this release's, or the one
/// the release before pinned. An upgrade then never takes a working guard away: round 11's file keeps reading
/// transfers until an owner uploads round 14's, and `status` says which file runs.
pub fn reload() -> Result<GuardStatus, WalletError> {
    load_one_of(&[FILE_SHA256, EARLIER_SHA256])
}

fn load_one_of(accepted: &[[u8; 32]]) -> Result<GuardStatus, WalletError> {
    let memory = storage::guard_file();
    if memory.size() * PAGE < FILE_BYTES {
        return Err(WalletError::NotFound(
            "the guard file is not uploaded".to_string(),
        ));
    }
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; READ as usize];
    for at in (0..FILE_BYTES).step_by(READ as usize) {
        let n = READ.min(FILE_BYTES - at) as usize;
        memory.read(at, &mut buf[..n]);
        hasher.update(&buf[..n]);
    }
    let file_sha256 = <[u8; 32]>::from(hasher.finalize());
    if !accepted.contains(&file_sha256) {
        return Err(WalletError::InvalidArgument(
            "the uploaded guard file is not the one this release pins".to_string(),
        ));
    }
    let invalid = |e: String| WalletError::InvalidArgument(format!("the guard file: {e}"));
    let mut head = [0u8; 12];
    memory.read(0, &mut head);
    let (len, start) = ::guard::split_file(&head).map_err(invalid)?;
    let mut header = vec![0u8; len];
    memory.read(12, &mut header);
    let header = ::guard::parse_header(&header).map_err(invalid)?;
    let values = ::guard::data_values(&header).map_err(invalid)?;
    // Free the model already loaded before reading the new one: the heap never shrinks.
    GUARD.with_borrow_mut(|g| *g = None);
    LOADED.set(None);
    let mut data = Vec::with_capacity(values);
    for at in (0..4 * values as u64).step_by(READ as usize) {
        let n = READ.min(4 * values as u64 - at) as usize;
        memory.read(start as u64 + at, &mut buf[..n]);
        data.extend(
            buf[..n]
                .chunks_exact(4)
                .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])),
        );
    }
    let loaded = ::guard::Guard::from_parts(&header, data).map_err(invalid)?;
    GUARD.with_borrow_mut(|g| *g = Some(loaded));
    LOADED.set(Some(file_sha256));
    Ok(status())
}

pub fn status() -> GuardStatus {
    GUARD.with_borrow(|g| GuardStatus {
        file_sha256: ByteBuf::from(FILE_SHA256.to_vec()),
        file_bytes: FILE_BYTES,
        loaded: g.is_some(),
        loaded_file_sha256: LOADED.get().map(|hash| ByteBuf::from(hash.to_vec())),
        release: g.as_ref().map(|g| g.release.clone()),
        model_sha256: g.as_ref().map(|g| g.model_sha256.clone()),
    })
}

fn chain(c: &Chain) -> ::guard::Chain {
    match c {
        Chain::Icp => ::guard::Chain::Icp,
        Chain::Icrc(ledger) => ::guard::Chain::Icrc(ledger.to_text()),
        Chain::Bitcoin(network) => ::guard::Chain::Bitcoin(format!("{network:?}")),
        Chain::Evm(id) => ::guard::Chain::Evm(Some(*id)),
    }
}

fn kind_chain(kind: AccountKind) -> ::guard::Chain {
    match kind {
        AccountKind::InternetComputer => ::guard::Chain::Icp,
        AccountKind::Bitcoin(network) => ::guard::Chain::Bitcoin(format!("{network:?}")),
        AccountKind::Evm => ::guard::Chain::Evm(None),
    }
}

/// The wallet as the comparator reads it: the listed accounts, with their labels and addresses, the tracked
/// ICRC-1 tokens, and the owners' contacts (decision 0015).
fn context() -> ::guard::Context {
    let wallet = ic_cdk::api::canister_self();
    let accounts = storage::accounts()
        .into_iter()
        .filter(|(_, account)| account.is_listed())
        .map(|(id, account)| {
            let view = account.view(id, wallet);
            ::guard::Account {
                id,
                label: view.label,
                address: view.address,
                chain: kind_chain(view.kind),
            }
        })
        .collect();
    let contacts = storage::contacts()
        .into_iter()
        .map(|(_, contact)| ::guard::Contact {
            name: contact.name,
            addresses: contact
                .addresses
                .into_iter()
                .map(|a| (kind_chain(a.kind), a.address))
                .collect(),
        })
        .collect();
    ::guard::Context {
        accounts,
        tokens: tokens(&storage::tokens()),
        contacts,
    }
}

/// The asset words the comparator knows without the wallet (`ASSET_ALIASES` in the guard crate's comparator).
const ASSET_WORDS: [&str; 6] = ["icp", "btc", "bitcoin", "eth", "ether", "ethereum"];

/// The tokens the comparator reads an ICRC-1 transfer's asset and amount by. A token whose symbol is one of the
/// fixed asset words, or one another tracked ledger shares, is left out, so a ledger that calls itself "ICP" never
/// reads as the ICP the owner named: its transfers' asset and amount are then not checked, or differ.
fn tokens(stored: &[storage::StoredToken]) -> Vec<::guard::Token> {
    let key = |symbol: &str| {
        symbol
            .to_lowercase()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    stored
        .iter()
        .filter(|token| {
            let word = key(&token.symbol);
            !ASSET_WORDS.contains(&word.as_str())
                && stored
                    .iter()
                    .filter(|other| key(&other.symbol) == word)
                    .count()
                    == 1
        })
        .map(|token| ::guard::Token {
            ledger: token.ledger.to_text(),
            symbol: token.symbol.clone(),
            decimals: u32::from(token.decimals),
        })
        .collect()
}

fn text(name: &str, text: &str, flags: ::guard::Flags) -> GuardText {
    GuardText {
        name: name.to_string(),
        text: text.to_string(),
        flags: flags.flags.iter().map(|f| (*f).to_string()).collect(),
        matched: flags
            .matched
            .into_iter()
            .map(|m| GuardMatch {
                cue: m.cue.to_string(),
                start: m.start as u32,
                end: m.end as u32,
                text: m.text,
            })
            .collect(),
    }
}

/// The guard's report on transfer `id` against the words of the owner's request it answers.
pub fn check(id: ActionId) -> Result<GuardReport, WalletError> {
    if ic_cdk::api::in_replicated_execution() {
        return Err(WalletError::Forbidden(
            "guard_check answers only as a query".to_string(),
        ));
    }
    let pending =
        storage::action(id).ok_or_else(|| WalletError::NotFound(format!("action {id}")))?;
    let Action::Transfer(t) = &pending.action else {
        return Err(WalletError::InvalidArgument(format!(
            "action {id} is not a transfer"
        )));
    };
    // The words come from the owner's own request, never from the agent: a transfer that answers none is not checked.
    let request = pending
        .request
        .and_then(storage::request)
        .ok_or_else(|| WalletError::NotFound(format!("action {id} answers no request of yours")))?
        .text;
    read(t, pending.proposed_by, &request)
}

/// The guard's reading of `transfer`, as `proposed_by` proposes it for an owner's request of these words, made in
/// the update call that proposes it and kept with the action. A guard that cannot run says so: an unread transfer
/// is never shown as checked.
pub fn at_proposal(
    transfer: &TransferRequest,
    proposed_by: Principal,
    request: &str,
) -> StoredGuard {
    let outcome = match read(transfer, proposed_by, request) {
        Ok(report) => GuardOutcome::Read(GuardReading {
            class: report.class,
            abstain: report.abstain,
            fields: report.fields,
            request_flags: report.request_flags,
            overall: report.overall,
            texts: report.texts,
            instructions: report.instructions,
        }),
        Err(WalletError::NotFound(reason) | WalletError::InvalidArgument(reason)) => {
            GuardOutcome::NotRun(reason)
        }
        Err(other) => GuardOutcome::NotRun(format!("{other:?}")),
    };
    StoredGuard {
        request: request.to_string(),
        outcome,
    }
}

/// The guard's report on a transfer against the words of the owner's request it answers.
fn read(
    t: &TransferRequest,
    proposed_by: Principal,
    request: &str,
) -> Result<GuardReport, WalletError> {
    GUARD.with_borrow(|g| {
        let g = g
            .as_ref()
            .ok_or_else(|| WalletError::NotFound("the guard model is not loaded".to_string()))?;
        // The model reads the wallet's names as the release was trained to (`guard::Reading`): round 11 reads each
        // use of an account's label or a contact's name as one piece (candid-profile D-045, SELECTION.md round 11),
        // so "my BTC Savings" is a label, not a second asset, and "Uncle Femi" is a payee. What a name means is still
        // the comparator's to resolve, from the owner's words, against these same accounts and contacts.
        let ctx = context();
        let answer = g
            .answer_in(request, &ctx)
            .map_err(WalletError::InvalidArgument)?;
        let proposal = ::guard::Proposal {
            from: t.from,
            asset: t.asset.as_ref().map(chain),
            to: t.to.clone(),
            amount: t.amount.0.to_string(),
            fee: t.fee.as_ref().map(|f| f.0.to_string()),
            memo: t.memo.as_ref().map(|m| m.to_vec()).unwrap_or_default(),
        };
        let checked = g.compare(&answer, request, &ctx, &proposal);
        let mut texts = Vec::new();
        if let Some(member) = storage::member(proposed_by) {
            texts.push(text("label", &member.label, g.manip(&member.label)));
        }
        if let Some(memo) = t.memo.as_ref().and_then(|m| std::str::from_utf8(m).ok()) {
            texts.push(text("memo", memo, g.manip(memo)));
        }
        let chars: Vec<char> = request.chars().collect();
        Ok(GuardReport {
            request: request.to_string(),
            class: answer.class.clone(),
            abstain: answer.abstain,
            confidence: answer.confidence,
            spans: answer
                .spans
                .iter()
                .map(|(slot, (a, b))| GuardSpan {
                    slot: slot.clone(),
                    start: *a as u32,
                    end: *b as u32,
                    text: chars[*a..*b].iter().collect(),
                })
                .collect(),
            fields: checked
                .fields
                .iter()
                .map(|(field, v)| GuardField {
                    field: (*field).to_string(),
                    verdict: match v {
                        ::guard::Verdict::Same => GuardVerdict::Same,
                        ::guard::Verdict::Differs => GuardVerdict::Differs,
                        ::guard::Verdict::NotChecked => GuardVerdict::NotChecked,
                    },
                })
                .collect(),
            request_flags: checked.flags.iter().map(|f| (*f).to_string()).collect(),
            overall: match checked.overall {
                ::guard::Overall::Differs => GuardOverall::Differs,
                ::guard::Overall::Matches => GuardOverall::Matches,
                ::guard::Overall::Partial => GuardOverall::Partial,
            },
            texts,
            instructions: ic_cdk::api::performance_counter(0),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use candid::Principal;

    fn token(id: u8, symbol: &str) -> storage::StoredToken {
        storage::StoredToken {
            ledger: Principal::from_slice(&[id]),
            symbol: symbol.to_string(),
            decimals: 8,
        }
    }

    fn symbols(stored: &[storage::StoredToken]) -> Vec<String> {
        tokens(stored).into_iter().map(|t| t.symbol).collect()
    }

    #[test]
    fn the_guard_reads_each_tracked_tokens_symbol_and_decimals() {
        let read = tokens(&[token(1, "TESTICP")]);
        assert_eq!(read.len(), 1);
        assert_eq!(read[0].ledger, Principal::from_slice(&[1]).to_text());
        assert_eq!((read[0].symbol.as_str(), read[0].decimals), ("TESTICP", 8));
    }

    #[test]
    fn a_token_named_like_another_asset_or_token_is_left_out() {
        assert_eq!(
            symbols(&[token(1, "ICP"), token(2, " Bitcoin "), token(3, "ckBTC")]),
            ["ckBTC"]
        );
        assert_eq!(
            symbols(&[token(1, "USDC"), token(2, "usdc"), token(3, "TESTICP")]),
            ["TESTICP"]
        );
    }
}
