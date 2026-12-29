import { isPrincipal, principal } from "@meantjs/schema"
import type { Account, AccountKind, Action, BitcoinNetwork, Chain } from "../generated/wallet.ts"
import { checksummed, encodeCall, hexOf, isAddress, readSignature } from "./abi.ts"
import type { Proposal } from "./assistant.ts"
import { actionText } from "./describe.ts"
import {
  amountText,
  assetsOf,
  chainText,
  defaultAsset,
  evmToken,
  kindText,
  readAmount,
  type Token,
} from "./tokens.ts"

/**
 * What the assistant's tools make of what the model gives them: each input
 * read as the tool's schema says, and each proposal built as the action the
 * wallet takes, with words for the person to say yes or no to. Nothing here
 * calls anything, so a test runs every tool's reading with made-up accounts.
 *
 * The model's input is never trusted: it is read field by field, and an
 * amount is the decimal text turned into base units exactly, or refused.
 */

/** What is wrong with a tool's input, in words the model can act on. */
export class ToolInputError extends Error {
  override name = "ToolInputError"
}

function fields(input: unknown): Record<string, unknown> {
  if (typeof input !== "object" || input === null || Array.isArray(input)) {
    throw new ToolInputError("the input is an object of the tool's fields")
  }
  return input as Record<string, unknown>
}

function field(input: unknown, name: string): unknown {
  const all = fields(input)
  return Object.hasOwn(all, name) ? all[name] : undefined
}

/** A text field; with `optional`, undefined when it is left out. */
export function textOf(input: unknown, name: string): string
export function textOf(input: unknown, name: string, optional: true): string | undefined
export function textOf(input: unknown, name: string, optional?: true): string | undefined {
  const value = field(input, name)
  if ((value === undefined || value === null) && optional) return undefined
  if (typeof value !== "string" || value.trim() === "") {
    throw new ToolInputError(`"${name}" is a text, and it is missing or empty`)
  }
  return value.trim()
}

/** A whole number of at most 32 bits; with `optional`, undefined when left out. */
export function wholeOf(input: unknown, name: string): number
export function wholeOf(input: unknown, name: string, optional: true): number | undefined
export function wholeOf(input: unknown, name: string, optional?: true): number | undefined {
  const value = field(input, name)
  if ((value === undefined || value === null) && optional) return undefined
  const number = typeof value === "string" && /^\d{1,10}$/.test(value) ? Number(value) : value
  if (
    typeof number !== "number" ||
    !Number.isInteger(number) ||
    number < 0 ||
    number > 0xffff_ffff
  ) {
    throw new ToolInputError(`"${name}" is a whole number`)
  }
  return number
}

/** The texts of a contract call's arguments; none when left out. */
export function argsOf(input: unknown, name = "args"): string[] {
  const value = field(input, name)
  if (value === undefined || value === null) return []
  if (!Array.isArray(value)) throw new ToolInputError(`"${name}" is a list of texts`)
  return value.map((item) =>
    typeof item === "string" ? item : Array.isArray(item) ? JSON.stringify(item) : String(item),
  )
}

/** What the tools know of the wallet before they build anything. */
export type Facts = {
  accounts: readonly Account[]
  /** The assets the wallet tracks. */
  assets: readonly Chain[]
  bitcoin: BitcoinNetwork
  /** The owners' contacts, when the caller read them: a proposal then names whom it pays. */
  contacts?: readonly { name: string; addresses: readonly { address: string }[] }[]
}

/** The account a tool names by its id. */
export function accountOf(input: unknown, name: string, facts: Facts): Account {
  const id = wholeOf(input, name)
  const account = facts.accounts.find((candidate) => candidate.id === id)
  if (account === undefined) {
    throw new ToolInputError(
      `the wallet has no account ${id}: its accounts are ${facts.accounts.map((each) => `${each.id} (${each.label})`).join(", ")}`,
    )
  }
  return account
}

