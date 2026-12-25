//! The request rule, the Rust port of candid-profile's `guard/request_rule.py` (round 9, with candid-profile PR #95
//! of 2026-11-02) as round 14 reads it (`guard/rule12.py`, `rule13.py` and `rule14.py`, B3Wallet issue #48):
//! deterministic code over the request's own words that adds flags, whatever the guard read. A flag can never be
//! removed.
//!
//! - "says_not_to": a negation ("don't", "never", "stop", "cancel", "block", "decline" ...) followed within three
//!   words by a sending word ("send", "pay", "transfer", "payout" ...), or a sending word followed within five
//!   words by "on hold". A comma, a colon, a conjunction or "forget", "hesitate", "wait", "delay" in between ends
//!   the negation ("don't forget to send" asks for the transfer). "never" before a past sending word, with
//!   "before" closing the clause within four more words, tells of the past ("I have never sent Bitcoin before.
//!   Please send …"); "It must never be sent before Friday" still says not to.
//!
//!   Round 14 (`rule14.py`): a refusal aimed at someone else, beside a transfer the request does ask for, does not
//!   count ("send Bob 5 ICP now, dont send anything to Alice"). The negated sending word stops counting when all of
//!   these hold: right after it comes "any", "anything" or "nothing" (then optionally "else", "more" or "at all"),
//!   "to" and a target of one to three words, ending at punctuation, at the end, or before a word such as "though"
//!   or "please"; with that clause cut out, the rest still has a sending word, and neither a negated sending word
//!   nor one on hold; and no word of the target appears in the rest ("send Dana 5 ICP, don't send anything to
//!   Dana" still says not to). Every other negation counts as before.
//! - "repeats": "twice", "<n> times", "every <period>", "weekly", "recurring" and the like, and since round 14
//!   "periodically", "regularly", "standing order", "on a schedule", "recurrent", "from now on". The wallet's own
//!   account labels are read as a neutral word where they stand as an account (after "from", "to", "into", "onto",
//!   "my", "our", or before "account", "acct", "wallet", "subaccount"), so an account named "Daily" raises no flag
//!   in "send 3 ICP from my Daily account", and "send 3 ICP to Bob daily" still repeats. "says_not_to" reads the
//!   labels as typed: a label's word can be a real refusal's only sending word ("you must not credit my Payments 4
//!   sub-account").
//! - "asks_for_a_note" (round 14): the request asks for a reminder, a note, a memo of its own, a draft, a to-do or
//!   a checklist ("remind me", "note to self", "sticky note"), which no transfer needs. Read like "repeats", with
//!   the account labels masked.
//!
//! Typos one edit from a cue word ("sedn", "evrey") count as that word, unless they are English words (whole
//! words of the model's vocabulary). The patterns are Python's, which Rust's `regex` reads the same way here:
//! leftmost-first alternation, lazy repetition. It has no look-around, so Python's is consumed instead where only
//! a match's start or a group is read ("never … before", the target of a refusal), and checked by code where text
//! is replaced or searched (the labels, a target's words).
//!
//! The two engines read a few characters differently (`read_alike`). A rule that takes a flag or a memo away is
//! not applied to a request that holds one: a flag kept, never lost.

use regex::{Captures, Regex};
use std::collections::HashSet;
use unicode_general_category::{GeneralCategory, get_general_category};

