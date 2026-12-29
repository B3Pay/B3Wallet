# 0019: The guard reads a transfer when the agent proposes it, and the wallet's page shows what it said

Status: accepted, 2026-11-13. Behrad chose "Drop terms, guard decides" in the
project thread, over keeping the terms step of
[decision 0014](0014-confirmed-terms.md) on the passkey build.

**Decision: the wallet runs its guard inside `propose_for`, the update call in
which an agent proposes a transfer for an owner's request, and keeps what the
guard said with the action. The wallet's own page shows the request and the
guard's sentences under the transfer, and an approval there covers them. A
transfer the guard did not clear is approved only on that page, as "approve
anyway", and the audit log records it. An owner writes a request on the
wallet's page, with their passkey. The agent writes no terms.**

## Why

Three things were true of the passkey build
([decision 0018](0018-passkey-approvals-and-frontend.md)) on 2026-11-13, the
day it went onto the mainnet wallet:

1. **The guard was advice from one node.** `guard_check` is a query
   ([decision 0012](0012-guard-in-wallet.md)): one replica answers it, and
   nothing certifies the answer. Only the old Approvals page asked it.
   `propose_for`, `approve` and `execute` never did.
2. **No page showed it to the one who approves.** The wallet's page approves
   with a passkey and showed the action's words only. The frontend's members
   are operators, who are not asked the guard's opinion, and its Approvals
   page could not sign as an owner any more.
3. **No page wrote a request or confirmed terms.** Both were owner calls on
   the old page. So the agent's whole flow, request, terms, transfer, was
   closed on the new build.

Terms could have been moved to the wallet's page. That would have put the
terms reader, `@meantjs/consent/terms`, into the page that ships in the
wallet's signed release and is written without a build, and kept four steps
for the owner: write, confirm terms, approve, run.

| Option | What it is | For | Against |
| --- | --- | --- | --- |
| **A. The guard at the proposal, shown on the page** | `propose_for` runs the guard and keeps its reading. The page shows it. An approval's hash covers it | Every replica of the subnet makes the reading, in an update call, so no one node answers for the guard. The owner reads the verdict where they approve. Two steps for the owner: write, approve. One call for the agent | Each proposal for a request costs the wallet a guard run. The guard can be wrong and can be unsure, and nothing exact stands behind it any more: the amount, the token and the recipient are checked by a model's reading of the owner's words, not by terms the owner confirmed |
| B. A, and keep the terms | As A, with terms confirmed on the wallet's page | Two checks, one of them exact | The terms reader in the approve page. Four steps. Two things for the owner to read that say nearly the same |
| C. The guard blocks | `execute` refuses a transfer the guard did not clear | No flagged transfer runs | The guard flags transfers that are right, so an owner needs a way past it, which is A's "approve anyway" |

## What changes

- **`propose_for`** runs the guard on a transfer that answers a request
  (`guard::at_proposal`), with the request's words, the wallet's accounts,
  tokens and contacts as they are then, the proposer's label and the memo. It
  stores a `StoredGuard` with the action: the words it read, and either a
  reading (the class, each field's verdict, the request's flags, the flags of
  the label and the memo) or why it did not run. A transfer the guard flags
  is still proposed: the guard adds words for the approver and refuses
  nothing. The stored action gains one optional field, so an action stored
  before this decision reads with none.