/** An asset as the tools write it: `ICP`, `ICRC:<ledger>`, `EVM:<chain id>` or `BTC`. */
export function assetKey(chain: Chain): string {
  switch (chain.tag) {
    case "Icp":
      return "ICP"
    case "Icrc":
      return `ICRC:${chain.value}`
    case "Evm":
      return `EVM:${chain.value}`
    case "Bitcoin":
      return "BTC"
  }
}

/**
 * The asset a tool names for an account, or the account's own when it names
 * none: one the account holds and the wallet tracks, or it is refused.
 */
export function assetOf(text: string | undefined, account: Account, facts: Facts): Chain {
  const held = assetsOf(account, facts.assets)
  if (text === undefined) {
    const own = defaultAsset(account.kind) ?? held[0]
    if (own === undefined) {
      throw new ToolInputError(`the wallet tracks no asset the account "${account.label}" holds`)
    }
    return own
  }
  const wanted = text.trim().toUpperCase() === "BTC" ? "BTC" : text.trim()
  const found = held.find((asset) => assetKey(asset).toLowerCase() === wanted.toLowerCase())
  if (found === undefined) {
    throw new ToolInputError(
      `the account "${account.label}" (${kindText(account.kind)}) does not hold ${text}: it holds ${held.map(assetKey).join(", ") || "nothing the wallet tracks"}`,
    )
  }
  return found
}

/** An EVM account and a chain the wallet tracks, as a contract tool names them. */
export function evmSource(input: unknown, facts: Facts): { from: Account; chain: bigint } {
  const from = accountOf(input, "from_account", facts)
  if (from.kind.tag !== "Evm") {
    throw new ToolInputError(
      `the account "${from.label}" is ${kindText(from.kind)}, and a contract call is from an EVM account`,
    )
  }
  return { from, chain: chainOf(input, facts) }
}

/** The EVM chain a tool names, which the wallet must track. */
export function chainOf(input: unknown, facts: Facts): bigint {
  const chain = BigInt(wholeOf(input, "chain_id"))
  const tracked = facts.assets.flatMap((asset) => (asset.tag === "Evm" ? [asset.value] : []))
  if (!tracked.includes(chain)) {
    throw new ToolInputError(
      `the wallet does not track EVM chain ${chain}: it tracks ${tracked.join(", ") || "none"}`,
    )
  }
  return chain
}

/** An EVM address a tool names, in its checksummed form. */
export function addressOf(input: unknown, name: string): string {
  const text = textOf(input, name)
  if (!isAddress(text)) {
    throw new ToolInputError(
      `"${name}" is an EVM address: 0x and 40 hex digits, with a right checksum`,
    )
  }
  return checksummed(text)
}

function baseUnits(text: string, token: Token): bigint {
  const read = readAmount(text, token.decimals)
  if (read.amount === undefined) throw new ToolInputError(`the amount "${text}": ${read.error}`)
  return read.amount
}

/** What `propose` sends for an action: the action, and the request it answers if any. */
export type ActionPayload = { action: Action; request?: bigint }

/** A transfer of an account's own asset, as `propose_transfer` names it. */
export function transferProposal(
  input: unknown,
  facts: Facts,
  token: Token,
  asset: Chain,
  request?: { id: bigint; text: string },
): Proposal {
  const from = accountOf(input, "from_account", facts)
  const to = textOf(input, "to")
  const amount = baseUnits(textOf(input, "amount"), token)
  const action: Action = {
    tag: "Transfer",
    value: { from: from.id, asset, to, amount, fee: null, memo: null },
  }
  const payload: ActionPayload = request ? { action, request: request.id } : { action }
  return {
    words: `${actionText(action, from, token, { accounts: facts.accounts })}.`,
    details: [
      `The asset: ${chainText(asset)}.`,
      ...(request ? [`It answers the owner's request ${request.id}: “${request.text}”`] : []),
    ],
    payload,
  }
}

