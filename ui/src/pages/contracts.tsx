import type { Principal } from "@meantjs/schema"
import { useMutation, useQuery } from "@tanstack/react-query"
import { useState } from "react"
import type { Account, Member } from "../generated/wallet.ts"
import { useWallet } from "../ic/canister.ts"
import { useEvm, useEvmToken } from "../ic/evm.ts"
import { isAddress, readFunction } from "../logic/abi.ts"
import type { Proposal } from "../logic/assistant.ts"
import { failureText } from "../logic/describe.ts"
import {
  contractCallProposal,
  tokenApprovalProposal,
  tokenTransferProposal,
  type ActionPayload,
  type Facts,
} from "../logic/tools.ts"
import { chainText } from "../logic/tokens.ts"
import { WalletPageLink } from "../parts/decide.tsx"
import { AsMember, Reading } from "../parts/member.tsx"

/**
 * The contracts page: read a contract on an EVM chain through the wallet,
 * and propose a call of one from an EVM account (decision 0020). A call is
 * proposed like a transfer, and an owner approves it on the wallet's own
 * page, which says in the wallet's words what the call does.
 */
export function ContractsPage({ wallet }: { wallet: Principal }) {
  return (
    <section className="column">
      <div className="page-head">
        <p className="eyebrow">Tools</p>
        <h1>Contracts</h1>
        <p className="quiet">
          Read a contract on an EVM chain, or propose a call of one from an EVM account: a
          token&apos;s transfer, a spending permission, or any function. An owner approves each call
          with a passkey on the wallet&apos;s own page.
        </p>
      </div>
      <AsMember wallet={wallet}>{(me) => <Contracts wallet={wallet} me={me} />}</AsMember>
    </section>
  )
}

function Contracts({ wallet: id, me }: { wallet: Principal; me: Member }) {
  const { client, wallet } = useWallet(id)
  const accounts = useQuery(client.queryOptions(wallet, "accounts"))
  const assets = useQuery(client.queryOptions(wallet, "assets"))
  const status = useQuery(client.queryOptions(wallet, "status"))
  // Without the contacts a proposal shows addresses alone, so their error stops nothing.
  const contacts = useQuery(client.queryOptions(wallet, "contacts"))
  const failed = accounts.error ?? assets.error ?? status.error
  if (failed) return <p className="card error">{failureText(failed)}</p>
  if (!accounts.data || !assets.data || !status.data) {
    return (
      <div className="card">
        <Reading>Reading the accounts…</Reading>
      </div>
    )
  }
  const facts: Facts = {
    accounts: accounts.data,
    assets: assets.data,
    bitcoin: status.data.bitcoin_network,
    ...(contacts.data ? { contacts: contacts.data } : {}),
  }
  const chains = facts.assets.flatMap((asset) => (asset.tag === "Evm" ? [asset.value] : []))
  const sources = facts.accounts.filter((account) => account.kind.tag === "Evm")
  if (chains.length === 0) {
    return (
      <p className="card">
        The wallet tracks no EVM chain, so it reads and calls no contract.{" "}
        <a href="/">Track one on the start page.</a>
      </p>
    )
  }
  const proposes = me.role.tag === "Owner" || me.role.tag === "Operator"
  return (
    <>
      {proposes && sources.length > 0 ? (
        <CallForm wallet={id} facts={facts} chains={chains} sources={sources} me={me} />
      ) : (
        <p className="card">
          {proposes
            ? "This wallet has no EVM account to call a contract from. Add one on its start page."
            : "Only an owner or an operator proposes a contract call. You can read contracts below."}
        </p>
      )}
      <ReadForm wallet={id} chains={chains} />
    </>
  )
}

function ChainSelect({
  chains,
  value,
  onChange,
}: {
  chains: readonly bigint[]
  value: bigint
  onChange: (chain: bigint) => void
}) {
  return (
    <label>
      Chain
      <select value={String(value)} onChange={(event) => onChange(BigInt(event.target.value))}>
        {chains.map((chain) => (
          <option key={String(chain)} value={String(chain)}>
            {chainText({ tag: "Evm", value: chain })}
          </option>
        ))}
      </select>
    </label>
  )
}

