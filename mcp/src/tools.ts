// The tools an AI agent gets: read the wallet, ask to join it as a proposer,
// and propose transfers. None approves, runs or rejects anything, and the
// wallet would refuse a proposer that tried: every transfer the agent
// proposes waits for an owner or an approver on the wallet's Approvals page.
import { isPrincipal, principal } from "@meantjs/schema"
import { isReactorError, type Client } from "@ic-reactor/core"
import type { Grant } from "@meantjs/consent"
import { checkGrant, type ConfirmedTerms } from "@meantjs/consent/terms"
import { displayAmount, displayBytes, parseAmount, parseBytes, resolveName } from "@meantjs/format"
import { actor as ledgerActor, type Actor as Ledger } from "./generated/icrc1.ts"
import {
  actor as walletActor,
  type Account,
  type AccountKind,
  type Action,
  type Actor as Wallet,
  type AuditEvent,
  type Approval,
  type Chain,
  type Contact,
  type Pending,
  type RequestTerms,
  type TermsConfirmation,
} from "./generated/wallet.ts"
import type { Config } from "./config.ts"
import { joinCode } from "./join-code.ts"
import { InvalidArguments, type Tool } from "./protocol.ts"

/** The ICP ledger, at its mainnet id on every network. */
const ICP_LEDGER = "ryjl3-tyaaa-aaaaa-aaaba-cai"
/** The longest memo a transfer carries, in bytes. */
const MAX_MEMO_BYTES = 32

type Token = { symbol: string; decimals: number }

/**
 * The EVM chains a wallet holds, those the EVM RPC canister has providers
 * of, by chain id: their names, and their native token's symbol.
 */
const EVM_CHAINS: ReadonlyArray<{ id: bigint; name: string; symbol: string }> = [
  { id: 1n, name: "Ethereum", symbol: "ETH" },
  { id: 11_155_111n, name: "Sepolia", symbol: "Sepolia ETH" },
  { id: 42_161n, name: "Arbitrum One", symbol: "ETH on Arbitrum One" },
  { id: 8_453n, name: "Base", symbol: "ETH on Base" },
  { id: 10n, name: "Optimism", symbol: "ETH on Optimism" },
]

/** JSON for the model: bigints as decimal text, two spaces of indent. */
function json(value: unknown): string {
  return JSON.stringify(
    value,
    (_key, item: unknown) => (typeof item === "bigint" ? item.toString() : item),
    2,
  )
}

/** A time the wallet gives in nanoseconds since the epoch. */
function dateOf(ns: bigint): string {
  return new Date(Number(ns / 1_000_000n)).toISOString()
}

export function chainText(chain: Chain): string {
  switch (chain.tag) {
    case "Icp":
      return "ICP"
    case "Icrc":
      return `ICRC-1 token of ledger ${chain.value}`
    case "Bitcoin":
      return chain.value.tag === "Mainnet" ? "Bitcoin" : `Bitcoin ${chain.value.tag.toLowerCase()}`
    case "Evm":
      return (
        EVM_CHAINS.find((known) => known.id === chain.value)?.name ?? `EVM chain ${chain.value}`
      )
  }
}

/** An account's kind, in a few words. */
export function kindText(kind: AccountKind): string {
  switch (kind.tag) {
    case "InternetComputer":
      return "Internet Computer: ICP and the tracked ICRC-1 tokens"
    case "Bitcoin":
      return chainText({ tag: "Bitcoin", value: kind.value })
    case "Evm":
      return "EVM: the native token of each tracked EVM chain, at one address"
  }
}

/** An account's kind, by name only, as a contact's address names it. */
export function kindName(kind: AccountKind): string {
  switch (kind.tag) {
    case "InternetComputer":
      return "Internet Computer"
    case "Bitcoin":
      return chainText({ tag: "Bitcoin", value: kind.value })
    case "Evm":
      return "EVM"
  }
}

/**
 * What an account of `kind` sends and reads when no asset is named. An EVM
 * transfer names its chain.
 */
function defaultAsset(kind: AccountKind): Chain | undefined {
  switch (kind.tag) {
    case "InternetComputer":
      return { tag: "Icp" }
    case "Bitcoin":
      return { tag: "Bitcoin", value: kind.value }
    case "Evm":
      return undefined
  }
}

/**
 * The asset a tool argument names for `account`: for an EVM account, a chain
 * by its name or chain id; otherwise ICP, an ICRC-1 ledger by its canister
 * id, or when absent the account's own default.
 */
