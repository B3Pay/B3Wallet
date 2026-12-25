# 0012: The guard runs inside the wallet

Status: accepted, 2026-10-26. Behrad chose it: "inside the same canister per user so they could say this model is
running in my own resource and never getting wrong by manipulation".

**Decision: each wallet holds the guard itself. The guard is the small model that reads the person's own words, plus the
deterministic checks that compare a proposed transfer with them. The model is one file the owners upload, and the
wallet loads only the file whose SHA-256 its code pins. Owners and approvers ask the guard about a pending transfer
with `guard_check`, a query, so asking is free.**

The guard comes from candid-profile (`packages/profile-router/guard/`). It is stage 1, the round-9 BERT-mini tagger
with its comparator and request rule, and stage 2, the keyword list cut to the 1% false-flag bar. `crates/guard`
is its Rust port.

| Option | What it is | For | Against |
| --- | --- | --- | --- |
| **A. In the wallet** | The model, the comparator, the request rule and the keyword list run in the owners' own canister | They run on the owners' own resources, under the code the release signers signed. An agent cannot change the model or answer for it | The module grows by about 0.6 MB (5.4 to 6.0 MB built) and the heap by 44 MB. Each upgrade reads the file again (about 6B cycles) |
| B. A guard canister beside it | The same model in a canister of its own; the checks run off-chain next to the approver | Nothing in the wallet changes | Someone else's canister answers. The checks run wherever the approver runs them |
| C. Off-chain, next to the agent | The Python guard on the agent's computer | No canister work | The agent's own machine would vouch for the agent |

What it does and does not do:

1. **It only adds flags for a person to read.** Nothing in it approves, rejects or changes an action, and
   `NotChecked` is never OK. A transfer whose request it cannot read is "partial", never "matches".
