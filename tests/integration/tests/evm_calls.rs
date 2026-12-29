//! Decision 0020 in PocketIC: a contract call on an EVM chain, from its
//! proposal to its transaction, and what an operator, a proposer and a daily
//! limit cannot do with one. The stand-in for the EVM RPC canister has a
//! token contract, so a call's data is checked by what it moves there.
//! Build the wallet and the stand-in first:
//! `cargo build -p wallet -p evm_rpc_mock --target wasm32-unknown-unknown --release`.

use candid::utils::ArgumentEncoder;
use candid::{CandidType, Deserialize, Nat, Principal, decode_one, encode_args, encode_one};
use ed25519_dalek::{Signer, SigningKey};
use pocket_ic::{PocketIc, PocketIcBuilder, RejectCode};
use serde_bytes::ByteBuf;
use std::time::Duration;
use wallet::{
    Account, AccountKind, Action, ActionId, ActionKind, ActionState, AddAccountArgs, Approval,
    AuditEntry, AuditEvent, AuditRequest, Chain, ClaimArgs, ContactAddress, DailyLimit,
    EvmCallRequest, EvmReadArgs, InitArgs, MAX_EVM_READS_PER_HOUR, Member, NOT_A_MEMBER,
    NOT_AN_APPROVER, Outcome, Passkey, Pending, Policy, ProposerRecipients, Role, TransferRequest,
    Waiting, WalletArg, WalletError,
};

const HOUR_NS: u64 = 60 * 60 * 1_000_000_000;
const DAY_NS: u64 = 24 * HOUR_NS;
const ETHEREUM: u64 = 1;
const ETH: u128 = 1_000_000_000_000_000_000;

/// A token contract of the stand-in's chain, with six decimals.
const TOKEN: &str = "0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48";
const FRIEND: &str = "0x3535353535353535353535353535353535353535";
const STRANGER: &str = "0x1212121212121212121212121212121212121212";

const TRANSFER: [u8; 4] = [0xa9, 0x05, 0x9c, 0xbb];
const APPROVE: [u8; 4] = [0x09, 0x5e, 0xa7, 0xb3];
const BALANCE_OF: [u8; 4] = [0x70, 0xa0, 0x82, 0x31];

fn canister_wasm(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../target/wasm32-unknown-unknown/release/{name}.wasm",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(&path).unwrap_or_else(|e| {
        panic!("cannot read {path} ({e}); build it with `cargo build -p {name} --target wasm32-unknown-unknown --release`")
    })
}

fn wallet_wasm() -> Vec<u8> {
    match std::env::var("WALLET_WASM") {
        Ok(path) => std::fs::read(&path).unwrap_or_else(|e| panic!("cannot read {path} ({e})")),
        Err(_) => canister_wasm("wallet"),
    }
}

fn evm_rpc() -> Principal {
    Principal::from_text("7hfb6-caaaa-aaaar-qadga-cai").unwrap()
}