export function assetArg(named: string | undefined, account: Account): Chain {
  if (account.kind.tag === "Evm") {
    const chain = EVM_CHAINS.find(
      (known) => known.name.toLowerCase() === named?.toLowerCase() || String(known.id) === named,
    )
    if (chain === undefined) {
      const names = EVM_CHAINS.map((known) => known.name).join(", ")
      throw new InvalidArguments(
        `asset: an EVM account needs its chain, one of ${names}, by name or chain id`,
      )
    }
    return { tag: "Evm", value: chain.id }
  }
  if (named === undefined || named === "") {
    const asset = defaultAsset(account.kind)
    if (asset === undefined) {
      throw new InvalidArguments(`this server cannot use a ${kindText(account.kind)} account`)
    }
    return asset
  }
  if (named.toUpperCase() === "ICP") return { tag: "Icp" }
  if (isPrincipal(named)) return { tag: "Icrc", value: principal(named) }
  throw new InvalidArguments(`asset: “${named}” is neither ICP nor a ledger's canister id`)
}

/**
 * Whether `text` reads as an address, which is never looked up as a name: a
 * principal, an ICRC-1 account in its text form, a Bitcoin address or an EVM
 * address. A label that reads as one never matches either.
 */
export function isAddress(text: string): boolean {
  const account = /^([a-z0-9-]+)-[a-z2-7]{7}\.[0-9a-f]{1,64}$/.exec(text)
  return (
    isPrincipal(text) ||
    (account !== null && isPrincipal(account[1]!)) ||
    /^0x[0-9a-fA-F]{40}$/.test(text) ||
    /^(bc1|tb1|bcrt1)[02-9ac-hj-np-z]{6,87}$/i.test(text) ||
    /^[123mn][1-9A-HJ-NP-Za-km-z]{25,34}$/.test(text)
  )
}

/**
 * The one account named `name`, by Meant's names rule (`resolveName` of
 * @meantjs/format, decision D-045 of the profile spec): names compare after
 * NFKC, lowercase and whitespace runs made one space, an address is never a
 * name, and it takes exactly one match, or a refusal that tells the agent to
 * ask. `kinds` narrows the accounts first, as an asset does: "Main" names one
 * ICP account even when the Bitcoin and EVM accounts are also called "Main".
 */
export function accountNamed(
  accounts: readonly Account[],
  name: string,
  kinds?: readonly AccountKind["tag"][],
): Account {
  const found = resolveName(
    accounts.map((account) => ({ name: account.label, value: account, kind: account.kind.tag })),
    name,
    {
      isValue: isAddress,
      kind: (kind) => kinds === undefined || kinds.includes(kind as AccountKind["tag"]),
    },
  )
  // An address is a value, never a name: it names no account, and neither does a label that reads as one.
  if ("entry" in found) return found.entry.value
  if ("error" in found && found.error === "ambiguous") {
    const which = found.entries
      .map(({ value: account }) => `${account.id}, ${kindText(account.kind)}`)
      .join("; ")
    throw new InvalidArguments(
      `${found.entries.length} accounts are named “${name}” (${which}): ask the person which one, then pass its id`,
    )
  }
  throw new InvalidArguments(
    `no account is named “${name}”; wallet_accounts lists their ids and labels`,
  )
}

/**
 * The address a recipient's name stands for, by the same rule over the
 * wallet's own accounts and the owners' contacts together (decision 0015):
 * exactly one of them has the name, and for a contact, its address for
 * accounts of `kind`, the kind the transfer sends from. Otherwise a refusal
 * that tells the agent to ask.
 */
export function recipientNamed(
  accounts: readonly Account[],
  contacts: readonly Contact[],
  name: string,
  kind: AccountKind,
): { address: string; names: string } {
  type Named = { account: Account } | { contact: Contact }
  const found = resolveName<Named>(
    [
      ...accounts.map((account) => ({ name: account.label, value: { account } })),
      ...contacts.map((contact) => ({ name: contact.name, value: { contact } })),
    ],
    name,
    { isValue: isAddress },
  )
  if ("entry" in found) {
    const named = found.entry.value
    if ("account" in named) {
      return {
        address: named.account.address,
        names: `to “${name}” is account ${named.account.id}, ${named.account.address}`,
      }
    }
    const address = named.contact.addresses.find((address) => sameKind(address.kind, kind))
    if (address === undefined) {
      throw new InvalidArguments(
        `the contact “${named.contact.name}” has no ${kindName(kind)} address: ask the person for one, or for another account to send from`,
      )
    }
    return {
      address: address.address,
      names: `to “${name}” is the contact “${named.contact.name}”, ${address.address}`,
    }
  }
  if ("error" in found && found.error === "ambiguous") {
    const which = found.entries
      .map(({ value }) =>
        "account" in value
          ? `account ${value.account.id}, ${kindText(value.account.kind)}`
          : `contact ${value.contact.id}`,
      )
      .join("; ")
    throw new InvalidArguments(
      `${found.entries.length} accounts or contacts are named “${name}” (${which}): ask the person which one, then pass its address`,
    )
  }
  throw new InvalidArguments(
    `no account or contact is named “${name}”; wallet_accounts and wallet_contacts list them. Ask the person for the address`,
  )
}

