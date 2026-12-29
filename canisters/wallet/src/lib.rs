//! Firmware of a self-owned chain-key wallet canister.
//!
//! The install arguments, `status`, state in stable memory, the claim,
//! members, the policy with its pending actions, the audit log, the
//! certified pages, the accounts of each kind with their balances and
//! transfers, and the self-upgrade to a signed release. The interface test
//! lists the methods of `candid/wallet.did` not implemented yet.

mod access;
mod accounts;
mod actions;
mod assets;
mod bitcoin_canister;
mod btc;
mod calls;
mod channel;
mod claim;
mod contacts;
mod ed25519;
mod evm;
mod evm_rpc;
mod frontend;
mod governance;
mod guard;
mod http;
mod icrc;
mod keys;
mod management;
mod passkey;
mod policy;
mod sending;
mod storage;
mod terms;
mod types;
mod upgrade;
mod words;

pub use self::guard::{
    EARLIER_SHA256 as GUARD_EARLIER_SHA256, FILE_BYTES as GUARD_FILE_BYTES,
    FILE_SHA256 as GUARD_FILE_SHA256, MAX_CHUNK as GUARD_MAX_CHUNK,
};
pub use access::{
    NOT_A_MEMBER, NOT_A_PROPOSER, NOT_A_RUNNER, NOT_AN_APPROVER, NOT_AN_OWNER,
    NOT_AN_OWNER_OR_OPERATOR, NOT_CLAIMED,
};
pub use claim::message as claim_message;
pub use frontend::{ASSETS_WASM_SHA256, DEFAULT_UI, MAX_UPLOADERS};
pub use http::{CONTENT_SECURITY_POLICY, FRONTEND_CONTENT_SECURITY_POLICY};
pub use types::*;
pub use upgrade::{FIRST_RESEND_NS, MAX_INSTALL_SENDS, cycles_to_upgrade};
pub use words::{join_code, shown_hash};

use accounts::StoredAccount;
use actions::{
    APPROVAL_WINDOW_NS, JOIN_WINDOW_NS, MAX_OPEN_ACTIONS, MAX_OPEN_BY_PROPOSER,
    MAX_OPEN_JOIN_REQUESTS, StoredPending,
};
use calls::CallFailure;
use candid::{Nat, Principal};
use policy::Spend;
use release::ReleaseManifest;
use serde_bytes::ByteBuf;
use std::cell::Cell;
use storage::{StoredAuditEntry, StoredMember};

#[ic_cdk::init]
fn init(arg: WalletArg) {
    let WalletArg::Init(args) = arg else {
        ic_cdk::trap("install needs WalletArg::Init");
    };
    let now = ic_cdk::api::time();
    if let Err(reason) = args.validate(now) {
        ic_cdk::trap(format!("invalid InitArgs: {reason}"));
    }
    storage::set_config(args.into());
    storage::set_policy(policy::default_policy());
    storage::set_tracked(assets::initial(storage::bitcoin_network()));
    add_defaults_now(now);
    http::certify();
    schedule_timer(now);
}

// A trap here makes the IC keep the running version: an upgrade either reads
// all of the state or does not happen.
#[ic_cdk::post_upgrade]
fn post_upgrade(arg: WalletArg) {
    let WalletArg::Upgrade(args) = arg else {
        ic_cdk::trap("an upgrade needs WalletArg::Upgrade");
    };
    let frontend = args.as_ref().and_then(|args| args.frontend);
    let owner_claim = args.as_ref().and_then(|args| args.owner_claim.clone());
    let network = args.and_then(|args| args.bitcoin_network);
    if let Some(fixed) = storage::fixed_bitcoin_network()
        && network.is_some_and(|asked| asked != fixed)
    {
        ic_cdk::trap(format!(
            "the wallet's Bitcoin network is {fixed:?}, and its Bitcoin and EVM accounts keep it"
        ));
    }
    if let Err(reason) = storage::migrate(network).and_then(|()| storage::check()) {
        ic_cdk::trap(format!("the upgrade cannot read the state: {reason}"));
    }
    // A wallet names its frontend once, and keeps it; its timer then puts
    // the release's UI there.
    if let Some(canister) = frontend
        && storage::frontend().is_none()
    {
        storage::set_frontend(Some(storage::FrontendState {
            canister,
            uploaders: Vec::new(),
            install_due: true,
        }));
    }
    // A frontend no uploader was let onto holds a release's UI and nothing
    // else, so it gets this release's. One with an uploader keeps its files
    // until an owner approves the default UI back.
    if let Some(mut state) = storage::frontend()
        && state.uploaders.is_empty()
        && !state.install_due
    {
        state.install_due = true;
        storage::set_frontend(Some(state));
    }
    let now = ic_cdk::api::time();
    // Whoever installs this upgrade may open a claim for one more owner, by
    // a passkey. A wallet that nobody claimed has its first claim instead.
    if let Some(claim) = owner_claim {
        if let Err(reason) = claim.validate(now) {
            ic_cdk::trap(format!("invalid UpgradeArgs: {reason}"));
        }
        if !storage::is_claimed() {
            ic_cdk::trap("invalid UpgradeArgs: owner_claim is for a wallet that has an owner");
        }
        storage::set_owner_claim(Some(storage::PendingClaim {
            public_key: claim.public_key,
            expires_at_ns: claim.expires_at_ns,
        }));
    }
    add_defaults_now(now);
    http::certify();
    // The guard file this release pins, if the owners uploaded it, or the one the release before pinned, which
    // then runs until they upload this release's; any other file stays unloaded.
    let _ = guard::reload();
    // This version runs, so an install the wallet sent itself ran.
    let mut upgrade = storage::upgrade();
    if let Some((id, version)) = upgrade.installed() {
        storage::set_upgrade(upgrade);
        end_upgrade(
            id,
            Ok(Outcome::Done),
            AuditEvent::UpgradeInstalled(version),
            now,
        );
    }
    // An upgrade turns the timer off.
    schedule_timer(now);
}

/// Makes the caller the first owner. See `claim::check` for what it refuses.
/// On a claimed wallet it makes the caller one more owner, by its passkey,
/// when an upgrade's arguments opened a claim for one (`claim_owner`).
#[ic_cdk::update]
fn claim(args: ClaimArgs) -> Result<Member, WalletError> {
    let caller = ic_cdk::api::msg_caller();
    let now = ic_cdk::api::time();
    let Some(config) = storage::config() else {
        ic_cdk::trap("the wallet has no configuration");
    };
    if storage::is_claimed() {
        return claim_owner(config, args, caller, now);
    }
    claim::check(
        config.claim.as_ref(),
        storage::is_claimed(),
        ic_cdk::api::canister_self(),
        caller,
        now,
        &args.signature,
    )?;
    if let Some(passkey) = &args.passkey {
        passkey::check(passkey, caller)?;
    }
    let member = StoredMember {
        role: Role::Owner,
        label: "first owner".to_string(),
        added_at_ns: now,
        added_by: None,
    };
    storage::complete_claim(caller, member.clone());
    if let Some(passkey) = args.passkey {
        storage::add_passkey(storage::StoredPasskey {
            member: caller,
            credential_id: passkey.credential_id,
            public_key: passkey.public_key,
        });
    }
    audit(caller, AuditEvent::Claimed, now);
    Ok(member.into_member(caller))
}

/// The label of an owner that a claim for one more owner made.
const CLAIMED_OWNER_LABEL: &str = "owner by passkey claim";

/// Makes the caller one more owner of a claimed wallet, with the claim that
/// an upgrade's arguments opened: the claim key signed for the caller, and
/// the caller is the passkey it brings, which the wallet keeps. The claim is
/// spent with it.
fn claim_owner(
    config: storage::Config,
    args: ClaimArgs,
    caller: Principal,
    now: u64,
) -> Result<Member, WalletError> {
    claim::check_owner(
        config.owner_claim.as_ref(),
        ic_cdk::api::canister_self(),
        caller,
        now,
        &args.signature,
    )?;
    let Some(passkey) = args.passkey else {
        return Err(WalletError::Forbidden(
            "an owner claims with a passkey of the wallet's page".to_string(),
        ));
    };
    let action = Action::AddMember {
        id: caller,
        role: Role::Owner,
        label: CLAIMED_OWNER_LABEL.to_string(),
        passkey: Some(passkey.clone()),
    };
    check_not_uploader(&action)?;
    check_approver_passkey(&action)?;
    let mut governance = storage::governance();
    governance.apply(&action, caller, now)?;
    storage::save_governance(&governance);
    storage::add_passkey(storage::StoredPasskey {
        member: caller,
        credential_id: passkey.credential_id,
        public_key: passkey.public_key,
    });
    storage::set_owner_claim(None);
    audit(caller, AuditEvent::Claimed, now);
    storage::member(caller)
        .map(|member| member.into_member(caller))
        .ok_or(WalletError::NotAMember)
}

/// The caller's membership; `None` for anyone who is not a member.
#[ic_cdk::query(guard = "access::claimed")]
fn whoami() -> Option<Member> {
    let caller = ic_cdk::api::msg_caller();
    storage::member(caller).map(|member| member.into_member(caller))
}

#[ic_cdk::query(guard = "access::member")]
fn members() -> Result<Vec<Member>, WalletError> {
    Ok(storage::members())
}

#[ic_cdk::query(guard = "access::member")]
fn policy() -> Result<Policy, WalletError> {
    Ok(storage::policy())
}

/// The open actions, oldest first.
#[ic_cdk::query(guard = "access::member")]
fn pending() -> Result<Vec<Pending>, WalletError> {
    let now = ic_cdk::api::time();
    Ok(storage::open_actions(now)
        .into_iter()
        .map(|(id, pending)| pending.view(id, now))
        .collect())
}

/// The owners' contacts, in id order (decision 0015). A proposer reads them
/// too: the agent proposes by their names.
#[ic_cdk::query(guard = "access::member")]
fn contacts() -> Result<Vec<Contact>, WalletError> {
    Ok(storage::contacts()
        .into_iter()
        .map(|(id, contact)| contact.view(id))
        .collect())
}

/// The wallet's accounts, in id order.
#[ic_cdk::query(guard = "access::member")]
fn accounts() -> Result<Vec<Account>, WalletError> {
    let wallet = ic_cdk::api::canister_self();
    Ok(storage::accounts()
        .into_iter()
        .filter(|(_, account)| account.is_listed())
        .map(|(id, account)| account.view(id, wallet))
        .collect())
}

/// Adds an account: the next index of its kind, held by the wallet. Adding
/// one moves nothing, so it needs no approval. A Bitcoin or EVM account asks
/// the management canister for the public key of its derivation path first.
#[ic_cdk::update(guard = "access::owner_or_operator")]
async fn add_account(args: AddAccountArgs) -> Result<Account, WalletError> {
    let caller = ic_cdk::api::msg_caller();
    check_not_installing(ic_cdk::api::time())?;
    let index = accounts::check_new(&args, storage::accounts().iter().map(|(_, a)| a))?;
    contacts::check_label_free(&args.label, &storage::contacts())?;
    let public_key = account_key(args.kind, index).await?;
    if public_key.is_some() {
        // Other calls ran meanwhile.
        if !matches!(
            storage::member(caller).map(|member| member.role),
            Some(Role::Owner | Role::Operator)
        ) {
            return Err(WalletError::Forbidden(
                "the caller is no longer an owner or an operator".to_string(),
            ));
        }
        let again = accounts::check_new(&args, storage::accounts().iter().map(|(_, a)| a))?;
        if again != index {
            return Err(WalletError::InvalidArgument(
                "another account of this kind was added meanwhile; add this one again".to_string(),
            ));
        }
    }
    let now = ic_cdk::api::time();
    let account = StoredAccount::new(args.kind, args.label, index, public_key, Some(caller), now);
    let id = storage::add_account(account.clone());
    audit(caller, AuditEvent::AccountAdded(id), now);
    Ok(account.view(id, ic_cdk::api::canister_self()))
}