- **The words.** `words::guard_words` writes the reading as sentences, in the
  canister: "You asked: “…”", then a heading ("Guard: this is what you
  asked.", "…with a warning.", "Guard: this is not what you asked.", "Guard:
  not fully checked.", "Guard: not checked."), then one sentence for each
  thing to weigh. `flagged` is true unless the guard read the request, found
  the amount, asset and recipient to be what it asks, was sure of its
  reading, and found no pressing words in the proposer's label or the memo.
  Never checked is flagged: a transfer the guard did not read (no model
  loaded, a request it cannot read), one proposed before this decision, and
  an agent's transfer that answers no request.
- **`Approval`**, what `approvals` returns for each open action, gains
  `request`, `guard` and `flagged`. Every member reads it, so the agent
  learns what the guard said of its transfer.
- **`waiting`**, a new member query, is the page's one read: the open
  actions, the open requests in the wallet's words, and whether the caller
  may write one. One read is one passkey prompt.
- **`approve_shown`**'s hash now covers the request line and the guard's
  sentences after the action's words and details. A page that showed a
  flagged transfer without its flags, or with others, approves nothing. When
  the action is flagged, the log gains `ApprovedFlagged(action)` after
  `Approved(action)`.
- **`approve`** refuses a transfer the guard read and did not clear: "the
  guard flagged action N: approve it on the wallet's own page, which shows
  why". It is not gated on a transfer the guard did not read.
- **The wallet's page** shows the request, the heading and the sentences
  under the transfer, names its button "Approve anyway with my passkey" when
  the action is flagged, and has a section "Requests to your agent": the open
  requests, each with a Close button, and a box that writes a request with
  `ask`, at most 280 bytes. `ask` and `close_request` were already owner
  calls.
- **The agent's tools** (`mcp/`). `wallet_propose_terms` is gone.
  `wallet_propose_transfer` returns what the guard said and, when it is
  flagged, tells the agent to tell the user and not to propose again.
  `wallet_pending` shows the same for each open transfer. A request that
  still carries confirmed terms takes only a transfer within them, as before.
  Since 2026-11-29 `wallet_propose_transfer` proposes nothing without a
  request: on the mainnet wallet the agent twice proposed straight from a
  chat message, and the owner read "Guard: not checked" and asked why the
  guard was not working. The tool now answers the agent with what to do,
  ask the user to write the request on the wallet's page first. The wallet
  itself still takes such a transfer from another client, and shows it as
  not checked.
- **The default UI** repeats the stored sentences under each open transfer,
  for every member, and no longer asks `guard_check` or offers a terms step.
  Its log names an approval over the guard.

## What it does not do

- **It does not prove the guard understood.** Consensus proves that the
  pinned model ran on exactly these words and this transfer, and that the
  sentences shown are the ones it produced. It does not prove the model read
  the words as the owner meant them.
- **It blocks nothing.** `execute` is unchanged. The gate is the owner's
  approval, and "approve anyway" is one more tap of the same button.
- **It is not exact.** The terms of decision 0014 were. The wallet's own
  rules still are: a proposer pays only the wallet's accounts, the owners'
  contacts or an address written in the request
  ([decision 0015](0015-contacts.md)), and the policy's limits and quorum
  apply as before.
- **The reading is of the moment of the proposal.** A contact or an account
  renamed afterwards changes the action's words, which the approval's hash
  covers, and not the guard's stored sentences.

## Left out

- **The wallet's terms methods stay** (`propose_terms`, `confirm_terms`,
  `decline_terms`), so the interface loses nothing. No page and no tool calls
  them. An agent that called `propose_terms` itself would only make its
  owner's request take no transfer, until the owner closes it and writes it
  again.
- **A request has no end.** It stays open until a transfer answers it or an
  owner closes it. The terms gave it one.
- **The guard's cost is the owners'.** What bounds it: a request takes one
  open answer, a wallet holds at most 16 open requests, and a proposer at
  most 8 open actions.
- **`guard_check`** stays, as a free query for owners and approvers. Nothing
  shipped calls it.
- **Approve and run are still two steps**, the second on the frontend.
  ([Decision 0023](0023-the-wallet-runs-what-is-approved.md) made them one for
  a transfer and a contract call: the wallet sends what an approval
  released.)

## What each check is tested by

`tests/integration/tests/passkey_frontend.rs`. Each test below failed once
with its check broken in the wallet, and passes with it whole:

| Check broken | Test that then fails |
| --- | --- |
| `approve_shown`'s hash leaves the request and the guard's sentences out | `the_page_shows_the_request_and_what_the_guard_said_and_an_approval_covers_both` |
| an approval of a flagged action is not recorded | the same |
| a transfer the guard did not read counts as clean | the same |
| a proposer may write a request | the same |
| `propose_for` does not run the guard | the same |
| an agent's transfer for no request is shown without a flag | `an_agents_transfer_for_no_request_is_shown_as_unchecked` |
| `approve` takes a transfer the guard flagged | `the_guard_decides_when_the_agent_proposes` |

The last test needs the guard's file (`GUARD_BIN`, 44 MB, not in the
repository) and passes without checking anything when it is unset, as CI
runs it. The first six were run so on 2026-11-13, without a model: the guard
then says it read nothing. The last ran the same day on Behrad's Mac, where
the file is, in PocketIC 16.1.0 at commit `c80e228`: it passed, and with
`approve`'s check off, `approve` took a transfer of ten times the amount
asked and the test failed there.

That run also corrected the test: for a transfer that is what the owner
asked, the guard's sentences end with "Not checked: chain, from, memo, fee.",
which names what the owner's words did not speak of.

The words of the guard (`words::tests`) and of the agent's tools
(`mcp/test/tools.test.ts`) are pinned by unit tests.

An agent's transfer proposed under a release from before this decision has
no reading kept with it. After the upgrade the page shows it with the
owner's words and "Guard: not checked", and approving it is recorded as
approving anyway
(`an_agents_transfer_from_the_previous_release_is_shown_as_not_checked`, in
`tests/integration/tests/wallet.rs`, which CI runs against the pull
request's base). It also passed against the build the mainnet wallet ran on
2026-11-13, commit `c0b1c6a`.

## Measured

In Chromium (headless) with a virtual authenticator, on icp-cli's local
network, with the agent's MCP server driven over stdio, on 2026-11-13. The
wallet had no guard model, so the guard said "not checked":

| Step | Prompts |
| --- | --- |
| Read what waits: the actions and the requests | 1 |
| Write a request | 1 |
| Approve, or approve anyway | 1 |

The agent's second transfer for the same request was refused by the wallet
("request 1 already has action 3"). The log read: wrote request 1, proposed
action 3, approved action 3, approved action 3 anyway.

Bytes, as the wallet serves them (and after `gzip -9`): `approve.html` 2,909
(1,114), `approve.js` 20,536 (6,175), `approve.css` 2,208 (855). The
frontend's `app.js` is 597,681 (190,158), 858 bytes less than before. The
wallet's Wasm is 7,950,677 bytes, 138,718 more.

`propose_for` with the guard took 194,658,156 and 171,205,835 cycles in the
PocketIC run with the guard's file (above), which charges as a 13-node subnet: about 0.17B to 0.19B a
proposal, the whole call. Before it was built the estimate was 0.12B, from
the 175M to 299M instructions a check took as a query
([decision 0012](0012-guard-in-wallet.md)). Not measured: the same on
mainnet.

## On mainnet

The test wallet `w7ojd-oyaaa-aaaay-aad6a-cai` was upgraded to this decision's
build on 2026-11-13, at commit `6c295cf`, with
`scripts/try-mainnet.sh upgrade` and nothing else, after its owner's word.
Read from the controller's computer afterwards:

- The wallet's module hash is the SHA-256 of the build, `3abc1fa0…edec`, and
  its controller is unchanged.
- The upgrade cost the wallet 38.4B cycles. No canister was created, no claim
  opened and no snapshot taken.
- The wallet's page answers 200 and has the section "Requests to your agent";
  its `approve.js` has "Approve anyway with my passkey".
- The frontend still served the UI of the release before, which shows none of
  the guard's sentences. That is finding 13 of
  [decision 0018](0018-passkey-approvals-and-frontend.md), fixed after this
  upgrade and not installed there yet.

Not seen there yet: a request written on the page, the guard's reading of a
proposal, which also shows whether the guard's file was loaded again after
the upgrade, and what a proposal costs.
