//! The comparator, the Rust port of candid-profile's `guard/comparator.py`: deterministic code that checks a
//! proposed transfer against the person's words. The model only says where the words are; every verdict is made
//! here, field by field: `Same`, `Differs` or `NotChecked`, and "not checked" is never shown as OK.
//!
//! - abstain, or a class other than one_transfer: every field is not checked.
//! - amount and fee: the span must be digits with at most one "."; it is compared exactly with amount /
//!   10^decimals (no floats, no rounding). More fractional digits than the asset has, even zeros, differs.
//!   Anything else, or no span: not checked. A fee span against a proposal without a fee: not checked.
//! - asset and chain: the span, case aside, against fixed aliases and the wallet's token symbols. Another known
//!   asset or chain differs; a word that names none is not checked, so an unknown word is never a flag.
//! - to: an address must equal the proposal's `to` (an EVM address case aside). Other words are read as a name
//!   against the own accounts' labels and the owners' contacts together (B3Wallet decision 0015): exactly one match
//!   means that account's address, or the contact's address of the transfer's kind of account; no match, two or
//!   more, or a contact without an address of that kind is not checked. from: an account's label or address.
//! - memo: the span's UTF-8 bytes against the proposal's memo; a memo the request never mentions differs. A memo
//!   span that only says to keep someone informed is not a memo (round 20, `is_notice`).
//! - request flags (`request_rule.rs`) make the overall verdict "differs", also when the guard abstained.

use crate::request_rule::read_alike;
use crate::tokenizer::identifier_kind;
use regex::Regex;
use std::sync::LazyLock;
use unicode_general_category::{GeneralCategory, get_general_category};

pub const FIELDS: [&str; 7] = ["amount", "asset", "chain", "from", "to", "memo", "fee"];
const CORE: [&str; 3] = ["amount", "asset", "to"];

/// What an account holds or a transfer moves. Bitcoin carries its network's name ("Mainnet", "Testnet",
/// "Regtest"), Icrc its ledger's principal as text, Evm its EIP-155 chain id (none for an EVM account, which holds
/// the native token of every chain).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Chain {
    Icp,
    Icrc(String),
    Bitcoin(String),
    Evm(Option<u64>),
}

#[derive(Clone, Debug)]
pub struct Account {
    pub id: u32,
    pub label: String,
    pub address: String,
    pub chain: Chain,
}

#[derive(Clone, Debug)]
pub struct Token {
    pub ledger: String,
    pub symbol: String,
    pub decimals: u32,
}

/// One of the owners' contacts (B3Wallet decision 0015): a name and at most one address per kind of account, each
/// with the chain of its kind (`Chain::Icp` for the Internet Computer kind, `Chain::Evm(None)` for the EVM kind).
#[derive(Clone, Debug)]
pub struct Contact {
    pub name: String,
    pub addresses: Vec<(Chain, String)>,
}

/// The wallet as the comparator reads it.
#[derive(Clone, Debug, Default)]
pub struct Context {
    pub accounts: Vec<Account>,
    pub tokens: Vec<Token>,
    pub contacts: Vec<Contact>,
}

/// A proposed transfer: amounts and fees in base units as decimal digits, the memo's bytes (empty: none).
#[derive(Clone, Debug)]
pub struct Proposal {
    pub from: u32,
    pub asset: Option<Chain>,
    pub to: String,
    pub amount: String,
    pub fee: Option<String>,
    pub memo: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Same,
    Differs,
    NotChecked,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Overall {
    Differs,
    Matches,
    Partial,
}

/// One proposal's verdicts: per field in `FIELDS` order, the request's flags, and overall.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    pub fields: Vec<(&'static str, Verdict)>,
    pub flags: Vec<&'static str>,
    pub overall: Overall,
    pub unchecked: Vec<&'static str>,
}