/// Renames an account. Its name is only how people find it, and every
/// screen shows its address beside it, so owners rename without approval;
/// the name must be one no other account has (decision 0016).
#[ic_cdk::update(guard = "access::owner_or_operator")]
fn rename_account(args: RenameAccountArgs) -> Result<Account, WalletError> {
    let caller = ic_cdk::api::msg_caller();
    check_not_installing(ic_cdk::api::time())?;
    let (id, mut account) = storage::listed_account(args.account)
        .filter(|(id, _)| *id == args.account)
        .ok_or_else(|| WalletError::NotFound(format!("account {}", args.account)))?;
    governance::check_label(&args.label)?;
    let all = storage::accounts();
    accounts::check_unique(&args.label, Some(id), all.iter().map(|(id, a)| (*id, a)))?;
    contacts::check_label_free(&args.label, &storage::contacts())?;
    let from = std::mem::replace(&mut account.label, args.label.trim().to_string());
    account.renamed_by = Some(caller);
    storage::set_account(id, account.clone());
    let now = ic_cdk::api::time();
    audit(
        caller,
        AuditEvent::AccountRenamed {
            account: id,
            from,
            to: account.label.clone(),
        },
        now,
    );
    Ok(account.view(id, ic_cdk::api::canister_self()))
}

/// The public key of account `index` of `kind`, checked to make an
/// address; an Internet Computer account has none. An EVM account's key is
/// under the subnet key of the wallet's network.
async fn account_key(kind: AccountKind, index: u32) -> Result<Option<Vec<u8>>, WalletError> {
    let path = match kind {
        AccountKind::InternetComputer => return Ok(None),
        AccountKind::Bitcoin(network) => keys::bitcoin(network, index),
        AccountKind::Evm => keys::evm(storage::bitcoin_network(), index),
    };
    let key = keys::public_key(&path)
        .await
        .map_err(WalletError::ChainError)?;
    let checked = match kind {
        AccountKind::Bitcoin(network) => btc::address(&key, network).map(drop),
        _ => evm::address(&key).map(drop),
    };
    checked.map_err(WalletError::ChainError)?;
    Ok(Some(key))
}

thread_local! {
    /// Whether the wallet has account 0 of each kind. On the heap: a new
    /// version checks again.
    static DEFAULTS_DONE: Cell<bool> = const { Cell::new(false) };
    /// Whether the timer is adding a default account now.
    static ADDING_DEFAULTS: Cell<bool> = const { Cell::new(false) };
    /// When the timer next tries to add a default account, and how long it
    /// waited last.
    static DEFAULTS_RETRY: Cell<(u64, u64)> = const { Cell::new((0, 0)) };
}

/// How long the timer first waits to try a default account again; each
/// later wait doubles, up to a day.
const DEFAULTS_FIRST_WAIT_NS: u64 = 60 * 1_000_000_000;

/// The default accounts the wallet lacks: account 0 of each kind, held by
/// the wallet. The heap remembers once there are none.
fn missing_defaults() -> Vec<AccountKind> {
    if DEFAULTS_DONE.get() {
        return Vec::new();
    }
    let accounts = storage::accounts();
    let missing =
        accounts::missing_defaults(storage::bitcoin_network(), accounts.iter().map(|(_, a)| a));
    DEFAULTS_DONE.set(missing.is_empty());
    missing
}

/// Stores default account `kind`, made by the wallet, unless another
/// account of that kind took index 0 meanwhile. The audit log has no entry
/// for it: every wallet has its default accounts, and nobody chose them.
fn add_default(kind: AccountKind, public_key: Option<Vec<u8>>, now: u64) {
    let accounts = storage::accounts();
    if accounts::next_index(kind, accounts.iter().map(|(_, a)| a)) != 0 {
        return;
    }
    // One name per account (decision 0016): an owner may have taken the default name meanwhile.
    let label = accounts::free_label(
        accounts::default_label(kind),
        accounts.iter().map(|(_, a)| a),
    );
    let account = StoredAccount::new(kind, label, 0, public_key, None, now);
    storage::add_account(account);
}

/// Adds the default accounts that need no call: the Internet Computer one.
fn add_defaults_now(now: u64) {
    if missing_defaults().contains(&AccountKind::InternetComputer) {
        add_default(AccountKind::InternetComputer, None, now);
    }
}

/// When the timer next tries to add a default account.
fn defaults_at() -> Option<u64> {
    if ADDING_DEFAULTS.get() || missing_defaults().is_empty() {
        return None;
    }
    Some(DEFAULTS_RETRY.get().0)
}

/// Adds the default Bitcoin and EVM accounts, which need their public keys
/// from the management canister. A failure waits, longer each time, and
/// tries again; the keys come from the same subnet, so the others wait too.
async fn add_defaults() {
    if ADDING_DEFAULTS.replace(true) {
        return;
    }
    struct Adding;
    impl Drop for Adding {
        fn drop(&mut self) {
            ADDING_DEFAULTS.set(false);
            schedule_timer(ic_cdk::api::time());
        }
    }
    let _adding = Adding;
    add_defaults_now(ic_cdk::api::time());
    for kind in missing_defaults() {
        if kind == AccountKind::InternetComputer {
            continue;
        }
        let key = account_key(kind, 0).await;
        let now = ic_cdk::api::time();
        match key {
            Ok(key) if missing_defaults().contains(&kind) => add_default(kind, key, now),
            Ok(_) => {}
            Err(_) => {
                let (_, waited) = DEFAULTS_RETRY.get();
                let wait = waited
                    .saturating_mul(2)
                    .clamp(DEFAULTS_FIRST_WAIT_NS, policy::DAY_NS);
                DEFAULTS_RETRY.set((now.saturating_add(wait), wait));
                break;
            }
        }
    }
}

/// What an account holds of an asset, as its ledger, the Bitcoin canister or
/// an EVM chain's providers answer it now: `asset`, or ICP, or the account's
/// bitcoin. A ledger asset or EVM chain must be tracked, so no member makes
/// the wallet call a canister the owners did not choose. A Bitcoin balance
/// counts outputs with at least one confirmation, less what the wallet's
/// transactions spend, plus their change. An EVM balance is the chain's at
/// its latest block, in wei.
#[ic_cdk::update(guard = "access::member")]
async fn balance(id: AccountId, asset: Option<Chain>) -> Result<Balance, WalletError> {
    check_not_installing(ic_cdk::api::time())?;
    let (id, account) = storage::listed_account(id)
        .ok_or_else(|| WalletError::NotFound(format!("account {id}")))?;
    let asset = assets::resolve(account.kind(), asset.as_ref(), &storage::tracked())?;
    let amount = match (account.kind(), assets::ledger(&asset)) {
        (AccountKind::InternetComputer, Some(ledger)) => {
            let owner = account.ledger_account(ic_cdk::api::canister_self());
            icrc::balance_of(ledger, owner)
                .await
                .map_err(WalletError::ChainError)?
        }
        (AccountKind::Bitcoin(network), _) => {
            Nat::from(sending::bitcoin_balance(id, &account, network).await?)
        }
        (AccountKind::Evm, _) => {
            let Chain::Evm(chain) = asset else {
                unreachable!("an EVM account holds EVM chains");
            };
            evm_rpc::balance(chain, &account.evm_address()?)
                .await
                .map_err(WalletError::ChainError)?
        }
        (kind, _) => {
            return Err(WalletError::InvalidArgument(format!(
                "a {kind:?} account has no balance of {asset:?} yet"
            )));
        }
    };
    Ok(Balance {
        account: id,
        asset,
        amount,
        as_of_ns: ic_cdk::api::time(),
    })
}

/// The most contract reads the wallet pays for in any hour, `evm_read`'s and
/// the token decimals a proposal asks for together: each costs the wallet
/// cycles for three HTTPS outcalls, and any member's page may ask.
pub const MAX_EVM_READS_PER_HOUR: usize = 120;

thread_local! {
    /// When each contract read of the last hour started. On the heap: an
    /// upgrade starts the count again.
    static EVM_READS: std::cell::RefCell<std::collections::VecDeque<u64>> =
        const { std::cell::RefCell::new(std::collections::VecDeque::new()) };
}

/// Counts one contract read at `now`, unless the hour's reads are spent.
fn take_evm_read(now: u64) -> bool {
    EVM_READS.with_borrow_mut(|reads| {
        while reads
            .front()
            .is_some_and(|at| now.saturating_sub(*at) >= policy::HOUR_NS)
        {
            reads.pop_front();
        }
        if reads.len() >= MAX_EVM_READS_PER_HOUR {
            return false;
        }
        reads.push_back(now);
        true
    })
}

/// Reads a contract on an EVM chain the wallet holds (decision 0020): what
/// a call of `data` to `to` returns at the chain's latest block, as at least
/// two of three providers agree. It sends no transaction and changes
/// nothing; a browser cannot ask the EVM RPC canister itself, which charges
/// cycles for each call, so the wallet asks and pays. Members only, and at
/// most `MAX_EVM_READS_PER_HOUR` an hour for the whole wallet.
#[ic_cdk::update(guard = "access::member")]
async fn evm_read(args: EvmReadArgs) -> Result<ByteBuf, WalletError> {
    let now = ic_cdk::api::time();
    check_not_installing(now)?;
    if !evm::holds(storage::bitcoin_network(), args.chain) {
        return Err(WalletError::InvalidArgument(format!(
            "the wallet holds no EVM chain {}",
            args.chain
        )));
    }
    let to = evm::parse_address(&args.to)
        .map_err(|error| WalletError::InvalidArgument(format!("`to`: {error}")))?;
    if args.data.len() < 4 || args.data.len() > evm::MAX_CALL_DATA {
        return Err(WalletError::InvalidArgument(format!(
            "a call's data is the 4 bytes that name its function and its arguments, at most {} \
             bytes",
            evm::MAX_CALL_DATA
        )));
    }
    let from = args
        .from
        .map(|id| {
            storage::listed_account(id)
                .ok_or_else(|| WalletError::NotFound(format!("account {id}")))
                .and_then(|(_, account)| account.evm_address())
        })
        .transpose()?;
    if !take_evm_read(now) {
        return Err(WalletError::Forbidden(format!(
            "the wallet reads contracts at most {MAX_EVM_READS_PER_HOUR} times an hour; try \
             again later"
        )));
    }
    evm_rpc::read(args.chain, from.as_ref(), &to, &args.data)
        .await
        .map(ByteBuf::from)
        .map_err(WalletError::ChainError)
}

/// Writes a chunk of the guard file (decision 0012). Owners only: the wallet pays for the bytes it receives.
#[ic_cdk::update(guard = "access::owner")]
fn guard_upload(args: GuardUploadArgs) -> Result<u64, WalletError> {
    guard::upload(&args)
}

/// Loads the uploaded guard file into the heap, only if it is the one this release pins.
#[ic_cdk::update(guard = "access::owner")]
fn guard_load() -> Result<GuardStatus, WalletError> {
    let status = guard::load()?;
    let release = status.release.clone().unwrap_or_default();
    audit(
        ic_cdk::api::msg_caller(),
        AuditEvent::GuardLoaded(release),
        ic_cdk::api::time(),
    );
    Ok(status)
}

/// The guard file this release pins, and which file is loaded.
#[ic_cdk::query(guard = "access::member")]
fn guard_status() -> GuardStatus {
    guard::status()
}

/// The guard's report on a transfer against the words of the owner's request it answers: for owners and
/// approvers, who decide on it, and as a query only, so it is free.
#[ic_cdk::query(guard = "access::approver")]
fn guard_check(action: ActionId) -> Result<GuardReport, WalletError> {
    guard::check(action)
}

/// The assets the accounts show, ICP first.
#[ic_cdk::query(guard = "access::member")]
fn assets() -> Result<Vec<Chain>, WalletError> {
    Ok(storage::tracked())
}

/// Tracks an ICRC-1 ledger, once it answers as one, or an EVM chain the
/// wallet's network holds. Tracking moves nothing, so it needs no approval.
/// A ledger's symbol and decimals are kept for the guard; tracking a ledger
/// that is already tracked reads them again.
#[ic_cdk::update(guard = "access::owner")]
async fn track_asset(asset: Chain) -> Result<Vec<Chain>, WalletError> {
    let caller = ic_cdk::api::msg_caller();
    check_not_installing(ic_cdk::api::time())?;
    // Tracking a ledger again reads its symbol and decimals again, such as one tracked by a release before the
    // wallet kept them.
    let again = |tracked: &[Chain]| matches!(asset, Chain::Icrc(_)) && tracked.contains(&asset);
    if !again(&storage::tracked()) {
        assets::check_track(&asset, &storage::tracked(), storage::bitcoin_network())?;
    }
    let mut token = None;
    if let Some(ledger) = assets::ledger(&asset) {
        icrc::check_ledger(ledger)
            .await
            .map_err(WalletError::ChainError)?;
        let (symbol, decimals) = icrc::token(ledger).await.map_err(WalletError::ChainError)?;
        token = Some(storage::StoredToken {
            ledger,
            symbol,
            decimals,
        });
        // Other calls ran meanwhile.
        if storage::member(caller).map(|member| member.role) != Some(Role::Owner) {
            return Err(WalletError::Forbidden(
                "the caller is no longer an owner".to_string(),
            ));
        }
    }
    let mut tracked = storage::tracked();
    if !again(&tracked) {
        assets::check_track(&asset, &tracked, storage::bitcoin_network())?;
        tracked.push(asset.clone());
        storage::set_tracked(tracked.clone());
    }
    if let Some(token) = token {
        storage::set_token(token);
    }
    audit(caller, AuditEvent::AssetTracked(asset), ic_cdk::api::time());
    Ok(tracked)
}

