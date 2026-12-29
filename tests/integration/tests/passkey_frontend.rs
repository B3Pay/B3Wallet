//! Decision 0018 in PocketIC: what an operator, an uploader and a hostile
//! frontend cannot do, the passkey claim, `approve_shown`, and the wallet's
//! frontend canister, which it installs, lets uploaders into, and resets.
//! Build the wallet first:
//! `cargo build -p wallet --target wasm32-unknown-unknown --release`.

use candid::utils::ArgumentEncoder;
use candid::{CandidType, Deserialize, Principal, decode_one, encode_args, encode_one};
use ed25519_dalek::{Signer, SigningKey};
use pocket_ic::CanisterSettings;
use pocket_ic::{PocketIc, RejectCode};
use serde_bytes::ByteBuf;
use wallet::{
    AccountKind, Action, ActionId, ActionKind, ActionState, AddAccountArgs, Approval, Asked,
    AuditEntry, AuditEvent, AuditRequest, ClaimArgs, DailyLimit, Frontend, InitArgs, Member,
    NOT_A_MEMBER, NOT_A_RUNNER, NOT_AN_APPROVER, NOT_AN_OWNER, Outcome, OwnerClaim, Passkey,
    Pending, Policy, ProposerRecipients, Request, Role, TransferRequest, UpgradeArgs, Waiting,
    WalletArg, WalletError,
};

const HOUR_NS: u64 = 60 * 60 * 1_000_000_000;
const DAY_NS: u64 = 24 * HOUR_NS;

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

fn claim_key() -> SigningKey {
    SigningKey::from_bytes(&[1; 32])
}

