import type { Principal } from "@meantjs/schema"
import { useEffect, useRef, useState, useSyncExternalStore } from "react"
import type { Member } from "../generated/wallet.ts"
import { anthropicFailure, anthropicTransport } from "../ic/anthropic.ts"
import { useToolbox } from "../ic/toolbox.ts"
import {
  converse,
  looksLikeKey,
  MODELS,
  type Ending,
  type Listener,
  type ModelId,
  type Step,
  type Toolbox,
  type Turn,
} from "../logic/assistant.ts"
import { roleText } from "../logic/describe.ts"
import { WalletPageLink } from "../parts/decide.tsx"
import { AssistantIcon, CheckIcon } from "../parts/icons.tsx"
import { AsMember } from "../parts/member.tsx"

/**
 * The assistant's page: the person brings a key of their own Anthropic
 * account, asks in plain words, and the assistant reads the wallet and
 * proposes what they ask for (decision 0020). It proposes and never
 * approves: each proposal is shown here first, and an owner then approves
 * it with a passkey on the wallet's own page.
 *
 * The key lives in this page's memory, and in this tab's session storage
 * only when the person asks. It is sent to api.anthropic.com and nowhere
 * else.
 */

/** One line of the conversation, as the page shows it. */
type Entry =
  | { kind: "you"; text: string }
  | { kind: "assistant"; text: string; writing: boolean }
  | { kind: "step"; step: Step }
  | { kind: "note"; text: string; error: boolean }

type Session = {
  key: string
  model: ModelId
  asks: boolean
  busy: boolean
  entries: Entry[]
  /** Who the conversation is with: another member starts another. */
  member: string
}

// The conversation outlives the page's component, so opening Approvals and
// coming back finds it as it was. It lives in memory only: a reload ends it.
const STORED = "b3wallet.assistant.key"
let session: Session = {
  key: "",
  model: MODELS[0].id,
  asks: true,
  busy: false,
  entries: [],
  member: "",
}
const messages: Turn[] = []
const waiting = new Map<string, (yes: boolean) => void>()
const watchers = new Set<() => void>()
let stop: AbortController | undefined

function change(next: Partial<Session>) {
  session = { ...session, ...next }
  for (const watcher of watchers) watcher()
}

function useSession(): Session {
  return useSyncExternalStore(
    (watcher) => {
      watchers.add(watcher)
      return () => watchers.delete(watcher)
    },
    () => session,
  )
}

/** The key this tab was asked to remember, if it was. */
function storedKey(): string {
  try {
    return window.sessionStorage.getItem(STORED) ?? ""
  } catch {
    return ""
  }
}

function forget() {
  try {
    window.sessionStorage.removeItem(STORED)
  } catch {
    // A browser that keeps no session storage kept no key.
  }
  restart()
  change({ key: "" })
}

function restart() {
  stop?.abort()
  for (const answer of waiting.values()) answer(false)
  waiting.clear()
  messages.length = 0
  change({ entries: [], busy: false })
}

function put(entry: Entry) {
  change({ entries: [...session.entries, entry] })
}

const listener: Listener = {
  text(delta) {
    const last = session.entries.at(-1)
    if (last?.kind === "assistant" && last.writing) {
      change({ entries: [...session.entries.slice(0, -1), { ...last, text: last.text + delta }] })
    } else {
      put({ kind: "assistant", text: delta, writing: true })
    }
  },
  said() {
    const last = session.entries.at(-1)
    if (last?.kind === "assistant" && last.writing) {
      change({ entries: [...session.entries.slice(0, -1), { ...last, writing: false }] })
    }
  },
  step(step) {
    const at = session.entries.findIndex(
      (entry) => entry.kind === "step" && entry.step.id === step.id,
    )
    const entry: Entry = { kind: "step", step }
    change({
      entries:
        at < 0
          ? [...session.entries, entry]
          : session.entries.map((old, index) => (index === at ? entry : old)),
    })
  },
  confirm: (step) => new Promise((resolve) => waiting.set(step.id, resolve)),
}