fn claim_key() -> SigningKey {
    SigningKey::from_bytes(&[1; 32])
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

fn user(seed: u8) -> Principal {
    Principal::self_authenticating(&passkey(seed).public_key)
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
type ReadResult = Result<ByteBuf, WalletError>;

/// A transaction in the stand-in's pool.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
struct PooledTx {
    hash: String,
    from: String,
    chain_id: u64,
    nonce: u64,
    to: String,
    value: Nat,
    gas_limit: u64,
    max_fee_per_gas: Nat,
    max_priority_fee_per_gas: Nat,
    data: String,
}

/// A wallet claimed by a passkey, with the EVM account it made with a key
/// of the fiduciary subnet, and the stand-in for the EVM RPC canister at
/// that canister's id. The account holds ether and ten of the token.
struct Setup {
    pic: PocketIc,
    wallet: Principal,
    owner: Principal,
    account: Account,
}

fn setup() -> Setup {
    let pic = PocketIcBuilder::new()
        .with_fiduciary_subnet()
        .with_application_subnet()
        .build();
    let rpc = pic.create_canister_with_id(None, None, evm_rpc()).unwrap();
    pic.add_cycles(rpc, 100_000_000_000_000);
    pic.install_canister(
        rpc,
        canister_wasm("evm_rpc_mock"),
        encode_args(()).unwrap(),
        None,
    );
    let subnet = pic.topology().get_app_subnets()[0];
    let wallet = pic.create_canister_on_subnet(None, None, subnet);
    pic.add_cycles(wallet, 100_000_000_000_000);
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
        wallet_wasm(),
        encode_one(WalletArg::Init(init)).unwrap(),
        None,
    );
    let key = passkey(7);
    let owner = user(7);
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
    let account = (0..200)
        .find_map(|_| {
            pic.tick();
            let listed: Result<Vec<Account>, WalletError> =
                query(&pic, wallet, owner, "accounts", ());
            listed
                .unwrap()
                .into_iter()
                .find(|account| account.kind == AccountKind::Evm)
        })
        .expect("the wallet made no EVM account");
    let setup = Setup {
        pic,
        wallet,
        owner,
        account,
    };
    setup.mock::<()>("mock_set_token", (ETHEREUM, TOKEN, Some(6u8)));
    setup.mock::<()>(
        "mock_set_token_balance",
        (
            ETHEREUM,
            TOKEN,
            &setup.account.address,
            Nat::from(10_000_000u32),
        ),
    );
    setup.mock::<()>(
        "mock_set_balance",
        (ETHEREUM, &setup.account.address, Nat::from(ETH)),
    );
    setup
}

/// The data of a token's `transfer` or `approve`: the selector, an address
/// and an amount.
fn token_data(selector: [u8; 4], address: &str, amount: [u8; 32]) -> Vec<u8> {
    let mut data = selector.to_vec();
    data.extend([0; 12]);
    data.extend(unhex(address));
    data.extend(amount);
    data
}

fn word(amount: u128) -> [u8; 32] {
    let mut word = [0; 32];
    word[16..].copy_from_slice(&amount.to_be_bytes());
    word
}

fn unhex(text: &str) -> Vec<u8> {
    let digits = text.strip_prefix("0x").unwrap_or(text);
    (0..digits.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&digits[at..at + 2], 16).unwrap())
        .collect()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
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

impl Setup {
    fn mock<R: CandidType + for<'de> Deserialize<'de>>(
        &self,
        method: &str,
        args: impl ArgumentEncoder,
    ) -> R {
        update(&self.pic, evm_rpc(), Principal::anonymous(), method, args)
    }

    /// A call of the token contract from the wallet's EVM account.
    fn call(&self, data: Vec<u8>, value: u128) -> Action {
        self.call_of(TOKEN, data, value)
    }

    fn call_of(&self, contract: &str, data: Vec<u8>, value: u128) -> Action {
        Action::EvmCall(EvmCallRequest {
            from: self.account.id,
            chain: ETHEREUM,
            to: contract.to_string(),
            value: Nat::from(value),
            data: ByteBuf::from(data),
            fee: None,
        })
    }

    /// A transfer of `amount` of the token's smallest units to `to`.
    fn pays(&self, to: &str, amount: u128) -> Action {
        self.call(token_data(TRANSFER, to, word(amount)), 0)
    }

    fn propose(&self, caller: Principal, action: Action) -> PendingResult {
        update(&self.pic, self.wallet, caller, "propose", (action,))
    }

    fn act(&self, caller: Principal, method: &str, id: ActionId) -> PendingResult {
        update(&self.pic, self.wallet, caller, method, (id,))
    }

    /// Open action `id` as the wallet's page shows it to the owner.
    fn shown(&self, id: ActionId) -> Approval {
        let waiting: Result<Waiting, WalletError> =
            query(&self.pic, self.wallet, self.owner, "waiting", ());
        waiting
            .unwrap()
            .approvals
            .into_iter()
            .find(|approval| approval.id == id)
            .expect("the action is open")
    }

    fn approve_shown(&self, id: ActionId, shown: [u8; 32]) -> PendingResult {
        update(
            &self.pic,
            self.wallet,
            self.owner,
            "approve_shown",
            (id, ByteBuf::from(shown.to_vec())),
        )
    }

    /// The owner's passkey approves on the wallet's page what it shows.
    fn approve_on_page(&self, id: ActionId) -> PendingResult {
        self.approve_shown(id, hash_of(&self.shown(id)))
    }

    /// `principal` joins with `role`: it asks, the owner approves on the
    /// wallet's page, and it runs its own request.
    fn joins(&self, principal: Principal, role: Role) -> Principal {
        let asked: PendingResult = update(
            &self.pic,
            self.wallet,
            principal,
            "request_join",
            (format!("{role:?}"), Some(role)),
        );
        let id = asked.unwrap().id;
        assert_eq!(self.approve_on_page(id).unwrap().state, ActionState::Ready);
        let ran = self.act(principal, "execute", id).unwrap();
        assert_eq!(ran.state, ActionState::Executed(Outcome::Done));
        principal
    }

    /// The owner adds `address` as the contact `name`, and its day passes.
    fn contact(&self, name: &str, address: &str) {
        let add = Action::SetContact {
            id: None,
            name: name.to_string(),
            addresses: vec![ContactAddress {
                kind: AccountKind::Evm,
                address: address.to_string(),
            }],
        };
        let id = self.propose(self.owner, add).unwrap().id;
        self.pic.advance_time(Duration::from_nanos(DAY_NS));
        let ran = self.act(self.owner, "execute", id).unwrap();
        assert_eq!(ran.state, ActionState::Executed(Outcome::Done));
    }

    fn pool(&self) -> Vec<PooledTx> {
        self.mock("mock_pool", (ETHEREUM,))
    }

    /// How many of the token's smallest units `holder` holds.
    fn tokens(&self, holder: &str) -> u128 {
        let held: Nat = self.mock("mock_token_balance", (ETHEREUM, TOKEN, holder));
        u128::try_from(held.0).unwrap()
    }

    fn token_reads(&self) -> u64 {
        self.mock("mock_token_reads", ())
    }

    fn read(&self, caller: Principal, args: EvmReadArgs) -> ReadResult {
        update(&self.pic, self.wallet, caller, "evm_read", (args,))
    }

    /// The balance the token's contract answers for `holder`.
    fn balance_of(&self, holder: &str) -> EvmReadArgs {
        let mut data = BALANCE_OF.to_vec();
        data.extend([0; 12]);
        data.extend(unhex(holder));
        EvmReadArgs {
            chain: ETHEREUM,
            to: TOKEN.to_string(),
            data: ByteBuf::from(data),
            from: None,
        }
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
}

#[test]
fn an_owners_token_transfer_is_one_transaction_that_carries_its_data() {
    let s = setup();
    let address = &s.account.address;
    let data = token_data(TRANSFER, FRIEND, word(5_000_000));
    // A lower-case contract is kept in its checksummed form.
    let proposed = s
        .propose(s.owner, s.call_of(&TOKEN.to_lowercase(), data.clone(), 0))
        .unwrap();
    let Action::EvmCall(call) = &proposed.action else {
        panic!("{proposed:?}");
    };
    assert_eq!(call.to, TOKEN);
    // The proposer is an owner and the default quorum is one.
    assert_eq!(proposed.state, ActionState::Ready);
    assert_eq!(proposed.approvals, [s.owner]);
    // The wallet asked the token for its decimals, once.
    assert_eq!(s.token_reads(), 1);

    let shown = s.shown(proposed.id);
    assert_eq!(
        shown.words,
        format!(
            "Send 5 of the token at {TOKEN} on Ethereum from “{}” ({address}) to {FRIEND}.",
            s.account.label
        )
    );
    assert_eq!(
        shown.details,
        [
            "The token's contract says it has 6 decimals: that is 5000000 of its smallest units."
                .to_string(),
            "The contract is not one of the wallet's contacts: check its address.".to_string(),
            format!("The call's data, 68 bytes: 0x{}", hex(&data)),
        ]
    );
    // The guard reads no contract call, and the page says so.
    assert_eq!(shown.guard[0], "Guard: not checked.");
    assert!(shown.flagged);

    let ran = s.act(s.owner, "execute", proposed.id).unwrap();
    let ActionState::Executed(Outcome::Sent(receipt)) = ran.state else {
        panic!("not sent: {ran:?}");
    };
    assert_eq!(
        (receipt.account, receipt.chain),
        (s.account.id, Chain::Evm(ETHEREUM))
    );
    let pool = s.pool();
    assert_eq!(pool.len(), 1);
    let sent = &pool[0];
    assert_eq!(
        (&sent.hash, &sent.from, sent.to.as_str()),
        (&receipt.tx_id, address, TOKEN)
    );
    assert_eq!(sent.data, hex(&data));
    assert_eq!(sent.value, Nat::from(0u8));
    // Half again as much gas as the providers estimate for the call.
    assert_eq!(sent.gas_limit, 78_000);

    // Mined, the token moved; the ether paid only the gas.
    let mined: Vec<String> = s.mock("mock_mine", (ETHEREUM,));
    assert_eq!(mined, std::slice::from_ref(&receipt.tx_id));
    assert_eq!(s.tokens(FRIEND), 5_000_000);
    assert_eq!(s.tokens(address), 5_000_000);
    let held: Nat = s.mock("mock_balance", (ETHEREUM, address));
    assert_eq!(held, Nat::from(ETH - 52_000 * 12_000_000_000));

    // An approve of any amount, and what the chain kept of it.
    let any = token_data(APPROVE, FRIEND, [0xff; 32]);
    let approve = s.propose(s.owner, s.call(any, 0)).unwrap();
    assert_eq!(
        s.shown(approve.id).words,
        format!(
            "Let {FRIEND} spend any amount of the token at {TOKEN} on Ethereum that “{}” \
             ({address}) holds.",
            s.account.label
        )
    );
    s.act(s.owner, "execute", approve.id).unwrap();
    s.mock::<Vec<String>>("mock_mine", (ETHEREUM,));
    let allowed: Option<String> =
        s.mock("mock_token_allowance", (ETHEREUM, TOKEN, address, FRIEND));
    assert_eq!(allowed, Some("ff".repeat(32)));
}

#[test]
fn a_call_is_checked_before_it_is_proposed() {
    let s = setup();
    let other: Result<Account, WalletError> = update(
        &s.pic,
        s.wallet,
        s.owner,
        "add_account",
        (AddAccountArgs {
            kind: AccountKind::InternetComputer,
            label: "Savings".to_string(),
        },),
    );
    let not_evm = other.unwrap().id;
    type Change<'a> = &'a dyn Fn(&mut EvmCallRequest);
    let call = |change: Change| {
        let Action::EvmCall(mut call) = s.pays(FRIEND, 1) else {
            unreachable!()
        };
        change(&mut call);
        s.propose(s.owner, Action::EvmCall(call))
    };
    let refusals: [(Change, &str); 7] = [
        (&|call| call.from = not_evm, "not an EVM account"),
        (&|call| call.chain = 8_453, "does not track"),
        (
            &|call| call.data = ByteBuf::from(vec![1, 2, 3]),
            "name its function",
        ),
        (&|call| call.data = ByteBuf::from(vec![0; 8_193]), "at most"),
        (&|call| call.to = "0x00".to_string(), "`to`"),
        (
            &|call| call.to = format!("0x{}", "00".repeat(20)),
            "zero address",
        ),
        (&|call| call.fee = Some(Nat::from(0u8)), "fee cap"),
    ];
    for (change, why) in refusals {
        let Err(WalletError::InvalidArgument(reason)) = call(change) else {
            panic!("a call was taken that should fail with: {why}");
        };
        assert!(reason.contains(why), "{reason}");
    }
    assert!(matches!(
        call(&|call| call.from = 99),
        Err(WalletError::NotFound(_))
    ));
    // None of them cost the wallet a read of the token.
    assert_eq!(s.token_reads(), 0);
    // A token that does not say its decimals is counted in its smallest units.
    s.mock::<()>("mock_set_token", (ETHEREUM, TOKEN, None::<u8>));
    let proposed = s.propose(s.owner, s.pays(FRIEND, 1_500_000)).unwrap();
    let shown = s.shown(proposed.id);
    assert!(
        shown
            .words
            .starts_with("Send 1500000 of the smallest units of the token at"),
        "{}",
        shown.words
    );
    assert_eq!(
        shown.details[0],
        "The token's contract did not say how many of its smallest units make one token."
    );
}

#[test]
fn an_operators_call_pays_only_whom_the_owners_know_and_only_the_page_approves_it() {
    let s = setup();
    let operator = s.joins(user(20), Role::Operator);
    let agent = s.joins(user(21), Role::Proposer);
    let address = s.account.address.clone();

    // A proposer, the owner's agent, proposes transfers and no call.
    assert!(matches!(
        s.propose(agent, s.pays(&address, 1)),
        Err(WalletError::Forbidden(reason)) if reason.contains("only transfers")
    ));
    // An operator's call pays an address the owners know, and no other.
    let unreadable = {
        let mut data = token_data(TRANSFER, &address, word(1));
        data.push(0);
        data
    };
    let refusals = [
        (s.pays(STRANGER, 1), "not a contact"),
        (
            s.call(token_data(APPROVE, STRANGER, word(1)), 0),
            "not a contact",
        ),
        (s.call(unreadable.clone(), 0), "cannot read whom"),
        (s.call(vec![0xd0, 0xe3, 0x0d, 0xb0], 1), "cannot read whom"),
        // To itself, yet with ether for a contract the owners do not know.
        (
            s.call(token_data(TRANSFER, &address, word(1)), 1),
            "to a contract that is not a contact",
        ),
    ];
    for (action, why) in refusals {
        let Err(WalletError::PolicyViolation(reason)) = s.propose(operator, action.clone()) else {
            panic!("an operator proposed {action:?}");
        };
        assert!(reason.contains(why), "{reason}");
    }
    assert_eq!(s.token_reads(), 0);
    // No request is answered by a call: the guard reads transfers.
    let asked: Result<wallet::Request, WalletError> = update(
        &s.pic,
        s.wallet,
        s.owner,
        "ask",
        ("send 2 of my tokens to my friend",),
    );
    let answer: PendingResult = update(
        &s.pic,
        s.wallet,
        operator,
        "propose_for",
        (asked.unwrap().id, s.pays(&address, 1)),
    );
    assert!(matches!(
        answer,
        Err(WalletError::InvalidArgument(reason)) if reason.contains("only a transfer")
    ));

    // Once the owner made the friend a contact, the operator's call is taken.
    s.contact("Friend", FRIEND);
    let own = s.propose(operator, s.pays(FRIEND, 2_000_000)).unwrap();
    assert_eq!(own.state, ActionState::Waiting);
    assert!(own.approvals.is_empty());
    let shown = s.shown(own.id);
    assert!(
        shown.words.ends_with(&format!("to “Friend” ({FRIEND}).")),
        "{}",
        shown.words
    );
    assert_eq!(
        shown.guard,
        [
            "Guard: not checked.",
            "The guard reads transfers, and this is a contract call: it checked nothing."
        ]
    );
    assert!(shown.flagged && shown.can_approve);

    // The operator approves nothing, by either door.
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
            (own.id, ByteBuf::from(hash_of(&shown).to_vec()))
        ),
        NOT_AN_APPROVER
    );
    // The owner approves a call only with the wallet's words for it shown.
    assert!(matches!(
        s.act(s.owner, "approve", own.id),
        Err(WalletError::Forbidden(reason)) if reason.contains("on the wallet's own page")
    ));
    assert!(s.approve_shown(own.id, [0; 32]).is_err());
    // Nothing ran, and nothing was sent, before the approval.
    assert!(s.act(operator, "execute", own.id).is_err());
    assert!(s.pool().is_empty());
    assert_eq!(s.approve_on_page(own.id).unwrap().state, ActionState::Ready);
    assert!(
        s.audit()
            .contains(&(Some(s.owner), AuditEvent::ApprovedFlagged(own.id)))
    );

    // The operator runs what the owner approved.
    let ran = s.act(operator, "execute", own.id).unwrap();
    assert!(matches!(ran.state, ActionState::Executed(Outcome::Sent(_))));
    s.mock::<Vec<String>>("mock_mine", (ETHEREUM,));
    assert_eq!(s.tokens(FRIEND), 2_000_000);

    // A policy that lets proposers pay any address lets the operator
    // propose data the wallet cannot read; it still waits for the page,
    // which says the wallet cannot read it.
    let mut policy: Policy = {
        let read: Result<Policy, WalletError> = query(&s.pic, s.wallet, s.owner, "policy", ());
        read.unwrap()
    };
    policy.proposer_recipients = Some(ProposerRecipients::Any);
    let set = s.propose(s.owner, Action::SetPolicy(policy)).unwrap();
    s.pic.advance_time(Duration::from_nanos(7 * DAY_NS));
    s.act(s.owner, "execute", set.id).unwrap();
    let opaque = s.propose(operator, s.call(unreadable, 0)).unwrap();
    assert_eq!(opaque.state, ActionState::Waiting);
    let shown = s.shown(opaque.id);
    assert!(
        shown.words.ends_with("with data the wallet cannot read."),
        "{}",
        shown.words
    );
    assert!(
        shown
            .details
            .contains(&"The wallet cannot tell what this call does or whom it pays.".to_string())
    );
    assert!(shown.flagged);
    // And still no proposer's call.
    assert!(matches!(
        s.propose(agent, s.pays(&address, 1)),
        Err(WalletError::Forbidden(_))
    ));
}