/// Stops showing an ICRC-1 token or an EVM chain. Its tokens stay where they
/// are, and its open transfers still run.
#[ic_cdk::update(guard = "access::owner")]
fn untrack_asset(asset: Chain) -> Result<Vec<Chain>, WalletError> {
    let caller = ic_cdk::api::msg_caller();
    let mut tracked = storage::tracked();
    assets::check_untrack(&asset, &tracked)?;
    tracked.retain(|tracked| *tracked != asset);
    storage::set_tracked(tracked.clone());
    audit(
        caller,
        AuditEvent::AssetUntracked(asset),
        ic_cdk::api::time(),
    );
    Ok(tracked)
}

/// Proposes an action. An owner's approval counts toward its quorum, so
/// with a quorum of one it is ready at once. A transfer that keeps its
/// asset's spending within the daily limit is ready at once too. A proposer
/// proposes only transfers, and its approval never counts: each one waits
/// for an owner or an approver. A transfer is stored with the asset it
/// sends, and the listed account it sends from.
///
/// A contract call on an EVM chain (decision 0020) is the one proposal that
/// calls out first: when it is a token's `transfer` or `approve`, the wallet
/// asks the token's contract how many of its smallest units make one, so
/// the approve page can show the amount as people write it.
#[ic_cdk::update(guard = "access::proposer")]
async fn propose(action: Action) -> Result<Pending, WalletError> {
    let decimals = token_decimals(&action).await?;
    propose_action(action, None, decimals)
}

/// Proposes a transfer that answers an owner's open request (decision 0012), so the guard can check it against
/// the owner's own words. A request has at most one transfer that is open or ran; once one is rejected, expires
/// or fails, another may answer it.
#[ic_cdk::update(guard = "access::proposer")]
fn propose_for(request: RequestId, action: Action) -> Result<Pending, WalletError> {
    propose_action(action, Some(request), None)
}

/// A contract call as `propose` checks it: its account, which must be a
/// listed EVM account, its chain, which the wallet must track, the call
/// itself, and for a member whose approval does not count, whom it pays.
fn check_evm_call(
    call: &EvmCallRequest,
    approves: bool,
) -> Result<(AccountId, evm::Checked), WalletError> {
    let (from, account) = storage::listed_account(call.from)
        .ok_or_else(|| WalletError::NotFound(format!("account {}", call.from)))?;
    if account.kind() != AccountKind::Evm {
        return Err(WalletError::InvalidArgument(format!(
            "account {} is not an EVM account, and only one calls a contract",
            call.from
        )));
    }
    assets::resolve(
        AccountKind::Evm,
        Some(&Chain::Evm(call.chain)),
        &storage::tracked(),
    )?;
    let checked = evm::check_call(call)?;
    if !approves {
        check_known_call(call, &checked)?;
    }
    Ok((from, checked))
}

/// Refuses a contract call by a member whose approval does not count unless
/// the wallet can read that it pays only addresses the owners know (decision
/// 0018, rule 4, and decision 0015): a token's `transfer` to one, or its
/// `approve` of one. A call that sends the chain's own token along pays its
/// contract too, which then must be known as well. Data the wallet cannot
/// read may pay anyone, so only an owner proposes it, unless the owners'
/// policy lets a proposer pay any address.
fn check_known_call(call: &EvmCallRequest, checked: &evm::Checked) -> Result<(), WalletError> {
    let rule = storage::policy().proposer_recipients();
    if rule == ProposerRecipients::Any {
        return Ok(());
    }
    let wallet = ic_cdk::api::canister_self();
    let own: Vec<String> = storage::accounts()
        .into_iter()
        .filter(|(_, account)| account.is_listed() && account.kind() == AccountKind::Evm)
        .map(|(id, account)| account.view(id, wallet).address)
        .collect();
    let contacts = storage::contacts();
    let known = |address: &evm::Address| {
        contacts::known_recipient(
            rule,
            AccountKind::Evm,
            &evm::checksummed(address),
            &own,
            &contacts,
            None,
        )
    };
    let paid = match evm::token_call(&call.data) {
        Some(evm::TokenCall::Transfer { to, .. }) => to,
        Some(evm::TokenCall::Approve { spender, .. }) => spender,
        None => {
            return Err(WalletError::PolicyViolation(
                "the wallet cannot read whom this call pays: it reads only a token's transfer \
                 and approve; an owner can propose it"
                    .to_string(),
            ));
        }
    };
    if !known(&paid) {
        return Err(WalletError::PolicyViolation(
            "the call pays, or lets spend, an address that is not a contact and not one of the \
             wallet's accounts; an owner can propose it, or add a contact"
                .to_string(),
        ));
    }
    if call.value != 0u8 && !known(&checked.to) {
        return Err(WalletError::PolicyViolation(
            "the call sends the chain's own token to a contract that is not a contact; an owner \
             can propose it, or add a contact"
                .to_string(),
        ));
    }
    Ok(())
}

/// How many of its smallest units make one of the token a contract call
/// transfers or approves, as the token's contract answers now; none for any
/// other action, for a contract that does not say, and once the hour's
/// reads are spent. The call is checked first, so a call `propose` will
/// refuse costs the wallet no read.
async fn token_decimals(action: &Action) -> Result<Option<u8>, WalletError> {
    let Action::EvmCall(call) = action else {
        return Ok(None);
    };
    let caller = ic_cdk::api::msg_caller();
    let governance = storage::governance();
    let role = governance.members.get(&caller).map(|member| member.role);
    check_may_propose(role, action, &governance)?;
    let (_, checked) = check_evm_call(call, governance.can_approve(&caller))?;
    if evm::token_call(&call.data).is_none() || !take_evm_read(ic_cdk::api::time()) {
        return Ok(None);
    }
    Ok(evm_rpc::token_decimals(call.chain, &checked.to).await)
}

fn propose_action(
    action: Action,
    request: Option<RequestId>,
    token_decimals: Option<u8>,
) -> Result<Pending, WalletError> {
    let mut action = action;
    let (caller, now) = (ic_cdk::api::msg_caller(), ic_cdk::api::time());
    let governance = storage::governance();
    let approves = governance.can_approve(&caller);
    let role = governance.members.get(&caller).map(|member| member.role);
    check_may_propose(role, &action, &governance)?;
    let answered = request
        .map(|id| open_request_for(id, &action, now))
        .transpose()?;
    let action_copy = action.clone();
    let spend = match &mut action {
        Action::Transfer(request) => {
            let (from, account) = storage::listed_account(request.from)
                .ok_or_else(|| WalletError::NotFound(format!("account {}", request.from)))?;
            let asset =
                assets::resolve(account.kind(), request.asset.as_ref(), &storage::tracked())?;
            request.from = from;
            request.asset = Some(asset.clone());
            let amount = sending::check_transfer(request, &account)?;
            if !approves {
                check_known_recipient(request, account.kind(), answered.as_ref())?;
            }
            Some((asset, amount))
        }
        Action::SetContact { addresses, .. } => {
            let checked = check_contact(&action_copy)?;
            *addresses = checked;
            None
        }
        Action::RemoveContact(_) => {
            check_contact(&action_copy)?;
            None
        }
        Action::Upgrade {
            version,
            wasm_sha256,
        } => {
            upgrade::check_action(version, wasm_sha256)?;
            None
        }
        Action::HandOverControl {
            controller,
            controller_module_hash,
            controller_policy_sha256,
        } => {
            check_hand_over(controller, controller_module_hash, controller_policy_sha256)?;
            None
        }
        Action::AuthorizeUploader(uploader) => {
            check_uploader(*uploader, &governance)?;
            None
        }
        Action::ResetFrontend => {
            storage::frontend().ok_or_else(no_frontend)?;
            None
        }
        Action::EvmCall(call) => {
            let (from, checked) = check_evm_call(call, approves)?;
            call.from = from;
            // In its canonical form, so the words name one address.
            call.to = evm::checksummed(&checked.to);
            None
        }
        _ => {
            check_not_uploader(&action)?;
            check_approver_passkey(&action)?;
            governance.check(&action, caller, now)?;
            None
        }
    };
    storage::close_expired(now);
    let open = storage::open_actions(now);
    if open.iter().filter(|(_, p)| !p.is_join_request()).count() >= MAX_OPEN_ACTIONS {
        return Err(WalletError::Forbidden(format!(
            "at most {MAX_OPEN_ACTIONS} actions can be open at once"
        )));
    }
    if !approves
        && open.iter().filter(|(_, p)| p.proposed_by == caller).count() >= MAX_OPEN_BY_PROPOSER
    {
        return Err(WalletError::Forbidden(format!(
            "a proposer can have at most {MAX_OPEN_BY_PROPOSER} actions open at once"
        )));
    }
    let terms = match &spend {
        Some((asset, amount)) => {
            let spent = sending::spent(asset, now, None);
            let spend = Spend {
                chain: asset,
                amount,
                spent: &spent,
            };
            policy::terms(&governance.policy, ActionKind::Transfer, Some(&spend))
        }
        None => policy::terms(&governance.policy, action.kind(), None),
    };
    let approvals = if approves { vec![caller] } else { vec![] };
    let mut pending = StoredPending::new(action, caller, approvals, terms, APPROVAL_WINDOW_NS, now);
    pending.request = request;
    pending.token_decimals = token_decimals;
    // The guard reads the transfer here, in the update call, so the whole
    // subnet agrees on what it said (decision 0019). It only adds words for
    // the approver: a transfer it flags is still proposed.
    if let (Some((_, asked)), Action::Transfer(transfer)) = (&answered, &pending.action) {
        pending.guard = Some(guard::at_proposal(transfer, caller, &asked.text));
    }
    let id = storage::add_action(pending.clone());
    if let Some((request_id, mut stored)) = answered {
        stored.answers.push(id);
        storage::set_request(request_id, stored);
    }
    audit(caller, AuditEvent::Proposed(id), now);
    Ok(pending.view(id, now))
}

/// The roles that never approve, which an operator may give or take.
fn approves_nothing(role: Role) -> bool {
    matches!(role, Role::Viewer | Role::Proposer | Role::Operator)
}

/// Refuses an action the caller's role may not propose. A proposer proposes
/// only transfers. An operator, the frontend's member (decision 0018),
/// proposes transfers, contract calls that pay whom the owners know
/// (decision 0020), members that never approve, contacts, upgrades and the
/// frontend's actions, each of which an owner approves on the wallet's own
/// page; never the policy, the hand-over of control or an extension, which
/// change who controls funds wholesale, and never an owner or an approver.
fn check_may_propose(
    role: Option<Role>,
    action: &Action,
    governance: &governance::Governance,
) -> Result<(), WalletError> {
    let member_role = |id: &Principal| governance.members.get(id).map(|member| member.role);
    match (role, action) {
        (Some(Role::Owner), _) => Ok(()),
        (Some(Role::Proposer), Action::Transfer(_)) => Ok(()),
        (Some(Role::Proposer), _) => Err(WalletError::Forbidden(
            "a proposer proposes only transfers".to_string(),
        )),
        (
            Some(Role::Operator),
            Action::Transfer(_)
            | Action::SetContact { .. }
            | Action::RemoveContact(_)
            | Action::Upgrade { .. }
            | Action::AuthorizeUploader(_)
            | Action::ResetFrontend
            | Action::EvmCall(_),
        ) => Ok(()),
        (Some(Role::Operator), Action::AddMember { role, .. }) if approves_nothing(*role) => Ok(()),
        (Some(Role::Operator), Action::ChangeRole { id, role })
            if approves_nothing(*role) && member_role(id).is_some_and(approves_nothing) =>
        {
            Ok(())
        }
        (Some(Role::Operator), Action::RemoveMember(id))
            if member_role(id).is_some_and(approves_nothing) =>
        {
            Ok(())
        }
        (Some(Role::Operator), _) => Err(WalletError::Forbidden(
            "an operator proposes transfers, contract calls, contacts, upgrades, the frontend's \
             actions and members who never approve; an owner proposes the rest"
                .to_string(),
        )),
        _ => Err(WalletError::Forbidden(access::NOT_A_PROPOSER.to_string())),
    }
}

