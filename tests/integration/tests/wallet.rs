//! The real wallet Wasm in PocketIC. Build it first:
//! `cargo build -p wallet --target wasm32-unknown-unknown --release`.
//! PocketIC uses the server binary named by `POCKET_IC_BIN`.

use candid::types::{FuncMode, TypeInner};
use candid::{CandidType, Deserialize, Principal, decode_one, encode_args, encode_one};
use candid_parser::utils::CandidSource;
use ed25519_dalek::{Signer, SigningKey};
use ic_cdk_bitcoin_canister::{
    Config, Fees, GetUtxosRequest, GetUtxosResponse, NetworkInRequest, SetConfigRequest,
};
use ic_http_certification::{HttpRequest, StatusCode};
use ic_response_verification::types::VerifiedResponse;
use ic_response_verification::verify_request_response_pair;
use icrc_ledger_types::icrc1::account::Account as LedgerAccount;
use pocket_ic::common::rest::{IcpFeatures, IcpFeaturesConfig};
use pocket_ic::{ErrorCode, PocketIc, PocketIcBuilder, RejectCode, RejectResponse};
use serde_bytes::ByteBuf;
use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime};
use wallet::{
    Account, AccountHolder, AccountKind, Action, ActionId, ActionKind, ActionState, AddAccountArgs,
    AuditEntry, AuditEvent, AuditRequest, Balance, BitcoinNetwork, Chain, ClaimArgs, Contact,
    ContactAddress, DailyLimit, InitArgs, Member, NOT_A_MEMBER, NOT_A_PROPOSER, NOT_A_RUNNER,
    NOT_AN_APPROVER, NOT_AN_OWNER, NOT_AN_OWNER_OR_OPERATOR, NOT_CLAIMED, Outcome, Passkey,
    Pending, Policy, ProposerRecipients, RenameAccountArgs, Role, Status, TransferRequest,
    UpgradeArgs, UpgradeState, WalletArg, WalletError,
};

const DAY_NS: u64 = 24 * 60 * 60 * 1_000_000_000;

fn wasm() -> Vec<u8> {
    let path = std::env::var("WALLET_WASM").unwrap_or_else(|_| {
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../target/wasm32-unknown-unknown/release/wallet.wasm"
        )
        .to_string()
    });
    std::fs::read(&path).unwrap_or_else(|e| {
        panic!("cannot read {path} ({e}); build it with `cargo build -p wallet --target wasm32-unknown-unknown --release`")
    })
}

fn release_channel() -> Principal {
    Principal::from_text("rrkah-fqaaa-aaaaa-aaaaq-cai").unwrap()
}

fn public_key(key: &SigningKey) -> ByteBuf {
    ByteBuf::from(key.verifying_key().to_bytes().to_vec())
}

/// The keypair a claim link would carry.
fn claim_key() -> SigningKey {
    SigningKey::from_bytes(&[1; 32])
}

/// A member's principal: the principal of its passkey, so that it can be
/// made an owner or an approver (decision 0018, rule 1).
fn user(seed: u8) -> Principal {
    Principal::self_authenticating(&passkey(seed).public_key)
}

/// A DER-wrapped COSE key, as `@icp-sdk/core` writes a passkey's: PocketIC
/// takes any sender, so its bytes need not be a real P-256 key.
fn passkey(seed: u8) -> Passkey {
    let cose = [seed; 77];
    let mut inner = vec![
        0x30, 0x0c, 0x06, 0x0a, 0x2b, 0x06, 0x01, 0x04, 0x01, 0x83, 0xb8, 0x43, 0x01, 0x01,
    ];
    inner.extend([0x03, u8::try_from(cose.len() + 1).unwrap(), 0x00]);
    inner.extend(cose);
    let mut der = vec![0x30, u8::try_from(inner.len()).unwrap()];
    der.extend(inner);
    Passkey {
        credential_id: ByteBuf::from(vec![seed; 16]),
        public_key: ByteBuf::from(der),
    }
}

/// The passkey of `id`, if it is a `user`.
fn passkey_of(id: Principal) -> Option<Passkey> {
    (0..=u8::MAX)
        .map(passkey)
        .find(|passkey| Principal::self_authenticating(&passkey.public_key) == id)
}

fn init_args(pic: &PocketIc) -> InitArgs {
    InitArgs {
        claim_public_key: public_key(&claim_key()),
        claim_expires_at_ns: pic.get_time().as_nanos_since_unix_epoch() + DAY_NS,
        release_channel: release_channel(),
        release_signers: vec![
            public_key(&SigningKey::from_bytes(&[2; 32])),
            public_key(&SigningKey::from_bytes(&[3; 32])),
        ],
        release_threshold: 2,
        factory: None,
        bitcoin_network: None,
        frontend: None,
    }
}

fn empty_canister(pic: &PocketIc) -> Principal {
    let id = pic.create_canister();
    pic.add_cycles(id, 2_000_000_000_000);
    id
}

/// A fresh install that reports failure instead of panicking.
fn try_install(pic: &PocketIc, id: Principal, arg: &WalletArg) -> Result<(), String> {
    pic.reinstall_canister(id, wasm(), encode_one(arg).unwrap(), None)
        .map_err(|reject| format!("{reject:?}"))
}

fn status(pic: &PocketIc, id: Principal) -> Status {
    let reply = pic
        .query_call(
            id,
            Principal::anonymous(),
            "status",
            encode_one(()).unwrap(),
        )
        .expect("status answers");
    decode_one(&reply).unwrap()
}

fn installed_wallet(pic: &PocketIc) -> Principal {
    let id = empty_canister(pic);
    try_install(pic, id, &WalletArg::Init(init_args(pic))).unwrap();
    id
}

/// What the browser signs with the claim key for `caller` on `wallet`.
fn claim_signature(wallet: Principal, caller: Principal) -> ByteBuf {
    let message = wallet::claim_message(wallet, caller);
    ByteBuf::from(claim_key().sign(message.as_bytes()).to_bytes().to_vec())
}

fn claim(
    pic: &PocketIc,
    id: Principal,
    caller: Principal,
    signature: ByteBuf,
) -> Result<Member, WalletError> {
    let reply = pic
        .update_call(
            id,
            caller,
            "claim",
            encode_one(ClaimArgs {
                signature,
                passkey: None,
            })
            .unwrap(),
        )
        .expect("claim answers");
    decode_one(&reply).unwrap()
}

#[test]
fn status_reports_the_install_arguments() {
    let pic = PocketIc::new();
    let id = empty_canister(&pic);
    let args = init_args(&pic);
    try_install(&pic, id, &WalletArg::Init(args.clone())).unwrap();

    let status = status(&pic, id);
    assert_eq!(status.version, "0.1.0");
    assert!(!status.claimed);
    assert_eq!(status.claim_expires_at_ns, Some(args.claim_expires_at_ns));
    assert_eq!(status.release_channel, release_channel());
    assert_eq!(status.upgrade, UpgradeState::Idle);
    assert!(status.cycles > 0u64, "cycles: {}", status.cycles);
}

#[test]
fn install_without_init_arguments_is_refused() {
    let pic = PocketIc::new();
    let id = empty_canister(&pic);
    let err = try_install(&pic, id, &WalletArg::Upgrade(None)).unwrap_err();
    assert!(err.contains("install needs WalletArg::Init"), "{err}");
}

#[test]
fn install_with_invalid_arguments_is_refused() {
    let pic = PocketIc::new();
    let id = empty_canister(&pic);
    let args = InitArgs {
        claim_public_key: ByteBuf::from(vec![1; 31]),
        ..init_args(&pic)
    };
    let err = try_install(&pic, id, &WalletArg::Init(args)).unwrap_err();
    assert!(err.contains("invalid InitArgs: claim_public_key"), "{err}");
}

/// An upgrade in a later round. The IC rate-limits `install_code` on a
/// canister whose previous installs used many instructions, and each round
/// pays some of that back.
fn upgrade(pic: &PocketIc, id: Principal, arg: &WalletArg) -> Result<(), String> {
    pic.tick();
    pic.upgrade_canister(id, wasm(), encode_one(arg).unwrap(), None)
        .map_err(|reject| format!("{reject:?}"))
}

#[test]
fn upgrades_keep_the_state_in_stable_memory() {
    let pic = PocketIc::new();
    let id = empty_canister(&pic);
    try_install(&pic, id, &WalletArg::Init(init_args(&pic))).unwrap();
    let before = status(&pic, id);

    for _ in 0..2 {
        upgrade(&pic, id, &WalletArg::Upgrade(None)).unwrap();
        let after = status(&pic, id);
        assert_eq!(after.claim_expires_at_ns, before.claim_expires_at_ns);
        assert_eq!(after.release_channel, before.release_channel);
        assert_eq!(after.claimed, before.claimed);
        assert_eq!(after.upgrade, UpgradeState::Idle);
    }
}

#[test]
fn an_upgrade_with_init_arguments_is_refused() {
    let pic = PocketIc::new();
    let id = empty_canister(&pic);
    let args = init_args(&pic);
    try_install(&pic, id, &WalletArg::Init(args.clone())).unwrap();

    let other = InitArgs {
        release_channel: Principal::from_text("ryjl3-tyaaa-aaaaa-aaaba-cai").unwrap(),
        ..args.clone()
    };
    let err = upgrade(&pic, id, &WalletArg::Init(other)).unwrap_err();
    assert!(err.contains("an upgrade needs WalletArg::Upgrade"), "{err}");
    assert_eq!(status(&pic, id).release_channel, args.release_channel);
}

/// A canister whose stable memory holds no wallet state, as the step 1 Wasm
/// left it, refuses the upgrade and keeps its running version.
#[test]
fn an_upgrade_without_stored_state_is_refused() {
    let pic = PocketIc::new();
    let id = empty_canister(&pic);
    let empty_module = b"\0asm\x01\0\0\0".to_vec();
    pic.install_canister(id, empty_module, vec![], None);
    let module_hash = pic.canister_status(id, None).unwrap().module_hash;

    let err = upgrade(&pic, id, &WalletArg::Upgrade(None)).unwrap_err();
    assert!(
        err.contains("the upgrade cannot read the state: stable memory holds no configuration"),
        "{err}"
    );
    assert_eq!(
        pic.canister_status(id, None).unwrap().module_hash,
        module_hash
    );
}

#[test]
fn the_claim_makes_the_caller_the_first_owner() {
    let pic = PocketIc::new();
    let id = installed_wallet(&pic);
    let owner = user(7);

    let member = claim(&pic, id, owner, claim_signature(id, owner)).unwrap();
    assert_eq!(member.id, owner);
    assert_eq!(member.role, Role::Owner);
    assert_eq!(member.added_by, None);
    assert_eq!(
        member.added_at_ns,
        pic.get_time().as_nanos_since_unix_epoch()
    );

    let status = status(&pic, id);
    assert!(status.claimed);
    assert_eq!(status.claim_expires_at_ns, None);
}

#[test]
fn a_signature_for_another_principal_is_refused() {
    let pic = PocketIc::new();
    let id = installed_wallet(&pic);
    let (owner, thief) = (user(7), user(8));
    let signature = claim_signature(id, owner);

    // Someone who saw the signature in flight cannot use it.
    assert_eq!(
        claim(&pic, id, thief, signature.clone()),
        Err(WalletError::BadSignature)
    );
    assert!(!status(&pic, id).claimed);
    // The failed attempt used nothing up.
    assert!(claim(&pic, id, owner, signature).is_ok());
}

#[test]
fn a_replayed_signature_and_a_second_claim_are_refused() {
    let pic = PocketIc::new();
    let id = installed_wallet(&pic);
    let (owner, second) = (user(7), user(8));
    let signature = claim_signature(id, owner);
    claim(&pic, id, owner, signature.clone()).unwrap();

    assert_eq!(
        claim(&pic, id, owner, signature),
        Err(WalletError::AlreadyClaimed)
    );
    assert_eq!(
        claim(&pic, id, second, claim_signature(id, second)),
        Err(WalletError::AlreadyClaimed)
    );
}

#[test]
fn an_expired_claim_is_refused() {
    let pic = PocketIc::new();
    let id = installed_wallet(&pic);
    let owner = user(7);
    pic.advance_time(Duration::from_nanos(DAY_NS));

    assert_eq!(
        claim(&pic, id, owner, claim_signature(id, owner)),
        Err(WalletError::ClaimExpired)
    );
    assert!(!status(&pic, id).claimed);
}

#[test]
fn the_anonymous_principal_cannot_claim() {
    let pic = PocketIc::new();
    let id = installed_wallet(&pic);
    let anonymous = Principal::anonymous();

    assert!(matches!(
        claim(&pic, id, anonymous, claim_signature(id, anonymous)),
        Err(WalletError::Forbidden(_))
    ));
    assert!(!status(&pic, id).claimed);
}

#[test]
fn a_signature_for_another_wallet_is_refused() {
    let pic = PocketIc::new();
    // Two wallets installed with the same claim key.
    let (first, second) = (installed_wallet(&pic), installed_wallet(&pic));
    let owner = user(7);

    assert_eq!(
        claim(&pic, second, owner, claim_signature(first, owner)),
        Err(WalletError::BadSignature)
    );
    assert!(claim(&pic, first, owner, claim_signature(first, owner)).is_ok());
}

#[test]
fn the_claim_survives_an_upgrade() {
    let pic = PocketIc::new();
    let id = installed_wallet(&pic);
    let (owner, second) = (user(7), user(8));
    claim(&pic, id, owner, claim_signature(id, owner)).unwrap();

    upgrade(&pic, id, &WalletArg::Upgrade(None)).unwrap();
    let status = status(&pic, id);
    assert!(status.claimed);
    assert_eq!(status.claim_expires_at_ns, None);
    assert_eq!(
        claim(&pic, id, second, claim_signature(id, second)),
        Err(WalletError::AlreadyClaimed)
    );
}

fn whoami(pic: &PocketIc, id: Principal, caller: Principal) -> Option<Member> {
    let reply = pic
        .query_call(id, caller, "whoami", encode_one(()).unwrap())
        .expect("whoami answers");
    decode_one(&reply).unwrap()
}

fn members(pic: &PocketIc, id: Principal, caller: Principal) -> Result<Vec<Member>, WalletError> {
    let reply = pic
        .query_call(id, caller, "members", encode_one(()).unwrap())
        .expect("members answers");
    decode_one(&reply).unwrap()
}

#[test]
fn whoami_and_members_answer_the_owner_also_after_an_upgrade() {
    let pic = PocketIc::new();
    let id = installed_wallet(&pic);
    let owner = user(7);
    let member = claim(&pic, id, owner, claim_signature(id, owner)).unwrap();

    for upgraded in [false, true] {
        if upgraded {
            upgrade(&pic, id, &WalletArg::Upgrade(None)).unwrap();
        }
        assert_eq!(whoami(&pic, id, owner), Some(member.clone()));
        assert_eq!(members(&pic, id, owner), Ok(vec![member.clone()]));
    }
}

#[test]
fn whoami_tells_a_non_member_that_it_is_not_one() {
    let pic = PocketIc::new();
    let id = installed_wallet(&pic);
    let owner = user(7);
    claim(&pic, id, owner, claim_signature(id, owner)).unwrap();

    assert_eq!(whoami(&pic, id, user(8)), None);
    assert_eq!(whoami(&pic, id, Principal::anonymous()), None);
}

/// What anyone may call before the claim. Every other method is refused.
const PUBLIC_BEFORE_CLAIM: &[&str] = &["claim", "status", "http_request"];
/// What anyone may call once the wallet is claimed. Every other method is for
/// members only.
const PUBLIC_AFTER_CLAIM: &[&str] = &[
    "claim",
    "status",
    "http_request",
    "whoami",
    "request_join",
    "passkey_key",
];

/// Every method of `candid/wallet.did` in name order, and whether it is a
/// query.
fn target_methods() -> Vec<(String, bool)> {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../candid/wallet.did");
    let (env, actor) = CandidSource::File(Path::new(path))
        .load()
        .expect("candid/wallet.did parses");
    let actor = env.trace_type(&actor.expect("a service")).unwrap();
    let TypeInner::Class(_, service) = actor.as_ref() else {
        panic!("the service has no init arguments: {actor}");
    };
    env.as_service(service)
        .unwrap()
        .iter()
        .map(|(name, method)| {
            let modes = &env.as_func(method).unwrap().modes;
            let query = modes
                .iter()
                .any(|mode| matches!(mode, FuncMode::Query | FuncMode::CompositeQuery));
            (name.clone(), query)
        })
        .collect()
}

/// A call without arguments: a method that runs at all fails to decode them,
/// so only a guard, which runs before decoding, can answer with its message.
fn call_without_arguments(
    pic: &PocketIc,
    id: Principal,
    caller: Principal,
    method: &str,
    query: bool,
) -> Result<Vec<u8>, RejectResponse> {
    let arg = encode_args(()).unwrap();
    if query {
        pic.query_call(id, caller, method, arg)
    } else {
        pic.update_call(id, caller, method, arg)
    }
}

/// Calls, as `caller`, every method of the target interface that is not in
/// `public`, and checks that each one is refused with `refusal` or is not
/// implemented yet. Returns the methods it refused.
fn methods_refused(
    pic: &PocketIc,
    id: Principal,
    caller: Principal,
    public: &[&str],
    refusal: &str,
) -> Vec<String> {
    let methods = target_methods();
    for name in public {
        assert!(
            methods.iter().any(|(method, _)| method == name),
            "{name} is not in candid/wallet.did"
        );
    }
    let (mut refused, mut not_yet, mut wrong) = (Vec::new(), Vec::new(), Vec::new());
    for (method, query) in methods {
        if public.contains(&method.as_str()) {
            continue;
        }
        match call_without_arguments(pic, id, caller, &method, query) {
            Err(reject) if reject.error_code == ErrorCode::CanisterMethodNotFound => {
                not_yet.push(method)
            }
            Err(reject)
                if reject.reject_code == RejectCode::CanisterReject
                    && reject.reject_message == refusal =>
            {
                refused.push(method)
            }
            other => wrong.push(format!("{method}: {other:?}")),
        }
    }
    assert!(
        wrong.is_empty(),
        "not refused with {refusal:?}:\n{}",
        wrong.join("\n")
    );
    eprintln!(
        "refused: {}; not implemented yet: {}",
        refused.join(", "),
        not_yet.join(", ")
    );
    refused
}

#[test]
fn before_the_claim_only_the_public_methods_answer() {
    let pic = PocketIc::new();
    let id = installed_wallet(&pic);

    for caller in [user(8), Principal::anonymous()] {
        let refused = methods_refused(&pic, id, caller, PUBLIC_BEFORE_CLAIM, NOT_CLAIMED);
        assert_eq!(
            refused,
            [
                "accounts",
                "add_account",
                "approvals",
                "approve",
                "approve_shown",
                "ask",
                "assets",
                "audit_log",
                "balance",
                "close_request",
                "confirm_terms",
                "contacts",
                "decline_terms",
                "evm_read",
                "execute",
                "frontend",
                "guard_check",
                "guard_load",
                "guard_status",
                "guard_upload",
                "members",
                "passkey_key",
                "pending",
                "policy",
                "propose",
                "propose_for",
                "propose_terms",
                "reject",
                "release_available",
                "rename_account",
                "request",
                "request_join",
                "requests",
                "track_asset",
                "untrack_asset",
                "upgrade_status",
                "waiting",
                "whoami"
            ]
        );
    }
}

#[test]
fn a_non_member_is_refused_by_every_method_for_members() {
    let pic = PocketIc::new();
    let id = installed_wallet(&pic);
    let owner = user(7);
    claim(&pic, id, owner, claim_signature(id, owner)).unwrap();

    for caller in [user(8), Principal::anonymous()] {
        let refused = methods_refused(&pic, id, caller, PUBLIC_AFTER_CLAIM, NOT_A_MEMBER);
        assert_eq!(
            refused,
            [
                "accounts",
                "add_account",
                "approvals",
                "approve",
                "approve_shown",
                "ask",
                "assets",
                "audit_log",
                "balance",
                "close_request",
                "confirm_terms",
                "contacts",
                "decline_terms",
                "evm_read",
                "execute",
                "frontend",
                "guard_check",
                "guard_load",
                "guard_status",
                "guard_upload",
                "members",
                "pending",
                "policy",
                "propose",
                "propose_for",
                "propose_terms",
                "reject",
                "release_available",
                "rename_account",
                "request",
                "requests",
                "track_asset",
                "untrack_asset",
                "upgrade_status",
                "waiting"
            ]
        );
    }
}

// ---- Step 5: the policy and pending actions ----------------------------------

const HOUR_NS: u64 = 60 * 60 * 1_000_000_000;

fn update<R: CandidType + for<'de> Deserialize<'de>>(
    pic: &PocketIc,
    id: Principal,
    caller: Principal,
    method: &str,
    arg: &impl CandidType,
) -> R {
    let reply = pic
        .update_call(id, caller, method, encode_one(arg).unwrap())
        .unwrap_or_else(|reject| panic!("{method} answers: {reject}"));
    decode_one(&reply).unwrap()
}

fn query<R: CandidType + for<'de> Deserialize<'de>>(
    pic: &PocketIc,
    id: Principal,
    caller: Principal,
    method: &str,
) -> R {
    let reply = pic
        .query_call(id, caller, method, encode_one(()).unwrap())
        .unwrap_or_else(|reject| panic!("{method} answers: {reject}"));
    decode_one(&reply).unwrap()
}

type PendingResult = Result<Pending, WalletError>;

fn propose(pic: &PocketIc, id: Principal, caller: Principal, action: Action) -> PendingResult {
    update(pic, id, caller, "propose", &action)
}

/// `approve`, `reject` or `execute`.
fn act(
    pic: &PocketIc,
    id: Principal,
    caller: Principal,
    method: &str,
    action: ActionId,
) -> PendingResult {
    update(pic, id, caller, method, &action)
}

fn pending(pic: &PocketIc, id: Principal, caller: Principal) -> Vec<Pending> {
    query::<Result<Vec<Pending>, WalletError>>(pic, id, caller, "pending").unwrap()
}

fn policy(pic: &PocketIc, id: Principal, caller: Principal) -> Policy {
    query::<Result<Policy, WalletError>>(pic, id, caller, "policy").unwrap()
}

/// A wallet claimed by `user(7)`.
fn claimed_wallet(pic: &PocketIc) -> (Principal, Principal) {
    let id = installed_wallet(pic);
    let owner = user(7);
    claim(pic, id, owner, claim_signature(id, owner)).unwrap();
    (id, owner)
}

fn add_member_action(id: Principal, role: Role) -> Action {
    add_member_action_labelled(id, role, "device")
}

fn add_member_action_labelled(id: Principal, role: Role, label: &str) -> Action {
    Action::AddMember {
        id,
        role,
        label: label.to_string(),
        passkey: passkey_of(id),
    }
}

/// Proposes and executes an action whose rule needs one approval and no
/// timelock.
fn run_at_once(pic: &PocketIc, id: Principal, owner: Principal, action: Action) {
    let proposed = propose(pic, id, owner, action).unwrap();
    assert_eq!(proposed.state, ActionState::Ready);
    let executed = act(pic, id, owner, "execute", proposed.id).unwrap();
    assert_eq!(executed.state, ActionState::Executed(Outcome::Done));
}

#[test]
fn a_new_wallet_has_the_default_policy() {
    let pic = PocketIc::new();
    let (id, owner) = claimed_wallet(&pic);
    let policy = policy(&pic, id, owner);
    assert_eq!(policy.rules.len(), 10);
    assert!(policy.rules.iter().all(|rule| rule.quorum == 1));
    let timelock = |kind: &str| {
        policy
            .rules
            .iter()
            .find(|rule| format!("{:?}", rule.kind) == kind)
            .unwrap()
            .timelock_ns
    };
    assert_eq!(timelock("AddMember"), 0);
    assert_eq!(timelock("RemoveMember"), 24 * HOUR_NS);
    assert_eq!(timelock("SetPolicy"), 7 * DAY_NS);
    assert_eq!(timelock("Upgrade"), 7 * DAY_NS);
    assert_eq!(timelock("SetContact"), DAY_NS);
    assert_eq!(timelock("RemoveContact"), 0);
    assert_eq!(policy.proposer_recipients, Some(ProposerRecipients::Known));
}

#[test]
fn an_owner_adds_a_member_at_once() {
    let pic = PocketIc::new();
    let (id, owner) = claimed_wallet(&pic);
    let laptop = user(8);

    let proposed = propose(&pic, id, owner, add_member_action(laptop, Role::Approver)).unwrap();
    assert_eq!(proposed.id, 1);
    assert_eq!(proposed.approvals, [owner]);
    assert_eq!(proposed.state, ActionState::Ready);
    assert_eq!(pending(&pic, id, owner), std::slice::from_ref(&proposed));

    let executed = act(&pic, id, owner, "execute", proposed.id).unwrap();
    assert_eq!(executed.state, ActionState::Executed(Outcome::Done));
    let member = whoami(&pic, id, laptop).unwrap();
    assert_eq!(member.role, Role::Approver);
    assert_eq!(member.added_by, Some(owner));
    assert_eq!(members(&pic, id, owner).unwrap().len(), 2);
    assert_eq!(pending(&pic, id, owner), []);
    assert!(matches!(
        act(&pic, id, owner, "execute", proposed.id),
        Err(WalletError::InvalidArgument(reason)) if reason == "action 1 is already executed"
    ));
}

#[test]
fn removing_a_member_waits_for_its_timelock_also_across_an_upgrade() {
    let pic = PocketIc::new();
    let (id, owner) = claimed_wallet(&pic);
    let laptop = user(8);
    run_at_once(&pic, id, owner, add_member_action(laptop, Role::Approver));

    let proposed = propose(&pic, id, owner, Action::RemoveMember(laptop)).unwrap();
    assert_eq!(proposed.state, ActionState::Ready);
    assert_eq!(
        proposed.executable_after_ns,
        proposed.proposed_at_ns + 24 * HOUR_NS
    );
    assert_eq!(
        act(&pic, id, owner, "execute", proposed.id),
        Err(WalletError::TimelockActive {
            executable_after_ns: proposed.executable_after_ns
        })
    );

    upgrade(&pic, id, &WalletArg::Upgrade(None)).unwrap();
    assert_eq!(pending(&pic, id, owner), std::slice::from_ref(&proposed));
    pic.advance_time(Duration::from_nanos(23 * HOUR_NS));
    assert!(matches!(
        act(&pic, id, owner, "execute", proposed.id),
        Err(WalletError::TimelockActive { .. })
    ));

    pic.advance_time(Duration::from_nanos(HOUR_NS));
    let executed = act(&pic, id, laptop, "execute", proposed.id).unwrap();
    assert_eq!(executed.state, ActionState::Executed(Outcome::Done));
    assert_eq!(whoami(&pic, id, laptop), None);
}