/**
 * An EVM address with the name the wallet knows it by beside it, “Ali”
 * (0x…), when exactly one of its accounts or contacts has it; the address
 * alone otherwise. A name is a label someone chose, so the address always
 * shows too.
 */
function known(address: string, facts: Facts): string {
  const same = (other: string) => other.toLowerCase() === address.toLowerCase()
  const names = [
    ...facts.accounts.filter((account) => same(account.address)).map((account) => account.label),
    ...(facts.contacts ?? [])
      .filter((contact) => contact.addresses.some((entry) => same(entry.address)))
      .map((contact) => contact.name),
  ]
  return names.length === 1 ? `“${names[0]}” (${address})` : address
}

/** What a token's contract says of it, with the address that names it. */
export type EvmTokenFacts = { contract: string; symbol: string; decimals: number }

function tokenName(token: EvmTokenFacts): string {
  return token.symbol
    ? `${token.symbol} (the token at ${token.contract})`
    : `the token at ${token.contract}`
}

/** An amount of a token: "5 USDC (the token at 0x…)", or "5 of the token at 0x…" when it has no symbol. */
function tokenAmount(typed: string, token: EvmTokenFacts): string {
  return `${typed} ${token.symbol ? "" : "of "}${tokenName(token)}`
}

function tokenUnits(text: string, token: EvmTokenFacts, zero: boolean): bigint {
  if (zero && /^0+(\.0+)?$/.test(text.trim())) return 0n
  return baseUnits(text, { symbol: token.symbol, decimals: token.decimals, fee: null })
}

function callAction(
  from: Account,
  chain: bigint,
  to: string,
  data: Uint8Array,
  value = 0n,
): Action {
  return { tag: "EvmCall", value: { from: from.id, chain, to, value, data, fee: null } }
}

const decimalsLine = (token: EvmTokenFacts) =>
  `The token's contract says it has ${token.decimals} decimals${token.symbol ? ` and the symbol ${token.symbol}` : ""}. Anyone can make a token with any symbol: its address is what names it.`

/** A token's `transfer`, as `propose_token_transfer` names it. */
export function tokenTransferProposal(
  input: unknown,
  facts: Facts,
  token: EvmTokenFacts,
): Proposal {
  const { from, chain } = evmSource(input, facts)
  const to = addressOf(input, "to")
  const typed = textOf(input, "amount")
  const amount = tokenUnits(typed, token, false)
  const data = encodeCall(readSignature("transfer(address,uint256)"), [to, amount.toString()])
  return {
    words: `Send ${tokenAmount(typed, token)} from “${from.label}” to ${known(to, facts)} on ${chainText({ tag: "Evm", value: chain })}.`,
    details: [decimalsLine(token), `In the token's smallest units: ${amount}.`],
    payload: { action: callAction(from, chain, token.contract, data) } satisfies ActionPayload,
  }
}

/** A token's `approve`, as `propose_token_approval` names it; an amount of zero takes it back. */
export function tokenApprovalProposal(
  input: unknown,
  facts: Facts,
  token: EvmTokenFacts,
): Proposal {
  const { from, chain } = evmSource(input, facts)
  const spender = addressOf(input, "spender")
  const typed = textOf(input, "amount")
  const amount = tokenUnits(typed, token, true)
  const data = encodeCall(readSignature("approve(address,uint256)"), [spender, amount.toString()])
  const on = chainText({ tag: "Evm", value: chain })
  return {
    words:
      amount === 0n
        ? `Take back what ${known(spender, facts)} may spend of ${tokenName(token)} that “${from.label}” holds on ${on}.`
        : `Let ${known(spender, facts)} spend up to ${tokenAmount(typed, token)} that “${from.label}” holds on ${on}.`,
    details: [
      decimalsLine(token),
      `In the token's smallest units: ${amount}.`,
      ...(amount === 0n
        ? []
        : ["The spender can take the tokens at any time, without asking again."]),
    ],
    payload: { action: callAction(from, chain, token.contract, data) } satisfies ActionPayload,
  }
}