/** One input for each argument of the function typed so far, or why it does not read. */
function functionOf(text: string) {
  if (!text.trim()) return { inputs: [] as string[], outputs: [] as string[], error: undefined }
  try {
    const { signature, outputs } = readFunction(text)
    return { inputs: signature.inputs, outputs, error: undefined }
  } catch (error) {
    return {
      inputs: [] as string[],
      outputs: [] as string[],
      error: error instanceof Error ? error.message : String(error),
    }
  }
}

function Arguments({
  types,
  values,
  onChange,
}: {
  types: readonly string[]
  values: readonly string[]
  onChange: (values: string[]) => void
}) {
  return types.map((type, at) => (
    <label key={`${at} ${type}`}>
      Argument {at + 1}, {type}
      <input
        value={values[at] ?? ""}
        onChange={(event) => {
          const next = types.map((_, index) => values[index] ?? "")
          next[at] = event.target.value
          onChange(next)
        }}
        placeholder={
          type === "address"
            ? "0x and 40 hex digits"
            : type.endsWith("[]")
              ? 'A JSON list, such as ["1","2"]'
              : type.startsWith("uint") || type.startsWith("int")
                ? "A whole number, in the smallest units"
                : type === "bool"
                  ? "true or false"
                  : type === "string"
                    ? "Text"
                    : "0x and hex digits"
        }
        autoComplete="off"
        spellCheck={false}
      />
    </label>
  ))
}

type Kind = "send" | "allow" | "any"

const KINDS: ReadonlyArray<{ kind: Kind; label: string }> = [
  { kind: "send", label: "Send a token" },
  { kind: "allow", label: "Let a spender take a token" },
  { kind: "any", label: "Any function" },
]