function sameKind(a: AccountKind, b: AccountKind): boolean {
  return (
    a.tag === b.tag && (a.tag !== "Bitcoin" || b.tag !== "Bitcoin" || a.value.tag === b.value.tag)
  )
}

/** The account kinds that can send an asset named as `assetArg` reads it. */
function kindsSending(named: string | undefined): AccountKind["tag"][] {
  if (named === undefined || named === "") return ["InternetComputer", "Bitcoin"]
  if (named.toUpperCase() === "ICP" || isPrincipal(named)) return ["InternetComputer"]
  return ["Evm"]
}

/** The tracked assets an account of `kind` holds, its default first. */
function heldBy(kind: AccountKind, tracked: readonly Chain[]): Chain[] {
  switch (kind.tag) {
    case "InternetComputer":
      return tracked.filter((asset) => asset.tag === "Icp" || asset.tag === "Icrc")
    case "Bitcoin":
      return [{ tag: "Bitcoin", value: kind.value }]
    case "Evm":
      return tracked.filter((asset) => asset.tag === "Evm")
  }
}

/** Why a call failed, for the model: the wallet's own error when it refused. */
export function failureText(error: unknown): string {
  if (isReactorError(error) && error.kind === "canister_err") {
    const err = error.err as { tag: string; value?: unknown }
    const detail =
      err.value === undefined
        ? ""
        : `: ${typeof err.value === "string" ? err.value : json(err.value)}`
    return `The wallet refused ${error.method}: ${err.tag}${detail}`
  }
  return error instanceof Error ? error.message : String(error)
}

/** An audit log event, in a few words. */
export function eventText(event: AuditEvent): string {
  switch (event.tag) {
    case "Claimed":
      return "claimed the wallet"
    case "JoinRequested":
      return "asked to join"
    case "AccountAdded":
      return `added account ${event.value}`
    case "AccountRenamed":
      return `renamed account ${event.value.account} from “${event.value.from}” to “${event.value.to}”`
    case "AssetTracked":
      return `tracked ${event.value.tag === "Evm" ? "" : "the "}${chainText(event.value)}`
    case "AssetUntracked":
      return `stopped tracking ${event.value.tag === "Evm" ? "" : "the "}${chainText(event.value)}`
    case "Proposed":
    case "Approved":
    case "Rejected":
      return `${event.tag.toLowerCase()} action ${event.value}`
    case "ApprovedFlagged":
      return `approved action ${event.value} anyway: the wallet's guard had not cleared it, and the wallet's page showed why`
    // The wallet logs a run that failed, such as a transfer the ledger
    // refused, the same as one that succeeded.
    case "Executed":
      return `ran action ${event.value}, which may have failed: the log does not say`
    case "ExtensionCall":
      return `extension ${event.value.extension} asked: ${event.value.request}`
    case "UpgradeStaged":
      return `staged the upgrade to ${event.value}`
    case "UpgradeInstalled":
      return `installed version ${event.value}`
    case "UpgradeFailed":
      return `the upgrade failed: ${event.value}`
    case "CyclesLow":
      return `cycles ran low: ${event.value}`
    case "Asked":
      return `wrote request ${event.value}`
    case "RequestClosed":
      return `closed request ${event.value}`
    case "TermsProposed":
      return `wrote the terms of request ${event.value}`
    case "TermsConfirmed":
      return `confirmed the terms of request ${event.value}`
    case "TermsDeclined":
      return `said no to the terms of request ${event.value}`
    case "GuardLoaded":
      return `loaded the guard model ${event.value}`
  }
}

/**
 * Refuses a transfer outside the terms an owner confirmed for its request
 * (decision 0014). No tool writes terms since decision 0019, where the
 * wallet's guard decides; a request from before may still carry them.
 */
export function checkTerms(
  request: bigint,
  confirmation: TermsConfirmation,
  grant: Grant | null,
  now: bigint,
): void {
  let result: { fits: boolean; reasons: string[] }
  try {
    const parsed: unknown = JSON.parse(confirmation.terms)
    if (parsed === null || typeof parsed !== "object" || Array.isArray(parsed)) throw new Error()
    const confirmed = { ...parsed, id: confirmation.id } as ConfirmedTerms
    result = checkGrant(confirmed, grant, {
      tokens: { [confirmed.symbol]: { canister: confirmed.token, decimals: confirmed.decimals } },
      now,
      utcOffsetMinutes: confirmed.utcOffsetMinutes,
    })
  } catch {
    throw new InvalidArguments(
      `the terms an owner confirmed for request ${request} cannot be read: ask the owner to close the request and write it again`,
    )
  }
  if (!result.fits) {
    throw new InvalidArguments(
      `this transfer is outside the terms an owner confirmed for request ${request}, “${confirmation.text}”: ${result.reasons.join("; ")}. Propose one within the terms, or ask the user`,
    )
  }
}