fn no_frontend() -> WalletError {
    WalletError::NotFound("the wallet has no frontend canister".to_string())
}

/// Refuses an uploader who is anything else (decision 0018): a member, the
/// wallet, its frontend, the anonymous principal or an uploader already.
fn check_uploader(
    uploader: Principal,
    governance: &governance::Governance,
) -> Result<(), WalletError> {
    let frontend = storage::frontend().ok_or_else(no_frontend)?;
    if uploader == Principal::anonymous()
        || uploader == ic_cdk::api::canister_self()
        || uploader == frontend.canister
        || uploader == Principal::management_canister()
    {
        return Err(WalletError::InvalidArgument(format!(
            "{uploader} cannot be an uploader"
        )));
    }
    if governance.members.contains_key(&uploader) {
        return Err(WalletError::Forbidden(format!(
            "{uploader} is a member, and an uploader is not one"
        )));
    }
    if frontend.uploaders.contains(&uploader) {
        return Err(WalletError::InvalidArgument(format!(
            "{uploader} is an uploader already"
        )));
    }
    if frontend.uploaders.len() >= frontend::MAX_UPLOADERS {
        return Err(WalletError::Forbidden(format!(
            "the frontend has at most {} uploaders",
            frontend::MAX_UPLOADERS
        )));
    }
    Ok(())
}

/// Refuses to make an uploader a member: an uploader only uploads. The same
/// goes for the principal the frontend is being asked to let upload, while
/// that call is on its way.
fn check_not_uploader(action: &Action) -> Result<(), WalletError> {
    check_not_authorizing(action)?;
    let id = match action {
        Action::AddMember { id, .. } => id,
        _ => return Ok(()),
    };
    let uploaders = storage::frontend().map(|frontend| frontend.uploaders);
    if uploaders.is_some_and(|uploaders| uploaders.contains(id)) {
        return Err(WalletError::Forbidden(format!(
            "{id} uploads to the frontend, and an uploader is not a member"
        )));
    }
    Ok(())
}

/// Refuses, for now, to make a member of the principal the frontend is being
/// asked to let upload. `execute_frontend` checked that it is no member
/// before it called the frontend, and writes it down as an uploader when the
/// call returns; a member added in between would be both (decision 0018,
/// rule 3). Once that call ends the principal is an uploader, or it is not.
fn check_not_authorizing(action: &Action) -> Result<(), WalletError> {
    match action {
        Action::AddMember { id, .. } if AUTHORIZING.get() == Some(*id) => {
            Err(WalletError::Forbidden(format!(
                "{id} is being let upload to the frontend, and an uploader is not a member; try \
                 this again once that ends"
            )))
        }
        _ => Ok(()),
    }
}

/// Refuses to make an owner or an approver without a passkey of its own
/// (decision 0018, rule 1). The IC cannot tell where a passkey was made, so
/// this does not prove the member signs only on the wallet's page; it keeps
/// every approving member a WebAuthn key, never a key a frontend or a CLI
/// holds as such.
fn check_approver_passkey(action: &Action) -> Result<(), WalletError> {
    match action {
        Action::AddMember { id, passkey, .. } if passkey.is_some() || approving(action) => {
            match passkey {
                Some(passkey) => passkey::check_member(passkey, *id),
                None => Err(no_passkey(*id)),
            }
        }
        Action::ChangeRole { id, .. } if approving(action) => {
            if storage::passkeys().iter().any(|kept| kept.member == *id) {
                Ok(())
            } else {
                Err(no_passkey(*id))
            }
        }
        _ => Ok(()),
    }
}

/// Whether `action` makes an owner or an approver.
fn approving(action: &Action) -> bool {
    match action {
        Action::AddMember { role, .. } | Action::ChangeRole { role, .. } => policy::approves(*role),
        _ => false,
    }
}

fn no_passkey(id: Principal) -> WalletError {
    WalletError::Forbidden(format!(
        "{id} has no passkey: an owner or an approver approves with a passkey of the wallet's page"
    ))
}

/// The open request `id`, if a transfer may answer it now: none of its answers is open or ran.
fn open_request_for(
    id: RequestId,
    action: &Action,
    now: u64,
) -> Result<(RequestId, storage::StoredRequest), WalletError> {
    if !matches!(action, Action::Transfer(_)) {
        return Err(WalletError::InvalidArgument(
            "only a transfer answers a request".to_string(),
        ));
    }
    let stored =
        storage::request(id).ok_or_else(|| WalletError::NotFound(format!("request {id}")))?;
    if stored.closed_at_ns.is_some() {
        return Err(WalletError::Forbidden(format!("request {id} is closed")));
    }
    // Terms come before the transfer (decision 0014): once a request has them, only confirmed ones let it be answered.
    if let Some(terms) = &stored.terms
        && terms.confirmed.is_none()
    {
        return Err(WalletError::Forbidden(if terms.declined.is_some() {
            format!("an owner said no to the terms of request {id}; propose terms again")
        } else {
            format!("the terms of request {id} wait for an owner to confirm them")
        }));
    }
    let live = stored.answers.iter().find(|answer| {
        storage::action(**answer).is_some_and(|pending| {
            matches!(
                pending.view(**answer, now).state,
                ActionState::Waiting | ActionState::Ready | ActionState::Executed(_)
            )
        })
    });
    if let Some(answer) = live {
        return Err(WalletError::Forbidden(format!(
            "request {id} already has action {answer}"
        )));
    }
    Ok((id, stored))
}

/// Checks a contact action against the contacts and the account labels as
/// they are now, and returns a `SetContact`'s addresses in canonical form.
fn check_contact(action: &Action) -> Result<Vec<ContactAddress>, WalletError> {
    let labels: Vec<String> = storage::accounts()
        .into_iter()
        .filter(|(_, account)| account.is_listed())
        .map(|(_, account)| account.label)
        .collect();
    contacts::check(
        action,
        &storage::contacts(),
        &labels,
        storage::bitcoin_network(),
    )
}

/// Refuses a proposer's transfer to a recipient the owners do not know, under
/// the policy's `proposer_recipients` (decision 0015).
fn check_known_recipient(
    transfer: &TransferRequest,
    kind: AccountKind,
    answered: Option<&(RequestId, storage::StoredRequest)>,
) -> Result<(), WalletError> {
    let wallet = ic_cdk::api::canister_self();
    let own: Vec<String> = storage::accounts()
        .into_iter()
        .filter(|(_, account)| account.is_listed() && account.kind() == kind)
        .map(|(id, account)| account.view(id, wallet).address)
        .collect();
    let rule = storage::policy().proposer_recipients();
    let request = answered.map(|(_, stored)| stored.text.as_str());
    if contacts::known_recipient(
        rule,
        kind,
        &transfer.to,
        &own,
        &storage::contacts(),
        request,
    ) {
        Ok(())
    } else {
        Err(WalletError::PolicyViolation(
            "the recipient is not a contact, not one of the wallet's accounts and not written in \
             the owner's request; an owner can propose it, or add a contact"
                .to_string(),
        ))
    }
}

/// The most requests open at once, so the agent's list stays short.
pub const MAX_OPEN_REQUESTS: usize = 16;

/// Writes down what the caller asks their agent to do, in their own words (decision 0012). Owners only: the guard
/// checks the agent's transfer against these words, so no one else may write them.
#[ic_cdk::update(guard = "access::owner")]
fn ask(text: String) -> Result<Request, WalletError> {
    let (caller, now) = (ic_cdk::api::msg_caller(), ic_cdk::api::time());
    let text = text.trim().to_string();
    if text.is_empty() || text.len() > ::guard::MAX_REQUEST_BYTES {
        return Err(WalletError::InvalidArgument(format!(
            "a request is 1 to {} bytes",
            ::guard::MAX_REQUEST_BYTES
        )));
    }
    if storage::open_requests().len() >= MAX_OPEN_REQUESTS {
        return Err(WalletError::Forbidden(format!(
            "at most {MAX_OPEN_REQUESTS} requests can be open at once"
        )));
    }
    let stored = storage::StoredRequest {
        text,
        asked_by: caller,
        asked_at_ns: now,
        closed_at_ns: None,
        answers: Vec::new(),
        terms: None,
    };
    let id = storage::add_request(stored.clone());
    audit(caller, AuditEvent::Asked(id), now);
    Ok(stored.view(id))
}

/// The open requests, oldest first: what the agent is asked to do.
#[ic_cdk::query(guard = "access::member")]
fn requests() -> Result<Vec<Request>, WalletError> {
    Ok(storage::open_requests()
        .into_iter()
        .map(|(id, request)| request.view(id))
        .collect())
}

/// One request, open or closed: what the transfers that answer it are checked against.
#[ic_cdk::query(guard = "access::member")]
fn request(id: RequestId) -> Result<Request, WalletError> {
    storage::request(id)
        .map(|request| request.view(id))
        .ok_or_else(|| WalletError::NotFound(format!("request {id}")))
}

/// An open request whose terms may still change: none of its transfers has been proposed yet.
fn unanswered_request(id: RequestId) -> Result<storage::StoredRequest, WalletError> {
    let stored =
        storage::request(id).ok_or_else(|| WalletError::NotFound(format!("request {id}")))?;
    if stored.closed_at_ns.is_some() {
        return Err(WalletError::Forbidden(format!("request {id} is closed")));
    }
    if !stored.answers.is_empty() {
        return Err(WalletError::Forbidden(format!(
            "request {id} has an answer, so its terms are fixed"
        )));
    }
    Ok(stored)
}

/// Writes the terms the caller reads in an owner's open request (decision 0014): the token, who is paid, the most
/// and the latest time, in its own words. It replaces the request's earlier draft and what the owners said to it,
/// and the request takes no transfer until an owner confirms the new one on the wallet's own page. A request takes
/// at most three drafts, and none once a transfer answers it.
#[ic_cdk::update(guard = "access::proposer")]
fn propose_terms(id: RequestId, draft: TermsDraft) -> Result<Request, WalletError> {
    let (caller, now) = (ic_cdk::api::msg_caller(), ic_cdk::api::time());
    let draft = terms::check_draft(draft)?;
    let mut stored = unanswered_request(id)?;
    let version = stored.terms.as_ref().map_or(0, |terms| terms.version) + 1;
    if version > terms::MAX_DRAFTS {
        return Err(WalletError::Forbidden(format!(
            "request {id} has had {} drafts of terms; ask the owner to write a new request",
            terms::MAX_DRAFTS
        )));
    }
    stored.terms = Some(RequestTerms {
        draft,
        version,
        drafted_by: caller,
        drafted_at_ns: now,
        confirmed: None,
        declined: None,
    });
    storage::set_request(id, stored.clone());
    audit(caller, AuditEvent::TermsProposed(id), now);
    Ok(stored.view(id))
}

/// The terms of request `id` at `version`, which an owner may still answer: neither confirmed nor refused.
fn draft_to_answer(
    stored: &mut storage::StoredRequest,
    id: RequestId,
    version: u32,
) -> Result<&mut RequestTerms, WalletError> {
    let terms = stored
        .terms
        .as_mut()
        .ok_or_else(|| WalletError::NotFound(format!("terms of request {id}")))?;
    if terms.version != version {
        return Err(WalletError::Forbidden(format!(
            "the terms of request {id} are at version {}, not {version}: read them again",
            terms.version
        )));
    }
    if terms.declined.is_some() {
        return Err(WalletError::Forbidden(format!(
            "an owner already said no to version {version} of the terms of request {id}"
        )));
    }
    Ok(terms)
}

/// An owner's yes, given on the wallet's own page, to the draft of request `id` numbered `version`: the terms as the
/// page read them and the words it showed. From now a transfer may answer the request, and the page checks it
/// against these terms. A record whose id is not the SHA-256 of its terms is refused.
#[ic_cdk::update(guard = "access::owner")]
fn confirm_terms(id: RequestId, args: ConfirmTermsArgs) -> Result<Request, WalletError> {
    let (caller, now) = (ic_cdk::api::msg_caller(), ic_cdk::api::time());
    terms::check_confirmation(&args)?;
    let mut stored = unanswered_request(id)?;
    let draft = draft_to_answer(&mut stored, id, args.version)?;
    if draft.confirmed.is_some() {
        return Err(WalletError::Forbidden(format!(
            "version {} of the terms of request {id} is already confirmed",
            args.version
        )));
    }
    draft.confirmed = Some(TermsConfirmation {
        terms: args.terms,
        id: args.id,
        text: args.text,
        by: caller,
        at_ns: now,
    });
    storage::set_request(id, stored.clone());
    audit(caller, AuditEvent::TermsConfirmed(id), now);
    Ok(stored.view(id))
}