#[test]
fn a_daily_limit_releases_a_transfer_and_never_a_call() {
    let s = setup();
    let mut policy: Policy = {
        let read: Result<Policy, WalletError> = query(&s.pic, s.wallet, s.owner, "policy", ());
        read.unwrap()
    };
    let rule = policy
        .rules
        .iter_mut()
        .find(|rule| rule.kind == ActionKind::Transfer)
        .unwrap();
    rule.timelock_ns = HOUR_NS;
    rule.daily_limits = vec![DailyLimit {
        chain: Chain::Evm(ETHEREUM),
        amount: Nat::from(ETH / 2),
    }];
    let set = s.propose(s.owner, Action::SetPolicy(policy)).unwrap();
    s.pic.advance_time(Duration::from_nanos(7 * DAY_NS));
    s.act(s.owner, "execute", set.id).unwrap();

    // Within the limit, a transfer of ether needs no timelock.
    let transfer = Action::Transfer(TransferRequest {
        from: s.account.id,
        asset: Some(Chain::Evm(ETHEREUM)),
        to: FRIEND.to_string(),
        amount: Nat::from(ETH / 10),
        fee: None,
        memo: None,
    });
    let released = s.propose(s.owner, transfer).unwrap();
    assert_eq!(released.state, ActionState::Ready);
    assert_eq!(released.executable_after_ns, released.proposed_at_ns);

    // A call that sends the same ether, or none, waits out the rule's hour:
    // the limit counts what a transfer sends, and a call's data can move
    // what the limit never counted.
    for value in [ETH / 10, 0] {
        let call = s
            .propose(
                s.owner,
                s.call(token_data(TRANSFER, FRIEND, word(1)), value),
            )
            .unwrap();
        assert_eq!(
            call.executable_after_ns,
            call.proposed_at_ns + HOUR_NS,
            "{value}"
        );
        assert!(matches!(
            s.act(s.owner, "execute", call.id),
            Err(WalletError::TimelockActive { .. })
        ));
    }
    assert!(s.pool().is_empty());
}

