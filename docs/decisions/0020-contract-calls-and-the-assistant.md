# 0020: Contract calls on EVM chains, and a frontend that calls anything and brings an assistant

Status: proposed, 2026-11-14. Behrad asked for it in the project thread, to be
built overnight without questions: "a complete ic-reactor v4 + Meant library
for our new front end canister that can easily call every function on icp and
specially EVM canister", whatever the backend needs for EVM function calls,
and an assistant "so user just put in their API key from anthropic". The
choices below were made without him, inside the safety rules of
[decision 0018](0018-passkey-approvals-and-frontend.md), which are not up for
change. Each is his to accept or change.

**Decision: the wallet gains one action, `EvmCall`, a transaction with data
from one of its EVM accounts, proposed, approved and run as a transfer is, and
one read, `evm_read`, a contract call that changes nothing. The frontend gains
a small library that calls any canister from the Candid it publishes and reads
and encodes EVM contract calls, two pages over it (Contracts, Canisters), and
an assistant: Claude, on the person's own Anthropic key, in the browser, with
tools that read and propose and no tool that approves, rejects or runs.
Nothing the frontend serves can approve; an owner approves each proposal with
a passkey on the wallet's own page.**

## Why

The wallet held EVM accounts and sent only a chain's own token from them. A
token such as USDC, a swap, a deposit: each is a call of a contract, and the
wallet had no action for one. The frontend could call only the wallet and the
ledgers it tracks. And an agent reached the wallet only through the MCP
server on its owner's computer ([decision 0007](0007-agent-proposer.md)).

## The wallet

### `EvmCall`

```candid
type EvmCallRequest = record {
  from : nat32;      // the EVM account whose key signs
  chain : nat64;     // the EIP-155 id of a chain the wallet tracks
  to : text;         // the contract
  value : nat;       // what it sends of the chain's own token, in wei
  data : blob;       // the selector and the arguments
  fee : opt nat;     // the most it pays in fees
};
```

- **One flow.** `propose` checks it, the policy's `Transfer` rule counts its
  approvals, and `execute` signs one EIP-1559 transaction with the account's
  threshold ECDSA key and sends it through the EVM RPC canister, as a
  transfer's. Gas is estimated with the data, and a call that would revert
  fails before anything is signed.
- **A daily limit never releases a call.** A limit is an amount of one asset
  (issue #20); the wallet
  cannot price what a call moves, so a call always needs its approvals.
- **The guard never clears a call.** The guard reads transfers against an
  owner's words ([decision 0019](0019-the-guard-decides.md)). No request is
  answered by a call (`propose_for` refuses one), the wallet's words say
  "Guard: not checked", the action is flagged, and so `approve` refuses it:
  only `approve_shown` on the wallet's own page approves a call, with the
  hash of what the page showed.
- **The wallet's words.** The wallet reads two calls: an ERC-20 token's
  `transfer(address,uint256)` and `approve(address,uint256)`, and only when
  the data is exactly the selector and two words. For those it says who is
  paid or who may spend, and the amount, with the decimals the token's
  contract answered when the call was proposed; when the contract did not
  answer, the amount is in the token's smallest units. It never shows a
  token's symbol, which anyone can give a token: the contract's address
  names it. An `approve` of the largest amount is called what it is, "any
  amount". Every other call is shown as its contract, its value and every
  byte of its data, with "the wallet cannot tell what this call does".
- **Rule 4 for calls.** A member whose approval does not count (an operator)
  proposes only what the wallet can read as paying addresses the owners know
  ([decision 0015](0015-contacts.md)): a token's `transfer` to one of the
  wallet's own accounts or a contact, or its `approve` of one. Data the
  wallet cannot read may pay anyone, so only an owner proposes it, unless
  the owners' policy lets proposers pay any address. A proposer, the role of
  the MCP agent, still proposes transfers only.
- **Bounds.** At most 8 KiB of data, a contract other than the zero address,
  data that names a function (a call with none is a transfer).

### `evm_read`

`evm_read : (record { chain; to; data; from : opt nat32 }) -> (variant { Ok :
blob; Err })`: what a call returns at the chain's latest block, as at least
two of three providers agree. It sends nothing. A browser cannot ask the EVM
RPC canister itself, which charges cycles for each call, so the wallet asks
and pays. Members only, and at most 120 reads an hour for the whole wallet,
the decimals a proposal asks for among them. It is an update call: every
replica makes the outcalls.

## The frontend's library

The pages were written against the wallet's generated module. These files
make the rest of the Internet Computer and of an EVM chain callable from a
page, on ic-reactor 4 and Meant, with nothing added to either library:

| File | What it is |
| --- | --- |
| `ui/src/ic/meant.ts` | Meant's Candid compiler (`@meantjs/cli`, WebAssembly), fetched when a page first reads an interface |
| `ui/src/ic/any.ts` | Any canister: its certified `candid:service` metadata, read with `readState`; a contract and schemas from it (`@meantjs/schema/contract`); a call through ic-reactor's client. `useCanisters`, `useInterface`, `useMethodCall`, `usePastedInterface` |
| `ui/src/logic/json.ts` | Candid values as JSON and back, checked against the method's schema before a call is sent: a nat as digits in a string, a principal as text, a blob as hex, a variant as `{ tag, value }` |
| `ui/src/logic/abi.ts` | The Solidity ABI for elementary types and arrays of them: `encodeCall`, `decodeResult`, `readFunction("balanceOf(address) returns (uint256)")` |
| `ui/src/ic/evm.ts` | Contract reads through the wallet: `useEvm(wallet).read`, `.token`, `useEvmToken` |
| `ui/src/logic/tools.ts` | What a page or the assistant proposes, built and worded in one place |

A call from the Canisters page or the assistant runs as the signed-in
person, never as the wallet: it cannot move the wallet's funds. A method that
changes state is called only from the Canisters page, by the person, under a
notice that it changes the canister's state as them and cannot be taken back;
the assistant's `canister_read` refuses one. An interface is
taken from the IC's certified state, or pasted by the person when the
canister publishes none, and the page says which.

**Left out: a canister call made by the wallet itself.** "Call any method of
any canister as the wallet" is the largest power a wallet can have (it is
every ICRC-2 approval and every DAO vote), the wallet could say of it only
"calls method x with these bytes", and extensions
([decision 0018](0018-passkey-approvals-and-frontend.md), "What it takes")
already are the reviewed way to add one kind of call. It needs its own
decision.