function CallForm({
  wallet: id,
  facts,
  chains,
  sources,
  me,
}: {
  wallet: Principal
  facts: Facts
  chains: readonly bigint[]
  sources: readonly Account[]
  me: Member
}) {
  const { client, wallet } = useWallet(id)
  const propose = useMutation(
    client.mutationOptions(wallet, "propose", { invalidates: [[wallet, "pending"]] }),
  )
  const [kind, setKind] = useState<Kind>("send")
  const [fromId, setFromId] = useState(sources[0]?.id ?? 0)
  const [chain, setChain] = useState(chains[0] ?? 1n)
  const [contract, setContract] = useState("")
  const [to, setTo] = useState("")
  const [amount, setAmount] = useState("")
  const [text, setText] = useState("")
  const [args, setArgs] = useState<string[]>([])
  const [value, setValue] = useState("")
  const [words, setWords] = useState<Proposal>()
  const typed = functionOf(text)
  const token = useEvmToken(id, kind === "any" ? undefined : chain, contract)

  // What the form would propose, in words, or what it still needs.
  let proposal: Proposal | undefined
  let missing: string | undefined
  try {
    const base = { from_account: fromId, chain_id: Number(chain) }
    if (kind === "any") {
      if (isAddress(contract.trim()) && text.trim() && typed.error === undefined) {
        proposal = contractCallProposal(
          {
            ...base,
            contract,
            function: text,
            args: typed.inputs.map((_, at) => args[at] ?? ""),
            value,
          },
          facts,
        )
      }
    } else if (token.data && to.trim() && amount.trim()) {
      const tokenFacts = { contract: contract.trim(), ...token.data }
      proposal =
        kind === "send"
          ? tokenTransferProposal({ ...base, token: contract, to, amount }, facts, tokenFacts)
          : tokenApprovalProposal(
              { ...base, token: contract, spender: to, amount },
              facts,
              tokenFacts,
            )
    }
  } catch (error) {
    missing = error instanceof Error ? error.message : String(error)
  }

  if (propose.isSuccess && words) {
    return (
      <div className="card form">
        <p className="item-head">
          <strong>Action {String(propose.data.id)}</strong>
          <span className="pill pending">Proposed</span>
        </p>
        <p>{words.words}</p>
        <p className="quiet">
          It waits for an owner, who approves a contract call only on the wallet&apos;s own page.
          Nothing is sent before that.
        </p>
        <div className="buttons">
          <WalletPageLink id={propose.data.id} />
          <button
            type="button"
            onClick={() => {
              propose.reset()
              setWords(undefined)
              setAmount("")
            }}
          >
            Propose another call
          </button>
        </div>
      </div>
    )
  }
  return (
    <form
      className="card form"
      onSubmit={(event) => {
        event.preventDefault()
        if (proposal === undefined) return
        setWords(proposal)
        propose.mutate((proposal.payload as ActionPayload).action)
      }}
    >
      <h2>Propose a call</h2>
      <fieldset className="choice">
        <legend>What the call does</legend>
        <div className="segmented">
          {KINDS.map((entry) => (
            <label key={entry.kind}>
              <input
                type="radio"
                name="call-kind"
                checked={kind === entry.kind}
                onChange={() => setKind(entry.kind)}
              />
              <span>{entry.label}</span>
            </label>
          ))}
        </div>
      </fieldset>
      {me.role.tag === "Operator" && (
        <p className="notice">
          {kind === "any"
            ? "The wallet takes a call of any function from an owner only, unless its policy lets this page's members pay anyone. Ask an owner, or send a token."
            : "From this page a token goes only to the wallet's own accounts and its contacts, and a spender must be one of them."}
        </p>
      )}
      <label>
        From
        <select value={fromId} onChange={(event) => setFromId(Number(event.target.value))}>
          {sources.map((account) => (
            <option key={account.id} value={account.id}>
              {account.label}, {account.address}
            </option>
          ))}
        </select>
      </label>
      <ChainSelect chains={chains} value={chain} onChange={setChain} />
      <label>
        {kind === "any" ? "The contract's address" : "The token's contract address"}
        <input
          value={contract}
          onChange={(event) => setContract(event.target.value)}
          placeholder="0x and 40 hex digits"
          autoComplete="off"
          spellCheck={false}
        />
        {contract.trim() !== "" && !isAddress(contract.trim()) && (
          <span className="error">An address is 0x and 40 hex digits, with a right checksum.</span>
        )}
        {kind !== "any" && token.isFetching && <span className="quiet">Asking the token…</span>}
        {kind !== "any" && token.data && (
          <span className="quiet">
            The contract says: {token.data.symbol || "no symbol"}, {token.data.decimals} decimals.
          </span>
        )}
        {kind !== "any" && token.isError && (
          <span className="error">{failureText(token.error)}</span>
        )}
      </label>
      {kind === "any" ? (
        <>
          <label>
            The function, as Solidity declares it
            <input
              value={text}
              onChange={(event) => setText(event.target.value)}
              placeholder="deposit(uint256,address)"
              autoComplete="off"
              spellCheck={false}
            />
            {typed.error !== undefined && <span className="error">{typed.error}</span>}
          </label>
          <Arguments types={typed.inputs} values={args} onChange={setArgs} />
          <label>
            What the call sends of the chain&apos;s own token, if any
            <input
              value={value}
              onChange={(event) => setValue(event.target.value)}
              inputMode="decimal"
              placeholder="0.0"
              autoComplete="off"
            />
          </label>
        </>
      ) : (
        <>
          <label>
            {kind === "send" ? "To" : "The spender"}
            <input
              value={to}
              onChange={(event) => setTo(event.target.value)}
              placeholder="0x and 40 hex digits"
              autoComplete="off"
              spellCheck={false}
            />
          </label>
          <label>
            Amount{token.data?.symbol ? ` in ${token.data.symbol}` : ""}
            <input
              value={amount}
              onChange={(event) => setAmount(event.target.value)}
              inputMode="decimal"
              placeholder={kind === "allow" ? "0.0, or 0 to take the permission back" : "0.0"}
              autoComplete="off"
            />
          </label>
        </>
      )}
      {missing !== undefined && <p className="error">{missing}</p>}
      {proposal !== undefined && (
        <div className="panel">
          <p className="eyebrow">What you propose</p>
          <p>{proposal.words}</p>
          <ul className="details">
            {proposal.details.map((line) => (
              <li key={line}>{line}</li>
            ))}
          </ul>
        </div>
      )}
      <p className="quiet small">
        The fee is what the chain charges when the call runs. The wallet&apos;s guard reads
        transfers, not contract calls, so the wallet&apos;s page marks every call for the owner to
        weigh.
      </p>
      <div className="buttons">
        <button type="submit" className="primary" disabled={!proposal || propose.isPending}>
          {propose.isPending ? "Proposing…" : "Propose the call"}
        </button>
      </div>
      {propose.isError && <p className="error">{failureText(propose.error)}</p>}
    </form>
  )
}