function answer(id: string, yes: boolean) {
  waiting.get(id)?.(yes)
  waiting.delete(id)
}

const ENDINGS: Record<Exclude<Ending, "answered">, string> = {
  "cut-off":
    "The answer was cut off at its length limit. Ask for the rest, or ask in smaller parts.",
  declined: "The model declined to answer this.",
  "too-many-steps": "That took more steps than one question gets. Ask again for what is left.",
  stopped: "Stopped.",
}

async function ask(text: string, toolbox: Toolbox) {
  if (session.busy || !text.trim()) return
  const before = messages.length
  messages.push({ role: "user", content: text.trim() })
  change({ busy: true, entries: [...session.entries, { kind: "you", text: text.trim() }] })
  stop = new AbortController()
  try {
    const ending = await converse({
      transport: anthropicTransport(session.key, session.model),
      toolbox,
      listener,
      messages,
      signal: stop.signal,
      unasked: !session.asks,
    })
    if (ending !== "answered") put({ kind: "note", text: ENDINGS[ending], error: false })
  } catch (error) {
    listener.said()
    // A question that never reached the model is not part of the conversation.
    if (messages.length === before + 1) messages.length = before
    put({ kind: "note", text: anthropicFailure(error), error: !stop.signal.aborted })
  } finally {
    for (const resolve of waiting.values()) resolve(false)
    waiting.clear()
    change({ busy: false })
  }
}

export function AssistantPage({ wallet, local }: { wallet: Principal; local: boolean }) {
  return (
    <section className="column">
      <div className="page-head">
        <p className="eyebrow">Assistant</p>
        <h1>Ask the wallet</h1>
        <p className="quiet">
          Ask in plain words what the wallet holds, or say what you want done. The assistant reads
          the wallet and proposes; it never approves or sends. An owner approves each proposal with
          a passkey on the wallet&apos;s own page.
        </p>
      </div>
      <AsMember wallet={wallet}>
        {(me) => <Assistant wallet={wallet} local={local} me={me} />}
      </AsMember>
      <p className="quiet small">
        More tools: <a href="/contracts">call an EVM contract</a> or{" "}
        <a href="/canisters">call any canister</a> yourself.
      </p>
    </section>
  )
}

function Assistant({ wallet, local, me }: { wallet: Principal; local: boolean; me: Member }) {
  const current = useSession()
  const toolbox = useToolbox(wallet, local)
  // Another member in this tab starts with an empty conversation.
  useEffect(() => {
    if (session.member !== me.id) {
      restart()
      change({ member: me.id, key: session.key || storedKey() })
    }
  }, [me.id])
  if (!current.key) return <KeyForm />
  return <Chat session={current} toolbox={toolbox} me={me} />
}

