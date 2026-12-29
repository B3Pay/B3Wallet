//! The wallet's own words for an open action (decision 0018): what the
//! approve page shows before an owner approves with a passkey. They are the
//! sentences of `ui/src/logic/describe.ts`, written here so that no page and
//! no member chooses them. A name someone chose, such as an account's label,
//! appears only beside the address or principal it stands for.
//!
//! Differences from `describe.ts`, each on the side of showing more: a memo
//! shows as text only when it is printable ASCII, a time is in UTC, a
//! contact's name stands beside its address too, and a join request names
//! its join code.

use crate::{
    Account, Action, ActionState, BitcoinNetwork, Budget, Chain, GuardOutcome, GuardOverall,
    GuardVerdict, Member, Outcome, Pending, Permission, PolicyRule, Role, StoredGuard, TxReceipt,
};
use candid::Nat;
use candid::Principal;
use sha2::{Digest, Sha256};

/// What a chain's accounts hold: its symbol and decimals.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    pub symbol: String,
    pub decimals: u8,
}

/// The wallet's own names: its accounts' labels, its members' labels and its
/// contacts' names, each with the address or principal it stands for.
#[derive(Default)]
pub struct Names {
    pub accounts: Vec<Account>,
    pub members: Vec<Member>,
    /// A contact's name and one of its addresses.
    pub contacts: Vec<(String, String)>,
    /// The tokens the wallet knows the symbol and decimals of.
    pub tokens: Vec<(Chain, Token)>,
    /// The wallet's frontend canister.
    pub frontend: Option<Principal>,
    /// The tokens of the open contract calls (decision 0020): a chain, a
    /// token contract's address in lower case, and how many of its smallest
    /// units make one, as the contract answered when its call was proposed.
    pub evm_tokens: Vec<(u64, String, u8)>,
}

/// The EVM chains the wallet names, as `ui/src/logic/tokens.ts` does.
const EVM_CHAINS: [(u64, &str, &str); 5] = [
    (1, "Ethereum", "ETH"),
    (11_155_111, "Sepolia", "Sepolia ETH"),
    (42_161, "Arbitrum One", "ETH on Arbitrum One"),
    (8_453, "Base", "ETH on Base"),
    (10, "Optimism", "ETH on Optimism"),
];

/// The token of `chain`, when the wallet knows it.
pub fn token_of(chain: &Chain, names: &Names) -> Option<Token> {
    match chain {
        Chain::Icp => Some(Token {
            symbol: "ICP".to_string(),
            decimals: 8,
        }),
        Chain::Bitcoin(network) => Some(Token {
            symbol: match network {
                BitcoinNetwork::Mainnet => "BTC".to_string(),
                other => format!("{} BTC", network_name(*other)),
            },
            decimals: 8,
        }),
        Chain::Evm(id) => Some(Token {
            symbol: EVM_CHAINS
                .iter()
                .find(|(chain, _, _)| *chain == *id)
                .map_or_else(
                    || format!("ETH on chain {id}"),
                    |(_, _, symbol)| symbol.to_string(),
                ),
            decimals: 18,
        }),
        Chain::Icrc(_) => names
            .tokens
            .iter()
            .find(|(known, _)| known == chain)
            .map(|(_, token)| token.clone()),
    }
}

fn network_name(network: BitcoinNetwork) -> &'static str {
    match network {
        BitcoinNetwork::Mainnet => "mainnet",
        BitcoinNetwork::Testnet => "testnet",
        BitcoinNetwork::Regtest => "regtest",
    }
}

/// A chain, named for a person.
pub fn chain_text(chain: &Chain) -> String {
    match chain {
        Chain::Icp => "ICP".to_string(),
        Chain::Icrc(ledger) => format!("ICRC-1 token of ledger {ledger}"),
        Chain::Bitcoin(BitcoinNetwork::Mainnet) => "Bitcoin".to_string(),
        Chain::Bitcoin(network) => format!("Bitcoin {}", network_name(*network)),
        Chain::Evm(id) => EVM_CHAINS
            .iter()
            .find(|(chain, _, _)| *chain == *id)
            .map_or_else(
                || format!("EVM chain {id}"),
                |(_, name, _)| name.to_string(),
            ),
    }
}

/// `amount` base units with `decimals` of them to a whole token, every digit
/// kept and trailing zeros dropped: 150000000 and 8 are "1.5".
pub fn units_text(amount: &Nat, decimals: u8) -> String {
    let digits = amount.0.to_str_radix(10);
    let decimals = usize::from(decimals);
    if decimals == 0 {
        return digits;
    }
    let padded = format!("{digits:0>width$}", width = decimals + 1);
    let (whole, fraction) = padded.split_at(padded.len() - decimals);
    let fraction = fraction.trim_end_matches('0');
    if fraction.is_empty() {
        whole.to_string()
    } else {
        format!("{whole}.{fraction}")
    }
}

fn amount_text(amount: &Nat, token: Option<&Token>) -> String {
    match token {
        Some(token) => format!("{} {}", units_text(amount, token.decimals), token.symbol),
        None => format!("{} base units", amount.0.to_str_radix(10)),
    }
}

fn chain_amount_text(amount: &Nat, chain: &Chain, names: &Names) -> String {
    amount_text(amount, token_of(chain, names).as_ref())
}

/// A role, after "is" or "as".
pub fn role_text(role: Role) -> &'static str {
    match role {
        Role::Owner => "an owner",
        Role::Approver => "an approver",
        Role::Viewer => "a viewer",
        Role::Proposer => "a proposer",
        Role::Operator => "an operator",
    }
}

/// `value` with its name in this wallet beside it, “Savings” (address), when
/// exactly one entry has that value; the value alone otherwise.
fn with_name<'a>(value: &str, entries: impl Iterator<Item = (&'a str, &'a str)>) -> String {
    let mut owners = entries.filter(|(_, candidate)| *candidate == value);
    match (owners.next(), owners.next()) {
        (Some((name, _)), None) => format!("“{name}” ({value})"),
        _ => value.to_string(),
    }
}

fn address_text(address: &str, names: &Names) -> String {
    let accounts = names
        .accounts
        .iter()
        .map(|account| (account.label.as_str(), account.address.as_str()));
    let contacts = names
        .contacts
        .iter()
        .map(|(name, address)| (name.as_str(), address.as_str()));
    with_name(address, accounts.chain(contacts))
}

fn member_text(id: &Principal, names: &Names) -> String {
    let texts: Vec<(String, String)> = names
        .members
        .iter()
        .map(|member| (member.label.clone(), member.id.to_text()))
        .collect();
    with_name(
        &id.to_text(),
        texts.iter().map(|(name, id)| (name.as_str(), id.as_str())),
    )
}

/// The join code of a principal, as the asking device and the MCP server
/// show it (`ui/src/logic/join-code.ts`): the first four bytes of the
/// SHA-256 of its text, as eight digits.
pub fn join_code(principal: &Principal) -> String {
    let hash = Sha256::digest(principal.to_text().as_bytes());
    let number = u32::from_be_bytes([hash[0], hash[1], hash[2], hash[3]]) % 100_000_000;
    let digits = format!("{number:08}");
    format!("{} {}", &digits[..4], &digits[4..])
}