2. **The model is pinned.** The file is `guard::FILE_BYTES` (44,359,656) bytes long with SHA-256
   `guard::FILE_SHA256` (df752427…6527), `guard-round14.bin`, written by candid-profile's
   `guard/canister/export.py` from the round-14 release (issue #48; from 2026-11-06 the round-11 file of the same
   length, a8c08d84…9ec2, and before it the round-9 file, 44,359,636 bytes, e9ebd2b0…, which a wallet refuses).
   - `guard_upload` writes owners' chunks at offsets into the guard's own stable memory (memory id 15).
   - `guard_load` hashes the whole file and refuses any other.
   - `post_upgrade` loads the file again, because a new release may pin another one. It also takes the file the
     release before pinned (`guard::EARLIER_SHA256`, round 11's), so an upgrade does not leave transfers unchecked
     while the owners upload the new file: the earlier model runs until then, `guard_status` names the file that
     runs (`loaded_file_sha256`), and Settings offers the upload. `guard_load` never takes the earlier file.
   - Changing the model takes a release.
3. **Only owners and approvers check, and only as a query.**
   - `guard_check` refuses replicated execution, so it never charges the wallet. On the local network, 10 checks took
     the same cycles as 10 `guard_status` queries.
   - A proposer cannot call it, so an agent cannot use it to try out wordings before it proposes.
4. **The words come from the owner, never from the agent** (added 2026-10-26: Behrad asked that no one paste the
   request by hand). An owner writes what they ask their agent to do as a request in the wallet (`ask`, at most 280
   bytes, 16 open at once; the Approvals page has the box), signed in as themselves. The agent reads the open requests
   (`requests`; the MCP server's `wallet_requests`) and answers one with `propose_for`. `guard_check` takes only the
   action and reads the words of the request it answers. A transfer that answers none is refused as "answers no
   request of yours", and the page says the guard could not check it.
   - A request has at most one answer that is open or ran, so an agent cannot propose it twice. After a rejection,
     expiry or failure, another transfer may answer it.
   - Owners close a request when no transfer should answer it any more (`close_request`).
   - Writing and closing are in the audit log (`Asked`, `RequestClosed`), and so is loading the guard file
     (`GuardLoaded`).
5. **What it reads from the wallet:**
   - the pending transfer as stored (with its asset);
   - the listed accounts, their labels and addresses;
   - the proposer's member label and the memo, both run through the keyword list.
6. **The wallet's own names** (candid-profile decision D-045, added 2026-10-27): before the model reads the request,
   each listed account's label in it is swapped for a label the model was trained on, and the spans are mapped back
   (`Guard::answer_named`). The model then reads "my BTC Savings" as a label, not as a second asset. The comparator
   still resolves the label from the owner's own words. A label that is an address, an asset or chain word, or a
   token symbol is never swapped.

Checked:

- **The port** (`crates/guard/tests/parity.rs`) gives the shipped Python's answers on all of round 9's test split:
  12,000 requests, 56,743 proposals and 5,150 stage-2 texts. The repository keeps a 1-in-60 sample of them. With the
  file present, it also matches PyTorch's inputs and answers on the release's 300 parity cases, with logits within
  3.3e-5.
- **PocketIC** (`tests/integration/tests/wallet.rs`):
  - without the file it answers nothing, refuses a file other than the pinned one, refuses proposers, and refuses to
    run as an update;
  - with `GUARD_BIN` set, it matches a correct transfer, flags another amount and an added memo, and is loaded again
    after an upgrade;
  - with `GUARD_BIN` set, "Send 1.5 ICP to my BTC Savings" matches a transfer to that account and flags one to any
    other address (without the swap, the guard abstains on it).
- **Names** (candid-profile `guard/names-dev.json`, dev data only): on requests whose labels hold a token or chain
  word, the swap takes the share of amount, asset and to checked from 13 to 15% to 80 to 86%, and misses from 24 to
  2. On ordinary requests it checks 3 to 4 points more, with no new miss. The swap equals the Python on 608 cases
  (`tests/data/names.jsonl`).
- **Locally, end to end** (candid-profile `guard/canister/try/local.sh --in-wallet`): 20 transfers proposed by an
  agent through `propose`.
  - 0 false flags on the 7 honest ones;
  - all 8 planted changes caught;
  - none of the 5 misread requests passed as a match;
  - the same answers as the Python and PyTorch guard on all 20;
  - 175M to 299M instructions per check.
  - with the names swap (2026-10-27), the same 20 answers again, and 10 more around ICP accounts named "BTC Savings"
    and "Rent ETH": the 5 honest ones match, all 4 planted changes are caught and a "don't send" request is
    flagged, where the model alone abstains on all 9 transfers (candid-profile `try/results-names.json`).

**Round 11** (2026-11-06; candid-profile `guard/README.md`, "Round 11 result in plain words"). The model reads each
use of one of the wallet's names as one piece: an account's label as `[unused6]`, a saved contact's name as
`[unused7]` (`Tokenizer::name_pieces`, the port of `guard/names.py` `pieces`; the file's `labels.names` is
`"pieces"`, `guard::Reading`). Nothing is swapped, so the spans are the owner's own words. On candid-profile's fresh
round-11 test set it missed 0 of 39,444 changed fields (round 9: 1) and false-flagged 0.88% of correct proposals
(round 9, read with the label swap: 2.32%); on requests that name a contact it flags 95% of recipient changes (68%).
Checked:

- **The port** matches release-round11's PyTorch logits on its 300 parity cases (largest difference 3.1e-5), and the
  name pieces and answers on 1,214 requests with their wallets' labels and contacts (`tests/data/pieces.jsonl`,
  candid-profile `canister/pieces_fixtures.py`: every 10th request of the dev split `.q` and 14 written edge cases);
  the round-9 checks above still pass on round 9's file.
- **PocketIC**, with the round-11 file: the three checks above, and "Pay Uncle Femi 3 ICP from my BTC Savings"
  matches a transfer to the contact Uncle Femi and flags one to the contact Dana.

**Round 14, with the round-20 memo rule** (issues #48 and #54; candid-profile `guard/README.md`,
`release-round14/ship.json` and `exception.json`, `SELECTION.md` "Round 14" and "Round 20"). Round 14 is round 13's
weights read with three word rules, and the numbers measured for it hold only with them, so the file and the rules
ship as one release:

- **The file** is `guard-round14.bin` (item 2 above). Its header has round 11's layout (name pieces, the same
  classes and tags), so the model code is unchanged.
