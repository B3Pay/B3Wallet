# 0018: Passkeys approve on the wallet's own page, and a frontend canister holds the rest

Status: accepted, 2026-11-07, with every recommendation below taken: "go
with your recommendations". This record first proposed a thin approve
page signed in with Internet Identity. The direction was then chosen the
same day: "a separate frontend canister with a special asset canister for
each wallet which can also have disaster recovery to the wallet canister
and vise versa, the backend passkey only approve only from the
transaction which will serve directly from the wallet backend canister".
It builds on [decision 0017](0017-approve-only-ui.md) (pull request #45),
which made the start page the one page where members approve.

**Decision: the wallet canister serves one page, where its members
approve, and nothing else. They sign there with passkeys of the wallet's
own origin. The IC checks the passkey's own signature on every call, so
each approval asks the person's authenticator, and there is no session key
to steal. The page shows the wallet's own words for each action, and
approves or rejects it. Each wallet also gets a frontend canister: the
IC's certified-assets canister, on an origin of its own and controlled by
the wallet, which serves the full UI. Whoever uses it is a member that
reads and proposes, and never approves. Owners may let anyone upload
another UI to it. Recovery runs both ways without a loop: the wallet
repairs its frontend, and the recovery controller of
[decision 0009](0009-recovery-controller.md), held by the owners'
recovery keys, repairs the wallet. Neither canister controls the other's
rescuer.**

## What the spike proved

On 2026-11-07 the real wallet Wasm, built from main at `f2b500e`, ran on
PocketIC 16.1.0 (the server CI pins) in live mode. Chromium 153 opened a
page at the wallet's own origin, `http://<wallet id>.localhost:<port>`,
with a virtual authenticator (CTAP2, platform, user verification on). The
page signed the owner's calls with `WebAuthnIdentity` from
`@icp-sdk/core` 6.1.1, the SDK the UI pins, and counted each time it
asked the authenticator.

| Step | What happened | Prompts |
| --- | --- | --- |
| Make a passkey, and the page's IC client with it | The passkey's principal is its own self-authenticating principal; the client reads the root key unsigned | 0, besides registering the passkey |
| `claim`, signed by the passkey, with the claim link's signature | The passkey is the wallet's first owner | 1 |
| `whoami`, a query | Owner | 2 the first time, then 1 |
| `request_join` from an agent's own key | A join request waits for one approval | 0 |
| `pending`, as an update call | The owner reads the join request | 1 |
| `approve` | Ready | 1 |
| `execute` | Executed; the agent is a proposer | 1 |
| The same passkey, with one bit of its ECDSA signature flipped | The replica refuses it: "Invalid signature: WebAuthn error: Verifying signature failed" | 1 |
| Another origin names the wallet's RP ID | The browser refuses: "SecurityError: The relying party ID is not a registrable domain suffix of, nor equal to the current domain. Subsequently, an attempt to fetch the .well-known/webauthn resource of the claimed RP ID failed." | - |
| Another origin asks for the passkey for itself | The browser finds none: "NotAllowedError" | - |

So every update call asks the authenticator exactly once. The extra
prompt of the first query is the IC client's read of the subnet's node
keys, which it needs to verify a query's reply. It signs that read with
the same identity, and keeps the keys (`fetchSubnetKeys` in
`@icp-sdk/core`). The IC itself checks the signature, so only that
passkey acts as that member, and the passkey works only on the wallet's
origin. Approving one action from a link takes two prompts: one to read
its words, one to approve. Not tried: mainnet, a real platform
authenticator, Safari and Firefox.

## What bounds the design

1. **Only the wallet's own origin approves.** A passkey belongs to one
   origin (its RP ID), and only the canister serves
   `https://<wallet id>.icp0.io`. Whatever approves runs there, from
   files in the signed release.
2. **A canister cannot put private values in HTML.** An HTTP request
   carries no caller, and certification covers one response per path for
   every visitor ([decision 0001](0001-react-rendering.md)). TLS ends at
   the HTTP gateway, so a session cookie or token would be a bearer secret
   the gateway reads in the clear. Private values come only from calls the
   browser signs and verifies.
3. **Signing and verifying need the IC's SDK.** In pull request #45's
   `app.js` (559,339 bytes), `@icp-sdk/*`, `@noble/*`, `@dfinity/cbor`
   and `idb` are 252,682 bytes. A page that signs with a passkey and needs
   no Internet Identity client measured 206,191 bytes (67,510 with
   `gzip -9`), its own code included.

## The three canisters

| Canister | Serves | Its controllers | What it holds | What it can do to the wallet |
| --- | --- | --- | --- | --- |
| Wallet | The approve page, at `/`, `/approvals` and `/claim`, and its API | Itself; or the recovery controller, once owners hand over its code (0009) | Funds, policy, members and their passkeys, and the release's UI for the frontend | - |
| Frontend | The full UI, at `https://<frontend id>.icp0.io` | The wallet, and nothing else | UI files | What its users' member principals may do: read and propose |
| Recovery controller | Nothing | None | The owners' recovery keys and their operations | Install a fix, after the keys' threshold and delay |

## The approve page

1. **Passkeys, not Internet Identity.** An Internet Identity session is a
   key in the browser that signs anything until it expires. A passkey asks
   the person's authenticator for each call, and a look-alike site cannot
   use it. The IC checks WebAuthn signatures itself, so the wallet adds no
   cryptography.
2. **Few calls.** Each call asks the authenticator, so the page makes one
   read and one call per decision. The read is a new members-only method,
   `approvals`. It returns each open action with the wallet's words for
   it, and the buttons the caller's role allows. The words are
   `ui/src/logic/describe.ts`'s, ported to Rust. ICRC-21, which
   `wallet.did` already declares, gives other clients the same words, one
   call per action.
3. **From the transaction.** The agent or the frontend gives the owner a
   link to one action, `https://<wallet id>.icp0.io/#<action id>`. The
   fragment never leaves the browser. The page reads that action's words
   and asks once more, to approve or reject it.
4. **A member is a person, with several passkeys.** An approval counts
   once per member. Otherwise one person with two passkeys would be two
   approvals of a quorum. Adding a passkey to yourself is an action your
   existing passkey approves, with the join code shown on both screens, as
   `request_join` does today.
5. **The wallet keeps each passkey's public key.** WebAuthn returns no
   public key when it signs, and the IC client needs it to name the sender. A
   new device asks the authenticator once to learn which passkey it holds,
   then reads that passkey's key from the wallet by its credential id, and
   keeps it.
6. **Never `/.well-known/webauthn`.** Chrome looks for it (the error
   above). A list of origins there would lend the wallet's passkeys to
   them. The wallet's certified 404 covers the path, and
   `check_every_page` in the wallet's tests pins it.
7. **Approving, not running.** `execute` can outlast a synchronous call:
   a Bitcoin transfer signs each input with threshold ECDSA. The page's IC
   client then polls with signed reads, and each one would ask the passkey
   again.
   So the page approves and rejects, and a member that does not sign with
   a passkey runs the action, such as the frontend's or the agent's.
8. **The claim makes the first passkey.** The claim page registers the
   first owner's passkey and claims the wallet with it, as the spike did.

What stays from the first version of this record: the page is three small
files of the wallet's own, written as they ship, with one pinned file of
the SDK. It is certified and served with today's headers and CSP. The
wallet, not the page, writes the words. The wallet also refuses a
transfer outside the terms an owner confirmed, which only the page checks
today ([decision 0014](0014-confirmed-terms.md)).

## The frontend canister

- **What it is:** the IC's certified-assets canister, which the IC's
  documentation calls "the recommended way to host a frontend on ICP".
  "Every response it serves is certified, and it accepts only version 2
  of the certification protocol, so it has no uncertified serving path."
  Files reach it by `icp deploy`'s sync.
- **Who controls it:** the factory creates it beside the wallet and leaves
  the wallet as its only controller. The wallet keeps it topped up with
  cycles, within a cap the owners set.
- **Who uses it:** its users sign in on its origin, and join the wallet
  as members that read and propose. Internet Identity is the easiest
  sign-in there, since today's `ui/` app already uses it, and nothing on
  that origin approves. Today's Proposer proposes only transfers. The
  frontend needs a role that proposes every kind of action and makes the
  calls that move nothing: accounts, tracked tokens, the owner's requests
  and the guard's file. Call it Operator. It never approves, rejects or
  confirms terms. (The first MVP gives it less: see finding 9 of the
  sanity check below.)
- **Hackable:** owners approve an action that lets a principal sync files
  to the frontend, and the wallet carries it out with the canister's
  `authorize`: "Controllers are always authorized without being listed,
  and are the only callers that can change the set." That principal then
  uploads any UI with icp-cli. Owners take the right back the same way,
  and the wallet's repair restores the release's UI. (The MVP's wallet also
  puts each release's UI there after an upgrade, while the frontend has no
  uploader: finding 13 of the sanity check below.)
- **A hostile UI** on the frontend reads what its member reads, and
  proposes. It cannot approve: no passkey of the wallet works on its
  origin. Whatever it proposes, the approve page shows in the wallet's
  words.

## Recovery both ways, without the loop

| When this breaks | This still works | This repairs it |
| --- | --- | --- |
| The frontend: a bad upload, a bug, no cycles | The approve page and the wallet's API | The wallet. On an action owners approve, it reinstalls the frontend and restores the release's UI. It tops up cycles itself |
| The wallet's approve page, passkey sign-in, API or upgrade method | The frontend, with whatever of the wallet's API still answers, and the recovery controller's operations, which anyone may read | The recovery controller, on operations the recovery keys signed offline with `recovery-tool` |
| Both | The recovery controller | The recovery controller; then the wallet repairs the frontend |

**Why the frontend holds no power over the wallet's code.** Decision 0009
read Orbit's source, where the wallet and its upgrader control each
other, and rejected it: "The wallet's code controls its rescuer: a
malicious station release can upgrade the upgrader or change its
controllers." A frontend that controls the wallet while the wallet
controls the frontend is that loop. And the frontend is the part owners
open to other people's UIs, so whoever reached its code would hold every
fund.

**If one canister must be both frontend and rescuer.** 0009's controller
has no controller. So the wallet could no longer repair the frontend, only
replace its files. Its asset code would also sit beside the right to
install the wallet, and could never be fixed in place. Not recommended.

## What it takes

One pull request per step.

1. **The wallet's words.** `approvals` and ICRC-21, the words ported from
   `describe.ts`. Tests pin the sentences `ui/test/describe.test.ts` pins,
   and amounts come from `meant-format`.
2. **The terms check in the wallet.** `approve` and `execute` refuse a
   transfer outside the confirmed terms. The wallet already stores those
   terms as canonical JSON (`token`, `to`, `amount.units`, `ends.at`).
3. **Passkey members.**
   - A member's passkeys, with their credential ids and public keys.
   - The claim with a passkey, and adding a passkey to yourself.
   - The 404 at `/.well-known/webauthn`, pinned by a test.

   The spike becomes this step's PocketIC and browser test.
4. **The approve page in the wallet:** `approve.html`, `approve.css`,
   `approve.js` and `ic.js`, at `/`, `/approvals` and `/claim`. Internet
   Identity leaves the wallet's origin. Existing members add a passkey in
   step 3, while Internet Identity still works.
5. **The Operator role,** and who runs an approved action.
6. **The frontend canister.**
   - The factory creates it.
   - The wallet controls it, repairs it and tops it up.
   - Today's `ui/` moves there, as the release's default UI.
7. **The recovery controller,** offered when a wallet is created. Decision
   0009 built it already.

Steps 1 to 4 make the wallet approve-only, by passkey. Steps 5 and 6 move
everything else out. Step 7 stands on its own.

## What owners still trust

This design is non-custodial toward every company: no developer, factory,
frontend or agent can move or freeze the funds. It is not self-custody.
On the IC the network holds the keys, and no design on the IC removes
these:

| Trust or risk | What could happen | What bounds it |
| --- | --- | --- |
| The nodes of the wallet's subnet, and of the subnet that holds the threshold keys: `key_1` is on the fiduciary subnet `pzp6e`, 34 nodes, with a backup subnet | A third or more of a subnet's nodes, colluding or broken into, could run the wallet's code wrongly or sign with its keys | The IC tolerates fewer than a third faulty, and node providers are independent. A larger subnet, or a SEV-SNP one, raises the bar |
| NNS governance | It upgrades every replica and reshares the threshold keys. It recovers a stalled subnet from a state the proposal names, which its voters cannot inspect (a DFINITY R&D proposal on the forum: they "cannot verify that this proposal is done correctly") | Votes in the open. Every IC wallet trusts it: OISY's own security page says its signer and Internet Identity "are governed by the Network Nervous System (NNS)" |
| The HTTP gateway | It serves the approve page. A gateway serving other code at the wallet's origin could ask the passkey to approve another action than the one it shows: the passkey proves the origin, and the gateway answers for the origin ([decision 0001](0001-react-rendering.md)) | An owner who runs their own gateway, or approves on a signer of their own that shows the wallet's ICRC-21 words. A quorum of two, and timelocks above the daily limit |
| Apple or Google, for a synced passkey | Whoever takes the person's account takes the passkey | A hardware security key, for large wallets |
| The release signers, with the owners' approval | Code the owners approved without reading it | Two of three signer keys; the timelock and its banner; builds anyone can reproduce |
| Cycles | A wallet that runs out is uninstalled, and with it the only code that signs for its accounts (issue #21) | Top-ups. Nothing tops it up on its own yet |

There is also no key to take elsewhere. The only way off the IC is a
transfer out while the wallet runs.

## Before it holds real funds

These are gaps in this repository, not in the IC, and each one is fixable:

1. **The default policy bounds one owner** (issue #20). Today every rule
   has a quorum of 1 and no daily limit, and Transfer and AddMember have no
   timelock. So one owner's approval can send every balance at once, and
   add an attacker as an owner at once. Passkeys remove the stolen session,
   but not a page or a gateway that asks for the wrong approval.
2. **Join codes of at least 40 bits** (issue #22). Today's 8 digits are
   about 27 bits, ground in minutes. This must be fixed before a passkey is
   added by a join code (step 3).
3. **Strangers' calls refused before they cost cycles** (issue #21), and
   the wallet topping itself up from its own ICP.
4. **A claim that checks first.** The claim page reads the IC's certified
   state, and checks the wallet's module hash against the signed release
   and its controllers, before it claims. Today nothing checks a new
   wallet's module hash and controllers before the claim
   ([design.md](../design.md), "A malicious or compromised factory").
5. **Owners hear of what waits.** An upgrade in its timelock, or a
   recovery operation in its delay, reaches the owners outside the wallet's
   page. Today nothing tells them a recovery operation was proposed.
6. **An external review** of the policy, the upgrade gate, the recovery
   controller and the passkey path. None has had one yet.

## Decisions

Taken on 2026-11-07, each as recommended:

1. A member has several passkeys, and an approval counts once per member.
2. The frontend's or the agent's member runs an approved action. The
   approve page only approves and rejects.
3. A new Operator role, not a wider Proposer.
4. The frontend is the certified-assets canister.
5. Its users sign in there with Internet Identity.
6. The recovery controller of 0009 rescues the wallet, not the frontend.
7. The words are written by hand in Rust, with `meant-format` for
   amounts. A Meant profile of `wallet.did` can replace them later.
8. "From the transaction" takes two prompts at first. One prompt would
   need a key in the link's fragment, which lets the page read that one
   action's words unsigned.

## Safety rules

Settled on 2026-11-07, with the brief of the first MVP. These are the design:
none is weakened to make something work.

1. Approving, rejecting, confirming terms, and adding an owner or a passkey
   happen only on the wallet's own page, signed by a passkey. Nothing the
   frontend serves can do them. *Approving* is `approve` and `approve_shown`;
   *rejecting* is `reject`; *confirming terms* is `confirm_terms` and
   `decline_terms`; *adding an owner* is an `AddMember` or `ChangeRole` that
   makes an owner or an approver; *adding a passkey* is the claim, and later
   the action that adds one to a member.
2. The approve page, its words and the policy ship only in the wallet's
   signed release.
3. An uploader may put files on the frontend canister and do nothing else.
   It is not a member and not a controller.
4. Frontend members propose, and their approval never counts. Their transfers
   pay only known recipients ([decision 0015](0015-contacts.md)).
5. One approval restores the default UI and removes every uploader.
6. The frontend has no power over the wallet's code. The wallet controls the
   frontend, and the recovery controller ([decision 0009](0009-recovery-controller.md))
   repairs the wallet. The two canisters never control each other.
7. The wallet never serves `/.well-known/webauthn` or
   `/.well-known/ii-alternative-origins`; nor, since a native app's
   association file also lends an origin's passkeys,
   `/.well-known/apple-app-site-association`, `/apple-app-site-association`
   or `/.well-known/assetlinks.json`; nor `/.well-known/ic-domains`, which
   would give it another domain.
8. The approve page shows a name only beside its address or principal.

## How it was measured

- **Sizes** were measured with pull request #45's
  `ui/package-lock.json` and its pinned esbuild 0.28.2, minified as
  `ui/build.mjs` minifies `app.js`, with `gzip -9`. Bundling #45's
  `src/main.tsx` the same way gives 559,339 bytes, the size of the
  `app.js` #45 commits, so the bytes per package are that file's. The
  passkey page is the spike's page bundled alone.
- **The spike** had three parts:
  - an ignored PocketIC test that installed the wallet with a claim key,
    made the instance live and ran a Node driver;
  - the driver: Playwright's Chromium, with a virtual authenticator added
    over the DevTools protocol. It served the bundled page at the wallet's
    origin by routing two paths, and every `/api` request went to the
    PocketIC gateway;
  - the claim signature, made with the claim key's seed.

  The page type-checks with TypeScript 6.0.3, in strict mode, against
  `@icp-sdk/core` 6.1.1. It ran three times with the same counts.
- **Reading `pending` without knowing an action.** Values encoded with
  the wallet's generated bindings decode with a page type that leaves
  `action` out. With one state case dropped from that type, decoding
  fails: a record may leave fields out, but a variant may not leave out a
  case.

## Sources

- [The IC interface specification](https://docs.internetcomputer.org/references/ic-interface-spec),
  "Signatures": WebAuthn signatures (ECDSA on P-256, RSA PKCS#1 v1.5 and
  Ed25519), the DER-wrapped COSE public key, and self-authenticating
  principals.
- [Application canisters](https://docs.internetcomputer.org/references/application-canisters/):
  the certified-assets canister and the legacy asset canister, and their
  permissions.
- [The Internet Identity specification](https://docs.internetcomputer.org/references/ii-spec):
  a principal for each origin.
- [Wallet integration](https://docs.internetcomputer.org/guides/digital-assets/wallet-integration/):
  ICRC-21, -25, -27, -29 and -49.
- [Decision 0009](0009-recovery-controller.md): Orbit's station and
  upgrader, read at `dfinity/orbit@c766e61`.
- [Asset control, recovery and governance in OISY Wallet](https://docs.oisy.com/security/asset-control-recovery-and-governance-in-oisy-wallet):
  who governs OISY's signer, Internet Identity and its own canisters.
- [Chain-key cryptography](https://docs.internetcomputer.org/concepts/chain-key-cryptography/):
  `key_1` on the 34-node fiduciary subnet `pzp6e`, a backup subnet, and
  tolerance of up to a third faulty nodes.
- [Verifiable subnet recovery with private state](https://forum.dfinity.org/t/long-term-r-d-verifiable-subnet-recovery-with-private-state-proposal/9743),
  a DFINITY R&D proposal on the forum.

## Sanity check and first MVP, 2026-11-10

The record was checked against the IC's code and documentation, the
certified-assets canister, icp-cli 1.7.0 and the HTTP gateway, and its first
MVP was built for a local network (`scripts/try-local.sh --browser`,
[docs/try-passkeys.md](../try-passkeys.md)). Not checked: anything on mainnet,
which this environment cannot reach.

### What holds

- **Passkeys at the wallet's own origin.** In Chromium with a virtual
  authenticator (CTAP2, platform, user verification), on icp-cli's local
  network: the claim takes 2 prompts (make the passkey, sign the claim), the
  read of what waits 1, and each approval 1. A page on another origin, the
  frontend's, that names the wallet's RP ID gets `SecurityError`, and one that
  asks for a passkey of its own gets none (`NotAllowedError`).
- **The certified-assets canister** (dfinity/certified-assets v0.4.3, the
  release whose Wasm the wallet embeds, SHA-256 `6eb732ce…4026`). Uploads are
  `start_sync`, `upload_chunks` and `execute_operations`; `authorize`,
  `deauthorize`, `enable_protection` and `set_governance` are its
  controllers' only. An authorized principal that is no controller uploads
  with `icp sync`, once the canister lets anyone read its status (below).
  The wallet installs it, puts the release's UI there, and reinstalls it to
  restore that UI.
- **The Operator role.** It reads, proposes, runs, and adds and renames
  accounts. It cannot approve, reject or confirm terms, and every one of those
  refusals has a PocketIC test that fails when the guard is broken (below).
- **Rule 6.** The frontend's only controller is the wallet; the wallet's
  controllers are unchanged.

| Method | Owner | Approver | Operator | Proposer | Viewer | Uploader |
| --- | --- | --- | --- | --- | --- | --- |
| `approve`, `approve_shown` | yes | yes | - | - | - | - |
| `reject`, `confirm_terms`, `decline_terms`, `ask`, `close_request` | yes | - | - | - | - | - |
| `propose`, `propose_for`, `propose_terms` | every action | - | transfers to known recipients, contacts, upgrades, uploaders, the reset, members that approve nothing | transfers to known recipients | - | - |
| `execute` | yes | yes | yes | its own join request | its own join request | - |
| `add_account`, `rename_account` | yes | - | yes | - | - | - |
| `track_asset`, `untrack_asset`, `guard_upload`, `guard_load` | yes | - | - | - | - | - |
| `guard_check` | yes | yes | - | - | - | - |
| reads (`accounts`, `pending`, `approvals`, `frontend`, …), `balance` | yes | yes | yes | yes | yes | - |
| sync files to the frontend | - | - | - | - | - | yes |

**The worst a hostile UI can do** is what the member signed in on the
frontend may do: read the whole wallet; propose, so that owners see
proposals they did not expect, each of which waits for a passkey on the
wallet's page, in the wallet's words; run an approved action at a time of
its choosing before it expires, or never; add and rename accounts; open
proposals up to the per-proposer limit; and lie on its own pages, for example
about what a link leads to, which the wallet's page answers with the
wallet's own words. It cannot approve, reject, confirm terms, use a passkey,
pay an address the owners do not know, make an owner or an approver, change
the policy, hand over control, install an extension, or track a token.

### What does not hold, and what changed

1. **Rule 1 holds by roles, not by passkeys.** The IC checks a WebAuthn
   signature and its challenge, not the origin or the relying party in it,
   and anyone can wrap a key of their own as COSE. So the wallet cannot tell
   that an approving member signs with a passkey of its origin, and an owner
   added by an action, or one from before, approves from anywhere. The MVP
   keeps approving roles out of reach of every frontend member: only the
   claim and an owner-approved `AddMember` or `ChangeRole` make one, an
   operator cannot propose either, and a join request cannot ask for one.
   *Built, as Behrad decided on 2026-11-10:* the wallet makes a member an
   owner or an approver only with a passkey of its own. `AddMember` carries
   the new member's passkey, whose principal must be the member's, and the
   wallet keeps it when the action runs; a `ChangeRole` to an owner or an
   approver needs a member that has one. This keeps every approving member
   a WebAuthn key; it still cannot prove where the key was made. Two gaps
   stay: the first claim takes an owner without a passkey when it is made
   from the CLI (`try-local.sh` without `--browser`), as did every claim
   before this record; and no page yet proposes a second owner, nor makes the
   passkey it would carry.
2. **A query is one replica's answer.** The page reads the words with a
   query, so one replica could show other words than the wallet's. *Built:*
   `approve_shown(id, sha256(words, details))`, which the wallet checks
   against its own words in the update call, under consensus, and refuses
   when they differ.
3. **An uploader's files are more than pages (rule 3).** Certified-assets
   serves `/.well-known/ii-alternative-origins` (which lends the frontend's
   Internet Identity principals, the operators', to other origins),
   `/.well-known/ic-domains` (a custom domain), `_headers` (CSP, cookies),
   `_redirects` (anywhere), and holds a sync lock others wait on. None of it
   reaches past what an operator may do, but a reset that only synced again
   would leave it. *Built:* the reset reinstalls the canister, which drops
   every file, header, redirect, lock and authorized principal, then syncs the
   release's UI.
4. **Other hosts serve the wallet.** The gateway answers for
   `<prefix>--<id>.icp0.io`, `<id>.raw.icp0.io` and `<id>.ic0.app`, each its
   own origin, and `ic0.app`, unlike `icp0.io`, is not on the public suffix
   list, so a page there could make a passkey for all of `ic0.app`. *Built:*
   the approve page works only at `<id>.icp0.io` (and `<id>.localhost`).
5. **Rule 7 was too narrow.** A native app's association file also lends an
   origin's passkeys, and `ic-domains` gives the canister another domain.
   *Built:* the wallet answers 404 for each, pinned by a test.
6. **icp-cli reads a canister's status before it uploads,** so an uploader
   that is no controller is refused until the frontend lets anyone read its
   status. *Built:* `try-local.sh` sets it before handing the frontend to the
   wallet; the status (cycles, controllers, module hash) is public.
7. **Who runs a join request.** The page only approves, so an approved
   request had no one to run it. *Built:* whoever asked runs its own approved
   request.
8. **The record contradicts itself on passkeys.** Decision 1 gives a member
   several passkeys; the MVP's brief says one passkey is one member. The MVP
   stores one passkey per member; adding a second is not built.
9. **The record says the operator "proposes every kind of action" and
   tracks tokens.** The MVP does not let it: `track_asset` makes the wallet
   call a canister the caller names, and `SetPolicy`, `HandOverControl` and
   extensions are the owners'. Tracking a token is an owner's call on no page
   yet.
10. **"The wallet also refuses a transfer outside the terms"** is in "What
   stays", but is step 2, which this MVP leaves out.
11. **A slow approval asks the passkey again.** When the IC answers the call
   with 202, the page's client polls with signed reads, and each one asks
   the authenticator: 3 prompts for one approval. Point 7 of the approve
   page keeps the page's calls short, so this should be rare. *Cheapest
   fix:* after a 202, the page stops and says the approval is on its way,
   and the next read shows it; not built.
12. **An upgrade strands a wallet claimed before this record.** Its owner is
   an Internet Identity principal of the wallet's own address, which only a
   page at that address can sign as, and the page there now signs only with
   passkeys. The frontend's Internet Identity principal is another one. So
   after the upgrade nobody approves, and with no owner able to approve,
   nobody adds one. *Built, 2026-11-13:* an owner claim, below.
13. **An upgrade left the frontend on the release before.** The wallet
   filled its frontend once, when it was given it, and a later upgrade wrote
   nothing there. The second upgrade of the mainnet wallet showed it (below):
   the wallet and its page were the new release, and the frontend served the
   `app.js` of the one before, which shows none of what decision 0019 added.
   The way to the new UI was an approved reset. *Built, 2026-11-13:* after an
   upgrade, the wallet installs its frontend again with the release's UI when
   the frontend has no uploader, since then only the wallet ever wrote there.
   A frontend with an uploader keeps its files until an owner approves the
   default UI back. The cost is one install and fill of the frontend for
   each such upgrade, also when the UI did not change.
14. **A principal could end as an uploader and a member (rule 3).** The
   wallet checked that an uploader is no member, called the frontend, and
   wrote the uploader down when the call returned. An approved `AddMember`
   of the same principal that ran while the call was on its way saw no
   uploader yet, so both went through. A review of the public copy found it
   on 2026-12-25. *Built:* while the frontend is asked to let a principal
   upload, that principal is not made a member, by an action, a join request
   or a claim; an action that would stays ready, to be run again once the
   call ends.

### Onto a wallet from before, 2026-11-13

`UpgradeArgs.owner_claim` opens a claim for one more owner: a claim key and
an end time, at most a day ahead. Whoever holds the key signs for a passkey's
principal on the wallet's claim page, as in the first claim, and that passkey
becomes an owner beside the owners the wallet has. The claim is spent by its
first use and closes at its end time. It needs a passkey whose principal is
the caller's, and refuses a principal that is a member already.

Only an install with arguments opens it, which a controller sends: the
wallet's own upgrades send none, so no owner, operator or release opens one.
It gives a controller nothing it lacks, since a controller installs any code.
It is rule 1's second exception beside the first claim: an owner made by the
controller's key and a new passkey, not by an owner's approval. A wallet from
the factory has no controller but itself, and a recovery controller if its
owner chose one, so there only an install its recovery keys signed opens it.

`scripts/try-mainnet.sh upgrade --passkey-claim` uses it, and
`scripts/try-mainnet.sh restore` is the way back. Rehearsed on icp-cli's
local network, with a wallet of main (`f2b500e`) installed as main's script
installs one, claimed without a passkey by an identity that stands in for
the Internet Identity owner, with a second account, a proposer and one
transfer run:

- The script takes a snapshot of the wallet, makes the frontend, hands it to
  the wallet, upgrades, and prints the claim link. A passkey takes the claim
  with 2 prompts. The accounts, the first owner and the proposer are kept.
- An operator then joins on the frontend and sends 0.5 ICP between the
  wallet's accounts, each approved on the wallet's page.
- **The way back.** `restore` puts the snapshot's code and state back, and
  the first owner proposes and runs a transfer there again. What the accounts
  hold is on their ledgers, so a transfer sent since stays sent. Installing
  main's Wasm over this release without a snapshot works only until this
  release stores something main cannot read: once an operator has joined,
  main's upgrade traps on the role, and the wallet stays on this release,
  unharmed.
- After a restore the frontend canister stays, controlled by a wallet that no
  longer knows it, and the next upgrade uses it again.
- The first owner stays an owner without a passkey, and no page signs as it.

**On mainnet, 2026-11-13.** Its owner ran
`scripts/try-mainnet.sh upgrade --passkey-claim --no-snapshot` on the wallet
`w7ojd-oyaaa-aaaay-aad6a-cai` (a 7-node subnet, icp-cli 1.8.0), without a
snapshot since the wallet held nothing to go back to. Read from the
controller's computer two minutes later:

- The wallet's module hash is the SHA-256 of the build, `a1b42261…08b2`, and
  its controller is unchanged.
- The frontend, `rpztv-cqaaa-aaaay-aaeqa-cai`, has the wallet as its only
  controller, a public status, and the certified-assets module
  `6eb732ce…4026`. The wallet's page, its claim page and the frontend each
  answer 200 at `icp0.io`.
- The controller's cycles ledger account paid 1.0001T for the frontend, which
  held 0.496T afterwards: creating the canister took the rest.
- The wallet's cycles went from 2.2222T to 2.1830T, 39.1B, for the upgrade
  and for installing and filling the frontend. Its memory grew from
  289,814,108 to 292,957,271 bytes.

The second upgrade, the same day, at commit `6c295cf`
([decision 0019](0019-the-guard-decides.md)): `scripts/try-mainnet.sh upgrade`
alone, no claim, no snapshot, no new canister. The wallet's module hash is
the SHA-256 of that build, `3abc1fa0…edec`. The wallet paid 38.4B cycles
(2.1714T to 2.1330T), the cycles ledger account nothing, and the frontend
kept its 0.4956T. The wallet's page served the new release at once. The
frontend did not (finding 13): five minutes later it still served the
`app.js` of `c0b1c6a`.

Not checked there yet: a snapshot and its restore, an uploader's `icp sync`,
what each approval costs, and an upgrade with finding 13's fix.

### Left out, and what each costs

- **ICRC-21.** The page shows the wallet's own words, which no other signer
  or wallet can ask for. Nothing on the page depends on it.
- **The terms check in the wallet** (step 2).
  [Decision 0019](0019-the-guard-decides.md) retired the terms step on
  2026-11-13 instead: the wallet runs its guard when the agent proposes, and
  its page shows the owner's request and what the guard said. An owner writes
  a request there. Until that decision, the guard's verdict showed nowhere on
  the wallet's page and writing a request was on no page.
- **The factory.** Its wallets get no frontend; only `try-local.sh` and
  `try-mainnet.sh` make one.
- **Mainnet.** One wallet was upgraded there on 2026-11-13 (above); the
  cycles each approval and each run costs are unmeasured.
- **The recovery controller.** Its repair of a wallet that has a frontend is
  untested.
- **MCP.** The agent still joins as a proposer and its proposals wait on the
  wallet's page like any other; its tools do not know the Operator role.
- **Issues #20 to #22.** The default policy is still quorum 1 with no daily
  limit, so one passkey moves everything.

### Not checked

Mainnet and its gateways; a real platform authenticator (Touch ID, Windows
Hello, Android), a security key, synced passkeys; Safari and Firefox (Safari
before 17.4 asks for a user gesture for each WebAuthn call, so a slow call's
polling reads may fail there); Internet Identity on the frontend under
automation (the local Internet Identity did not make a passkey with the
virtual authenticator, so a person tries step 2 by hand); the cycles each
step costs.

### What each "cannot" is tested by

Each test below failed once with the guard it tests broken in the wallet, and
passes with it whole (`tests/integration/tests/passkey_frontend.rs`):

| Guard broken | Test that then fails |
| --- | --- |
| an owner or an approver is added without a passkey | `an_owner_or_an_approver_is_made_only_with_a_passkey` |
| a change of role makes an approver of a member without one | `an_owner_or_an_approver_is_made_only_with_a_passkey` |
| a member is added with another principal's passkey | `an_owner_or_an_approver_is_made_only_with_a_passkey` |
| an operator may approve | `an_operator_proposes_and_runs_and_never_approves` |
| an operator may propose any action | `an_operator_proposes_and_runs_and_never_approves` |
| an operator may pay any address | `an_operator_proposes_and_runs_and_never_approves` |
| `approve_shown` takes any words | `an_approval_of_other_words_is_refused` |
| a reset only syncs again | `an_uploader_uploads_and_nothing_else_until_a_reset_removes_it` |
| an uploader may join the wallet | `an_uploader_uploads_and_nothing_else_until_a_reset_removes_it` |
| a principal is made a member while the frontend is asked to let it upload | `a_principal_on_its_way_to_be_an_uploader_is_not_made_a_member_meanwhile` |
| anyone may run a join request | `a_join_request_asks_for_no_role_that_approves_and_runs_only_for_its_own_device` |
| a join request may ask to be an owner | `a_join_request_asks_for_no_role_that_approves_and_runs_only_for_its_own_device` |
| a claim keeps any passkey | `a_claim_keeps_only_the_callers_own_passkey` |
| an owner claim is not spent by its use | `an_upgrade_opens_one_claim_for_one_more_owner_by_a_passkey` |
| an owner claim may stay open for more than a day | `an_upgrade_opens_one_claim_for_one_more_owner_by_a_passkey` |
| an owner claim needs no signature of the claim key | `an_upgrade_opens_one_claim_for_one_more_owner_by_a_passkey` |
| an owner claim needs no passkey | `an_upgrade_opens_one_claim_for_one_more_owner_by_a_passkey` |
| an upgrade leaves the release before on a frontend that has no uploader | `an_upgrade_puts_its_ui_on_a_frontend_that_has_no_uploader` |
| an upgrade installs a frontend again that has an uploader | `an_upgrade_leaves_the_files_of_a_frontend_that_has_an_uploader` |

Two more tests pin state, not a guard: the wallet is the frontend's only
controller (`the_wallet_installs_its_frontend_and_alone_controls_it`), and
each frontend action waits for an owner
(`the_frontend_actions_wait_for_an_owner_on_the_wallet_page`). The wallet's
own suite pins the 404s of rule 7 (`check_every_page`).

### Measured

In Chromium 153 (headless) with a virtual authenticator, on icp-cli's local
network, driven by a script that clicks what a person clicks:

| Step | Prompts | Seconds |
| --- | --- | --- |
| Claim: make the passkey and sign the claim | 2 | 0.3 to 0.4 |
| Each approval: read what waits | 1 | 0.1 |
| Each approval: approve | 1 | 0.4 |
| An approval the IC answers with 202 (a slow call, forced) | 3 | 2.2 |
| Upload a changed UI: build and `icp sync` | 0 | 5.1 |
| Reset: run, which reinstalls the frontend and syncs the UI | 0 | 0.7 |

A hostile UI uploaded by an uploader, signed in as an operator it joined as
(its join request approved on the wallet's page like any other), with the
wallet's passkey in the same browser:

| It tries | Answer |
| --- | --- |
| `approve` an open action | refused: "only an owner or an approver can do this" |
| `reject` it | refused: "only an owner can do this" |
| pay `aaaaa-aa` | `PolicyViolation`: "the recipient is not a contact, not one of the wallet's accounts and not written in the owner's request; …" |
| ask for the wallet's passkey | `SecurityError` |
| ask for a passkey of its own | `NotAllowedError` |

The action stayed `Waiting`. After the reset the frontend lists no uploader,
serves the release's UI, and the uploader's `icp sync` fails ("not
authorized to sync assets on this canister").

Bytes, as the wallet serves them (and after `gzip -9`): `approve.html`
1,825 (809), `approve.js` 15,718 (5,116), `approve.css` 1,766 (734), and the
SDK bundle `ic.js` 203,936 (66,363). The frontend's `app.js` is 598,539
(190,475) and `app.css` 41,721 (9,116). The wallet's Wasm is 7,811,959
bytes, with the certified-assets Wasm (395,703) and the default UI inside
(measured again on 2026-11-13, after main's move to `@meantjs`).
[Decision 0019](0019-the-guard-decides.md) changed the approve page and
`app.js` the same day; its record has their sizes since.

**Changes of address.** Each step that needs an owner moves the person to
the wallet's page and back: twice for a join request, a transfer, an
uploader and a reset. The claim stays on the wallet's page.