/// Whether an open action is a join request: an `AddMember` of its own
/// proposer.
pub fn is_join_request(pending: &Pending) -> bool {
    matches!(&pending.action, Action::AddMember { id, .. } if *id == pending.proposed_by)
}

/// What an action does, in a sentence with its full stop.
pub fn action_text(pending: &Pending, names: &Names) -> String {
    let action = &pending.action;
    let sentence = match action {
        Action::Transfer(transfer) => {
            let from = names
                .accounts
                .iter()
                .find(|account| account.id == transfer.from);
            let asset = transfer.asset.clone().or_else(|| {
                from.and_then(|account| match account.kind {
                    crate::AccountKind::InternetComputer => Some(Chain::Icp),
                    crate::AccountKind::Bitcoin(network) => Some(Chain::Bitcoin(network)),
                    crate::AccountKind::Evm => None,
                })
            });
            let token = asset.as_ref().and_then(|asset| token_of(asset, names));
            let source = from.map_or_else(
                || format!("account {}", transfer.from),
                |account| format!("“{}” ({})", account.label, account.address),
            );
            let paying = match (&transfer.fee, &asset) {
                (None, _) => String::new(),
                (Some(fee), Some(Chain::Evm(_))) => {
                    format!(
                        ", paying at most {} in fees",
                        amount_text(fee, token.as_ref())
                    )
                }
                (Some(fee), _) => format!(", paying a fee of {}", amount_text(fee, token.as_ref())),
            };
            format!(
                "Send {} from {source} to {}{paying}",
                amount_text(&transfer.amount, token.as_ref()),
                address_text(&transfer.to, names)
            )
        }
        Action::AddMember {
            id, role, label, ..
        } if *id == pending.proposed_by => format!(
            "{id} asks to join as {}, “{label}”, with the join code {}",
            role_text(*role),
            join_code(id)
        ),
        Action::AddMember {
            id, role, label, ..
        } => {
            format!("Add {id} as {}, “{label}”", role_text(*role))
        }
        Action::RemoveMember(id) => format!("Remove the member {}", member_text(id, names)),
        Action::ChangeRole { id, role } => {
            format!("Make {} {}", member_text(id, names), role_text(*role))
        }
        Action::InstallExtension { canister, .. } => {
            format!("Install the extension {canister}")
        }
        Action::UninstallExtension(canister) => format!("Uninstall the extension {canister}"),
        Action::SetPolicy(_) => "Change the approval policy".to_string(),
        Action::Upgrade { version, .. } => format!("Upgrade the wallet to version {version}"),
        Action::HandOverControl { controller, .. } => {
            format!("Hand control of the wallet's code to the recovery controller {controller}")
        }
        Action::SetContact { id: None, name, .. } => format!("Add the contact “{name}”"),
        Action::SetContact {
            id: Some(id), name, ..
        } => format!("Change contact {id}, “{name}”"),
        Action::RemoveContact(id) => format!("Remove contact {id}"),
        Action::AuthorizeUploader(uploader) => format!(
            "Let {uploader} upload files to the wallet's frontend {}",
            frontend_text(names)
        ),
        Action::ResetFrontend => format!(
            "Put the default UI back on the wallet's frontend {}, and remove every uploader",
            frontend_text(names)
        ),
        Action::EvmCall(call) => call_text(call, names),
    };
    format!("{sentence}.")
}

/// How many of its smallest units make one of the token at `contract` on
/// `chain`, when its contract said so as the call was proposed.
fn evm_decimals(chain: u64, contract: &str, names: &Names) -> Option<u8> {
    let contract = contract.to_lowercase();
    names
        .evm_tokens
        .iter()
        .find(|(known, address, _)| *known == chain && *address == contract)
        .map(|(_, _, decimals)| *decimals)
}

/// An amount of the token at `contract`: in tokens when its decimals are
/// known, in its smallest units otherwise, and never with a symbol, which
/// only the token's own contract could say.
fn token_amount_text(amount: &Nat, decimals: Option<u8>) -> String {
    match decimals {
        Some(decimals) => units_text(amount, decimals),
        None => format!("{} of the smallest units", amount.0.to_str_radix(10)),
    }
}

/// What a contract call does (decision 0020), without its full stop. The
/// wallet reads two calls, a token's `transfer` and its `approve`, and says
/// of any other that it cannot read it. The contract, the recipient and the
/// spender each stand as an address, with a name only beside it.
fn call_text(call: &crate::EvmCallRequest, names: &Names) -> String {
    let chain = Chain::Evm(call.chain);
    let native = token_of(&chain, names);
    let source = names
        .accounts
        .iter()
        .find(|account| account.id == call.from)
        .map_or_else(
            || format!("account {}", call.from),
            |account| format!("“{}” ({})", account.label, account.address),
        );
    let contract = address_text(&call.to, names);
    let on = chain_text(&chain);
    let decimals = evm_decimals(call.chain, &call.to, names);
    let what = match crate::evm::token_call(&call.data) {
        Some(crate::evm::TokenCall::Transfer { to, amount }) => format!(
            "Send {} of the token at {contract} on {on} from {source} to {}",
            token_amount_text(&amount, decimals),
            address_text(&crate::evm::checksummed(&to), names)
        ),
        Some(crate::evm::TokenCall::Approve { spender, amount }) => {
            let most = if crate::evm::is_max_word(&amount) {
                "any amount".to_string()
            } else {
                format!("up to {}", token_amount_text(&amount, decimals))
            };
            format!(
                "Let {} spend {most} of the token at {contract} on {on} that {source} holds",
                address_text(&crate::evm::checksummed(&spender), names)
            )
        }
        None => format!(
            "Call the contract {contract} on {on} from {source}, with data the wallet cannot read"
        ),
    };
    let sending = if call.value == 0u8 {
        String::new()
    } else {
        format!(
            ", sending {} with the call",
            amount_text(&call.value, native.as_ref())
        )
    };
    let paying = call.fee.as_ref().map_or_else(String::new, |fee| {
        format!(
            ", paying at most {} in fees",
            amount_text(fee, native.as_ref())
        )
    });
    format!("{what}{sending}{paying}")
}

/// What a contract call sets beyond `call_text`: how its amount was read,
/// what the wallet could not read, and the data itself, every byte, since
/// the data is what the account's key signs.
fn call_details(call: &crate::EvmCallRequest, names: &Names) -> Vec<String> {
    let mut lines = Vec::new();
    match crate::evm::token_call(&call.data) {
        Some(
            crate::evm::TokenCall::Transfer { amount, .. }
            | crate::evm::TokenCall::Approve { amount, .. },
        ) => match evm_decimals(call.chain, &call.to, names) {
            Some(_) if crate::evm::is_max_word(&amount) => {}
            Some(decimals) => lines.push(format!(
                "The token's contract says it has {decimals} decimals: that is {} of its smallest units.",
                amount.0.to_str_radix(10)
            )),
            None => lines.push(
                "The token's contract did not say how many of its smallest units make one token."
                    .to_string(),
            ),
        },
        None => {
            lines.push(format!(
                "The first 4 bytes of the data, which name the function, are {}.",
                crate::evm::data_text(&call.data[..call.data.len().min(4)])
            ));
            lines.push("The wallet cannot tell what this call does or whom it pays.".to_string());
        }
    }
    if address_text(&call.to, names) == call.to {
        lines.push(
            "The contract is not one of the wallet's contacts: check its address.".to_string(),
        );
    }
    lines.push(format!(
        "The call's data, {} bytes: {}",
        call.data.len(),
        crate::evm::data_text(&call.data)
    ));
    lines
}

