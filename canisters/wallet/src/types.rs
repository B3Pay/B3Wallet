//! Rust mirrors of the types in `candid/wallet.did` that the implemented
//! methods use. The interface test checks them against that file.

use crate::ed25519;
use candid::{CandidType, Nat, Principal};
use serde::Deserialize;
use serde_bytes::ByteBuf;

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct InitArgs {
    pub claim_public_key: ByteBuf,
    pub claim_expires_at_ns: u64,
    pub release_channel: Principal,
    pub release_signers: Vec<ByteBuf>,
    pub release_threshold: u8,
    pub factory: Option<Principal>,
    /// The Bitcoin network of the wallet's default Bitcoin account, and of
    /// its threshold keys. None is mainnet.
    pub bitcoin_network: Option<BitcoinNetwork>,
    /// The wallet's frontend canister (decision 0018): a certified-assets
    /// canister whose only controller is the wallet.
    pub frontend: Option<Principal>,
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct UpgradeArgs {
    /// Sets the network of a wallet that has no Bitcoin or EVM account yet;
    /// once it has one, an upgrade never changes it.
    pub bitcoin_network: Option<BitcoinNetwork>,
    /// Names the wallet's frontend canister, once: a wallet that has one
    /// keeps it.
    pub frontend: Option<Principal>,
    /// Opens a claim for one more owner, by a passkey (decision 0018): how
    /// a wallet claimed before passkeys gets its first, and how a recovery
    /// replaces a lost one. Only who installs the wallet's code can open
    /// it: a controller. The wallet's own upgrades send no arguments.
    pub owner_claim: Option<OwnerClaim>,
}

/// A claim for one more owner: the Ed25519 public key (32 bytes) of its
/// keypair, whose private half lives only in the claim link, and its end.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct OwnerClaim {
    pub public_key: ByteBuf,
    pub expires_at_ns: u64,
}

impl OwnerClaim {
    /// The longest a claim for one more owner stays open.
    pub const MAX_OPEN_NS: u64 = 24 * 60 * 60 * 1_000_000_000;

    pub fn validate(&self, now_ns: u64) -> Result<(), String> {
        if ed25519::public_key(&self.public_key).is_none() {
            return Err("owner_claim's public_key must be an Ed25519 public key".to_string());
        }
        if self.expires_at_ns <= now_ns {
            return Err("owner_claim's expires_at_ns must be in the future".to_string());
        }
        if self.expires_at_ns - now_ns > Self::MAX_OPEN_NS {
            return Err("owner_claim stays open for at most a day".to_string());
        }
        Ok(())
    }
}

#[derive(CandidType, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Owner,
    Approver,
    Viewer,
    /// Reads, and proposes transfers that wait for an owner or an approver:
    /// its own approval never counts. For an AI agent or a script.
    Proposer,
    /// The frontend's member (decision 0018): reads, proposes the actions
    /// that wait for an owner, runs those that are ready, and makes the
    /// calls that move nothing. It never approves, rejects or confirms terms.
    Operator,
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Member {
    pub id: Principal,
    pub role: Role,
    pub label: String,
    pub added_at_ns: u64,
    pub added_by: Option<Principal>,
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ClaimArgs {
    pub signature: ByteBuf,
    /// The passkey that claims, when the caller is one (decision 0018).
    pub passkey: Option<Passkey>,
}

/// A WebAuthn passkey: its credential id, and its public key as the IC names
/// a sender, a DER-wrapped COSE key. The caller's principal is the
/// self-authenticating principal of that key.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Passkey {
    pub credential_id: ByteBuf,
    pub public_key: ByteBuf,
}