/// Raises every quorum to two, which needs a second member who can approve
/// and the SetPolicy timelock of seven days. Returns that member.
fn quorum_of_two(pic: &PocketIc, id: Principal, owner: Principal) -> Principal {
    let approver = user(8);
    run_at_once(pic, id, owner, add_member_action(approver, Role::Approver));
    let mut policy = policy(pic, id, owner);
    for rule in &mut policy.rules {
        rule.quorum = 2;
    }
    let proposed = propose(pic, id, owner, Action::SetPolicy(policy.clone())).unwrap();
    assert_eq!(proposed.state, ActionState::Ready);
    pic.advance_time(Duration::from_nanos(7 * DAY_NS));
    let executed = act(pic, id, owner, "execute", proposed.id).unwrap();
    assert_eq!(executed.state, ActionState::Executed(Outcome::Done));
    assert_eq!(self::policy(pic, id, owner), policy);
    approver
}

#[test]
fn an_action_waits_for_its_quorum_and_then_expires() {
    let pic = PocketIc::new();
    let (id, owner) = claimed_wallet(&pic);
    let approver = quorum_of_two(&pic, id, owner);

    let approved = propose(&pic, id, owner, add_member_action(user(9), Role::Viewer)).unwrap();
    assert_eq!(approved.state, ActionState::Waiting);
    assert_eq!(approved.executable_after_ns, 0);
    assert_eq!(
        act(&pic, id, owner, "execute", approved.id),
        Err(WalletError::QuorumNotMet {
            approvals: 1,
            quorum: 2
        })
    );
    let ready = act(&pic, id, approver, "approve", approved.id).unwrap();
    assert_eq!(ready.state, ActionState::Ready);
    assert_eq!(ready.approvals, [owner, approver]);
    assert!(act(&pic, id, approver, "execute", approved.id).is_ok());

    let left = propose(&pic, id, owner, add_member_action(user(10), Role::Viewer)).unwrap();
    assert_eq!(pending(&pic, id, approver), std::slice::from_ref(&left));
    pic.advance_time(Duration::from_nanos(7 * DAY_NS));
    // Queries read the time of the last round.
    pic.tick();
    assert_eq!(pending(&pic, id, approver), []);
    assert!(matches!(
        act(&pic, id, approver, "approve", left.id),
        Err(WalletError::InvalidArgument(reason)) if reason.ends_with("is already expired")
    ));
    assert_eq!(whoami(&pic, id, user(10)), None);
}

#[test]
fn an_approval_stops_counting_when_its_member_is_removed() {
    let pic = PocketIc::new();
    let (id, owner) = claimed_wallet(&pic);
    let approver = quorum_of_two(&pic, id, owner);
    let second = user(9);
    let added = propose(&pic, id, owner, add_member_action(second, Role::Approver)).unwrap();
    act(&pic, id, approver, "approve", added.id).unwrap();
    act(&pic, id, owner, "execute", added.id).unwrap();

    // The approver backs one action, and the others remove the approver.
    let backed = propose(&pic, id, owner, add_member_action(user(10), Role::Viewer)).unwrap();
    let mut backed = act(&pic, id, approver, "approve", backed.id).unwrap();
    assert_eq!(backed.state, ActionState::Ready);
    let removal = propose(&pic, id, owner, Action::RemoveMember(approver)).unwrap();
    act(&pic, id, second, "approve", removal.id).unwrap();
    pic.advance_time(Duration::from_nanos(24 * HOUR_NS));

    // A join request starts with no approvals, so the approver's is its only
    // one.
    let request = update::<PendingResult>(&pic, id, user(12), "request_join", &"phone").unwrap();
    let request = act(&pic, id, approver, "approve", request.id).unwrap();
    assert_eq!(request.approvals, [approver]);
    assert_eq!(request.state, ActionState::Waiting);

    act(&pic, id, owner, "execute", removal.id).unwrap();

    // A ready action keeps the quorum it reached; a waiting one loses the
    // removed approver's approval.
    let open = pending(&pic, id, owner);
    assert_eq!(open.len(), 2);
    backed.expires_at_ns = open[0].expires_at_ns;
    assert_eq!(open[0], backed);
    assert_eq!(open[1].id, request.id);
    assert_eq!(open[1].approvals, []);
}

#[test]
fn a_join_request_becomes_a_viewer_once_approved() {
    let pic = PocketIc::new();
    let (id, owner) = claimed_wallet(&pic);
    let phone = user(8);

    let request: PendingResult = update(&pic, id, phone, "request_join", &"phone");
    let request = request.unwrap();
    assert_eq!(request.proposed_by, phone);
    assert_eq!(request.approvals, []);
    assert_eq!(request.state, ActionState::Waiting);
    assert_eq!(request.expires_at_ns, request.proposed_at_ns + HOUR_NS);
    assert_eq!(
        request.action,
        Action::AddMember {
            id: phone,
            role: Role::Viewer,
            label: "phone".to_string(),
            passkey: None,
        }
    );
    let again: PendingResult = update(&pic, id, phone, "request_join", &"other");
    assert_eq!(again.unwrap(), request);
    assert_eq!(pending(&pic, id, owner), std::slice::from_ref(&request));

    act(&pic, id, owner, "approve", request.id).unwrap();
    act(&pic, id, owner, "execute", request.id).unwrap();
    let member = whoami(&pic, id, phone).unwrap();
    assert_eq!(member.role, Role::Viewer);
    assert_eq!(member.added_by, Some(owner));
    assert_eq!(member.label, "phone");
}

/// `request_join` with the role it asks for, as an AI agent's MCP server
/// sends it.
fn request_join(
    pic: &PocketIc,
    id: Principal,
    caller: Principal,
    label: &str,
    role: Option<Role>,
) -> PendingResult {
    let reply = pic
        .update_call(
            id,
            caller,
            "request_join",
            encode_args((label, role)).unwrap(),
        )
        .unwrap_or_else(|reject| panic!("request_join answers: {reject}"));
    decode_one(&reply).unwrap()
}

#[test]
fn a_join_request_asks_to_be_a_viewer_or_a_proposer_and_nothing_more() {
    let pic = PocketIc::new();
    let (id, owner) = claimed_wallet(&pic);
    let agent = user(8);

    let request = request_join(&pic, id, agent, "agent", Some(Role::Proposer)).unwrap();
    assert_eq!(request.approvals, []);
    // A join request carries no passkey: it asks for no role that approves.
    assert_eq!(
        request.action,
        Action::AddMember {
            id: agent,
            role: Role::Proposer,
            label: "agent".to_string(),
            passkey: None,
        }
    );
    act(&pic, id, owner, "approve", request.id).unwrap();
    act(&pic, id, owner, "execute", request.id).unwrap();
    assert_eq!(whoami(&pic, id, agent).unwrap().role, Role::Proposer);

    let viewer = request_join(&pic, id, user(9), "phone", Some(Role::Viewer)).unwrap();
    assert_eq!(
        viewer.action,
        Action::AddMember {
            id: user(9),
            role: Role::Viewer,
            label: "phone".to_string(),
            passkey: None,
        }
    );
    for role in [Role::Owner, Role::Approver] {
        assert!(matches!(
            request_join(&pic, id, user(10), "x", Some(role)),
            Err(WalletError::Forbidden(reason)) if reason.contains("a viewer, a proposer or an operator")
        ));
    }
}

#[test]
fn join_requests_are_refused_for_members_and_the_anonymous_principal_and_expire() {
    let pic = PocketIc::new();
    let (id, owner) = claimed_wallet(&pic);
    for caller in [owner, Principal::anonymous()] {
        let refused: PendingResult = update(&pic, id, caller, "request_join", &"x");
        assert!(
            matches!(refused, Err(WalletError::Forbidden(_))),
            "{refused:?}"
        );
    }
    let empty: PendingResult = update(&pic, id, user(8), "request_join", &" ");
    assert!(matches!(empty, Err(WalletError::InvalidArgument(_))));

    let request: PendingResult = update(&pic, id, user(8), "request_join", &"phone");
    let request = request.unwrap();
    pic.advance_time(Duration::from_nanos(HOUR_NS));
    assert!(matches!(
        act(&pic, id, owner, "approve", request.id),
        Err(WalletError::InvalidArgument(reason)) if reason.ends_with("is already expired")
    ));
    // An expired request does not block a new one.
    let renewed: PendingResult = update(&pic, id, user(8), "request_join", &"phone");
    assert_ne!(renewed.unwrap().id, request.id);
}

#[test]
fn at_most_eight_join_requests_are_open_at_once() {
    let pic = PocketIc::new();
    let (id, owner) = claimed_wallet(&pic);
    for seed in 0..8 {
        let request: PendingResult = update(&pic, id, user(100 + seed), "request_join", &"x");
        assert!(request.is_ok());
    }
    let refused: PendingResult = update(&pic, id, user(120), "request_join", &"x");
    assert!(matches!(refused, Err(WalletError::Forbidden(reason)) if reason.contains("at most 8")));
    // Members' proposals are counted apart.
    assert!(propose(&pic, id, owner, add_member_action(user(9), Role::Viewer)).is_ok());
}

#[test]
fn an_owner_rejects_an_action() {
    let pic = PocketIc::new();
    let (id, owner) = claimed_wallet(&pic);
    let laptop = user(8);
    run_at_once(&pic, id, owner, add_member_action(laptop, Role::Owner));

    let removal = propose(&pic, id, laptop, Action::RemoveMember(owner)).unwrap();
    let rejected = act(&pic, id, owner, "reject", removal.id).unwrap();
    assert_eq!(rejected.state, ActionState::Rejected(owner));
    pic.advance_time(Duration::from_nanos(24 * HOUR_NS));
    assert!(matches!(
        act(&pic, id, laptop, "execute", removal.id),
        Err(WalletError::InvalidArgument(reason)) if reason.ends_with("is already rejected")
    ));
    assert!(whoami(&pic, id, owner).is_some());
}

#[test]
fn an_action_that_no_longer_fits_fails() {
    let pic = PocketIc::new();
    let (id, owner) = claimed_wallet(&pic);
    let phone = user(8);
    let request: PendingResult = update(&pic, id, phone, "request_join", &"phone");
    let request = act(&pic, id, owner, "approve", request.unwrap().id).unwrap();
    run_at_once(&pic, id, owner, add_member_action(phone, Role::Approver));

    let failed = act(&pic, id, owner, "execute", request.id).unwrap();
    assert!(
        matches!(&failed.state, ActionState::Failed(reason) if reason.contains("already a member")),
        "{failed:?}"
    );
    assert_eq!(whoami(&pic, id, phone).unwrap().role, Role::Approver);
}

#[test]
fn the_last_owner_stays_and_unsupported_actions_are_refused() {
    let pic = PocketIc::new();
    let (id, owner) = claimed_wallet(&pic);
    assert!(matches!(
        propose(&pic, id, owner, Action::RemoveMember(owner)),
        Err(WalletError::PolicyViolation(reason)) if reason.contains("at least one owner")
    ));
    let transfer = Action::Transfer(TransferRequest {
        from: 0,
        asset: None,
        to: "someone".to_string(),
        amount: 1u8.into(),
        fee: None,
        memo: None,
    });
    assert_eq!(
        propose(&pic, id, owner, transfer),
        Err(WalletError::NotFound("account 0".to_string()))
    );
    assert!(matches!(
        propose(&pic, id, owner, Action::UninstallExtension(user(3))),
        Err(WalletError::InvalidArgument(reason)) if reason.contains("cannot execute UninstallExtension")
    ));
    assert_eq!(pending(&pic, id, owner), []);
}

#[test]
fn each_role_is_refused_what_it_may_not_do() {
    let pic = PocketIc::new();
    let (id, owner) = claimed_wallet(&pic);
    let (approver, viewer, proposer) = (user(8), user(9), user(10));
    run_at_once(&pic, id, owner, add_member_action(approver, Role::Approver));
    run_at_once(&pic, id, owner, add_member_action(viewer, Role::Viewer));
    run_at_once(&pic, id, owner, add_member_action(proposer, Role::Proposer));

    let refusals = [
        (approver, "propose", NOT_A_PROPOSER),
        (approver, "reject", NOT_AN_OWNER),
        (approver, "add_account", NOT_AN_OWNER_OR_OPERATOR),
        (approver, "rename_account", NOT_AN_OWNER_OR_OPERATOR),
        (viewer, "propose", NOT_A_PROPOSER),
        (viewer, "add_account", NOT_AN_OWNER_OR_OPERATOR),
        (viewer, "rename_account", NOT_AN_OWNER_OR_OPERATOR),
        (viewer, "reject", NOT_AN_OWNER),
        (viewer, "approve", NOT_AN_APPROVER),
        (viewer, "execute", NOT_A_RUNNER),
        (proposer, "add_account", NOT_AN_OWNER_OR_OPERATOR),
        (proposer, "rename_account", NOT_AN_OWNER_OR_OPERATOR),
        (proposer, "reject", NOT_AN_OWNER),
        (proposer, "approve", NOT_AN_APPROVER),
        (proposer, "execute", NOT_A_RUNNER),
    ];
    for (caller, method, refusal) in refusals {
        let reject = call_without_arguments(&pic, id, caller, method, false).unwrap_err();
        assert_eq!(reject.reject_code, RejectCode::CanisterReject, "{method}");
        assert_eq!(reject.reject_message, refusal, "{method}");
    }
    // Viewers read.
    assert_eq!(pending(&pic, id, viewer), []);
    assert_eq!(accounts(&pic, id, viewer), accounts(&pic, id, owner));
    assert_eq!(policy(&pic, id, viewer), policy(&pic, id, owner));
    assert_eq!(members(&pic, id, viewer).unwrap().len(), 4);
    // Proposers read too.
    assert_eq!(pending(&pic, id, proposer), []);
    assert_eq!(accounts(&pic, id, proposer), accounts(&pic, id, owner));
}

/// The argument of `add_account` before accounts had kinds: one account per
/// chain, ICP and each ICRC-1 ledger apart.
#[derive(CandidType)]
struct ChainAccountArgs {
    chain: Chain,
    label: String,
}

#[derive(CandidType, Deserialize)]
struct AddedAccount {
    id: u32,
}

/// Adds an account the way a wallet without account kinds did; `None` if
/// the wallet has kinds and refuses the argument.
fn add_chain_account(
    pic: &PocketIc,
    id: Principal,
    owner: Principal,
    chain: Chain,
    label: &str,
) -> Option<u32> {
    let args = ChainAccountArgs {
        chain,
        label: label.to_string(),
    };
    let reply = pic
        .update_call(id, owner, "add_account", encode_one(args).unwrap())
        .ok()?;
    let added: Result<AddedAccount, candid::Reserved> = decode_one(&reply).unwrap();
    Some(added.ok().unwrap().id)
}

/// A wallet that the previous release installed, that its owner claimed and
/// that holds open actions, upgrades to this one, keeps its owner and the
/// actions, and runs this release's code. CI
/// builds the previous release from the pull request's base commit (on
/// `main`, from the commit before) and names it in `PREVIOUS_WALLET_WASM`.
/// A change that leaves the Wasm as it was upgrades a wallet to itself.
///
/// A previous release without account kinds kept ICP and each ICRC-1 token
/// in accounts of their own. Its ICP and token accounts with one index are
/// one Internet Computer account after the upgrade, the oldest one's, and
/// its token ledgers are tracked.
#[test]
#[ignore = "needs PREVIOUS_WALLET_WASM, the previous release's Wasm, which CI builds"]
fn a_wallet_from_the_previous_release_upgrades_to_this_one() {
    let path = std::env::var("PREVIOUS_WALLET_WASM")
        .expect("PREVIOUS_WALLET_WASM names the previous release's Wasm");
    let previous = std::fs::read(&path).unwrap_or_else(|e| panic!("cannot read {path}: {e}"));
    let pic = PocketIc::new();
    let id = empty_canister(&pic);
    let arg = encode_one(WalletArg::Init(init_args(&pic))).unwrap();
    pic.install_canister(id, previous, arg, None);
    let owner = user(7);
    claim(&pic, id, owner, claim_signature(id, owner)).unwrap();
    let open = propose(&pic, id, owner, add_member_action(user(8), Role::Viewer)).unwrap();
    let token = Principal::from_text("mxzaz-hqaaa-aaaar-qaada-cai").unwrap();
    let legacy = add_chain_account(&pic, id, owner, Chain::Icp, "main").map(|main| {
        let in_token = add_chain_account(&pic, id, owner, Chain::Icrc(token), "tokens").unwrap();
        let savings = add_chain_account(&pic, id, owner, Chain::Icp, "savings").unwrap();
        assert_eq!((main, in_token, savings), (1, 2, 3));
        // Sent as this release names it: the previous one reads no asset.
        let transfer = Action::Transfer(TransferRequest {
            from: in_token,
            asset: None,
            to: user(9).to_text(),
            amount: 5u8.into(),
            fee: None,
            memo: None,
        });
        propose(&pic, id, owner, transfer).unwrap()
    });
    // An owner's request, where the previous release takes them (decision 0012).
    let asked = ask(&pic, id, owner, "Send 1 ICP to my friend")
        .ok()
        .map(|reply| reply.unwrap());

    upgrade(&pic, id, &WalletArg::Upgrade(None)).unwrap();
    assert!(status(&pic, id).claimed);
    assert_eq!(whoami(&pic, id, owner).map(|m| m.role), Some(Role::Owner));
    // A wallet from before contacts has none, and gets their rules (decision 0015).
    let rules = policy(&pic, id, owner).rules;
    let rule = |kind: ActionKind| {
        rules
            .iter()
            .find(|r| r.kind == kind)
            .map(|r| (r.quorum, r.timelock_ns))
    };
    assert_eq!(rule(ActionKind::SetContact), Some((1, DAY_NS)));
    assert_eq!(rule(ActionKind::RemoveContact), Some((1, 0)));
    assert_eq!(contacts(&pic, id, owner), []);
    assert_eq!(members(&pic, id, owner).unwrap().len(), 1);
    let ic = |id, label: &str, index| (id, AccountKind::InternetComputer, label.to_string(), index);
    let listed = || -> Vec<_> {
        accounts(&pic, id, owner)
            .into_iter()
            .map(|account| (account.id, account.kind, account.label, account.index))
            .collect()
    };
    match legacy {
        Some(transfer) => {
            assert_eq!(listed(), [ic(1, "main", 0), ic(3, "savings", 1)]);
            // It tracks Ethereum, as a new wallet does.
            assert_eq!(
                assets(&pic, id, owner),
                [Chain::Icp, Chain::Evm(ETHEREUM), Chain::Icrc(token)]
            );
            assert_eq!(status(&pic, id).bitcoin_network, BitcoinNetwork::Mainnet);
            let Action::Transfer(mut request) = transfer.action.clone() else {
                unreachable!()
            };
            (request.from, request.asset) = (1, Some(Chain::Icrc(token)));
            let moved = Pending {
                action: Action::Transfer(request),
                ..transfer
            };
            assert_eq!(pending(&pic, id, owner), [open.clone(), moved]);
            // Indices go on per kind.
            let added = add_account(&pic, id, owner, AccountKind::InternetComputer, "more");
            assert_eq!(added.map(|a| (a.id, a.index)), Ok((4, 2)));
        }
        None => {
            // The account the previous release made as "Main" has a name of its own now (decision 0016).
            assert_eq!(listed()[0], ic(1, "ICP wallet", 0));
            assert_eq!(assets(&pic, id, owner), [Chain::Icp, Chain::Evm(ETHEREUM)]);
            assert_eq!(pending(&pic, id, owner), std::slice::from_ref(&open));
        }
    }
    // A request the previous release wrote reads with no terms, and takes them (decision 0014).
    if let Some(asked) = asked {
        let request = asked.id;
        assert_eq!(asked.terms, None);
        assert_eq!(requests(&pic, id, owner), [asked]);
        let draft = wallet::TermsDraft {
            token: "ICP".to_string(),
            to: user(9).to_text(),
            max_amount: "1".to_string(),
            expires_by: "30 days".to_string(),
        };
        let terms = propose_terms(&pic, id, owner, request, &draft).unwrap();
        assert_eq!(terms.unwrap().terms.map(|terms| terms.version), Some(1));
    }
    let executed = act(&pic, id, owner, "execute", open.id).unwrap();
    assert_eq!(executed.state, ActionState::Executed(Outcome::Done));
    assert_eq!(members(&pic, id, owner).unwrap().len(), 2);
}

/// An agent's transfer proposed for an owner's request under the previous
/// release (the mainnet wallet held such transfers before decision 0019). A
/// release from before that decision kept nothing of the guard with it, so
/// after the upgrade the wallet's page shows it as not checked, never as
/// checked, with the owner's words, and an approval there is recorded as one
/// over the guard.
#[test]
#[ignore = "needs PREVIOUS_WALLET_WASM, the previous release's Wasm, which CI builds"]
fn an_agents_transfer_from_the_previous_release_is_shown_as_not_checked() {
    let path = std::env::var("PREVIOUS_WALLET_WASM")
        .expect("PREVIOUS_WALLET_WASM names the previous release's Wasm");
    let previous = std::fs::read(&path).unwrap_or_else(|e| panic!("cannot read {path}: {e}"));
    let pic = PocketIc::new();
    let id = empty_canister(&pic);
    let arg = encode_one(WalletArg::Init(init_args(&pic))).unwrap();
    pic.install_canister(id, previous, arg, None);
    let owner = user(7);
    claim(&pic, id, owner, claim_signature(id, owner)).unwrap();
    let agent = user(30);
    run_at_once(&pic, id, owner, add_member_action(agent, Role::Proposer));
    let request = ask(&pic, id, owner, "send 1 ICP").unwrap().unwrap();
    // To the wallet's own account, which a proposer may pay.
    let transfer = Action::Transfer(TransferRequest {
        from: 1,
        asset: None,
        to: id.to_text(),
        amount: E8S.into(),
        fee: None,
        memo: None,
    });
    let proposed = propose_for(&pic, id, agent, request.id, transfer).unwrap();

    upgrade(&pic, id, &WalletArg::Upgrade(None)).unwrap();
    let waiting: Result<wallet::Waiting, WalletError> = query(&pic, id, owner, "waiting");
    let shown = waiting
        .unwrap()
        .approvals
        .into_iter()
        .find(|approval| approval.id == proposed.id)
        .expect("the transfer is still open");
    assert_eq!(shown.request.as_deref(), Some("You asked: “send 1 ICP”"));
    assert_eq!(shown.guard[0], "Guard: not checked.");
    assert_eq!(shown.guard.len(), 2);
    assert!(shown.flagged && shown.can_approve);
    let hash = wallet::shown_hash(
        &shown.words,
        &shown.details,
        shown.request.as_deref(),
        &shown.guard,
    );
    let log = audit(&pic, id, owner).len();
    let reply = pic
        .update_call(
            id,
            owner,
            "approve_shown",
            encode_args((proposed.id, ByteBuf::from(hash.to_vec()))).unwrap(),
        )
        .unwrap();
    let approved: PendingResult = decode_one(&reply).unwrap();
    assert_eq!(approved.unwrap().state, ActionState::Ready);
    assert_eq!(
        audit_since(&pic, id, owner, log),
        [
            (Some(owner), AuditEvent::Approved(proposed.id)),
            (Some(owner), AuditEvent::ApprovedFlagged(proposed.id)),
        ]
    );
}

// ---- Step 6: the audit log ------------------------------------------------------

fn audit_page(
    pic: &PocketIc,
    id: Principal,
    caller: Principal,
    before_seq: Option<u64>,
    limit: u16,
) -> Vec<AuditEntry> {
    let request = AuditRequest { before_seq, limit };
    let reply = pic
        .query_call(id, caller, "audit_log", encode_one(request).unwrap())
        .expect("audit_log answers");
    decode_one::<Result<Vec<AuditEntry>, WalletError>>(&reply)
        .unwrap()
        .unwrap()
}

/// The whole log, oldest first, as who did what.
fn audit(pic: &PocketIc, id: Principal, reader: Principal) -> Vec<(Option<Principal>, AuditEvent)> {
    let mut entries = audit_page(pic, id, reader, None, 100);
    entries.reverse();
    for (seq, entry) in entries.iter().enumerate() {
        assert_eq!(entry.seq, seq as u64);
    }
    entries
        .into_iter()
        .map(|entry| (entry.by, entry.event))
        .collect()
}

/// The entries after the first `from`.
fn audit_since(
    pic: &PocketIc,
    id: Principal,
    reader: Principal,
    from: usize,
) -> Vec<(Option<Principal>, AuditEvent)> {
    audit(pic, id, reader).split_off(from)
}

#[test]
fn the_claim_is_the_first_entry() {
    let pic = PocketIc::new();
    let (id, owner) = claimed_wallet(&pic);
    let entries = audit_page(&pic, id, owner, None, 10);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].seq, 0);
    assert_eq!(entries[0].by, Some(owner));
    assert_eq!(entries[0].event, AuditEvent::Claimed);
    assert!(entries[0].at_ns > 0);
}

/// Every supported kind of action, proposed and executed under the default
/// policy, logs exactly its proposal and its execution.
#[test]
fn each_action_kind_logs_its_proposal_and_execution_once() {
    let pic = PocketIc::new();
    let (id, owner) = claimed_wallet(&pic);
    let laptop = user(8);
    let mut policy = policy(&pic, id, owner);
    policy.rules[0].timelock_ns = HOUR_NS;
    let actions = [
        add_member_action(laptop, Role::Viewer),
        Action::ChangeRole {
            id: laptop,
            role: Role::Approver,
        },
        Action::RemoveMember(laptop),
        Action::SetPolicy(policy),
    ];
    for action in actions {
        let before = audit(&pic, id, owner).len();
        let proposed = propose(&pic, id, owner, action).unwrap();
        // Executing too early is refused and logs nothing.
        if proposed.executable_after_ns > proposed.proposed_at_ns {
            assert!(act(&pic, id, owner, "execute", proposed.id).is_err());
            pic.advance_time(Duration::from_nanos(
                proposed.executable_after_ns - proposed.proposed_at_ns,
            ));
        }
        act(&pic, id, owner, "execute", proposed.id).unwrap();
        assert_eq!(
            audit_since(&pic, id, owner, before),
            [
                (Some(owner), AuditEvent::Proposed(proposed.id)),
                (Some(owner), AuditEvent::Executed(proposed.id)),
            ]
        );
    }
}