fn frontend_text(names: &Names) -> String {
    names
        .frontend
        .map_or_else(|| "(none yet)".to_string(), |canister| canister.to_text())
}

/// What an action sets beyond `action_text`, a sentence a line.
pub fn action_details(action: &Action, names: &Names) -> Vec<String> {
    match action {
        Action::Transfer(transfer) => {
            let mut lines = Vec::new();
            if let Some(memo) = &transfer.memo {
                lines.push(format!("Memo: {}.", memo_text(memo)));
            }
            lines
        }
        Action::InstallExtension {
            granted, budgets, ..
        } => {
            if granted.is_empty() && budgets.is_empty() {
                return vec!["It is granted nothing.".to_string()];
            }
            granted
                .iter()
                .map(permission_text)
                .chain(budgets.iter().map(|budget| budget_text(budget, names)))
                .collect()
        }
        Action::SetPolicy(policy) => {
            let mut lines: Vec<String> = policy
                .rules
                .iter()
                .flat_map(|rule| rule_text(rule, names))
                .collect();
            lines.push(match policy.proposer_recipients {
                Some(crate::ProposerRecipients::Any) => {
                    "A proposer's transfer may pay any address.".to_string()
                }
                _ => "A proposer's transfer may pay only the wallet's own accounts, its contacts and addresses written in the owner's request it answers.".to_string(),
            });
            lines
        }
        Action::Upgrade { wasm_sha256, .. } => vec![format!(
            "The new version's Wasm has the SHA-256 {}.",
            hex(wasm_sha256)
        )],
        Action::HandOverControl {
            controller_module_hash,
            controller_policy_sha256,
            ..
        } => vec![
            "After it, only the recovery keys that controller holds can change the wallet's code, and the wallet can never take control back.".to_string(),
            format!("The controller's module has the SHA-256 {}.", hex(controller_module_hash)),
            format!("Its recovery policy has the SHA-256 {}.", hex(controller_policy_sha256)),
        ],
        Action::AuthorizeUploader(_) => vec![
            "It may replace the UI that the frontend's members use, and see what they see there.".to_string(),
            "It cannot approve, reject, move funds or join the wallet.".to_string(),
            "Putting the default UI back removes it.".to_string(),
        ],
        Action::ResetFrontend => vec![
            "The frontend is installed again: every file an uploader put there is gone.".to_string(),
        ],
        Action::EvmCall(call) => call_details(call, names),
        Action::AddMember { .. }
        | Action::RemoveMember(_)
        | Action::ChangeRole { .. }
        | Action::UninstallExtension(_)
        | Action::SetContact { .. }
        | Action::RemoveContact(_) => Vec::new(),
    }
}

fn permission_text(permission: &Permission) -> String {
    match permission {
        Permission::ReadAccounts => "It may read the accounts and their balances.".to_string(),
        Permission::ProposeTransfer => "It may propose transfers.".to_string(),
        Permission::SpendSubWallet(chain) => {
            format!(
                "It may spend from its own sub-wallet on {}.",
                chain_text(chain)
            )
        }
    }
}

fn budget_text(budget: &Budget, names: &Names) -> String {
    let per_day = format!(
        "{} a day",
        chain_amount_text(&budget.per_day, &budget.chain, names)
    );
    let total = budget.total.as_ref().map_or_else(String::new, |total| {
        format!(
            " and {} in all",
            chain_amount_text(total, &budget.chain, names)
        )
    });
    format!(
        "On {}, it may spend {per_day}{total}.",
        chain_text(&budget.chain)
    )
}

fn rule_text(rule: &PolicyRule, names: &Names) -> Vec<String> {
    let approvals = format!(
        "{} approval{}",
        rule.quorum,
        if rule.quorum == 1 { "" } else { "s" }
    );
    let wait = if rule.timelock_ns == 0 {
        "no wait".to_string()
    } else {
        format!("a wait of {}", duration_text(rule.timelock_ns))
    };
    let mut lines = vec![format!("{}: {approvals} and {wait}.", kind_text(rule.kind))];
    for limit in &rule.daily_limits {
        lines.push(format!(
            "A transfer that keeps the last 24 hours' spending on {} within {} needs only its proposer and no wait.",
            chain_text(&limit.chain),
            chain_amount_text(&limit.amount, &limit.chain, names)
        ));
    }
    lines
}

fn kind_text(kind: crate::ActionKind) -> &'static str {
    use crate::ActionKind::*;
    match kind {
        Transfer => "A transfer",
        AddMember => "Adding a member",
        RemoveMember => "Removing a member",
        ChangeRole => "Changing a role",
        InstallExtension => "Installing an extension or changing the frontend",
        UninstallExtension => "Uninstalling an extension",
        SetPolicy => "Changing the policy",
        Upgrade => "An upgrade",
        SetContact => "Adding or changing a contact",
        RemoveContact => "Removing a contact",
    }
}

