# 0023: The wallet sends a transfer once an approval gives it its quorum

Status: accepted, 2026-11-28. Behrad chose "the wallet runs it itself" in the
project thread, over the agent running it, a passkey session on the page, and
the frontend running it.

**Decision: the approval that gives a transfer or a contract call its quorum
is the word to send it. The wallet's timer then starts it as the wallet,
right after that approval or when its timelock ends, by the path a member's
`execute` takes. It starts each one once. The wallet's page tells whoever may
approve that approving sends, and an approval there covers that sentence.
Every other action is still run by a member.**

## Why

[Decision 0018](0018-passkey-approvals-and-frontend.md) split approving from
running (its point 7 of the approve page): `execute` can outlast one call,
the page's client then polls with signed reads, and each read asks the
passkey again. So the wallet's page approves, and "a member that does not
sign with a passkey runs the action". [Decision
0019](0019-the-guard-decides.md) left it there: "Approve and run are still
two steps, the second on the frontend."

On 2026-11-28 the owner of the mainnet wallet approved an agent's transfer on
the wallet's page (action 8) and asked whether it had arrived. It had not:
it was ready, and nobody had run it. An approval that reads "Approved" and
sends nothing is a surprise, and the second step lives on another origin,
behind another sign-in.

The wallet already runs transfers itself in one case. Its timer goes on with
a transfer whose outcome it does not know: `sending::settle` calls
`sending::execute` as the wallet, and the audit log names the wallet as who
ran it. Starting an approved transfer is the same call, one step earlier.

| Option | What it is | For | Against |
| --- | --- | --- | --- |
| **A. The wallet starts it** | The approval that completes the quorum marks the action; the timer starts it, now or when the timelock ends | One tap, one passkey prompt: the approving call returns before anything is sent. No new caller, role or key. The same checks as a member's `execute`. Nothing waits on a member coming back | No pause between approving and sending. The page does not learn how it ended without one more read |
| B. The agent runs it | A proposer may `execute` a transfer it proposed, with a tool for it | A small change | Nothing runs while the agent is not. The agent picks the moment. A role that could only ask now also acts |
| C. A passkey session | The passkey signs a delegation for a minute or two; the page approves, runs and polls with it | The page shows how it ended | A key in the page that signs without a prompt, which decision 0018 chose passkeys to avoid |
| D. The frontend runs it | The default UI runs what is ready while it is open | No change to the wallet | Only while a member has the frontend open and signed in. Another origin still does the second step |

## What changes

- **The mark.** `StoredPending` gains `wallet_runs : opt bool`.
  `StoredPending::approve` sets it when the approval gives the action its
  quorum and the action sends (`Action::sends`: a `Transfer` or an
  `EvmCall`). It is an optional field, so an action stored before this
  decision reads with none.
- **The start.** `sending::start_approved` runs from the wallet's one timer.
  For each open action that is marked, ready and past its timelock, it
  clears the mark, stores the action, and calls `sending::execute` with no
  caller, as `settle` does. The mark is cleared before the call, so a start
  that never returns is not made again. `sending::start_at` gives the timer
  the earliest such timelock; `approve_action` sets the timer when an
  approval marks an action, and `post_upgrade` already sets it, so a
  timelock that ends after an upgrade is still kept.
- **Nothing new is allowed.** The start goes through `check_executable`
  (quorum, timelock, expiry) and then the same `sending::execute` as a
  member's: the daily limit, the balance, one call at a time, at most once.
  Nothing starts while an install is on its way.
- **The log.** A transfer the wallet started is logged as executed by the
  wallet (`by` is none), as one it settled is.
- **`Pending`** gains `wallet_runs : opt bool`: true for an open transfer or
  contract call that waits for approvals, and for one the wallet is still to
  start. Absent for everything a member runs. It is optional, so a client
  built for this interface still reads a wallet from before it.
- **The words.** `approvals` and `waiting` add one detail to a transfer or a
  contract call that waits for approvals: "The wallet sends it as soon as it
  has its approvals.", or "The wallet sends it 1 day after it has its
  approvals." under a timelock. `approve_shown`'s hash covers the details,
  so an approval on the wallet's page is one of an action shown with that
  sentence. A ready one reads "Approved. The wallet is sending it." or
  "Approved. The wallet sends it after …".
- **The wallet's page** says after such an approval: "Approved. The wallet
  sends it now, or when its wait ends if it has one." It still never runs
  anything.
- **The default UI** offers no "Run it" for an action the wallet is to
  start, shows it as "Sending", and offers "Run it" again for one the wallet
  could not send. The send page says the wallet sends a transfer once it is
  approved.