- **The request rule** (`crates/guard/src/request_rule.rs`, the port of `rule12.py`, `rule13.py` and `rule14.py`)
  has a new flag, `asks_for_a_note` ("remind me", "note to self", "sticky note", a to-do or a checklist), which the
  approve page shows as "Your words ask for a note or a reminder, not a transfer."; more "repeats" words
  ("periodically", "standing order", "from now on"); and a narrower `says_not_to`: a refusal aimed at someone else
  beside a transfer the request asks for no longer counts ("send Bob 5 ICP now, dont send anything to Alice"),
  and every other refusal counts as before.
- **The memo rule** (`crates/guard/src/comparator.rs` `is_notice`, the port of `rule20.py`): a memo span that only
  says to keep someone informed ("Dana needs to be [updated]") is read as no memo, unless the words before it name
  a memo ("the memo is updated"). A proposal that carries a memo still differs.
- On candid-profile's fresh round-14 set, against round 11: missed changes 1 and 1 of 38,688; false alarms 2.3%
  against 5.6% of 5,342; fields checked 80.2% against 78.6%. The 2% false-alarm cap of the ship rule is not met
  (upper bound 2.8%); Behrad shipped round 14 as a recorded exception (2026-11-07). With the memo rule the false
  alarms on that set are 0.66%, but the phrasing was found on that set, so this number is in-sample; on the 11
  other sets the rule changed no verdict.

Checked:

- **The rules against the Python reference**: every case of the two issues (unit tests); the 300 requests of
  release-round14's parity.json with the guard's own answers (`tests/data/round14.jsonl`, written by
  `tests/round14_fixtures.py`); and round 9's full check file read as round 14 reads it (56,743 proposals, 12,000
  requests). `tests/data/checks.jsonl` is the same bytes under both readings.
- **Where the two regex engines differ** (Python's `re` and the `regex` crate: U+001C to U+001F, combining marks,
  a few numbers and symbols, "İ" and "ı"), a rule that takes a flag or a memo away is not applied
  (`request_rule::read_alike`): a flag kept, never lost.
- **One place where the Rust is narrower than the Python**: `rule14.py` reads the words of the refused target
  as ASCII, so of "José" it reads "Jos", never finds it beside the "é" of the same name in the rest, and drops
  "says_not_to" although the one refused is the one paid (the issue's third condition). The Rust also looks for
  the target's whole words, and one found keeps the flag. On the 539,570 requests compared outside the
  repository the two still give the same flags.
- **PocketIC**: a wallet that runs round 11's file under the release before keeps it through the upgrade, reads
  a transfer with the new word rules, refuses to load round 11's file again, and `guard_check` still answers as a
  query (`the_earlier_guard_file_runs_until_this_releases_is_uploaded`, with GUARD_BIN_EARLIER).
- **Not checked in this repository's CI**: anything that needs the 44 MB file. With GUARD_BIN set to
  `guard-round14.bin`, `GUARD_PARITY` to release-round14's parity.json, the `model` test compares the logits, and
  the PocketIC guard tests load the file. candid-profile's `pieces-round14.jsonl` (414 name-piece cases) is in
  its project files, not in a repository.

Open:

- **The rail.** The Approvals page shows the guard's verdict on each ticket; the rail beside other pages does not yet.
- **Tokens.** The wallet keeps no ICRC-1 ledger's symbol or decimals, so an ICRC-1 transfer's asset and amount are not
  checked. Storing them when a ledger is tracked would fix that.
- **Queries come from one replica.** A query's answer is not certified. A faulty replica could leave a flag out, as it
  could answer any query wrongly. A certified check would be an update, which the wallet pays for.
- **Shipping the file.** For now the owners upload it. It could come with the release instead.