#[test]
fn approvals_rejections_and_failures_log_once_and_refusals_never() {
    let pic = PocketIc::new();
    let (id, owner) = claimed_wallet(&pic);
    let approver = quorum_of_two(&pic, id, owner);
    let before = audit(&pic, id, owner).len();

    let approved = propose(&pic, id, owner, add_member_action(user(9), Role::Viewer)).unwrap();
    act(&pic, id, approver, "approve", approved.id).unwrap();
    // A second approval by the same member changes nothing.
    act(&pic, id, approver, "approve", approved.id).unwrap();
    act(&pic, id, owner, "approve", approved.id).unwrap();
    act(&pic, id, approver, "execute", approved.id).unwrap();
    assert!(act(&pic, id, approver, "execute", approved.id).is_err());

    let rejected = propose(&pic, id, owner, add_member_action(user(10), Role::Viewer)).unwrap();
    act(&pic, id, owner, "reject", rejected.id).unwrap();
    assert!(act(&pic, id, owner, "reject", rejected.id).is_err());
    assert!(act(&pic, id, approver, "approve", rejected.id).is_err());
    assert!(propose(&pic, id, owner, Action::RemoveMember(owner)).is_err());

    assert_eq!(
        audit_since(&pic, id, owner, before),
        [
            (Some(owner), AuditEvent::Proposed(approved.id)),
            (Some(approver), AuditEvent::Approved(approved.id)),
            (Some(approver), AuditEvent::Executed(approved.id)),
            (Some(owner), AuditEvent::Proposed(rejected.id)),
            (Some(owner), AuditEvent::Rejected(rejected.id)),
        ]
    );
}

#[test]
fn a_join_request_logs_who_asked_and_an_expiry_logs_nothing() {
    let pic = PocketIc::new();
    let (id, owner) = claimed_wallet(&pic);
    let (phone, late) = (user(8), user(9));
    let before = audit(&pic, id, owner).len();

    let request = update::<PendingResult>(&pic, id, phone, "request_join", &"phone").unwrap();
    // Asking again returns the same request and logs nothing.
    update::<PendingResult>(&pic, id, phone, "request_join", &"phone").unwrap();
    act(&pic, id, owner, "approve", request.id).unwrap();
    run_at_once(&pic, id, owner, add_member_action(phone, Role::Approver));
    let failed = act(&pic, id, owner, "execute", request.id).unwrap();
    assert!(matches!(failed.state, ActionState::Failed(_)));

    let expiring = update::<PendingResult>(&pic, id, late, "request_join", &"late").unwrap();
    pic.advance_time(Duration::from_nanos(HOUR_NS));
    assert!(act(&pic, id, owner, "approve", expiring.id).is_err());

    let added = request.id + 1;
    assert_eq!(
        audit_since(&pic, id, owner, before),
        [
            (Some(phone), AuditEvent::JoinRequested(phone)),
            (Some(owner), AuditEvent::Approved(request.id)),
            (Some(owner), AuditEvent::Proposed(added)),
            (Some(owner), AuditEvent::Executed(added)),
            // The execution that failed is logged like any other.
            (Some(owner), AuditEvent::Executed(request.id)),
            (Some(late), AuditEvent::JoinRequested(late)),
        ]
    );
}

#[test]
fn the_audit_log_pages_and_survives_an_upgrade() {
    let pic = PocketIc::new();
    let (id, owner) = claimed_wallet(&pic);
    for seed in 0..5 {
        update::<PendingResult>(&pic, id, user(100 + seed), "request_join", &"x").unwrap();
    }
    let all = audit_page(&pic, id, owner, None, 100);
    assert_eq!(all.len(), 6);
    upgrade(&pic, id, &WalletArg::Upgrade(None)).unwrap();
    assert_eq!(audit_page(&pic, id, owner, None, 100), all);

    let seqs = |page: Vec<AuditEntry>| -> Vec<u64> { page.iter().map(|e| e.seq).collect() };
    assert_eq!(seqs(audit_page(&pic, id, owner, None, 2)), [5, 4]);
    assert_eq!(seqs(audit_page(&pic, id, owner, Some(4), 3)), [3, 2, 1]);
    assert_eq!(seqs(audit_page(&pic, id, owner, Some(1), 3)), [0]);
    assert!(audit_page(&pic, id, owner, Some(0), 3).is_empty());
}

#[test]
fn an_audit_page_holds_at_most_a_hundred_entries() {
    let pic = PocketIc::new();
    let (id, owner) = claimed_wallet(&pic);
    // The claim and 50 proposals with their executions: 101 entries.
    for seed in 0..50 {
        run_at_once(
            &pic,
            id,
            owner,
            add_member_action(user(100 + seed), Role::Viewer),
        );
    }
    let page = audit_page(&pic, id, owner, None, u16::MAX);
    assert_eq!(page.len(), 100);
    assert_eq!((page[0].seq, page[99].seq), (100, 1));
    assert_eq!(
        audit_page(&pic, id, owner, Some(1), u16::MAX)[0].event,
        AuditEvent::Claimed
    );
}

// ---- Step 7: certified pages -------------------------------------------------

// The wallet's own page (decision 0018); the full UI is on its frontend.
const APPROVE_HTML: &[u8] = include_bytes!("../../../canisters/wallet/pages/approve.html");
const APPROVE_JS: &[u8] = include_bytes!("../../../canisters/wallet/pages/approve.js");
const APPROVE_CSS: &[u8] = include_bytes!("../../../canisters/wallet/pages/approve.css");
const IC_JS: &[u8] = include_bytes!("../../../canisters/wallet/pages/ic.js");
const NOT_FOUND_HTML: &[u8] = include_bytes!("../../../canisters/wallet/pages/404.html");

/// The Content-Security-Policy from decision 0001, spelled out here so that
/// any change to it fails this test.
const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; \
    img-src 'self' data:; font-src 'self'; \
    connect-src 'self' https://icp-api.io https://icp0.io; frame-src 'none'; \
    frame-ancestors 'none'; object-src 'none'; base-uri 'none'; \
    form-action 'none'; require-trusted-types-for 'script'; \
    trusted-types 'none'; upgrade-insecure-requests";

/// The headers every page, the script and the styles carry, certified.
const PAGE_HEADERS: &[(&str, &str)] = &[
    ("content-security-policy", CSP),
    ("x-content-type-options", "nosniff"),
    ("x-frame-options", "DENY"),
    ("referrer-policy", "no-referrer"),
    (
        "strict-transport-security",
        "max-age=31536000; includeSubDomains",
    ),
    ("cache-control", "no-cache"),
];

/// What a gateway allows between the certificate's time and its own clock.
const MAX_CERT_TIME_OFFSET_NS: u128 = 5 * 60 * 1_000_000_000;

/// A wallet on an application subnet of an IC with an NNS subnet, so its
/// certificates carry a delegation from the root key, as on mainnet.
fn wallet_with_root_key() -> (PocketIc, Principal) {
    let pic = PocketIcBuilder::new()
        .with_nns_subnet()
        .with_application_subnet()
        .build();
    let subnet = pic.topology().get_app_subnets()[0];
    let id = pic.create_canister_on_subnet(None, None, subnet);
    pic.add_cycles(id, 2_000_000_000_000);
    try_install(&pic, id, &WalletArg::Init(init_args(&pic))).unwrap();
    (pic, id)
}

/// What a gateway sends for `url`, and what the wallet answers, as the types
/// the verifier takes.
fn http_get(
    pic: &PocketIc,
    id: Principal,
    url: &str,
) -> (
    HttpRequest<'static>,
    ic_http_certification::HttpResponse<'static>,
) {
    let request = HttpRequest::get(url)
        .with_headers(vec![("accept".to_string(), "text/html".to_string())])
        .with_certificate_version(2)
        .build();
    let reply = pic
        .query_call(
            id,
            Principal::anonymous(),
            "http_request",
            encode_one(&request).unwrap(),
        )
        .expect("http_request answers");
    let response: wallet::HttpResponse = decode_one(&reply).unwrap();
    let response = ic_http_certification::HttpResponse::builder()
        .with_status_code(StatusCode::from_u16(response.status_code).unwrap())
        .with_headers(response.headers)
        .with_body(response.body.into_vec())
        .build();
    (request, response)
}

/// Verifies a response the way an HTTP gateway does, against the IC's root
/// key and current time, and returns the part that was certified.
fn verify(
    pic: &PocketIc,
    id: Principal,
    request: HttpRequest<'static>,
    response: ic_http_certification::HttpResponse<'static>,
) -> Result<VerifiedResponse, String> {
    let root_key = pic
        .root_key()
        .expect("an IC with an NNS subnet has a root key");
    let now = u128::from(pic.get_time().as_nanos_since_unix_epoch());
    let info = verify_request_response_pair(
        request,
        response,
        id.as_slice(),
        now,
        MAX_CERT_TIME_OFFSET_NS,
        &root_key,
        2,
    )
    .map_err(|error| error.to_string())?;
    assert_eq!(info.verification_version, 2);
    Ok(info
        .response
        .expect("verification v2 returns the certified response"))
}

fn certified_header<'a>(response: &'a VerifiedResponse, name: &str) -> Option<&'a str> {
    response
        .headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

/// Requests each path and checks that the answer verifies and that its
/// certified status, body and headers are the expected page's.
fn check_every_page(pic: &PocketIc, id: Principal) {
    const HTML: &str = "text/html; charset=utf-8";
    let pages: &[(&str, u16, &[u8], &str)] = &[
        ("/", 200, APPROVE_HTML, HTML),
        ("/?from=link", 200, APPROVE_HTML, HTML),
        ("/approvals", 200, APPROVE_HTML, HTML),
        ("/claim", 200, APPROVE_HTML, HTML),
        ("/approve.html", 200, APPROVE_HTML, HTML),
        (
            "/approve.js",
            200,
            APPROVE_JS,
            "text/javascript; charset=utf-8",
        ),
        ("/approve.css", 200, APPROVE_CSS, "text/css; charset=utf-8"),
        ("/ic.js", 200, IC_JS, "text/javascript; charset=utf-8"),
        ("/404.html", 200, NOT_FOUND_HTML, HTML),
        ("/claims", 404, NOT_FOUND_HTML, HTML),
        // The pages that moved to the frontend canister.
        ("/send", 404, NOT_FOUND_HTML, HTML),
        ("/settings", 404, NOT_FOUND_HTML, HTML),
        ("/app.js", 404, NOT_FOUND_HTML, HTML),
        // Nothing lends the wallet's passkeys or principals to another origin.
        ("/.well-known/webauthn", 404, NOT_FOUND_HTML, HTML),
        (
            "/.well-known/ii-alternative-origins",
            404,
            NOT_FOUND_HTML,
            HTML,
        ),
        (
            "/.well-known/apple-app-site-association",
            404,
            NOT_FOUND_HTML,
            HTML,
        ),
        ("/.well-known/assetlinks.json", 404, NOT_FOUND_HTML, HTML),
        ("/.well-known/ic-domains", 404, NOT_FOUND_HTML, HTML),
        ("/apple-app-site-association", 404, NOT_FOUND_HTML, HTML),
    ];
    for &(url, status, body, content_type) in pages {
        let (request, response) = http_get(pic, id, url);
        assert_eq!(response.status_code().as_u16(), status, "{url}");
        assert_eq!(response.body(), body, "{url}");
        let certified = verify(pic, id, request, response).unwrap_or_else(|e| panic!("{url}: {e}"));
        assert_eq!(certified.status_code, Some(status), "{url}");
        assert_eq!(certified.body, body, "{url}");
        assert_eq!(
            certified_header(&certified, "content-type"),
            Some(content_type),
            "{url}"
        );
        for &(name, value) in PAGE_HEADERS {
            assert_eq!(
                certified_header(&certified, name),
                Some(value),
                "{url}: {name}"
            );
        }
    }
}

#[test]
fn every_page_verifies_before_and_after_the_claim_and_an_upgrade() {
    let (pic, id) = wallet_with_root_key();
    check_every_page(&pic, id);

    let owner = user(7);
    claim(&pic, id, owner, claim_signature(id, owner)).unwrap();
    check_every_page(&pic, id);

    upgrade(&pic, id, &WalletArg::Upgrade(None)).unwrap();
    check_every_page(&pic, id);
}

/// The verifier these tests use refuses what a gateway must refuse, so the
/// checks above mean something.
#[test]
fn a_changed_page_or_header_fails_verification() {
    let (pic, id) = wallet_with_root_key();
    let (request, response) = http_get(&pic, id, "/");
    verify(&pic, id, request.clone(), response.clone()).unwrap();

    let mut body = response.body().to_vec();
    body.extend_from_slice(b"<script src=/evil.js></script>");
    let changed_body = ic_http_certification::HttpResponse::builder()
        .with_status_code(response.status_code())
        .with_headers(response.headers().to_vec())
        .with_body(body)
        .build();
    assert!(verify(&pic, id, request.clone(), changed_body).is_err());

    let weaker: Vec<_> = response
        .headers()
        .iter()
        .map(|(name, value)| match name.as_str() {
            "content-security-policy" => (name.clone(), "script-src *".to_string()),
            _ => (name.clone(), value.clone()),
        })
        .collect();
    let weaker_csp = ic_http_certification::HttpResponse::builder()
        .with_status_code(response.status_code())
        .with_headers(weaker)
        .with_body(response.body().to_vec())
        .build();
    assert!(verify(&pic, id, request.clone(), weaker_csp).is_err());

    // The 404 page, certified for another path, is not the start page.
    let (_, not_found) = http_get(&pic, id, "/claims");
    assert!(verify(&pic, id, request.clone(), not_found).is_err());

    // Nor is the start page another canister's.
    let other = empty_canister(&pic);
    assert!(verify(&pic, other, request, response).is_err());

    // A URL that cannot be read gets an answer without a certificate.
    let (request, response) = http_get(&pic, id, "/%FF");
    assert_eq!(response.status_code().as_u16(), 400);
    assert!(verify(&pic, id, request, response).is_err());
}

#[test]
fn http_request_answers_only_as_a_query() {
    let (pic, id) = wallet_with_root_key();
    let request = HttpRequest::get("/").build();
    let reject = pic
        .update_call(
            id,
            Principal::anonymous(),
            "http_request",
            encode_one(&request).unwrap(),
        )
        .unwrap_err();
    assert!(
        reject
            .reject_message
            .contains("http_request answers only as a query"),
        "{reject:?}"
    );
}

// ---- Step 8: ICP and ICRC accounts ------------------------------------------

/// The ICP ledger's mainnet id, where the tests install an ICRC-1 ledger.
fn icp_ledger() -> Principal {
    Principal::from_text("ryjl3-tyaaa-aaaaa-aaaba-cai").unwrap()
}

const ICP_FEE: u64 = 10_000;
const TOKEN_FEE: u64 = 10;
const E8S: u64 = 100_000_000;

/// The ICRC-1 ledger Wasm named by `ICRC1_LEDGER_WASM`, as CI downloads it.
fn ledger_wasm() -> Vec<u8> {
    let path = std::env::var("ICRC1_LEDGER_WASM").expect(
        "ICRC1_LEDGER_WASM names ic-icrc1-ledger.wasm.gz from the dfinity/ic release \
         ledger-suite-icrc-2025-09-01 (sha256 \
         24e6b0b09ba44b1123453877994bb59ce75555c2e33f19f58163a3e0c6e62bd1)",
    );
    std::fs::read(&path).unwrap_or_else(|e| panic!("cannot read {path}: {e}"))
}

#[derive(CandidType)]
enum LedgerArg {
    Init(LedgerInit),
}

#[derive(CandidType)]
#[allow(dead_code)]
enum MetadataValue {
    Nat(candid::Nat),
    Int(candid::Int),
    Text(String),
    Blob(ByteBuf),
}

#[derive(CandidType)]
struct FeatureFlags {
    icrc2: bool,
}

#[derive(CandidType)]
struct ArchiveOptions {
    num_blocks_to_archive: u64,
    max_transactions_per_response: Option<u64>,
    trigger_threshold: u64,
    max_message_size_bytes: Option<u64>,
    cycles_for_archive_creation: Option<u64>,
    node_max_memory_size_bytes: Option<u64>,
    controller_id: Principal,
    more_controller_ids: Option<Vec<Principal>>,
}

#[derive(CandidType)]
struct LedgerInit {
    minting_account: LedgerAccount,
    fee_collector_account: Option<LedgerAccount>,
    transfer_fee: candid::Nat,
    decimals: Option<u8>,
    max_memo_length: Option<u16>,
    token_symbol: String,
    token_name: String,
    metadata: Vec<(String, MetadataValue)>,
    initial_balances: Vec<(LedgerAccount, candid::Nat)>,
    feature_flags: Option<FeatureFlags>,
    archive_options: ArchiveOptions,
    index_principal: Option<Principal>,
}

/// Subaccount `index` of the wallet, written out here as the mapping the
/// wallet must use: none for 0, else `index` as 32 big-endian bytes.
fn wallet_account(wallet: Principal, index: u32) -> LedgerAccount {
    let subaccount = (index != 0).then(|| {
        let mut bytes = [0; 32];
        bytes[28..].copy_from_slice(&index.to_be_bytes());
        bytes
    });
    LedgerAccount {
        owner: wallet,
        subaccount,
    }
}

fn install_ledger(
    pic: &PocketIc,
    id: Principal,
    symbol: &str,
    fee: u64,
    balances: Vec<(LedgerAccount, u64)>,
) {
    pic.add_cycles(id, 2_000_000_000_000);
    let init = LedgerInit {
        minting_account: LedgerAccount::from(user(100)),
        fee_collector_account: None,
        transfer_fee: fee.into(),
        decimals: Some(8),
        max_memo_length: Some(32),
        token_symbol: symbol.to_string(),
        token_name: symbol.to_string(),
        metadata: vec![],
        initial_balances: balances
            .into_iter()
            .map(|(account, amount)| (account, amount.into()))
            .collect(),
        feature_flags: Some(FeatureFlags { icrc2: false }),
        archive_options: ArchiveOptions {
            num_blocks_to_archive: 1_000,
            max_transactions_per_response: None,
            trigger_threshold: 2_000,
            max_message_size_bytes: None,
            cycles_for_archive_creation: None,
            node_max_memory_size_bytes: None,
            controller_id: user(100),
            more_controller_ids: None,
        },
        index_principal: None,
    };
    pic.install_canister(
        id,
        ledger_wasm(),
        encode_one(LedgerArg::Init(init)).unwrap(),
        None,
    );
}

/// A claimed wallet on an application subnet, the ICP ledger at its mainnet
/// id on the NNS subnet, and an ICRC token ledger on the wallet's subnet. The
/// wallet's ICP account 0 holds 5 ICP and its token account 0 holds 1,000.
struct Ledgers {
    pic: PocketIc,
    wallet: Principal,
    owner: Principal,
    token: Principal,
}

fn wallet_with_ledgers() -> Ledgers {
    let pic = PocketIcBuilder::new()
        .with_nns_subnet()
        .with_application_subnet()
        .build();
    let subnet = pic.topology().get_app_subnets()[0];
    let wallet = pic.create_canister_on_subnet(None, None, subnet);
    pic.add_cycles(wallet, 2_000_000_000_000);
    try_install(&pic, wallet, &WalletArg::Init(init_args(&pic))).unwrap();
    let owner = user(7);
    claim(&pic, wallet, owner, claim_signature(wallet, owner)).unwrap();

    pic.create_canister_with_id(None, None, icp_ledger())
        .unwrap();
    install_ledger(
        &pic,
        icp_ledger(),
        "ICP",
        ICP_FEE,
        vec![(wallet_account(wallet, 0), 5 * E8S)],
    );
    let token = pic.create_canister_on_subnet(None, None, subnet);
    install_ledger(
        &pic,
        token,
        "TKN",
        TOKEN_FEE,
        vec![(wallet_account(wallet, 0), 1_000)],
    );
    Ledgers {
        pic,
        wallet,
        owner,
        token,
    }
}

fn add_account(
    pic: &PocketIc,
    id: Principal,
    caller: Principal,
    kind: AccountKind,
    label: &str,
) -> Result<Account, WalletError> {
    let args = AddAccountArgs {
        kind,
        label: label.to_string(),
    };
    update(pic, id, caller, "add_account", &args)
}

fn rename_account(
    pic: &PocketIc,
    id: Principal,
    caller: Principal,
    account: u32,
    label: &str,
) -> Result<Account, WalletError> {
    let args = RenameAccountArgs {
        account,
        label: label.to_string(),
    };
    update(pic, id, caller, "rename_account", &args)
}

fn track(
    pic: &PocketIc,
    id: Principal,
    caller: Principal,
    method: &str,
    asset: Chain,
) -> Result<Vec<Chain>, WalletError> {
    update(pic, id, caller, method, &asset)
}

fn assets(pic: &PocketIc, id: Principal, caller: Principal) -> Vec<Chain> {
    query::<Result<Vec<Chain>, WalletError>>(pic, id, caller, "assets").unwrap()
}

fn accounts(pic: &PocketIc, id: Principal, caller: Principal) -> Vec<Account> {
    query::<Result<Vec<Account>, WalletError>>(pic, id, caller, "accounts").unwrap()
}

fn balance(
    pic: &PocketIc,
    id: Principal,
    caller: Principal,
    account: u32,
) -> Result<u64, WalletError> {
    balance_of(pic, id, caller, account, None).map(|balance| {
        assert_eq!(balance.account, account);
        u64::try_from(balance.amount.0).unwrap()
    })
}

/// The balance of `asset`, or of the account's default asset.
fn balance_of(
    pic: &PocketIc,
    id: Principal,
    caller: Principal,
    account: u32,
    asset: Option<Chain>,
) -> Result<Balance, WalletError> {
    let reply = pic
        .update_call(
            id,
            caller,
            "balance",
            encode_args((account, asset)).unwrap(),
        )
        .unwrap_or_else(|reject| panic!("balance answers: {reject}"));
    decode_one(&reply).unwrap()
}

/// The balance of `account`, asked of the ledger directly.
fn ledger_balance(pic: &PocketIc, ledger: Principal, account: LedgerAccount) -> u64 {
    let reply = pic
        .query_call(
            ledger,
            Principal::anonymous(),
            "icrc1_balance_of",
            encode_one(account).unwrap(),
        )
        .expect("icrc1_balance_of answers");
    u64::try_from(decode_one::<candid::Nat>(&reply).unwrap().0).unwrap()
}

fn transfer_action(from: u32, to: LedgerAccount, amount: u64) -> Action {
    Action::Transfer(TransferRequest {
        from,
        asset: None,
        to: to.to_string(),
        amount: amount.into(),
        fee: None,
        memo: None,
    })
}

fn token_transfer(from: u32, token: Principal, to: LedgerAccount, amount: u64) -> Action {
    Action::Transfer(TransferRequest {
        from,
        asset: Some(Chain::Icrc(token)),
        to: to.to_string(),
        amount: amount.into(),
        fee: None,
        memo: None,
    })
}

/// Executes a ready transfer and returns its ledger block.
fn send(pic: &PocketIc, id: Principal, caller: Principal, action: ActionId) -> u64 {
    let executed = act(pic, id, caller, "execute", action).unwrap();
    let ActionState::Executed(Outcome::Sent(receipt)) = executed.state else {
        panic!("not sent: {executed:?}");
    };
    receipt.tx_id.parse().unwrap()
}

/// Whether `id` reads as an ICP account identifier: 32 bytes in hex. The
/// wallet's unit tests check its value against the ICP ledger's.
fn is_account_id(id: &Option<String>) -> bool {
    id.as_ref().is_some_and(|id| {
        id.len() == 64
            && id
                .chars()
                .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
    })
}

#[test]
fn a_wallet_starts_with_an_internet_computer_account_and_counts_indices_per_kind() {
    let pic = PocketIc::new();
    let (id, owner) = claimed_wallet(&pic);
    let viewer = user(9);
    run_at_once(&pic, id, owner, add_member_action(viewer, Role::Viewer));

    // The wallet made its Internet Computer account at install. Its Bitcoin
    // and EVM accounts wait for a threshold key, which this IC has none of.
    let listed = accounts(&pic, id, viewer);
    assert!(is_account_id(&listed[0].icp_account_id), "{listed:?}");
    let main = Account {
        id: 1,
        kind: AccountKind::InternetComputer,
        label: "ICP wallet".to_string(),
        index: 0,
        holder: AccountHolder::Wallet,
        address: id.to_text(),
        icp_account_id: listed[0].icp_account_id.clone(),
    };
    assert_eq!(listed, std::slice::from_ref(&main));
    let savings = add_account(&pic, id, owner, AccountKind::InternetComputer, "savings").unwrap();
    assert_eq!((savings.id, savings.index), (2, 1));
    assert_eq!(savings.address, wallet_account(id, 1).to_string());
    assert!(is_account_id(&savings.icp_account_id));
    assert_ne!(savings.icp_account_id, main.icp_account_id);

    assert!(matches!(
        add_account(&pic, id, owner, AccountKind::InternetComputer, ""),
        Err(WalletError::InvalidArgument(_))
    ));
    // A Bitcoin or EVM account asks for a key this IC does not have.
    for kind in [
        AccountKind::Bitcoin(BitcoinNetwork::Regtest),
        AccountKind::Evm,
    ] {
        assert!(
            matches!(
                add_account(&pic, id, owner, kind, "keyed"),
                Err(WalletError::ChainError(_))
            ),
            "{kind:?}"
        );
    }
    let reject = pic
        .update_call(
            id,
            viewer,
            "add_account",
            encode_one(AddAccountArgs {
                kind: AccountKind::InternetComputer,
                label: "mine".to_string(),
            })
            .unwrap(),
        )
        .unwrap_err();
    assert_eq!(reject.reject_message, NOT_AN_OWNER_OR_OPERATOR);

    let all = vec![main, savings];
    assert_eq!(accounts(&pic, id, viewer), all);
    upgrade(&pic, id, &WalletArg::Upgrade(None)).unwrap();
    assert_eq!(accounts(&pic, id, owner), all);
    // The log names the accounts owners added, not the default ones.
    let added: Vec<_> = audit(&pic, id, owner)
        .into_iter()
        .filter(|(_, event)| matches!(event, AuditEvent::AccountAdded(_)))
        .collect();
    assert_eq!(added, [(Some(owner), AuditEvent::AccountAdded(2))]);
    assert_eq!(status(&pic, id).bitcoin_network, BitcoinNetwork::Mainnet);
    // With no Bitcoin account yet, an upgrade may set another network.
    let testnet = WalletArg::Upgrade(Some(UpgradeArgs {
        bitcoin_network: Some(BitcoinNetwork::Testnet),
        frontend: None,
        owner_claim: None,
    }));
    upgrade(&pic, id, &testnet).unwrap();
    assert_eq!(status(&pic, id).bitcoin_network, BitcoinNetwork::Testnet);
    // Its keys are then the test key's, which holds Sepolia alone.
    assert_eq!(assets(&pic, id, owner), [Chain::Icp, Chain::Evm(SEPOLIA)]);
    assert!(matches!(
        track(&pic, id, owner, "track_asset", Chain::Evm(BASE)),
        Err(WalletError::InvalidArgument(reason)) if reason.contains("does not hold")
    ));
}