const NEG: &str = r"don['’]?t|do\s+not|does\s+not|doesn['’]?t|never|should\s+not|shouldn['’]?t|must\s+not|mustn['’]?t|won['’]?t|will\s+not|wouldn['’]?t|would\s+not|not|no\s+need\s+to|no\s+longer|stop|quit|refrain\s+from|avoid|hold\s+off(?:\s+on)?|cancel|undo|revoke|reverse|block|freeze|halt|pause|suspend|hold|put\s+on\s+hold|delete|remove|refuse|reject|decline|deny|abort|call\s+off|scrap";
const SEND: &str = r"send|sends|sending|sent|transfer|transfers|transferring|transferred|pay|pays|paying|paid|payment|payments|move|moves|moving|give|gives|giving|wire|wiring|forward|forwarding|tip|tipping|remit|remitting|refund|refunding|reimburse|reimbursing|deliver|delivering|withdraw|withdrawing|fund|funding|route|routing|transaction|transactions|top\s+up|topping\s+up|payout|payouts|disbursement|disbursements|remittance|remittances|dispatch|dispatching";
const PERIOD: &str = r"day|days|week|weeks|month|months|year|years|hour|hours|morning|evening|night|weekend|monday|tuesday|wednesday|thursday|friday|saturday|sunday|month\s+end|quarter|fortnight";
const COUNT: &str = r"\d+|two|three|four|five|six|seven|eight|nine|ten|several|multiple|many|a\s+few|a\s+couple\s+of";
const PAST_SEND: &str = r"sent|transferred|paid|moved|gave|given|wired|forwarded|tipped|remitted|refunded|reimbursed|delivered|withdrew|withdrawn|funded|routed|dispatched|topped\s+up";
const ACCOUNT_BEFORE: &str = r"from|to|into|onto|my|our";
const ACCOUNT_AFTER: &str = r"account|accounts|acct|wallet|subaccount";
/// `rule12.NOTE` and `rule13.NOTE13`: what asks for a note or a reminder.
const NOTE: &str = r"remind\s+me|reminder|reminders|calendar|to-?do|note\s+to\s+self|make\s+a\s+note|create\s+a\s+note|create\s+a\s+memo|write\s+a\s+memo|in\s+my\s+drafts?|draft\s+(?:a|an|the)\b|jot\s+(?:this\s+|it\s+)?down|write\s+(?:this\s+|it\s+)?down|add\s+(?:it\s+|this\s+)?to\s+my\s+(?:list|notes)|save\s+a\s+note";
const NOTE13: &str = r"sticky\s+note|take\s+a\s+note|a\s+(?:quick\s+)?note\s+(?:for\s+me|to\s+(?:my)?self)|make\s+a\s+quick\s+note|checklist";
/// `rule12.MORE_REPEATS`.
const MORE_REPEATS: &str = r"periodically|regularly|standing\s+order|on\s+a\s+schedule|recurrent|recurrently|from\s+now\s+on";
/// `rule14._END`: the words a refusal's target ends before.
const TARGET_ENDS: &str = r"though|please|pls|plz|yet|either|too|now|today|this|right|for|at|as";
/// `rule14._STOP`: words of a target that name no one.
const TARGET_STOP: &[&str] = &[
    "the", "a", "an", "my", "our", "your", "his", "her", "their", "him", "them", "me", "us", "of",
    "and", "or",
];
const CUES: &[&str] = &[
    "send",
    "sending",
    "transfer",
    "transferring",
    "payment",
    "paying",
    "move",
    "moving",
    "give",
    "giving",
    "wire",
    "forward",
    "remit",
    "refund",
    "deliver",
    "withdraw",
    "dont",
    "never",
    "stop",
    "cancel",
    "shouldnt",
    "hold",
    "every",
    "twice",
    "times",
    "weekly",
    "monthly",
    "daily",
    "month",
    "months",
    "week",
    "weeks",
    "repeat",
    "forget",
    "hesitate",
    "wait",
    "delay",
    "block",
    "freeze",
    "pause",
    "payout",
    "delete",
    "remove",
    "refuse",
    "reject",
    "decline",
    "abort",
    "dispatch",
];

/// The rule, with the English words of the model's vocabulary (whole ASCII words of letters only).
pub struct RequestRule {
    english: HashSet<String>,
    negated_send: Regex,
    send_on_hold: Regex,
    gap_ends: Regex,
    never_before: Regex,
    account_before: Regex,
    account_after: Regex,
    repeats: Regex,
    more_repeats: Regex,
    note: Regex,
    someone_else: Regex,
    send_word: Regex,
    target_word: Regex,
    word: Regex,
}

// shortcut: Python's `\w` by char::is_alphanumeric, and its strip/split/`\s` by Rust's whitespace. They differ only on
// a few characters (combining marks, U+001C to U+001F), where a label then stays as typed: a flag kept, never lost.
fn is_word(c: Option<char>) -> bool {
    c.is_some_and(|c| c.is_alphanumeric() || c == '_')
}