## The pages

- **Contracts.** Propose a token's transfer, a spending permission, or any
  function by its Solidity signature, with what will be proposed shown in
  words before it is; read a contract.
- **Canisters.** Open any canister by its id, see its methods, call one with
  JSON checked against its types.
- **Assistant.** Below.
- The menu changes pages without a reload, so the session, the cache and a
  conversation stay; each page still has its own address and prerendered
  file.

## The assistant

Claude, called from the browser with `@anthropic-ai/sdk` and the person's own
API key. `ui/src/logic/assistant.ts` is the loop and the tools, with no
network in it; `ui/src/ic/anthropic.ts` is the one file that imports the SDK;
`ui/src/ic/toolbox.ts` runs the tools as calls of the wallet by the signed-in
member.

- **Thirteen tools, none that approves.** Eight read (`wallet_overview`,
  `wallet_balance`, `wallet_waiting`, `wallet_history`, `evm_token`,
  `evm_read`, `canister_interface`, `canister_read`) and five propose
  (`propose_transfer`, `propose_token_transfer`, `propose_token_approval`,
  `propose_contract_call`, `propose_contact`). There is no tool for
  `approve`, `approve_shown`, `reject` or `execute`, and no code path from
  the assistant to them: a unit test pins the list, and a lint rule keeps the
  SDK in its one file.
- **It has the member's power and no more.** Every tool is a call the page
  could make itself. What the wallet refuses an operator, it refuses the
  assistant: the limit is in the canister, not in the prompt.
- **The person says yes to each proposal.** Before a proposing tool runs, the
  page shows what would be proposed, in words built by the page from the
  tool's input, not written by the model, with the name of an account or a
  contact beside the address it pays when the wallet knows exactly one. The person can turn the question
  off for a conversation. Either way the owner still approves on the
  wallet's page, where the wallet's own words and the guard's are shown.
- **What it reads is data.** A token's symbol, a contact's name, a canister's
  answer and an owner's request can hold text written to steer a model. The
  system prompt says so, and the design does not rest on the prompt: the
  worst a steered assistant can do is propose, which a person and then an
  owner must both accept.
- **The key.** It stays in the page's memory, or in `sessionStorage` for the
  tab when the person ticks the box, and is sent to `api.anthropic.com` in
  the request's header and nowhere else. No canister call carries it and
  nothing logs it. The page says that the questions, and what the assistant
  reads of the wallet to answer them, go to Anthropic.