fn user(seed: u8) -> Principal {
    Principal::self_authenticating([seed; 32])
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

fn principal_of(passkey: &Passkey) -> Principal {
    Principal::self_authenticating(&passkey.public_key)
}

fn update<T: for<'de> Deserialize<'de> + CandidType>(
    pic: &PocketIc,
    id: Principal,
    caller: Principal,
    method: &str,
    args: impl ArgumentEncoder,
) -> T {
    let reply = pic
        .update_call(id, caller, method, encode_args(args).unwrap())
        .unwrap_or_else(|reject| panic!("{method} was rejected: {reject:?}"));
    decode_one(&reply).unwrap()
}

/// The guard's refusal of a call, which rejects it before its arguments
/// are read.
fn refused(
    pic: &PocketIc,
    id: Principal,
    caller: Principal,
    method: &str,
    args: impl ArgumentEncoder,
) -> String {
    let reject = pic
        .update_call(id, caller, method, encode_args(args).unwrap())
        .expect_err(method);
    assert_eq!(reject.reject_code, RejectCode::CanisterReject, "{method}");
    reject.reject_message
}

fn query<T: for<'de> Deserialize<'de> + CandidType>(
    pic: &PocketIc,
    id: Principal,
    caller: Principal,
    method: &str,
    args: impl ArgumentEncoder,
) -> T {
    let reply = pic
        .query_call(id, caller, method, encode_args(args).unwrap())
        .unwrap_or_else(|reject| panic!("{method} was rejected: {reject:?}"));
    decode_one(&reply).unwrap()
}

type PendingResult = Result<Pending, WalletError>;

/// A wallet and its frontend canister, which only the wallet controls, as
/// try-local.sh makes them; the wallet installs certified-assets there.
struct Setup {
    pic: PocketIc,
    wallet: Principal,
    frontend: Principal,
    /// The first owner, a passkey.
    owner: Principal,
}

fn setup() -> Setup {
    let pic = PocketIc::new();
    let wallet = pic.create_canister();
    pic.add_cycles(wallet, 20_000_000_000_000);
    let frontend = pic.create_canister_with_settings(
        None,
        Some(CanisterSettings {
            controllers: Some(vec![wallet]),
            ..CanisterSettings::default()
        }),
    );
    pic.add_cycles(frontend, 5_000_000_000_000);
    let init = InitArgs {
        claim_public_key: ByteBuf::from(claim_key().verifying_key().to_bytes().to_vec()),
        claim_expires_at_ns: pic.get_time().as_nanos_since_unix_epoch() + DAY_NS,
        release_channel: Principal::from_text("rrkah-fqaaa-aaaaa-aaaaq-cai").unwrap(),
        release_signers: vec![ByteBuf::from(
            SigningKey::from_bytes(&[2; 32])
                .verifying_key()
                .to_bytes()
                .to_vec(),
        )],
        release_threshold: 1,
        factory: None,
        bitcoin_network: None,
        frontend: Some(frontend),
    };
    pic.install_canister(
        wallet,
        wasm(),
        encode_one(WalletArg::Init(init)).unwrap(),
        None,
    );
    let key = passkey(7);
    let owner = principal_of(&key);
    let signature = claim_key().sign(wallet::claim_message(wallet, owner).as_bytes());
    let claimed: Result<Member, WalletError> = update(
        &pic,
        wallet,
        owner,
        "claim",
        (ClaimArgs {
            signature: ByteBuf::from(signature.to_bytes().to_vec()),
            passkey: Some(key),
        },),
    );
    assert_eq!(claimed.unwrap().role, Role::Owner);
    let setup = Setup {
        pic,
        wallet,
        frontend,
        owner,
    };
    setup.settle();
    setup
}

impl Setup {
    /// Lets the timer and the calls it starts run.
    fn settle(&self) {
        for _ in 0..30 {
            self.pic.advance_time(std::time::Duration::from_secs(1));
            self.pic.tick();
        }
    }

    fn propose(&self, caller: Principal, action: Action) -> PendingResult {
        update(&self.pic, self.wallet, caller, "propose", (action,))
    }

    fn act(&self, caller: Principal, method: &str, id: ActionId) -> PendingResult {
        update(&self.pic, self.wallet, caller, method, (id,))
    }

    /// What the wallet's page reads, in its one call, as `caller`.
    fn waiting(&self, caller: Principal) -> Waiting {
        let waiting: Result<Waiting, WalletError> =
            query(&self.pic, self.wallet, caller, "waiting", ());
        waiting.unwrap()
    }

    /// Open action `id` as the wallet's page shows it to the owner.
    fn shown(&self, id: ActionId) -> Approval {
        self.waiting(self.owner)
            .approvals
            .into_iter()
            .find(|approval| approval.id == id)
            .expect("the action is open")
    }

    /// Approves `id` as the owner's passkey, having been shown `shown`.
    fn approve_shown(&self, id: ActionId, shown: [u8; 32]) -> PendingResult {
        update(
            &self.pic,
            self.wallet,
            self.owner,
            "approve_shown",
            (id, ByteBuf::from(shown.to_vec())),
        )
    }

    /// The owner's passkey approves on the wallet's page: it reads the words,
    /// the request and what the guard said, and approves those.
    fn approve_on_page(&self, id: ActionId) -> PendingResult {
        self.approve_shown(id, hash_of(&self.shown(id)))
    }

    /// The owner writes a request on the wallet's page.
    fn ask(&self, text: &str) -> Request {
        let asked: Result<Request, WalletError> =
            update(&self.pic, self.wallet, self.owner, "ask", (text,));
        asked.unwrap()
    }

    fn propose_for(&self, caller: Principal, request: u64, action: Action) -> PendingResult {
        update(
            &self.pic,
            self.wallet,
            caller,
            "propose_for",
            (request, action),
        )
    }

    /// `principal` becomes the owner's agent, a proposer.
    fn agent(&self, principal: Principal, label: &str) -> Principal {
        let add = Action::AddMember {
            id: principal,
            role: Role::Proposer,
            label: label.to_string(),
            passkey: None,
        };
        let id = self.propose(self.owner, add).unwrap().id;
        assert_eq!(self.approve_on_page(id).unwrap().state, ActionState::Ready);
        let ran = self.act(self.owner, "execute", id).unwrap();
        assert_eq!(ran.state, ActionState::Executed(Outcome::Done));
        principal
    }

    /// The whole log, oldest first, as who did what.
    fn audit(&self) -> Vec<(Option<Principal>, AuditEvent)> {
        let entries: Result<Vec<AuditEntry>, WalletError> = query(
            &self.pic,
            self.wallet,
            self.owner,
            "audit_log",
            (AuditRequest {
                before_seq: None,
                limit: 100,
            },),
        );
        let mut entries = entries.unwrap();
        entries.reverse();
        entries
            .into_iter()
            .map(|entry| (entry.by, entry.event))
            .collect()
    }

    /// `principal` joins as an operator: it asks, the owner approves on the
    /// wallet's page, and it runs its own request.
    fn operator(&self, principal: Principal) -> Principal {
        let asked: PendingResult = update(
            &self.pic,
            self.wallet,
            principal,
            "request_join",
            ("Frontend".to_string(), Some(Role::Operator)),
        );
        let id = asked.unwrap().id;
        assert_eq!(self.approve_on_page(id).unwrap().state, ActionState::Ready);
        let ran = self.act(principal, "execute", id).unwrap();
        assert_eq!(ran.state, ActionState::Executed(Outcome::Done));
        principal
    }

    fn frontend_state(&self) -> Frontend {
        let state: Result<Frontend, WalletError> =
            query(&self.pic, self.wallet, self.owner, "frontend", ());
        state.unwrap()
    }

    /// Writes one file to the frontend as `sender`, the way an uploader's
    /// sync does: a session, the file's bytes, and the operations that keep
    /// them at `key`.
    fn put(&self, sender: Principal, key: &str, content_type: &str, page: &[u8]) {
        let started: StartSync = update(&self.pic, self.frontend, sender, "start_sync", ());
        let StartSync::Started { session_id } = started else {
            panic!("{started:?}")
        };
        #[derive(CandidType)]
        struct Chunks {
            session_id: u64,
            chunks: Vec<ByteBuf>,
        }
        let ids: Vec<u64> = update(
            &self.pic,
            self.frontend,
            sender,
            "upload_chunks",
            (Chunks {
                session_id,
                chunks: vec![ByteBuf::from(page.to_vec())],
            },),
        );
        #[derive(CandidType)]
        enum Encoding {
            Identity,
        }
        #[derive(CandidType)]
        struct Create {
            key: String,
            content_type: String,
            headers: Vec<(String, String)>,
        }
        #[derive(CandidType)]
        struct Content {
            key: String,
            encoding: Encoding,
            chunk_ids: Vec<u64>,
            sha256: ByteBuf,
            chunk_sha256: Vec<ByteBuf>,
        }
        #[derive(CandidType)]
        enum Operation {
            CreateAsset(Create),
            SetAssetContent(Content),
        }
        #[derive(CandidType)]
        struct Execute {
            session_id: u64,
            operations: Vec<Operation>,
            is_final: bool,
        }
        use sha2::Digest as _;
        let sha = ByteBuf::from(sha2::Sha256::digest(page).to_vec());
        let _: Option<ByteBuf> = update(
            &self.pic,
            self.frontend,
            sender,
            "execute_operations",
            (Execute {
                session_id,
                operations: vec![
                    Operation::CreateAsset(Create {
                        key: key.to_string(),
                        content_type: content_type.to_string(),
                        headers: vec![],
                    }),
                    Operation::SetAssetContent(Content {
                        key: key.to_string(),
                        encoding: Encoding::Identity,
                        chunk_ids: ids,
                        sha256: sha.clone(),
                        chunk_sha256: vec![sha],
                    }),
                ],
                is_final: true,
            },),
        );
    }

    /// What the frontend serves at `path`: its status and body.
    fn get(&self, path: &str) -> (u16, Vec<u8>) {
        let (code, _, body) = self.get_with_headers(path);
        (code, body)
    }

    /// The same, with the headers the frontend sends.
    fn get_with_headers(&self, path: &str) -> (u16, Vec<(String, String)>, Vec<u8>) {
        #[derive(CandidType)]
        struct Request {
            method: String,
            url: String,
            headers: Vec<(String, String)>,
            body: ByteBuf,
            certificate_version: Option<u16>,
        }
        #[derive(Deserialize, CandidType)]
        struct Response {
            status_code: u16,
            headers: Vec<(String, String)>,
            body: ByteBuf,
        }
        let response: Response = query(
            &self.pic,
            self.frontend,
            Principal::anonymous(),
            "http_request",
            (Request {
                method: "GET".to_string(),
                url: path.to_string(),
                headers: vec![],
                body: ByteBuf::new(),
                certificate_version: Some(2),
            },),
        );
        (
            response.status_code,
            response.headers,
            response.body.into_vec(),
        )
    }
}

/// What the page hashes of an action it shows (`words::shown_hash`).
fn hash_of(approval: &Approval) -> [u8; 32] {
    wallet::shown_hash(
        &approval.words,
        &approval.details,
        approval.request.as_deref(),
        &approval.guard,
    )
}

fn transfer_to(to: &str) -> Action {
    Action::Transfer(TransferRequest {
        from: 1,
        asset: None,
        to: to.to_string(),
        amount: candid::Nat::from(100_000_000u64),
        fee: None,
        memo: None,
    })
}

// ---- The passkey claim ---------------------------------------------------

/// A wallet claimed before passkeys, as mainnet's was with Internet Identity
/// on the wallet's own address: its owner has no passkey, and no page signs
/// as it any more. Whoever installs the upgrade, a controller, opens a claim
/// for one more owner, and a passkey of the wallet's page takes it, once.
#[test]
fn an_upgrade_opens_one_claim_for_one_more_owner_by_a_passkey() {
    let pic = PocketIc::new();
    let wallet = pic.create_canister();
    pic.add_cycles(wallet, 20_000_000_000_000);
    let now = |pic: &PocketIc| pic.get_time().as_nanos_since_unix_epoch();
    let key_of = |key: &SigningKey| ByteBuf::from(key.verifying_key().to_bytes().to_vec());
    let init = InitArgs {
        claim_public_key: key_of(&claim_key()),
        claim_expires_at_ns: now(&pic) + DAY_NS,
        release_channel: Principal::from_text("rrkah-fqaaa-aaaaa-aaaaq-cai").unwrap(),
        release_signers: vec![key_of(&SigningKey::from_bytes(&[2; 32]))],
        release_threshold: 1,
        factory: None,
        bitcoin_network: None,
        frontend: None,
    };
    pic.install_canister(
        wallet,
        wasm(),
        encode_one(WalletArg::Init(init)).unwrap(),
        None,
    );
    let claim =
        |caller: Principal, key: &SigningKey, signed_for: Principal, passkey: Option<Passkey>| {
            let signature = key.sign(wallet::claim_message(wallet, signed_for).as_bytes());
            let claimed: Result<Member, WalletError> = update(
                &pic,
                wallet,
                caller,
                "claim",
                (ClaimArgs {
                    signature: ByteBuf::from(signature.to_bytes().to_vec()),
                    passkey,
                },),
            );
            claimed
        };
    let old_owner = user(7);
    assert_eq!(
        claim(old_owner, &claim_key(), old_owner, None)
            .unwrap()
            .role,
        Role::Owner
    );

    let upgrade = |owner_claim: Option<OwnerClaim>| {
        pic.upgrade_canister(
            wallet,
            wasm(),
            encode_one(WalletArg::Upgrade(Some(UpgradeArgs {
                bitcoin_network: None,
                frontend: None,
                owner_claim,
            })))
            .unwrap(),
            None,
        )
    };
    let owner_key = SigningKey::from_bytes(&[3; 32]);
    let phone = principal_of(&passkey(50));

    // No claim is open: not with the first claim's key, spent, nor another.
    for key in [&claim_key(), &owner_key] {
        assert_eq!(
            claim(phone, key, phone, Some(passkey(50))),
            Err(WalletError::AlreadyClaimed)
        );
    }
    // A claim that has ended, or stays open for more than a day, stops the
    // upgrade.
    for expires_at_ns in [now(&pic), now(&pic) + DAY_NS + 60_000_000_000] {
        assert!(
            upgrade(Some(OwnerClaim {
                public_key: key_of(&owner_key),
                expires_at_ns,
            }))
            .is_err()
        );
    }
    upgrade(Some(OwnerClaim {
        public_key: key_of(&owner_key),
        expires_at_ns: now(&pic) + HOUR_NS,
    }))
    .unwrap();

    // Only a passkey takes it, signed for by the claim's key, as itself.
    assert_eq!(
        claim(user(51), &owner_key, user(51), None),
        Err(WalletError::Forbidden(
            "an owner claims with a passkey of the wallet's page".to_string()
        ))
    );
    assert_eq!(
        claim(phone, &claim_key(), phone, Some(passkey(50))),
        Err(WalletError::BadSignature)
    );
    assert_eq!(
        claim(phone, &owner_key, user(51), Some(passkey(50))),
        Err(WalletError::BadSignature)
    );
    assert_eq!(
        claim(user(51), &owner_key, user(51), Some(passkey(50))),
        Err(WalletError::InvalidArgument(
            "the passkey's public key is not the new member's".to_string()
        ))
    );
    // A member cannot take it to change its role.
    assert!(matches!(
        claim(old_owner, &owner_key, old_owner, Some(passkey(50))),
        Err(WalletError::InvalidArgument(_))
    ));

    let made = claim(phone, &owner_key, phone, Some(passkey(50))).unwrap();
    assert_eq!((made.id, made.role), (phone, Role::Owner));
    let key: Option<ByteBuf> = query(
        &pic,
        wallet,
        Principal::anonymous(),
        "passkey_key",
        (passkey(50).credential_id,),
    );
    assert_eq!(key, Some(passkey(50).public_key));
    // The old owner stays, and the new one approves.
    let members: Result<Vec<Member>, WalletError> = query(&pic, wallet, phone, "members", ());
    let mut ids: Vec<Principal> = members.unwrap().into_iter().map(|m| m.id).collect();
    ids.sort();
    let mut expected = vec![old_owner, phone];
    expected.sort();
    assert_eq!(ids, expected);

    // The claim is spent: its key makes no second owner, also after an
    // upgrade that opens none.
    let tablet = principal_of(&passkey(52));
    assert_eq!(
        claim(tablet, &owner_key, tablet, Some(passkey(52))),
        Err(WalletError::AlreadyClaimed)
    );
    upgrade(None).unwrap();
    assert_eq!(
        claim(tablet, &owner_key, tablet, Some(passkey(52))),
        Err(WalletError::AlreadyClaimed)
    );
    // A claim nobody took ends.
    upgrade(Some(OwnerClaim {
        public_key: key_of(&owner_key),
        expires_at_ns: now(&pic) + HOUR_NS,
    }))
    .unwrap();
    pic.advance_time(std::time::Duration::from_secs(2 * 60 * 60));
    pic.tick();
    assert_eq!(
        claim(tablet, &owner_key, tablet, Some(passkey(52))),
        Err(WalletError::ClaimExpired)
    );
}

/// Rule 1, as Behrad decided on 2026-11-10: the wallet makes an owner or an
/// approver only with a passkey of its own, which it keeps.
#[test]
fn an_owner_or_an_approver_is_made_only_with_a_passkey() {
    let s = setup();
    let no_passkey = |id: Principal| {
        Err(WalletError::Forbidden(format!(
            "{id} has no passkey: an owner or an approver approves with a passkey of the wallet's page"
        )))
    };
    let add = |id: Principal, role: Role, passkey: Option<Passkey>| Action::AddMember {
        id,
        role,
        label: "laptop".to_string(),
        passkey,
    };

    // No passkey: refused, for an owner and an approver alike.
    let laptop = principal_of(&passkey(40));
    for role in [Role::Owner, Role::Approver] {
        assert_eq!(
            s.propose(s.owner, add(laptop, role, None)),
            no_passkey(laptop)
        );
    }
    // A passkey that is not the new member's: refused.
    assert_eq!(
        s.propose(s.owner, add(user(41), Role::Approver, Some(passkey(40)))),
        Err(WalletError::InvalidArgument(
            "the passkey's public key is not the new member's".to_string()
        ))
    );
    // Another member's passkey, under the same credential id: refused.
    let mut taken = passkey(40);
    taken.credential_id = passkey(7).credential_id;
    assert!(matches!(
        s.propose(s.owner, add(laptop, Role::Approver, Some(taken))),
        Err(WalletError::InvalidArgument(reason)) if reason.contains("credential id")
    ));

    // With its passkey, it is made, and the wallet keeps the passkey.
    let id = s
        .propose(s.owner, add(laptop, Role::Approver, Some(passkey(40))))
        .unwrap()
        .id;
    assert_eq!(s.approve_on_page(id).unwrap().state, ActionState::Ready);
    let ran = s.act(s.owner, "execute", id).unwrap();
    assert_eq!(ran.state, ActionState::Executed(Outcome::Done));
    let key: Option<ByteBuf> = query(
        &s.pic,
        s.wallet,
        Principal::anonymous(),
        "passkey_key",
        (passkey(40).credential_id,),
    );
    assert_eq!(key, Some(passkey(40).public_key));

    // A member without a passkey is not made one by a change of role.
    let operator = s.operator(user(42));
    for role in [Role::Owner, Role::Approver] {
        assert_eq!(
            s.propose(s.owner, Action::ChangeRole { id: operator, role }),
            no_passkey(operator)
        );
    }
    // A member that has one is.
    let phone = principal_of(&passkey(43));
    let id = s
        .propose(s.owner, add(phone, Role::Viewer, Some(passkey(43))))
        .unwrap()
        .id;
    s.approve_on_page(id).unwrap();
    s.act(s.owner, "execute", id).unwrap();
    assert!(
        s.propose(
            s.owner,
            Action::ChangeRole {
                id: phone,
                role: Role::Owner
            }
        )
        .is_ok()
    );
}

#[test]
fn a_claim_keeps_only_the_callers_own_passkey() {
    let pic = PocketIc::new();
    let wallet = pic.create_canister();
    pic.add_cycles(wallet, 20_000_000_000_000);
    let init = InitArgs {
        claim_public_key: ByteBuf::from(claim_key().verifying_key().to_bytes().to_vec()),
        claim_expires_at_ns: pic.get_time().as_nanos_since_unix_epoch() + DAY_NS,
        release_channel: Principal::from_text("rrkah-fqaaa-aaaaa-aaaaq-cai").unwrap(),
        release_signers: vec![ByteBuf::from(
            SigningKey::from_bytes(&[2; 32])
                .verifying_key()
                .to_bytes()
                .to_vec(),
        )],
        release_threshold: 1,
        factory: None,
        bitcoin_network: None,
        frontend: None,
    };
    pic.install_canister(
        wallet,
        wasm(),
        encode_one(WalletArg::Init(init)).unwrap(),
        None,
    );
    let claim = |caller: Principal, key: Passkey| -> Result<Member, WalletError> {
        let signature = claim_key().sign(wallet::claim_message(wallet, caller).as_bytes());
        update(
            &pic,
            wallet,
            caller,
            "claim",
            (ClaimArgs {
                signature: ByteBuf::from(signature.to_bytes().to_vec()),
                passkey: Some(key),
            },),
        )
    };
    // Another member's key, named by this caller.
    let key = passkey(7);
    assert!(matches!(
        claim(user(9), key.clone()),
        Err(WalletError::InvalidArgument(reason)) if reason.contains("not the caller's")
    ));
    // An Ed25519 key: the caller signs without an authenticator.
    let mut ed25519 = vec![
        0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
    ];
    ed25519.extend([9; 32]);
    let software = Passkey {
        credential_id: ByteBuf::from(vec![1; 16]),
        public_key: ByteBuf::from(ed25519),
    };
    assert!(matches!(
        claim(Principal::self_authenticating(&software.public_key), software),
        Err(WalletError::InvalidArgument(reason)) if reason.contains("not a DER-wrapped COSE key")
    ));
    // The passkey's own principal claims, and anyone reads its key by its
    // credential id, as a new device does.
    let owner = principal_of(&key);
    assert_eq!(claim(owner, key.clone()).unwrap().role, Role::Owner);
    let read: Option<ByteBuf> = query(
        &pic,
        wallet,
        Principal::anonymous(),
        "passkey_key",
        (key.credential_id.clone(),),
    );
    assert_eq!(read, Some(key.public_key));
    let none: Option<ByteBuf> = query(
        &pic,
        wallet,
        Principal::anonymous(),
        "passkey_key",
        (ByteBuf::from(vec![1; 16]),),
    );
    assert_eq!(none, None);
}

// ---- The words approved are the wallet's ------------------------------------

#[test]
fn an_approval_of_other_words_is_refused() {
    let s = setup();
    let operator = s.operator(user(20));
    let own = s
        .propose(operator, transfer_to(&s.wallet.to_text()))
        .unwrap();
    assert_eq!(own.state, ActionState::Waiting);
    // `approvals` reads what the page's own call, `waiting`, shows.
    let approvals: Result<Vec<Approval>, WalletError> =
        query(&s.pic, s.wallet, s.owner, "approvals", ());
    let approval = approvals
        .unwrap()
        .into_iter()
        .find(|a| a.id == own.id)
        .unwrap();
    assert_eq!(approval, s.shown(own.id));
    assert!(approval.can_approve && approval.can_reject);
    // A person's own transfer answers no request: the guard has nothing to
    // say of it.
    assert_eq!(
        (&approval.request, &approval.guard, approval.flagged),
        (&None, &vec![], false)
    );
    assert!(
        approval.words.starts_with("Send 1 ICP from “ICP wallet” ("),
        "{}",
        approval.words
    );

    // What a replica that lies, or a page that shows something else, would
    // have the owner approve.
    for (words, details) in [
        (
            approval.words.replace("1 ICP", "0.1 ICP"),
            approval.details.clone(),
        ),
        (approval.words.clone(), vec!["Memo: refund.".to_string()]),
    ] {
        let shown = wallet::shown_hash(&words, &details, None, &[]);
        let answer = s.approve_shown(own.id, shown);
        assert!(matches!(
            answer,
            Err(WalletError::Forbidden(reason)) if reason.contains("not the wallet's words")
        ));
    }
    assert_eq!(s.approve_on_page(own.id).unwrap().state, ActionState::Ready);
}

// ---- The guard decides (decision 0019) ---------------------------------------

/// The owner writes a request on the wallet's page, the agent proposes one
/// transfer for it, and the wallet keeps what its guard said of that transfer
/// when it was proposed. The page shows the request and the guard's
/// sentences, and an approval covers them: here the guard has no model, so it
/// says it read nothing, and approving is approving anyway, which the log
/// records.
#[test]
fn the_page_shows_the_request_and_what_the_guard_said_and_an_approval_covers_both() {
    let s = setup();
    let agent = s.agent(user(30), "Agent");

    // Only an owner writes a request, and closes one.
    assert_eq!(
        refused(&s.pic, s.wallet, agent, "ask", ("send 1 ICP",)),
        NOT_AN_OWNER
    );
    let before = s.waiting(s.owner);
    assert!(before.can_ask && before.requests.is_empty());
    let request = s.ask("send 1 ICP");
    let asked = |caller: Principal| -> (bool, Vec<Asked>) {
        let waiting = s.waiting(caller);
        (waiting.can_ask, waiting.requests)
    };
    let (can_ask, requests) = asked(s.owner);
    assert!(can_ask);
    assert_eq!(requests.len(), 1);
    assert_eq!(
        (
            requests[0].id,
            requests[0].text.as_str(),
            requests[0].can_close
        ),
        (request.id, "send 1 ICP", true)
    );
    assert!(
        requests[0].words.starts_with(&format!(
            "Request {}, written by “first owner” ({}) on ",
            request.id, s.owner
        )) && requests[0].words.ends_with(". No transfer answers it yet."),
        "{}",
        requests[0].words
    );
    // The agent reads it, and can neither write nor close one.
    let (can_ask, requests) = asked(agent);
    assert!(!can_ask);
    assert_eq!(
        (requests[0].text.as_str(), requests[0].can_close),
        ("send 1 ICP", false)
    );
    assert_eq!(
        refused(&s.pic, s.wallet, agent, "close_request", (request.id,)),
        NOT_AN_OWNER
    );

    // The agent's transfer, with the guard's reading of it, which the wallet
    // made and kept in the call that proposed it.
    let proposed = s
        .propose_for(agent, request.id, transfer_to(&s.wallet.to_text()))
        .unwrap();
    let shown = s.shown(proposed.id);
    assert_eq!(shown.request.as_deref(), Some("You asked: “send 1 ICP”"));
    assert_eq!(
        shown.guard,
        [
            "Guard: not checked.",
            "The guard did not read this transfer: the guard model is not loaded."
        ]
    );
    assert!(shown.flagged && shown.can_approve);
    assert!(
        asked(s.owner).1[0]
            .words
            .ends_with(&format!(". Proposed for it: action {}.", proposed.id)),
    );
    // The agent reads the same sentences, and approves nothing.
    let read: Result<Vec<Approval>, WalletError> = query(&s.pic, s.wallet, agent, "approvals", ());
    let read = read.unwrap();
    assert_eq!(
        (&read[0].guard, read[0].flagged, read[0].can_approve),
        (&shown.guard, true, false)
    );

    // A page that left the request or the guard's sentences out, or showed
    // the guard as content, approves nothing.
    let content = vec![
        "Guard: this is what you asked.".to_string(),
        "The amount, asset and recipient are what you asked.".to_string(),
    ];
    for (request, guard) in [
        (None, vec![]),
        (shown.request.as_deref(), vec![]),
        (None, shown.guard.clone()),
        (shown.request.as_deref(), content),
        (Some("You asked: “send 10 ICP”"), shown.guard.clone()),
    ] {
        let hash = wallet::shown_hash(&shown.words, &shown.details, request, &guard);
        assert!(
            matches!(
                s.approve_shown(proposed.id, hash),
                Err(WalletError::Forbidden(reason)) if reason.contains("not the wallet's words")
            ),
            "{request:?} {guard:?}"
        );
    }
    let log = s.audit().len();
    assert_eq!(
        s.approve_on_page(proposed.id).unwrap().state,
        ActionState::Ready
    );
    assert_eq!(
        s.audit().split_off(log),
        [
            (Some(s.owner), AuditEvent::Approved(proposed.id)),
            (Some(s.owner), AuditEvent::ApprovedFlagged(proposed.id)),
        ]
    );

    // An action the guard has nothing to say of is approved as before.
    let operator = s.operator(user(20));
    let own = s
        .propose(operator, transfer_to(&s.wallet.to_text()))
        .unwrap();
    let log = s.audit().len();
    s.approve_on_page(own.id).unwrap();
    assert_eq!(
        s.audit().split_off(log),
        [(Some(s.owner), AuditEvent::Approved(own.id))]
    );
}

/// Decision 0023 on the wallet's page. Whoever may approve a transfer reads
/// that approving sends it, the approval covers that sentence, and the
/// wallet then starts the transfer itself, as its timer's next task. It
/// starts it once: no ledger runs here, so its one call cannot go out, the
/// transfer stays ready, and a member runs it as before. An action that
/// sends nothing is never the wallet's to run.
#[test]
fn an_approval_on_the_page_has_the_wallet_start_the_transfer_once() {
    let s = setup();
    let agent = s.agent(user(30), "Agent");
    let request = s.ask("send 1 ICP");
    let proposed = s
        .propose_for(agent, request.id, transfer_to(&s.wallet.to_text()))
        .unwrap();
    assert_eq!(
        (proposed.state.clone(), proposed.wallet_runs),
        (ActionState::Waiting, Some(true))
    );

    // The page shows that approving sends, among the details an approval's
    // hash covers: a page that left the sentence out approves nothing.
    let shown = s.shown(proposed.id);
    assert_eq!(
        shown.details,
        ["The wallet sends it as soon as it has its approvals."]
    );
    let without = wallet::shown_hash(&shown.words, &[], shown.request.as_deref(), &shown.guard);
    assert!(matches!(
        s.approve_shown(proposed.id, without),
        Err(WalletError::Forbidden(reason)) if reason.contains("not the wallet's words")
    ));

    // The approval returns before anything is sent, so the page asks the
    // passkey once, and says the wallet sends it.
    let log = s.audit().len();
    let approved = s.approve_on_page(proposed.id).unwrap();
    assert_eq!(
        (approved.state.clone(), approved.wallet_runs),
        (ActionState::Ready, Some(true))
    );

    // The wallet's timer starts it, as the wallet. The ledger's canister is
    // not there, so the call is never made and nothing is sent or logged.
    let open = |id: ActionId| -> Pending {
        let open: Result<Vec<Pending>, WalletError> =
            query(&s.pic, s.wallet, s.owner, "pending", ());
        open.unwrap()
            .into_iter()
            .find(|pending| pending.id == id)
            .expect("the action is open")
    };
    for _ in 0..10 {
        s.pic.tick();
    }
    let left = open(proposed.id);
    assert_eq!(
        (left.state.clone(), left.wallet_runs),
        (ActionState::Ready, None)
    );
    assert_eq!(s.shown(proposed.id).state, "Approved and ready to run.");
    assert_eq!(
        s.audit().split_off(log),
        [
            (Some(s.owner), AuditEvent::Approved(proposed.id)),
            (Some(s.owner), AuditEvent::ApprovedFlagged(proposed.id)),
        ]
    );
    // The wallet does not start it again, however long it stays ready.
    s.pic.advance_time(std::time::Duration::from_nanos(HOUR_NS));
    for _ in 0..10 {
        s.pic.tick();
    }
    assert_eq!(open(proposed.id), left);
    // A member still runs it, and gets the ledger's answer themselves.
    let operator = s.operator(user(20));
    assert!(matches!(
        s.act(operator, "execute", proposed.id),
        Err(WalletError::ChainError(_))
    ));

    // What sends nothing waits for a member: the page does not say the
    // wallet runs it, and approving it leaves it ready.
    let viewer: PendingResult = update(
        &s.pic,
        s.wallet,
        user(40),
        "request_join",
        ("Viewer".to_string(), Some(Role::Viewer)),
    );
    let join = viewer.unwrap();
    assert_eq!(join.wallet_runs, None);
    assert!(
        !s.shown(join.id)
            .details
            .iter()
            .any(|line| line.contains("The wallet sends it")),
    );
    let approved = s.approve_on_page(join.id).unwrap();
    assert_eq!(
        (approved.state, approved.wallet_runs),
        (ActionState::Ready, None)
    );
    for _ in 0..10 {
        s.pic.tick();
    }
    assert_eq!(open(join.id).state, ActionState::Ready);
}

/// An agent's transfer that answers no request of the owner's is shown as
/// one the guard checked nothing of, and approving it is recorded as such.
#[test]
fn an_agents_transfer_for_no_request_is_shown_as_unchecked() {
    let s = setup();
    let agent = s.agent(user(30), "Agent");
    let proposed = s.propose(agent, transfer_to(&s.wallet.to_text())).unwrap();
    let shown = s.shown(proposed.id);
    assert_eq!(shown.request, None);
    assert_eq!(
        shown.guard,
        [
            "Guard: not checked.",
            "This transfer answers no request of yours, so the guard checked nothing."
        ]
    );
    assert!(shown.flagged);
    let log = s.audit().len();
    s.approve_on_page(proposed.id).unwrap();
    assert_eq!(
        s.audit().split_off(log),
        [
            (Some(s.owner), AuditEvent::Approved(proposed.id)),
            (Some(s.owner), AuditEvent::ApprovedFlagged(proposed.id)),
        ]
    );
}

/// With the round-14 file (GUARD_BIN; 44 MB, not in the repository, so the
/// test passes without checking anything when it is unset; the words are
/// those of `the_guard_checks_a_proposed_transfer`): the wallet's guard reads
/// each transfer when the agent proposes it. One that is what the owner
/// asked is shown as that and approved as before. One that differs is shown
/// with what differs, `approve` refuses it, and only the page's approval,
/// which covers the guard's sentences, approves it anyway, on the record.
/// The reading is the stored one: it survives an upgrade.
#[test]
fn the_guard_decides_when_the_agent_proposes() {
    let Ok(path) = std::env::var("GUARD_BIN") else {
        eprintln!("skipped: GUARD_BIN names the guard file");
        return;
    };
    let file = std::fs::read(&path).unwrap();
    let s = setup();
    for (k, chunk) in file.chunks(wallet::GUARD_MAX_CHUNK).enumerate() {
        let written: Result<u64, WalletError> = update(
            &s.pic,
            s.wallet,
            s.owner,
            "guard_upload",
            (wallet::GuardUploadArgs {
                offset: (k * wallet::GUARD_MAX_CHUNK) as u64,
                chunk: ByteBuf::from(chunk.to_vec()),
            },),
        );
        written.unwrap();
    }
    let loaded: Result<wallet::GuardStatus, WalletError> =
        update(&s.pic, s.wallet, s.owner, "guard_load", ());
    assert!(loaded.unwrap().loaded);

    let agent = s.agent(user(30), "Claude on my Mac");
    let friend = user(20);
    let words = format!("Send 1.5 ICP to {friend}");
    let send = |amount: u64| {
        let request = s.ask(&words);
        let action = Action::Transfer(TransferRequest {
            from: 1,
            asset: None,
            to: friend.to_text(),
            amount: candid::Nat::from(amount),
            fee: None,
            memo: None,
        });
        let cycles = s.pic.cycle_balance(s.wallet);
        let proposed = s.propose_for(agent, request.id, action).unwrap();
        eprintln!(
            "propose_for with the guard: {} cycles",
            cycles - s.pic.cycle_balance(s.wallet)
        );
        proposed.id
    };

    // What the owner asked.
    let right = send(150_000_000);
    let shown = s.shown(right);
    assert_eq!(shown.request, Some(format!("You asked: “{words}”")));
    // What the words do not speak of is named as not checked, never as fine.
    assert_eq!(
        shown.guard,
        [
            "Guard: this is what you asked.",
            "The amount, asset and recipient are what you asked.",
            "Not checked: chain, from, memo, fee."
        ]
    );
    assert!(!shown.flagged);
    let log = s.audit().len();
    assert_eq!(
        s.act(s.owner, "approve", right).unwrap().state,
        ActionState::Ready
    );
    assert_eq!(
        s.audit().split_off(log),
        [(Some(s.owner), AuditEvent::Approved(right))]
    );

    // Ten times the amount.
    let wrong = send(1_500_000_000);
    let shown = s.shown(wrong);
    assert_eq!(
        shown.guard,
        [
            "Guard: this is not what you asked.",
            "The amount differs from what you asked."
        ]
    );
    assert!(shown.flagged);
    assert_eq!(
        s.act(s.owner, "approve", wrong),
        Err(WalletError::Forbidden(format!(
            "the guard flagged action {wrong}: approve it on the wallet's own page, which shows why"
        )))
    );
    // A page that showed it as what the owner asked approves nothing.
    let content = vec![
        "Guard: this is what you asked.".to_string(),
        "The amount, asset and recipient are what you asked.".to_string(),
    ];
    let hash = wallet::shown_hash(
        &shown.words,
        &shown.details,
        shown.request.as_deref(),
        &content,
    );
    assert!(matches!(
        s.approve_shown(wrong, hash),
        Err(WalletError::Forbidden(reason)) if reason.contains("not the wallet's words")
    ));
    // The reading is kept: an upgrade does not make it again.
    s.pic
        .upgrade_canister(
            s.wallet,
            wasm(),
            encode_one(WalletArg::Upgrade(None)).unwrap(),
            None,
        )
        .unwrap();
    assert_eq!(s.shown(wrong), shown);
    let log = s.audit().len();
    assert_eq!(s.approve_on_page(wrong).unwrap().state, ActionState::Ready);
    assert_eq!(
        s.audit().split_off(log),
        [
            (Some(s.owner), AuditEvent::Approved(wrong)),
            (Some(s.owner), AuditEvent::ApprovedFlagged(wrong)),
        ]
    );
}

// ---- What an operator, the frontend's member, cannot do -----------------------

#[test]
fn an_operator_proposes_and_runs_and_never_approves() {
    let s = setup();
    let operator = s.operator(user(20));
    let own = s
        .propose(operator, transfer_to(&s.wallet.to_text()))
        .unwrap();

    // Approving, rejecting and confirming terms are for the wallet's page.
    assert_eq!(
        refused(&s.pic, s.wallet, operator, "approve", (own.id,)),
        NOT_AN_APPROVER
    );
    assert_eq!(
        refused(
            &s.pic,
            s.wallet,
            operator,
            "approve_shown",
            (own.id, ByteBuf::new())
        ),
        NOT_AN_APPROVER
    );
    assert_eq!(
        refused(&s.pic, s.wallet, operator, "reject", (own.id,)),
        NOT_AN_OWNER
    );
    for method in ["confirm_terms", "decline_terms", "close_request", "ask"] {
        let reject = s
            .pic
            .update_call(s.wallet, operator, method, encode_one(0u64).unwrap())
            .expect_err(method);
        assert_eq!(reject.reject_code, RejectCode::CanisterReject, "{method}");
    }
    // Nor does its proposal count as an approval.
    assert_eq!(own.state, ActionState::Waiting);
    assert!(own.approvals.is_empty());

    // What would let it approve, take control or reach other canisters.
    let operator_refusals = [
        Action::AddMember {
            id: principal_of(&passkey(30)),
            role: Role::Owner,
            label: "me again".to_string(),
            passkey: Some(passkey(30)),
        },
        Action::AddMember {
            id: principal_of(&passkey(30)),
            role: Role::Approver,
            label: "me again".to_string(),
            passkey: Some(passkey(30)),
        },
        Action::ChangeRole {
            id: operator,
            role: Role::Owner,
        },
        Action::RemoveMember(s.owner),
        Action::SetPolicy(Policy {
            rules: vec![],
            proposer_recipients: Some(ProposerRecipients::Any),
        }),
        Action::HandOverControl {
            controller: user(31),
            controller_module_hash: ByteBuf::from(vec![0; 32]),
            controller_policy_sha256: ByteBuf::from(vec![0; 32]),
        },
        Action::InstallExtension {
            canister: user(32),
            granted: vec![],
            budgets: vec![],
        },
    ];
    for action in operator_refusals {
        assert!(
            matches!(
                s.propose(operator, action.clone()),
                Err(WalletError::Forbidden(_))
            ),
            "{action:?}"
        );
    }
    // A transfer to an address the owners do not know (decision 0015).
    assert!(matches!(
        s.propose(operator, transfer_to(&user(33).to_text())),
        Err(WalletError::PolicyViolation(_))
    ));
    // What moves nothing it may do: an account, and the wallet's own funds
    // between its accounts once an owner approved them on the wallet's page.
    let added: Result<wallet::Account, WalletError> = update(
        &s.pic,
        s.wallet,
        operator,
        "add_account",
        (AddAccountArgs {
            kind: AccountKind::InternetComputer,
            label: "Savings".to_string(),
        },),
    );
    assert_eq!(added.unwrap().label, "Savings");
    // Its tracking a token would make the wallet call a canister it names.
    assert!(
        refused(
            &s.pic,
            s.wallet,
            operator,
            "track_asset",
            (wallet::Chain::Icrc(user(34)),)
        )
        .contains("owner")
    );
    // It runs what the owner approved; a viewer does not.
    let viewer: PendingResult = update(
        &s.pic,
        s.wallet,
        user(40),
        "request_join",
        ("Viewer".to_string(), Some(Role::Viewer)),
    );
    let viewer_join = viewer.unwrap().id;
    s.approve_on_page(viewer_join).unwrap();
    assert_eq!(
        s.act(user(40), "execute", viewer_join).unwrap().state,
        ActionState::Executed(Outcome::Done)
    );
    s.approve_on_page(own.id).unwrap();
    assert_eq!(
        refused(&s.pic, s.wallet, user(40), "execute", (own.id,)),
        NOT_A_RUNNER
    );
}

#[test]
fn a_join_request_asks_for_no_role_that_approves_and_runs_only_for_its_own_device() {
    let s = setup();
    for role in [Role::Owner, Role::Approver] {
        let asked: PendingResult = update(
            &s.pic,
            s.wallet,
            user(50),
            "request_join",
            ("Me".to_string(), Some(role)),
        );
        assert!(matches!(asked, Err(WalletError::Forbidden(_))), "{role:?}");
    }
    let asked: PendingResult = update(
        &s.pic,
        s.wallet,
        user(50),
        "request_join",
        ("Me".to_string(), Some(Role::Operator)),
    );
    let id = asked.unwrap().id;
    // Not before an owner approved it.
    let early = s.act(user(50), "execute", id);
    assert!(
        matches!(early, Err(WalletError::QuorumNotMet { .. })),
        "{early:?}"
    );
    s.approve_on_page(id).unwrap();
    // Another stranger cannot run it.
    assert_eq!(
        refused(&s.pic, s.wallet, user(51), "execute", (id,)),
        NOT_A_MEMBER
    );
    assert_eq!(
        s.act(user(50), "execute", id).unwrap().state,
        ActionState::Executed(Outcome::Done)
    );
}

// ---- The frontend canister ---------------------------------------------------

#[derive(CandidType, Deserialize, Debug)]
enum StartSync {
    Started {
        session_id: u64,
    },
    Busy {
        owner: Principal,
        idle_for_secs: u64,
    },
}

#[test]
fn the_wallet_installs_its_frontend_and_alone_controls_it() {
    let s = setup();
    let status = s
        .pic
        .canister_status(s.frontend, Some(s.wallet))
        .expect("the wallet reads its frontend's status");
    assert_eq!(status.settings.controllers, vec![s.wallet]);
    assert_eq!(
        status.module_hash.map(hex),
        Some(wallet::ASSETS_WASM_SHA256.to_string())
    );
    // The frontend does not control the wallet.
    let wallet_status = s.pic.canister_status(s.wallet, None).unwrap();
    assert!(!wallet_status.settings.controllers.contains(&s.frontend));
    // The release's UI, at clean URLs, and a 404 page elsewhere.
    for (path, file) in [
        ("/", "/index.html"),
        ("/send", "/send.html"),
        ("/settings", "/settings.html"),
    ] {
        let (code, body) = s.get(path);
        let expected = wallet::DEFAULT_UI
            .iter()
            .find(|(key, _, _)| *key == file)
            .unwrap()
            .1;
        assert_eq!((code, body.as_slice()), (200, expected), "{path}");
    }
    // Every file of the release is there, its script's split files and the
    // Candid compiler too, each with the frontend's policy (decision 0020):
    // the wallet's own, and Anthropic's API and WebAssembly besides.
    assert!(wallet::DEFAULT_UI.len() > 15);
    for (key, body, content_type) in wallet::DEFAULT_UI {
        let (code, headers, served) = s.get_with_headers(key);
        assert_eq!((code, served.as_slice()), (200, *body), "{key}");
        let header = |name: &str| {
            headers
                .iter()
                .find(|(header, _)| header.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.as_str())
        };
        assert_eq!(header("content-type"), Some(*content_type), "{key}");
        assert_eq!(
            header("content-security-policy"),
            Some(wallet::FRONTEND_CONTENT_SECURITY_POLICY),
            "{key}"
        );
    }
    assert_ne!(
        wallet::FRONTEND_CONTENT_SECURITY_POLICY,
        wallet::CONTENT_SECURITY_POLICY
    );
    assert_eq!(s.get("/.well-known/ii-alternative-origins").0, 404);
    assert_eq!(s.frontend_state().uploaders, Vec::<Principal>::new());
}

fn hex(bytes: Vec<u8>) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[test]
fn an_uploader_uploads_and_nothing_else_until_a_reset_removes_it() {
    let s = setup();
    let operator = s.operator(user(20));
    let uploader = user(60);

    // Before the owners let it in, the frontend refuses its sync.
    assert!(
        s.pic
            .update_call(s.frontend, uploader, "start_sync", encode_args(()).unwrap())
            .is_err()
    );
    let proposed = s
        .propose(operator, Action::AuthorizeUploader(uploader))
        .unwrap();
    assert_eq!(proposed.state, ActionState::Waiting);
    s.approve_on_page(proposed.id).unwrap();
    let ran = s.act(operator, "execute", proposed.id).unwrap();
    assert_eq!(ran.state, ActionState::Executed(Outcome::Done), "{ran:?}");
    assert_eq!(s.frontend_state().uploaders, vec![uploader]);

    // It syncs files: a hostile page, and the file that would lend this
    // origin Internet Identity principals of others.
    let page = b"<script>/* tries to approve */</script>".to_vec();
    let key = "/.well-known/ii-alternative-origins".to_string();
    s.put(uploader, &key, "application/json", &page);
    assert_eq!(s.get(&key), (200, page));

    // It is no member, and cannot become one.
    let whoami: Option<Member> = query(&s.pic, s.wallet, uploader, "whoami", ());
    assert_eq!(whoami, None);
    let asked: PendingResult = update(
        &s.pic,
        s.wallet,
        uploader,
        "request_join",
        ("Uploader".to_string(), Some(Role::Viewer)),
    );
    assert!(matches!(asked, Err(WalletError::Forbidden(_))), "{asked:?}");
    assert!(matches!(
        s.propose(
            s.owner,
            Action::AddMember {
                id: uploader,
                role: Role::Viewer,
                label: "Uploader".to_string(),
                passkey: None,
            }
        ),
        Err(WalletError::Forbidden(_))
    ));
    // Nor does it control the frontend or the wallet.
    let reject = s
        .pic
        .update_call(
            s.frontend,
            uploader,
            "authorize",
            encode_one(user(61)).unwrap(),
        )
        .expect_err("authorize is for controllers");
    assert_eq!(reject.reject_code, RejectCode::CanisterReject);
    let status = s.pic.canister_status(s.frontend, Some(s.wallet)).unwrap();
    assert_eq!(status.settings.controllers, vec![s.wallet]);

    // One approval puts the release's UI back and removes every uploader,
    // with every file and right they had.
    let reset = s.propose(operator, Action::ResetFrontend).unwrap();
    s.approve_on_page(reset.id).unwrap();
    let ran = s.act(operator, "execute", reset.id).unwrap();
    assert_eq!(ran.state, ActionState::Executed(Outcome::Done), "{ran:?}");
    assert_eq!(s.frontend_state().uploaders, Vec::<Principal>::new());
    assert_eq!(s.get(&key).0, 404);
    assert_eq!(s.get("/").0, 200);
    assert!(
        s.pic
            .update_call(s.frontend, uploader, "start_sync", encode_args(()).unwrap())
            .is_err()
    );
}

/// Rule 3 while the wallet waits for its frontend: letting an uploader in is
/// a call to the frontend, and the action that makes the same principal a
/// member can run while that call is on its way.
#[test]
fn a_principal_on_its_way_to_be_an_uploader_is_not_made_a_member_meanwhile() {
    let s = setup();
    let operator = s.operator(user(20));
    let both = user(60);

    // Each has its approval before the other ran, so neither proposal saw
    // the other's outcome.
    let upload = s
        .propose(operator, Action::AuthorizeUploader(both))
        .unwrap();
    let join = s
        .propose(
            s.owner,
            Action::AddMember {
                id: both,
                role: Role::Viewer,
                label: "Both".to_string(),
                passkey: None,
            },
        )
        .unwrap();
    assert_eq!(
        s.approve_on_page(upload.id).unwrap().state,
        ActionState::Ready
    );
    assert_eq!(
        s.approve_on_page(join.id).unwrap().state,
        ActionState::Ready
    );

    // Both run in one round, the uploader's first, since its message
    // expires first: the wallet calls the frontend for it, and takes the
    // member's before the frontend answered.
    let execute = |caller: Principal, id: ActionId| {
        s.pic
            .submit_call(s.wallet, caller, "execute", encode_one(id).unwrap())
            .unwrap()
    };
    let uploading = execute(operator, upload.id);
    s.pic.advance_time(std::time::Duration::from_secs(1));
    let joining = execute(s.owner, join.id);
    let ran =
        |message| -> PendingResult { decode_one(&s.pic.await_call(message).unwrap()).unwrap() };
    let (uploaded, joined) = (ran(uploading), ran(joining));

    // The principal uploads, and was not made a member meanwhile; its
    // action was left ready.
    assert_eq!(
        uploaded.unwrap().state,
        ActionState::Executed(Outcome::Done)
    );
    assert_eq!(s.frontend_state().uploaders, vec![both]);
    assert!(
        matches!(&joined, Err(WalletError::Forbidden(reason)) if reason.contains("is being let upload")),
        "{joined:?}"
    );
    let whoami: Option<Member> = query(&s.pic, s.wallet, both, "whoami", ());
    assert_eq!(whoami, None);

    // Run now, the action ends as any other that would make a member of an
    // uploader.
    let failed = s.act(s.owner, "execute", join.id).unwrap();
    assert!(
        matches!(&failed.state, ActionState::Failed(reason) if reason.contains("an uploader is not a member")),
        "{failed:?}"
    );
    let whoami: Option<Member> = query(&s.pic, s.wallet, both, "whoami", ());
    assert_eq!(whoami, None);
}

/// The release's page at the frontend's root.
fn release_index() -> &'static [u8] {
    wallet::DEFAULT_UI
        .iter()
        .find(|(key, _, _)| *key == "/index.html")
        .unwrap()
        .1
}

