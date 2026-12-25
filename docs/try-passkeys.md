# Trying passkey approvals and the frontend canister

[Decision 0018](decisions/0018-passkey-approvals-and-frontend.md) on a local
network: the wallet's own page, where a passkey claims the wallet and approves,
and its frontend canister, which serves the full UI. It takes about fifteen
minutes, in Chrome, Edge or Safari on a computer with a platform authenticator
(Touch ID, Windows Hello) or a security key. Every step below is one the
automated tests run with a virtual authenticator; this trial is for what they
cannot show: a real authenticator, a real browser, and how it feels.

Two addresses take turns, and each step says which:

- **The wallet's page**, `http://<wallet id>.localhost:8000`: only a passkey
  of this address approves or rejects, and every sentence there is the
  wallet's.
- **The frontend**, `http://<frontend id>.localhost:8000`: the full UI. You
  sign in with the local Internet Identity, and you read, propose and run, but
  nothing there approves.

## 0. Start

```sh
./scripts/try-local.sh --browser
icp token transfer 10 <wallet id>
```

It prints both addresses and the claim link. The wallet puts its UI on the
frontend a few seconds after its install.

## 1. Claim the wallet with a passkey

Open the claim link (the wallet's page). Name the passkey, press **Create a
passkey and claim**, and answer your authenticator twice: once to make the
passkey, once to sign the claim. The page says you own the wallet.

## 2. Join the frontend as an operator

Open the frontend, press **Sign in**, and make or use an identity in the
local Internet Identity. Name this device and press **Ask to join**. The
frontend shows a join code and a link to the request on the wallet's page.

Open the link. Press **Show what waits for me** (one prompt): the request
says who asks, as an operator, with the code. Check the code is the one the
frontend shows, and press **Approve with my passkey** (one prompt).

Back on the frontend, press **Check whether it is approved**, then **Finish
joining**, and reload. You see the accounts.

## 3. A transfer between the wallet's own accounts

On the frontend, add an Internet Computer account named Savings
(Settings, or the start page), then send 1 ICP from the ICP wallet to
Savings. The transfer waits; its card links to the wallet's page.

Open the link: the page shows `Send 1 ICP from “ICP wallet” (<address>) to
“Savings” (<address>).` and, under it, `The wallet sends it as soon as it has
its approvals.` Approve it (two prompts: read, approve). The page says the
wallet sends it now, and nobody runs it
([decision 0023](decisions/0023-the-wallet-runs-what-is-approved.md)): on the
frontend, watch both balances change, and find the transfer gone from
Approvals. The uploader of step 4 is not a transfer, so there you still press
**Run it**.

## 4. Let an uploader change the UI

```sh
icp identity new uploader
icp identity principal --identity uploader
```

On the frontend's Settings, under Frontend, paste that principal and press
**Propose it**. Approve it on the wallet's page, then run it on the frontend's
Approvals. Settings lists the uploader.

Change something visible in `ui/`, say a heading in `ui/src/pages/home.tsx`,
then build and upload it as the uploader:

```sh
node ui/build.mjs --out .icp/ui && icp sync frontend --identity uploader
```

Reload the frontend: it is your UI now. The wallet's page has not changed.

## 5. A hostile UI

As the uploader, upload a UI that tries what a hostile one would,
[try-passkeys/hostile.html](try-passkeys/hostile.html). It signs in with a
key of its own, joins as an operator the way any frontend member does, and
then tries what no frontend member may:

```sh
rm -rf .icp/ui/frontend && mkdir -p .icp/ui/frontend
sed 's/WALLET_ID/<wallet id>/g' docs/try-passkeys/hostile.html > .icp/ui/frontend/index.html
icp sync frontend --identity uploader
```

Open the frontend. The page says `join <id>`: approve that request on the
wallet's page as in step 2 (it asks as "Hostile UI"). Propose another
transfer between your accounts on the CLI or leave one waiting, then open
`http://<frontend id>.localhost:8000/#join=<join id>&action=<an open action's id>`.
The page shows what each attempt got:

- `approve` the open action: refused, "only an owner or an approver can do
  this";
- `reject` it: refused, "only an owner can do this";
- pay `aaaaa-aa`, no account or contact of the wallet: `PolicyViolation`,
  "the recipient is not a contact, …";
- ask for the wallet's passkey: `SecurityError`, since a passkey works only
  on its own address;
- ask for a passkey of its own: `NotAllowedError`.

The action still waits on the wallet's page.

## 6. Put the default UI back

On the frontend's Settings, press **Put the default UI back**, approve it on
the wallet's page, and run it. The release's UI is back, and Settings lists
no uploader. `icp sync frontend --identity uploader` now fails.

## 7. Ask your agent

Add the MCP server to Claude Code as step 0 printed, ask Claude to join, and
approve its join request on the wallet's page once the code there is the one
Claude gives you. An operator runs it on the frontend's Approvals page.

On the wallet's page, press **Show what waits for me**. Under **Requests to
your agent**, write what you want in your own words and press **Write this
request with my passkey** (one prompt). Ask Claude to answer your request. It
proposes one transfer for it, and tells you what the wallet's guard said
([decision 0019](decisions/0019-the-guard-decides.md)).

Read the page again. Under the transfer it shows **You asked**, with your
words, then the guard's verdict and its reasons, in the wallet's sentences.
When the guard did not clear the transfer, the card has a red border and its
button reads **Approve anyway with my passkey**; the log then says you
approved it over the guard. A local wallet has no guard model unless you load
one, so it says **Guard: not checked**. `scripts/mainnet-gate.sh` shows the
`guard_upload` calls that load the 44 MB file, which is not in this
repository.

## 8. Call a canister, call a contract, ask the assistant

[Decision 0020](decisions/0020-contract-calls-and-the-assistant.md), on the
frontend.

**Canisters.** Open Canisters, press **ICP ledger**, find
`icrc1_balance_of`, put the wallet's id in place of `aaaaa-aa`, and press
**Call**: the answer is the balance of step 0, in e8s. The page read the
ledger's interface from the IC's certified state and checked what you typed
against it. A method marked **Changes state** is sent as you, not as the
wallet.

**Assistant.** Open Assistant, paste an Anthropic API key, and ask what the
wallet holds, or ask it to send 0.5 ICP to Savings. Anthropic bills the
key's account for each question. Before it proposes, the page shows what it
would propose and asks you; say yes, and the transfer waits on the wallet's
page like the one of step 3. Nothing on this page approves: check that no
button here ever asks your passkey.

**Contracts.** A local network has no EVM RPC canister, so reads and calls
of contracts answer an error there. The PocketIC tests run them against a
stand-in (`cargo test -p integration --test evm_calls`); on mainnet the page
reads a contract and proposes a call from an EVM account, and the wallet's
page shows a token's transfer or permission in words and any other call as
its data, always marked for you to weigh.

## On the mainnet wallet

A wallet that `scripts/try-mainnet.sh` installed before this decision was
claimed with Internet Identity, which no page signs with after the upgrade.
`upgrade --passkey-claim` upgrades it in place and opens a claim for one more
owner, by a passkey. It spends cycles and changes a live wallet, so it runs
only when its owner says so, in the checkout that holds
`.icp/try-mainnet/ic/`:

```sh
icp --version                 # 1.7.0 is what this was rehearsed with
icp cycles balance -e ic      # the frontend takes 1T of it
./scripts/try-mainnet.sh upgrade --passkey-claim
```

In order, it takes a snapshot of the wallet (which stops it for a moment),
creates the frontend canister on the wallet's subnet with 1T cycles
(`--frontend-cycles` for another amount), hands it to the wallet, installs
this checkout over the wallet, and prints the claim link and both addresses.
If the snapshot fails, nothing is created or upgraded.

1. Open the claim link within 23 hours, in the browser whose passkey you
   will approve with, and make the passkey (two prompts). It is an owner now,
   beside the wallet's first owner.
2. Open the frontend, sign in with Internet Identity, ask to join, and
   approve the request on the wallet's page, as in step 2 above. Steps 3 to 6
   are the same, with `-e ic` on each `icp` command, after
   `icp canister link frontend <frontend id> -e ic`.

`./scripts/try-mainnet.sh restore` puts the wallet back as the snapshot holds
it, the code and the state from before the upgrade. What its accounts hold is
on their ledgers: a transfer sent since stays sent. The frontend canister
stays, and the next upgrade uses it again. `--no-snapshot` after
`--passkey-claim` leaves the snapshot out: there is then no way back but
installing main's Wasm, which works only until an operator joins.

A wallet that already runs this decision's release, with its passkey owner,
takes a later one with `./scripts/try-mainnet.sh upgrade` alone: no claim, no
new canister. Its guard model stays in its stable memory and is loaded again
after the upgrade. Step 7 then works there as written, with the guard's real
verdict. The wallet puts the release's UI on its frontend again about a
minute after the upgrade, unless an uploader was let onto it. A wallet
upgraded to a release from before 2026-11-13's fix keeps the old UI there
until an owner approves "Put the default UI back" (Settings, Frontend).

## What to note

For each step: how many times the authenticator asked, how long it took, and
anything that felt wrong. Then stop everything with `icp network stop`.