/** The terms a request from before decision 0019 carries, and what an owner said to them, for the model. */
function termsView(terms: RequestTerms | null) {
  if (terms === null) return null
  return {
    version: terms.version,
    draft: terms.draft,
    written_at: dateOf(terms.drafted_at_ns),
    state:
      terms.confirmed !== null
        ? "confirmed by an owner"
        : terms.declined !== null
          ? "an owner said no"
          : "waiting for an owner to confirm them",
    ...(terms.confirmed !== null && {
      confirmed: terms.confirmed.text,
      confirmed_at: dateOf(terms.confirmed.at_ns),
    }),
    ...(terms.declined !== null && { declined_at: dateOf(terms.declined.at_ns) }),
  }
}

/**
 * A memo as @meantjs/format shows bytes it reads as UTF-8: the text, quoted,
 * when it is text without control or invisible characters, and otherwise 0x
 * and its hex, which is also how the memo argument takes such bytes.
 */
export function memoText(memo: Uint8Array): string {
  const shown = displayBytes(memo, { encoding: "utf8" })
  return shown === displayBytes(memo, { encoding: "hex" }) ? shown : `“${shown}”`
}

/** What `parse` returns, or the argument's refusal: `amount: …` with @meantjs/format's reason. */
function read<T>(name: string, parse: () => T): T {
  try {
    return parse()
  } catch (error) {
    throw new InvalidArguments(`${name}: ${error instanceof Error ? error.message : String(error)}`)
  }
}

/** A string argument with its whitespace trimmed, or undefined when absent. */
function text(args: Record<string, unknown>, name: string): string | undefined {
  const value = args[name]
  return typeof value === "string" ? value.trim() : undefined
}

function integer(args: Record<string, unknown>, name: string): number | undefined {
  const value = args[name]
  return typeof value === "number" ? value : undefined
}

/**
 * The tools, each of which reports a refusal of the wallet by its error, such
 * as `Forbidden: a proposer proposes only transfers`.
 */
export function walletTools(client: Client, config: Config): Tool[] {
  return tools(client, config).map((tool) => ({
    ...tool,
    run: (args) =>
      tool.run(args).catch((error: unknown) => {
        throw error instanceof InvalidArguments ? error : new Error(failureText(error))
      }),
  }))
}

/** The `asset` argument of the tools that read or send one. */
const ASSET = {
  type: "string" as const,
  description:
    "From an Internet Computer account: “ICP”, or a tracked ICRC-1 token's ledger canister id from wallet_accounts. From an EVM account: a tracked chain from wallet_accounts, by name or chain id, such as “Base” or “8453”. Leave it out for ICP, or for a Bitcoin account's bitcoin.",
}