/// An owner's no to the draft of request `id` numbered `version`, even one already confirmed while no transfer
/// answers the request: the request takes no transfer until the agent proposes terms again and an owner confirms
/// them.
#[ic_cdk::update(guard = "access::owner")]
fn decline_terms(id: RequestId, version: u32) -> Result<Request, WalletError> {
    let (caller, now) = (ic_cdk::api::msg_caller(), ic_cdk::api::time());
    let mut stored = unanswered_request(id)?;
    let draft = draft_to_answer(&mut stored, id, version)?;
    draft.confirmed = None;
    draft.declined = Some(TermsDecline {
        by: caller,
        at_ns: now,
    });
    storage::set_request(id, stored.clone());
    audit(caller, AuditEvent::TermsDeclined(id), now);
    Ok(stored.view(id))
}

/// Closes a request: no transfer may answer it any more. Its answers stay as they are.
#[ic_cdk::update(guard = "access::owner")]
fn close_request(id: RequestId) -> Result<Request, WalletError> {
    let (caller, now) = (ic_cdk::api::msg_caller(), ic_cdk::api::time());
    let mut stored =
        storage::request(id).ok_or_else(|| WalletError::NotFound(format!("request {id}")))?;
    if stored.closed_at_ns.is_some() {
        return Err(WalletError::Forbidden(format!("request {id} is closed")));
    }
    stored.closed_at_ns = Some(now);
    storage::set_request(id, stored.clone());
    audit(caller, AuditEvent::RequestClosed(id), now);
    Ok(stored.view(id))
}

/// Asks to join as a viewer, or as a proposer when `role` says so. It is an
/// `AddMember` action that the members approve like any other. Asking again
/// while a request is open returns it.
#[ic_cdk::update(guard = "access::claimed")]
fn request_join(label: String, role: Option<Role>) -> Result<Pending, WalletError> {
    let (caller, now) = (ic_cdk::api::msg_caller(), ic_cdk::api::time());
    let role = role.unwrap_or(Role::Viewer);
    if !approves_nothing(role) {
        return Err(WalletError::Forbidden(
            "a join request asks to be a viewer, a proposer or an operator".to_string(),
        ));
    }
    if caller == Principal::anonymous() {
        return Err(WalletError::Forbidden(
            "the anonymous principal cannot join".to_string(),
        ));
    }
    let governance = storage::governance();
    if governance.members.contains_key(&caller) {
        return Err(WalletError::Forbidden(
            "the caller is already a member".to_string(),
        ));
    }
    storage::close_expired(now);
    let open = storage::open_actions(now);
    let requests: Vec<&(ActionId, StoredPending)> =
        open.iter().filter(|(_, p)| p.is_join_request()).collect();
    if let Some((id, pending)) = requests.iter().find(|(_, p)| p.proposed_by == caller) {
        return Ok(pending.view(*id, now));
    }
    if requests.len() >= MAX_OPEN_JOIN_REQUESTS {
        return Err(WalletError::Forbidden(format!(
            "at most {MAX_OPEN_JOIN_REQUESTS} join requests can be open at once"
        )));
    }
    let action = Action::AddMember {
        id: caller,
        role,
        label,
        passkey: None,
    };
    check_not_uploader(&action)?;
    governance.check(&action, caller, now)?;
    let terms = policy::terms(&governance.policy, ActionKind::AddMember, None);
    let pending = StoredPending::new(action, caller, vec![], terms, JOIN_WINDOW_NS, now);
    let id = storage::add_action(pending.clone());
    audit(caller, AuditEvent::JoinRequested(caller), now);
    Ok(pending.view(id, now))
}

#[ic_cdk::update(guard = "access::approver")]
fn approve(id: ActionId) -> Result<Pending, WalletError> {
    // A transfer the guard flagged is approved only by `approve_shown`, which
    // proves the approver was shown the guard's words (decision 0019).
    if stored_action(id)?
        .guard
        .is_some_and(|guard| guard.ran_and_flagged())
    {
        return Err(WalletError::Forbidden(format!(
            "the guard flagged action {id}: approve it on the wallet's own page, which shows why"
        )));
    }
    // A contract call is approved only with the wallet's words for it shown:
    // its data says what it does, and the guard reads none of it (decision
    // 0020).
    if matches!(stored_action(id)?.action, Action::EvmCall(_)) {
        return Err(WalletError::Forbidden(format!(
            "action {id} calls a contract: approve it on the wallet's own page, which shows what \
             the call does"
        )));
    }
    approve_action(id, false)
}

/// Approves action `id` as the caller. `flagged` says the approver was shown
/// that the guard had not found it clean, which the log then records.
fn approve_action(id: ActionId, flagged: bool) -> Result<Pending, WalletError> {
    let pending = change_action(id, |pending, caller, now| {
        let before = pending.approvals.len();
        pending.approve(id, caller, now)?;
        // Approving twice changes nothing, so it logs nothing.
        if pending.approvals.len() > before {
            audit(caller, AuditEvent::Approved(id), now);
            if flagged {
                audit(caller, AuditEvent::ApprovedFlagged(id), now);
            }
        }
        Ok(())
    })?;
    // The approval that gave a transfer or a contract call its quorum was
    // the word to send it: the wallet's timer starts it, now or when its
    // timelock ends (decision 0023). This call returns first, so the approve
    // page asks the passkey once.
    if pending.state == ActionState::Ready && pending.wallet_runs == Some(true) {
        schedule_timer(ic_cdk::api::time());
    }
    Ok(pending)
}

#[ic_cdk::update(guard = "access::owner")]
fn reject(id: ActionId) -> Result<Pending, WalletError> {
    // An install past its deadline ends before its action can be rejected.
    settle_upgrade(ic_cdk::api::time());
    change_action(id, |pending, caller, now| {
        pending.reject(id, caller, now)?;
        audit(caller, AuditEvent::Rejected(id), now);
        // The release it staged will not be installed.
        let mut upgrade = storage::upgrade();
        if upgrade.drop_staging(id) {
            storage::set_upgrade(upgrade);
            schedule_timer(now);
        }
        Ok(())
    })
}

/// Runs an action that has its quorum once its timelock has passed. An
/// action that no longer fits the members or the policy ends `Failed`.
/// Owners, approvers and operators run actions; whoever asked to join runs
/// its own approved join request, since the wallet's page only approves
/// (decision 0018).
#[ic_cdk::update(guard = "access::runner_or_joiner")]
async fn execute(id: ActionId) -> Result<Pending, WalletError> {
    let now = ic_cdk::api::time();
    // Nothing runs while an install is on its way, nor a second upgrade.
    check_not_installing(now)?;
    let mut pending = stored_action(id)?;
    if let Err(error) = pending.check_executable(id, now) {
        storage::set_action(id, pending);
        return Err(error);
    }
    if let Action::Upgrade {
        version,
        wasm_sha256,
    } = pending.action.clone()
    {
        return execute_upgrade(id, pending, version, wasm_sha256, now).await;
    }
    if let Action::HandOverControl {
        controller,
        controller_module_hash,
        controller_policy_sha256,
    } = pending.action.clone()
    {
        return execute_hand_over(
            id,
            pending,
            controller,
            controller_module_hash,
            controller_policy_sha256,
        )
        .await;
    }
    if let Some(request) = pending.action.sends() {
        let caller = ic_cdk::api::msg_caller();
        return sending::execute(id, pending, request, Some(caller), now).await;
    }
    if matches!(
        pending.action,
        Action::AuthorizeUploader(_) | Action::ResetFrontend
    ) {
        return execute_frontend(id, pending).await;
    }
    if matches!(
        pending.action,
        Action::SetContact { .. } | Action::RemoveContact(_)
    ) {
        let by = pending
            .approvals
            .first()
            .copied()
            .unwrap_or(pending.proposed_by);
        let result = apply_contact(&pending.action, by, now);
        pending.finish(
            result
                .map(|()| Outcome::Done)
                .map_err(|error| reason(&error)),
        );
        storage::set_action(id, pending.clone());
        audit(ic_cdk::api::msg_caller(), AuditEvent::Executed(id), now);
        return Ok(pending.view(id, now));
    }
    // An uploader on its way in may still be refused: the action stays ready.
    check_not_authorizing(&pending.action)?;
    if let Err(error) =
        check_not_uploader(&pending.action).and_then(|()| check_approver_passkey(&pending.action))
    {
        pending.finish(Err(reason(&error)));
        storage::set_action(id, pending.clone());
        audit(ic_cdk::api::msg_caller(), AuditEvent::Executed(id), now);
        return Ok(pending.view(id, now));
    }
    let mut governance = storage::governance();
    // The first approval is the proposer's, or for a join request the first
    // member who approved it.
    let added_by = pending
        .approvals
        .first()
        .copied()
        .unwrap_or(pending.proposed_by);
    let result = governance.apply(&pending.action, added_by, now);
    if result.is_ok() {
        storage::save_governance(&governance);
        if let Action::AddMember {
            id,
            passkey: Some(passkey),
            ..
        } = &pending.action
        {
            storage::add_passkey(storage::StoredPasskey {
                member: *id,
                credential_id: passkey.credential_id.clone(),
                public_key: passkey.public_key.clone(),
            });
        }
        // An approval counts only while its member can approve.
        for (open_id, mut open) in storage::open_actions(now) {
            let before = open.approvals.len();
            for approver in open.approvals.clone() {
                if !governance.can_approve(&approver) {
                    open.drop_approval(approver);
                }
            }
            if open.approvals.len() != before {
                storage::set_action(open_id, open);
            }
        }
    }
    pending.finish(
        result
            .map(|()| Outcome::Done)
            .map_err(|error| reason(&error)),
    );
    storage::set_action(id, pending.clone());
    audit(ic_cdk::api::msg_caller(), AuditEvent::Executed(id), now);
    Ok(pending.view(id, now))
}

thread_local! {
    /// Whether a change to the frontend is on its way: one at a time, so an
    /// uploader is never authorized on a frontend being installed again.
    static FRONTEND_BUSY: Cell<bool> = const { Cell::new(false) };
    /// When the timer may next try to put the release's UI on the frontend.
    static FRONTEND_AT: Cell<u64> = const { Cell::new(0) };
    /// The principal the frontend is being asked to let upload, while that
    /// call is on its way: it cannot be made a member meanwhile.
    static AUTHORIZING: Cell<Option<Principal>> = const { Cell::new(None) };
}

/// How long the timer waits to try the frontend's first install again.
const FRONTEND_RETRY_NS: u64 = 60 * 1_000_000_000;

/// Installs the frontend again with the certified-assets canister, which
/// drops every file, header, redirect and authorized principal on it, forgets
/// the uploaders, and puts the release's UI there.
/// If the files fail to arrive, the timer tries the whole of it again a
/// minute later.
async fn restore_default_ui(canister: Principal) -> Result<(), String> {
    let result = async {
        frontend::reinstall(canister).await?;
        storage::set_frontend(Some(storage::FrontendState {
            canister,
            uploaders: Vec::new(),
            install_due: true,
        }));
        frontend::sync_default_ui(canister).await
    }
    .await;
    let now = ic_cdk::api::time();
    match &result {
        Ok(()) => {
            if let Some(mut state) = storage::frontend() {
                state.install_due = false;
                storage::set_frontend(Some(state));
            }
            FRONTEND_AT.set(0);
        }
        Err(reason) => {
            ic_cdk::println!("the frontend's install failed, and is tried again: {reason}");
            FRONTEND_AT.set(now.saturating_add(FRONTEND_RETRY_NS));
        }
    }
    schedule_timer(now);
    result
}

/// When the timer next puts the release's UI on a frontend that waits for it.
fn frontend_at() -> Option<u64> {
    storage::frontend()
        .is_some_and(|state| state.install_due)
        .then(|| FRONTEND_AT.get())
}

/// The timer's install of the frontend: the first, once the wallet was given
/// it at its install or upgrade, again after an upgrade of a wallet whose
/// frontend has no uploader, or again after a reset whose files failed to
/// arrive. Nothing else changes the frontend meanwhile.
async fn install_frontend() {
    let Some(state) = storage::frontend() else {
        return;
    };
    let Some(_busy) = FrontendBusy::take() else {
        return;
    };
    let _ = restore_default_ui(state.canister).await;
}