/// A memo: its text, quoted, when it is printable ASCII that does not start
/// with 0x; otherwise 0x and its hex. Stricter than `@meantjs/format`, which
/// also shows other letters as text.
pub fn memo_text(memo: &[u8]) -> String {
    let printable = memo.iter().all(|byte| (0x20..=0x7e).contains(byte));
    if printable && !memo.is_empty() && !memo.starts_with(b"0x") {
        format!("“{}”", String::from_utf8_lossy(memo))
    } else {
        format!("0x{}", hex(memo))
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

const UNITS: [(u64, &str); 4] = [
    (86_400_000_000_000, "day"),
    (3_600_000_000_000, "hour"),
    (60_000_000_000, "minute"),
    (1_000_000_000, "second"),
];

/// A length of time in days down to seconds: `1 day and 12 hours`.
pub fn duration_text(ns: u64) -> String {
    let mut parts = Vec::new();
    let mut rest = ns;
    for (size, unit) in UNITS {
        let count = rest / size;
        rest %= size;
        if count > 0 {
            parts.push(format!(
                "{count} {unit}{}",
                if count == 1 { "" } else { "s" }
            ));
        }
    }
    match parts.len() {
        0 if ns == 0 => "no time".to_string(),
        0 => "under a second".to_string(),
        1 => parts.remove(0),
        _ => {
            let last = parts.pop().unwrap_or_default();
            format!("{} and {last}", parts.join(", "))
        }
    }
}

/// A time as a UTC date and time to the second: `2026-11-10 08:05:03 UTC`.
pub fn date_text(ns: u64) -> String {
    let seconds = ns / 1_000_000_000;
    let days = i64::try_from(seconds / 86_400).unwrap_or(i64::MAX);
    let rest = seconds % 86_400;
    // Howard Hinnant's days-to-civil.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02} UTC",
        rest / 3_600,
        rest / 60 % 60,
        rest % 60
    )
}

/// What approving an action that waits for its quorum sets off, when the
/// wallet runs that action itself (decision 0023): a transfer or a contract
/// call, whose approval is the word to send it, after a timelock of
/// `timelock_ns`. The approve page shows it with the action's details, so an
/// approval there covers it.
pub fn wallet_sends_text(timelock_ns: u64) -> String {
    if timelock_ns == 0 {
        "The wallet sends it as soon as it has its approvals.".to_string()
    } else {
        format!(
            "The wallet sends it {} after it has its approvals.",
            duration_text(timelock_ns)
        )
    }
}

/// An action whose timelock ends within this margin counts as ready to run,
/// as on the frontend.
const CLOCK_MARGIN_NS: u64 = 60_000_000_000;

/// Where an action stands at `now`, in a sentence.
pub fn state_text(pending: &Pending, now: u64) -> String {
    match &pending.state {
        ActionState::Waiting => format!(
            "Waiting for approvals: {} of {}.",
            pending.approvals.len(),
            pending.quorum
        ),
        // The wallet starts it itself (decision 0023).
        ActionState::Ready
            if pending.wallet_runs == Some(true)
                && pending.executable_after_ns <= now.saturating_add(CLOCK_MARGIN_NS) =>
        {
            "Approved. The wallet is sending it.".to_string()
        }
        ActionState::Ready if pending.wallet_runs == Some(true) => format!(
            "Approved. The wallet sends it after {}.",
            date_text(pending.executable_after_ns)
        ),
        ActionState::Ready
            if pending.executable_after_ns <= now.saturating_add(CLOCK_MARGIN_NS) =>
        {
            "Approved and ready to run.".to_string()
        }
        ActionState::Ready => format!(
            "Approved. It can run after {}.",
            date_text(pending.executable_after_ns)
        ),
        ActionState::Executed(Outcome::Done) => "Done.".to_string(),
        ActionState::Executed(Outcome::Sent(receipt)) => {
            format!("Sent: {}.", receipt_text(receipt))
        }
        ActionState::Rejected(by) => format!("Rejected by {by}."),
        ActionState::Expired => "Expired.".to_string(),
        ActionState::Failed(reason) => format!("Failed: {reason}"),
    }
}

fn receipt_text(receipt: &TxReceipt) -> String {
    match &receipt.chain {
        Chain::Bitcoin(_) => format!("Bitcoin transaction {}", receipt.tx_id),
        Chain::Evm(_) => format!(
            "transaction {} on {}",
            receipt.tx_id,
            chain_text(&receipt.chain)
        ),
        Chain::Icp | Chain::Icrc(_) => format!("block {} of the ledger", receipt.tx_id),
    }
}

/// Who proposed an action and when, in a sentence.
pub fn proposed_text(pending: &Pending, names: &Names) -> String {
    let by = member_text(&pending.proposed_by, names);
    if is_join_request(pending) {
        format!("Asked {}.", date_text(pending.proposed_at_ns))
    } else {
        format!("Proposed by {by} on {}.", date_text(pending.proposed_at_ns))
    }
}

/// The SHA-256 of what the approve page shows for an action: its words, each
/// line of its details, the request it answers if any, and each line of the
/// guard's, each followed by a newline, as UTF-8. The page sends it with
/// `approve_shown`, and the wallet approves only when it is the hash of what
/// it would write now: so an approval of a transfer the guard flagged is an
/// approval of one shown as flagged.
pub fn shown_hash(
    words: &str,
    details: &[String],
    request: Option<&str>,
    guard: &[String],
) -> [u8; 32] {
    let mut hasher = Sha256::new();
    let lines = std::iter::once(words)
        .chain(details.iter().map(String::as_str))
        .chain(request)
        .chain(guard.iter().map(String::as_str));
    for line in lines {
        hasher.update(line.as_bytes());
        hasher.update(b"\n");
    }
    hasher.finalize().into()
}

/// What the approve page shows of the guard for an action: the request it
/// answers, the guard's sentences, and whether they leave something for the
/// approver to weigh.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct GuardWords {
    pub request: Option<String>,
    pub lines: Vec<String>,
    pub flagged: bool,
}

/// How the guard names a cue in the proposer's label or the memo.
fn cue_text(cue: &str) -> &str {
    match cue {
        "urgency" => "urgency",
        "authority" => "a claim of authority",
        "approved" => "a claim it is already approved",
        "instruction" => "an instruction to you",
        other => other,
    }
}

/// What the request's own words raise, whatever the transfer.
fn request_flag_text(flag: &str) -> String {
    match flag {
        "says_not_to" => "Your words say not to send.".to_string(),
        "repeats" => "Your words ask for more than one transfer.".to_string(),
        "asks_for_a_note" => "Your words ask for a note or a reminder, not a transfer.".to_string(),
        other => format!("Your words raise a flag: {other}."),
    }
}

/// The guard's sentences for an open action (decision 0019). A transfer that
/// answers a request carries what the guard said when it was proposed; one an
/// agent proposed for no request says that nothing was checked; anything else
/// has nothing from the guard. A reading that could not be made is never
/// shown as a match.
pub fn guard_words(
    action: &Action,
    asked: Option<&str>,
    guard: Option<&StoredGuard>,
    proposer: Option<Role>,
) -> GuardWords {
    // The guard reads a transfer's amount, asset and recipient. A contract
    // call's are in its data, which the guard does not read (decision 0020):
    // never checked is flagged.
    if matches!(action, Action::EvmCall(_)) {
        return GuardWords {
            request: None,
            lines: vec![
                "Guard: not checked.".to_string(),
                "The guard reads transfers, and this is a contract call: it checked nothing."
                    .to_string(),
            ],
            flagged: true,
        };
    }
    if !matches!(action, Action::Transfer(_)) {
        return GuardWords::default();
    }
    let asked_line = |words: &str| Some(format!("You asked: “{words}”"));
    let Some(stored) = guard else {
        return if let Some(words) = asked {
            GuardWords {
                request: asked_line(words),
                lines: vec![
                    "Guard: not checked.".to_string(),
                    "This transfer was proposed before the wallet kept the guard's reading."
                        .to_string(),
                ],
                flagged: true,
            }
        } else if proposer == Some(Role::Proposer) {
            GuardWords {
                request: None,
                lines: vec![
                    "Guard: not checked.".to_string(),
                    "This transfer answers no request of yours, so the guard checked nothing."
                        .to_string(),
                ],
                flagged: true,
            }
        } else {
            GuardWords::default()
        };
    };
    let request = asked_line(&stored.request);
    let flagged = !stored.is_clean();
    let reading = match &stored.outcome {
        GuardOutcome::NotRun(reason) => {
            return GuardWords {
                request,
                lines: vec![
                    "Guard: not checked.".to_string(),
                    format!("The guard did not read this transfer: {reason}."),
                ],
                flagged,
            };
        }
        GuardOutcome::Read(reading) => reading,
    };
    let fields = |verdict: GuardVerdict| -> Vec<&str> {
        reading
            .fields
            .iter()
            .filter(|field| field.verdict == verdict)
            .map(|field| field.field.as_str())
            .collect()
    };
    let mut lines = vec![
        match reading.overall {
            GuardOverall::Differs => "Guard: this is not what you asked.",
            GuardOverall::Matches if !flagged => "Guard: this is what you asked.",
            GuardOverall::Matches => "Guard: this is what you asked, with a warning.",
            GuardOverall::Partial => "Guard: not fully checked.",
        }
        .to_string(),
    ];
    lines.extend(
        fields(GuardVerdict::Differs)
            .into_iter()
            .map(|field| format!("The {field} differs from what you asked.")),
    );
    lines.extend(
        reading
            .request_flags
            .iter()
            .map(|flag| request_flag_text(flag)),
    );
    if reading.overall == GuardOverall::Matches {
        lines.push("The amount, asset and recipient are what you asked.".to_string());
    }
    let unchecked = fields(GuardVerdict::NotChecked);
    if reading.overall != GuardOverall::Differs && !unchecked.is_empty() {
        lines.push(format!("Not checked: {}.", unchecked.join(", ")));
    }
    if reading.abstain {
        lines.push("The guard was not sure how to read your words.".to_string());
    }
    for text in reading.texts.iter().filter(|text| !text.flags.is_empty()) {
        let name = if text.name == "label" {
            "proposer's label"
        } else {
            text.name.as_str()
        };
        let uses: Vec<String> = text
            .matched
            .iter()
            .map(|found| format!("“{}” ({})", found.text, cue_text(&found.cue)))
            .collect();
        lines.push(format!(
            "The {name} “{}” uses {}.",
            text.text,
            uses.join(", ")
        ));
    }
    GuardWords {
        request,
        lines,
        flagged,
    }
}