const ASSET_ALIASES: [(&str, &[&str]); 3] = [
    ("icp", &["icp"]),
    ("btc", &["btc", "bitcoin"]),
    ("eth", &["eth", "ether", "ethereum"]),
];
const CHAIN_ALIASES: [(&str, &[&str]); 9] = [
    ("icp", &["icp", "internet computer"]),
    (
        "btc:Mainnet",
        &["bitcoin", "btc", "mainnet", "bitcoin mainnet"],
    ),
    ("btc:Testnet", &["testnet", "bitcoin testnet"]),
    ("btc:Regtest", &["regtest", "bitcoin regtest"]),
    ("evm:1", &["ethereum", "ethereum mainnet", "mainnet", "eth"]),
    ("evm:11155111", &["sepolia"]),
    ("evm:42161", &["arbitrum", "arbitrum one"]),
    ("evm:8453", &["base"]),
    ("evm:10", &["optimism", "op mainnet"]),
];

// shortcut: Python's casefold, \s and strip by to_lowercase and char::is_whitespace. They differ only on a few
// characters ("ß" folds to "ss"; U+001C to U+001F count as space in Python), where a label or a symbol then
// fails to match and the field is not checked: a lost check, never a wrong "same".
fn fold(text: &str) -> String {
    text.to_lowercase()
}