#[test]
fn balance_asks_the_ledger_for_the_accounts_subaccount() {
    let Ledgers {
        pic,
        wallet,
        owner,
        token,
    } = wallet_with_ledgers();
    let viewer = user(9);
    run_at_once(&pic, wallet, owner, add_member_action(viewer, Role::Viewer));
    add_account(
        &pic,
        wallet,
        owner,
        AccountKind::InternetComputer,
        "savings",
    )
    .unwrap();
    let tkn = Chain::Icrc(token);

    assert_eq!(balance(&pic, wallet, viewer, 1), Ok(5 * E8S));
    assert_eq!(balance(&pic, wallet, viewer, 2), Ok(0));
    let icp = balance_of(&pic, wallet, viewer, 1, Some(Chain::Icp)).unwrap();
    assert_eq!((icp.account, icp.asset), (1, Chain::Icp));
    // Only a tracked ledger is asked.
    assert!(matches!(
        balance_of(&pic, wallet, owner, 1, Some(tkn.clone())),
        Err(WalletError::InvalidArgument(reason)) if reason.contains("does not track")
    ));
    assert_eq!(
        track(&pic, wallet, owner, "track_asset", tkn.clone()),
        Ok(vec![Chain::Icp, Chain::Evm(ETHEREUM), tkn.clone()])
    );
    let held = balance_of(&pic, wallet, viewer, 1, Some(tkn.clone())).unwrap();
    assert_eq!(
        (held.account, held.asset, held.amount),
        (1, tkn.clone(), 1_000u32.into())
    );
    assert!(matches!(
        balance_of(&pic, wallet, owner, 1, Some(REGTEST)),
        Err(WalletError::InvalidArgument(reason)) if reason.contains("does not hold")
    ));
    assert_eq!(
        balance(&pic, wallet, owner, 4),
        Err(WalletError::NotFound("account 4".to_string()))
    );

    pic.stop_canister(token, None).unwrap();
    assert!(matches!(
        balance_of(&pic, wallet, owner, 1, Some(tkn.clone())),
        Err(WalletError::ChainError(reason)) if reason.contains("icrc1_balance_of")
    ));
    pic.start_canister(token, None).unwrap();
    assert_eq!(
        balance_of(&pic, wallet, owner, 1, Some(tkn.clone())).map(|b| b.amount),
        Ok(1_000u32.into())
    );
}

#[test]
fn owners_track_icrc_ledgers_that_answer_as_one() {
    let Ledgers {
        pic,
        wallet,
        owner,
        token,
    } = wallet_with_ledgers();
    let viewer = user(9);
    run_at_once(&pic, wallet, owner, add_member_action(viewer, Role::Viewer));
    let tkn = Chain::Icrc(token);
    assert_eq!(
        assets(&pic, wallet, viewer),
        [Chain::Icp, Chain::Evm(ETHEREUM)]
    );

    // A canister that is no ledger, and the assets that are not tracked:
    // ICP and Ethereum are already, and no provider serves chain 56.
    let not_a_ledger = empty_canister(&pic);
    assert!(matches!(
        track(
            &pic,
            wallet,
            owner,
            "track_asset",
            Chain::Icrc(not_a_ledger)
        ),
        Err(WalletError::ChainError(_))
    ));
    for asset in [
        Chain::Icp,
        Chain::Icrc(icp_ledger()),
        REGTEST,
        Chain::Evm(ETHEREUM),
        Chain::Evm(56),
    ] {
        assert!(
            matches!(
                track(&pic, wallet, owner, "track_asset", asset.clone()),
                Err(WalletError::InvalidArgument(_))
            ),
            "{asset:?}"
        );
    }
    let reject = pic
        .update_call(
            wallet,
            viewer,
            "track_asset",
            encode_one(tkn.clone()).unwrap(),
        )
        .unwrap_err();
    assert_eq!(reject.reject_message, NOT_AN_OWNER);

    track(&pic, wallet, owner, "track_asset", tkn.clone()).unwrap();
    // Tracking it again only reads its symbol and decimals again.
    assert_eq!(
        track(&pic, wallet, owner, "track_asset", tkn.clone()),
        Ok(vec![Chain::Icp, Chain::Evm(ETHEREUM), tkn.clone()])
    );
    upgrade(&pic, wallet, &WalletArg::Upgrade(None)).unwrap();
    assert_eq!(
        assets(&pic, wallet, viewer),
        [Chain::Icp, Chain::Evm(ETHEREUM), tkn.clone()]
    );

    // An open transfer of a token no longer tracked still runs.
    let friend = LedgerAccount::from(user(20));
    let open = propose(&pic, wallet, owner, token_transfer(1, token, friend, 10)).unwrap();
    assert_eq!(
        track(&pic, wallet, owner, "untrack_asset", tkn.clone()),
        Ok(vec![Chain::Icp, Chain::Evm(ETHEREUM)])
    );
    assert!(matches!(
        track(&pic, wallet, owner, "untrack_asset", Chain::Icp),
        Err(WalletError::InvalidArgument(_))
    ));
    assert!(matches!(
        propose(&pic, wallet, owner, token_transfer(1, token, friend, 10)),
        Err(WalletError::InvalidArgument(reason)) if reason.contains("does not track")
    ));
    send(&pic, wallet, owner, open.id);
    assert_eq!(ledger_balance(&pic, token, friend), 10);
    let log = audit(&pic, wallet, owner);
    assert!(log.contains(&(Some(owner), AuditEvent::AssetTracked(tkn.clone()))));
    assert!(log.contains(&(Some(owner), AuditEvent::AssetUntracked(tkn))));
}

#[test]
fn a_transfer_sends_from_its_accounts_subaccount_once() {
    let Ledgers {
        pic, wallet, owner, ..
    } = wallet_with_ledgers();
    let savings = add_account(
        &pic,
        wallet,
        owner,
        AccountKind::InternetComputer,
        "savings",
    )
    .unwrap();
    let friend = LedgerAccount::from(user(20));
    let before = audit(&pic, wallet, owner).len();

    // From account 0 to the wallet's own subaccount 1, with a memo.
    let to_savings = Action::Transfer(TransferRequest {
        from: 1,
        asset: None,
        to: savings.address.clone(),
        amount: (2 * E8S).into(),
        fee: Some(ICP_FEE.into()),
        memo: Some(ByteBuf::from(b"to savings".to_vec())),
    });
    let proposed = propose(&pic, wallet, owner, to_savings).unwrap();
    assert_eq!(proposed.state, ActionState::Ready);
    let executed = act(&pic, wallet, owner, "execute", proposed.id).unwrap();
    let ActionState::Executed(Outcome::Sent(receipt)) = &executed.state else {
        panic!("not sent: {executed:?}");
    };
    assert_eq!((receipt.account, &receipt.chain), (1, &Chain::Icp));
    // Block 0 holds the initial balance.
    assert_eq!(receipt.tx_id, "1");
    assert_eq!(
        ledger_balance(&pic, icp_ledger(), wallet_account(wallet, 1)),
        2 * E8S
    );
    assert_eq!(
        ledger_balance(&pic, icp_ledger(), wallet_account(wallet, 0)),
        3 * E8S - ICP_FEE
    );
    assert!(matches!(
        act(&pic, wallet, owner, "execute", proposed.id),
        Err(WalletError::InvalidArgument(reason)) if reason.contains("already executed")
    ));

    // From subaccount 1 to someone else.
    let proposed = propose(&pic, wallet, owner, transfer_action(2, friend, E8S)).unwrap();
    assert_eq!(send(&pic, wallet, owner, proposed.id), 2);
    assert_eq!(ledger_balance(&pic, icp_ledger(), friend), E8S);
    assert_eq!(balance(&pic, wallet, owner, 2), Ok(E8S - ICP_FEE));
    assert_eq!(
        audit_since(&pic, wallet, owner, before),
        [
            (Some(owner), AuditEvent::Proposed(1)),
            (Some(owner), AuditEvent::Executed(1)),
            (Some(owner), AuditEvent::Proposed(2)),
            (Some(owner), AuditEvent::Executed(2)),
        ]
    );
}

#[test]
fn propose_checks_a_transfer() {
    let pic = PocketIc::new();
    let (id, owner) = claimed_wallet(&pic);
    let friend = LedgerAccount::from(user(20)).to_string();
    let request = |from, to: &str, amount: u64, memo: usize| {
        Action::Transfer(TransferRequest {
            from,
            asset: None,
            to: to.to_string(),
            amount: amount.into(),
            fee: None,
            memo: Some(ByteBuf::from(vec![1; memo])),
        })
    };
    assert_eq!(
        propose(&pic, id, owner, request(2, &friend, 1, 0)),
        Err(WalletError::NotFound("account 2".to_string()))
    );
    for action in [
        request(1, "someone", 1, 0),
        request(1, &Principal::anonymous().to_text(), 1, 0),
        request(1, &friend, 0, 0),
        request(1, &friend, 1, 33),
    ] {
        assert!(
            matches!(
                propose(&pic, id, owner, action.clone()),
                Err(WalletError::InvalidArgument(_))
            ),
            "{action:?}"
        );
    }
    assert!(propose(&pic, id, owner, request(1, &friend, 1, 32)).is_ok());
}

#[test]
fn a_transfer_to_a_stopped_ledger_stays_ready_and_is_sent_once_it_runs() {
    let Ledgers {
        pic,
        wallet,
        owner,
        token,
    } = wallet_with_ledgers();
    track(&pic, wallet, owner, "track_asset", Chain::Icrc(token)).unwrap();
    let friend = LedgerAccount::from(user(20));
    let proposed = propose(&pic, wallet, owner, token_transfer(1, token, friend, 100)).unwrap();

    pic.stop_canister(token, None).unwrap();
    assert!(matches!(
        act(&pic, wallet, owner, "execute", proposed.id),
        Err(WalletError::ChainError(reason)) if reason.contains("icrc1_transfer")
    ));
    assert_eq!(pending(&pic, wallet, owner)[0].state, ActionState::Ready);

    pic.start_canister(token, None).unwrap();
    send(&pic, wallet, owner, proposed.id);
    assert_eq!(ledger_balance(&pic, token, friend), 100);
    assert_eq!(
        ledger_balance(&pic, token, wallet_account(wallet, 0)),
        1_000 - 100 - TOKEN_FEE
    );
}

#[test]
fn the_wallet_finds_out_by_itself_whether_a_transfer_it_could_not_tell_was_sent() {
    let Ledgers {
        pic,
        wallet,
        owner,
        token,
    } = wallet_with_ledgers();
    track(&pic, wallet, owner, "track_asset", Chain::Icrc(token)).unwrap();
    let friend = LedgerAccount::from(user(20));
    let proposed = propose(&pic, wallet, owner, token_transfer(1, token, friend, 100)).unwrap();
    pic.stop_canister(token, None).unwrap();
    assert!(act(&pic, wallet, owner, "execute", proposed.id).is_err());
    pic.start_canister(token, None).unwrap();

    // The wallet's timer makes the call again ten minutes later, with the
    // same `created_at_time`, so the ledger sends the tokens at most once.
    pic.advance_time(Duration::from_secs(10 * 60));
    for _ in 0..10 {
        pic.tick();
    }
    assert_eq!(pending(&pic, wallet, owner), []);
    assert_eq!(
        audit(&pic, wallet, owner).last(),
        Some(&(None, AuditEvent::Executed(proposed.id)))
    );
    assert_eq!(ledger_balance(&pic, token, friend), 100);
    assert!(matches!(
        act(&pic, wallet, owner, "execute", proposed.id),
        Err(WalletError::InvalidArgument(reason)) if reason.contains("already executed")
    ));
}

#[test]
fn a_second_execute_while_the_first_is_in_flight_is_refused() {
    let Ledgers {
        pic, wallet, owner, ..
    } = wallet_with_ledgers();
    let friend = LedgerAccount::from(user(20));
    let proposed = propose(&pic, wallet, owner, transfer_action(1, friend, E8S)).unwrap();

    let execute = || {
        pic.submit_call(wallet, owner, "execute", encode_one(proposed.id).unwrap())
            .unwrap()
    };
    let (first, second) = (execute(), execute());
    let decode = |reply: Vec<u8>| decode_one::<PendingResult>(&reply).unwrap();
    let mut results = [
        decode(pic.await_call(first).unwrap()),
        decode(pic.await_call(second).unwrap()),
    ];
    // Either message may run first.
    results.sort_by_key(|result| result.is_err());
    assert!(
        matches!(&results[0], Ok(pending) if matches!(pending.state, ActionState::Executed(Outcome::Sent(_)))),
        "{results:?}"
    );
    assert!(
        matches!(&results[1], Err(WalletError::InvalidArgument(reason)) if reason.contains("in flight")),
        "{results:?}"
    );
    assert_eq!(ledger_balance(&pic, icp_ledger(), friend), E8S);
}

/// Two actions that send the same amount to the same account, executed in
/// one round, are two transfers: each ledger call has its own
/// `created_at_time`, so the ledger takes neither for a repeat of the other.
#[test]
fn identical_transfers_executed_together_are_both_sent() {
    let Ledgers {
        pic, wallet, owner, ..
    } = wallet_with_ledgers();
    let friend = LedgerAccount::from(user(20));
    let first = propose(&pic, wallet, owner, transfer_action(1, friend, E8S)).unwrap();
    let second = propose(&pic, wallet, owner, transfer_action(1, friend, E8S)).unwrap();

    let execute = |action: ActionId| {
        pic.submit_call(wallet, owner, "execute", encode_one(action).unwrap())
            .unwrap()
    };
    let calls = [execute(first.id), execute(second.id)];
    let blocks: Vec<String> = calls
        .into_iter()
        .map(|call| {
            let result = decode_one::<PendingResult>(&pic.await_call(call).unwrap()).unwrap();
            match result.map(|pending| pending.state) {
                Ok(ActionState::Executed(Outcome::Sent(receipt))) => receipt.tx_id,
                other => panic!("not sent: {other:?}"),
            }
        })
        .collect();
    assert_ne!(blocks[0], blocks[1]);
    assert_eq!(ledger_balance(&pic, icp_ledger(), friend), 2 * E8S);
}

#[test]
fn a_transfer_the_ledger_refuses_fails() {
    let Ledgers {
        pic, wallet, owner, ..
    } = wallet_with_ledgers();
    let friend = LedgerAccount::from(user(20));

    let too_much = propose(&pic, wallet, owner, transfer_action(1, friend, 5 * E8S)).unwrap();
    let failed = act(&pic, wallet, owner, "execute", too_much.id).unwrap();
    assert_eq!(
        failed.state,
        ActionState::Failed(format!(
            "the account holds {}, less than the amount and the fee",
            5 * E8S
        ))
    );

    let wrong_fee = Action::Transfer(TransferRequest {
        from: 1,
        asset: None,
        to: friend.to_string(),
        amount: E8S.into(),
        fee: Some(1u8.into()),
        memo: None,
    });
    let wrong_fee = propose(&pic, wallet, owner, wrong_fee).unwrap();
    let failed = act(&pic, wallet, owner, "execute", wrong_fee.id).unwrap();
    assert_eq!(
        failed.state,
        ActionState::Failed(format!("the ledger's fee is {ICP_FEE}"))
    );
    assert_eq!(balance(&pic, wallet, owner, 1), Ok(5 * E8S));
    let entries = audit(&pic, wallet, owner);
    assert_eq!(
        entries[entries.len() - 2..],
        [
            (Some(owner), AuditEvent::Proposed(wrong_fee.id)),
            (Some(owner), AuditEvent::Executed(wrong_fee.id)),
        ]
    );
}

/// Sets a Transfer rule of one approval and a day's timelock, with a daily
/// limit of 2 ICP, which takes the SetPolicy timelock of seven days.
fn icp_daily_limit(pic: &PocketIc, id: Principal, owner: Principal) {
    let mut policy = policy(pic, id, owner);
    let rule = policy
        .rules
        .iter_mut()
        .find(|rule| rule.kind == ActionKind::Transfer)
        .unwrap();
    rule.timelock_ns = DAY_NS;
    rule.daily_limits = vec![DailyLimit {
        chain: Chain::Icp,
        amount: (2 * E8S).into(),
    }];
    let proposed = propose(pic, id, owner, Action::SetPolicy(policy)).unwrap();
    pic.advance_time(Duration::from_nanos(7 * DAY_NS));
    act(pic, id, owner, "execute", proposed.id).unwrap();
}

#[test]
fn the_daily_limit_releases_small_transfers_at_once() {
    let Ledgers {
        pic, wallet, owner, ..
    } = wallet_with_ledgers();
    icp_daily_limit(&pic, wallet, owner);
    let friend = LedgerAccount::from(user(20));
    let at_once = |pending: &Pending| pending.executable_after_ns == pending.proposed_at_ns;

    let first = propose(&pic, wallet, owner, transfer_action(1, friend, 3 * E8S / 2)).unwrap();
    assert!(at_once(&first));
    send(&pic, wallet, owner, first.id);
    // 1.5 sent and 0.4 open stay within 2 ICP; 0.2 more would not.
    let second = propose(&pic, wallet, owner, transfer_action(1, friend, 2 * E8S / 5)).unwrap();
    assert!(at_once(&second));
    let third = propose(&pic, wallet, owner, transfer_action(1, friend, E8S / 5)).unwrap();
    assert_eq!(third.executable_after_ns, third.proposed_at_ns + DAY_NS);
    assert!(matches!(
        act(&pic, wallet, owner, "execute", third.id),
        Err(WalletError::TimelockActive { .. })
    ));
    send(&pic, wallet, owner, second.id);

    // A day later the first two no longer count, and the third does.
    pic.advance_time(Duration::from_nanos(DAY_NS + 1));
    send(&pic, wallet, owner, third.id);
    let fourth = propose(&pic, wallet, owner, transfer_action(1, friend, 3 * E8S / 2)).unwrap();
    assert!(at_once(&fourth));
    let fifth = propose(&pic, wallet, owner, transfer_action(1, friend, 2 * E8S / 5)).unwrap();
    assert!(!at_once(&fifth));
    send(&pic, wallet, owner, fourth.id);
    assert_eq!(
        ledger_balance(&pic, icp_ledger(), friend),
        3 * E8S / 2 + 2 * E8S / 5 + E8S / 5 + 3 * E8S / 2
    );
}

/// A proposer's transfer waits for an owner even under the daily limit,
/// which would release an owner's at once, and a proposer proposes nothing
/// but transfers, at most eight open at once.
#[test]
fn a_proposers_transfer_waits_for_an_owner() {
    let Ledgers {
        pic, wallet, owner, ..
    } = wallet_with_ledgers();
    icp_daily_limit(&pic, wallet, owner);
    let agent = user(30);
    run_at_once(
        &pic,
        wallet,
        owner,
        add_member_action(agent, Role::Proposer),
    );
    let friend = LedgerAccount::from(user(20));
    // A proposer pays only a recipient the owners know (decision 0015).
    add_contact(&pic, wallet, owner, "Friend", friend);
    let before = audit(&pic, wallet, owner).len();

    let proposed = propose(&pic, wallet, agent, transfer_action(1, friend, E8S)).unwrap();
    assert_eq!(proposed.proposed_by, agent);
    assert_eq!(proposed.approvals, []);
    assert_eq!(proposed.state, ActionState::Waiting);
    assert_eq!(
        act(&pic, wallet, owner, "execute", proposed.id),
        Err(WalletError::QuorumNotMet {
            approvals: 0,
            quorum: 1
        })
    );
    let approved = act(&pic, wallet, owner, "approve", proposed.id).unwrap();
    assert_eq!(approved.state, ActionState::Ready);
    send(&pic, wallet, owner, proposed.id);
    assert_eq!(ledger_balance(&pic, icp_ledger(), friend), E8S);
    assert_eq!(
        audit_since(&pic, wallet, owner, before),
        [
            (Some(agent), AuditEvent::Proposed(proposed.id)),
            (Some(owner), AuditEvent::Approved(proposed.id)),
            (Some(owner), AuditEvent::Executed(proposed.id)),
        ]
    );

    for action in [
        add_member_action(user(31), Role::Viewer),
        Action::RemoveMember(owner),
        Action::ChangeRole {
            id: agent,
            role: Role::Owner,
        },
        Action::SetPolicy(policy(&pic, wallet, owner)),
    ] {
        assert_eq!(
            propose(&pic, wallet, agent, action),
            Err(WalletError::Forbidden(
                "a proposer proposes only transfers".to_string()
            ))
        );
    }
    for _ in 0..8 {
        propose(&pic, wallet, agent, transfer_action(1, friend, 1)).unwrap();
    }
    assert!(matches!(
        propose(&pic, wallet, agent, transfer_action(1, friend, 1)),
        Err(WalletError::Forbidden(reason)) if reason.contains("at most 8")
    ));
    // The owner still proposes.
    propose(&pic, wallet, owner, transfer_action(1, friend, 1)).unwrap();
}

/// Runs rounds, as the wallet's timer and a call to a ledger on another
/// subnet need, until `done` or 50 of them have passed.
fn rounds_until(pic: &PocketIc, mut done: impl FnMut() -> bool) -> bool {
    for _ in 0..50 {
        if done() {
            return true;
        }
        pic.tick();
    }
    done()
}

/// Decision 0023 with a ledger. An owner's approval of an agent's transfer
/// is the word to send it: the wallet's timer starts it as the wallet, the
/// ledger moves the funds, and the log names the wallet as who ran it, with
/// no member coming back. A member who runs it at the same moment races the
/// timer, and it is still sent once. Under a timelock the wallet waits it
/// out, and an owner who rejects the transfer during the wait stops it.
#[test]
fn the_wallet_sends_a_transfer_once_an_approval_gives_it_its_quorum() {
    let Ledgers {
        pic, wallet, owner, ..
    } = wallet_with_ledgers();
    let agent = user(30);
    run_at_once(
        &pic,
        wallet,
        owner,
        add_member_action(agent, Role::Proposer),
    );
    let friend = LedgerAccount::from(user(20));
    add_contact(&pic, wallet, owner, "Friend", friend);
    let paid = || ledger_balance(&pic, icp_ledger(), friend);
    let amount = E8S / 4;
    let before = audit(&pic, wallet, owner).len();

    let proposed = propose(&pic, wallet, agent, transfer_action(1, friend, amount)).unwrap();
    assert_eq!(
        (proposed.state.clone(), proposed.wallet_runs),
        (ActionState::Waiting, Some(true))
    );
    let approved = act(&pic, wallet, owner, "approve", proposed.id).unwrap();
    assert_eq!(
        (approved.state.clone(), approved.wallet_runs),
        (ActionState::Ready, Some(true))
    );
    // No member runs it: the wallet's timer does, as the wallet.
    assert!(rounds_until(&pic, || paid() == amount));
    assert_eq!(pending(&pic, wallet, owner), []);
    assert_eq!(
        audit_since(&pic, wallet, owner, before),
        [
            (Some(agent), AuditEvent::Proposed(proposed.id)),
            (Some(owner), AuditEvent::Approved(proposed.id)),
            (None, AuditEvent::Executed(proposed.id)),
        ]
    );
    // It ran, once: a member who runs it now is told so, and nothing moves.
    assert!(matches!(
        act(&pic, wallet, owner, "execute", proposed.id),
        Err(WalletError::InvalidArgument(reason)) if reason.contains("already executed")
    ));
    assert_eq!(paid(), amount);

    // A member who runs it right after approving races the wallet's timer.
    // Whoever is first sends it, the other is refused, and it is sent once.
    let raced = propose(&pic, wallet, agent, transfer_action(1, friend, amount)).unwrap();
    act(&pic, wallet, owner, "approve", raced.id).unwrap();
    let _ = act(&pic, wallet, owner, "execute", raced.id);
    assert!(rounds_until(&pic, || paid() == 2 * amount));
    for _ in 0..50 {
        pic.tick();
    }
    assert_eq!(paid(), 2 * amount);
    let runs = audit(&pic, wallet, owner)
        .into_iter()
        .filter(|(_, event)| *event == AuditEvent::Executed(raced.id))
        .count();
    assert_eq!(runs, 1);
    assert_eq!(pending(&pic, wallet, owner), []);

    // Under a timelock on transfers, the approval starts the wait, and the
    // wallet sends the transfer when the wait ends.
    let mut slow = policy(&pic, wallet, owner);
    slow.rules
        .iter_mut()
        .find(|rule| rule.kind == ActionKind::Transfer)
        .unwrap()
        .timelock_ns = DAY_NS;
    let set = propose(&pic, wallet, owner, Action::SetPolicy(slow)).unwrap();
    pic.advance_time(Duration::from_nanos(7 * DAY_NS));
    act(&pic, wallet, owner, "execute", set.id).unwrap();

    let waits = propose(&pic, wallet, agent, transfer_action(1, friend, amount)).unwrap();
    let approved = act(&pic, wallet, owner, "approve", waits.id).unwrap();
    assert_eq!(approved.wallet_runs, Some(true));
    assert!(approved.executable_after_ns >= approved.proposed_at_ns + DAY_NS);
    // An owner rejects another one during its wait.
    let stopped = propose(&pic, wallet, agent, transfer_action(1, friend, amount)).unwrap();
    act(&pic, wallet, owner, "approve", stopped.id).unwrap();
    let rejected = act(&pic, wallet, owner, "reject", stopped.id).unwrap();
    assert_eq!(
        (rejected.state, rejected.wallet_runs),
        (ActionState::Rejected(owner), None)
    );

    pic.advance_time(Duration::from_nanos(DAY_NS - HOUR_NS));
    for _ in 0..50 {
        pic.tick();
    }
    assert_eq!(paid(), 2 * amount);
    let open = pending(&pic, wallet, owner);
    assert_eq!(
        open.iter()
            .map(|pending| (pending.id, pending.wallet_runs))
            .collect::<Vec<_>>(),
        [(waits.id, Some(true))]
    );
    pic.advance_time(Duration::from_nanos(HOUR_NS));
    assert!(rounds_until(&pic, || paid() == 3 * amount));
    for _ in 0..50 {
        pic.tick();
    }
    // The one that waited was sent, by the wallet; the rejected one never.
    assert_eq!(paid(), 3 * amount);
    assert_eq!(pending(&pic, wallet, owner), []);
    let log = audit(&pic, wallet, owner);
    assert!(log.contains(&(None, AuditEvent::Executed(waits.id))));
    assert!(
        !log.iter()
            .any(|(_, event)| *event == AuditEvent::Executed(stopped.id))
    );
}