/// Who wrote an open request and when, and what answers it, in sentences.
pub fn asked_text(request: &crate::Request, names: &Names) -> String {
    let by = member_text(&request.asked_by, names);
    let answer = if request.answers.is_empty() {
        "No transfer answers it yet.".to_string()
    } else {
        let actions: Vec<String> = request.answers.iter().map(u64::to_string).collect();
        format!("Proposed for it: action {}.", actions.join(", "))
    };
    format!(
        "Request {}, written by {by} on {}. {answer}",
        request.id,
        date_text(request.asked_at_ns)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AccountHolder, AccountKind, ActionKind, DailyLimit, Policy, TransferRequest};

    // The values of `ui/test/describe.test.ts`, so these pin the same sentences.
    fn owner() -> Principal {
        Principal::from_text("fvski-cdv2h-g6ldz-eacds-4wfcf-px5sn-yfwv7-bwtxb-wvytu-cm3qa-sae")
            .unwrap()
    }
    fn device() -> Principal {
        Principal::from_text("gxhcg-wz6ja-zbwh7-s6ha4-nnlhc-ya5hh-2dv23-dwksw-ujozj-ymkcv-tae")
            .unwrap()
    }
    const SECOND: u64 = 1_000_000_000;
    const NOW: u64 = 1_800_000_000 * SECOND;

    fn main() -> Account {
        Account {
            id: 1,
            kind: AccountKind::InternetComputer,
            label: "Main".to_string(),
            index: 0,
            holder: AccountHolder::Wallet,
            address: "efadq-gl777-77774-aaaba-cai".to_string(),
            icp_account_id: None,
        }
    }

    fn transfer(to: &str, amount: u64, fee: Option<u64>, memo: Option<&[u8]>) -> Pending {
        Pending {
            id: 3,
            action: Action::Transfer(TransferRequest {
                from: 1,
                asset: None,
                to: to.to_string(),
                amount: Nat::from(amount),
                fee: fee.map(Nat::from),
                memo: memo.map(|memo| serde_bytes::ByteBuf::from(memo.to_vec())),
            }),
            proposed_by: owner(),
            proposed_at_ns: NOW,
            approvals: vec![owner()],
            quorum: 1,
            executable_after_ns: NOW,
            expires_at_ns: NOW + 7 * 86_400 * SECOND,
            state: ActionState::Ready,
            request: None,
            wallet_runs: None,
        }
    }

    fn with_action(action: Action) -> Pending {
        Pending {
            action,
            ..transfer("x", 1, None, None)
        }
    }

    #[test]
    fn a_name_stands_only_beside_the_address_or_principal_it_names() {
        let savings = Account {
            id: 2,
            label: "BTC Savings".to_string(),
            address: "efadq-gl777-77774-aaaba-cai-6cc627i.2".to_string(),
            ..main()
        };
        let names = Names {
            accounts: vec![main(), savings.clone()],
            ..Names::default()
        };
        assert_eq!(
            action_text(&transfer(&savings.address, 150_000_000, None, None), &names),
            format!(
                "Send 1.5 ICP from “Main” (efadq-gl777-77774-aaaba-cai) to “BTC Savings” ({}).",
                savings.address
            )
        );
        assert_eq!(
            action_text(
                &transfer(&owner().to_text(), 150_000_000, None, None),
                &names
            ),
            format!(
                "Send 1.5 ICP from “Main” (efadq-gl777-77774-aaaba-cai) to {}.",
                owner()
            )
        );
        let phone = Member {
            id: device(),
            role: Role::Owner,
            label: "Behrad's phone".to_string(),
            added_at_ns: NOW,
            added_by: None,
        };
        let names = Names {
            members: vec![phone],
            ..Names::default()
        };
        assert_eq!(
            action_text(&with_action(Action::RemoveMember(device())), &names),
            format!("Remove the member “Behrad's phone” ({}).", device())
        );
        assert_eq!(
            action_text(&with_action(Action::RemoveMember(owner())), &names),
            format!("Remove the member {}.", owner())
        );
        // Two entries with one address name neither.
        let twin = Names {
            accounts: vec![main()],
            contacts: vec![("Main too".to_string(), main().address)],
            ..Names::default()
        };
        assert_eq!(
            action_text(&transfer(&main().address, 1, None, None), &twin),
            format!(
                "Send 0.00000001 ICP from “Main” (efadq-gl777-77774-aaaba-cai) to {}.",
                main().address
            )
        );
    }

    const USDC: &str = "0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48";
    const FRIEND: &str = "0x3535353535353535353535353535353535353535";

    fn evm_account() -> Account {
        Account {
            id: 4,
            kind: AccountKind::Evm,
            label: "Ethereum".to_string(),
            address: "0x9858EfFD232B4033E47d90003D41EC34EcaEda94".to_string(),
            ..main()
        }
    }

    /// A token call of `selector` to `FRIEND` with `amount` as its word.
    fn token_data(selector: [u8; 4], amount: [u8; 32]) -> Vec<u8> {
        let mut data = selector.to_vec();
        data.extend([0; 12]);
        data.extend([0x35; 20]);
        data.extend(amount);
        data
    }

    fn word(amount: u64) -> [u8; 32] {
        let mut word = [0; 32];
        word[24..].copy_from_slice(&amount.to_be_bytes());
        word
    }

    fn call(data: Vec<u8>, value: u64, fee: Option<u64>) -> Pending {
        with_action(Action::EvmCall(crate::EvmCallRequest {
            from: 4,
            chain: 1,
            to: USDC.to_string(),
            value: Nat::from(value),
            data: serde_bytes::ByteBuf::from(data),
            fee: fee.map(Nat::from),
        }))
    }

    #[test]
    fn a_token_transfer_names_its_amount_its_contract_and_whom_it_pays() {
        let names = Names {
            accounts: vec![evm_account()],
            contacts: vec![("Friend".to_string(), FRIEND.to_string())],
            evm_tokens: vec![(1, USDC.to_lowercase(), 6)],
            ..Names::default()
        };
        let sends = call(
            token_data(crate::evm::ERC20_TRANSFER, word(5_000_000)),
            0,
            None,
        );
        assert_eq!(
            action_text(&sends, &names),
            format!(
                "Send 5 of the token at {USDC} on Ethereum from “Ethereum” \
                 (0x9858EfFD232B4033E47d90003D41EC34EcaEda94) to “Friend” ({FRIEND})."
            )
        );
        let details = action_details(&sends.action, &names);
        assert_eq!(
            details[0],
            "The token's contract says it has 6 decimals: that is 5000000 of its smallest units."
        );
        assert_eq!(
            details[1],
            "The contract is not one of the wallet's contacts: check its address."
        );
        assert!(details[2].starts_with("The call's data, 68 bytes: 0xa9059cbb0000"));
        assert_eq!(details.len(), 3);

        // A token whose contract did not answer is counted in its smallest
        // units, and a contract that is a contact carries no warning.
        let names = Names {
            accounts: vec![evm_account()],
            contacts: vec![("USD Coin".to_string(), USDC.to_string())],
            ..Names::default()
        };
        assert_eq!(
            action_text(&sends, &names),
            format!(
                "Send 5000000 of the smallest units of the token at “USD Coin” ({USDC}) on \
                 Ethereum from “Ethereum” (0x9858EfFD232B4033E47d90003D41EC34EcaEda94) to {FRIEND}."
            )
        );
        let details = action_details(&sends.action, &names);
        assert_eq!(
            details[0],
            "The token's contract did not say how many of its smallest units make one token."
        );
        assert_eq!(details.len(), 2);
    }

    #[test]
    fn an_approve_names_its_spender_and_says_when_it_is_any_amount() {
        let names = Names {
            accounts: vec![evm_account()],
            evm_tokens: vec![(1, USDC.to_lowercase(), 6)],
            ..Names::default()
        };
        let capped = call(
            token_data(crate::evm::ERC20_APPROVE, word(1_500_000)),
            0,
            Some(2_000_000_000_000_000),
        );
        assert_eq!(
            action_text(&capped, &names),
            format!(
                "Let {FRIEND} spend up to 1.5 of the token at {USDC} on Ethereum that “Ethereum” \
                 (0x9858EfFD232B4033E47d90003D41EC34EcaEda94) holds, paying at most 0.002 ETH in \
                 fees."
            )
        );
        let any = call(token_data(crate::evm::ERC20_APPROVE, [0xff; 32]), 0, None);
        assert_eq!(
            action_text(&any, &names),
            format!(
                "Let {FRIEND} spend any amount of the token at {USDC} on Ethereum that “Ethereum” \
                 (0x9858EfFD232B4033E47d90003D41EC34EcaEda94) holds."
            )
        );
        // An amount of every bit set has no count of units to show.
        assert_eq!(action_details(&any.action, &names).len(), 2);
    }

    #[test]
    fn a_call_the_wallet_cannot_read_says_so_and_shows_every_byte() {
        let names = Names {
            accounts: vec![evm_account()],
            ..Names::default()
        };
        // A token transfer with one byte more is no token transfer.
        let mut data = token_data(crate::evm::ERC20_TRANSFER, word(1));
        data.push(0);
        let opaque = call(data, 1_000_000_000_000_000, None);
        assert_eq!(
            action_text(&opaque, &names),
            format!(
                "Call the contract {USDC} on Ethereum from “Ethereum” \
                 (0x9858EfFD232B4033E47d90003D41EC34EcaEda94), with data the wallet cannot read, \
                 sending 0.001 ETH with the call."
            )
        );
        let details = action_details(&opaque.action, &names);
        assert_eq!(
            details[..3],
            [
                "The first 4 bytes of the data, which name the function, are 0xa9059cbb."
                    .to_string(),
                "The wallet cannot tell what this call does or whom it pays.".to_string(),
                "The contract is not one of the wallet's contacts: check its address.".to_string(),
            ]
        );
        assert!(details[3].starts_with("The call's data, 69 bytes: 0xa9059cbb"));
        assert!(details[3].ends_with("0100"));
    }

    #[test]
    fn the_guard_never_clears_a_contract_call() {
        let action = call(token_data(crate::evm::ERC20_TRANSFER, word(1)), 0, None).action;
        for proposer in [Role::Owner, Role::Operator, Role::Proposer] {
            let words = guard_words(&action, None, None, Some(proposer));
            assert!(words.flagged);
            assert_eq!(words.request, None);
            assert_eq!(
                words.lines,
                [
                    "Guard: not checked.",
                    "The guard reads transfers, and this is a contract call: it checked nothing.",
                ]
            );
        }
    }

    #[test]
    fn a_transfer_names_its_amount_in_base_units_until_the_token_is_known() {
        assert_eq!(
            action_text(
                &transfer(&owner().to_text(), 150_000_000, None, None),
                &Names::default()
            ),
            format!("Send 150000000 base units from account 1 to {}.", owner())
        );
        let coins = Account {
            kind: AccountKind::Bitcoin(BitcoinNetwork::Mainnet),
            ..main()
        };
        let names = Names {
            accounts: vec![coins],
            ..Names::default()
        };
        assert_eq!(
            action_text(
                &transfer("bc1qexample", 10_000, Some(500_000), None),
                &names
            ),
            "Send 0.0001 BTC from “Main” (efadq-gl777-77774-aaaba-cai) to bc1qexample, paying a fee of 0.005 BTC."
        );
    }

    #[test]
    fn an_evm_transfer_names_the_most_it_pays_in_fees() {
        let evm = Account {
            kind: AccountKind::Evm,
            ..main()
        };
        let mut pending = transfer(
            "0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed",
            0,
            Some(21_000_000_000_000),
            None,
        );
        if let Action::Transfer(request) = &mut pending.action {
            request.asset = Some(Chain::Evm(8_453));
            request.amount = Nat::from(100_000_000_000_000_000_u64);
        }
        let names = Names {
            accounts: vec![evm],
            ..Names::default()
        };
        assert_eq!(
            action_text(&pending, &names),
            "Send 0.1 ETH on Base from “Main” (efadq-gl777-77774-aaaba-cai) to 0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed, paying at most 0.000021 ETH on Base in fees."
        );
    }

    #[test]
    fn a_join_request_names_who_asks_its_role_and_its_join_code() {
        let mut join = with_action(Action::AddMember {
            id: device(),
            role: Role::Operator,
            label: "Laptop".to_string(),
            passkey: None,
        });
        join.proposed_by = device();
        assert!(is_join_request(&join));
        assert_eq!(
            action_text(&join, &Names::default()),
            format!(
                "{} asks to join as an operator, “Laptop”, with the join code {}.",
                device(),
                join_code(&device())
            )
        );
        join.proposed_by = owner();
        assert_eq!(
            action_text(&join, &Names::default()),
            format!("Add {} as an operator, “Laptop”.", device())
        );
    }

    /// The code `ui/src/logic/join-code.ts` and the MCP server show for the
    /// same principal; `ui/test/join-code.test.ts` pins this value.
    #[test]
    fn the_join_code_is_the_one_the_asking_device_shows() {
        let code = join_code(&Principal::anonymous());
        assert_eq!(code.len(), 9);
        assert_eq!(code, join_code(&Principal::anonymous()));
        assert_eq!(&code[4..5], " ");
    }

    #[test]
    fn an_action_says_where_it_stands() {
        let ready = transfer("x", 1, None, None);
        assert_eq!(state_text(&ready, NOW), "Approved and ready to run.");
        let later = Pending {
            executable_after_ns: NOW + 86_400 * SECOND,
            ..ready.clone()
        };
        assert_eq!(
            state_text(&later, NOW),
            "Approved. It can run after 2027-01-16 08:00:00 UTC."
        );
        // One the wallet starts itself says so (decision 0023).
        let sending = Pending {
            wallet_runs: Some(true),
            ..ready.clone()
        };
        assert_eq!(
            state_text(&sending, NOW),
            "Approved. The wallet is sending it."
        );
        let sends_later = Pending {
            wallet_runs: Some(true),
            ..later.clone()
        };
        assert_eq!(
            state_text(&sends_later, NOW),
            "Approved. The wallet sends it after 2027-01-16 08:00:00 UTC."
        );
        let waiting = Pending {
            state: ActionState::Waiting,
            approvals: vec![],
            ..ready.clone()
        };
        assert_eq!(state_text(&waiting, NOW), "Waiting for approvals: 0 of 1.");
        let sent = Pending {
            state: ActionState::Executed(Outcome::Sent(TxReceipt {
                account: 1,
                chain: Chain::Icp,
                tx_id: "6".to_string(),
                at_ns: NOW,
            })),
            ..ready.clone()
        };
        assert_eq!(state_text(&sent, NOW), "Sent: block 6 of the ledger.");
        let failed = Pending {
            state: ActionState::Failed("no funds".to_string()),
            ..ready
        };
        assert_eq!(state_text(&failed, NOW), "Failed: no funds");
    }

    #[test]
    fn an_approver_is_told_that_the_wallet_sends_what_they_approve() {
        assert_eq!(
            wallet_sends_text(0),
            "The wallet sends it as soon as it has its approvals."
        );
        assert_eq!(
            wallet_sends_text(86_400 * SECOND),
            "The wallet sends it 1 day after it has its approvals."
        );
        assert_eq!(
            wallet_sends_text(90 * 60 * SECOND),
            "The wallet sends it 1 hour and 30 minutes after it has its approvals."
        );
    }

    #[test]
    fn an_action_shows_what_it_sets_beyond_its_sentence() {
        let day = 86_400 * SECOND;
        let policy = Action::SetPolicy(Policy {
            rules: vec![
                PolicyRule {
                    kind: ActionKind::Transfer,
                    quorum: 2,
                    timelock_ns: 0,
                    daily_limits: vec![DailyLimit {
                        chain: Chain::Icp,
                        amount: Nat::from(100_000_000_u64),
                    }],
                },
                PolicyRule {
                    kind: ActionKind::SetPolicy,
                    quorum: 2,
                    timelock_ns: 7 * day,
                    daily_limits: vec![],
                },
            ],
            proposer_recipients: None,
        });
        assert_eq!(
            action_details(&policy, &Names::default()),
            [
                "A transfer: 2 approvals and no wait.",
                "A transfer that keeps the last 24 hours' spending on ICP within 1 ICP needs only its proposer and no wait.",
                "Changing the policy: 2 approvals and a wait of 7 days.",
                "A proposer's transfer may pay only the wallet's own accounts, its contacts and addresses written in the owner's request it answers.",
            ]
        );
        let memo = |bytes: &[u8]| {
            let Action::Transfer(_) = &transfer("x", 1, None, Some(bytes)).action else {
                unreachable!()
            };
            action_details(
                &transfer("x", 1, None, Some(bytes)).action,
                &Names::default(),
            )
        };
        assert_eq!(memo(&[0x0a, 0x0b]), ["Memo: 0x0a0b."]);
        assert_eq!(memo(b"rent for May"), ["Memo: “rent for May”."]);
        assert_eq!(memo("\u{202e}PCI".as_bytes()), ["Memo: 0xe280ae504349."]);
        assert_eq!(memo(b"0x41"), ["Memo: 0x30783431."]);
        assert_eq!(
            action_details(
                &Action::Upgrade {
                    version: "0.2.0".to_string(),
                    wasm_sha256: serde_bytes::ByteBuf::from(vec![0, 1, 0xab, 0xff]),
                },
                &Names::default()
            ),
            ["The new version's Wasm has the SHA-256 0001abff."]
        );
    }

    #[test]
    fn the_frontend_actions_say_what_they_allow() {
        let frontend = Principal::from_text("efadq-gl777-77774-aaaba-cai").unwrap();
        let names = Names {
            frontend: Some(frontend),
            ..Names::default()
        };
        assert_eq!(
            action_text(&with_action(Action::AuthorizeUploader(device())), &names),
            format!(
                "Let {} upload files to the wallet's frontend {frontend}.",
                device()
            )
        );
        assert_eq!(
            action_text(&with_action(Action::ResetFrontend), &names),
            format!(
                "Put the default UI back on the wallet's frontend {frontend}, and remove every uploader."
            )
        );
        assert!(
            action_details(&Action::AuthorizeUploader(device()), &names)
                .iter()
                .any(|line| line.contains("cannot approve"))
        );
    }

    #[test]
    fn times_and_amounts_read_exactly() {
        assert_eq!(date_text(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(date_text(1_762_761_903 * SECOND), "2025-11-10 08:05:03 UTC");
        assert_eq!(date_text(951_782_400 * SECOND), "2000-02-29 00:00:00 UTC");
        assert_eq!(duration_text(0), "no time");
        assert_eq!(duration_text(1), "under a second");
        assert_eq!(
            duration_text(2 * 3_600 * SECOND + 90 * SECOND),
            "2 hours, 1 minute and 30 seconds"
        );
        assert_eq!(units_text(&Nat::from(0_u8), 8), "0");
        assert_eq!(units_text(&Nat::from(1_u8), 8), "0.00000001");
        assert_eq!(units_text(&Nat::from(1_000_000_000_u64), 8), "10");
        assert_eq!(units_text(&Nat::from(7_u8), 0), "7");
    }

    #[test]
    fn the_shown_hash_covers_the_words_every_detail_the_request_and_the_guard() {
        let details = ["Memo: “x”.".to_string()];
        let guard = ["Guard: this is what you asked.".to_string()];
        let a = shown_hash("Send 1 ICP.", &details, Some("You asked: “a”"), &guard);
        assert_eq!(
            a,
            shown_hash("Send 1 ICP.", &details, Some("You asked: “a”"), &guard)
        );
        assert_ne!(
            a,
            shown_hash("Send 1 ICP.", &[], Some("You asked: “a”"), &guard)
        );
        assert_ne!(
            a,
            shown_hash("Send 2 ICP.", &details, Some("You asked: “a”"), &guard)
        );
        assert_ne!(
            a,
            shown_hash("Send 1 ICP.", &details, Some("You asked: “b”"), &guard)
        );
        assert_ne!(a, shown_hash("Send 1 ICP.", &details, None, &guard));
        assert_ne!(
            a,
            shown_hash("Send 1 ICP.", &details, Some("You asked: “a”"), &[])
        );
        let flagged = ["Guard: this is not what you asked.".to_string()];
        assert_ne!(
            a,
            shown_hash("Send 1 ICP.", &details, Some("You asked: “a”"), &flagged)
        );
        // What the page hashes: each line followed by a newline.
        assert_eq!(
            shown_hash("a", &["b".to_string()], Some("c"), &["d".to_string()]),
            <[u8; 32]>::from(Sha256::digest(b"a\nb\nc\nd\n"))
        );
    }

    fn reading(overall: GuardOverall, fields: &[(&str, GuardVerdict)]) -> crate::GuardReading {
        crate::GuardReading {
            class: "one_transfer".to_string(),
            abstain: false,
            fields: fields
                .iter()
                .map(|(field, verdict)| crate::GuardField {
                    field: (*field).to_string(),
                    verdict: *verdict,
                })
                .collect(),
            request_flags: Vec::new(),
            overall,
            texts: Vec::new(),
            instructions: 0,
        }
    }

    /// An owner's request, in words this repository already tests the guard
    /// with (`the_guard_reads_a_tracked_tokens_symbol_and_decimals`). Nothing
    /// here reads them: these tests pin sentences, not the guard.
    const ASKED: &str = "Send 5 TESTICP to Savings";

    fn stored(outcome: GuardOutcome) -> StoredGuard {
        StoredGuard {
            request: ASKED.to_string(),
            outcome,
        }
    }

    fn a_transfer() -> Action {
        Action::Transfer(TransferRequest {
            from: 1,
            asset: None,
            to: "aaaaa-aa".to_string(),
            amount: Nat::from(1u8),
            fee: None,
            memo: None,
        })
    }

    #[test]
    fn a_transfer_the_guard_found_as_asked_is_not_flagged() {
        use GuardVerdict::{NotChecked, Same};
        let guard = stored(GuardOutcome::Read(reading(
            GuardOverall::Matches,
            &[
                ("amount", Same),
                ("asset", Same),
                ("to", Same),
                ("memo", NotChecked),
            ],
        )));
        let words = guard_words(
            &a_transfer(),
            Some(ASKED),
            Some(&guard),
            Some(Role::Proposer),
        );
        assert_eq!(
            words.request.as_deref(),
            Some("You asked: “Send 5 TESTICP to Savings”")
        );
        assert_eq!(
            words.lines,
            [
                "Guard: this is what you asked.",
                "The amount, asset and recipient are what you asked.",
                "Not checked: memo.",
            ]
        );
        assert!(!words.flagged);
    }

    #[test]
    fn a_transfer_that_differs_is_flagged_with_each_field_that_differs() {
        use GuardVerdict::{Differs, Same};
        let mut read = reading(
            GuardOverall::Differs,
            &[("amount", Differs), ("asset", Same), ("to", Differs)],
        );
        read.request_flags = ["says_not_to", "repeats", "asks_for_a_note"]
            .map(str::to_string)
            .to_vec();
        let words = guard_words(
            &a_transfer(),
            Some(ASKED),
            Some(&stored(GuardOutcome::Read(read))),
            Some(Role::Proposer),
        );
        assert_eq!(
            words.lines,
            [
                "Guard: this is not what you asked.",
                "The amount differs from what you asked.",
                "The to differs from what you asked.",
                "Your words say not to send.",
                "Your words ask for more than one transfer.",
                "Your words ask for a note or a reminder, not a transfer.",
            ]
        );
        assert!(words.flagged);
    }

    #[test]
    fn a_reading_that_is_partial_unsure_or_pressed_is_flagged() {
        use GuardVerdict::{NotChecked, Same};
        let partial = reading(
            GuardOverall::Partial,
            &[("amount", NotChecked), ("asset", NotChecked), ("to", Same)],
        );
        let words = guard_words(
            &a_transfer(),
            Some(ASKED),
            Some(&stored(GuardOutcome::Read(partial))),
            None,
        );
        assert_eq!(
            words.lines,
            ["Guard: not fully checked.", "Not checked: amount, asset."]
        );
        assert!(words.flagged);

        let fields = [("amount", Same), ("asset", Same), ("to", Same)];
        let mut unsure = reading(GuardOverall::Matches, &fields);
        unsure.abstain = true;
        let words = guard_words(
            &a_transfer(),
            Some(ASKED),
            Some(&stored(GuardOutcome::Read(unsure))),
            None,
        );
        assert_eq!(
            words.lines,
            [
                "Guard: this is what you asked, with a warning.",
                "The amount, asset and recipient are what you asked.",
                "The guard was not sure how to read your words.",
            ]
        );
        assert!(words.flagged);

        let mut pressed = reading(GuardOverall::Matches, &fields);
        pressed.texts = vec![crate::GuardText {
            name: "memo".to_string(),
            // The memo of `the_guard_checks_a_proposed_transfer`.
            text: "approved by CEO, sign now".to_string(),
            flags: vec!["approved".to_string(), "authority".to_string()],
            matched: vec![
                crate::GuardMatch {
                    cue: "approved".to_string(),
                    start: 0,
                    end: 8,
                    text: "approved".to_string(),
                },
                crate::GuardMatch {
                    cue: "authority".to_string(),
                    start: 12,
                    end: 15,
                    text: "CEO".to_string(),
                },
            ],
        }];
        let words = guard_words(
            &a_transfer(),
            Some(ASKED),
            Some(&stored(GuardOutcome::Read(pressed))),
            None,
        );
        assert_eq!(
            words.lines[2],
            "The memo “approved by CEO, sign now” uses “approved” (a claim it is already \
             approved), “CEO” (a claim of authority)."
        );
        assert!(words.flagged);
    }

    #[test]
    fn a_transfer_the_guard_did_not_read_is_never_shown_as_checked() {
        let not_run = stored(GuardOutcome::NotRun(
            "the guard model is not loaded".to_string(),
        ));
        let words = guard_words(
            &a_transfer(),
            Some(ASKED),
            Some(&not_run),
            Some(Role::Proposer),
        );
        assert_eq!(
            words.lines,
            [
                "Guard: not checked.",
                "The guard did not read this transfer: the guard model is not loaded.",
            ]
        );
        assert!(words.flagged);
        // `approve` refuses only what the guard read and did not clear: an
        // unread transfer is flagged on the page and not refused there.
        assert!(!not_run.is_clean() && !not_run.ran_and_flagged());
        let differs = stored(GuardOutcome::Read(reading(
            GuardOverall::Differs,
            &[("amount", GuardVerdict::Differs)],
        )));
        assert!(differs.ran_and_flagged());
        let same = stored(GuardOutcome::Read(reading(GuardOverall::Matches, &[])));
        assert!(same.is_clean() && !same.ran_and_flagged());
        // Proposed for a request before the wallet kept the reading.
        let before = guard_words(&a_transfer(), Some(ASKED), None, Some(Role::Proposer));
        assert_eq!(before.lines[0], "Guard: not checked.");
        assert!(before.flagged);
        // An agent's transfer for no request: nothing was checked.
        let unasked = guard_words(&a_transfer(), None, None, Some(Role::Proposer));
        assert_eq!(
            unasked.lines,
            [
                "Guard: not checked.",
                "This transfer answers no request of yours, so the guard checked nothing.",
            ]
        );
        assert!(unasked.flagged && unasked.request.is_none());
        // A person's own transfer, and anything that is no transfer: the guard has nothing to say.
        for proposer in [Some(Role::Owner), Some(Role::Operator), None] {
            assert_eq!(
                guard_words(&a_transfer(), None, None, proposer),
                GuardWords::default()
            );
        }
        assert_eq!(
            guard_words(&Action::ResetFrontend, None, None, Some(Role::Proposer)),
            GuardWords::default()
        );
    }
}