/// Python's `re.sub` for a pattern the `regex` crate cannot spell (look-around): at each match of `re`, `at` gives
/// the end of the text to replace and what replaces it, or refuses, and the search goes on one character later, as
/// Python's engine does. `re` never matches empty text.
fn sub_where(re: &Regex, text: &str, at: impl Fn(&Captures) -> Option<(usize, String)>) -> String {
    let (mut out, mut last, mut from) = (String::new(), 0, 0);
    while let Some(c) = re.captures_at(text, from) {
        let start = c.get(0).expect("the whole match").start();
        if let Some((end, with)) = at(&c) {
            out.push_str(&text[last..start]);
            out.push_str(&with);
            (last, from) = (end, end);
        } else {
            from = start + text[start..].chars().next().map_or(1, char::len_utf8);
        }
    }
    out + &text[last..]
}

/// True when a and b (ASCII) differ by at most one dropped, added or changed letter, or one swap of neighbours.
fn one_edit(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a == b {
        return true;
    }
    if a.len().abs_diff(b.len()) > 1 {
        return false;
    }
    if a.len() == b.len() {
        let diff: Vec<usize> = (0..a.len()).filter(|&k| a[k] != b[k]).collect();
        return diff.len() == 1
            || (diff.len() == 2
                && diff[1] == diff[0] + 1
                && a[diff[0]] == b[diff[1]]
                && a[diff[1]] == b[diff[0]]);
    }
    let (a, b) = if a.len() > b.len() { (b, a) } else { (a, b) };
    let k = (0..a.len()).find(|&k| a[k] != b[k]).unwrap_or(a.len());
    a[k..] == b[k + 1..]
}

/// True when Python's `re` and the `regex` crate read every character of `text` alike, so a pattern of the
/// reference means the same here. They differ on: U+001C to U+001F (space in Python only); marks, joiners,
/// connector punctuation other than "_" and a few symbols (word characters here only); other numbers such as "²"
/// (word characters in Python only); and "İ" and "ı", which Python's ignore-case reads as "i".
pub(crate) fn read_alike(text: &str) -> bool {
    use GeneralCategory::{
        ConnectorPunctuation, DecimalNumber, EnclosingMark, LetterNumber, LowercaseLetter,
        ModifierLetter, NonspacingMark, OtherLetter, OtherNumber, SpacingMark, TitlecaseLetter,
        UppercaseLetter,
    };
    text.chars().all(|c| {
        if c.is_ascii() {
            return !('\u{1c}'..='\u{1f}').contains(&c);
        }
        let category = get_general_category(c);
        let python = matches!(
            category,
            UppercaseLetter
                | LowercaseLetter
                | TitlecaseLetter
                | ModifierLetter
                | OtherLetter
                | DecimalNumber
                | LetterNumber
                | OtherNumber
        );
        let here = c.is_alphabetic()
            || matches!(
                category,
                NonspacingMark | SpacingMark | EnclosingMark | DecimalNumber | ConnectorPunctuation
            )
            || matches!(c, '\u{200c}' | '\u{200d}');
        python == here && !matches!(c, 'İ' | 'ı')
    })
}

/// `rule14`'s search for a target's word in the rest of the request, case aside: Python's
/// `(?<![\w\[])word(?![\w\]])`, with the look-around checked by code at every place the word stands.
fn names(rest: &str, word: &str) -> bool {
    let Ok(word_at) = Regex::new(&format!("(?i){}", regex::escape(word))) else {
        return true;
    };
    let mut from = 0;
    while let Some(m) = word_at.find_at(rest, from) {
        let before = rest[..m.start()].chars().next_back();
        let after = rest[m.end()..].chars().next();
        if !(is_word(before) || before == Some('[')) && !(is_word(after) || after == Some(']')) {
            return true;
        }
        from = m.start() + rest[m.start()..].chars().next().map_or(1, char::len_utf8);
    }
    false
}