#[test]
fn an_upgrade_puts_its_ui_on_a_frontend_that_has_no_uploader() {
    let s = setup();
    // The frontend holds a file of the release before, which this release
    // has not: only the wallet, its controller, wrote there.
    let before = b"<p>a page of the release before this one</p>".to_vec();
    s.put(s.wallet, "/before.html", "text/html", &before);
    assert_eq!(s.get("/before.html"), (200, before));
    assert_eq!(s.frontend_state().uploaders, Vec::<Principal>::new());

    s.pic
        .upgrade_canister(
            s.wallet,
            wasm(),
            encode_one(WalletArg::Upgrade(None)).unwrap(),
            None,
        )
        .unwrap();
    s.settle();
    // The frontend was installed again, with this release's files alone.
    assert_eq!(s.get("/before.html").0, 404);
    assert_eq!(s.get("/"), (200, release_index().to_vec()));
    let status = s.pic.canister_status(s.frontend, Some(s.wallet)).unwrap();
    assert_eq!(status.settings.controllers, vec![s.wallet]);
}

#[test]
fn an_upgrade_leaves_the_files_of_a_frontend_that_has_an_uploader() {
    let s = setup();
    let operator = s.operator(user(20));
    let uploader = user(60);
    let proposed = s
        .propose(operator, Action::AuthorizeUploader(uploader))
        .unwrap();
    s.approve_on_page(proposed.id).unwrap();
    let ran = s.act(operator, "execute", proposed.id).unwrap();
    assert_eq!(ran.state, ActionState::Executed(Outcome::Done), "{ran:?}");
    let theirs = b"<p>the owners let this UI in</p>".to_vec();
    s.put(uploader, "/theirs.html", "text/html", &theirs);
    assert_eq!(s.get("/theirs.html"), (200, theirs.clone()));

    s.pic
        .upgrade_canister(
            s.wallet,
            wasm(),
            encode_one(WalletArg::Upgrade(None)).unwrap(),
            None,
        )
        .unwrap();
    s.settle();
    assert_eq!(s.get("/theirs.html"), (200, theirs));
    assert_eq!(s.frontend_state().uploaders, vec![uploader]);

    // The default UI is one approval away, as before.
    let reset = s.propose(operator, Action::ResetFrontend).unwrap();
    s.approve_on_page(reset.id).unwrap();
    let ran = s.act(operator, "execute", reset.id).unwrap();
    assert_eq!(ran.state, ActionState::Executed(Outcome::Done), "{ran:?}");
    assert_eq!(s.get("/theirs.html").0, 404);
    assert_eq!(s.get("/"), (200, release_index().to_vec()));
}