const READS = [
  "balanceOf(address) returns (uint256)",
  "allowance(address,address) returns (uint256)",
  "totalSupply() returns (uint256)",
  "symbol() returns (string)",
]

function ReadForm({ wallet: id, chains }: { wallet: Principal; chains: readonly bigint[] }) {
  const evm = useEvm(id)
  const [chain, setChain] = useState(chains[0] ?? 1n)
  const [contract, setContract] = useState("")
  const [text, setText] = useState(READS[0] ?? "")
  const [args, setArgs] = useState<string[]>([])
  const typed = functionOf(text)
  const read = useMutation({
    mutationFn: () =>
      evm.read({
        chain,
        contract,
        call: text,
        args: typed.inputs.map((_, at) => args[at] ?? ""),
      }),
    retry: false,
  })
  const ready = isAddress(contract.trim()) && text.trim() !== "" && typed.error === undefined
  return (
    <form
      className="card form"
      onSubmit={(event) => {
        event.preventDefault()
        if (ready) read.mutate()
      }}
    >
      <h2>Read a contract</h2>
      <p className="quiet">
        A read sends no transaction and costs no gas. The wallet asks three providers and answers
        what two of them agree on; it allows 120 reads an hour.
      </p>
      <ChainSelect chains={chains} value={chain} onChange={setChain} />
      <label>
        The contract&apos;s address
        <input
          value={contract}
          onChange={(event) => setContract(event.target.value)}
          placeholder="0x and 40 hex digits"
          autoComplete="off"
          spellCheck={false}
        />
      </label>
      <label>
        The function, with what it returns
        <input
          value={text}
          onChange={(event) => {
            setText(event.target.value)
            read.reset()
          }}
          placeholder="balanceOf(address) returns (uint256)"
          autoComplete="off"
          spellCheck={false}
        />
        {typed.error !== undefined && <span className="error">{typed.error}</span>}
      </label>
      <div className="buttons">
        {READS.map((entry) => (
          <button
            key={entry}
            type="button"
            className="small"
            onClick={() => {
              setText(entry)
              setArgs([])
              read.reset()
            }}
          >
            {entry.split("(")[0]}
          </button>
        ))}
      </div>
      <Arguments types={typed.inputs} values={args} onChange={setArgs} />
      <div className="buttons">
        <button type="submit" className="primary" disabled={!ready || read.isPending}>
          {read.isPending ? "Reading…" : "Read"}
        </button>
      </div>
      {read.isError && <p className="error">{failureText(read.error)}</p>}
      {read.isSuccess && (
        <ul className="details">
          {read.data.length === 0 && <li>The call ran. Name what it returns to see its answer.</li>}
          {read.data.map((answer, at) => (
            <li key={`${at} ${answer}`}>
              {typed.outputs[at]}: {answer}
            </li>
          ))}
        </ul>
      )}
    </form>
  )
}