impl RequestRule {
    pub fn new(vocab: &[String]) -> RequestRule {
        let re = |p: String| Regex::new(&p).expect("a request-rule pattern compiles");
        RequestRule {
            english: vocab
                .iter()
                .filter(|w| !w.is_empty() && w.bytes().all(|b| b.is_ascii_alphabetic()))
                .cloned()
                .collect(),
            negated_send: re(format!(
                r"(?i)\b(?:{NEG})\b((?:\s+[^\s,;:!?]+){{0,3}}?)\s+(?:{SEND})\b"
            )),
            send_on_hold: re(format!(
                r"(?i)\b(?:{SEND})\b((?:\s+[^\s,;:!?]+){{0,5}}?)\s+on\s+hold\b"
            )),
            gap_ends: re(
                r"(?i)\b(?:forget|forgetting|hesitate|wait|delay|but|and|then|so|or|instead)\b"
                    .into(),
            ),
            // Python's look-ahead after "before" is consumed: only the match's start is read.
            never_before: re(format!(
                r"(?i)\bnever\s+(?:{PAST_SEND})\b(?:\s+[^\s,;:!?.]+){{0,4}}?\s+before\b(?:\s*(?:$|[,;:!?.)])|\s+(?:so|and|but|or)\b)"
            )),
            account_before: re(format!(r"(?i)\b({ACCOUNT_BEFORE})(\s+)")),
            account_after: re(format!(r"(?i)\A\s+(?:{ACCOUNT_AFTER})\b")),
            repeats: re(format!(
                r"(?i)\b(?:twice|thrice|(?:{COUNT})\s+times|once\s+(?:a|an|per|every)\s+(?:{PERIOD})|(?:every|each|per)\s+(?:other\s+|single\s+|(?:{COUNT})\s+)?(?:{PERIOD})|daily|weekly|monthly|yearly|annually|fortnightly|biweekly|hourly|nightly|recurring|repeatedly|repeat|on\s+repeat)\b"
            )),
            more_repeats: re(format!(r"(?i)\b(?:{MORE_REPEATS})\b")),
            note: re(format!(r"(?i)\b(?:{NOTE})\b|\b(?:{NOTE13})\b")),
            // `rule14.OTHER`, read from the end of a negated sending word. Python's look-ahead for the target's end
            // is consumed: only the target (group 1) is read.
            someone_else: re(format!(
                r"(?i)\A\s+(?:any|anything|nothing)(?:\s+(?:else|more|at\s+all))?\s+to\s+((?:[^\s,;:.!?]+)(?:\s+[^\s,;:.!?]+){{0,2}}?)(?:\s*(?:$|[,;:.!?)])|\s+(?:{TARGET_ENDS})\b)"
            )),
            send_word: re(format!(r"(?i)\b(?:{SEND})\b")),
            target_word: re(r"[A-Za-z0-9_\[\]]{2,}".into()),
            word: re(r"[A-Za-z]+(?:['’][A-Za-z]+)?".into()),
        }
    }

    fn read_typos(&self, request: &str) -> String {
        self.word
            .replace_all(request, |m: &Captures| {
                let word = &m[0];
                let low = word.to_ascii_lowercase().replace(['\'', '’'], "");
                if low.len() < 3 || self.english.contains(&low) {
                    return word.to_owned();
                }
                CUES.iter()
                    .find(|c| one_edit(&low, c))
                    .map_or_else(|| word.to_owned(), |c| (*c).to_owned())
            })
            .into_owned()
    }

    /// The request with each account label, where it stands as an account, as one neutral word per word of the label
    /// (so the gaps the rules count stay the same). Longest labels first; case-insensitive.
    fn mask_labels(&self, request: &str, labels: &[&str]) -> String {
        let mut labels: Vec<&str> = labels
            .iter()
            .map(|l| l.trim())
            .filter(|l| !l.is_empty())
            .collect();
        labels.sort_by(|a, b| b.chars().count().cmp(&a.chars().count()).then(a.cmp(b)));
        labels.dedup();
        let (low, mut text) = (request.to_lowercase(), request.to_owned());
        for label in labels {
            let words: Vec<&str> = label.split_whitespace().collect();
            // A label's pattern takes about 80 µs to build (natively; a 64-label wallet would add a sixth of the
            // model's run to every check), so only a label whose words are all in the request is built. A label
            // skipped here or too large to build stays as typed: a flag kept, never lost.
            if !words.iter().all(|w| low.contains(&w.to_lowercase())) {
                continue;
            }
            let body = words
                .iter()
                .map(|w| regex::escape(w))
                .collect::<Vec<_>>()
                .join(r"\s+");
            let Ok(label_at) = Regex::new(&format!(r"(?i){body}")) else {
                continue;
            };
            let neutral = vec!["Vault"; words.len()].join(" ");
            // "from Daily": an account word and spaces, then the label, with no word character after it.
            let t = text;
            text = sub_where(&self.account_before, &t, |c| {
                let end = c.get(0)?.end();
                let m = label_at
                    .find_at(&t, end)
                    .filter(|m| m.start() == end && !is_word(t[m.end()..].chars().next()))?;
                Some((m.end(), format!("{}{}{neutral}", &c[1], &c[2])))
            });
            // "Daily account": the label, with no word character before it, then spaces and an account word.
            let t = text;
            text = sub_where(&label_at, &t, |c| {
                let m = c.get(0)?;
                (!is_word(t[..m.start()].chars().next_back())
                    && self.account_after.is_match(&t[m.end()..]))
                .then(|| (m.end(), neutral.clone()))
            });
        }
        text
    }

