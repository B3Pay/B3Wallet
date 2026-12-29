// The wallet's own page (decision 0018), written as it ships: no build, no
// framework. It claims the wallet with a passkey, reads the open actions in
// the wallet's own words, with what the guard said of each (decision 0019),
// and approves or rejects them; an owner also writes requests to their agent
// here. Each call is signed by the passkey. It writes text and never markup,
// as the CSP's Trusted Types require. It never runs an action: a call that
// outlasts its wait would ask the passkey again for every poll. The wallet
// starts a transfer itself once an approval here gives it its quorum
// (decision 0023); a member runs any other action on the frontend.
import {
  Actor,
  AnonymousIdentity,
  Ed25519KeyIdentity,
  HttpAgent,
  IDL,
  Principal,
  WebAuthnIdentity,
} from "./ic.js"

const $ = (id) => document.getElementById(id)

// ---- Where the page runs ---------------------------------------------------

// The wallet serves this page at <id>.icp0.io, and on a local network at
// <id>.localhost. A passkey belongs to the exact host it was made on, so the
// page refuses any other host the gateway serves the wallet under (such as
// <name>--<id>.icp0.io or <id>.ic0.app), rather than make a passkey there.
function walletOf(hostname) {
  const match = /^([a-z0-9-]+)\.(icp0\.io|localhost)$/.exec(hostname)
  if (!match || match[1].includes("--")) return undefined
  try {
    return { id: Principal.fromText(match[1]), local: match[2] === "localhost" }
  } catch {
    return undefined
  }
}

// ---- The wallet's interface, the part this page calls ----------------------

// A record may leave fields out; a variant may not leave out a case, so a
// case whose value the page never reads is `reserved`.
const idlFactory = ({ IDL }) => {
  const WalletError = IDL.Variant({
    NotClaimed: IDL.Null,
    AlreadyClaimed: IDL.Null,
    ClaimExpired: IDL.Null,
    BadSignature: IDL.Null,
    NotAMember: IDL.Null,
    Forbidden: IDL.Text,
    NotFound: IDL.Text,
    InvalidArgument: IDL.Text,
    PolicyViolation: IDL.Text,
    BudgetExceeded: IDL.Reserved,
    TimelockActive: IDL.Reserved,
    QuorumNotMet: IDL.Reserved,
    UpgradeInProgress: IDL.Null,
    ReleaseRejected: IDL.Text,
    ChainError: IDL.Text,
    InsufficientCycles: IDL.Reserved,
  })
  const Role = IDL.Variant({
    Owner: IDL.Null,
    Approver: IDL.Null,
    Viewer: IDL.Null,
    Proposer: IDL.Null,
    Operator: IDL.Null,
  })
  const Member = IDL.Record({ id: IDL.Principal, role: Role, label: IDL.Text })
  const ActionState = IDL.Variant({
    Waiting: IDL.Null,
    Ready: IDL.Null,
    Executed: IDL.Reserved,
    Rejected: IDL.Principal,
    Expired: IDL.Null,
    Failed: IDL.Text,
  })
  const Pending = IDL.Record({
    id: IDL.Nat64,
    approvals: IDL.Vec(IDL.Principal),
    quorum: IDL.Nat8,
    state: ActionState,
    wallet_runs: IDL.Opt(IDL.Bool),
  })
  const Approval = IDL.Record({
    id: IDL.Nat64,
    words: IDL.Text,
    details: IDL.Vec(IDL.Text),
    proposed: IDL.Text,
    state: IDL.Text,
    can_approve: IDL.Bool,
    can_reject: IDL.Bool,
    request: IDL.Opt(IDL.Text),
    guard: IDL.Vec(IDL.Text),
    flagged: IDL.Bool,
  })
  const Asked = IDL.Record({
    id: IDL.Nat64,
    text: IDL.Text,
    words: IDL.Text,
    can_close: IDL.Bool,
  })
  const Waiting = IDL.Record({
    approvals: IDL.Vec(Approval),
    requests: IDL.Vec(Asked),
    can_ask: IDL.Bool,
  })
  const Request = IDL.Record({ id: IDL.Nat64, text: IDL.Text })
  const Passkey = IDL.Record({ credential_id: IDL.Vec(IDL.Nat8), public_key: IDL.Vec(IDL.Nat8) })
  const result = (ok) => IDL.Variant({ Ok: ok, Err: WalletError })
  return IDL.Service({
    claim: IDL.Func(
      [IDL.Record({ signature: IDL.Vec(IDL.Nat8), passkey: IDL.Opt(Passkey) })],
      [result(Member)],
      [],
    ),
    whoami: IDL.Func([], [IDL.Opt(Member)], ["query"]),
    passkey_key: IDL.Func([IDL.Vec(IDL.Nat8)], [IDL.Opt(IDL.Vec(IDL.Nat8))], ["query"]),
    waiting: IDL.Func([], [result(Waiting)], ["query"]),
    ask: IDL.Func([IDL.Text], [result(Request)], []),
    close_request: IDL.Func([IDL.Nat64], [result(Request)], []),
    approve_shown: IDL.Func([IDL.Nat64, IDL.Vec(IDL.Nat8)], [result(Pending)], []),
    reject: IDL.Func([IDL.Nat64], [result(Pending)], []),
  })
}