/// One open action as the approve page shows it, in the wallet's own words.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Approval {
    pub id: ActionId,
    /// What it does, a sentence with its full stop.
    pub words: String,
    /// What it sets beyond that, a sentence a line.
    pub details: Vec<String>,
    /// Who proposed it, and where it stands, in sentences.
    pub proposed: String,
    pub state: String,
    /// What the caller may do to it now.
    pub can_approve: bool,
    pub can_reject: bool,
    /// The owner's request a transfer answers, in the owner's words.
    pub request: Option<String>,
    /// What the guard said of the transfer when it was proposed, a sentence a
    /// line (`words::guard_words`); empty for an action the guard has nothing
    /// to say of.
    pub guard: Vec<String>,
    /// Whether the guard left something for the approver to weigh: approving
    /// it is approving anyway, and the wallet records that.
    pub flagged: bool,
}

/// An open request as the approve page shows it.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Asked {
    pub id: RequestId,
    /// The owner's own words.
    pub text: String,
    /// Who wrote it, when, and what answers it, in sentences.
    pub words: String,
    pub can_close: bool,
}

/// What the approve page shows, in one read: the open actions, the open
/// requests, and whether the caller may write a request.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Waiting {
    pub approvals: Vec<Approval>,
    pub requests: Vec<Asked>,
    pub can_ask: bool,
}

/// The wallet's frontend canister and who may upload files to it.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Frontend {
    pub canister: Option<Principal>,
    pub uploaders: Vec<Principal>,
}

#[derive(CandidType, Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum BitcoinNetwork {
    Mainnet,
    Testnet,
    Regtest,
}

/// An asset, named by where it lives: the ICP ledger, another ICRC-1
/// ledger, a Bitcoin network, or an EVM chain's native token.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Chain {
    Icp,
    Icrc(Principal),
    Bitcoin(BitcoinNetwork),
    Evm(u64),
}

/// What an account is, which says what it holds.
#[derive(CandidType, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccountKind {
    /// An ICRC-1 subaccount of the wallet's principal: ICP and every tracked
    /// ICRC-1 token.
    InternetComputer,
    /// The P2WPKH address of a threshold ECDSA key: bitcoin of its network.
    Bitcoin(BitcoinNetwork),
    /// The address of a threshold ECDSA key: the native token of every
    /// tracked EVM chain.
    Evm,
}