- **The agent's tools** (`mcp/`) say, from `wallet_runs`, that the wallet
  sends the transfer once it is approved, and for a wallet from before this
  decision that a member must also run it.

## What it does not do

- **It gives no pause.** With a quorum of one and no timelock, the approval
  sends. Before this decision an operator could already run an approved
  transfer the moment it was approved, so the pause was never the wallet's
  to give; the policy's timelock is, and an owner rejects during it as
  before.
- **It starts each action once.** A ledger call that did not run, or a
  wallet short of cycles for a signature, leaves the transfer ready, and the
  wallet does not try again by itself: a member runs it, as before. A call
  whose outcome the wallet did not learn is settled by the timer, as before.
- **It does not tell the page how it ended.** The page's call returns before
  the transfer is sent. The owner reads what waits again, or looks at the
  frontend.
- **It leaves earlier approvals alone.** A transfer that had its quorum
  under the release before has no mark, so the upgrade sends nothing that
  was approved when approving did not send.
- **It leaves a proposal that releases itself alone.** A transfer an owner
  or an approver proposes with a quorum of one, or under a daily limit, is
  ready when it is proposed, and no approval follows. Whoever proposed it
  runs it, as before.

## Left out

- **Every other kind of action.** Contacts, members, the policy, the
  frontend's, an upgrade and handing over control are still run by a
  member. Each has its own rule for who ran it, and an upgrade takes several
  calls.
- **A second try.** The wallet could start a transfer that did not run again
  a few times, further apart each time.
- **A result on the wallet's page.** `waiting` could carry what ended
  lately, so the next read says "Sent" or "Failed".
- **A switch in the policy.** Owners cannot turn it off. A timelock on the
  `Transfer` rule gives the pause back.

## What each check is tested by

Each test below failed once with its check broken in the wallet, and passes
with it whole. The first five are unit tests; the last three ran in PocketIC
16.1.0 against the built wallet, on 2026-11-28.

| Check broken | Test that then fails |
| --- | --- |
| the approval that completes a quorum marks nothing | `actions::tests::the_approval_that_completes_a_transfers_quorum_has_the_wallet_start_it` |
| the first of two approvals marks the transfer | the same |
| a start does not clear the mark | the same |
| an approved action that sends nothing is marked | `actions::tests::the_wallet_starts_nothing_but_what_an_approval_released` |
| the wallet starts a ready transfer whatever its mark, such as one approved before this decision | the same, and `storage::tests::a_transfer_approved_before_the_wallet_ran_them_is_left_to_a_member` |
| the timer starts nothing | `an_approval_on_the_page_has_the_wallet_start_the_transfer_once` (`passkey_frontend.rs`) and `the_wallet_sends_a_transfer_once_an_approval_gives_it_its_quorum` (`wallet.rs`) |
| a start does not clear the mark, in the built wallet | `an_approval_on_the_page_has_the_wallet_start_the_transfer_once` |
| the page is not told that approving sends | the same |

`the_wallet_sends_a_transfer_once_an_approval_gives_it_its_quorum` also holds
a member's `execute` against the timer in the same round, a timelock, and a
rejection during it: the transfer is sent once, not before its wait, and not
after a rejection. Those are `check_executable` and the at-most-once rules of
before this decision, which the start goes through; no check of this
decision was broken for them.

The words are pinned by `words::tests`
(`an_approver_is_told_that_the_wallet_sends_what_they_approve`,
`an_action_says_where_it_stands`), the agent's by `mcp/test/tools.test.ts`,
and the default UI's by `ui/test/describe.test.ts`.

## Measured

In Chrome (headless) with a virtual authenticator, on icp-cli's local
network, with the agent's MCP server driven over stdio, on 2026-11-28. The
wallet had no guard model, so the guard said "not checked":

| Step | Prompts | Time |
| --- | --- | --- |
| Approve the agent's transfer on the wallet's page | 1 | the call answered in 0.3 s |
| The transfer is in the other account | 0 | 1.6 s after the click |

Nobody ran it. The page showed "The wallet sends it as soon as it has its
approvals." under the transfer, and after the approval "Approved. The wallet
sends it now, or when its wait ends if it has one." The log read: proposed
action 3, approved action 3, approved action 3 anyway, the wallet ran action
3. The next read of the page said "Nothing waits for an approval."

That try showed the card still saying "Waiting for approvals: 0 of 1." after
the approval. The page now hides where an action stood once an approval or a
rejection is in.

Not measured: a real authenticator, what a start costs in cycles, and
anything on mainnet.

## On mainnet

Not installed. The test wallet `w7ojd-oyaaa-aaaay-aad6a-cai` runs the build
of commit `6c295cf`, where an approved transfer waits for a member to run
it.