#[test]
fn a_transfer_under_the_daily_limit_is_checked_again_when_it_runs() {
    let Ledgers {
        pic, wallet, owner, ..
    } = wallet_with_ledgers();
    icp_daily_limit(&pic, wallet, owner);
    let mut lower = policy(&pic, wallet, owner);
    for rule in &mut lower.rules {
        for limit in &mut rule.daily_limits {
            limit.amount = (E8S / 2).into();
        }
    }
    let set_policy = propose(&pic, wallet, owner, Action::SetPolicy(lower)).unwrap();
    pic.advance_time(Duration::from_nanos(7 * DAY_NS - HOUR_NS));
    let friend = LedgerAccount::from(user(20));
    let transfer = propose(&pic, wallet, owner, transfer_action(1, friend, E8S)).unwrap();
    assert_eq!(transfer.executable_after_ns, transfer.proposed_at_ns);

    pic.advance_time(Duration::from_nanos(HOUR_NS));
    act(&pic, wallet, owner, "execute", set_policy.id).unwrap();
    let failed = act(&pic, wallet, owner, "execute", transfer.id).unwrap();
    assert!(
        matches!(&failed.state, ActionState::Failed(reason) if reason.contains("no longer fits")),
        "{failed:?}"
    );
    assert_eq!(ledger_balance(&pic, icp_ledger(), friend), 0);
}

// ---- Step 9: Bitcoin on regtest --------------------------------------------------

const BTC: u64 = 100_000_000;
const REGTEST: Chain = Chain::Bitcoin(BitcoinNetwork::Regtest);
/// BIP-173's example regtest address, whose key nobody here holds.
const BURN: &str = "bcrt1qw508d6qejxtdg4y5r3zarvary0c5xw7kygt080";

/// The Bitcoin canister of every network but mainnet.
fn bitcoin_canister() -> Principal {
    Principal::from_text("g4xu7-jiaaa-aaaan-aaaaq-cai").unwrap()
}

/// One regtest network at a time: each test runs `bitcoind` and a PocketIC
/// instance with four subnets.
static REGTEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// A regtest node of its own, from the binaries `BITCOIND` and `BITCOIN_CLI`
/// name (Bitcoin Core 31.1 in CI), stopped and deleted on drop.
struct Bitcoind {
    process: Child,
    p2p: u16,
    rpc: u16,
    dir: PathBuf,
}

impl Bitcoind {
    fn start() -> Bitcoind {
        let (p2p, rpc) = (free_port(), free_port());
        let dir = std::env::temp_dir().join(format!("wallet-regtest-{p2p}-{rpc}"));
        std::fs::create_dir_all(&dir).unwrap();
        let process = Bitcoind::spawn(p2p, rpc, &dir, &[]);
        let node = Bitcoind {
            process,
            p2p,
            rpc,
            dir,
        };
        node.wait_until_up();
        node
    }

    fn spawn(p2p: u16, rpc: u16, dir: &Path, extra: &[&str]) -> Child {
        let binary = std::env::var("BITCOIND").expect("BITCOIND names bitcoind");
        Command::new(binary)
            .args([
                "-regtest",
                "-listen=1",
                "-bind=127.0.0.1",
                &format!("-port={p2p}"),
                &format!("-rpcport={rpc}"),
                "-rpcuser=wallet",
                "-rpcpassword=wallet",
                &format!("-datadir={}", dir.display()),
                "-server=1",
                "-txindex=1",
                "-printtoconsole=0",
            ])
            .args(extra)
            .stdout(Stdio::null())
            .spawn()
            .expect("bitcoind starts")
    }