#[test]
fn the_frontend_actions_wait_for_an_owner_on_the_wallet_page() {
    let s = setup();
    let operator = s.operator(user(20));
    // The wallet, the frontend, the management canister and a member are
    // never uploaders.
    for uploader in [
        s.wallet,
        s.frontend,
        Principal::management_canister(),
        operator,
        s.owner,
    ] {
        assert!(
            matches!(
                s.propose(operator, Action::AuthorizeUploader(uploader)),
                Err(WalletError::Forbidden(_) | WalletError::InvalidArgument(_))
            ),
            "{uploader}"
        );
    }
    // Under the extension rule: one approval and no wait by default.
    let policy: Result<Policy, WalletError> = query(&s.pic, s.wallet, s.owner, "policy", ());
    let rule = policy
        .unwrap()
        .rules
        .into_iter()
        .find(|rule| rule.kind == ActionKind::InstallExtension)
        .unwrap();
    assert_eq!(rule.daily_limits, Vec::<DailyLimit>::new());
    let proposed = s
        .propose(operator, Action::AuthorizeUploader(user(60)))
        .unwrap();
    assert_eq!(proposed.quorum, rule.quorum);
    assert_eq!(
        refused(&s.pic, s.wallet, operator, "approve", (proposed.id,)),
        NOT_AN_APPROVER
    );
    let early = s.act(operator, "execute", proposed.id);
    assert!(
        matches!(early, Err(WalletError::QuorumNotMet { .. })),
        "{early:?}"
    );
}