function KeyForm() {
  const [key, setKey] = useState("")
  const [model, setModel] = useState<ModelId>(session.model)
  const [remember, setRemember] = useState(false)
  const typed = key.trim()
  return (
    <form
      className="card form"
      onSubmit={(event) => {
        event.preventDefault()
        if (!looksLikeKey(typed)) return
        if (remember) {
          try {
            window.sessionStorage.setItem(STORED, typed)
          } catch {
            // Without session storage the key lasts until the page is reloaded.
          }
        }
        change({ key: typed, model })
      }}
    >
      <h2>Bring your Anthropic key</h2>
      <p>
        The assistant is Claude, made by Anthropic. It runs on your own Anthropic account: paste an
        API key from the Anthropic console, and Anthropic bills that account for each question.
      </p>
      <ul className="details">
        <li>The key stays in this browser. It is sent to api.anthropic.com and nowhere else.</li>
        <li>The wallet never sees the key, and nothing writes it to a canister.</li>
        <li>
          Your questions, and what the assistant reads of the wallet to answer them, go to
          Anthropic.
        </li>
      </ul>
      <label>
        Anthropic API key
        <input
          type="password"
          value={key}
          onChange={(event) => setKey(event.target.value)}
          placeholder="sk-ant-…"
          autoComplete="off"
          spellCheck={false}
        />
        {typed !== "" && !looksLikeKey(typed) && (
          <span className="error">An Anthropic key starts with sk-ant- and is one long word.</span>
        )}
      </label>
      <label>
        Model
        <select value={model} onChange={(event) => setModel(event.target.value as ModelId)}>
          {MODELS.map((entry) => (
            <option key={entry.id} value={entry.id}>
              {entry.name}. {entry.note}
            </option>
          ))}
        </select>
      </label>
      <label className="check">
        <input
          type="checkbox"
          checked={remember}
          onChange={(event) => setRemember(event.target.checked)}
        />
        <span>Remember the key in this tab until I close it. Otherwise a reload forgets it.</span>
      </label>
      <div className="buttons">
        <button type="submit" className="primary" disabled={!looksLikeKey(typed)}>
          Start
        </button>
      </div>
    </form>
  )
}

const STARTERS = [
  "What does this wallet hold?",
  "What is waiting for approval?",
  "Show the last five transfers.",
  "Who are the wallet's contacts?",
]

function Chat({
  session: current,
  toolbox,
  me,
}: {
  session: Session
  toolbox: Toolbox
  me: Member
}) {
  const [text, setText] = useState("")
  const end = useRef<HTMLDivElement>(null)
  const count = current.entries.length
  const last = current.entries.at(-1)
  const tail = last?.kind === "assistant" ? last.text.length : 0
  useEffect(() => {
    end.current?.scrollIntoView({ block: "nearest" })
  }, [count, tail])
  const send = (question: string) => {
    setText("")
    void ask(question, toolbox)
  }
  const proposes =
    me.role.tag === "Owner" || me.role.tag === "Operator" || me.role.tag === "Proposer"
  return (
    <div className="card chat">
      <div className="chat-head">
        <span className="chip accent">
          <AssistantIcon />
          {MODELS.find((entry) => entry.id === current.model)?.name}
        </span>
        <label className="check">
          <input
            type="checkbox"
            checked={current.asks}
            onChange={(event) => change({ asks: event.target.checked })}
          />
          <span>Ask me before each proposal</span>
        </label>
        <span className="chat-end">
          <button type="button" className="ghost small" onClick={restart} disabled={count === 0}>
            New conversation
          </button>
          <button type="button" className="ghost small" onClick={forget}>
            Forget the key
          </button>
        </span>
      </div>
      {!proposes && (
        <p className="notice">
          You are {roleText(me.role)} of this wallet, so the assistant reads for you and the wallet
          refuses what it proposes.
        </p>
      )}
      <div className="chat-log" role="log" aria-live="polite">
        {count === 0 && (
          <div className="chat-empty">
            <p className="quiet">Try one of these, or ask in your own words.</p>
            <div className="buttons">
              {STARTERS.map((starter) => (
                <button key={starter} type="button" className="small" onClick={() => send(starter)}>
                  {starter}
                </button>
              ))}
            </div>
          </div>
        )}
        {current.entries.map((entry, at) => (
          <EntryView key={entry.kind === "step" ? entry.step.id : at} entry={entry} />
        ))}
        {current.busy && last?.kind !== "assistant" && !waitsForYou(current) && (
          <p className="chat-working quiet">Working…</p>
        )}
        <div ref={end} />
      </div>
      <form
        className="chat-form"
        onSubmit={(event) => {
          event.preventDefault()
          send(text)
        }}
      >
        <textarea
          value={text}
          onChange={(event) => setText(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) {
              event.preventDefault()
              send(text)
            }
          }}
          rows={2}
          placeholder="Send 0.5 ICP from Main to Ali"
          aria-label="Your message to the assistant"
        />
        {current.busy ? (
          <button type="button" onClick={() => stop?.abort()}>
            Stop
          </button>
        ) : (
          <button type="submit" className="primary" disabled={!text.trim()}>
            Send
          </button>
        )}
      </form>
    </div>
  )
}

