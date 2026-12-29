import { isReactorError } from "@ic-reactor/core"
import type { Principal } from "@meantjs/schema"
import { useQuery } from "@tanstack/react-query"
import { useState } from "react"
import {
  canisterId,
  useInterface,
  useMethodCall,
  usePastedInterface,
  type Interface,
} from "../ic/any.ts"
import { useWallet } from "../ic/canister.ts"
import { exampleOf, jsonText, type MethodInfo } from "../logic/json.ts"
import { ICP_LEDGER, ledgerOf } from "../logic/tokens.ts"
import { AsMember, Reading } from "../parts/member.tsx"

/**
 * The canisters page: any canister on the Internet Computer, called from
 * the interface it publishes (decision 0020). A call runs as the person
 * signed in here, never as the wallet.
 */
export function CanistersPage({ wallet, local }: { wallet: Principal; local: boolean }) {
  return (
    <section className="column">
      <div className="page-head">
        <p className="eyebrow">Tools</p>
        <h1>Canisters</h1>
        <p className="quiet">
          Call any canister on the Internet Computer by its id. The page reads the interface the
          canister publishes, and checks what you type against it before anything is sent. A call
          runs as you, not as the wallet: it cannot move the wallet&apos;s funds.
        </p>
      </div>
      <AsMember wallet={wallet}>{() => <Explorer wallet={wallet} local={local} />}</AsMember>
    </section>
  )
}

function Explorer({ wallet: id, local }: { wallet: Principal; local: boolean }) {
  const { client, wallet } = useWallet(id)
  const assets = useQuery(client.queryOptions(wallet, "assets"))
  const [typed, setTyped] = useState("")
  const [open, setOpen] = useState<Principal>()
  const pasted = usePastedInterface()
  const read = useInterface(open, id, local)
  const target = pasted.data?.id === open ? pasted.data : read.data
  const typedId = canisterId(typed)
  const known: Array<{ id: Principal; name: string }> = [
    { id, name: "This wallet" },
    { id: ICP_LEDGER, name: "ICP ledger" },
    ...(assets.data ?? []).flatMap((asset) =>
      asset.tag === "Icrc"
        ? [{ id: ledgerOf(asset) ?? asset.value, name: "Tracked token ledger" }]
        : [],
    ),
  ]
  const show = (canister: Principal) => {
    pasted.reset()
    setTyped(canister)
    setOpen(canister)
  }
  return (
    <>
      <form
        className="card form"
        onSubmit={(event) => {
          event.preventDefault()
          if (typedId !== undefined) show(typedId)
        }}
      >
        <label>
          Canister id
          <input
            value={typed}
            onChange={(event) => setTyped(event.target.value)}
            placeholder="ryjl3-tyaaa-aaaaa-aaaba-cai"
            autoComplete="off"
            spellCheck={false}
          />
          {typed.trim() !== "" && typedId === undefined && (
            <span className="error">This is not a canister id.</span>
          )}
        </label>
        <div className="buttons">
          <button type="submit" className="primary" disabled={typedId === undefined}>
            Open
          </button>
          {known.map((entry) => (
            <button key={entry.id} type="button" className="small" onClick={() => show(entry.id)}>
              {entry.name}
            </button>
          ))}
        </div>
      </form>
      {open !== undefined && target === undefined && read.isPending && (
        <div className="card">
          <Reading>Reading the canister&apos;s interface…</Reading>
        </div>
      )}
      {open !== undefined && target === undefined && read.isError && (
        <Paste
          id={open}
          reason={failureOf(read.error)}
          busy={pasted.isPending}
          error={pasted.isError ? failureOf(pasted.error) : undefined}
          onPaste={(candid) => pasted.mutate({ id: open, candid })}
        />
      )}
      {target !== undefined && (
        <Methods key={target.id} target={target} wallet={id} local={local} />
      )}
    </>
  )
}

/** For a canister that publishes no interface: its Candid, pasted. */
function Paste({
  id,
  reason,
  busy,
  error,
  onPaste,
}: {
  id: Principal
  reason: string
  busy: boolean
  error: string | undefined
  onPaste: (candid: string) => void
}) {
  const [candid, setCandid] = useState("")
  return (
    <form
      className="card form"
      onSubmit={(event) => {
        event.preventDefault()
        if (candid.trim()) onPaste(candid)
      }}
    >
      <p className="notice">
        The interface of {id} could not be read: {reason}.
      </p>
      <label>
        The canister&apos;s Candid, from its project or its documentation
        <textarea
          value={candid}
          onChange={(event) => setCandid(event.target.value)}
          rows={8}
          placeholder="service : { greet : (text) -> (text) query }"
          spellCheck={false}
        />
      </label>
      <p className="quiet small">
        Pasted Candid is your word for what the canister takes. If it is wrong, the canister refuses
        the call or its answer does not decode.
      </p>
      <div className="buttons">
        <button type="submit" className="primary" disabled={busy || !candid.trim()}>
          {busy ? "Reading…" : "Use this Candid"}
        </button>
      </div>
      {error !== undefined && <p className="error pre">{error}</p>}
    </form>
  )
}