pub type AccountId = u32;
pub type ActionId = u64;
pub type RequestId = u64;

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum AccountHolder {
    Wallet,
    Extension(Principal),
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Account {
    pub id: AccountId,
    pub kind: AccountKind,
    pub label: String,
    pub index: u32,
    pub holder: AccountHolder,
    pub address: String,
    /// An Internet Computer account's ICP account identifier, in hex.
    pub icp_account_id: Option<String>,
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct AddAccountArgs {
    pub kind: AccountKind,
    pub label: String,
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct RenameAccountArgs {
    pub account: AccountId,
    pub label: String,
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Balance {
    pub account: AccountId,
    pub asset: Chain,
    pub amount: Nat,
    pub as_of_ns: u64,
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum Permission {
    ReadAccounts,
    ProposeTransfer,
    SpendSubWallet(Chain),
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Budget {
    pub chain: Chain,
    pub per_day: Nat,
    pub total: Option<Nat>,
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct TransferRequest {
    pub from: AccountId,
    /// What it sends. Absent only from transfers proposed before accounts
    /// had kinds; `propose` stores it.
    pub asset: Option<Chain>,
    pub to: String,
    pub amount: Nat,
    pub fee: Option<Nat>,
    pub memo: Option<ByteBuf>,
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Transfer(TransferRequest),
    AddMember {
        id: Principal,
        role: Role,
        label: String,
        /// The new member's passkey, which an owner or an approver needs
        /// (decision 0018, rule 1); the wallet keeps it when the action runs.
        passkey: Option<Passkey>,
    },
    RemoveMember(Principal),
    ChangeRole {
        id: Principal,
        role: Role,
    },
    InstallExtension {
        canister: Principal,
        granted: Vec<Permission>,
        budgets: Vec<Budget>,
    },
    UninstallExtension(Principal),
    SetPolicy(Policy),
    Upgrade {
        version: String,
        wasm_sha256: ByteBuf,
    },
    /// Makes `controller`, a recovery controller (decision 0009), the
    /// wallet's only controller, under the `SetPolicy` rule. After it the
    /// wallet cannot change its own code or controllers again.
    HandOverControl {
        controller: Principal,
        controller_module_hash: ByteBuf,
        controller_policy_sha256: ByteBuf,
    },
    /// Adds a contact (no `id`) or changes contact `id`: its name and all its
    /// addresses (decision 0015).
    SetContact {
        id: Option<ContactId>,
        name: String,
        addresses: Vec<ContactAddress>,
    },
    RemoveContact(ContactId),
    /// Lets a principal upload files to the wallet's frontend canister, and
    /// nothing else (decision 0018).
    AuthorizeUploader(Principal),
    /// Installs the frontend canister again with the release's default UI,
    /// which removes every uploader and every file they put there.
    ResetFrontend,
    /// Calls a contract on an EVM chain from an EVM account (decision 0020):
    /// one transaction with data, signed by the account's key. Under the
    /// `Transfer` rule, and never released by a daily limit.
    EvmCall(EvmCallRequest),
}

/// A call of a contract on an EVM chain.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct EvmCallRequest {
    /// The EVM account whose key signs it.
    pub from: AccountId,
    /// The EIP-155 id of a chain the wallet tracks.
    pub chain: u64,
    /// The contract's address.
    pub to: String,
    /// What it sends of the chain's own token with the call, in wei.
    pub value: Nat,
    /// The call's data: the function's selector and its arguments.
    pub data: ByteBuf,
    /// The most it pays in fees, in wei; none pays the chain's recent fees.
    pub fee: Option<Nat>,
}

impl EvmCallRequest {
    /// The call as the transfer of its value to its contract, which is what
    /// the sending of a transaction checks, counts and records.
    pub fn as_transfer(&self) -> TransferRequest {
        TransferRequest {
            from: self.from,
            asset: Some(Chain::Evm(self.chain)),
            to: self.to.clone(),
            amount: self.value.clone(),
            fee: self.fee.clone(),
            memo: None,
        }
    }
}

/// What `evm_read` asks a contract (decision 0020): a call that changes
/// nothing, answered by the chain's providers.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct EvmReadArgs {
    pub chain: u64,
    /// The contract's address.
    pub to: String,
    /// The call's data.
    pub data: ByteBuf,
    /// The account the call is read as from, when it matters to the contract.
    pub from: Option<AccountId>,
}

pub type ContactId = u32;

/// One address of a contact, for one kind of account.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ContactAddress {
    pub kind: AccountKind,
    pub address: String,
}

/// One of the owners' contacts (decision 0015): a name and its addresses,
/// nothing else.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Contact {
    pub id: ContactId,
    pub name: String,
    pub addresses: Vec<ContactAddress>,
    pub added_at_ns: u64,
    pub added_by: Principal,
    pub changed_at_ns: Option<u64>,
    pub changed_by: Option<Principal>,
}

/// Whom a proposer's transfer may pay (decision 0015).
#[derive(CandidType, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProposerRecipients {
    /// One of the wallet's own accounts, a contact, or an address the owner's
    /// request writes.
    Known,
    /// Any recipient.
    Any,
}

#[derive(CandidType, Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ActionKind {
    Transfer,
    AddMember,
    RemoveMember,
    ChangeRole,
    InstallExtension,
    UninstallExtension,
    SetPolicy,
    Upgrade,
    SetContact,
    RemoveContact,
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct DailyLimit {
    pub chain: Chain,
    pub amount: Nat,
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct PolicyRule {
    pub kind: ActionKind,
    pub quorum: u8,
    pub timelock_ns: u64,
    pub daily_limits: Vec<DailyLimit>,
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Policy {
    pub rules: Vec<PolicyRule>,
    /// Absent in a policy stored before decision 0015, and then `Known`.
    pub proposer_recipients: Option<ProposerRecipients>,
}

impl Policy {
    /// Whom a proposer's transfer may pay under this policy.
    pub fn proposer_recipients(&self) -> ProposerRecipients {
        self.proposer_recipients
            .unwrap_or(ProposerRecipients::Known)
    }
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct TxReceipt {
    pub account: AccountId,
    pub chain: Chain,
    pub tx_id: String,
    pub at_ns: u64,
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Done,
    Sent(TxReceipt),
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum ActionState {
    Waiting,
    Ready,
    Executed(Outcome),
    Rejected(Principal),
    Expired,
    Failed(String),
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Pending {
    pub id: ActionId,
    pub action: Action,
    pub proposed_by: Principal,
    pub proposed_at_ns: u64,
    pub approvals: Vec<Principal>,
    pub quorum: u8,
    pub executable_after_ns: u64,
    pub expires_at_ns: u64,
    pub state: ActionState,
    /// The owner's request a transfer answers (`propose_for`), whose words the guard checks it against.
    pub request: Option<RequestId>,
    /// Whether the wallet runs it itself once it has its quorum and its timelock has passed (decision 0023): an
    /// open transfer or contract call that waits for approvals, or that the wallet is still to start. Absent when
    /// a member runs it.
    pub wallet_runs: Option<bool>,
}

/// What an owner asked their agent to do, in their own words (decision 0012): the agent reads it with `requests`
/// and answers it with `propose_for`, and the guard checks the transfer against these words.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub id: RequestId,
    pub text: String,
    pub asked_by: Principal,
    pub asked_at_ns: u64,
    pub open: bool,
    /// The actions proposed for it, oldest first.
    pub answers: Vec<ActionId>,
    /// The terms the agent read in it, and what an owner said to them (decision 0014).
    pub terms: Option<RequestTerms>,
}

/// The terms an agent reads in an owner's request (decision 0014): the token by symbol, who is paid, the most and
/// the latest time the transfer may be sent, in the agent's words. The wallet's own page reads them with
/// `@meantjs/consent/terms` and shows them to the owners, who confirm them or say no.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct TermsDraft {
    pub token: String,
    pub to: String,
    pub max_amount: String,
    pub expires_by: String,
}

/// An owner's yes to a draft, as the wallet's page wrote it: the terms as `@meantjs/consent/terms` read them, as
/// JSON (RFC 8785), their SHA-256 in lowercase hex (the id the library gives them), and the words the owner confirmed.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct TermsConfirmation {
    pub terms: String,
    pub id: String,
    pub text: String,
    pub by: Principal,
    pub at_ns: u64,
}

/// An owner's no to a draft.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct TermsDecline {
    pub by: Principal,
    pub at_ns: u64,
}

/// The terms of a request: the agent's latest draft, numbered from 1, and what an owner said to it.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct RequestTerms {
    pub draft: TermsDraft,
    pub version: u32,
    pub drafted_by: Principal,
    pub drafted_at_ns: u64,
    pub confirmed: Option<TermsConfirmation>,
    pub declined: Option<TermsDecline>,
}

/// What the wallet's page sends when an owner confirms the draft numbered `version`.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ConfirmTermsArgs {
    pub version: u32,
    pub terms: String,
    pub id: String,
    pub text: String,
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum AuditEvent {
    Claimed,
    JoinRequested(Principal),
    AccountAdded(AccountId),
    /// An owner renamed an account (decision 0016).
    AccountRenamed {
        account: AccountId,
        from: String,
        to: String,
    },
    AssetTracked(Chain),
    AssetUntracked(Chain),
    Proposed(ActionId),
    Approved(ActionId),
    Rejected(ActionId),
    Executed(ActionId),
    ExtensionCall {
        extension: Principal,
        request: String,
    },
    UpgradeStaged(String),
    UpgradeInstalled(String),
    UpgradeFailed(String),
    CyclesLow(Nat),
    Asked(RequestId),
    RequestClosed(RequestId),
    /// The guard file's model release, loaded by an owner.
    GuardLoaded(String),
    /// Terms written for a request, confirmed by an owner, or refused by one (decision 0014).
    TermsProposed(RequestId),
    TermsConfirmed(RequestId),
    TermsDeclined(RequestId),
    /// An approver approved an action the guard had not found clean, having been shown why (decision 0019).
    ApprovedFlagged(ActionId),
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct AuditEntry {
    pub seq: u64,
    pub at_ns: u64,
    pub by: Option<Principal>,
    pub event: AuditEvent,
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct AuditRequest {
    pub before_seq: Option<u64>,
    pub limit: u16,
}

/// What `http_request` answers. The request is `ic_http_certification`'s
/// `HttpRequest`, whose Candid type is the one in `candid/wallet.did`.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct HttpResponse {
    pub status_code: u16,
    pub headers: Vec<(String, String)>,
    pub body: ByteBuf,
}

impl Action {
    pub fn kind(&self) -> ActionKind {
        match self {
            Action::Transfer(_) => ActionKind::Transfer,
            Action::AddMember { .. } => ActionKind::AddMember,
            Action::RemoveMember(_) => ActionKind::RemoveMember,
            Action::ChangeRole { .. } => ActionKind::ChangeRole,
            Action::InstallExtension { .. } => ActionKind::InstallExtension,
            Action::UninstallExtension(_) => ActionKind::UninstallExtension,
            // Giving up control is approved like the policy, by the
            // strongest rule.
            Action::SetPolicy(_) | Action::HandOverControl { .. } => ActionKind::SetPolicy,
            Action::Upgrade { .. } => ActionKind::Upgrade,
            Action::SetContact { .. } => ActionKind::SetContact,
            Action::RemoveContact(_) => ActionKind::RemoveContact,
            // Code on the frontend's origin, like an extension's, runs
            // beside the wallet: approved under the extension rule.
            Action::AuthorizeUploader(_) | Action::ResetFrontend => ActionKind::InstallExtension,
            // A call may move what a transfer moves: approved under its rule.
            Action::EvmCall(_) => ActionKind::Transfer,
        }
    }

    /// What the action sends as one transaction or ledger call, as a
    /// transfer: a transfer itself, or a contract call's value to its
    /// contract.
    pub fn sends(&self) -> Option<TransferRequest> {
        match self {
            Action::Transfer(request) => Some(request.clone()),
            Action::EvmCall(call) => Some(call.as_transfer()),
            _ => None,
        }
    }

    /// The data of a contract call's transaction; a transfer has none.
    pub fn call_data(&self) -> &[u8] {
        match self {
            Action::EvmCall(call) => &call.data,
            _ => &[],
        }
    }
}

impl ActionKind {
    pub const ALL: [ActionKind; 10] = [
        ActionKind::Transfer,
        ActionKind::AddMember,
        ActionKind::RemoveMember,
        ActionKind::ChangeRole,
        ActionKind::InstallExtension,
        ActionKind::UninstallExtension,
        ActionKind::SetPolicy,
        ActionKind::Upgrade,
        ActionKind::SetContact,
        ActionKind::RemoveContact,
    ];
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum WalletError {
    NotClaimed,
    AlreadyClaimed,
    ClaimExpired,
    BadSignature,
    NotAMember,
    Forbidden(String),
    NotFound(String),
    InvalidArgument(String),
    PolicyViolation(String),
    BudgetExceeded { chain: Chain, remaining: Nat },
    TimelockActive { executable_after_ns: u64 },
    QuorumNotMet { approvals: u8, quorum: u8 },
    UpgradeInProgress,
    ReleaseRejected(String),
    ChainError(String),
    InsufficientCycles { available: Nat, needed: Nat },
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum WalletArg {
    Init(InitArgs),
    Upgrade(Option<UpgradeArgs>),
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum UpgradeState {
    Idle,
    Staging {
        version: String,
        chunks_uploaded: u32,
        chunks_total: u32,
    },
    Installing {
        version: String,
        wasm_sha256: ByteBuf,
        started_at_ns: u64,
        deadline_ns: u64,
    },
    Failed {
        version: String,
        reason: String,
        at_ns: u64,
    },
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub version: String,
    pub claimed: bool,
    pub claim_expires_at_ns: Option<u64>,
    pub cycles: Nat,
    pub upgrade: UpgradeState,
    pub release_channel: Principal,
    pub bitcoin_network: BitcoinNetwork,
}

/// Bytes of the guard file (`guard::FILE_BYTES` long) written at `offset`.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct GuardUploadArgs {
    pub offset: u64,
    pub chunk: ByteBuf,
}

/// The guard file this release pins, and what is loaded.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct GuardStatus {
    pub file_sha256: ByteBuf,
    pub file_bytes: u64,
    pub loaded: bool,
    /// The SHA-256 of the file that is loaded. It is `file_sha256`, or after an upgrade the file the release
    /// before pinned, which runs until an owner uploads this release's.
    pub loaded_file_sha256: Option<ByteBuf>,
    /// The model's release and the SHA-256 of its weights, from the loaded file.
    pub release: Option<String>,
    pub model_sha256: Option<String>,
}

/// Where the guard read a slot in the request: `[start, end)` in code points, and the words.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct GuardSpan {
    pub slot: String,
    pub start: u32,
    pub end: u32,
    pub text: String,
}

#[derive(CandidType, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuardVerdict {
    Same,
    Differs,
    NotChecked,
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct GuardField {
    pub field: String,
    pub verdict: GuardVerdict,
}

/// Differs: a field differs or the request raised a flag. Matches: amount, asset and recipient are the same.
/// Partial: nothing differs, but not all three could be checked.
#[derive(CandidType, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuardOverall {
    Differs,
    Matches,
    Partial,
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct GuardMatch {
    pub cue: String,
    pub start: u32,
    pub end: u32,
    pub text: String,
}

/// A text the approver reads (the proposer's label, the memo), through the keyword list.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct GuardText {
    pub name: String,
    pub text: String,
    pub flags: Vec<String>,
    pub matched: Vec<GuardMatch>,
}

/// What the guard said of a transfer when it was proposed for a request (decision 0019): the wallet runs it then,
/// in the update call, so every replica of the subnet agrees on it, and keeps it with the action.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct StoredGuard {
    /// The request's words the guard read.
    pub request: String,
    pub outcome: GuardOutcome,
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum GuardOutcome {
    /// The guard did not run, and why: its model is not loaded, or it could not read the request.
    NotRun(String),
    Read(GuardReading),
}

/// A `GuardReport` as the wallet keeps it: without the spans and the confidence, which no sentence shows.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct GuardReading {
    pub class: String,
    pub abstain: bool,
    pub fields: Vec<GuardField>,
    pub request_flags: Vec<String>,
    pub overall: GuardOverall,
    pub texts: Vec<GuardText>,
    pub instructions: u64,
}

impl StoredGuard {
    /// Whether the guard read the request and found the transfer to be what it asks, with nothing for the approver
    /// to weigh: no field differs, the amount, asset and recipient were checked, the guard was sure of its reading,
    /// and neither the proposer's label nor the memo presses the approver.
    pub fn is_clean(&self) -> bool {
        match &self.outcome {
            GuardOutcome::NotRun(_) => false,
            GuardOutcome::Read(reading) => {
                reading.overall == GuardOverall::Matches
                    && !reading.abstain
                    && reading.texts.iter().all(|text| text.flags.is_empty())
            }
        }
    }

    /// Whether the guard ran and did not find the transfer clean: what `approve` refuses, so that only
    /// `approve_shown`, which proves the approver saw the guard's words, approves it.
    pub fn ran_and_flagged(&self) -> bool {
        matches!(self.outcome, GuardOutcome::Read(_)) && !self.is_clean()
    }
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq)]
pub struct GuardReport {
    /// The owner's words it checked: the request the transfer answers.
    pub request: String,
    pub class: String,
    pub abstain: bool,
    pub confidence: f32,
    pub spans: Vec<GuardSpan>,
    pub fields: Vec<GuardField>,
    pub request_flags: Vec<String>,
    pub overall: GuardOverall,
    pub texts: Vec<GuardText>,
    pub instructions: u64,
}