- **An uploaded UI can read a remembered key.** An owner can let an uploader
  replace the frontend's files (decision 0018). Such files run on the same
  origin, so they could read a key the person asked the tab to remember, as
  they could show a form that asks for one. This is the trust decision 0018
  already describes for an uploaded UI; the default is to remember nothing.
- **The model** is the person's choice, Claude Opus 5.5 by default, with
  adaptive thinking, prompt caching of the tools and system prompt, and a
  cap of 16 rounds of tools for one message.

## The frontend's policy

The frontend canister's Content-Security-Policy, and only its, gains two
sources. The wallet's own page keeps the policy it had.

| Directive | Added | For |
| --- | --- | --- |
| `script-src` | `'wasm-unsafe-eval'` | Meant's compiler is WebAssembly. It allows compiling WebAssembly, not `eval` |
| `connect-src` | `https://api.anthropic.com` | The assistant |

Trusted Types, `default-src 'none'` and the rest stand. A unit test pins that
the two policies differ by exactly these.

## The build

`app.js` was one file. It is now split (esbuild's code splitting): what every
page needs loads at once, and six pages load when opened. Anthropic's SDK
loads only with the Assistant, and the compiler only when an interface is
read. Files are named by their content, the build writes
`canisters/wallet/frontend/files.rs`, the list the wallet embeds them by, and
CI still compares the committed directory with a clean build's.

| What | Bytes | Budget |
| --- | --- | --- |
| Loaded at once (`app.js` and what it imports) | 576,516 | 600,000 |
| The Assistant, with Anthropic's SDK | 395,643 | 420,000 |
| Meant's compiler, gzipped | 589,371 | 620,000 |
| `app.css` | 44,219 | 48,000 (was 46,000) |

Measured from the build of 2026-11-14.

## The safety rules of decision 0018, one by one

1. **Only the wallet's page approves.** Unchanged. No new call approves,
   rejects or adds an owner; `EvmCall` is approved by `approve_shown` alone.
2. **The page, its words and the policy ship in the signed release.** The
   words for a call are in `words.rs`. The frontend's wording of a proposal
   is for the person proposing; the owner reads the wallet's.
3. **An uploader only uploads.** Unchanged.
4. **Frontend members propose, and pay only known recipients.** Extended to
   calls as above, and tested (`evm_calls.rs`).
5. **One approval restores the default UI.** Unchanged; the default UI is
   now more files, installed from the same list.
6. **The frontend has no power over the wallet's code.** Unchanged.
7. **No association files.** Unchanged.
8. **A name only beside its address.** The words for a call show addresses,
   and a contact's name only beside its address.

## Open, for Behrad

- **An operator's plain transfer that answers no request** still shows no
  guard line and is not flagged, as before this decision. The assistant can
  propose one to a known recipient. Whether every transfer from the frontend
  should be flagged for the page is a choice of its own.
- **Calls as the wallet to canisters** (above).
- **The guard for calls.** A guard that reads a token transfer against an
  owner's words would let `propose_for` answer a request with one.
- **Not run on mainnet.** Nothing here was deployed. It was run against
  PocketIC with the EVM RPC stand-in, and in a browser against that, with
  Anthropic's API answered by a script: no call was made to Anthropic.

## What each "cannot" is tested by

| Claim | Test |
| --- | --- |
| A call runs as one transaction that carries its data | `an_owners_token_transfer_is_one_transaction_that_carries_its_data` |
| `approve` refuses a call; only the page's `approve_shown` approves | `an_operators_call_pays_only_whom_the_owners_know_and_only_the_page_approves_it` |
| An operator's call pays only known addresses; a proposer proposes none | the same test |
| A daily limit never releases a call | `a_daily_limit_releases_a_transfer_and_never_a_call` |
| Reads are members', and metered | `a_member_reads_a_contract_through_the_wallet_which_meters_it` |
| The assistant has no tool that approves, and asks before it proposes | `ui/test/assistant.test.ts` |
| The SDK and the compiler are imported by one file each | `ui/test/lint.test.ts` |
| The frontend's policy adds two sources and nothing else | `the_frontends_policy_adds_anthropic_and_webassembly_and_nothing_else` |
| Every file of the default UI is served, with the frontend's policy | `the_wallet_installs_its_frontend_and_alone_controls_it` |