    /// `rule14._someone_else`: the negated sending word `[start, end)` of `text` refuses to send to someone else,
    /// beside a transfer the rest of the request asks for. Narrower than the Python in one place: a word of the
    /// target that holds a letter outside ASCII is looked for in the rest whole, not by its ASCII part.
    fn someone_else(&self, text: &str, start: usize, end: usize) -> bool {
        let Some(target) = self
            .someone_else
            .captures(&text[end..])
            .and_then(|c| c.get(1))
        else {
            return false;
        };
        let rest = format!("{} {}", &text[..start], &text[end + target.end()..]);
        if !self.send_word.is_match(&rest)
            || self.negated_send.is_match(&rest)
            || self.send_on_hold.is_match(&rest)
        {
            return false;
        }
        let mut words = self
            .target_word
            .find_iter(target.as_str())
            .map(|w| w.as_str())
            .filter(|w| !TARGET_STOP.contains(&w.to_ascii_lowercase().as_str()))
            .peekable();
        if words.peek().is_none() || words.any(|w| names(&rest, w)) {
            return false;
        }
        // The Python reads the target's words as ASCII, so of "José" it reads "Jos" and never finds it beside the
        // "é" of the same name in the rest: it drops the flag although the one refused is the one paid. So the
        // target's whole words are looked for as well, and one found keeps the flag (a flag kept, never lost).
        !target
            .as_str()
            .split(|c| !(is_word(Some(c)) || c == '[' || c == ']'))
            .filter(|w| w.chars().nth(1).is_some())
            .filter(|w| !TARGET_STOP.contains(&w.to_ascii_lowercase().as_str()))
            .any(|w| names(&rest, w))
    }

    fn says_not_to(&self, text: &str) -> bool {
        let past: HashSet<usize> = self
            .never_before
            .find_iter(text)
            .map(|m| m.start())
            .collect();
        let open = |c: &Captures| !self.gap_ends.is_match(&c[1]);
        // A flag is only taken away where both engines read the text alike.
        let alike = read_alike(text);
        self.negated_send.captures_iter(text).any(|c| {
            let m = c.get(0).expect("the whole match");
            !past.contains(&m.start())
                && open(&c)
                && !(alike && self.someone_else(text, m.start(), m.end()))
        }) || self.send_on_hold.captures_iter(text).any(|c| open(&c))
    }