const SOURCE: Record<Interface["source"], string> = {
  certified: "Interface certified by the IC",
  pasted: "Interface from Candid you pasted",
  "built-in": "The interface this page was built with",
}

function Methods({
  target,
  wallet,
  local,
}: {
  target: Interface
  wallet: Principal
  local: boolean
}) {
  const [filter, setFilter] = useState("")
  const [opened, setOpened] = useState<string>()
  const wanted = filter.trim().toLowerCase()
  const shown = target.methods.filter((method) => method.name.toLowerCase().includes(wanted))
  const reads = target.methods.filter((method) => method.reads).length
  return (
    <div className="card form">
      <div className="item-head">
        <strong>{target.id}</strong>
        <span className="chip">{SOURCE[target.source]}</span>
      </div>
      <p className="quiet">
        {target.methods.length} methods: {reads} only read, and {target.methods.length - reads}{" "}
        change the canister&apos;s state.
      </p>
      {target.omitted.length > 0 && (
        <p className="quiet small">
          Left out, since their types cannot be written here: {target.omitted.join("; ")}.
        </p>
      )}
      {target.methods.length > 8 && (
        <label>
          Find a method
          <input
            value={filter}
            onChange={(event) => setFilter(event.target.value)}
            placeholder="balance"
            autoComplete="off"
            spellCheck={false}
          />
        </label>
      )}
      <ul className="methods">
        {shown.map((method) => (
          <li key={method.name}>
            <button
              type="button"
              className="method"
              aria-expanded={opened === method.name}
              onClick={() => setOpened(opened === method.name ? undefined : method.name)}
            >
              <span className="method-name">{method.name}</span>
              <span className={method.reads ? "chip" : "chip accent"}>
                {method.reads ? "Reads" : "Changes state"}
              </span>
            </button>
            {opened === method.name && (
              <MethodForm target={target} info={method} wallet={wallet} local={local} />
            )}
          </li>
        ))}
      </ul>
      {shown.length === 0 && <p className="quiet">No method has “{filter.trim()}” in its name.</p>}
    </div>
  )
}

/** The JSON to start typing a method's arguments from. */
function exampleText(info: MethodInfo): string {
  const examples = info.method.args.map((arg) => exampleOf(arg))
  return examples.length === 0 ? "" : jsonText(examples.length === 1 ? examples[0] : examples)
}

function MethodForm({
  target,
  info,
  wallet,
  local,
}: {
  target: Interface
  info: MethodInfo
  wallet: Principal
  local: boolean
}) {
  const [text, setText] = useState(() => exampleText(info))
  const call = useMethodCall(wallet, local)
  let json: unknown = []
  let unread: string | undefined
  if (info.args.length > 0) {
    try {
      json = JSON.parse(text)
    } catch {
      unread = "This is not JSON yet."
    }
  }
  return (
    <form
      className="method-form form"
      onSubmit={(event) => {
        event.preventDefault()
        if (unread === undefined) {
          call.mutate({ target, method: info.name, json, write: !info.reads })
        }
      }}
    >
      <p className="types">
        ({info.args.join(", ")}) → ({info.results.join(", ")})
      </p>
      {info.args.length > 0 && (
        <label>
          {info.args.length === 1 ? "The argument, as JSON" : "The arguments, as a JSON list"}
          <textarea
            value={text}
            onChange={(event) => setText(event.target.value)}
            rows={Math.min(12, Math.max(2, text.split("\n").length))}
            spellCheck={false}
          />
          {unread !== undefined && text.trim() !== "" && <span className="error">{unread}</span>}
        </label>
      )}
      {info.args.length > 0 && (
        <p className="quiet small">
          A nat or an int is digits in quotes, a principal its text, a blob 0x and hex, a variant{" "}
          {'{ "tag": "Name", "value": … }'}, and an opt the value or null.
        </p>
      )}
      {!info.reads && (
        <p className="notice">
          This changes the canister&apos;s state, as you. It is sent once when you press the button,
          and it cannot be taken back.
        </p>
      )}
      <div className="buttons">
        <button
          type="submit"
          className={info.reads ? "primary" : ""}
          disabled={call.isPending || unread !== undefined}
        >
          {call.isPending ? "Calling…" : info.reads ? "Call" : "Send this call as me"}
        </button>
      </div>
      {call.isError && <p className="error pre">{failureOf(call.error)}</p>}
      {call.isSuccess && <pre className="output">{jsonText(call.data)}</pre>}
    </form>
  )
}

/** Why a call of any canister failed: what the canister answered, or what stopped the call. */
function failureOf(error: unknown): string {
  if (isReactorError(error)) {
    if (error.kind === "canister_err")
      return `The canister answered an error: ${jsonText(error.err)}`
    if (error.mayHaveExecuted) {
      return "The canister did not answer, and the call may have gone through. Read its state before sending it again."
    }
    return error.message
  }
  return error instanceof Error ? error.message : String(error)
}