function errorText(error) {
  const [tag, value] = Object.entries(error)[0]
  switch (tag) {
    case "AlreadyClaimed":
      return "This wallet is already claimed."
    case "ClaimExpired":
      return "This claim link has expired."
    case "BadSignature":
      return "This claim link does not belong to this wallet."
    case "NotClaimed":
      return "This wallet is not claimed yet."
    case "NotAMember":
      return "This passkey is not a member of this wallet."
    case "UpgradeInProgress":
      return "The wallet is installing a new version. Try again in a few minutes."
    case "QuorumNotMet":
      return "It needs more approvals."
    case "TimelockActive":
      return "Its wait has not ended."
    default:
      return typeof value === "string" ? value : tag
  }
}

function failureText(error) {
  const text = error instanceof Error ? error.message : String(error)
  if (/NotAllowedError|not allowed|timed out|cancel/i.test(text)) {
    return "The passkey was not used. Try again, and confirm on your device."
  }
  // A reject from a guard: its message is the reason.
  const reason = /Reject text: (.*)/.exec(text) ?? /"Reject message": "([^"]*)"/.exec(text)
  return reason ? `Refused: ${reason[1]}` : text
}

// ---- Passkeys ---------------------------------------------------------------

const hex = (bytes) => Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("")
const unhex = (text) => Uint8Array.from(text.match(/../g) ?? [], (b) => parseInt(b, 16))

// The passkey this browser uses here: its credential id and public key. The
// browser keeps it for this origin only; a browser that does not have it asks
// the authenticator which passkey it holds, then the wallet for its key.
const STORE = "b3wallet.passkey"

function storedPasskey() {
  try {
    const json = localStorage.getItem(STORE)
    return json ? WebAuthnIdentity.fromJSON(json) : undefined
  } catch {
    return undefined
  }
}

function keepPasskey(identity) {
  try {
    localStorage.setItem(STORE, JSON.stringify(identity.toJSON()))
  } catch {
    // Without storage the page asks which passkey again next time.
  }
}

// A COSE key from the DER the wallet keeps: SEQUENCE { SEQUENCE { OID },
// BIT STRING { 0, key } }.
function coseOf(der) {
  let at = 1
  const length = () => {
    const first = der[at++]
    if (first < 0x80) return first
    let value = 0
    for (let i = 0; i < (first & 0x7f); i++) value = (value << 8) | der[at++]
    return value
  }
  length()
  at += 14 // the algorithm's SEQUENCE { OID }
  at += 1 // BIT STRING
  length()
  at += 1 // unused bits
  return der.slice(at)
}

const challenge = () => crypto.getRandomValues(new Uint8Array(32))

// ---- The page ---------------------------------------------------------------

const place = walletOf(location.hostname)
let agent
let wallet
let identity

function status(text, bad = false) {
  $("status").textContent = text
  $("status").classList.toggle("bad", bad)
}

async function start() {
  if (!place) {
    status(
      "This page approves only at its wallet's own address, <wallet id>.icp0.io. Open it there.",
      true,
    )
    return
  }
  $("wallet").textContent = `Wallet ${place.id.toText()} at ${location.host}`
  // The anonymous identity first: the page's IC client reads the subnet's
  // node keys, which it needs to check a query's answer, with no signature,
  // so that read never asks the passkey.
  agent = await HttpAgent.create({
    host: location.origin,
    identity: new AnonymousIdentity(),
    shouldFetchRootKey: place.local,
  })
  await agent.fetchSubnetKeys(place.id)
  wallet = Actor.createActor(idlFactory, { agent, canisterId: place.id })
  status("")
  if (location.pathname === "/claim") {
    showClaim()
  } else {
    showSignIn()
  }
}