function tools(client: Client, config: Config): Tool[] {
  const wallet = client.canister<Wallet>(walletActor, { id: config.wallet, certified: true })
  const approvals = `${config.pages}/approvals`
  const tokens = new Map<string, Promise<Token | undefined>>()

  /** What a chain's accounts hold, read from its ledger once. */
  const tokenOf = (chain: Chain): Promise<Token | undefined> => {
    switch (chain.tag) {
      case "Bitcoin":
        return Promise.resolve({
          symbol: chain.value.tag === "Mainnet" ? "BTC" : `${chain.value.tag.toLowerCase()} BTC`,
          decimals: 8,
        })
      case "Evm":
        return Promise.resolve({
          symbol:
            EVM_CHAINS.find((known) => known.id === chain.value)?.symbol ??
            `ETH on chain ${chain.value}`,
          decimals: 18,
        })
      case "Icp":
      case "Icrc": {
        const id = chain.tag === "Icp" ? ICP_LEDGER : chain.value
        let token = tokens.get(id)
        if (token === undefined) {
          const ledger = client.canister<Ledger>(ledgerActor, { id, certified: true })
          token = ledger.icrc1_metadata().then((metadata) => {
            const entry = (key: string) => metadata.find(([name]) => name === key)?.[1]
            const symbol = entry("icrc1:symbol")
            const decimals = entry("icrc1:decimals")
            if (symbol?.tag !== "Text" || decimals?.tag !== "Nat" || decimals.value > 255n) {
              return undefined
            }
            const token = { symbol: symbol.value, decimals: Number(decimals.value) }
            // A symbol @meantjs/format refuses (empty, over 32 characters, or with control or
            // invisible characters, such as a bidirectional override) is shown nowhere.
            try {
              displayAmount(0n, token)
            } catch {
              return undefined
            }
            return token
          })
          // A failed read is tried again next time.
          token.catch(() => tokens.delete(id))
          tokens.set(id, token)
        }
        return token
      }
    }
  }

  const amountText = (amount: bigint, token: Token | undefined) =>
    token ? displayAmount(amount, token) : `${amount} base units`

  const accountOf = async (id: number): Promise<Account> => {
    const account = (await wallet.accounts()).find((account) => account.id === id)
    if (account === undefined) throw new InvalidArguments(`the wallet has no account ${id}`)
    return account
  }

  const describe = async (action: Action, accounts: readonly Account[]): Promise<string> => {
    switch (action.tag) {
      case "Transfer": {
        const { from, asset, to, amount, fee, memo } = action.value
        const account = accounts.find((account) => account.id === from)
        const sent = asset ?? (account && defaultAsset(account.kind))
        const token = sent && (await tokenOf(sent).catch(() => undefined))
        const source = account ? `account ${from} (“${account.label}”)` : `account ${from}`
        const extras = [
          fee === null
            ? ""
            : sent?.tag === "Evm"
              ? `, at most ${amountText(fee, token)} in fees`
              : `, fee ${amountText(fee, token)}`,
          memo === null ? "" : `, memo ${memoText(memo)}`,
        ].join("")
        return `Send ${amountText(amount, token)} from ${source} to ${to}${extras}`
      }
      case "AddMember":
        return `Add ${action.value.id} as ${action.value.role.tag}, “${action.value.label}”`
      case "ChangeRole":
        return `Make ${action.value.id} ${action.value.role.tag}`
      case "RemoveMember":
        return `Remove the member ${action.value}`
      case "SetContact": {
        const { id, name, addresses } = action.value
        const at = addresses.map((address) => `${kindName(address.kind)} ${address.address}`)
        return `${id === null ? "Add the contact" : `Change contact ${id} to`} “${name}”: ${at.join("; ")}`
      }
      case "RemoveContact":
        return `Remove contact ${action.value}`
      default:
        return "value" in action ? `${action.tag}: ${json(action.value)}` : action.tag
    }
  }

  /**
   * What the wallet's guard said of an open action when it was proposed
   * (decision 0019), as the wallet's page shows it to the owners: nothing
   * for an action the guard has nothing to say of.
   */
  const guardView = (shown: Approval | undefined) =>
    shown === undefined || shown.guard.length === 0
      ? {}
      : {
          guard: {
            ...(shown.request !== null && { request: shown.request }),
            says: shown.guard,
            flagged: shown.flagged,
          },
        }

  const pendingView = async (pending: Pending, accounts: readonly Account[], shown?: Approval) => ({
    action: pending.id,
    what: await describe(pending.action, accounts),
    // The wallet sends a transfer itself once it has its approvals and its
    // wait is over (decision 0023); a wallet from before leaves it to a member.
    state:
      pending.state.tag === "Waiting"
        ? `Waiting for approvals: ${pending.approvals.length} of ${pending.quorum}${
            pending.wallet_runs === true ? ". The wallet sends it once it has them" : ""
          }`
        : pending.state.tag === "Ready" && pending.executable_after_ns > 0n
          ? pending.wallet_runs === true
            ? `Approved. The wallet sends it from ${dateOf(pending.executable_after_ns)}`
            : `Ready to run from ${dateOf(pending.executable_after_ns)}`
          : "value" in pending.state
            ? { [pending.state.tag]: pending.state.value }
            : pending.state.tag,
    proposed_by: pending.proposed_by === client.caller() ? "you" : pending.proposed_by,
    proposed_at: dateOf(pending.proposed_at_ns),
    open_until: dateOf(pending.expires_at_ns),
    request: pending.request,
    ...guardView(shown),
  })

  return [
    {
      name: "wallet_whoami",
      title: "Who you are to the wallet",
      description:
        "Your principal, the wallet's id and pages, and your role in it: a proposer, or not a member yet. Call it first.",
      inputSchema: { type: "object", properties: {}, additionalProperties: false },
      readOnly: true,
      run: async () => {
        const status = await wallet.status()
        const me = status.claimed ? await wallet.whoami() : null
        return json({
          you: client.caller(),
          wallet: config.wallet,
          network: config.network,
          pages: config.pages,
          version: status.version,
          member: me && { role: me.role.tag, label: me.label, since: dateOf(me.added_at_ns) },
          next: !status.claimed
            ? "The wallet has no owner yet, so nobody can join it."
            : me === null
              ? "You are not a member. Call wallet_join, and give the user the code it returns."
              : me.role.tag === "Proposer"
                ? `You read the wallet and propose transfers. Each waits for an owner or an approver at ${approvals}.`
                : `You are ${me.role.tag}, but this server only reads and proposes.`,
        })
      },
    },
    {
      name: "wallet_join",
      title: "Ask to join the wallet",
      description:
        "Asks to join the wallet as a proposer: one who reads it and proposes transfers, and whose approval never counts. An owner approves the request on the wallet's Approvals page, after checking it shows the code this returns. Asking again while the request is open returns the same request.",
      inputSchema: {
        type: "object",
        properties: {
          label: {
            type: "string",
            description: "A name for this agent that the owners see, such as “Claude on my Mac”.",
          },
        },
        additionalProperties: false,
      },
      readOnly: false,
      run: async (args) => {
        const label = text(args, "label") || "AI agent"
        const pending = await wallet.request_join(label, { tag: "Proposer" })
        const role = pending.action.tag === "AddMember" ? pending.action.value.role.tag : "?"
        const code = joinCode(client.caller())
        return json({
          request: pending.id,
          you: client.caller(),
          asks_to_be: role,
          label: pending.action.tag === "AddMember" ? pending.action.value.label : label,
          code,
          open_until: dateOf(pending.expires_at_ns),
          next: `Tell the user to open ${approvals}, check that the join request shows the code ${code}, then approve it and run it. Once it has run, call wallet_whoami.`,
        })
      },
    },
    {
      name: "wallet_accounts",
      title: "The wallet's accounts",
      description:
        "The wallet's accounts: each one's id, label, kind, address and the assets it holds. An Internet Computer account holds ICP and every ICRC-1 token the owners track, each named by its ledger's canister id; a Bitcoin account holds bitcoin; an EVM account holds the native token of every EVM chain the owners track, each named by its chain, at one address. Transfers name the account they send from by its id or its label, and the asset unless it is ICP or the account's bitcoin.",
      inputSchema: { type: "object", properties: {}, additionalProperties: false },
      readOnly: true,
      run: async () => {
        const [accounts, tracked] = await Promise.all([wallet.accounts(), wallet.assets()])
        const assetView = async (asset: Chain) => ({
          asset:
            asset.tag === "Icrc"
              ? asset.value
              : asset.tag === "Icp"
                ? "ICP"
                : asset.tag === "Evm"
                  ? chainText(asset)
                  : null,
          name: chainText(asset),
          token: (await tokenOf(asset).catch(() => undefined)) ?? null,
        })
        return json(
          await Promise.all(
            accounts.map(async (account) => {
              const held = heldBy(account.kind, tracked)
              return {
                id: account.id,
                label: account.label,
                kind: kindText(account.kind),
                address: account.address,
                icp_account_id: account.icp_account_id,
                assets: await Promise.all(held.map(assetView)),
              }
            }),
          ),
        )
      },
    },
    {
      name: "wallet_contacts",
      title: "The owners' contacts",
      description:
        "The owners' address book: each contact's id, name and addresses, at most one for each kind of account. A transfer's to may be a contact's name, which sends to its address for the kind of account sent from; the wallet's guard then checks the recipient against the owner's words. Only owners add, change or remove contacts, on the wallet's Settings page; a new contact or a changed address waits a day before it counts. A proposer's transfer to an address that is not a contact, not one of the wallet's accounts and not written in the owner's request is refused, unless the owners allow any.",
      inputSchema: { type: "object", properties: {}, additionalProperties: false },
      readOnly: true,
      run: async () =>
        json(
          (await wallet.contacts()).map((contact) => ({
            id: contact.id,
            name: contact.name,
            addresses: contact.addresses.map((address) => ({
              kind: kindName(address.kind),
              address: address.address,
            })),
            since: dateOf(contact.changed_at_ns ?? contact.added_at_ns),
          })),
        ),
    },
    {
      name: "wallet_balance",
      title: "An account's balance",
      description:
        "What one of the wallet's accounts holds of an asset now, as its ledger, the Bitcoin network or an EVM chain's providers report it.",
      inputSchema: {
        type: "object",
        properties: {
          account: {
            type: "integer",
            description: "The account's id.",
            minimum: 0,
            maximum: 2 ** 32 - 1,
          },
          asset: ASSET,
        },
        required: ["account"],
        additionalProperties: false,
      },
      readOnly: true,
      run: async (args) => {
        const account = await accountOf(integer(args, "account") ?? 0)
        const asset = assetArg(text(args, "asset"), account)
        const [balance, token] = await Promise.all([
          wallet.balance(account.id, asset),
          tokenOf(asset),
        ])
        return json({
          account: account.id,
          label: account.label,
          asset: chainText(balance.asset),
          amount: amountText(balance.amount, token),
          base_units: balance.amount,
          as_of: dateOf(balance.as_of_ns),
        })
      },
    },
    {
      name: "wallet_activity",
      title: "What happened in the wallet",
      description:
        "The wallet's audit log, newest first: who proposed, approved, ran or rejected each action, who asked to join, and accounts added. A transfer that ran is no longer open, and shows here as run, but the log does not say whether it succeeded: a ledger may have refused it. Check the account's balance before saying a transfer went through.",
      inputSchema: {
        type: "object",
        properties: {
          limit: {
            type: "integer",
            description: "At most this many entries. Defaults to 20.",
            minimum: 1,
            maximum: 100,
          },
          before_seq: {
            type: "integer",
            description: "Only entries before this sequence number, for the next page.",
            minimum: 0,
          },
        },
        additionalProperties: false,
      },
      readOnly: true,
      run: async (args) => {
        const before = integer(args, "before_seq")
        const entries = await wallet.audit_log({
          before_seq: before === undefined ? null : BigInt(before),
          limit: integer(args, "limit") ?? 20,
        })
        return json(
          entries.map((entry) => ({
            seq: entry.seq,
            at: dateOf(entry.at_ns),
            by: entry.by === null ? "the wallet" : entry.by === client.caller() ? "you" : entry.by,
            event: eventText(entry.event),
          })),
        )
      },
    },
    {
      name: "wallet_pending",
      title: "Open actions",
      description:
        "Every open action of the wallet, yours and the owners': what it does, who proposed it, whether it waits for approvals, is ready for a member to run or is one the wallet sends itself, and, for a transfer that answers an owner's request, what the wallet's guard said of it when it was proposed.",
      inputSchema: { type: "object", properties: {}, additionalProperties: false },
      readOnly: true,
      run: async () => {
        const [open, accounts, shown] = await Promise.all([
          wallet.pending(),
          wallet.accounts(),
          wallet.approvals(),
        ])
        return json(
          await Promise.all(
            open.map((pending) =>
              pendingView(
                pending,
                accounts,
                shown.find((approval) => approval.id === pending.id),
              ),
            ),
          ),
        )
      },
    },
    {
      name: "wallet_requests",
      title: "The owners' requests",
      description:
        "What the owners ask you to do, in their own words, oldest first: each open request's id, text and the actions already proposed for it. An owner writes a request on the wallet's own page. Answer it with one wallet_propose_transfer and its request id: the wallet's guard reads your transfer against the owner's words as you propose it, and the owner sees what it said before approving.",
      inputSchema: { type: "object", properties: {}, additionalProperties: false },
      readOnly: true,
      run: async () =>
        json(
          (await wallet.requests()).map((request) => ({
            request: request.id,
            text: request.text,
            asked_at: dateOf(request.asked_at_ns),
            ...(request.terms !== null && { terms: termsView(request.terms) }),
            answers: request.answers,
          })),
        ),
    },
    {
      name: "wallet_propose_transfer",
      title: "Propose a transfer",
      description:
        "Proposes sending an amount from one of the wallet's accounts. It sends nothing: the transfer waits until an owner or an approver approves it on the wallet's own page, and expires after seven days. Once it has its approvals the wallet sends it; the result says so, or says that a member must also run it. You can have at most 8 actions open at once. It must name the owner's request it answers, from wallet_requests: the wallet's guard reads it against the owner's own words as you propose it. When the user asks for a transfer in chat and no open request asks for it, propose nothing, and ask them to write it as a request on the wallet's page first. The result carries what the guard said, which the owner reads on the wallet's page before approving. A request takes one transfer at a time, so propose what the owner's words ask and nothing else; when the guard says it differs, tell the user what it said instead of proposing again.",
      inputSchema: {
        type: "object",
        properties: {
          request: {
            type: "integer",
            description:
              "The id of the owner's request this transfer answers, from wallet_requests. Required: without one nothing is proposed. A request takes one transfer at a time.",
            minimum: 0,
          },
          from: {
            type: ["integer", "string"],
            description:
              "The account to send from, from wallet_accounts: its id, or its label as the person wrote it (“Main”). A label must name one account that can send the asset; when several do, ask the person which one.",
          },
          asset: ASSET,
          to: {
            type: "string",
            description:
              "For ICP and ICRC-1 tokens, an ICRC-1 account in its text form (a principal is one); for Bitcoin, an address of the account's network; for an EVM chain, an address: 0x and 40 hex digits. Or the label of one of the wallet's own accounts, which sends to its address, or a contact's name from wallet_contacts, which sends to its address for the kind of account sent from. A name must belong to exactly one account or contact; when several share it, ask the person. An address is always taken as an address.",
          },
          amount: {
            type: "string",
            description:
              "The amount in the token's own units as decimal text, such as “1.5” or “1.5 ICP” for 1.5 ICP; a symbol, if given, must be the token's. More decimal places than the token has are refused, never rounded. The ledger's or the chain's fee comes on top.",
          },
          memo: {
            type: "string",
            description: `A note of at most ${MAX_MEMO_BYTES} bytes that the ledger records: text, stored as UTF-8, or 0x and hex digits for other bytes. Not for Bitcoin or an EVM chain.`,
          },
        },
        // `request` is asked for below, not here, so that a call without
        // one is answered with what to do next and not only "is required".
        required: ["from", "to", "amount"],
        additionalProperties: false,
      },
      readOnly: false,
      run: async (args) => {
        // No request, no proposal: the wallet's guard checks a transfer
        // against the owner's own words, which only a request on the
        // wallet's page holds. One asked for in chat would reach the owner
        // as "not checked", so the agent sends them to the page instead.
        const request = integer(args, "request")
        if (request === undefined) {
          throw new InvalidArguments(
            `request: name the owner's request this transfer answers, from wallet_requests. Nothing was proposed. If the user asked for this transfer in chat, ask them to write it as a request at ${approvals} first, in their own words: the wallet's guard checks your transfer against those words.`,
          )
        }
        const names: string[] = []
        const from = args.from
        let account: Account
        if (typeof from === "string" && !/^\d+$/.test(from.trim())) {
          account = accountNamed(await wallet.accounts(), from, kindsSending(text(args, "asset")))
          names.push(`from “${from.trim()}” is account ${account.id}`)
        } else {
          account = await accountOf(
            typeof from === "string" ? Number(from) : (integer(args, "from") ?? 0),
          )
        }
        const asset = assetArg(text(args, "asset"), account)
        const token = await tokenOf(asset)
        if (token === undefined) {
          throw new InvalidArguments(`this server cannot send the ${chainText(asset)}`)
        }
        let to = text(args, "to") ?? ""
        if (!to) throw new InvalidArguments("to is empty")
        if (!isAddress(to)) {
          const [accounts, contacts] = await Promise.all([wallet.accounts(), wallet.contacts()])
          const named = recipientNamed(accounts, contacts, to, account.kind)
          names.push(named.names)
          to = named.address
        }
        // Exact, by @meantjs/format: more digits than the token has are refused, never rounded.
        const amount = BigInt(read("amount", () => parseAmount(text(args, "amount") ?? "", token)))
        if (amount === 0n) throw new InvalidArguments("amount is zero")
        const note = text(args, "memo")
        const memo = note
          ? read("memo", () => parseBytes(note, { encoding: "utf8", maxLen: MAX_MEMO_BYTES }))
          : null
        const action: Action = {
          tag: "Transfer",
          value: { from: account.id, asset, to, amount, fee: null, memo },
        }
        const confirmed = (await wallet.request(BigInt(request))).terms?.confirmed
        if (confirmed) {
          const ledger =
            asset.tag === "Icp" ? ICP_LEDGER : asset.tag === "Icrc" ? asset.value : null
          const grant: Grant | null =
            ledger === null
              ? null
              : {
                  kind: "transfer",
                  to,
                  token: ledger,
                  amount: { units: amount.toString(), unlimited: false },
                  ends: { now: true },
                }
          checkTerms(BigInt(request), confirmed, grant, BigInt(Date.now()) * 1_000_000n)
        }
        const pending = await wallet.propose_for(BigInt(request), action)
        // What the guard said of it, as the owners will read it. The transfer
        // is proposed whether or not this read answers.
        const shown = await wallet.approvals().then(
          (open) => open.find((approval) => approval.id === pending.id),
          () => undefined,
        )
        // The approval is the word to send it where the wallet runs
        // transfers itself (decision 0023); elsewhere a member also runs it.
        const waits =
          pending.wallet_runs === true
            ? `Nothing is sent yet. Tell the user it waits for an owner or an approver to approve action ${pending.id} at ${approvals}, and that the wallet sends it once it is approved.`
            : `Nothing is sent yet. Tell the user it waits for an owner or an approver to approve and run action ${pending.id} at ${approvals}.`
        return json({
          ...(await pendingView(pending, [account], shown)),
          base_units: amount,
          ...(names.length > 0 && { names }),
          next:
            shown === undefined || shown.guard.length === 0
              ? waits
              : shown.flagged
                ? `${waits} The wallet's guard did not clear it: tell the user what it said, in its words. The wallet's page shows them the same, and they may approve it anyway or reject it. Do not propose another unless they ask.`
                : `${waits} The wallet's guard found it to be what the owner asked.`,
        })
      },
    },
  ]
}