    fn wait_until_up(&self) {
        let start = Instant::now();
        while self.cli(&["getblockchaininfo"]).is_err() {
            assert!(
                start.elapsed() < Duration::from_secs(30),
                "bitcoind did not answer"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Stops the node and starts it again on its ports and blocks, with the
    /// `extra` arguments.
    fn restart(&mut self, extra: &[&str]) {
        self.call(&["stop"]);
        self.process.wait().unwrap();
        self.process = Bitcoind::spawn(self.p2p, self.rpc, &self.dir, extra);
        self.wait_until_up();
    }

    fn cli(&self, args: &[&str]) -> Result<String, String> {
        let binary = std::env::var("BITCOIN_CLI").expect("BITCOIN_CLI names bitcoin-cli");
        let output = Command::new(binary)
            .args([
                "-regtest",
                &format!("-rpcport={}", self.rpc),
                "-rpcuser=wallet",
                "-rpcpassword=wallet",
            ])
            .args(args)
            .output()
            .unwrap();
        if output.status.success() {
            Ok(String::from_utf8(output.stdout).unwrap().trim().to_string())
        } else {
            Err(String::from_utf8_lossy(&output.stderr).to_string())
        }
    }

    fn call(&self, args: &[&str]) -> String {
        self.cli(args)
            .unwrap_or_else(|error| panic!("bitcoin-cli {args:?}: {error}"))
    }

    /// A transaction in the mempool or a block.
    fn transaction(&self, txid: &str) -> bitcoin::Transaction {
        let hex = self.call(&["getrawtransaction", txid]);
        bitcoin::consensus::encode::deserialize_hex(&hex).unwrap()
    }

    fn mempool(&self) -> String {
        self.call(&["getrawmempool"])
    }
}

impl Drop for Bitcoind {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// A claimed wallet next to a regtest network that the Bitcoin canister
/// follows.
struct Regtest {
    pic: PocketIc,
    node: Bitcoind,
    wallet: Principal,
    owner: Principal,
    _lock: std::sync::MutexGuard<'static, ()>,
}

fn wallet_on_regtest() -> Regtest {
    wallet_on_regtest_after(|_, _, _| ())
}

/// A wallet on regtest, after `prepare` ran on it while the IC's clock was
/// still before the blocks' and could run ahead.
fn wallet_on_regtest_after(prepare: impl FnOnce(&PocketIc, Principal, Principal)) -> Regtest {
    let lock = REGTEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let node = Bitcoind::start();
    let pic = PocketIcBuilder::new()
        .with_nns_subnet()
        .with_test_threshold_keys_subnet()
        .with_bitcoin_subnet()
        .with_application_subnet()
        .with_bitcoind_addr(SocketAddr::from(([127, 0, 0, 1], node.p2p)))
        .with_icp_features(IcpFeatures {
            bitcoin: Some(IcpFeaturesConfig::DefaultConfig),
            ..Default::default()
        })
        .build();
    let subnet = pic.topology().get_app_subnets()[0];
    let wallet = pic.create_canister_on_subnet(None, None, subnet);
    pic.add_cycles(wallet, 100_000_000_000_000);
    let args = InitArgs {
        bitcoin_network: Some(BitcoinNetwork::Regtest),
        ..init_args(&pic)
    };
    try_install(&pic, wallet, &WalletArg::Init(args)).unwrap();
    let owner = user(7);
    claim(&pic, wallet, owner, claim_signature(wallet, owner)).unwrap();
    // The wallet asks for its default accounts' keys from init. Moving the
    // clock while one of those calls is out ends it past its deadline, and
    // the wallet asks again only a minute of IC time later.
    made_default_accounts(&pic, wallet, owner);
    prepare(&pic, wallet, owner);
    // The Bitcoin canister follows blocks only near the IC's time.
    let now = SystemTime::now().into();
    assert!(pic.get_time() < now, "the IC's clock ran past the blocks'");
    pic.set_time(now);
    Regtest {
        pic,
        node,
        wallet,
        owner,
        _lock: lock,
    }
}

/// Waits for the Bitcoin and EVM accounts the wallet makes itself, once the
/// threshold key subnet gave it their keys, and returns the Bitcoin one.
fn made_default_accounts(pic: &PocketIc, wallet: Principal, owner: Principal) -> Account {
    let start = Instant::now();
    loop {
        let accounts = accounts(pic, wallet, owner);
        let bitcoin = accounts
            .iter()
            .find(|account| account.kind == AccountKind::Bitcoin(BitcoinNetwork::Regtest));
        let evm = accounts
            .iter()
            .any(|account| account.kind == AccountKind::Evm);
        if let (Some(bitcoin), true) = (bitcoin, evm) {
            return bitcoin.clone();
        }
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "the wallet did not make its Bitcoin and EVM accounts"
        );
        pic.tick();
    }
}

impl Regtest {
    /// Mines `blocks` to `to`, and waits until the Bitcoin canister has them.
    fn mine(&self, blocks: u32, to: &str) {
        self.node
            .call(&["generatetoaddress", &blocks.to_string(), to]);
        let height: u32 = self.node.call(&["getblockcount"]).parse().unwrap();
        let start = Instant::now();
        while self.tip_height() < Some(height) {
            assert!(
                start.elapsed() < Duration::from_secs(120),
                "the Bitcoin canister did not reach height {height}"
            );
            self.pic.tick();
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// The Bitcoin canister's tip; `None` while it is not synced.
    fn tip_height(&self) -> Option<u32> {
        let request = GetUtxosRequest {
            address: BURN.to_string(),
            network: NetworkInRequest::Regtest,
            filter: None,
        };
        self.pic
            .query_call(
                bitcoin_canister(),
                Principal::anonymous(),
                "bitcoin_get_utxos_query",
                encode_one(request).unwrap(),
            )
            .ok()
            .and_then(|reply| decode_one::<GetUtxosResponse>(&reply).ok())
            .map(|response| response.tip_height)
    }

    fn add_bitcoin_account(&self, label: &str) -> Account {
        let kind = AccountKind::Bitcoin(BitcoinNetwork::Regtest);
        add_account(&self.pic, self.wallet, self.owner, kind, label).unwrap()
    }

    /// The Bitcoin account the wallet made itself.
    fn main_account(&self) -> Account {
        made_default_accounts(&self.pic, self.wallet, self.owner)
    }

    /// Lets the wallet's timer run, and any calls it makes end.
    fn run_timer(&self) {
        for _ in 0..50 {
            self.pic.tick();
        }
    }

    /// How many transactions the Bitcoin canister was handed, from its
    /// metrics.
    fn sends(&self) -> u64 {
        let request = HttpRequest::get("/metrics").build();
        let reply = self
            .pic
            .query_call(
                bitcoin_canister(),
                Principal::anonymous(),
                "http_request",
                encode_one(&request).unwrap(),
            )
            .unwrap();
        let response: wallet::HttpResponse = decode_one(&reply).unwrap();
        let metrics = String::from_utf8(response.body.into_vec()).unwrap();
        let line = metrics
            .lines()
            .find_map(|line| line.strip_prefix("send_transaction_count "))
            .expect("the Bitcoin canister counts its sends");
        line.split(' ').next().unwrap().parse().unwrap()
    }

    /// Runs the wallet's timer until `done`, ticking the IC.
    fn tick_until(&self, what: &str, mut done: impl FnMut() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(120), "{what}");
            self.pic.tick();
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn propose(&self, action: Action) -> PendingResult {
        propose(&self.pic, self.wallet, self.owner, action)
    }

    fn execute(&self, action: ActionId) -> PendingResult {
        act(&self.pic, self.wallet, self.owner, "execute", action)
    }

    /// Executes a ready transfer and returns its transaction.
    fn send(&self, action: ActionId) -> bitcoin::Transaction {
        let txid = self.send_txid(action);
        let tx = self.node.transaction(&txid);
        assert_eq!(tx.compute_txid().to_string(), txid);
        tx
    }

    /// The transactions in the node's mempool.
    fn mempool(&self) -> Vec<String> {
        self.node
            .mempool()
            .split('"')
            .skip(1)
            .step_by(2)
            .map(str::to_string)
            .collect()
    }

    fn send_txid(&self, action: ActionId) -> String {
        let executed = self.execute(action).unwrap();
        let ActionState::Executed(Outcome::Sent(receipt)) = executed.state else {
            panic!("not sent: {executed:?}");
        };
        assert_eq!(receipt.chain, REGTEST);
        self.wait_for_mempool(&receipt.tx_id);
        receipt.tx_id
    }

    /// Waits until the Bitcoin canister's adapter has passed a transaction
    /// on to the node.
    fn wait_for_mempool(&self, txid: &str) {
        let start = Instant::now();
        while !self.node.mempool().contains(txid) {
            assert!(
                start.elapsed() < Duration::from_secs(60),
                "{txid} did not reach the mempool"
            );
            self.pic.tick();
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn balance(&self, account: u32) -> u64 {
        balance(&self.pic, self.wallet, self.owner, account).unwrap()
    }

    fn pending(&self, action: ActionId) -> Pending {
        pending(&self.pic, self.wallet, self.owner)
            .into_iter()
            .find(|pending| pending.id == action)
            .unwrap()
    }

    /// Sets what the Bitcoin canister charges, as its controller.
    fn set_bitcoin_fees(&self, fees: Fees) {
        let controller = self.pic.get_controllers(bitcoin_canister())[0];
        let request = SetConfigRequest {
            fees: Some(fees),
            ..Default::default()
        };
        update::<()>(
            &self.pic,
            bitcoin_canister(),
            controller,
            "set_config",
            &request,
        );
    }

    fn bitcoin_fees(&self) -> Fees {
        query::<Config>(
            &self.pic,
            bitcoin_canister(),
            Principal::anonymous(),
            "get_config",
        )
        .fees
    }
}

fn bitcoin_transfer(from: u32, to: &str, amount: u64, fee: Option<u64>) -> Action {
    Action::Transfer(TransferRequest {
        from,
        asset: None,
        to: to.to_string(),
        amount: amount.into(),
        fee: fee.map(Into::into),
        memo: None,
    })
}

/// The address an output pays.
fn paid_to(output: &bitcoin::TxOut) -> String {
    bitcoin::Address::from_script(&output.script_pubkey, bitcoin::Network::Regtest)
        .unwrap()
        .to_string()
}

fn outputs(tx: &bitcoin::Transaction) -> Vec<(String, u64)> {
    tx.output
        .iter()
        .map(|output| (paid_to(output), output.value.to_sat()))
        .collect()
}

#[test]
#[ignore = "needs bitcoind: set BITCOIND and BITCOIN_CLI"]
fn a_bitcoin_account_receives_at_its_keys_address_and_sends_once() {
    let net = wallet_on_regtest();
    let main = net.main_account();
    let savings = net.add_bitcoin_account("savings");
    // Account 1 is the Internet Computer account the wallet starts with, and
    // account 3 its EVM account, made after the Bitcoin one.
    let ic = accounts(&net.pic, net.wallet, net.owner).remove(0);
    assert_eq!((ic.id, ic.kind), (1, AccountKind::InternetComputer));
    assert_eq!(
        (main.id, main.index, main.label.as_str()),
        (2, 0, "Bitcoin wallet")
    );
    assert_eq!((savings.id, savings.index), (4, 1));
    assert_ne!(main.address, savings.address);
    for account in [&main, &savings] {
        // A P2WPKH address: a version 0 program of 20 bytes.
        let info = net.node.call(&["validateaddress", &account.address]);
        assert!(info.contains("\"isvalid\": true"), "{info}");
        assert!(info.contains("\"witness_version\": 0"), "{info}");
        assert!(account.address.starts_with("bcrt1q") && account.address.len() == 44);
    }

    // A coinbase output can be spent 100 blocks later.
    net.mine(1, &main.address);
    net.mine(100, BURN);
    assert_eq!(net.balance(main.id), 50 * BTC);
    assert_eq!(net.balance(savings.id), 0);

    let proposed = net
        .propose(bitcoin_transfer(main.id, &savings.address, BTC, None))
        .unwrap();
    assert_eq!(proposed.state, ActionState::Ready);
    let tx = net.send(proposed.id);
    // The network checked every signature; the transaction pays the
    // recipient first and the change back to the account.
    assert_eq!(tx.input.len(), 1);
    let change = outputs(&tx)[1].1;
    assert_eq!(
        outputs(&tx),
        [
            (savings.address.clone(), BTC),
            (main.address.clone(), change)
        ]
    );
    // Two satoshi per vbyte: the rate without fee history.
    let fee = 50 * BTC - BTC - change;
    assert!(
        fee >= 2 * tx.vsize() as u64 && fee < 3 * tx.vsize() as u64,
        "{fee}"
    );
    assert!(matches!(
        net.execute(proposed.id),
        Err(WalletError::InvalidArgument(reason)) if reason.contains("already executed")
    ));
    // Before the network confirms it, the account shows what it holds once
    // the network does; the recipient shows nothing yet.
    assert_eq!(net.balance(main.id), change);
    assert_eq!(net.balance(savings.id), 0);

    net.mine(1, BURN);
    assert_eq!(net.balance(savings.id), BTC);
    assert_eq!(net.balance(main.id), change);

    // Its Bitcoin accounts keep the network: an upgrade cannot change it.
    let mainnet = WalletArg::Upgrade(Some(UpgradeArgs {
        bitcoin_network: Some(BitcoinNetwork::Mainnet),
        frontend: None,
        owner_claim: None,
    }));
    let refused = upgrade(&net.pic, net.wallet, &mainnet).unwrap_err();
    assert!(
        refused.contains("its Bitcoin and EVM accounts keep it"),
        "{refused}"
    );
    // The keys are the same after an upgrade: the savings account spends.
    let evm = accounts(&net.pic, net.wallet, net.owner).remove(2);
    assert_eq!((evm.id, evm.kind), (3, AccountKind::Evm));
    upgrade(&net.pic, net.wallet, &WalletArg::Upgrade(None)).unwrap();
    assert_eq!(
        accounts(&net.pic, net.wallet, net.owner),
        [ic, main.clone(), evm, savings.clone()]
    );
    let back = net
        .propose(bitcoin_transfer(savings.id, &main.address, BTC / 2, None))
        .unwrap();
    net.send(back.id);
    net.mine(1, BURN);
    assert_eq!(net.balance(main.id), change + BTC / 2);
}

#[test]
#[ignore = "needs bitcoind: set BITCOIND and BITCOIN_CLI"]
fn a_bitcoin_transfer_is_checked_and_spends_no_output_twice() {
    let net = wallet_on_regtest();
    let main = net.main_account();
    let mainnet = "bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4";
    let with_memo = Action::Transfer(TransferRequest {
        memo: Some(ByteBuf::from(vec![1])),
        ..match bitcoin_transfer(main.id, BURN, BTC, None) {
            Action::Transfer(request) => request,
            _ => unreachable!(),
        }
    });
    for action in [
        bitcoin_transfer(main.id, mainnet, BTC, None),
        bitcoin_transfer(main.id, "not an address", BTC, None),
        // P2WPKH outputs below 294 satoshis are dust.
        bitcoin_transfer(main.id, BURN, 293, None),
        with_memo,
    ] {
        assert!(
            matches!(
                net.propose(action.clone()),
                Err(WalletError::InvalidArgument(_))
            ),
            "{action:?}"
        );
    }

    // Two outputs of 50 BTC.
    net.mine(2, &main.address);
    net.mine(100, BURN);
    let first = net
        .propose(bitcoin_transfer(main.id, BURN, 30 * BTC, None))
        .unwrap();
    let second = net
        .propose(bitcoin_transfer(main.id, BURN, 30 * BTC, None))
        .unwrap();
    // Two executions of one transfer at once: one sends, one is refused.
    let execute = || {
        net.pic
            .submit_call(
                net.wallet,
                net.owner,
                "execute",
                encode_one(first.id).unwrap(),
            )
            .unwrap()
    };
    let (one, two) = (execute(), execute());
    let decode = |reply: Vec<u8>| decode_one::<PendingResult>(&reply).unwrap();
    let mut results = [
        decode(net.pic.await_call(one).unwrap()),
        decode(net.pic.await_call(two).unwrap()),
    ];
    results.sort_by_key(|result| result.is_err());
    let Ok(Pending {
        state: ActionState::Executed(Outcome::Sent(receipt)),
        ..
    }) = &results[0]
    else {
        panic!("{results:?}");
    };
    assert!(
        matches!(&results[1], Err(WalletError::InvalidArgument(reason)) if reason.contains("in flight")),
        "{results:?}"
    );
    net.wait_for_mempool(&receipt.tx_id);
    let first_tx = net.node.transaction(&receipt.tx_id);
    // The second transfer cannot spend the output the first one spends,
    // though neither is confirmed: both are in the mempool.
    let second_tx = net.send(second.id);
    let spent = |tx: &bitcoin::Transaction| -> Vec<bitcoin::OutPoint> {
        tx.input.iter().map(|input| input.previous_output).collect()
    };
    assert!(
        spent(&first_tx)
            .iter()
            .all(|outpoint| !spent(&second_tx).contains(outpoint))
    );
    assert!(net.node.mempool().contains(&receipt.tx_id));
    net.mine(1, BURN);
    let left = net.balance(main.id);
    assert!(left < 40 * BTC && left > 40 * BTC - 10_000, "{left}");

    let too_much = net
        .propose(bitcoin_transfer(main.id, BURN, 40 * BTC, None))
        .unwrap();
    let failed = net.execute(too_much.id).unwrap();
    assert!(
        matches!(&failed.state, ActionState::Failed(reason) if reason.contains("can spend")),
        "{failed:?}"
    );
    let too_low = net
        .propose(bitcoin_transfer(main.id, BURN, BTC, Some(10)))
        .unwrap();
    let failed = net.execute(too_low.id).unwrap();
    assert!(
        matches!(&failed.state, ActionState::Failed(reason) if reason.contains("below 1 satoshi per vbyte")),
        "{failed:?}"
    );
    // The failed transfers reserved nothing: both outputs are spent next.
    let fixed = net
        .propose(bitcoin_transfer(main.id, BURN, 39 * BTC, Some(5_000)))
        .unwrap();
    let tx = net.send(fixed.id);
    assert_eq!(tx.input.len(), 2);
    let paid: u64 = tx.output.iter().map(|output| output.value.to_sat()).sum();
    assert_eq!(left - paid, 5_000);
}

#[test]
#[ignore = "needs bitcoind: set BITCOIND and BITCOIN_CLI"]
fn the_daily_limit_counts_the_bitcoin_fee() {
    let net = wallet_on_regtest_after(|pic, wallet, owner| {
        let mut policy = policy(pic, wallet, owner);
        let rule = policy
            .rules
            .iter_mut()
            .find(|rule| rule.kind == ActionKind::Transfer)
            .unwrap();
        rule.timelock_ns = DAY_NS;
        rule.daily_limits = vec![DailyLimit {
            chain: REGTEST,
            amount: BTC.into(),
        }];
        let set_policy = propose(pic, wallet, owner, Action::SetPolicy(policy)).unwrap();
        pic.advance_time(Duration::from_nanos(7 * DAY_NS));
        act(pic, wallet, owner, "execute", set_policy.id).unwrap();
    });
    let main = net.main_account();
    net.mine(1, &main.address);
    net.mine(100, BURN);
    let at_once = |pending: &Pending| pending.executable_after_ns == pending.proposed_at_ns;

    // Released, but its fee takes it over the limit when it runs.
    let close = net
        .propose(bitcoin_transfer(main.id, BURN, BTC - 100, None))
        .unwrap();
    assert!(at_once(&close));
    let failed = net.execute(close.id).unwrap();
    assert!(
        matches!(&failed.state, ActionState::Failed(reason) if reason.contains("no longer fits")),
        "{failed:?}"
    );

    let half = net
        .propose(bitcoin_transfer(main.id, BURN, BTC / 2, Some(1_000)))
        .unwrap();
    assert!(at_once(&half));
    net.send(half.id);
    // A transfer spends only confirmed outputs, such as this change.
    net.mine(1, BURN);
    // Half a bitcoin and 1,000 satoshis are spent: this would pass the limit.
    let over = net
        .propose(bitcoin_transfer(main.id, BURN, BTC / 2, None))
        .unwrap();
    assert_eq!(over.executable_after_ns, over.proposed_at_ns + DAY_NS);
    let rest = net
        .propose(bitcoin_transfer(
            main.id,
            BURN,
            BTC / 2 - 2_000,
            Some(1_000),
        ))
        .unwrap();
    assert!(at_once(&rest));
    net.send(rest.id);
}

#[test]
#[ignore = "needs bitcoind: set BITCOIND and BITCOIN_CLI"]
fn a_send_that_may_have_reached_the_bitcoin_canister_sends_the_same_transaction_again() {
    let net = wallet_on_regtest();
    let main = net.main_account();
    net.mine(1, &main.address);
    net.mine(100, BURN);
    let transfer = net
        .propose(bitcoin_transfer(main.id, BURN, BTC, None))
        .unwrap();

    // The Bitcoin canister refuses a transaction that carries fewer cycles
    // than it asks, after its call began: the wallet cannot tell whether it
    // passed the transaction on.
    let fees = net.bitcoin_fees();
    net.set_bitcoin_fees(Fees {
        send_transaction_base: 1_000 * 1_000_000_000_000,
        ..fees.clone()
    });
    let unknown = net.execute(transfer.id);
    assert!(
        matches!(&unknown, Err(WalletError::ChainError(reason)) if reason.contains("send the same one")),
        "{unknown:?}"
    );
    let open = net.pending(transfer.id);
    assert_eq!(open.state, ActionState::Ready);
    assert_eq!(open.expires_at_ns, u64::MAX);
    assert!(matches!(
        act(&net.pic, net.wallet, net.owner, "reject", transfer.id),
        Err(WalletError::InvalidArgument(reason)) if reason.contains("may have reached the Bitcoin canister")
    ));
    // Its only output stays reserved for it.
    let other = net
        .propose(bitcoin_transfer(main.id, BURN, BTC, None))
        .unwrap();
    let failed = net.execute(other.id).unwrap();
    assert!(
        matches!(&failed.state, ActionState::Failed(reason) if reason.contains("can spend 0")),
        "{failed:?}"
    );

    net.set_bitcoin_fees(fees);
    let tx = net.send(transfer.id);
    let hash = net.node.call(&["getblockhash", "1"]);
    let block: bitcoin::Block =
        bitcoin::consensus::encode::deserialize_hex(&net.node.call(&["getblock", &hash, "0"]))
            .unwrap();
    assert_eq!(tx.input.len(), 1);
    assert_eq!(
        tx.input[0].previous_output.txid,
        block.txdata[0].compute_txid()
    );
    assert_eq!(outputs(&tx)[0], (BURN.to_string(), BTC));
    assert_eq!(net.node.mempool().matches('"').count(), 2);
}

#[test]
#[ignore = "needs bitcoind: set BITCOIND and BITCOIN_CLI"]
fn the_wallet_sends_a_transfer_again_an_hour_after_a_send_it_could_not_tell() {
    let net = wallet_on_regtest();
    let main = net.main_account();
    net.mine(1, &main.address);
    net.mine(100, BURN);
    let transfer = net
        .propose(bitcoin_transfer(main.id, BURN, BTC, None))
        .unwrap();
    // As above, the Bitcoin canister refuses the send after its call began.
    let fees = net.bitcoin_fees();
    net.set_bitcoin_fees(Fees {
        send_transaction_base: 1_000 * 1_000_000_000_000,
        ..fees.clone()
    });
    assert!(matches!(
        net.execute(transfer.id),
        Err(WalletError::ChainError(reason)) if reason.contains("send the same one")
    ));
    net.set_bitcoin_fees(fees);

    // The wallet's timer looks every ten minutes, and sends a transaction
    // again an hour after its last send.
    net.pic.advance_time(Duration::from_secs(50 * 60));
    net.run_timer();
    assert_eq!(net.pending(transfer.id).state, ActionState::Ready);
    assert_eq!(net.mempool(), Vec::<String>::new());

    net.pic.advance_time(Duration::from_secs(20 * 60));
    net.tick_until("the wallet did not send the transfer again", || {
        net.mempool().len() == 1
    });
    let tx = net.node.transaction(&net.mempool()[0]);
    assert_eq!(outputs(&tx)[0], (BURN.to_string(), BTC));
    // The send ended the transfer, as the wallet's own execution.
    assert_eq!(pending(&net.pic, net.wallet, net.owner), []);
    assert_eq!(
        audit(&net.pic, net.wallet, net.owner).last(),
        Some(&(None, AuditEvent::Executed(transfer.id)))
    );
    net.mine(1, BURN);
    assert_eq!(net.balance(main.id), outputs(&tx)[1].1);

    // A confirmed transaction is never sent again.
    let sends = net.sends();
    net.pic.advance_time(Duration::from_secs(3 * 60 * 60));
    net.run_timer();
    assert_eq!(net.sends(), sends);
}

#[test]
#[ignore = "needs bitcoind: set BITCOIND and BITCOIN_CLI"]
fn the_wallet_sends_a_transaction_the_network_dropped_again_and_again() {
    let mut net = wallet_on_regtest();
    let main = net.main_account();
    net.mine(1, &main.address);
    net.mine(100, BURN);
    let transfer = net
        .propose(bitcoin_transfer(main.id, BURN, BTC, None))
        .unwrap();
    let txid = net.send_txid(transfer.id);
    let change = outputs(&net.node.transaction(&txid))[1].1;
    assert_eq!(net.sends(), 1);

    // The node forgets the transaction; the account still shows it spent.
    net.node.restart(&["-persistmempool=0"]);
    assert_eq!(net.mempool(), Vec::<String>::new());
    assert_eq!(net.balance(main.id), change);

    // While the account's output stays unspent, the wallet's timer hands
    // the transaction to the Bitcoin canister again an hour after the send,
    // then two hours after that. (PocketIC's adapter passes a transaction on
    // once in ten minutes of real time, so the node does not see these.)
    for (wait_minutes, sends) in [(50, 1), (20, 2), (110, 2), (20, 3)] {
        net.pic.advance_time(Duration::from_secs(wait_minutes * 60));
        net.run_timer();
        assert_eq!(net.sends(), sends, "after {wait_minutes} more minutes");
    }
    assert_eq!(net.balance(main.id), change);
}

#[test]
#[ignore = "needs bitcoind: set BITCOIND and BITCOIN_CLI"]
fn a_transfer_spends_outputs_100_blocks_old_before_a_larger_young_mining_reward() {
    let net = wallet_on_regtest();
    let main = net.main_account();
    net.mine(1, &main.address);
    net.mine(100, BURN);
    let first = net
        .propose(bitcoin_transfer(main.id, BURN, 40 * BTC, None))
        .unwrap();
    let first = net.send(first.id);
    assert_eq!(outputs(&first)[1].0, main.address);
    let change = bitcoin::OutPoint::new(first.compute_txid(), 1);
    // The change confirms in block 102.
    net.mine(99, BURN);
    // Block 201, where the change has exactly 100 confirmations, pays the
    // account 25 BTC: more than the change, and unspendable before block 301.
    net.mine(1, &main.address);
    assert_eq!(net.balance(main.id), outputs(&first)[1].1 + 25 * BTC);

    let second = net
        .propose(bitcoin_transfer(main.id, BURN, 5 * BTC, None))
        .unwrap();
    let second = net.send(second.id);
    assert_eq!(second.input.len(), 1);
    assert_eq!(second.input[0].previous_output, change);
}

#[test]
#[ignore = "needs bitcoind: set BITCOIND and BITCOIN_CLI"]
fn a_policy_that_changes_while_a_transfer_signs_applies_before_it_sends() {
    const SECOND_NS: u64 = 1_000_000_000;
    // Every rule waits at most a second, so a new policy can apply while a
    // transfer signs; transfers within `amount` a day wait for nothing.
    let limited = |mut policy: Policy, amount: u64| {
        for rule in &mut policy.rules {
            rule.timelock_ns = rule.timelock_ns.min(SECOND_NS);
            if rule.kind == ActionKind::Transfer {
                rule.timelock_ns = SECOND_NS;
                rule.daily_limits = vec![DailyLimit {
                    chain: REGTEST,
                    amount: amount.into(),
                }];
            }
        }
        policy
    };
    let net = wallet_on_regtest_after(|pic, wallet, owner| {
        let policy = limited(policy(pic, wallet, owner), 100 * BTC);
        let set_policy = propose(pic, wallet, owner, Action::SetPolicy(policy)).unwrap();
        pic.advance_time(Duration::from_nanos(7 * DAY_NS));
        act(pic, wallet, owner, "execute", set_policy.id).unwrap();
    });
    let main = net.main_account();
    // Three outputs of 50 BTC.
    net.mine(3, &main.address);
    net.mine(100, BURN);
    let lower = net
        .propose(Action::SetPolicy(limited(
            policy(&net.pic, net.wallet, net.owner),
            BTC,
        )))
        .unwrap();
    net.pic.advance_time(Duration::from_secs(2));

    // A transfer whose send may have reached the Bitcoin canister, as in
    // the test above.
    let maybe_sent = net
        .propose(bitcoin_transfer(main.id, BURN, 30 * BTC, Some(10_000)))
        .unwrap();
    assert_eq!(maybe_sent.executable_after_ns, maybe_sent.proposed_at_ns);
    let fees = net.bitcoin_fees();
    net.set_bitcoin_fees(Fees {
        send_transaction_base: 1_000 * 1_000_000_000_000,
        ..fees.clone()
    });
    assert!(matches!(
        net.execute(maybe_sent.id),
        Err(WalletError::ChainError(reason)) if reason.contains("send the same one")
    ));
    net.set_bitcoin_fees(fees);

    // Two outputs left, so this transfer asks for two signatures.
    let transfer = net
        .propose(bitcoin_transfer(main.id, BURN, 60 * BTC, Some(10_000)))
        .unwrap();
    assert_eq!(transfer.executable_after_ns, transfer.proposed_at_ns);

    let call = net
        .pic
        .submit_call(
            net.wallet,
            net.owner,
            "execute",
            encode_one(transfer.id).unwrap(),
        )
        .unwrap();
    // The wallet pays for reading its outputs, then for the first signature,
    // each at least a billion cycles: by then the transaction is built and
    // passed the daily limit.
    let (start, mut last, mut paid) = (Instant::now(), net.pic.cycle_balance(net.wallet), 0);
    while paid < 2 {
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "the transfer never asked for a signature"
        );
        net.pic.tick();
        let balance = net.pic.cycle_balance(net.wallet);
        if last > balance + 1_000_000_000 {
            paid += 1;
        }
        last = balance;
    }
    let lowered = net.execute(lower.id).unwrap();
    assert_eq!(lowered.state, ActionState::Executed(Outcome::Done));

    let executed = decode_one::<PendingResult>(&net.pic.await_call(call).unwrap())
        .unwrap()
        .unwrap();
    assert!(
        matches!(&executed.state, ActionState::Failed(reason) if reason.contains("no longer fits")),
        "{executed:?}"
    );
    // The new limit does not hold back a transaction that may have been
    // sent: it goes as it was signed.
    let resent = net.send(maybe_sent.id);
    assert_eq!(outputs(&resent)[0], (BURN.to_string(), 30 * BTC));
    // The failed transfer released its outputs: after its timelock, a
    // transfer spends one.
    let small = net
        .propose(bitcoin_transfer(main.id, BURN, BTC / 2, Some(10_000)))
        .unwrap();
    net.pic.advance_time(Duration::from_secs(2));
    net.send(small.id);
}

// ---- EVM accounts, against a stand-in for the EVM RPC canister ---------------

const ETHEREUM: u64 = 1;
const SEPOLIA: u64 = 11_155_111;
const BASE: u64 = 8_453;
const GWEI: u128 = 1_000_000_000;
const ETH: u128 = 1_000_000_000_000_000_000;
/// An address that is none of the wallet's.
const RECIPIENT: &str = "0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed";

fn evm_rpc() -> Principal {
    Principal::from_text("7hfb6-caaaa-aaaar-qadga-cai").unwrap()
}

/// The stand-in for the EVM RPC canister. Build it first:
/// `cargo build -p evm_rpc_mock --target wasm32-unknown-unknown --release`.
fn evm_rpc_mock_wasm() -> Vec<u8> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../target/wasm32-unknown-unknown/release/evm_rpc_mock.wasm"
    );
    std::fs::read(path).unwrap_or_else(|e| {
        panic!("cannot read {path} ({e}); build it with `cargo build -p evm_rpc_mock --target wasm32-unknown-unknown --release`")
    })
}

/// A transaction in the stand-in's pool.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
struct PooledTx {
    hash: String,
    from: String,
    chain_id: u64,
    nonce: u64,
    to: String,
    value: candid::Nat,
    gas_limit: u64,
    max_fee_per_gas: candid::Nat,
    max_priority_fee_per_gas: candid::Nat,
}

/// How the stand-in fails a method.
#[derive(CandidType, Clone, Copy)]
#[allow(dead_code, reason = "each is sent by some test")]
enum Failure {
    /// The call traps before it does anything.
    Trap,
    /// Every provider's outcall fails, and nothing happens.
    Error,
    /// The call does what it asks, and every provider's answer is lost.
    DoneThenError,
}

/// A claimed wallet on an application subnet with the default EVM account
/// it made with a key of the fiduciary subnet, and the stand-in for the EVM
/// RPC canister at that canister's id, on that subnet.
struct Evm {
    pic: PocketIc,
    wallet: Principal,
    owner: Principal,
    account: Account,
}

fn wallet_with_evm() -> Evm {
    let pic = PocketIcBuilder::new()
        .with_fiduciary_subnet()
        .with_application_subnet()
        .build();
    let rpc = pic.create_canister_with_id(None, None, evm_rpc()).unwrap();
    pic.add_cycles(rpc, 100_000_000_000_000);
    pic.install_canister(rpc, evm_rpc_mock_wasm(), encode_args(()).unwrap(), None);
    let subnet = pic.topology().get_app_subnets()[0];
    let wallet = pic.create_canister_on_subnet(None, None, subnet);
    pic.add_cycles(wallet, 100_000_000_000_000);
    try_install(&pic, wallet, &WalletArg::Init(init_args(&pic))).unwrap();
    let owner = user(7);
    claim(&pic, wallet, owner, claim_signature(wallet, owner)).unwrap();
    let start = Instant::now();
    let account = loop {
        let found = accounts(&pic, wallet, owner)
            .into_iter()
            .find(|account| account.kind == AccountKind::Evm);
        if let Some(account) = found {
            break account;
        }
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "the wallet made no EVM account"
        );
        pic.tick();
    };
    Evm {
        pic,
        wallet,
        owner,
        account,
    }
}

fn evm_transfer(from: u32, chain: u64, to: &str, amount: u128, fee: Option<u128>) -> Action {
    Action::Transfer(TransferRequest {
        from,
        asset: Some(Chain::Evm(chain)),
        to: to.to_string(),
        amount: amount.into(),
        fee: fee.map(Into::into),
        memo: None,
    })
}

fn wei(amount: candid::Nat) -> u128 {
    u128::try_from(amount.0).unwrap()
}

impl Evm {
    fn mock<R: CandidType + for<'de> Deserialize<'de>>(&self, method: &str, args: Vec<u8>) -> R {
        let reply = self
            .pic
            .update_call(evm_rpc(), Principal::anonymous(), method, args)
            .unwrap_or_else(|reject| panic!("{method} answers: {reject}"));
        decode_one(&reply).unwrap()
    }

    fn fund(&self, chain: u64, amount: u128) {
        let args = (chain, &self.account.address, candid::Nat::from(amount));
        self.mock::<()>("mock_set_balance", encode_args(args).unwrap());
    }

    /// What `address` holds on `chain`, as the chain has it.
    fn held(&self, chain: u64, address: &str) -> u128 {
        wei(self.mock("mock_balance", encode_args((chain, address)).unwrap()))
    }

    fn mine(&self, chain: u64) -> Vec<String> {
        self.mock("mock_mine", encode_one(chain).unwrap())
    }

    fn finalize(&self, chain: u64) {
        self.mock::<()>("mock_finalize", encode_one(chain).unwrap());
    }

    fn pool(&self, chain: u64) -> Vec<PooledTx> {
        self.mock("mock_pool", encode_one(chain).unwrap())
    }

    /// Each signed transaction a send carried to `chain`.
    fn sends(&self, chain: u64) -> Vec<String> {
        self.mock("mock_sends", encode_one(chain).unwrap())
    }

    fn calls(&self, method: &str) -> u64 {
        self.mock("mock_calls", encode_one(method).unwrap())
    }

    fn fail(&self, method: &str, failure: Option<Failure>) {
        self.mock::<()>("mock_fail", encode_args((method, failure)).unwrap());
    }

    fn propose(&self, action: Action) -> Pending {
        propose(&self.pic, self.wallet, self.owner, action).unwrap()
    }

    fn execute(&self, action: ActionId) -> PendingResult {
        act(&self.pic, self.wallet, self.owner, "execute", action)
    }

    /// Executes a ready transfer and returns its transaction's hash.
    fn send(&self, action: ActionId, chain: u64) -> String {
        let executed = self.execute(action).unwrap();
        let ActionState::Executed(Outcome::Sent(receipt)) = executed.state else {
            panic!("not sent: {executed:?}");
        };
        assert_eq!(
            (receipt.account, receipt.chain),
            (self.account.id, Chain::Evm(chain))
        );
        receipt.tx_id
    }

    fn balance(&self, chain: u64) -> u128 {
        let balance = balance_of(
            &self.pic,
            self.wallet,
            self.owner,
            self.account.id,
            Some(Chain::Evm(chain)),
        )
        .unwrap();
        wei(balance.amount)
    }

    fn state(&self, action: ActionId) -> Option<ActionState> {
        pending(&self.pic, self.wallet, self.owner)
            .into_iter()
            .find(|pending| pending.id == action)
            .map(|pending| pending.state)
    }

    /// Lets ten minutes pass, so the wallet's timer settles, and its calls
    /// end.
    fn settle(&self) {
        self.pic.advance_time(Duration::from_secs(10 * 60));
        for _ in 0..60 {
            self.pic.tick();
        }
    }

    fn audit(&self) -> Vec<(Option<Principal>, AuditEvent)> {
        audit(&self.pic, self.wallet, self.owner)
    }
}

#[test]
fn a_wallet_makes_an_evm_account_and_reads_its_balance_on_each_tracked_chain() {
    let evm = wallet_with_evm();
    let (pic, wallet, owner) = (&evm.pic, evm.wallet, evm.owner);
    let listed = accounts(pic, wallet, owner);
    let kinds: Vec<_> = listed
        .iter()
        .map(|account| (account.kind, account.index))
        .collect();
    assert_eq!(
        kinds,
        [
            (AccountKind::InternetComputer, 0),
            (AccountKind::Bitcoin(BitcoinNetwork::Mainnet), 0),
            (AccountKind::Evm, 0),
        ]
    );
    // A checksummed address, which the stand-in checks as a node does.
    let address = &evm.account.address;
    assert_eq!((address.len(), &address[..2]), (42, "0x"));
    assert_ne!(address.to_lowercase(), *address);
    assert_eq!(evm.account.label, "Ethereum wallet");
    assert_eq!(
        assets(pic, wallet, owner),
        [Chain::Icp, Chain::Evm(ETHEREUM)]
    );

    evm.fund(ETHEREUM, 3 * ETH);
    assert_eq!(evm.balance(ETHEREUM), 3 * ETH);
    // An EVM account names its chain, which must be tracked.
    assert!(matches!(
        balance_of(pic, wallet, owner, evm.account.id, None),
        Err(WalletError::InvalidArgument(_))
    ));
    assert!(matches!(
        balance_of(pic, wallet, owner, evm.account.id, Some(Chain::Evm(BASE))),
        Err(WalletError::InvalidArgument(reason)) if reason.contains("does not track")
    ));
    assert_eq!(
        track(pic, wallet, owner, "track_asset", Chain::Evm(BASE)),
        Ok(vec![Chain::Icp, Chain::Evm(ETHEREUM), Chain::Evm(BASE)])
    );
    // The same address on every chain, with what it holds there.
    assert_eq!(evm.balance(BASE), 0);
    evm.mock::<()>(
        "mock_set_balance",
        encode_args((BASE, address.to_lowercase(), candid::Nat::from(ETH))).unwrap(),
    );
    assert_eq!(evm.balance(BASE), ETH);
    // A chain the EVM RPC canister has no providers of, and one tracked.
    for chain in [56, BASE] {
        assert!(
            matches!(
                track(pic, wallet, owner, "track_asset", Chain::Evm(chain)),
                Err(WalletError::InvalidArgument(_))
            ),
            "{chain}"
        );
    }
    // Providers that do not answer.
    evm.fail("multi_request", Some(Failure::Error));
    assert!(matches!(
        balance_of(
            pic,
            wallet,
            owner,
            evm.account.id,
            Some(Chain::Evm(ETHEREUM))
        ),
        Err(WalletError::ChainError(_))
    ));
    evm.fail("multi_request", None);

    // A second EVM account has an address of its own; the keys stay the
    // same after an upgrade.
    let second = add_account(pic, wallet, owner, AccountKind::Evm, "second").unwrap();
    assert_eq!(second.index, 1);
    assert_ne!(second.address, *address);
    let before = accounts(pic, wallet, owner);
    upgrade(pic, wallet, &WalletArg::Upgrade(None)).unwrap();
    assert_eq!(accounts(pic, wallet, owner), before);
    let testnet = WalletArg::Upgrade(Some(UpgradeArgs {
        bitcoin_network: Some(BitcoinNetwork::Testnet),
        frontend: None,
        owner_claim: None,
    }));
    let refused = upgrade(pic, wallet, &testnet).unwrap_err();
    assert!(
        refused.contains("its Bitcoin and EVM accounts keep it"),
        "{refused}"
    );
    assert_eq!(evm.balance(ETHEREUM), 3 * ETH);
}

#[test]
fn an_evm_transfer_is_sent_once_from_its_account_and_settles_once_finalized() {
    let evm = wallet_with_evm();
    evm.fund(ETHEREUM, ETH);
    let transfer = evm.propose(evm_transfer(
        evm.account.id,
        ETHEREUM,
        RECIPIENT,
        ETH / 10,
        None,
    ));
    assert_eq!(transfer.state, ActionState::Ready);
    let hash = evm.send(transfer.id, ETHEREUM);

    // The chain recovered the account's address from the signature; the
    // fees are twice the base fee of 10 gwei and the tip of 2 gwei.
    let pool = evm.pool(ETHEREUM);
    assert_eq!(
        pool,
        [PooledTx {
            hash: hash.clone(),
            from: evm.account.address.clone(),
            chain_id: ETHEREUM,
            nonce: 0,
            to: RECIPIENT.to_string(),
            value: (ETH / 10).into(),
            gas_limit: 21_000,
            max_fee_per_gas: (22 * GWEI).into(),
            max_priority_fee_per_gas: (2 * GWEI).into(),
        }]
    );
    assert!(matches!(
        evm.execute(transfer.id),
        Err(WalletError::InvalidArgument(reason)) if reason.contains("already executed")
    ));
    assert_eq!(evm.sends(ETHEREUM).len(), 1);

    // Mined at 12 gwei a gas.
    assert_eq!(evm.mine(ETHEREUM), std::slice::from_ref(&hash));
    let paid = 21_000 * 12 * GWEI;
    assert_eq!(evm.balance(ETHEREUM), ETH - ETH / 10 - paid);
    assert_eq!(evm.held(ETHEREUM, RECIPIENT), ETH / 10);

    // Until a finalized block used its nonce, the wallet sends it again now
    // and then, which changes nothing once it is in a block.
    evm.settle();
    assert_eq!(evm.sends(ETHEREUM).len(), 2);
    assert_eq!(evm.calls("eth_getTransactionReceipt"), 0);
    evm.finalize(ETHEREUM);
    evm.settle();
    assert_eq!(evm.calls("eth_getTransactionReceipt"), 1);
    // Settled: nothing more is read or sent.
    for _ in 0..3 {
        evm.settle();
    }
    assert_eq!(evm.calls("eth_getTransactionReceipt"), 1);
    assert_eq!(evm.sends(ETHEREUM).len(), 2);
    assert_eq!(
        evm.audit()
            .into_iter()
            .filter(|(_, event)| *event == AuditEvent::Executed(transfer.id))
            .count(),
        1
    );

    // The next transfer takes the next nonce.
    let next = evm.propose(evm_transfer(evm.account.id, ETHEREUM, RECIPIENT, 1, None));
    evm.send(next.id, ETHEREUM);
    assert_eq!(evm.pool(ETHEREUM)[0].nonce, 1);
}

#[test]
fn a_transfer_waits_for_the_one_before_it_from_its_account_and_chain() {
    let evm = wallet_with_evm();
    evm.fund(ETHEREUM, ETH);
    let first = evm.propose(evm_transfer(
        evm.account.id,
        ETHEREUM,
        RECIPIENT,
        1_000,
        None,
    ));
    let second = evm.propose(evm_transfer(
        evm.account.id,
        ETHEREUM,
        RECIPIENT,
        2_000,
        None,
    ));
    evm.send(first.id, ETHEREUM);
    // The first is not in a block yet: the second waits, and stays ready.
    assert!(matches!(
        evm.execute(second.id),
        Err(WalletError::ChainError(reason)) if reason.contains("has not run yet")
    ));
    assert_eq!(evm.state(second.id), Some(ActionState::Ready));
    evm.mine(ETHEREUM);
    evm.send(second.id, ETHEREUM);
    assert_eq!(evm.pool(ETHEREUM)[0].nonce, 1);
    evm.mine(ETHEREUM);
    assert_eq!(evm.held(ETHEREUM, RECIPIENT), 3_000);
}

#[test]
fn a_finalized_transfer_settles_once_the_providers_have_its_receipt() {
    let evm = wallet_with_evm();
    evm.fund(ETHEREUM, ETH);
    let transfer = evm.propose(evm_transfer(
        evm.account.id,
        ETHEREUM,
        RECIPIENT,
        1_000,
        None,
    ));
    evm.send(transfer.id, ETHEREUM);
    evm.mine(ETHEREUM);
    evm.finalize(ETHEREUM);

    // Providers that have not caught up answer no receipt. Only this
    // transaction has its nonce, so it stays sent, and the wallet looks
    // again, less often each time: after 10, then 20 minutes.
    evm.mock::<()>("mock_hide_receipts", encode_args((ETHEREUM, true)).unwrap());
    let mut receipts = Vec::new();
    for _ in 0..4 {
        evm.settle();
        receipts.push(evm.calls("eth_getTransactionReceipt"));
    }
    assert_eq!(receipts, [1, 2, 2, 3]);
    assert!(matches!(
        evm.execute(transfer.id),
        Err(WalletError::InvalidArgument(reason)) if reason.contains("already executed")
    ));

    // Once they have it, the transfer settles, and nothing more is read.
    evm.mock::<()>(
        "mock_hide_receipts",
        encode_args((ETHEREUM, false)).unwrap(),
    );
    let mut receipts = Vec::new();
    for _ in 0..8 {
        evm.settle();
        receipts.push(evm.calls("eth_getTransactionReceipt"));
    }
    assert_eq!(receipts, [3, 3, 3, 4, 4, 4, 4, 4]);
    assert_eq!(
        evm.audit()
            .into_iter()
            .filter(|(_, event)| *event == AuditEvent::Executed(transfer.id))
            .count(),
        1
    );
    assert_eq!(evm.held(ETHEREUM, RECIPIENT), 1_000);
}

#[test]
fn a_fee_cap_below_what_the_chain_charges_now_signs_nothing_until_its_fees_fall() {
    let evm = wallet_with_evm();
    evm.fund(ETHEREUM, ETH);
    // The base fee is 10 gwei and Ethereum's least tip 1 gwei, so a cap of
    // 10 gwei a gas would wait in the pools, holding its nonce.
    let capped = evm.propose(evm_transfer(
        evm.account.id,
        ETHEREUM,
        RECIPIENT,
        1_000,
        Some(21_000 * 10 * GWEI),
    ));
    assert!(matches!(
        evm.execute(capped.id),
        Err(WalletError::ChainError(reason)) if reason.contains("once its fees are lower")
    ));
    assert_eq!(evm.state(capped.id), Some(ActionState::Ready));
    assert!(evm.sends(ETHEREUM).is_empty());

    // It holds no nonce: a later transfer takes the first.
    let other = evm.propose(evm_transfer(
        evm.account.id,
        ETHEREUM,
        RECIPIENT,
        2_000,
        None,
    ));
    evm.send(other.id, ETHEREUM);
    assert_eq!(evm.pool(ETHEREUM)[0].nonce, 0);
    evm.mine(ETHEREUM);

    // Once the base fee falls to 5 gwei, it runs within its cap.
    evm.mock::<()>(
        "mock_set_fees",
        encode_args((
            ETHEREUM,
            candid::Nat::from(5 * GWEI),
            candid::Nat::from(2 * GWEI),
        ))
        .unwrap(),
    );
    let hash = evm.send(capped.id, ETHEREUM);
    let pool = evm.pool(ETHEREUM);
    assert_eq!(
        (
            pool[0].hash.clone(),
            pool[0].nonce,
            wei(pool[0].max_fee_per_gas.clone()),
            wei(pool[0].max_priority_fee_per_gas.clone())
        ),
        (hash, 1, 10 * GWEI, 2 * GWEI)
    );
    evm.mine(ETHEREUM);
    assert_eq!(evm.held(ETHEREUM, RECIPIENT), 3_000);
}

#[test]
fn a_transfer_that_reverts_fails_once_finalized_and_pays_its_fee() {
    let evm = wallet_with_evm();
    evm.fund(ETHEREUM, ETH);
    evm.mock::<()>("mock_revert", encode_args((ETHEREUM, RECIPIENT)).unwrap());
    let transfer = evm.propose(evm_transfer(
        evm.account.id,
        ETHEREUM,
        RECIPIENT,
        ETH / 2,
        None,
    ));
    evm.send(transfer.id, ETHEREUM);
    evm.mine(ETHEREUM);
    evm.finalize(ETHEREUM);
    evm.settle();
    assert!(matches!(
        evm.execute(transfer.id),
        Err(WalletError::InvalidArgument(reason)) if reason.contains("already failed")
    ));
    let executed: Vec<_> = evm
        .audit()
        .into_iter()
        .filter(|(_, event)| *event == AuditEvent::Executed(transfer.id))
        .collect();
    assert_eq!(
        executed,
        [
            (Some(evm.owner), AuditEvent::Executed(transfer.id)),
            (None, AuditEvent::Executed(transfer.id))
        ]
    );
    assert_eq!(evm.balance(ETHEREUM), ETH - 21_000 * 12 * GWEI);
    assert_eq!(evm.held(ETHEREUM, RECIPIENT), 0);
}

#[test]
fn a_send_the_wallet_could_not_tell_was_taken_is_sent_again_the_same() {
    let evm = wallet_with_evm();
    evm.fund(ETHEREUM, ETH);
    let transfer = evm.propose(evm_transfer(
        evm.account.id,
        ETHEREUM,
        RECIPIENT,
        1_000,
        None,
    ));

    // The providers took it, and their answers were lost.
    evm.fail("eth_sendRawTransaction", Some(Failure::DoneThenError));
    assert!(matches!(
        evm.execute(transfer.id),
        Err(WalletError::ChainError(reason)) if reason.contains("send the same one")
    ));
    assert_eq!(evm.state(transfer.id), Some(ActionState::Ready));
    assert!(matches!(
        act(&evm.pic, evm.wallet, evm.owner, "reject", transfer.id),
        Err(WalletError::InvalidArgument(reason)) if reason.contains("may have reached")
    ));
    let pool = evm.pool(ETHEREUM);
    assert_eq!(pool.len(), 1);
    evm.fail("eth_sendRawTransaction", None);

    // The wallet's timer executes it again: the same transaction, which a
    // node already knows.
    evm.settle();
    let sends = evm.sends(ETHEREUM);
    assert_eq!(sends.len(), 2);
    assert_eq!(sends[0], sends[1]);
    assert_eq!(evm.state(transfer.id), None);
    assert_eq!(
        evm.audit().last(),
        Some(&(None, AuditEvent::Executed(transfer.id)))
    );
    assert_eq!(evm.pool(ETHEREUM), pool);
    evm.mine(ETHEREUM);

    // A send that trapped before any provider saw it: the owner executes
    // it again.
    let next = evm.propose(evm_transfer(
        evm.account.id,
        ETHEREUM,
        RECIPIENT,
        2_000,
        None,
    ));
    evm.fail("eth_sendRawTransaction", Some(Failure::Trap));
    assert!(matches!(
        evm.execute(next.id),
        Err(WalletError::ChainError(reason)) if reason.contains("send the same one")
    ));
    assert_eq!(evm.sends(ETHEREUM).len(), 2);
    evm.fail("eth_sendRawTransaction", None);
    let hash = evm.send(next.id, ETHEREUM);
    assert_eq!(evm.pool(ETHEREUM)[0].hash, hash);
    assert_eq!(evm.pool(ETHEREUM)[0].nonce, 1);
    evm.mine(ETHEREUM);
    assert_eq!(evm.held(ETHEREUM, RECIPIENT), 3_000);
}

#[test]
fn a_transfer_on_an_op_stack_chain_budgets_what_it_pays_beyond_gas() {
    let evm = wallet_with_evm();
    let (pic, wallet, owner) = (&evm.pic, evm.wallet, evm.owner);
    track(pic, wallet, owner, "track_asset", Chain::Evm(BASE)).unwrap();
    let (base_fee, tip) = (10_000_000, 1_000_000);
    evm.mock::<()>(
        "mock_set_fees",
        encode_args((BASE, candid::Nat::from(base_fee), candid::Nat::from(tip))).unwrap(),
    );
    let (l1_fee, operator_fee) = (30_000 * GWEI, 1_000 * GWEI);
    evm.mock::<()>(
        "mock_set_beyond_gas",
        encode_args((
            BASE,
            candid::Nat::from(l1_fee),
            candid::Nat::from(operator_fee),
        ))
        .unwrap(),
    );
    let amount = ETH / 100;
    // The gas at twice the base fee and the tip, and twice what the fee
    // oracle names beyond gas.
    let beyond = 2 * (l1_fee + operator_fee);
    let most = amount + 21_000 * (2 * base_fee + tip) + beyond;

    evm.fund(BASE, most - 1);
    let short = evm.propose(evm_transfer(evm.account.id, BASE, RECIPIENT, amount, None));
    let failed = evm.execute(short.id).unwrap();
    assert!(
        matches!(&failed.state, ActionState::Failed(reason) if reason.contains(&format!("needs {most}"))),
        "{failed:?}"
    );
    // A proposer's fee cap must cover what the chain may charge beyond gas.
    evm.fund(BASE, most);
    let capped = evm.propose(evm_transfer(
        evm.account.id,
        BASE,
        RECIPIENT,
        amount,
        Some(beyond),
    ));
    let failed = evm.execute(capped.id).unwrap();
    assert!(
        matches!(&failed.state, ActionState::Failed(reason) if reason.contains("does not cover")),
        "{failed:?}"
    );

    let transfer = evm.propose(evm_transfer(evm.account.id, BASE, RECIPIENT, amount, None));
    evm.send(transfer.id, BASE);
    let oracle: Vec<(String, candid::Nat)> =
        evm.mock("mock_oracle_calls", encode_args(()).unwrap());
    let oracle: Vec<(String, u128)> = oracle
        .into_iter()
        .map(|(selector, argument)| (selector, wei(argument)))
        .collect();
    // The L1 fee of the unsigned transaction's size, and the operator's fee
    // of its gas.
    assert_eq!(oracle.len(), 6, "{oracle:?}");
    for (selector, argument) in oracle.chunks(2).map(|pair| (&pair[0], &pair[1])) {
        assert_eq!(selector.0, "f1c7a58b");
        assert!((40..100).contains(&selector.1), "{selector:?}");
        assert_eq!(*argument, ("275aedd2".to_string(), 21_000));
    }
    let pool = evm.pool(BASE);
    assert_eq!(
        (
            wei(pool[0].max_fee_per_gas.clone()),
            wei(pool[0].max_priority_fee_per_gas.clone())
        ),
        (2 * base_fee + tip, tip)
    );
    evm.mine(BASE);
    assert_eq!(
        evm.balance(BASE),
        most - amount - 21_000 * (base_fee + tip) - l1_fee - operator_fee
    );
}

/// A settled transfer on an OP Stack chain keeps counting what the chain
/// took beyond gas toward the daily limit: the receipt names only the gas,
/// so the wallet counts the most the transfer could pay beyond it.
#[test]
fn the_daily_limit_counts_what_an_op_stack_chain_takes_beyond_gas() {
    let evm = wallet_with_evm();
    let (pic, wallet, owner) = (&evm.pic, evm.wallet, evm.owner);
    track(pic, wallet, owner, "track_asset", Chain::Evm(BASE)).unwrap();
    let (base_fee, tip) = (10_000_000, 1_000_000);
    evm.mock::<()>(
        "mock_set_fees",
        encode_args((BASE, candid::Nat::from(base_fee), candid::Nat::from(tip))).unwrap(),
    );
    let (l1_fee, operator_fee) = (30_000 * GWEI, 1_000 * GWEI);
    evm.mock::<()>(
        "mock_set_beyond_gas",
        encode_args((
            BASE,
            candid::Nat::from(l1_fee),
            candid::Nat::from(operator_fee),
        ))
        .unwrap(),
    );
    let limit = ETH / 10;
    let mut policy = policy(pic, wallet, owner);
    let rule = policy
        .rules
        .iter_mut()
        .find(|rule| rule.kind == ActionKind::Transfer)
        .unwrap();
    rule.timelock_ns = DAY_NS;
    rule.daily_limits = vec![DailyLimit {
        chain: Chain::Evm(BASE),
        amount: limit.into(),
    }];
    let set_policy = propose(pic, wallet, owner, Action::SetPolicy(policy)).unwrap();
    pic.advance_time(Duration::from_nanos(7 * DAY_NS));
    act(pic, wallet, owner, "execute", set_policy.id).unwrap();
    let at_once = |pending: &Pending| pending.executable_after_ns == pending.proposed_at_ns;

    evm.fund(BASE, ETH);
    let amount = ETH / 100;
    let first = evm.propose(evm_transfer(evm.account.id, BASE, RECIPIENT, amount, None));
    assert!(at_once(&first));
    evm.send(first.id, BASE);
    evm.mine(BASE);
    evm.finalize(BASE);
    evm.settle();
    assert_eq!(evm.calls("eth_getTransactionReceipt"), 1);
    // What the chain took: the amount, the gas at the block's price, and
    // the L1 and operator fees, which the receipt does not name.
    let gas = 21_000 * (base_fee + tip);
    let beyond = l1_fee + operator_fee;
    assert_eq!(evm.balance(BASE), ETH - amount - gas - beyond);

    // One wei more than the limit has left after that waits a day.
    let left = limit - amount - gas - beyond;
    let over = evm.propose(evm_transfer(
        evm.account.id,
        BASE,
        RECIPIENT,
        left + 1,
        None,
    ));
    assert_eq!(over.executable_after_ns, over.proposed_at_ns + DAY_NS);
    // The wallet counted the transfer's whole budget beyond gas, twice what
    // the fee oracle named, so this much is released at once and no more.
    let within = left - beyond;
    let more = evm.propose(evm_transfer(
        evm.account.id,
        BASE,
        RECIPIENT,
        within + 1,
        None,
    ));
    assert_eq!(more.executable_after_ns, more.proposed_at_ns + DAY_NS);
    let fits = evm.propose(evm_transfer(evm.account.id, BASE, RECIPIENT, within, None));
    assert!(at_once(&fits));
}

// ---- The guard (decision 0012) -------------------------------------------------

fn guard_upload(
    pic: &PocketIc,
    id: Principal,
    caller: Principal,
    offset: u64,
    chunk: &[u8],
) -> Result<Result<u64, WalletError>, RejectResponse> {
    let args = wallet::GuardUploadArgs {
        offset,
        chunk: ByteBuf::from(chunk.to_vec()),
    };
    pic.update_call(id, caller, "guard_upload", encode_one(args).unwrap())
        .map(|reply| decode_one(&reply).unwrap())
}

fn guard_check(
    pic: &PocketIc,
    id: Principal,
    caller: Principal,
    action: ActionId,
    as_update: bool,
) -> Result<Result<wallet::GuardReport, WalletError>, RejectResponse> {
    let args = encode_one(action).unwrap();
    let reply = if as_update {
        pic.update_call(id, caller, "guard_check", args)
    } else {
        pic.query_call(id, caller, "guard_check", args)
    };
    reply.map(|reply| decode_one(&reply).unwrap())
}

fn ask(
    pic: &PocketIc,
    id: Principal,
    caller: Principal,
    text: &str,
) -> Result<Result<wallet::Request, WalletError>, RejectResponse> {
    pic.update_call(id, caller, "ask", encode_one(text).unwrap())
        .map(|reply| decode_one(&reply).unwrap())
}

fn propose_for(
    pic: &PocketIc,
    id: Principal,
    caller: Principal,
    request: u64,
    action: Action,
) -> PendingResult {
    let reply = pic
        .update_call(
            id,
            caller,
            "propose_for",
            encode_args((request, action)).unwrap(),
        )
        .unwrap_or_else(|reject| panic!("propose_for answers: {reject}"));
    decode_one(&reply).unwrap()
}

fn requests(pic: &PocketIc, id: Principal, caller: Principal) -> Vec<wallet::Request> {
    query::<Result<Vec<wallet::Request>, WalletError>>(pic, id, caller, "requests").unwrap()
}

/// A request is the owner's own words: only owners write and close one, members read the open ones, and a
/// transfer answers it through `propose_for`, at most one open or run at a time.
#[test]
fn requests_are_the_owners_words() {
    let pic = PocketIc::new();
    let (id, owner) = claimed_wallet(&pic);
    let agent = user(30);
    run_at_once(&pic, id, owner, add_member_action(agent, Role::Proposer));
    let friend = LedgerAccount::from(user(20));
    let before = audit(&pic, id, owner).len();

    let refused = ask(&pic, id, agent, "send 1 ICP").unwrap_err();
    assert!(refused.reject_message.contains(NOT_AN_OWNER), "{refused:?}");
    for text in [" ", &"x".repeat(281)] {
        let refused = ask(&pic, id, owner, text).unwrap();
        assert!(
            matches!(refused, Err(WalletError::InvalidArgument(_))),
            "{refused:?}"
        );
    }
    let words = format!("  Send 1 ICP to {friend} ");
    let request = ask(&pic, id, owner, &words).unwrap().unwrap();
    assert_eq!(
        (request.text.as_str(), request.open, request.asked_by),
        (words.trim(), true, owner)
    );
    assert_eq!(requests(&pic, id, agent), std::slice::from_ref(&request));

    let first = propose_for(&pic, id, agent, request.id, transfer_action(1, friend, E8S)).unwrap();
    assert_eq!(first.request, Some(request.id));
    assert_eq!(requests(&pic, id, agent)[0].answers, [first.id]);
    assert_eq!(
        propose_for(&pic, id, agent, request.id, transfer_action(1, friend, E8S)),
        Err(WalletError::Forbidden(format!(
            "request {} already has action {}",
            request.id, first.id
        )))
    );
    act(&pic, id, owner, "reject", first.id).unwrap();
    let second = propose_for(&pic, id, agent, request.id, transfer_action(1, friend, E8S)).unwrap();
    assert_eq!(requests(&pic, id, agent)[0].answers, [first.id, second.id]);
    assert_eq!(
        propose_for(
            &pic,
            id,
            owner,
            request.id,
            add_member_action(user(31), Role::Viewer)
        ),
        Err(WalletError::InvalidArgument(
            "only a transfer answers a request".to_string()
        ))
    );
    assert_eq!(
        propose_for(&pic, id, agent, 99, transfer_action(1, friend, E8S)),
        Err(WalletError::NotFound("request 99".to_string()))
    );

    let refused = pic
        .update_call(id, agent, "close_request", encode_one(request.id).unwrap())
        .unwrap_err();
    assert!(refused.reject_message.contains(NOT_AN_OWNER), "{refused:?}");
    let closed: Result<wallet::Request, WalletError> =
        update(&pic, id, owner, "close_request", &request.id);
    assert!(!closed.unwrap().open);
    assert_eq!(requests(&pic, id, agent), []);
    assert_eq!(
        propose_for(&pic, id, agent, request.id, transfer_action(1, friend, E8S)),
        Err(WalletError::Forbidden(format!(
            "request {} is closed",
            request.id
        )))
    );
    assert_eq!(
        audit_since(&pic, id, owner, before),
        [
            (Some(owner), AuditEvent::Asked(request.id)),
            (Some(agent), AuditEvent::Proposed(first.id)),
            (Some(owner), AuditEvent::Rejected(first.id)),
            (Some(agent), AuditEvent::Proposed(second.id)),
            (Some(owner), AuditEvent::RequestClosed(request.id)),
        ]
    );
}

fn propose_terms(
    pic: &PocketIc,
    id: Principal,
    caller: Principal,
    request: u64,
    draft: &wallet::TermsDraft,
) -> Result<Result<wallet::Request, WalletError>, RejectResponse> {
    pic.update_call(
        id,
        caller,
        "propose_terms",
        encode_args((request, draft)).unwrap(),
    )
    .map(|reply| decode_one(&reply).unwrap())
}

fn confirm_terms(
    pic: &PocketIc,
    id: Principal,
    caller: Principal,
    request: u64,
    args: &wallet::ConfirmTermsArgs,
) -> Result<Result<wallet::Request, WalletError>, RejectResponse> {
    pic.update_call(
        id,
        caller,
        "confirm_terms",
        encode_args((request, args)).unwrap(),
    )
    .map(|reply| decode_one(&reply).unwrap())
}

fn decline_terms(
    pic: &PocketIc,
    id: Principal,
    caller: Principal,
    request: u64,
    version: u32,
) -> Result<Result<wallet::Request, WalletError>, RejectResponse> {
    pic.update_call(
        id,
        caller,
        "decline_terms",
        encode_args((request, version)).unwrap(),
    )
    .map(|reply| decode_one(&reply).unwrap())
}

/// What the wallet's page sends when an owner confirms version `version`. The wallet does not read the terms (the
/// page does, with @meantjs/consent/terms); it checks that the id is their SHA-256, in lowercase hex.
fn confirmation(version: u32) -> wallet::ConfirmTermsArgs {
    wallet::ConfirmTermsArgs {
        version,
        terms: r#"{"amount":{"unlimited":false,"units":"100000000"},"symbol":"ICP"}"#.to_string(),
        id: "b774f7be466c30870c3f9c28119dbfa1ef14a9e92c2c47848fb6ea08b3622589".to_string(),
        text: "The friend may be sent at most 1 ICP, until the end of 30 November 2026 (UTC)."
            .to_string(),
    }
}

/// Terms come before the transfer (decision 0014): the agent writes the terms it reads in the owner's request, an
/// owner confirms them or says no, and only a request whose terms are confirmed takes a transfer. Once one answers
/// it, the terms are fixed. The agent can neither confirm terms nor answer a request around them.
#[test]
fn terms_come_before_the_transfer() {
    let pic = PocketIc::new();
    let (id, owner) = claimed_wallet(&pic);
    let (agent, viewer) = (user(30), user(31));
    run_at_once(&pic, id, owner, add_member_action(agent, Role::Proposer));
    run_at_once(&pic, id, owner, add_member_action(viewer, Role::Viewer));
    let friend = LedgerAccount::from(user(20));
    let draft = wallet::TermsDraft {
        token: " ICP ".to_string(),
        to: friend.to_string(),
        max_amount: "1".to_string(),
        expires_by: "2026-11-30".to_string(),
    };
    let request = ask(
        &pic,
        id,
        owner,
        &format!("Send at most 1 ICP to {friend} this month"),
    )
    .unwrap()
    .unwrap();
    assert_eq!(request.terms, None);
    let before = audit(&pic, id, owner).len();

    let refused = propose_terms(&pic, id, viewer, request.id, &draft).unwrap_err();
    assert!(
        refused.reject_message.contains(NOT_A_PROPOSER),
        "{refused:?}"
    );
    let empty = wallet::TermsDraft {
        max_amount: " ".to_string(),
        ..draft.clone()
    };
    assert!(matches!(
        propose_terms(&pic, id, agent, request.id, &empty).unwrap(),
        Err(WalletError::InvalidArgument(_))
    ));
    let first = propose_terms(&pic, id, agent, request.id, &draft)
        .unwrap()
        .unwrap()
        .terms
        .unwrap();
    assert_eq!(
        (first.draft.token.as_str(), first.version, first.drafted_by),
        ("ICP", 1, agent)
    );
    assert_eq!((first.confirmed, first.declined), (None, None));
    assert_eq!(
        propose_for(&pic, id, agent, request.id, transfer_action(1, friend, E8S)),
        Err(WalletError::Forbidden(format!(
            "the terms of request {} wait for an owner to confirm them",
            request.id
        )))
    );

    let refused = confirm_terms(&pic, id, agent, request.id, &confirmation(1)).unwrap_err();
    assert!(refused.reject_message.contains(NOT_AN_OWNER), "{refused:?}");
    let refused = decline_terms(&pic, id, agent, request.id, 1).unwrap_err();
    assert!(refused.reject_message.contains(NOT_AN_OWNER), "{refused:?}");
    assert_eq!(
        confirm_terms(&pic, id, owner, request.id, &confirmation(2)).unwrap(),
        Err(WalletError::Forbidden(format!(
            "the terms of request {} are at version 1, not 2: read them again",
            request.id
        )))
    );
    let mut forged = confirmation(1);
    forged.terms = forged.terms.replace("100000000", "200000000");
    assert_eq!(
        confirm_terms(&pic, id, owner, request.id, &forged).unwrap(),
        Err(WalletError::InvalidArgument(
            "id is not the SHA-256 of the terms, in lowercase hex".to_string()
        ))
    );

    let declined = decline_terms(&pic, id, owner, request.id, 1)
        .unwrap()
        .unwrap()
        .terms
        .unwrap();
    assert_eq!(declined.declined.map(|no| no.by), Some(owner));
    assert_eq!(
        propose_for(&pic, id, agent, request.id, transfer_action(1, friend, E8S)),
        Err(WalletError::Forbidden(format!(
            "an owner said no to the terms of request {}; propose terms again",
            request.id
        )))
    );
    assert_eq!(
        confirm_terms(&pic, id, owner, request.id, &confirmation(1)).unwrap(),
        Err(WalletError::Forbidden(format!(
            "an owner already said no to version 1 of the terms of request {}",
            request.id
        )))
    );

    let second = propose_terms(&pic, id, agent, request.id, &draft)
        .unwrap()
        .unwrap()
        .terms
        .unwrap();
    assert_eq!((second.version, second.declined), (2, None));
    let confirmed = confirm_terms(&pic, id, owner, request.id, &confirmation(2))
        .unwrap()
        .unwrap()
        .terms
        .unwrap()
        .confirmed
        .unwrap();
    assert_eq!(
        (confirmed.terms, confirmed.id, confirmed.by),
        (confirmation(2).terms, confirmation(2).id, owner)
    );
    assert_eq!(
        confirm_terms(&pic, id, owner, request.id, &confirmation(2)).unwrap(),
        Err(WalletError::Forbidden(format!(
            "version 2 of the terms of request {} is already confirmed",
            request.id
        )))
    );

    let answer = propose_for(&pic, id, agent, request.id, transfer_action(1, friend, E8S)).unwrap();
    assert_eq!(answer.request, Some(request.id));
    let fixed = Err(WalletError::Forbidden(format!(
        "request {} has an answer, so its terms are fixed",
        request.id
    )));
    assert_eq!(
        propose_terms(&pic, id, agent, request.id, &draft).unwrap(),
        fixed
    );
    assert_eq!(
        decline_terms(&pic, id, owner, request.id, 2).unwrap(),
        fixed
    );

    // Every member reads a request, open or closed, with its terms.
    let read = |caller| -> Result<wallet::Request, WalletError> {
        let reply = pic
            .query_call(id, caller, "request", encode_one(request.id).unwrap())
            .unwrap();
        decode_one(&reply).unwrap()
    };
    let shown = read(viewer).unwrap();
    assert_eq!(shown.terms.as_ref().map(|terms| terms.version), Some(2));
    assert_eq!(requests(&pic, id, agent), [shown]);
    let missing = pic
        .query_call(id, agent, "request", encode_one(99_u64).unwrap())
        .unwrap();
    assert_eq!(
        decode_one::<Result<wallet::Request, WalletError>>(&missing).unwrap(),
        Err(WalletError::NotFound("request 99".to_string()))
    );
    assert_eq!(
        audit_since(&pic, id, owner, before),
        [
            (Some(agent), AuditEvent::TermsProposed(request.id)),
            (Some(owner), AuditEvent::TermsDeclined(request.id)),
            (Some(agent), AuditEvent::TermsProposed(request.id)),
            (Some(owner), AuditEvent::TermsConfirmed(request.id)),
            (Some(agent), AuditEvent::Proposed(answer.id)),
        ]
    );

    // A request takes at most three drafts, and a closed one none.
    let other = ask(&pic, id, owner, "Send 1 ICP to my friend")
        .unwrap()
        .unwrap();
    for _ in 0..3 {
        propose_terms(&pic, id, agent, other.id, &draft)
            .unwrap()
            .unwrap();
    }
    assert_eq!(
        propose_terms(&pic, id, agent, other.id, &draft).unwrap(),
        Err(WalletError::Forbidden(format!(
            "request {} has had 3 drafts of terms; ask the owner to write a new request",
            other.id
        )))
    );
    let _: Result<wallet::Request, WalletError> =
        update(&pic, id, owner, "close_request", &other.id);
    assert_eq!(
        propose_terms(&pic, id, agent, other.id, &draft).unwrap(),
        Err(WalletError::Forbidden(format!(
            "request {} is closed",
            other.id
        )))
    );
    // A confirmed draft can still be refused while no transfer answers its request, and a new draft drops a yes.
    let third = ask(&pic, id, owner, "Send 1 ICP to my friend")
        .unwrap()
        .unwrap();
    propose_terms(&pic, id, agent, third.id, &draft)
        .unwrap()
        .unwrap();
    confirm_terms(&pic, id, owner, third.id, &confirmation(1))
        .unwrap()
        .unwrap();
    let redrafted = propose_terms(&pic, id, agent, third.id, &draft)
        .unwrap()
        .unwrap()
        .terms
        .unwrap();
    assert_eq!((redrafted.version, redrafted.confirmed), (2, None));
    confirm_terms(&pic, id, owner, third.id, &confirmation(2))
        .unwrap()
        .unwrap();
    let refused = decline_terms(&pic, id, owner, third.id, 2)
        .unwrap()
        .unwrap()
        .terms
        .unwrap();
    assert_eq!(
        (refused.confirmed, refused.declined.map(|no| no.by)),
        (None, Some(owner))
    );
}

/// Without its file the guard answers nothing, and it loads no file but the one the release pins. Only owners
/// upload and load; only owners and approvers check, and only as a query, so a check never charges the wallet. A
/// transfer that answers no request of the owner's is never checked: the words come from the owner, not the agent.
#[test]
fn the_guard_loads_only_its_pinned_file() {
    let pic = PocketIc::new();
    let (id, owner) = claimed_wallet(&pic);
    let agent = user(30);
    run_at_once(&pic, id, owner, add_member_action(agent, Role::Proposer));
    let friend = LedgerAccount::from(user(20));
    add_contact(&pic, id, owner, "Friend", friend);
    let unasked = propose(&pic, id, agent, transfer_action(1, friend, E8S)).unwrap();
    let request = ask(&pic, id, owner, "send 1 ICP").unwrap().unwrap();
    let transfer =
        propose_for(&pic, id, agent, request.id, transfer_action(1, friend, E8S)).unwrap();
    assert_eq!(
        guard_check(&pic, id, owner, unasked.id, false).unwrap(),
        Err(WalletError::NotFound(format!(
            "action {} answers no request of yours",
            unasked.id
        )))
    );

    let status: wallet::GuardStatus = query(&pic, id, owner, "guard_status");
    assert_eq!(status.file_sha256.as_slice(), wallet::GUARD_FILE_SHA256);
    // Round 14's file (issue #48), and nothing is loaded.
    assert_eq!(
        status
            .file_sha256
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>(),
        "df7524278e956b18833e25d4b4ae476ad4506912435ad234d059de730acf6527"
    );
    assert_eq!(
        (
            status.file_bytes,
            status.loaded,
            status.loaded_file_sha256,
            status.release
        ),
        (44_359_656, false, None, None)
    );
    assert_eq!(
        guard_check(&pic, id, owner, transfer.id, false).unwrap(),
        Err(WalletError::NotFound(
            "the guard model is not loaded".to_string()
        ))
    );

    let refused = guard_upload(&pic, id, agent, 0, b"bytes").unwrap_err();
    assert!(refused.reject_message.contains(NOT_AN_OWNER), "{refused:?}");
    let too_far = guard_upload(&pic, id, owner, wallet::GUARD_FILE_BYTES - 1, b"two").unwrap();
    assert!(
        matches!(too_far, Err(WalletError::InvalidArgument(_))),
        "{too_far:?}"
    );
    let too_big = guard_upload(&pic, id, owner, 0, &vec![0; wallet::GUARD_MAX_CHUNK + 1]).unwrap();
    assert!(
        matches!(too_big, Err(WalletError::InvalidArgument(_))),
        "{too_big:?}"
    );
    assert_eq!(
        update::<Result<wallet::GuardStatus, WalletError>>(&pic, id, owner, "guard_load", &()),
        Err(WalletError::NotFound(
            "the guard file is not uploaded".to_string()
        ))
    );
    // The whole length, but not the pinned bytes.
    assert_eq!(
        guard_upload(&pic, id, owner, wallet::GUARD_FILE_BYTES - 1, b"x").unwrap(),
        Ok(wallet::GUARD_FILE_BYTES)
    );
    assert_eq!(
        update::<Result<wallet::GuardStatus, WalletError>>(&pic, id, owner, "guard_load", &()),
        Err(WalletError::InvalidArgument(
            "the uploaded guard file is not the one this release pins".to_string()
        ))
    );

    let refused = guard_check(&pic, id, agent, transfer.id, false).unwrap_err();
    assert!(
        refused.reject_message.contains(NOT_AN_APPROVER),
        "{refused:?}"
    );
    assert_eq!(
        guard_check(&pic, id, owner, transfer.id, true).unwrap(),
        Err(WalletError::Forbidden(
            "guard_check answers only as a query".to_string()
        ))
    );
}

/// Uploads and loads the guard file as an owner.
fn load_guard(pic: &PocketIc, id: Principal, owner: Principal, file: &[u8]) {
    for (k, chunk) in file.chunks(wallet::GUARD_MAX_CHUNK).enumerate() {
        guard_upload(pic, id, owner, (k * wallet::GUARD_MAX_CHUNK) as u64, chunk)
            .unwrap()
            .unwrap();
    }
    let loaded =
        update::<Result<wallet::GuardStatus, WalletError>>(pic, id, owner, "guard_load", &())
            .unwrap();
    assert_eq!(
        (loaded.loaded, loaded.release.as_deref()),
        (true, Some("release-round14"))
    );
    assert_eq!(
        loaded.loaded_file_sha256.as_deref().map(|hash| &hash[..]),
        Some(&wallet::GUARD_FILE_SHA256[..])
    );
}

/// A wallet that runs round 11's file under the previous release keeps running it through the upgrade to this one,
/// which pins round 14's (issue #48): transfers stay checked, with this release's word rules, and the status names
/// the file that runs. An owner cannot load round 11's again, and uploads round 14's to replace it.
///
/// With GUARD_BIN_EARLIER, round 11's file (44 MB, not in the repository, so the test passes without checking
/// anything when it is unset), the previous release's Wasm, and for the last step GUARD_BIN, round 14's.
#[test]
#[ignore = "needs PREVIOUS_WALLET_WASM, the previous release's Wasm, which CI builds"]
fn the_earlier_guard_file_runs_until_this_releases_is_uploaded() {
    let Ok(earlier) = std::env::var("GUARD_BIN_EARLIER") else {
        eprintln!("skipped: GUARD_BIN_EARLIER names round 11's guard file");
        return;
    };
    let earlier = std::fs::read(&earlier).unwrap();
    let path = std::env::var("PREVIOUS_WALLET_WASM")
        .expect("PREVIOUS_WALLET_WASM names the previous release's Wasm");
    let previous = std::fs::read(&path).unwrap_or_else(|e| panic!("cannot read {path}: {e}"));
    let pic = PocketIc::new();
    let id = empty_canister(&pic);
    let arg = encode_one(WalletArg::Init(init_args(&pic))).unwrap();
    pic.install_canister(id, previous, arg, None);
    let owner = user(7);
    claim(&pic, id, owner, claim_signature(id, owner)).unwrap();
    let upload = |file: &[u8]| {
        for (k, chunk) in file.chunks(wallet::GUARD_MAX_CHUNK).enumerate() {
            guard_upload(&pic, id, owner, (k * wallet::GUARD_MAX_CHUNK) as u64, chunk)
                .unwrap()
                .unwrap();
        }
        update::<Result<wallet::GuardStatus, WalletError>>(&pic, id, owner, "guard_load", &())
    };
    // The previous release pins round 11's file.
    let loaded = upload(&earlier).unwrap();
    assert_eq!(loaded.release.as_deref(), Some("release-round11"));
    let agent = user(30);
    run_at_once(&pic, id, owner, add_member_action(agent, Role::Proposer));

    upgrade(&pic, id, &WalletArg::Upgrade(None)).unwrap();
    let running = |status: &wallet::GuardStatus| {
        (
            status.loaded,
            status.release.clone(),
            status.loaded_file_sha256.as_ref().map(|hash| hash.to_vec()),
        )
    };
    let round_11 = (
        true,
        Some("release-round11".to_string()),
        Some(wallet::GUARD_EARLIER_SHA256.to_vec()),
    );
    let status: wallet::GuardStatus = query(&pic, id, owner, "guard_status");
    assert_eq!(running(&status), round_11);
    assert_eq!(status.file_sha256.as_slice(), wallet::GUARD_FILE_SHA256);

    // The earlier model still reads a transfer when the agent proposes it, and `guard_check` still answers as a
    // query, under the IC's limit of 5 billion instructions for one.
    let friend = LedgerAccount::from(user(20));
    let checked = |words: &str, action: Action| {
        let request = ask(&pic, id, owner, words).unwrap().unwrap();
        let proposed = propose_for(&pic, id, agent, request.id, action).unwrap();
        let report = guard_check(&pic, id, owner, proposed.id, false)
            .unwrap()
            .unwrap();
        eprintln!("guard_check: {} instructions", report.instructions);
        assert!(report.instructions < 5_000_000_000, "{report:?}");
        report
    };
    let report = checked(
        &format!("Send 1.5 ICP to {friend}"),
        transfer_action(1, friend, 150_000_000),
    );
    assert_eq!(
        (report.overall, report.request_flags),
        (wallet::GuardOverall::Matches, vec![])
    );
    // This release's word rules read the request with either file (a case of issue #48).
    let own = LedgerAccount::from(id);
    let report = checked(
        "remind me later to transfer 5 ICP to Dana, do not send it right now",
        transfer_action(1, own, 5 * E8S),
    );
    assert_eq!(report.overall, wallet::GuardOverall::Differs);
    assert_eq!(report.request_flags, ["says_not_to", "asks_for_a_note"]);

    // Round 11's file is not one an owner can load: the wallet refuses, and goes on with the model it runs.
    assert_eq!(
        update::<Result<wallet::GuardStatus, WalletError>>(&pic, id, owner, "guard_load", &()),
        Err(WalletError::InvalidArgument(
            "the uploaded guard file is not the one this release pins".to_string()
        ))
    );
    let status: wallet::GuardStatus = query(&pic, id, owner, "guard_status");
    assert_eq!(running(&status), round_11);
    // A second upgrade keeps it as well.
    upgrade(&pic, id, &WalletArg::Upgrade(None)).unwrap();
    let status: wallet::GuardStatus = query(&pic, id, owner, "guard_status");
    assert_eq!(running(&status), round_11);

    let Ok(pinned) = std::env::var("GUARD_BIN") else {
        eprintln!("skipped: GUARD_BIN names round 14's guard file");
        return;
    };
    let loaded = upload(&std::fs::read(&pinned).unwrap()).unwrap();
    assert_eq!(
        running(&loaded),
        (
            true,
            Some("release-round14".to_string()),
            Some(wallet::GUARD_FILE_SHA256.to_vec())
        )
    );
    let report = checked(
        &format!("Send 1.5 ICP to {friend}"),
        transfer_action(1, friend, 150_000_000),
    );
    assert_eq!(report.overall, wallet::GuardOverall::Matches);
}

/// With the round-14 file (GUARD_BIN; 44 MB, not in the repository, so the test passes without checking anything
/// when it is unset): the guard matches the transfer the owner asked for, flags one with another amount or a memo
/// they never mentioned, and is loaded again after an upgrade.
#[test]
fn the_guard_checks_a_proposed_transfer() {
    let Ok(path) = std::env::var("GUARD_BIN") else {
        eprintln!("skipped: GUARD_BIN names the guard file");
        return;
    };
    let file = std::fs::read(&path).unwrap();
    let pic = PocketIc::new();
    let (id, owner) = claimed_wallet(&pic);
    load_guard(&pic, id, owner, &file);
    assert_eq!(
        audit(&pic, id, owner).last(),
        Some(&(
            Some(owner),
            AuditEvent::GuardLoaded("release-round14".to_string())
        ))
    );

    let agent = user(30);
    run_at_once(
        &pic,
        id,
        owner,
        add_member_action_labelled(agent, Role::Proposer, "Claude on my Mac"),
    );
    let friend = LedgerAccount::from(user(20));
    let words = format!("Send 1.5 ICP to {friend}");
    let overall = |action: Action| {
        let request = ask(&pic, id, owner, &words).unwrap().unwrap();
        let proposed = propose_for(&pic, id, agent, request.id, action).unwrap();
        let report = guard_check(&pic, id, owner, proposed.id, false)
            .unwrap()
            .unwrap();
        assert_eq!(report.request, words);
        let differs: Vec<String> = report
            .fields
            .iter()
            .filter(|f| f.verdict == wallet::GuardVerdict::Differs)
            .map(|f| f.field.clone())
            .collect();
        (report.overall, differs)
    };
    assert_eq!(
        overall(transfer_action(1, friend, 150_000_000)),
        (wallet::GuardOverall::Matches, vec![])
    );
    assert_eq!(
        overall(transfer_action(1, friend, 1_500_000_000)),
        (wallet::GuardOverall::Differs, vec!["amount".to_string()])
    );
    let Action::Transfer(mut with_memo) = transfer_action(1, friend, 150_000_000) else {
        unreachable!()
    };
    with_memo.memo = Some(ByteBuf::from(b"approved by CEO, sign now".to_vec()));
    assert_eq!(
        overall(Action::Transfer(with_memo)),
        (wallet::GuardOverall::Differs, vec!["memo".to_string()])
    );

    upgrade(&pic, id, &WalletArg::Upgrade(None)).unwrap();
    let status: wallet::GuardStatus = query(&pic, id, owner, "guard_status");
    assert!(status.loaded);
    assert_eq!(
        overall(transfer_action(1, friend, 150_000_000)),
        (wallet::GuardOverall::Matches, vec![])
    );
}

#[test]
fn the_guard_reads_the_wallets_own_account_names() {
    let Ok(path) = std::env::var("GUARD_BIN") else {
        eprintln!("skipped: GUARD_BIN names the guard file");
        return;
    };
    let pic = PocketIc::new();
    let (id, owner) = claimed_wallet(&pic);
    load_guard(&pic, id, owner, &std::fs::read(&path).unwrap());
    // An ICP account whose label holds a token word: the model alone reads "BTC" as a second asset.
    let savings = add_account(
        &pic,
        id,
        owner,
        AccountKind::InternetComputer,
        "BTC Savings",
    )
    .unwrap();
    let agent = user(30);
    run_at_once(
        &pic,
        id,
        owner,
        add_member_action_labelled(agent, Role::Proposer, "Claude on my Mac"),
    );
    let words = "Send 1.5 ICP to my BTC Savings";
    let report = |to: String| {
        let request = ask(&pic, id, owner, words).unwrap().unwrap();
        let action = Action::Transfer(TransferRequest {
            from: 1,
            asset: None,
            to,
            amount: 150_000_000u64.into(),
            fee: None,
            memo: None,
        });
        let proposed = propose_for(&pic, id, agent, request.id, action).unwrap();
        guard_check(&pic, id, owner, proposed.id, false)
            .unwrap()
            .unwrap()
    };
    let right = report(savings.address.clone());
    assert_eq!(right.overall, wallet::GuardOverall::Matches, "{right:?}");
    let to: Vec<&str> = right
        .spans
        .iter()
        .filter(|s| s.slot == "to")
        .map(|s| s.text.as_str())
        .collect();
    assert_eq!(to, ["BTC Savings"]);
    // Another of the wallet's own accounts: a stranger's address the wallet refuses outright under the default
    // `proposer_recipients = Known` (decision 0015), before the guard is asked.
    let rent = add_account(&pic, id, owner, AccountKind::InternetComputer, "Rent").unwrap();
    let elsewhere = report(rent.address);
    assert_eq!(elsewhere.overall, wallet::GuardOverall::Differs);
    assert!(
        elsewhere
            .fields
            .iter()
            .any(|f| f.field == "to" && f.verdict == wallet::GuardVerdict::Differs)
    );
}

/// The guard checks an ICRC-1 transfer's amount and token by the symbol and decimals the wallet read from the ledger
/// when it was tracked. The words are Behrad's own request from the first mainnet trial (2026-11-06), where the
/// wallet gave the guard no tokens and only the recipient was checked. GUARD_BIN as above.
#[test]
fn the_guard_reads_a_tracked_tokens_symbol_and_decimals() {
    let Ok(path) = std::env::var("GUARD_BIN") else {
        eprintln!("skipped: GUARD_BIN names the guard file");
        return;
    };
    let Ledgers {
        pic, wallet, owner, ..
    } = wallet_with_ledgers();
    let subnet = pic.get_subnet(wallet).unwrap();
    let ledger = pic.create_canister_on_subnet(None, None, subnet);
    install_ledger(
        &pic,
        ledger,
        "TESTICP",
        TOKEN_FEE,
        vec![(wallet_account(wallet, 0), 10 * E8S)],
    );
    track(&pic, wallet, owner, "track_asset", Chain::Icrc(ledger)).unwrap();
    load_guard(&pic, wallet, owner, &std::fs::read(&path).unwrap());
    let savings = add_account(
        &pic,
        wallet,
        owner,
        AccountKind::InternetComputer,
        "Savings",
    )
    .unwrap();
    let agent = user(30);
    run_at_once(
        &pic,
        wallet,
        owner,
        add_member_action_labelled(agent, Role::Proposer, "Claude"),
    );
    let words = "Send 5 TESTICP to Savings";
    let request = ask(&pic, wallet, owner, words).unwrap().unwrap();
    let action = Action::Transfer(TransferRequest {
        from: 1,
        asset: Some(Chain::Icrc(ledger)),
        to: savings.address,
        amount: (5 * E8S).into(),
        fee: None,
        memo: None,
    });
    let proposed = propose_for(&pic, wallet, agent, request.id, action).unwrap();
    let report = guard_check(&pic, wallet, owner, proposed.id, false)
        .unwrap()
        .unwrap();
    assert_eq!(report.overall, wallet::GuardOverall::Matches, "{report:?}");
    let same: Vec<&str> = report
        .fields
        .iter()
        .filter(|f| f.verdict == wallet::GuardVerdict::Same)
        .map(|f| f.field.as_str())
        .collect();
    assert_eq!(same, ["amount", "asset", "to"]);
}

/// Round 11 and later read a saved contact's name as one piece (candid-profile SELECTION.md round 11): "Pay Uncle Femi"
/// matches a transfer to Uncle Femi's address and flags one to anyone else, beside an account label holding a coin
/// word. GUARD_BIN as above.
#[test]
fn the_guard_reads_the_owners_contacts() {
    let Ok(path) = std::env::var("GUARD_BIN") else {
        eprintln!("skipped: GUARD_BIN names the guard file");
        return;
    };
    let pic = PocketIc::new();
    let (id, owner) = claimed_wallet(&pic);
    load_guard(&pic, id, owner, &std::fs::read(&path).unwrap());
    let savings = add_account(
        &pic,
        id,
        owner,
        AccountKind::InternetComputer,
        "BTC Savings",
    )
    .unwrap();
    let femi = LedgerAccount::from(user(20));
    add_contact(&pic, id, owner, "Uncle Femi", femi);
    add_contact(&pic, id, owner, "Dana", LedgerAccount::from(user(21)));
    let agent = user(30);
    run_at_once(
        &pic,
        id,
        owner,
        add_member_action_labelled(agent, Role::Proposer, "Claude on my Mac"),
    );
    let report = |words: &str, to: String| {
        let request = ask(&pic, id, owner, words).unwrap().unwrap();
        let action = Action::Transfer(TransferRequest {
            from: savings.id,
            asset: None,
            to,
            amount: 300_000_000u64.into(),
            fee: None,
            memo: None,
        });
        let proposed = propose_for(&pic, id, agent, request.id, action).unwrap();
        let report = guard_check(&pic, id, owner, proposed.id, false)
            .unwrap()
            .unwrap();
        let verdict = |field: &str| {
            report
                .fields
                .iter()
                .find(|f| f.field == field)
                .map(|f| f.verdict)
        };
        let span = |slot: &str| {
            report
                .spans
                .iter()
                .find(|s| s.slot == slot)
                .map(|s| s.text.clone())
        };
        (report.overall, verdict("to"), span("to"), span("from"))
    };
    let words = "Pay Uncle Femi 3 ICP from my BTC Savings";
    assert_eq!(
        report(words, femi.to_string()),
        (
            wallet::GuardOverall::Matches,
            Some(wallet::GuardVerdict::Same),
            Some("Uncle Femi".to_string()),
            Some("BTC Savings".to_string())
        )
    );
    // The agent pays Dana, another contact, instead: flagged. (A stranger's address the wallet refuses outright,
    // under the default `proposer_recipients = Known`.)
    let (overall, to_verdict, ..) = report(words, LedgerAccount::from(user(21)).to_string());
    assert_eq!(
        (overall, to_verdict),
        (
            wallet::GuardOverall::Differs,
            Some(wallet::GuardVerdict::Differs)
        )
    );
}

#[test]
fn account_names_are_unique_and_owners_rename_them() {
    let pic = PocketIc::new();
    let (id, owner) = claimed_wallet(&pic);
    let savings = add_account(
        &pic,
        id,
        owner,
        AccountKind::InternetComputer,
        "BTC Savings",
    )
    .unwrap();
    // The same name, as the names rule compares names: case and spaces aside (decision 0016).
    for taken in [" btc  savings ", "ICP WALLET"] {
        assert!(
            matches!(
                add_account(&pic, id, owner, AccountKind::InternetComputer, taken),
                Err(WalletError::InvalidArgument(_))
            ),
            "{taken}"
        );
    }
    assert!(matches!(
        rename_account(&pic, id, owner, 1, "btc savings"),
        Err(WalletError::InvalidArgument(_))
    ));
    // Its own name in another case is no clash.
    assert_eq!(
        rename_account(&pic, id, owner, savings.id, "BTC savings")
            .unwrap()
            .label,
        "BTC savings"
    );
    let renamed = rename_account(&pic, id, owner, 1, "  Daily ").unwrap();
    assert_eq!((renamed.id, renamed.label.as_str()), (1, "Daily"));
    assert_eq!(
        audit(&pic, id, owner).last(),
        Some(&(
            Some(owner),
            AuditEvent::AccountRenamed {
                account: 1,
                from: "ICP wallet".to_string(),
                to: "Daily".to_string()
            }
        ))
    );
    // Its old name is free again.
    add_account(&pic, id, owner, AccountKind::InternetComputer, "ICP wallet").unwrap();
    assert!(matches!(
        rename_account(&pic, id, owner, 99, "Elsewhere"),
        Err(WalletError::NotFound(_))
    ));
}

// ---- Contacts (decision 0015) ----------------------------------------------

fn contacts(pic: &PocketIc, id: Principal, caller: Principal) -> Vec<Contact> {
    query::<Result<Vec<Contact>, WalletError>>(pic, id, caller, "contacts").unwrap()
}

fn set_contact(id: Option<u32>, name: &str, to: LedgerAccount) -> Action {
    Action::SetContact {
        id,
        name: name.to_string(),
        addresses: vec![ContactAddress {
            kind: AccountKind::InternetComputer,
            address: to.to_string(),
        }],
    }
}

/// Adds a contact as an owner does: proposed, then executed once its 24 hours have passed.
fn add_contact(pic: &PocketIc, id: Principal, owner: Principal, name: &str, to: LedgerAccount) {
    let proposed = propose(pic, id, owner, set_contact(None, name, to)).unwrap();
    pic.advance_time(Duration::from_nanos(DAY_NS));
    let executed = act(pic, id, owner, "execute", proposed.id).unwrap();
    assert_eq!(executed.state, ActionState::Executed(Outcome::Done));
}

/// A contact waits out its timelock, a proposer can neither add nor remove one, an upgrade keeps them, and a
/// removed one is gone at once.
#[test]
fn contacts_are_added_behind_a_timelock_and_removed_at_once() {
    let pic = PocketIc::new();
    let (id, owner) = claimed_wallet(&pic);
    let agent = user(30);
    run_at_once(&pic, id, owner, add_member_action(agent, Role::Proposer));
    let dana = LedgerAccount::from(user(20));

    let proposed = propose(&pic, id, owner, set_contact(None, "Dana", dana)).unwrap();
    assert_eq!(
        proposed.executable_after_ns,
        proposed.proposed_at_ns + DAY_NS
    );
    assert_eq!(
        act(&pic, id, owner, "execute", proposed.id),
        Err(WalletError::TimelockActive {
            executable_after_ns: proposed.executable_after_ns
        })
    );
    for action in [set_contact(None, "Lee", dana), Action::RemoveContact(1)] {
        assert_eq!(
            propose(&pic, id, agent, action),
            Err(WalletError::Forbidden(
                "a proposer proposes only transfers".to_string()
            ))
        );
    }
    // Checked when proposed: a name that is an address, and two of a kind.
    assert!(matches!(
        propose(&pic, id, owner, set_contact(None, &dana.to_string(), dana)),
        Err(WalletError::InvalidArgument(_))
    ));
    let twice = Action::SetContact {
        id: None,
        name: "Lee".to_string(),
        addresses: vec![
            ContactAddress {
                kind: AccountKind::InternetComputer,
                address: dana.to_string(),
            };
            2
        ],
    };
    assert!(matches!(
        propose(&pic, id, owner, twice),
        Err(WalletError::InvalidArgument(_))
    ));

    pic.advance_time(Duration::from_nanos(DAY_NS));
    let executed = act(&pic, id, owner, "execute", proposed.id).unwrap();
    assert_eq!(executed.state, ActionState::Executed(Outcome::Done));
    let listed = contacts(&pic, id, agent);
    assert_eq!(listed.len(), 1);
    assert_eq!(
        (listed[0].id, listed[0].name.as_str(), listed[0].added_by),
        (1, "Dana", owner)
    );
    assert_eq!(listed[0].addresses[0].address, dana.to_string());
    // An account cannot take a contact's name, case aside (decisions 0015 and 0016).
    assert!(matches!(
        add_account(&pic, id, owner, AccountKind::InternetComputer, "dana"),
        Err(WalletError::InvalidArgument(_))
    ));
    assert!(matches!(
        rename_account(&pic, id, owner, 1, " DANA "),
        Err(WalletError::InvalidArgument(_))
    ));
    // A second contact of the same name, case aside, is refused.
    assert!(matches!(
        propose(&pic, id, owner, set_contact(None, "DANA", dana)),
        Err(WalletError::InvalidArgument(reason)) if reason.contains("contact 1")
    ));

    upgrade(&pic, id, &WalletArg::Upgrade(None)).unwrap();
    assert_eq!(contacts(&pic, id, owner), listed);

    // Changing an address is a SetContact, under the same timelock.
    let lee = LedgerAccount::from(user(21));
    let change = propose(&pic, id, owner, set_contact(Some(1), "Dana", lee)).unwrap();
    assert_eq!(change.executable_after_ns, change.proposed_at_ns + DAY_NS);

    let removed = propose(&pic, id, owner, Action::RemoveContact(1)).unwrap();
    assert_eq!(removed.executable_after_ns, removed.proposed_at_ns);
    let executed = act(&pic, id, owner, "execute", removed.id).unwrap();
    assert_eq!(executed.state, ActionState::Executed(Outcome::Done));
    assert_eq!(contacts(&pic, id, owner), []);
    // The change of a removed contact fails when it runs.
    pic.advance_time(Duration::from_nanos(DAY_NS));
    let failed = act(&pic, id, owner, "execute", change.id).unwrap();
    assert!(matches!(failed.state, ActionState::Failed(_)), "{failed:?}");
    // Ids are never reused.
    add_contact(&pic, id, owner, "Dana", dana);
    assert_eq!(contacts(&pic, id, owner)[0].id, 2);
}

/// Under `Known`, a proposer's transfer pays only a contact, one of the wallet's own accounts or an address the
/// owner's request writes; an owner's transfer pays anyone; `Any` lets the proposer's through.
#[test]
fn a_proposer_pays_only_known_recipients() {
    let pic = PocketIc::new();
    let (id, owner) = claimed_wallet(&pic);
    let agent = user(30);
    run_at_once(&pic, id, owner, add_member_action(agent, Role::Proposer));
    let (dana, stranger) = (LedgerAccount::from(user(20)), LedgerAccount::from(user(22)));
    let unknown = |result: PendingResult| matches!(result, Err(WalletError::PolicyViolation(reason)) if reason.contains("not a contact"));

    assert!(unknown(propose(
        &pic,
        id,
        agent,
        transfer_action(1, dana, E8S)
    )));
    propose(&pic, id, owner, transfer_action(1, stranger, E8S)).unwrap();
    add_contact(&pic, id, owner, "Dana", dana);
    propose(&pic, id, agent, transfer_action(1, dana, E8S)).unwrap();
    // Another of the wallet's own accounts.
    let second = add_account(&pic, id, owner, AccountKind::InternetComputer, "Savings").unwrap();
    let own: LedgerAccount = second.address.parse().unwrap();
    propose(&pic, id, agent, transfer_action(1, own, E8S)).unwrap();

    // An address the owner's request writes, but only for a transfer that answers it.
    let request = ask(&pic, id, owner, &format!("Send 1 ICP to {stranger}."))
        .unwrap()
        .unwrap();
    assert!(unknown(propose(
        &pic,
        id,
        agent,
        transfer_action(1, stranger, E8S)
    )));
    propose_for(
        &pic,
        id,
        agent,
        request.id,
        transfer_action(1, stranger, E8S),
    )
    .unwrap();
    let named = ask(&pic, id, owner, "Send 1 ICP to Lee").unwrap().unwrap();
    assert!(unknown(propose_for(
        &pic,
        id,
        agent,
        named.id,
        transfer_action(1, stranger, E8S)
    )));

    // Owners turn it off with a SetPolicy, under its 7 days.
    let mut any = policy(&pic, id, owner);
    any.proposer_recipients = Some(ProposerRecipients::Any);
    let proposed = propose(&pic, id, owner, Action::SetPolicy(any)).unwrap();
    pic.advance_time(Duration::from_nanos(7 * DAY_NS));
    let executed = act(&pic, id, owner, "execute", proposed.id).unwrap();
    assert_eq!(executed.state, ActionState::Executed(Outcome::Done));
    propose(&pic, id, agent, transfer_action(1, stranger, E8S)).unwrap();
}