#[test]
fn a_member_reads_a_contract_through_the_wallet_which_meters_it() {
    let s = setup();
    let viewer = s.joins(user(22), Role::Viewer);
    let address = s.account.address.clone();

    let held = s.read(viewer, s.balance_of(&address)).unwrap();
    assert_eq!(held.as_slice(), word(10_000_000));
    // Read as from an account of the wallet's, when the contract minds.
    let mut from = s.balance_of(FRIEND);
    from.from = Some(s.account.id);
    assert_eq!(s.read(s.owner, from.clone()).unwrap().as_slice(), [0; 32]);
    from.from = Some(99);
    assert!(matches!(
        s.read(s.owner, from),
        Err(WalletError::NotFound(_))
    ));

    // Members only: the wallet pays for each read.
    assert_eq!(
        refused(
            &s.pic,
            s.wallet,
            user(23),
            "evm_read",
            (s.balance_of(&address),)
        ),
        NOT_A_MEMBER
    );
    let mut wrong = s.balance_of(&address);
    wrong.chain = 56;
    assert!(matches!(
        s.read(viewer, wrong),
        Err(WalletError::InvalidArgument(reason)) if reason.contains("no EVM chain 56")
    ));
    let mut short = s.balance_of(&address);
    short.data = ByteBuf::from(vec![1, 2, 3]);
    assert!(matches!(
        s.read(viewer, short),
        Err(WalletError::InvalidArgument(_))
    ));
    // A call that reverts is the chain's error, in the chain's words.
    let mut reverts = s.balance_of(&address);
    reverts.data = ByteBuf::from(vec![1, 2, 3, 4]);
    assert!(matches!(
        s.read(viewer, reverts),
        Err(WalletError::ChainError(reason)) if reason.contains("execution reverted")
    ));
    // An answer longer than a word comes back whole: a string is three.
    s.mock::<()>("mock_set_token_symbol", (ETHEREUM, TOKEN, "USDC"));
    let mut symbol = s.balance_of(&address);
    symbol.data = ByteBuf::from(vec![0x95, 0xd8, 0x9b, 0x41]);
    let answer = s.read(viewer, symbol).unwrap();
    assert_eq!((answer.len(), &answer[64..68]), (96, &b"USDC"[..]));
    // The refused reads asked the providers nothing.
    assert_eq!(s.token_reads(), 4);

    // The hour's reads are for the whole wallet, and come back with time.
    let spent = 4;
    for _ in spent..MAX_EVM_READS_PER_HOUR {
        s.read(viewer, s.balance_of(&address)).unwrap();
    }
    assert!(matches!(
        s.read(s.owner, s.balance_of(&address)),
        Err(WalletError::Forbidden(reason)) if reason.contains("times an hour")
    ));
    // A call proposed then still is proposed, with its amount in the
    // token's smallest units, since the wallet could not ask its decimals.
    let proposed = s.propose(s.owner, s.pays(FRIEND, 1_000_000)).unwrap();
    assert!(
        s.shown(proposed.id)
            .words
            .starts_with("Send 1000000 of the smallest units"),
    );
    s.pic.advance_time(Duration::from_nanos(HOUR_NS + 1));
    s.read(viewer, s.balance_of(&address)).unwrap();
}