function use(next) {
  identity = next
  agent.replaceIdentity(next)
}

// ---- Claim -------------------------------------------------------------------

function showClaim() {
  const seed = location.hash.slice(1)
  if (!seed) {
    status("This claim link has no key. Open the whole link you were given.", true)
    return
  }
  status("")
  $("claim").hidden = false
  $("claim-button").addEventListener("click", () => claim(seed))
}

function seedOf(base64url) {
  const text = atob(base64url.replace(/-/g, "+").replace(/_/g, "/"))
  return Uint8Array.from(text, (c) => c.charCodeAt(0))
}

async function claim(seedText) {
  $("claim-button").disabled = true
  try {
    status("Making a passkey for this address…")
    const name = $("claim-name").value.trim() || "My passkey"
    const passkey = await WebAuthnIdentity.create({
      publicKey: {
        rp: { name: "B3Wallet" },
        user: { id: challenge().slice(0, 16), name, displayName: name },
        challenge: challenge(),
        pubKeyCredParams: [{ type: "public-key", alg: -7 }],
        authenticatorSelection: { residentKey: "required", userVerification: "required" },
        attestation: "none",
      },
    })
    const principal = passkey.getPrincipal()
    const claimKey = Ed25519KeyIdentity.fromSecretKey(seedOf(seedText))
    const message = new TextEncoder().encode(`claim:${place.id.toText()}:${principal.toText()}`)
    const signature = new Uint8Array(await claimKey.sign(message))
    use(passkey)
    status("Claiming with your passkey…")
    const result = await wallet.claim({
      signature,
      passkey: [
        {
          credential_id: new Uint8Array(passkey.rawId),
          public_key: new Uint8Array(passkey.getPublicKey().toDer()),
        },
      ],
    })
    if ("Err" in result) {
      status(errorText(result.Err), true)
      $("claim-button").disabled = false
      return
    }
    keepPasskey(passkey)
    // The claim key is spent: drop it from the address bar.
    history.replaceState(null, "", "/")
    $("claim").hidden = true
    status(
      `You own this wallet. Your passkey, ${principal.toText()}, approves on this page. Open the frontend to see your accounts.`,
    )
    showSignIn()
  } catch (error) {
    status(failureText(error), true)
    $("claim-button").disabled = false
  }
}

// ---- Approve ---------------------------------------------------------------

function showSignIn() {
  $("signin").hidden = false
  const stored = storedPasskey()
  if (stored) {
    use(stored)
    $("signin-text").textContent = `Your passkey here: ${stored.getPrincipal().toText()}.`
    $("read-button").hidden = false
  } else {
    $("signin-text").textContent =
      "This browser has no passkey of this wallet yet. If your device holds one, use it."
    $("find-button").hidden = false
  }
  $("find-button").addEventListener("click", findPasskey)
  $("read-button").addEventListener("click", readActions)
  // A link to another action, opened in this tab: read again, which asks
  // the passkey, rather than show words read before.
  addEventListener("hashchange", () => {
    $("actions").hidden = true
    $("list").replaceChildren()
    $("requests").hidden = true
    $("asked-list").replaceChildren()
  })
  $("ask-text").addEventListener("input", countAsk)
  $("ask-button").addEventListener("click", ask)
  $("show-all").addEventListener("click", (event) => {
    event.preventDefault()
    history.replaceState(null, "", "/")
    readActions()
  })
}