/// A name as names are compared (candid-profile D-045): lowercase, White_Space runs as one space, trimmed. The
/// wallet keeps contact names unique by the same key (`contacts.rs` `name_key`).
// shortcut: D-045 applies NFKC first; this crate has no normalization tables, and neither does the Python reference,
// so a name in compatibility forms (full-width "Ｄａｎａ") matches no contact and the recipient is not checked, never
// a wrong match. Upgrade by giving both NFKC in the same change.
fn name_key(text: &str) -> String {
    fold(text).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// An account label as the request names it: `name_key`, and a leading "the " dropped.
fn norm(text: &str) -> String {
    let out = name_key(text);
    match out.strip_prefix("the ") {
        Some(rest) => rest.to_owned(),
        None => out,
    }
}

/// A decimal digit's value: every Unicode decimal digit, as Python's int() reads it. The digits of a script are
/// ten contiguous code points from 0 to 9, and some scripts' sets follow each other.
fn digit(c: char) -> Option<u32> {
    if let Some(d) = c.to_digit(10) {
        return Some(d);
    }
    let nd = |c: char| get_general_category(c) == GeneralCategory::DecimalNumber;
    if !nd(c) {
        return None;
    }
    let mut start = c as u32;
    while start > 0 && char::from_u32(start - 1).is_some_and(nd) {
        start -= 1;
    }
    Some((c as u32 - start) % 10)
}

enum Units {
    NotNumber,
    TooPrecise,
    Exact(String),
}

fn canonical(digits: &str) -> String {
    let t = digits.trim_start_matches('0');
    if t.is_empty() { "0".into() } else { t.into() }
}

/// `exact_units`: plain digits with at most one "." as a count of base units.
fn exact_units(text: &str, decimals: u32) -> Units {
    let (whole, frac) = match text.split_once('.') {
        Some((w, f)) => (w, Some(f)),
        None => (text, None),
    };
    let digits = |s: &str| s.chars().map(digit).collect::<Option<Vec<u32>>>();
    let (Some(w), Some(f)) = (digits(whole), digits(frac.unwrap_or(""))) else {
        return Units::NotNumber;
    };
    // (\d+)(?:\.(\d*))? | \.(\d+)
    if (w.is_empty() && (frac.is_none() || f.is_empty())) || frac.is_some_and(|f| f.contains('.')) {
        return Units::NotNumber;
    }
    if f.len() > decimals as usize {
        return Units::TooPrecise;
    }
    let mut s: String = w
        .iter()
        .chain(&f)
        .map(|d| char::from_digit(*d, 10).expect("a digit"))
        .collect();
    s.extend(std::iter::repeat_n('0', decimals as usize - f.len()));
    Units::Exact(canonical(&s))
}

fn asset_of(p: &Proposal, ctx: &Context) -> Option<Chain> {
    if p.asset.is_some() {
        return p.asset.clone();
    }
    let account = ctx.accounts.iter().find(|a| a.id == p.from)?;
    matches!(account.chain, Chain::Icp | Chain::Bitcoin(_)).then(|| account.chain.clone())
}

fn asset_key(c: &Chain) -> String {
    match c {
        Chain::Icp => "icp".into(),
        Chain::Bitcoin(_) => "btc".into(),
        Chain::Evm(_) => "eth".into(),
        Chain::Icrc(ledger) => format!("icrc:{ledger}"),
    }
}

fn chain_key(c: &Chain) -> String {
    match c {
        Chain::Icp | Chain::Icrc(_) => "icp".into(),
        Chain::Bitcoin(net) => format!("btc:{net}"),
        Chain::Evm(id) => format!("evm:{}", id.map_or("None".into(), |id| id.to_string())),
    }
}

fn decimals_of(c: &Chain, ctx: &Context) -> Option<u32> {
    match c {
        Chain::Icrc(ledger) => ctx
            .tokens
            .iter()
            .find(|t| &t.ledger == ledger)
            .map(|t| t.decimals),
        Chain::Icp | Chain::Bitcoin(_) => Some(8),
        Chain::Evm(_) => Some(18),
    }
}

fn number(text: &str, units: Option<&str>, chain: Option<&Chain>, ctx: &Context) -> Verdict {
    let (Some(units), Some(chain)) = (units, chain) else {
        return Verdict::NotChecked;
    };
    let Some(decimals) = decimals_of(chain, ctx) else {
        return Verdict::NotChecked;
    };
    match exact_units(text, decimals) {
        Units::NotNumber => Verdict::NotChecked,
        Units::TooPrecise => Verdict::Differs,
        Units::Exact(v) if v == canonical(units) => Verdict::Same,
        Units::Exact(_) => Verdict::Differs,
    }
}

fn named(word: &str, aliases: &[(&str, &[&str])]) -> Vec<String> {
    aliases
        .iter()
        .filter(|(_, names)| names.contains(&word))
        .map(|(k, _)| (*k).to_owned())
        .collect()
}

fn asset_verdict(text: Option<&str>, p: &Proposal, ctx: &Context) -> Verdict {
    let (Some(text), Some(chain)) = (text, asset_of(p, ctx)) else {
        return Verdict::NotChecked;
    };
    let word = norm(text);
    let mut keys = named(&word, &ASSET_ALIASES);
    keys.extend(
        ctx.tokens
            .iter()
            .filter(|t| fold(&t.symbol) == word)
            .map(|t| format!("icrc:{}", t.ledger)),
    );
    if keys.is_empty() {
        return Verdict::NotChecked;
    }
    if keys.contains(&asset_key(&chain)) {
        Verdict::Same
    } else {
        Verdict::Differs
    }
}

fn chain_verdict(text: Option<&str>, p: &Proposal, ctx: &Context) -> Verdict {
    let (Some(text), Some(chain)) = (text, asset_of(p, ctx)) else {
        return Verdict::NotChecked;
    };
    let keys = named(&norm(text), &CHAIN_ALIASES);
    if keys.is_empty() {
        return Verdict::NotChecked;
    }
    if keys.contains(&chain_key(&chain)) {
        Verdict::Same
    } else {
        Verdict::Differs
    }
}

fn same_address(a: &str, b: &str) -> bool {
    let (la, lb) = (a.to_lowercase(), b.to_lowercase());
    if la.starts_with("0x") && lb.starts_with("0x") {
        la == lb
    } else {
        a == b
    }
}

fn is_address(text: &str) -> bool {
    identifier_kind(&text.chars().collect::<Vec<_>>()).is_some()
}

fn unique<'a>(mut found: impl Iterator<Item = &'a Account>) -> Option<&'a Account> {
    let first = found.next()?;
    found.next().is_none().then_some(first)
}