/// The frontend's one change on its way; dropping it, also when a call's
/// cleanup drops the future, lets the next one start.
struct FrontendBusy;

impl FrontendBusy {
    fn take() -> Option<Self> {
        (!FRONTEND_BUSY.replace(true)).then_some(Self)
    }
}

impl Drop for FrontendBusy {
    fn drop(&mut self) {
        FRONTEND_BUSY.set(false);
    }
}

/// The uploader the frontend is being asked to let in; dropping it, also when
/// a call's cleanup drops the future, lets that principal be proposed as a
/// member again. `FrontendBusy` keeps it to one at a time.
struct Authorizing;

impl Authorizing {
    fn start(uploader: Principal) -> Self {
        AUTHORIZING.set(Some(uploader));
        Self
    }
}

impl Drop for Authorizing {
    fn drop(&mut self) {
        AUTHORIZING.set(None);
    }
}

/// Runs a frontend action that has its quorum: authorizes an uploader, or
/// installs the frontend again with the default UI. A reset forgets every
/// uploader as soon as the install ran, since the install dropped them.
/// While the frontend is asked to let an uploader in, that principal cannot
/// be made a member, so it is still none when it is written down.
async fn execute_frontend(id: ActionId, pending: StoredPending) -> Result<Pending, WalletError> {
    let caller = ic_cdk::api::msg_caller();
    let frontend = storage::frontend().ok_or_else(no_frontend)?;
    let Some(_busy) = FrontendBusy::take() else {
        return Err(WalletError::Forbidden(
            "another change to the frontend is on its way; run this again once it ends".to_string(),
        ));
    };
    let result = match pending.action.clone() {
        Action::AuthorizeUploader(uploader) => {
            match check_uploader(uploader, &storage::governance()) {
                Err(error) => Err(reason(&error)),
                Ok(()) => {
                    let _authorizing = Authorizing::start(uploader);
                    frontend::authorize(frontend.canister, uploader)
                        .await
                        .map(|()| {
                            if let Some(mut state) = storage::frontend() {
                                state.uploaders.push(uploader);
                                storage::set_frontend(Some(state));
                            }
                        })
                }
            }
        }
        Action::ResetFrontend => restore_default_ui(frontend.canister).await,
        _ => unreachable!("only the frontend's actions run here"),
    };
    let now = ic_cdk::api::time();
    // Other calls ran meanwhile: finish the action as it is stored now.
    let mut pending = stored_action(id)?;
    pending.finish(result.map(|()| Outcome::Done));
    storage::set_action(id, pending.clone());
    audit(caller, AuditEvent::Executed(id), now);
    Ok(pending.view(id, now))
}

/// Writes a contact action that passed its policy, checked again against the
/// contacts and labels as they are now. On error nothing changes.
fn apply_contact(action: &Action, by: Principal, now: u64) -> Result<(), WalletError> {
    let addresses = check_contact(action)?;
    match action {
        Action::SetContact { id: None, name, .. } => {
            storage::add_contact(contacts::StoredContact {
                name: name.clone(),
                addresses,
                added_at_ns: now,
                added_by: by,
                changed_at_ns: None,
                changed_by: None,
                removed_at_ns: None,
            });
        }
        Action::SetContact {
            id: Some(id), name, ..
        } => {
            let mut contact = storage::contact(*id)
                .ok_or_else(|| WalletError::NotFound(format!("contact {id}")))?;
            contact.name = name.clone();
            contact.addresses = addresses;
            contact.changed_at_ns = Some(now);
            contact.changed_by = Some(by);
            storage::set_contact(*id, contact);
        }
        Action::RemoveContact(id) => {
            let mut contact = storage::contact(*id)
                .ok_or_else(|| WalletError::NotFound(format!("contact {id}")))?;
            contact.removed_at_ns = Some(now);
            contact.changed_at_ns = Some(now);
            contact.changed_by = Some(by);
            storage::set_contact(*id, contact);
        }
        _ => unreachable!("only contact actions are applied here"),
    }
    Ok(())
}

/// How a step of a Bitcoin transfer or an upgrade failed.
enum Step {
    /// The action cannot run: it ends `Failed` with this reason.
    Fails(String),
    /// This execution stops; the action stays ready.
    Stops(WalletError),
}

impl From<WalletError> for Step {
    fn from(error: WalletError) -> Self {
        Step::Stops(error)
    }
}

fn chain_error(reason: String) -> Step {
    Step::Stops(WalletError::ChainError(reason))
}

/// The release the channel published last, when the wallet would install
/// it: signed by enough of the release signer keys the wallet pins, and
/// tested to upgrade from the module the wallet runs. `None` when the
/// channel has no release, or the wallet runs its latest.
#[ic_cdk::update(guard = "access::member")]
async fn release_available() -> Result<Option<ReleaseManifest>, WalletError> {
    check_not_installing(ic_cdk::api::time())?;
    let config = installed_config();
    let latest = channel::latest(config.release_channel)
        .await
        .map_err(WalletError::ChainError)?;
    let Some(manifest) = latest else {
        return Ok(None);
    };
    let module_hash = management::itself()
        .await
        .map_err(WalletError::ChainError)?
        .module_hash;
    if module_hash.as_deref() == Some(manifest.wasm_sha256.as_slice()) {
        return Ok(None);
    }
    upgrade::check_release(&manifest, &release_signers(&config), module_hash.as_deref())
        .map_err(WalletError::ReleaseRejected)?;
    Ok(Some(manifest))
}

#[ic_cdk::query(guard = "access::member")]
fn upgrade_status() -> UpgradeState {
    storage::upgrade().view(ic_cdk::api::time())
}

fn installed_config() -> storage::Config {
    storage::config().unwrap_or_else(|| ic_cdk::trap("the wallet has no configuration"))
}

/// The release signer keys and threshold the wallet was installed with,
/// which `init` checked.
fn release_signers(config: &storage::Config) -> release::Signers {
    release::Signers::new(&config.release_signers, config.release_threshold)
        .unwrap_or_else(|reason| ic_cdk::trap(format!("the stored release signers: {reason}")))
}

/// Refuses while an install is on its way. An install whose deadline passed
/// failed: that is written down first, so a timer that never ran keeps
/// nothing waiting.
fn check_not_installing(now: u64) -> Result<(), WalletError> {
    settle_upgrade(now);
    if storage::upgrade().is_installing() {
        return Err(WalletError::UpgradeInProgress);
    }
    Ok(())
}

/// Ends an install the old version outlived past its deadline.
fn settle_upgrade(now: u64) {
    let mut upgrade = storage::upgrade();
    if let Some((id, version)) = upgrade.check_deadline(now) {
        storage::set_upgrade(upgrade);
        let reason = upgrade::failure(&version);
        end_upgrade(id, Err(reason), AuditEvent::UpgradeFailed(version), now);
        schedule_timer(now);
    }
}

/// Ends upgrade action `id` with `result`, and logs it and `event` as the
/// wallet's own doing.
fn end_upgrade(id: Option<ActionId>, result: Result<Outcome, String>, event: AuditEvent, now: u64) {
    if let Some(id) = id
        && let Some(mut pending) = storage::action(id)
    {
        pending.finish(result);
        storage::set_action(id, pending);
        audit_by_wallet(AuditEvent::Executed(id), now);
    }
    audit_by_wallet(event, now);
}

/// Executes an upgrade: checks the release the channel published under
/// `version` against the action and the wallet, stages its chunks in the
/// wallet's chunk store, and sends the install. One execution at a time; a
/// later one goes on where an earlier one stopped.
async fn execute_upgrade(
    id: ActionId,
    pending: StoredPending,
    version: String,
    wasm_sha256: ByteBuf,
    now: u64,
) -> Result<Pending, WalletError> {
    let caller = ic_cdk::api::msg_caller();
    let mut upgrade = storage::upgrade();
    let execution = upgrade.begin(now)?;
    storage::set_upgrade(upgrade);
    storage::set_action(id, pending);
    let in_flight = Staging(Some(execution));
    let result = upgrade_steps(id, execution, &version, &wasm_sha256, caller).await;

    let now = ic_cdk::api::time();
    let mut pending = stored_action(id)?;
    let mut upgrade = storage::upgrade();
    let ours = upgrade.owns(execution);
    let result = match result {
        // The install is on its way.
        Ok(()) => Ok(()),
        // Nothing awaited since the step that failed, so the action is still
        // open and this execution's.
        Err(Step::Fails(reason)) if ours => {
            pending.finish(Err(reason));
            audit(caller, AuditEvent::Executed(id), now);
            Ok(())
        }
        Err(Step::Fails(reason)) => Err(WalletError::ReleaseRejected(reason)),
        Err(Step::Stops(error)) => Err(error),
    };
    // A release whose action failed, expired or was rejected meanwhile will
    // not be installed.
    if !pending.is_open(now) {
        upgrade.drop_staging(id);
    }
    upgrade.end(execution);
    storage::set_upgrade(upgrade);
    storage::set_action(id, pending.clone());
    schedule_timer(now);
    in_flight.returned();
    result.map(|()| pending.view(id, now))
}

/// Re-reads upgrade action `id` after a call and goes on with
/// `execution`, if the action may still run and the execution still owns
/// the staging.
fn resume_upgrade(id: ActionId, execution: u64) -> Result<upgrade::StoredUpgrade, Step> {
    let now = ic_cdk::api::time();
    let mut pending = stored_action(id)?;
    if let Err(error) = pending.check_executable(id, now) {
        storage::set_action(id, pending);
        return Err(Step::Stops(error));
    }
    let mut upgrade = storage::upgrade();
    upgrade.resume(execution, now)?;
    storage::set_upgrade(upgrade.clone());
    Ok(upgrade)
}

/// The steps of execution `execution` that call out, then the install.
async fn upgrade_steps(
    id: ActionId,
    execution: u64,
    version: &str,
    wasm_sha256: &[u8],
    caller: Principal,
) -> Result<(), Step> {
    let config = installed_config();
    let manifest = channel::manifest(config.release_channel, version)
        .await
        .map_err(chain_error)?;
    resume_upgrade(id, execution)?;
    let manifest = manifest.ok_or_else(|| {
        Step::Stops(WalletError::ReleaseRejected(format!(
            "the release channel has no release {version}"
        )))
    })?;
    let itself = management::itself().await.map_err(chain_error)?;
    resume_upgrade(id, execution)?;
    let module_hash = itself.module_hash;
    if manifest.version != version || manifest.wasm_sha256.as_slice() != wasm_sha256 {
        return Err(Step::Fails(format!(
            "release {version} on the release channel is not the Wasm the action names"
        )));
    }
    if module_hash.as_deref() == Some(wasm_sha256) {
        return Err(Step::Fails(format!(
            "the wallet already runs release {version}"
        )));
    }
    upgrade::check_release(&manifest, &release_signers(&config), module_hash.as_deref())
        .map_err(Step::Fails)?;
    if !itself.controls_itself {
        return Err(Step::Stops(WalletError::Forbidden(
            "the wallet is not its own controller, so the IC would refuse to install a release"
                .to_string(),
        )));
    }

    let total = u32::try_from(manifest.chunk_hashes.len()).expect("at most 100 chunks");
    let mut upgrade = storage::upgrade();
    let first = upgrade.stage(id, manifest.clone());
    // The IC refuses an install the wallet cannot pay for, and only the
    // one-way install's lost reply would hear it: stop before staging.
    enough_cycles(upgrade::cycles_to_upgrade(total - first))?;
    let clear = upgrade.clear_store;
    storage::set_upgrade(upgrade);
    if clear {
        management::clear_chunk_store().await.map_err(chain_error)?;
        let mut upgrade = resume_upgrade(id, execution)?;
        upgrade.clear_store = false;
        storage::set_upgrade(upgrade);
    }
    for index in first..total {
        let chunk = channel::chunk(config.release_channel, version, index)
            .await
            .map_err(chain_error)?;
        resume_upgrade(id, execution)?;
        let chunk = chunk.ok_or_else(|| {
            chain_error(format!(
                "the release channel has no chunk {index} of release {version}"
            ))
        })?;
        manifest
            .check_chunk(index as usize, &chunk)
            .map_err(|error| {
                Step::Fails(format!(
                    "the release channel served chunk {index} of release {version} out of \
                     place: {error:?}"
                ))
            })?;
        let stored = management::upload_chunk(chunk).await.map_err(chain_error)?;
        let mut upgrade = resume_upgrade(id, execution)?;
        if stored.as_slice() != manifest.chunk_hashes[index as usize].as_slice() {
            return Err(chain_error(format!(
                "the chunk store keeps chunk {index} under another hash"
            )));
        }
        upgrade.uploaded(index);
        storage::set_upgrade(upgrade);
        if index + 1 == total {
            audit(
                caller,
                AuditEvent::UpgradeStaged(version.to_string()),
                ic_cdk::api::time(),
            );
        }
    }

    // No await from here on: the install goes out with no call waiting.
    let now = ic_cdk::api::time();
    let mut upgrade = resume_upgrade(id, execution)?;
    let waiting = calls::in_flight();
    if waiting > 0 {
        return Err(Step::Stops(WalletError::InvalidArgument(format!(
            "release {version} is staged, but the wallet still waits for the answers to \
             {waiting} of its calls; execute the upgrade again once they return"
        ))));
    }
    enough_cycles(upgrade::INSTALL_CYCLES)?;
    let (chunk_hashes, module_hash) = match upgrade.install_hashes() {
        Some(hashes) if upgrade.is_staged() => hashes,
        _ => return Err(chain_error(format!("release {version} is not staged"))),
    };
    management::install(chunk_hashes, module_hash).map_err(chain_error)?;
    upgrade.installing(now);
    storage::set_upgrade(upgrade);
    let mut pending = stored_action(id)?;
    pending.install_sent();
    storage::set_action(id, pending);
    schedule_timer(now);
    Ok(())
}