// Asks the authenticator which passkey of this address it holds (a prompt),
// then the wallet for that passkey's public key, anonymously.
async function findPasskey() {
  $("find-button").disabled = true
  try {
    status("Choose your passkey for this wallet…")
    const credential = await navigator.credentials.get({
      publicKey: { challenge: challenge(), userVerification: "required" },
    })
    const rawId = new Uint8Array(credential.rawId)
    const anonymous = Actor.createActor(idlFactory, {
      agent: await HttpAgent.create({
        host: location.origin,
        identity: new AnonymousIdentity(),
        shouldFetchRootKey: place.local,
      }),
      canisterId: place.id,
    })
    const [der] = await anonymous.passkey_key(rawId)
    if (!der) {
      status("This passkey is not a member of this wallet.", true)
      $("find-button").disabled = false
      return
    }
    const found = WebAuthnIdentity.fromJSON(
      JSON.stringify({ rawId: hex(rawId), publicKey: hex(coseOf(new Uint8Array(der))) }),
    )
    keepPasskey(found)
    use(found)
    $("find-button").hidden = true
    $("signin-text").textContent = `Your passkey here: ${found.getPrincipal().toText()}.`
    $("read-button").hidden = false
    status("")
  } catch (error) {
    status(failureText(error), true)
    $("find-button").disabled = false
  }
}

// The words of what waits, in one signed read: one prompt.
async function readActions() {
  $("read-button").disabled = true
  try {
    status("Reading what waits, signed with your passkey…")
    const result = await wallet.waiting()
    if ("Err" in result) {
      status(errorText(result.Err), true)
      return
    }
    status("")
    show(result.Ok)
  } catch (error) {
    status(failureText(error), true)
  } finally {
    $("read-button").disabled = false
  }
}

function show(waiting) {
  showActions(waiting.approvals)
  showRequests(waiting)
}

function showActions(approvals) {
  const only = /^#(\d+)$/.exec(location.hash)?.[1]
  const shown = only ? approvals.filter((a) => a.id === BigInt(only)) : approvals
  $("actions").hidden = false
  $("actions-title").textContent = only ? `Action ${only}` : "Open actions"
  $("show-all").hidden = !only
  $("actions-empty").hidden = shown.length > 0
  $("actions-empty").textContent = only
    ? `Action ${only} is not open any more.`
    : "Nothing waits for an approval."
  const list = $("list")
  list.replaceChildren(...shown.map(card))
}

function card(approval) {
  const item = $("item").content.firstElementChild.cloneNode(true)
  const field = (name) => item.querySelector(`.${name}`)
  field("words").textContent = approval.words
  field("details").replaceChildren(
    ...approval.details.map((line) => {
      const li = document.createElement("li")
      li.textContent = line
      return li
    }),
  )
  field("proposed").textContent = `Action ${approval.id}. ${approval.proposed}`
  field("state").textContent = approval.state
  // What the guard said when the transfer was proposed, in the wallet's
  // words: the request it answers, a verdict, then its reasons.
  const [request] = approval.request
  field("request").textContent = request ?? ""
  field("request").hidden = request === undefined
  const [verdict, ...reasons] = approval.guard
  field("verdict").textContent = verdict ?? ""
  field("verdict").hidden = verdict === undefined
  field("verdict").classList.toggle("bad", approval.flagged)
  field("reasons").replaceChildren(
    ...reasons.map((line) => {
      const li = document.createElement("li")
      li.textContent = line
      return li
    }),
  )
  item.classList.toggle("flagged", approval.flagged)
  const approve = field("approve")
  const reject = field("reject")
  if (approval.flagged) approve.textContent = "Approve anyway with my passkey"
  approve.hidden = !approval.can_approve
  reject.hidden = !approval.can_reject
  const result = field("result")
  const done = (text, bad = false) => {
    result.textContent = text
    result.classList.toggle("bad", bad)
  }
  approve.addEventListener("click", async () => {
    approve.disabled = reject.disabled = true
    try {
      done("Approving with your passkey…")
      const answer = await wallet.approve_shown(
        approval.id,
        await shownHash(approval.words, approval.details, approval.request, approval.guard),
      )
      if ("Err" in answer) {
        done(errorText(answer.Err), true)
        approve.disabled = reject.disabled = false
        return
      }
      approve.hidden = true
      // Where it stood when it was read is not where it stands now.
      field("state").hidden = true
      done(afterText(answer.Ok))
    } catch (error) {
      done(failureText(error), true)
      approve.disabled = reject.disabled = false
    }
  })
  reject.addEventListener("click", async () => {
    approve.disabled = reject.disabled = true
    try {
      done("Rejecting with your passkey…")
      const answer = await wallet.reject(approval.id)
      if ("Err" in answer) {
        done(errorText(answer.Err), true)
        approve.disabled = reject.disabled = false
        return
      }
      approve.hidden = reject.hidden = true
      field("state").hidden = true
      done("Rejected. It will not run.")
    } catch (error) {
      done(failureText(error), true)
      approve.disabled = reject.disabled = false
    }
  })
  return item
}