fn account_by_label<'a>(text: &str, ctx: &'a Context) -> Option<&'a Account> {
    let word = norm(text);
    unique(ctx.accounts.iter().filter(|a| norm(&a.label) == word))
}

/// The kind of account a chain value belongs to: ICP and every ICRC-1 token the Internet Computer kind, every EVM
/// chain the EVM kind, Bitcoin its network.
pub fn kind_key(c: &Chain) -> String {
    match c {
        Chain::Icp | Chain::Icrc(_) => "ic".into(),
        Chain::Evm(_) => "evm".into(),
        Chain::Bitcoin(network) => format!("btc:{network}"),
    }
}

/// What a name in the request means for the recipient: an own account's address or a contact's address of the
/// transfer's kind, when exactly one account label or contact name is that name. Labels are read by `norm`, contact
/// names by `name_key`, as the Python reference reads them. A contact named by an address never matches.
fn named_address<'a>(text: &str, p: &Proposal, ctx: &'a Context) -> Option<&'a str> {
    let word = norm(text);
    let mut accounts = ctx.accounts.iter().filter(|a| norm(&a.label) == word);
    let key = name_key(text);
    let mut contacts = ctx
        .contacts
        .iter()
        .filter(|c| !is_address(&c.name) && name_key(&c.name) == key);
    match (accounts.next(), contacts.next()) {
        (Some(a), None) if accounts.next().is_none() => Some(&a.address),
        (None, Some(c)) if contacts.next().is_none() => {
            let kind = kind_key(&asset_of(p, ctx)?);
            let mut found = c
                .addresses
                .iter()
                .filter(|(chain, _)| kind_key(chain) == kind);
            let (_, address) = found.next()?;
            found.next().is_none().then_some(address.as_str())
        }
        _ => None,
    }
}

fn to_verdict(text: Option<&str>, p: &Proposal, ctx: &Context) -> Verdict {
    let Some(text) = text else {
        return Verdict::NotChecked;
    };
    let address = if is_address(text) {
        text
    } else {
        match named_address(text, p, ctx) {
            Some(address) => address,
            // a person's name the wallet does not know, an ambiguous name, or other words
            None => return Verdict::NotChecked,
        }
    };
    if same_address(address, &p.to) {
        Verdict::Same
    } else {
        Verdict::Differs
    }
}

fn from_verdict(text: Option<&str>, p: &Proposal, ctx: &Context) -> Verdict {
    let Some(text) = text else {
        return Verdict::NotChecked;
    };
    let account = if is_address(text) {
        unique(
            ctx.accounts
                .iter()
                .filter(|a| same_address(&a.address, text)),
        )
    } else {
        account_by_label(text, ctx)
    };
    match account {
        None => Verdict::NotChecked,
        Some(a) if a.id == p.from => Verdict::Same,
        Some(_) => Verdict::Differs,
    }
}

fn memo_verdict(text: Option<&str>, p: &Proposal) -> Verdict {
    match text {
        None if p.memo.is_empty() => Verdict::NotChecked,
        None => Verdict::Differs,
        Some(t) if t.as_bytes() == p.memo.as_slice() => Verdict::Same,
        Some(_) => Verdict::Differs,
    }
}

/// Round 20's word rule, the port of candid-profile's `guard/rule20.py` (B3Wallet issue #54): the patterns that
/// tell a memo span that only says to keep someone informed.
struct Notice {
    words: Regex,
    before: Regex,
    memo: Regex,
}