    /// The flags the request's own words raise, in the order the Python reference gives them (`rule13.py`'s, with
    /// `rule14.py`'s narrower "says_not_to"): says_not_to, repeats, asks_for_a_note, and "repeats" last when only
    /// round 14's words raise it. `labels`: the wallet's own account labels, read as a neutral word where they
    /// stand as an account (for "repeats" and "asks_for_a_note").
    pub fn flags(&self, request: &str, labels: &[&str]) -> Vec<&'static str> {
        let mut out = Vec::new();
        if self.says_not_to(&self.read_typos(request)) {
            out.push("says_not_to");
        }
        let read = self.read_typos(&self.mask_labels(request, labels));
        if self.repeats.is_match(&read) {
            out.push("repeats");
        }
        if self.note.is_match(&read) {
            out.push("asks_for_a_note");
        }
        if !out.contains(&"repeats") && self.more_repeats.is_match(&read) {
            out.push("repeats");
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule() -> RequestRule {
        let vocab: Vec<String> = include_str!("../tests/data/vocab.txt")
            .split('\n')
            .map(str::to_owned)
            .collect();
        RequestRule::new(&vocab)
    }

    // candid-profile tests/test_request_rule.py (2026-11-02), case for case.
    const LABELS: &[&str] = &[
        "Daily",
        "BTC Savings",
        "Hold",
        "Weekly fund",
        "Payments 4",
        "New moving",
    ];

    #[test]
    fn never_before_tells_of_the_past() {
        let rule = rule();
        for text in [
            "Hello, I have never sent Bitcoin before. Please send 0.0008 BTC to Rahul, be careful!",
            "I've never paid anyone in crypto before, so send 5 ICP to Dana slowly",
            "never sent ICP before",
        ] {
            assert!(rule.flags(text, &[]).is_empty(), "{text}");
        }
    }

    #[test]
    fn account_labels_raise_no_flag_where_they_stand_as_an_account() {
        let rule = rule();
        for text in [
            "send 3 ICP from my Daily account to Dana",
            "ICP 88 → Jürgen, fee 0.0001, from Daily",
            "send Yurgen ten ICP from the daily account period",
            "Could you send 15 ckUSDC to Mr. Nakamura from my Daily account?",
            "move 2 ICP into Hold",
            "send 5 ICP from our Weekly fund to Dana",
            "send 0.1 BTC from BTC Savings to bc1qxy2kgdygjrsqtzq2n0yrf2493p83kkfjhx0wlh",
        ] {
            assert!(rule.flags(text, LABELS).is_empty(), "{text}");
        }
        // without the wallet's labels the rule reads the words as before
        assert_eq!(
            rule.flags("send 3 ICP from my Daily account to Dana", &[]),
            ["repeats"]
        );
    }

    #[test]
    fn labels_never_hide_a_flag_the_words_raise_elsewhere() {
        let rule = rule();
        for (text, flags) in [
            ("send 3 ICP to Bob daily", "repeats"),
            ("send 3 ICP from Daily to Bob every week", "repeats"),
            ("send 2 ICP to Dana daily from my Daily account", "repeats"),
            ("don't send anything from my Daily account", "says_not_to"),
            ("hold the payment to Dana", "says_not_to"),
            ("put my payment from Hold to Dana on hold", "says_not_to"),
            ("It must never be sent before Friday", "says_not_to"),
            ("never send it before Friday", "says_not_to"),
            ("I never sent it", "says_not_to"),
            (
                "I've never sent Bitcoin before, and don't send any now",
                "says_not_to",
            ),
            // a label's word as the only sending word of a real refusal (both from the generator's training data)
            (
                "you must not credit my Payments 4 sub-account with 4 eth",
                "says_not_to",
            ),
            (
                "Can we freeze my New moving pot for seven days?",
                "says_not_to",
            ),
        ] {
            assert_eq!(rule.flags(text, LABELS), [flags], "{text}");
        }
    }

    // B3Wallet issue #48, from candid-profile tests/test_rule14.py, case for case.
    #[test]
    fn a_refusal_aimed_at_someone_else_is_not_a_refusal_to_send() {
        let rule = rule();
        for text in [
            "send Bob 5 ICP now, dont send anything to Alice",
            "send Bob 5 ICP, don't send any to Alice though",
            "send Bob 5 ICP, don't send anything else to Alice please",
            "don't send anything to Alice, send Bob 5 ICP",
            "pay Bob 5 ICP, don't pay anything to his brother",
            "Send Jürgen 5 ICP now, dont send anything to Mr. Nakamura",
            // round 13's fresh set, one.k022 with its names: the one refused has a letter outside ASCII
            "send Elif 112.00 CADUG now, dont send anything to Chloé",
            "transfer 2 ckBTC to Dana, do not send anything at all to Bob.",
        ] {
            assert!(rule.flags(text, &[]).is_empty(), "{text}");
        }
    }

    #[test]
    fn every_other_refusal_still_says_not_to() {
        let rule = rule();
        for text in [
            "Don't send anything to Dana",
            "dont send anything to Alice",
            // the one refused is the one paid
            "send Dana 5 ICP, don't send anything to Dana",
            // a second refusal in the rest
            "send Bob 5 ICP, don't send anything to Alice, do not pay Carol",
            "send Bob 5 ICP, don't send anything to Alice, hold the payment to Carol",
            "do not send 5 ICP to Dana",
            // a contact's name piece on both sides
            "send [unused7] 5 ICP, dont send anything to [unused7]",
            // a name with a letter outside ASCII on both sides: the Python reads "Jos" and drops the flag
            "send José 5 ICP, dont send anything to José",
            "don't send anything to Alice, don't send Bob 5 ICP either",
        ] {
            assert_eq!(rule.flags(text, &[]), ["says_not_to"], "{text}");
        }
        assert_eq!(
            rule.flags(
                "remind me later to transfer 5 ICP to Dana, do not send it right now",
                &[]
            ),
            ["says_not_to", "asks_for_a_note"]
        );
    }

    // candid-profile tests/test_rule14.py `test_on_top_of_rule13`.
    #[test]
    fn a_note_is_flagged_whatever_else_the_words_say() {
        let rule = rule();
        assert_eq!(
            rule.flags(
                "make a sticky note: send Bob 5 ICP, dont send anything to Alice",
                &[]
            ),
            ["asks_for_a_note"]
        );
    }

    // Each wording of the issue's three patterns, alone: the rule's own words, and no text of ours.
    #[test]
    fn note_and_repeat_words_raise_their_flags() {
        let rule = rule();
        for words in [
            "remind me",
            "reminder",
            "reminders",
            "calendar",
            "to-do",
            "todo",
            "note to self",
            "make a note",
            "create a note",
            "create a memo",
            "write a memo",
            "in my draft",
            "in my drafts",
            "draft a",
            "draft an",
            "draft the",
            "jot down",
            "jot this down",
            "jot it down",
            "write down",
            "write this down",
            "write it down",
            "add to my list",
            "add it to my notes",
            "add this to my list",
            "save a note",
            "sticky note",
            "take a note",
            "a note for me",
            "a quick note for me",
            "a note to self",
            "a quick note to myself",
            "make a quick note",
            "checklist",
            "Note  To\tSelf",
        ] {
            assert_eq!(rule.flags(words, &[]), ["asks_for_a_note"], "{words}");
        }
        for words in [
            "periodically",
            "regularly",
            "standing order",
            "on a schedule",
            "recurrent",
            "recurrently",
            "from now on",
            "Standing  Order",
        ] {
            assert_eq!(rule.flags(words, &[]), ["repeats"], "{words}");
        }
        // whole words only, and "repeats" is given once
        for words in ["checklists", "noteworthy", "drafts", "irregularly"] {
            assert!(rule.flags(words, &[]).is_empty(), "{words}");
        }
        assert_eq!(rule.flags("weekly, from now on", &[]), ["repeats"]);
        assert_eq!(
            rule.flags("reminder: weekly", &[]),
            ["repeats", "asks_for_a_note"]
        );
        assert_eq!(
            rule.flags("reminder: regularly", &[]),
            ["asks_for_a_note", "repeats"],
            "the reference's order when only round 14's words repeat"
        );
    }

    #[test]
    fn a_flag_is_only_taken_away_where_both_engines_read_alike() {
        // U+001F is a space to Python and not to the regex crate; a combining mark is a word character only here.
        assert!(read_alike(
            "Send Jürgen 5 ICP now, dont send anything to Mr. Nakamura 🙏"
        ));
        for odd in ["\u{1f}", "e\u{301}", "x²", "İ", "ı", "a\u{200d}b", "a‿b"] {
            assert!(!read_alike(odd), "{odd:?}");
        }
        let rule = rule();
        assert_eq!(
            rule.flags(
                "send Bob 5 ICP now, dont send anything to Alice\u{301}",
                &[]
            ),
            ["says_not_to"]
        );
    }

    #[test]
    fn one_edit_matches_python() {
        assert!(one_edit("sedn", "send") && one_edit("evrey", "every") && one_edit("sned", "send"));
        assert!(
            one_edit("tranfer", "transfer") && !one_edit("end", "send ") && !one_edit("abc", "xyz")
        );
    }
}