function afterText(pending) {
  if ("Ready" in pending.state) {
    // A transfer or a contract call: the wallet starts it itself (decision
    // 0023), after this call, so this page still asks the passkey once.
    if (pending.wallet_runs[0]) {
      return "Approved. The wallet sends it now, or when its wait ends if it has one. Press “Show what waits for me” to see that it has left."
    }
    return "Approved. It is ready: run it on the frontend, or wait for its timelock if it has one."
  }
  if ("Waiting" in pending.state) {
    return `Approved. It waits for ${pending.quorum - pending.approvals.length} more approval(s).`
  }
  return "Approved."
}

// The SHA-256 of what was shown: the words, each detail, the request if any
// and each line of the guard's, each followed by a newline. The wallet
// approves only if they are its words now, so it knows a flagged transfer
// was shown as flagged.
async function shownHash(words, details, request, guard) {
  const text = [words, ...details, ...request, ...guard].map((line) => `${line}\n`).join("")
  return new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text)))
}

// ---- Requests ---------------------------------------------------------------

// The longest request the guard reads, in bytes of UTF-8.
const MAX_REQUEST_BYTES = 280

function showRequests(waiting) {
  // One action's link shows that action alone.
  const only = /^#(\d+)$/.test(location.hash)
  $("requests").hidden = only
  $("ask").hidden = !waiting.can_ask
  $("asked-empty").hidden = waiting.requests.length > 0
  $("asked-list").replaceChildren(...waiting.requests.map(askedCard))
  countAsk()
}

function askedCard(asked) {
  const item = $("asked").content.firstElementChild.cloneNode(true)
  const field = (name) => item.querySelector(`.${name}`)
  field("asked-text").textContent = `“${asked.text}”`
  field("asked-words").textContent = asked.words
  const close = field("close")
  close.hidden = !asked.can_close
  const result = field("result")
  close.addEventListener("click", async () => {
    close.disabled = true
    try {
      result.classList.remove("bad")
      result.textContent = "Closing with your passkey…"
      const answer = await wallet.close_request(asked.id)
      if ("Err" in answer) {
        result.textContent = errorText(answer.Err)
        result.classList.add("bad")
        close.disabled = false
        return
      }
      close.hidden = true
      result.textContent = "Closed. No transfer can answer it any more."
    } catch (error) {
      result.textContent = failureText(error)
      result.classList.add("bad")
      close.disabled = false
    }
  })
  return item
}

function askBytes() {
  return new TextEncoder().encode($("ask-text").value.trim()).length
}

function countAsk() {
  const bytes = askBytes()
  $("ask-count").textContent = `${bytes} of ${MAX_REQUEST_BYTES} bytes`
  $("ask-count").classList.toggle("bad", bytes > MAX_REQUEST_BYTES)
  $("ask-button").disabled = bytes === 0 || bytes > MAX_REQUEST_BYTES
}

// Writes the owner's words into the wallet: one signed call, one prompt. The
// guard checks the agent's transfer against exactly these words.
async function ask() {
  const result = $("ask-result")
  const say = (text, bad = false) => {
    result.textContent = text
    result.classList.toggle("bad", bad)
  }
  $("ask-button").disabled = true
  try {
    say("Writing your request with your passkey…")
    const answer = await wallet.ask($("ask-text").value.trim())
    if ("Err" in answer) {
      say(errorText(answer.Err), true)
      countAsk()
      return
    }
    $("ask-text").value = ""
    const item = $("asked").content.firstElementChild.cloneNode(true)
    item.querySelector(".asked-text").textContent = `“${answer.Ok.text}”`
    item.querySelector(".asked-words").textContent = `Request ${answer.Ok.id}.`
    item.querySelector(".close").hidden = true
    $("asked-list").append(item)
    $("asked-empty").hidden = true
    say(`Written as request ${answer.Ok.id}. Your agent can answer it now.`)
  } catch (error) {
    say(failureText(error), true)
  } finally {
    countAsk()
  }
}

start().catch((error) => status(failureText(error), true))