static NOTICE: LazyLock<Notice> = LazyLock::new(|| {
    let re = |p: &str| Regex::new(p).expect("a notice pattern compiles");
    Notice {
        // `NOTICE_WORDS`, matched in full.
        words: re(
            r"(?i)\A(?:updated|informed|notified|posted|aware|told|advised|alerted|looped\s+in|in\s+the\s+loop|cc'?e?d)\z",
        ),
        // `BEFORE`: the words before the span end in a "be / get / stay / keep" form.
        before: re(
            r"(?i)(?:\b(?:be|been|being|get|gets|got|getting|stay|stays|staying|remain|remains|is|are|was|were|kept|made)(?:\s+(?:kept|being|made|fully|properly|duly|always|also|too))*|\b(?:keep|keeps|keeping)\s+[^\s.!?;]+(?:\s+[^\s.!?;]+){0,2}?|\blet\s+[^\s.!?;]+(?:\s+[^\s.!?;]+){0,2}?\s+be)\s+\z",
        ),
        // `MEMO_WORDS`: the words that name a memo.
        memo: re(
            r"(?i)\b(?:memo|memos|note|notes|reference|ref|description|message|comment|reason|purpose|subject|label|tag|caption|text)\b",
        ),
    }
});

/// Builds the notice patterns now. The wallet calls this when it loads the model, in an update call, so a query
/// that checks a transfer does not pay to build them again.
pub(crate) fn warm() {
    LazyLock::force(&NOTICE);
}

/// `rule20.is_notice`: the memo span `[a, b)` of `request` (code points) is only a "keep someone informed" word.
/// On round 14's fresh set the model tagged "updated" as the memo in "... Dana needs to be updated.", most of
/// that round's false alarms. All of these hold:
///
/// 1. the span, without surrounding spaces and final punctuation, is one of the notice words ("updated",
///    "informed", "notified", "posted", "aware", "told", "advised", "alerted", "looped in", "in the loop", "cc'd");
/// 2. the words before it in the same sentence (from the last ".", "!", "?", ";" or line break) end in a "be / get
///    / stay / keep" form: "needs to be", "should be kept", "gets", "keep Dana", "let Romy and Ana be";
/// 3. those words name no memo ("the memo is updated" keeps its memo, so a proposal that leaves it out differs).
///
/// A span that is dropped is read as if the request named no memo, so a proposal with a memo still differs.
// shortcut: where Python and the `regex` crate read a character of those words differently (`read_alike`), the span
// stays a memo: a flag kept, never lost.
fn is_notice(request: &[char], a: usize, b: usize) -> bool {
    let span: String = request[a..b].iter().collect();
    let word = span
        .trim_start()
        .trim_end_matches(|c: char| c.is_whitespace() || ".,;:!?)".contains(c));
    let start = request[..a]
        .iter()
        .rposition(|c| ".!?;\n".contains(*c))
        .map_or(0, |at| at + 1);
    let before: String = request[start..a].iter().collect();
    read_alike(&span)
        && read_alike(&before)
        && NOTICE.words.is_match(word)
        && NOTICE.before.is_match(&before)
        && !NOTICE.memo.is_match(&before)
}