function waitsForYou(current: Session): boolean {
  return current.entries.some((entry) => entry.kind === "step" && entry.step.state === "asking")
}

/** What a reading tool does, for the line that says it ran. */
const READS: Record<string, string> = {
  wallet_overview: "Read the wallet's accounts, contacts and requests",
  wallet_balance: "Read a balance",
  wallet_waiting: "Read what waits for approval",
  wallet_history: "Read the history",
  evm_token: "Asked a token's contract",
  evm_read: "Read a contract",
  canister_interface: "Read a canister's interface",
  canister_read: "Read a canister",
}

function EntryView({ entry }: { entry: Entry }) {
  switch (entry.kind) {
    case "you":
      return <p className="chat-you">{entry.text}</p>
    case "assistant":
      return <p className="chat-reply">{entry.text}</p>
    case "note":
      return <p className={entry.error ? "error" : "notice"}>{entry.text}</p>
    case "step":
      return entry.step.proposal ? (
        <ProposalCard step={entry.step} />
      ) : (
        <ReadLine step={entry.step} />
      )
  }
}

function ReadLine({ step }: { step: Step }) {
  const label = READS[step.tool] ?? step.tool
  return (
    <p className={step.state === "failed" ? "chat-step failed" : "chat-step"}>
      {step.state === "done" && <CheckIcon />}
      <span>
        {label}
        {step.state === "running" && "…"}
        {step.state === "stopped" && ": stopped"}
        {step.state === "failed" && `: ${String(step.result)}`}
      </span>
    </p>
  )
}

/** The id of the action a proposal became, from what the wallet answered. */
function actionOf(result: unknown): bigint | undefined {
  const id =
    typeof result === "object" && result !== null
      ? (result as Record<string, unknown>).action_id
      : undefined
  return typeof id === "string" && /^\d+$/.test(id) ? BigInt(id) : undefined
}

function ProposalCard({ step }: { step: Step }) {
  const proposal = step.proposal
  if (!proposal) return null
  const action = step.state === "done" ? actionOf(step.result) : undefined
  return (
    <div className="panel proposal">
      <p className="eyebrow">
        {step.state === "done"
          ? "Proposed"
          : step.state === "skipped" || step.state === "stopped"
            ? "Not proposed"
            : "Proposal"}
      </p>
      <p>{proposal.words}</p>
      {proposal.details.length > 0 && (
        <ul className="details">
          {proposal.details.map((line) => (
            <li key={line}>{line}</li>
          ))}
        </ul>
      )}
      {step.state === "asking" && (
        <>
          <p className="quiet small">
            Proposing sends nothing. An owner still approves it on the wallet&apos;s own page.
          </p>
          <div className="buttons">
            <button type="button" className="primary" onClick={() => answer(step.id, true)}>
              Propose it
            </button>
            <button type="button" onClick={() => answer(step.id, false)}>
              Skip
            </button>
          </div>
        </>
      )}
      {step.state === "proposing" && <p className="quiet">Proposing…</p>}
      {step.state === "skipped" && <p className="quiet">You skipped it. Nothing was proposed.</p>}
      {step.state === "stopped" && (
        <p className="quiet">You stopped the assistant. Nothing was proposed.</p>
      )}
      {step.state === "failed" && <p className="error">{String(step.result)}</p>}
      {action !== undefined && (
        <>
          <p className="quiet">
            Action {String(action)} waits for an owner. Nothing is sent before an owner approves it.
          </p>
          <div className="buttons">
            <WalletPageLink id={action} small />
            <a className="button small" href="/approvals">
              See it on Approvals
            </a>
          </div>
        </>
      )}
    </div>
  )
}