/// Canister ids are opaque principals, whose last byte is 0x01.
pub fn is_canister_id(id: &Principal) -> bool {
    id.as_slice().last() == Some(&0x01)
}

impl InitArgs {
    /// Checks the install arguments before anything is stored. `now_ns` is the
    /// IC time at install.
    pub fn validate(&self, now_ns: u64) -> Result<(), String> {
        if ed25519::public_key(&self.claim_public_key).is_none() {
            return Err("claim_public_key must be an Ed25519 public key".to_string());
        }
        if self.claim_expires_at_ns <= now_ns {
            return Err("claim_expires_at_ns must be in the future".to_string());
        }
        if !is_canister_id(&self.release_channel) {
            return Err("release_channel must be a canister id".to_string());
        }
        // The same keys check every release the wallet installs.
        release::Signers::new(&self.release_signers, self.release_threshold)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ed25519::tests::NOT_A_POINT;
    use ed25519_dalek::SigningKey;

    const NOW: u64 = 1_000;

    fn key(seed: u8) -> ByteBuf {
        let key = SigningKey::from_bytes(&[seed; 32]).verifying_key();
        ByteBuf::from(key.to_bytes().to_vec())
    }

    fn valid() -> InitArgs {
        InitArgs {
            claim_public_key: key(1),
            claim_expires_at_ns: NOW + 1,
            release_channel: Principal::from_slice(&[0, 0, 0, 0, 0, 0, 0, 1, 1, 1]),
            release_signers: vec![key(2), key(3)],
            release_threshold: 2,
            factory: None,
            bitcoin_network: None,
            frontend: None,
        }
    }

    #[test]
    fn accepts_valid_arguments() {
        assert_eq!(valid().validate(NOW), Ok(()));
    }

    #[test]
    fn rejects_a_claim_key_that_is_not_an_ed25519_key() {
        for claim_public_key in [vec![1; 31], NOT_A_POINT.to_vec()] {
            let args = InitArgs {
                claim_public_key: ByteBuf::from(claim_public_key),
                ..valid()
            };
            assert!(args.validate(NOW).unwrap_err().contains("claim_public_key"));
        }
    }

    #[test]
    fn rejects_a_claim_that_already_expired() {
        let args = InitArgs {
            claim_expires_at_ns: NOW,
            ..valid()
        };
        assert!(args.validate(NOW).unwrap_err().contains("future"));
    }

    #[test]
    fn rejects_a_release_channel_that_is_not_a_canister() {
        let user = Principal::self_authenticating([7; 32]);
        for release_channel in [
            Principal::anonymous(),
            Principal::management_canister(),
            user,
        ] {
            let args = InitArgs {
                release_channel,
                ..valid()
            };
            assert!(args.validate(NOW).unwrap_err().contains("release_channel"));
        }
    }

    #[test]
    fn rejects_a_malformed_signer_key() {
        for bad in [vec![3; 33], NOT_A_POINT.to_vec()] {
            let args = InitArgs {
                release_signers: vec![key(2), ByteBuf::from(bad)],
                ..valid()
            };
            assert!(args.validate(NOW).unwrap_err().contains("signer key 1"));
        }
    }

    #[test]
    fn rejects_a_repeated_signer_key() {
        let args = InitArgs {
            release_signers: vec![key(2), key(2)],
            release_threshold: 1,
            ..valid()
        };
        assert!(args.validate(NOW).unwrap_err().contains("repeat"));
    }

    #[test]
    fn rejects_more_than_sixteen_signer_keys() {
        let args = InitArgs {
            release_signers: (1..=17).map(key).collect(),
            ..valid()
        };
        assert!(args.validate(NOW).unwrap_err().contains("at most 16"));
        let args = InitArgs {
            release_signers: (1..=16).map(key).collect(),
            ..valid()
        };
        assert_eq!(args.validate(NOW), Ok(()));
    }

    #[test]
    fn rejects_a_threshold_outside_the_signer_count() {
        for release_threshold in [0, 3] {
            let args = InitArgs {
                release_threshold,
                ..valid()
            };
            assert!(
                args.validate(NOW)
                    .unwrap_err()
                    .contains("release threshold")
            );
        }
    }
}