/// Checks the form of a `HandOverControl`: the controller is another
/// canister, and both hashes are SHA-256 hashes.
fn check_hand_over(
    controller: &Principal,
    module_hash: &[u8],
    policy_sha256: &[u8],
) -> Result<(), WalletError> {
    if !recovery::is_canister_id(controller) || *controller == ic_cdk::api::canister_self() {
        return Err(WalletError::InvalidArgument(
            "the controller must be another canister".to_string(),
        ));
    }
    if module_hash.len() != 32 || policy_sha256.len() != 32 {
        return Err(WalletError::InvalidArgument(
            "controller_module_hash and controller_policy_sha256 must be 32 bytes".to_string(),
        ));
    }
    Ok(())
}

thread_local! {
    /// Whether a `HandOverControl` execution waits for an answer. On the
    /// heap: no install goes out while it waits, since its calls count as
    /// in flight.
    static HANDING_OVER: Cell<bool> = const { Cell::new(false) };
}

/// Marks a `HandOverControl` execution in flight until it returns, or until
/// code after one of its calls traps: ic-cdk then drops the call's future,
/// and with it this guard, and keeps what the guard writes.
struct HandingOver;

impl HandingOver {
    fn start() -> Result<HandingOver, WalletError> {
        if HANDING_OVER.get() {
            return Err(WalletError::Forbidden(
                "a HandOverControl action is executing; try again once it returns".to_string(),
            ));
        }
        HANDING_OVER.set(true);
        Ok(HandingOver)
    }
}

impl Drop for HandingOver {
    fn drop(&mut self) {
        HANDING_OVER.set(false);
    }
}

/// Hands the wallet to a recovery controller (decision 0009). A check that
/// fails ends the action `Failed`; a call that fails leaves it ready, and
/// an execution after a hand-over whose answer was lost finds the wallet
/// already handed over and ends it `Executed`.
async fn execute_hand_over(
    id: ActionId,
    pending: StoredPending,
    controller: Principal,
    module_hash: ByteBuf,
    policy_sha256: ByteBuf,
) -> Result<Pending, WalletError> {
    let caller = ic_cdk::api::msg_caller();
    let in_flight = HandingOver::start()?;
    storage::set_action(id, pending);
    let result = hand_over_steps(id, controller, &module_hash, &policy_sha256).await;
    drop(in_flight);

    let now = ic_cdk::api::time();
    let mut pending = stored_action(id)?;
    match result {
        // The wallet belongs to the controller now, whatever happened to the
        // action meanwhile.
        Ok(()) => pending.finish(Ok(Outcome::Done)),
        Err(Step::Fails(reason)) if pending.is_open(now) => pending.finish(Err(reason)),
        Err(Step::Fails(reason)) => return Err(WalletError::Forbidden(reason)),
        Err(Step::Stops(error)) => return Err(error),
    }
    storage::set_action(id, pending.clone());
    audit(caller, AuditEvent::Executed(id), now);
    Ok(pending.view(id, now))
}

/// Re-reads `HandOverControl` action `id` after a call, and goes on only if
/// it may still run.
fn resume_hand_over(id: ActionId) -> Result<(), Step> {
    let mut pending = stored_action(id)?;
    if let Err(error) = pending.check_executable(id, ic_cdk::api::time()) {
        storage::set_action(id, pending);
        return Err(Step::Stops(error));
    }
    Ok(())
}

/// The checks of a `HandOverControl`, then its one change: the controller
/// must run the approved module, have been installed once and fresh with no
/// controller left, serve this wallet with the approved policy and have run
/// nothing yet, and run on this wallet's subnet with settings that cannot
/// strand the wallet.
async fn hand_over_steps(
    id: ActionId,
    controller: Principal,
    module_hash: &[u8],
    policy_sha256: &[u8],
) -> Result<(), Step> {
    let itself = ic_cdk::api::canister_self();
    let wallet = management::info(itself, 0).await.map_err(chain_error)?;
    resume_hand_over(id)?;
    if wallet.controllers == [controller] {
        return Ok(());
    }
    if !wallet.controllers.contains(&itself) {
        return Err(Step::Stops(WalletError::Forbidden(
            "the wallet is not its own controller, so it cannot hand itself over".to_string(),
        )));
    }
    let info = management::info(controller, recovery::history::MAX_CHANGES)
        .await
        .map_err(chain_error)?;
    resume_hand_over(id)?;
    recovery::history::check_fresh_controller(&info, module_hash)
        .map_err(|reason| Step::Fails(format!("controller {controller}: {reason}")))?;
    let state: recovery::controller::ControllerState =
        calls::call_without_args(controller, format!("controller {controller}"), "state")
            .await
            .map_err(|failure| chain_error(calls::reason(failure)))?;
    resume_hand_over(id)?;
    if state.wallet != itself {
        return Err(Step::Fails(format!(
            "controller {controller} serves wallet {}, not this one",
            state.wallet
        )));
    }
    if state.policy_sha256.as_slice() != policy_sha256 {
        return Err(Step::Fails(format!(
            "controller {controller} holds another policy than the approved one"
        )));
    }
    if let Some(next) = state.replaced_by {
        return Err(Step::Fails(format!(
            "controller {controller} handed this wallet to {next} already"
        )));
    }
    if state.policy_version != 1 || state.next_nonce != 1 {
        return Err(Step::Fails(format!(
            "controller {controller} has changed its policy or taken operations already; hand \
             the wallet only to a controller as its install left it"
        )));
    }
    // Nobody can change a controller's settings once it has no controller,
    // and a controller on another subnet adds one the wallet depends on.
    let health: recovery::controller::Health =
        calls::call_without_args(controller, format!("controller {controller}"), "health")
            .await
            .map_err(|failure| chain_error(calls::reason(failure)))?;
    resume_hand_over(id)?;
    health
        .check(ic_cdk::api::subnet_self())
        .map_err(|reason| Step::Fails(format!("controller {controller}: {reason}")))?;
    // One call sets exactly one controller, which drops the wallet itself.
    management::set_controllers(vec![controller])
        .await
        .map_err(|failure| match failure {
            CallFailure::NotRun(reason) => chain_error(reason),
            CallFailure::Unknown(reason) => chain_error(format!(
                "{reason}; the hand-over may have run: execute the action again to find out"
            )),
        })
}

/// Stops an upgrade unless the wallet can spend `needed` cycles above what it
/// keeps to stay running.
fn enough_cycles(needed: u128) -> Result<(), Step> {
    let available = ic_cdk::api::canister_liquid_cycle_balance();
    if available < needed {
        return Err(Step::Stops(WalletError::InsufficientCycles {
            available: Nat::from(available),
            needed: Nat::from(needed),
        }));
    }
    Ok(())
}

/// Marks an upgrade execution as one that will not go on, unless the code
/// after its calls returns: when that code traps, ic-cdk drops the call's
/// future, and with it this guard, and keeps what the guard writes.
struct Staging(Option<u64>);

impl Staging {
    fn returned(mut self) {
        self.0 = None;
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        if let Some(execution) = self.0 {
            let mut upgrade = storage::upgrade();
            upgrade.end(execution);
            storage::set_upgrade(upgrade);
        }
    }
}

thread_local! {
    /// When the timer may next try to clear the chunk store.
    static CLEAR_AT: Cell<u64> = const { Cell::new(0) };
}

/// Sets the IC's one timer for the next thing the wallet waits for, or
/// turns it off: the install it sent, clearing the chunk store, a default
/// account, starting the transfers an approval released (decision 0023),
/// and settling the transfers whose outcome it does not know yet.
/// While an install is on its way, the wallet makes no calls but those.
fn schedule_timer(now: u64) {
    let upgrade = storage::upgrade();
    let calls = !upgrade.is_installing();
    let upgrade_at = match upgrade.wake_at(now) {
        // It wakes only to clear the chunk store.
        Some(at) if calls => Some(at.max(CLEAR_AT.get())),
        at => at,
    };
    let at = [
        upgrade_at,
        calls.then(defaults_at).flatten(),
        calls.then(|| sending::start_at(now)).flatten(),
        calls.then(sending::settle_at).flatten(),
        calls.then(frontend_at).flatten(),
    ]
    .into_iter()
    .flatten()
    .min();
    // Zero turns the timer off; any time not after now fires it at once.
    ic_cdk::api::global_timer_set(at.map_or(0, |at| at.max(1)));
}

/// How often the timer tries again to clear the chunk store.
const CLEAR_RETRY_NS: u64 = 60 * 1_000_000_000;

/// Ends an install past its deadline, sends one again when its turn comes,
/// clears the chunk store once no release needs it, adds the default
/// accounts the wallet lacks, starts the transfers an approval released,
/// and settles transfers, each when it is due.
fn on_timer(now: u64) {
    settle_upgrade(now);
    resend_install(now);
    let mut upgrade = storage::upgrade();
    if upgrade.may_clear_store() && now >= CLEAR_AT.get() {
        if management::clear_chunk_store_oneway().is_ok() {
            upgrade.clear_store = false;
            storage::set_upgrade(upgrade.clone());
        } else {
            CLEAR_AT.set(now.saturating_add(CLEAR_RETRY_NS));
        }
    }
    if !upgrade.is_installing() {
        if defaults_at().is_some_and(|at| now >= at) {
            ic_cdk::futures::spawn(add_defaults());
        }
        if sending::start_at(now).is_some_and(|at| now >= at) {
            ic_cdk::futures::spawn(sending::start_approved());
        }
        if sending::settle_at().is_some_and(|at| now >= at) {
            ic_cdk::futures::spawn(sending::settle(now));
        }
        if frontend_at().is_some_and(|at| now >= at) && !FRONTEND_BUSY.get() {
            // Not again until this one ends.
            FRONTEND_AT.set(u64::MAX);
            ic_cdk::futures::spawn(install_frontend());
        }
    }
    schedule_timer(now);
}

/// Sends the install on its way again when its turn comes. This version
/// still runs, so the IC refused the last send, as it does for a while after
/// another install, or has not run it yet; then the new version installs
/// again and its `post_upgrade` finds the upgrade done. A turn passes unused
/// while a call waits for its answer or the wallet cannot pay for the
/// install.
fn resend_install(now: u64) {
    let mut upgrade = storage::upgrade();
    if !upgrade.resend(now) {
        return;
    }
    if calls::in_flight() == 0
        && ic_cdk::api::canister_liquid_cycle_balance() >= upgrade::INSTALL_CYCLES
        && let Some((chunk_hashes, module_hash)) = upgrade.install_hashes()
    {
        // A send that cannot go out passes like an unused turn.
        let _ = management::install(chunk_hashes, module_hash);
    }
    storage::set_upgrade(upgrade);
}

#[cfg_attr(target_family = "wasm", unsafe(export_name = "canister_global_timer"))]
#[cfg_attr(
    not(target_family = "wasm"),
    unsafe(export_name = "canister_global_timer_host")
)]
fn global_timer() {
    ic_cdk::futures::internals::in_executor_context(|| on_timer(ic_cdk::api::time()));
}