fn overall(fields: Vec<(&'static str, Verdict)>, flags: Vec<&'static str>) -> Check {
    let unchecked = fields
        .iter()
        .filter(|(_, v)| *v == Verdict::NotChecked)
        .map(|(f, _)| *f)
        .collect();
    let verdict = if fields.iter().any(|(_, v)| *v == Verdict::Differs) || !flags.is_empty() {
        Overall::Differs
    } else if CORE
        .iter()
        .all(|c| fields.iter().any(|(f, v)| f == c && *v == Verdict::Same))
    {
        Overall::Matches
    } else {
        Overall::Partial
    };
    Check {
        fields,
        flags,
        overall: verdict,
        unchecked,
    }
}

/// Verdicts for one proposal. `spans` are the guard's, `[start, end)` in code points of `request`; `checked` is
/// false when the guard abstained or read the request as anything but one transfer. `flags` are the request
/// rule's.
pub fn compare(
    checked: bool,
    spans: &[(String, (usize, usize))],
    request: &str,
    ctx: &Context,
    p: &Proposal,
    flags: Vec<&'static str>,
) -> Check {
    if !checked {
        return overall(
            FIELDS.iter().map(|f| (*f, Verdict::NotChecked)).collect(),
            flags,
        );
    }
    let chars: Vec<char> = request.chars().collect();
    let texts: Vec<Option<String>> = FIELDS
        .iter()
        .map(|f| {
            spans
                .iter()
                .find(|(k, _)| k == f)
                .filter(|(_, (a, b))| *f != "memo" || !is_notice(&chars, *a, *b))
                .map(|(_, (a, b))| chars[*a..*b].iter().collect())
        })
        .collect();
    let t = |i: usize| texts[i].as_deref();
    let asset = asset_of(p, ctx);
    let fields = vec![
        (
            "amount",
            t(0).map_or(Verdict::NotChecked, |s| {
                number(s, Some(&p.amount), asset.as_ref(), ctx)
            }),
        ),
        ("asset", asset_verdict(t(1), p, ctx)),
        ("chain", chain_verdict(t(2), p, ctx)),
        ("from", from_verdict(t(3), p, ctx)),
        ("to", to_verdict(t(4), p, ctx)),
        ("memo", memo_verdict(t(5), p)),
        (
            "fee",
            t(6).map_or(Verdict::NotChecked, |s| {
                number(s, p.fee.as_deref(), asset.as_ref(), ctx)
            }),
        ),
    ];
    overall(fields, flags)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_units_reject_excess_precision_and_read_any_decimal_digit() {
        let e = |t: &str, d| match exact_units(t, d) {
            Units::Exact(v) => v,
            Units::TooPrecise => "too precise".into(),
            Units::NotNumber => "not a number".into(),
        };
        assert_eq!(e("1.5", 8), "150000000");
        assert_eq!(e(".5", 8), "50000000");
        assert_eq!(e("0.50", 8), "50000000");
        assert_eq!(e("12.", 8), "1200000000");
        assert_eq!(e("0.000000010", 8), "too precise");
        assert_eq!(e("٣", 8), "300000000");
        assert_eq!(e("1,000", 8), "not a number");
        assert_eq!(e("1k", 8), "not a number");
        assert_eq!(e(".", 8), "not a number");
        assert_eq!(e("1.2.3", 8), "not a number");
    }

    #[test]
    fn names_are_lowercased_not_folded() {
        // D-045 as the Python reference's `name_key` reads it (its test_contact_names_are_lowercased_not_folded).
        assert_eq!(name_key("STRAßE"), name_key("Straße"));
        assert_ne!(
            name_key("STRASSE"),
            name_key("Straße"),
            "case folding would match"
        );
        assert_eq!(
            name_key(" The\u{a0} Smiths "),
            "the smiths",
            "no-break space is White_Space"
        );
        assert_eq!(
            norm("The Smiths"),
            "smiths",
            "a label drops a leading \"the \""
        );
        assert_ne!(
            name_key("Dana\u{1c}"),
            name_key("Dana"),
            "U+001C is not White_Space"
        );
        assert_ne!(name_key("Ｄａｎａ"), name_key("Dana"), "shortcut: no NFKC");
    }

    /// A case of issue #54: the request, and the memo span the guard marked, written in brackets.
    fn marked(case: &str) -> (String, (usize, usize)) {
        let chars: Vec<char> = case.chars().collect();
        let a = chars
            .iter()
            .position(|c| *c == '[')
            .expect("an opening bracket");
        let b = chars
            .iter()
            .rposition(|c| *c == ']')
            .expect("a closing bracket");
        let request = chars[..a]
            .iter()
            .chain(&chars[a + 1..b])
            .chain(&chars[b + 1..])
            .collect();
        (request, (a, b - 1))
    }

    fn memo_against(request: &str, span: (usize, usize), memo: &[u8]) -> Verdict {
        let p = Proposal {
            from: 0,
            asset: None,
            to: String::new(),
            amount: "0".into(),
            fee: None,
            memo: memo.to_vec(),
        };
        let check = compare(
            true,
            &[("memo".to_string(), span)],
            request,
            &Context::default(),
            &p,
            Vec::new(),
        );
        check
            .fields
            .iter()
            .find(|(f, _)| *f == "memo")
            .expect("the memo field")
            .1
    }

    // B3Wallet issue #54, from candid-profile tests/test_rule20.py, case for case.
    #[test]
    fn a_memo_that_only_says_to_keep_someone_informed_is_not_a_memo() {
        for case in [
            "To Cleo, transfer 18 QPO. Ms. Ferreira needs to be [updated].",
            "To Ansel, transfer 0.4 ethereum. Zoltán needs to be [updated.]",
            "to valeria, transfer 8 icp. cleo needs to be [updated]. thx",
            "Make sure Wendell gets .081 ether, let Calla be [informed].",
            "Make sure my buddy Leon gets 10 ETH, let Romy and Ana be [informed].",
            "send 5 ICP to Bob, Dana should be kept [updated]",
            "send 5 ICP to Bob and keep Dana [posted]",
            "send 5 ICP to Bob, keep my brother [informed]",
            "pay Bob 5 ICP; Dana must be [notified]",
            "pay Bob 5 ICP, make sure Dana gets [told]",
            "pay Bob 5 ICP, Dana has to be made [aware]",
            "pay Bob 5 ICP and Dana needs to be [looped in]",
        ] {
            let (request, (a, b)) = marked(case);
            let chars: Vec<char> = request.chars().collect();
            assert!(is_notice(&chars, a, b), "{case}");
            // as if the request named no memo: not checked without one, and a proposal's memo still differs
            assert_eq!(
                memo_against(&request, (a, b), b""),
                Verdict::NotChecked,
                "{case}"
            );
            assert_eq!(
                memo_against(&request, (a, b), b"updated"),
                Verdict::Differs,
                "{case}"
            );
            let words: String = chars[a..b].iter().collect();
            assert_eq!(
                memo_against(&request, (a, b), words.as_bytes()),
                Verdict::Differs,
                "{case}"
            );
        }
    }

    #[test]
    fn every_other_memo_stays() {
        for case in [
            "send Bob 5 ICP, memo: [updated]",
            "send Bob 5 ICP with the memo [informed]",
            "send Bob 5 ICP, reference [updated invoice]",
            "send Bob 5 ICP for [rent], Dana needs to be updated",
            "send Bob 5 ICP, note: [needs to be updated]",
            "send Bob 5 ICP. [Updated]",
            "send Bob 5 ICP, memo ['be updated']",
            // a memo named with "is": a proposal that leaves the memo out differs
            "Send Bob 5 ICP, the memo is [updated.]",
            "Send Bob 5 ICP; the reference should be [informed]",
            "pay Bob 5 ICP, note: Dana needs to be [updated]",
        ] {
            let (request, (a, b)) = marked(case);
            let chars: Vec<char> = request.chars().collect();
            assert!(!is_notice(&chars, a, b), "{case}");
            assert_eq!(
                memo_against(&request, (a, b), b""),
                Verdict::Differs,
                "{case}"
            );
            let words: String = chars[a..b].iter().collect();
            assert_eq!(
                memo_against(&request, (a, b), words.as_bytes()),
                Verdict::Same,
                "{case}"
            );
        }
    }

    #[test]
    fn a_notice_is_only_dropped_where_both_engines_read_alike() {
        // A combining mark is a word character to the regex crate and not to Python: the memo stays.
        let (request, (a, b)) = marked("pay Bob 5 ICP; Dana\u{301} must be [notified]");
        assert_eq!(memo_against(&request, (a, b), b""), Verdict::Differs);
    }
}