/** Any other call of a contract, as `propose_contract_call` names it. */
export function contractCallProposal(input: unknown, facts: Facts): Proposal {
  const { from, chain } = evmSource(input, facts)
  const contract = addressOf(input, "contract")
  const signature = readSignature(textOf(input, "function"))
  const args = argsOf(input)
  const data = encodeCall(signature, args)
  const native = evmToken(chain)
  // A form's empty box, like a field left out, sends nothing with the call.
  const blank = typeof field(input, "value") === "string" && !String(field(input, "value")).trim()
  const typed = blank ? undefined : textOf(input, "value", true)
  const value = typed === undefined || /^0+(\.0+)?$/.test(typed) ? 0n : baseUnits(typed, native)
  const on = chainText({ tag: "Evm", value: chain })
  return {
    words: `Call ${signature.name} of the contract ${known(contract, facts)} on ${on} from “${from.label}”${
      value === 0n ? "" : `, sending ${amountText(value, native)} with the call`
    }.`,
    details: [
      `The function: ${signature.name}(${signature.inputs.join(",")}).`,
      ...signature.inputs.map((type, at) => `Argument ${at + 1}, ${type}: ${args[at]}`),
      "The wallet cannot tell what this call does: an owner sees its data, and approves it only on the wallet's own page.",
      `The call's data: ${hexOf(data)}`,
    ],
    payload: { action: callAction(from, chain, contract, data, value) } satisfies ActionPayload,
  }
}

/** The kind of account an address is for, by its form. */
export function addressKind(address: string, bitcoin: BitcoinNetwork): AccountKind {
  const text = address.trim()
  if (/^0x[0-9a-fA-F]{40}$/.test(text)) {
    if (!isAddress(text)) throw new ToolInputError("the EVM address has a wrong checksum")
    return { tag: "Evm" }
  }
  if (
    /^(bc1|tb1|bcrt1)[0-9a-z]{20,}$/i.test(text) ||
    /^[13mn2][1-9A-HJ-NP-Za-km-z]{25,39}$/.test(text)
  ) {
    return { tag: "Bitcoin", value: bitcoin }
  }
  const [owner = ""] = text.split(/[-.](?=[0-9a-f]*\.?[0-9a-f]*$)/)
  if (isPrincipal(text) || isPrincipal(owner) || /^[a-z0-9-]+-[a-z0-9]{7}\.[0-9a-f]+$/.test(text)) {
    return { tag: "InternetComputer" }
  }
  throw new ToolInputError(
    "the address is not an EVM address, a Bitcoin address, a principal or an ICRC-1 account",
  )
}

/** A new contact, as `propose_contact` names it. */
export function contactProposal(input: unknown, facts: Facts): Proposal {
  const name = textOf(input, "name")
  const address = textOf(input, "address")
  const kind = addressKind(address, facts.bitcoin)
  const action: Action = {
    tag: "SetContact",
    value: {
      id: null,
      name,
      addresses: [{ kind, address: kind.tag === "Evm" ? checksummed(address) : address }],
    },
  }
  return {
    words: `Add the contact “${name}” with the ${kindText(kind)} address ${address}.`,
    details: ["Once an owner approves it, transfers proposed from this page may pay this address."],
    payload: { action } satisfies ActionPayload,
  }
}

/** The id of an owner's request a tool names, as digits. */
export function requestIdOf(input: unknown): bigint | undefined {
  const value = field(input, "request_id")
  if (value === undefined || value === null || value === "") return undefined
  const text = typeof value === "number" ? String(value) : value
  if (typeof text !== "string" || !/^\d{1,19}$/.test(text.trim())) {
    throw new ToolInputError('"request_id" is the request\'s number')
  }
  return BigInt(text.trim())
}

/** A canister id a tool names. */
export function canisterOf(input: unknown, name = "canister_id") {
  const text = textOf(input, name).toLowerCase()
  if (!isPrincipal(text)) throw new ToolInputError(`"${name}" is not a canister id`)
  return principal(text)
}