/// Newest first: up to `limit` entries, at most `MAX_AUDIT_PAGE`, before
/// `before_seq`, or from the newest.
#[ic_cdk::query(guard = "access::member")]
fn audit_log(request: AuditRequest) -> Result<Vec<AuditEntry>, WalletError> {
    let limit = usize::from(request.limit).min(MAX_AUDIT_PAGE);
    Ok(storage::audit_page(request.before_seq, limit))
}

/// The most entries one `audit_log` call returns.
const MAX_AUDIT_PAGE: usize = 100;

/// Records a change made by `by`. Every call that changes state writes one
/// entry for it; a refused call writes none. An expiry is no one's act and is
/// not logged: the action itself shows it.
fn audit(by: Principal, event: AuditEvent, now: u64) {
    log(Some(by), event, now);
}

/// Records a change the wallet made itself: how an upgrade ended, a default
/// account, or a transfer it settled.
fn audit_by_wallet(event: AuditEvent, now: u64) {
    log(None, event, now);
}

/// Records a change made by `by`, or by the wallet itself.
fn log(by: Option<Principal>, event: AuditEvent, now: u64) {
    storage::append_audit(StoredAuditEntry {
        at_ns: now,
        by,
        event,
    });
}

fn stored_action(id: ActionId) -> Result<StoredPending, WalletError> {
    storage::action(id).ok_or_else(|| WalletError::NotFound(format!("action {id}")))
}

/// Applies `change` to a stored action and stores the result, also when it
/// refuses: a refusal may have written down an expiry.
fn change_action(
    id: ActionId,
    change: impl FnOnce(&mut StoredPending, Principal, u64) -> Result<(), WalletError>,
) -> Result<Pending, WalletError> {
    let (caller, now) = (ic_cdk::api::msg_caller(), ic_cdk::api::time());
    let mut pending = stored_action(id)?;
    let result = change(&mut pending, caller, now);
    storage::set_action(id, pending.clone());
    result.map(|()| pending.view(id, now))
}

fn reason(error: &WalletError) -> String {
    match error {
        WalletError::Forbidden(reason)
        | WalletError::NotFound(reason)
        | WalletError::InvalidArgument(reason)
        | WalletError::PolicyViolation(reason) => reason.clone(),
        other => format!("{other:?}"),
    }
}

/// The public key of a member's passkey, by its credential id (decision
/// 0018): what a browser that did not create the passkey needs to sign with
/// it. Anyone may ask; a public key is no secret.
#[ic_cdk::query(guard = "access::claimed")]
fn passkey_key(credential_id: serde_bytes::ByteBuf) -> Option<serde_bytes::ByteBuf> {
    storage::passkeys()
        .into_iter()
        .find(|passkey| passkey.credential_id == credential_id)
        .map(|passkey| passkey.public_key)
}

/// The wallet's frontend canister and its uploaders.
#[ic_cdk::query(guard = "access::member")]
fn frontend() -> Result<Frontend, WalletError> {
    let state = storage::frontend();
    Ok(Frontend {
        canister: state.as_ref().map(|state| state.canister),
        uploaders: state.map(|state| state.uploaders).unwrap_or_default(),
    })
}

/// The names the wallet's words use: its accounts, members and contacts,
/// and the tokens it knows.
fn names() -> words::Names {
    let wallet = ic_cdk::api::canister_self();
    let accounts = storage::accounts()
        .into_iter()
        .filter(|(_, account)| account.is_listed())
        .map(|(id, account)| account.view(id, wallet))
        .collect();
    let contacts = storage::contacts()
        .into_iter()
        .map(|(id, contact)| contact.view(id))
        .flat_map(|contact| {
            contact
                .addresses
                .into_iter()
                .map(move |address| (contact.name.clone(), address.address))
        })
        .collect();
    let tokens = storage::tokens()
        .into_iter()
        .map(|token| {
            (
                Chain::Icrc(token.ledger),
                words::Token {
                    symbol: token.symbol,
                    decimals: token.decimals,
                },
            )
        })
        .collect();
    // What each open contract call's token said of its decimals when the
    // call was proposed (decision 0020).
    let evm_tokens = storage::open_actions(ic_cdk::api::time())
        .into_iter()
        .filter_map(
            |(_, pending)| match (&pending.action, pending.token_decimals) {
                (Action::EvmCall(call), Some(decimals)) => {
                    Some((call.chain, call.to.to_lowercase(), decimals))
                }
                _ => None,
            },
        )
        .collect();
    words::Names {
        accounts,
        members: storage::members(),
        contacts,
        tokens,
        frontend: storage::frontend().map(|frontend| frontend.canister),
        evm_tokens,
    }
}

/// An open action in the wallet's words, with what `caller` may do to it
/// and what the guard said of it.
fn approval_of(
    id: ActionId,
    stored: &StoredPending,
    names: &words::Names,
    caller: Principal,
    now: u64,
) -> Approval {
    let pending = stored.view(id, now);
    let role = storage::member(caller).map(|member| member.role);
    let approves = role.is_some_and(policy::approves);
    let proposer = storage::member(pending.proposed_by).map(|member| member.role);
    // The owner's words, also for a transfer proposed before the wallet kept
    // the guard's reading with it.
    let asked = pending
        .request
        .and_then(storage::request)
        .map(|request| request.text);
    let guard = words::guard_words(
        &pending.action,
        asked.as_deref(),
        stored.guard.as_ref(),
        proposer,
    );
    let mut details = words::action_details(&pending.action, names);
    // Approving a transfer or a contract call is the word to send it, so
    // whoever may still approve it reads that with its details, and an
    // approval on the wallet's page covers it (decision 0023).
    if pending.state == ActionState::Waiting && pending.wallet_runs == Some(true) {
        details.push(words::wallet_sends_text(stored.timelock_ns));
    }
    Approval {
        id: pending.id,
        words: words::action_text(&pending, names),
        details,
        proposed: words::proposed_text(&pending, names),
        state: words::state_text(&pending, now),
        can_approve: approves
            && pending.state == ActionState::Waiting
            && !pending.approvals.contains(&caller),
        can_reject: role == Some(Role::Owner)
            && matches!(pending.state, ActionState::Waiting | ActionState::Ready),
        request: guard.request,
        guard: guard.lines,
        flagged: guard.flagged,
    }
}

fn open_approvals(caller: Principal, now: u64, names: &words::Names) -> Vec<Approval> {
    storage::open_actions(now)
        .into_iter()
        .map(|(id, stored)| approval_of(id, &stored, names, caller, now))
        .collect()
}

/// The open actions in the wallet's own words (decision 0018), oldest
/// first, each with what the guard said of it when it was proposed.
#[ic_cdk::query(guard = "access::member")]
fn approvals() -> Result<Vec<Approval>, WalletError> {
    let (caller, now) = (ic_cdk::api::msg_caller(), ic_cdk::api::time());
    Ok(open_approvals(caller, now, &names()))
}

/// What the approve page shows: the open actions, the open requests, and
/// whether the caller may write a request. One read for the page, so one
/// passkey prompt.
#[ic_cdk::query(guard = "access::member")]
fn waiting() -> Result<Waiting, WalletError> {
    let (caller, now) = (ic_cdk::api::msg_caller(), ic_cdk::api::time());
    let names = names();
    let owner = storage::member(caller).is_some_and(|member| member.role == Role::Owner);
    let requests = storage::open_requests()
        .into_iter()
        .map(|(id, stored)| {
            let request = stored.view(id);
            Asked {
                id,
                words: words::asked_text(&request, &names),
                text: request.text,
                can_close: owner,
            }
        })
        .collect();
    Ok(Waiting {
        approvals: open_approvals(caller, now, &names),
        requests,
        can_ask: owner,
    })
}

/// Approves action `id` only if `shown` is the SHA-256 of what the wallet
/// writes for it now (`words::shown_hash`): its words, its details, the
/// request it answers and the guard's sentences, as the approve page showed
/// them. A query is answered by one replica, so a page could have shown
/// another's words, and a name could have changed since; either way the
/// approval is refused, and the page reads the words again. An approval of
/// an action the guard did not find clean is therefore one of an action
/// shown as flagged, and the log records it as such.
#[ic_cdk::update(guard = "access::approver")]
fn approve_shown(id: ActionId, shown: serde_bytes::ByteBuf) -> Result<Pending, WalletError> {
    let (caller, now) = (ic_cdk::api::msg_caller(), ic_cdk::api::time());
    let approval = approval_of(id, &stored_action(id)?, &names(), caller, now);
    let expected = words::shown_hash(
        &approval.words,
        &approval.details,
        approval.request.as_deref(),
        &approval.guard,
    );
    if shown.as_slice() != expected {
        return Err(WalletError::Forbidden(
            "the words shown are not the wallet's words for this action now; read it again"
                .to_string(),
        ));
    }
    approve_action(id, approval.flagged)
}

#[ic_cdk::query]
fn status() -> Status {
    let Some(config) = storage::config() else {
        ic_cdk::trap("the wallet has no configuration");
    };
    Status {
        version: env!("CARGO_PKG_VERSION").to_string(),
        claimed: storage::is_claimed(),
        claim_expires_at_ns: config.claim.map(|claim| claim.expires_at_ns),
        cycles: Nat::from(ic_cdk::api::canister_cycle_balance()),
        upgrade: storage::upgrade().view(ic_cdk::api::time()),
        release_channel: config.release_channel,
        bitcoin_network: storage::bitcoin_network(),
    }
}

/// The wallet's pages, certified. Anyone may call it, also before the claim.
#[ic_cdk::query]
fn http_request(request: ic_http_certification::HttpRequest<'static>) -> HttpResponse {
    let Some(certificate) = ic_cdk::api::data_certificate() else {
        ic_cdk::trap("http_request answers only as a query");
    };
    http::serve(&certificate, &request)
}

ic_cdk::export_candid!();

#[cfg(test)]
mod interface {
    use candid::TypeEnv;
    use candid::types::subtype::equal;
    use candid::types::{Type, TypeInner};
    use candid_parser::utils::CandidSource;
    use std::collections::HashSet;
    use std::path::Path;

    const TARGET: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../candid/wallet.did");

    fn class(env: &TypeEnv, actor: &Type) -> (Vec<Type>, Vec<(String, Type)>) {
        let actor = env.trace_type(actor).expect("actor type");
        let TypeInner::Class(args, service) = actor.as_ref() else {
            panic!("the interface has no init arguments: {actor}");
        };
        let methods = env.as_service(service).expect("service type").to_vec();
        (args.clone(), methods)
    }

    /// Every method the canister exports must exist in `candid/wallet.did`
    /// with an equal type, mode included, and the init arguments must match.
    /// Methods not implemented yet are printed, not failed.
    #[test]
    fn implemented_methods_match_the_target_interface() {
        let exported = super::__export_service();
        let (mut env, exported_actor) = CandidSource::Text(&exported)
            .load()
            .expect("exported .did parses");
        let (target_env, target_actor) = CandidSource::File(Path::new(TARGET))
            .load()
            .expect("candid/wallet.did parses");
        let target_actor = env.merge_type(target_env, target_actor.expect("target service"));
        let (exported_args, exported_methods) =
            class(&env, &exported_actor.expect("exported service"));
        let (target_args, target_methods) = class(&env, &target_actor);

        let mut gamma = HashSet::new();
        assert_eq!(
            exported_args.len(),
            target_args.len(),
            "init argument count"
        );
        for (exported, target) in exported_args.iter().zip(&target_args) {
            equal(&mut gamma, &env, exported, target)
                .unwrap_or_else(|e| panic!("init argument {exported} differs from {target}: {e}"));
        }

        let mut mismatches = Vec::new();
        for (name, exported) in &exported_methods {
            match target_methods
                .iter()
                .find(|(target_name, _)| target_name == name)
            {
                None => mismatches.push(format!("{name}: not in candid/wallet.did")),
                Some((_, target)) => {
                    if let Err(e) = equal(&mut gamma, &env, exported, target) {
                        mismatches.push(format!("{name}: {exported} differs from {target}: {e}"));
                    }
                }
            }
        }
        assert!(
            mismatches.is_empty(),
            "interface mismatches:\n{}",
            mismatches.join("\n")
        );

        let missing: Vec<&str> = target_methods
            .iter()
            .map(|(name, _)| name.as_str())
            .filter(|name| {
                !exported_methods
                    .iter()
                    .any(|(exported, _)| exported == name)
            })
            .collect();
        eprintln!(
            "implemented {} of {} methods; not yet: {}",
            exported_methods.len(),
            target_methods.len(),
            missing.join(", ")
        );
    }
}
