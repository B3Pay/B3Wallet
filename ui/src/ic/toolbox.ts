import { formatUnits } from "@ic-reactor/core"
import { useClient } from "@ic-reactor/react"
import type { Principal } from "@meantjs/schema"
import { actor as ledgerActor, type Actor as Ledger } from "../generated/icrc1.ts"
import type { Approval, Chain } from "../generated/wallet.ts"
import { hexOf, readFunction, encodeCall, decodeResult } from "../logic/abi.ts"
import type { Proposal, Toolbox } from "../logic/assistant.ts"
import { toJson } from "../logic/json.ts"
import {
  accountOf,
  addressOf,
  argsOf,
  assetKey,
  assetOf,
  canisterOf,
  chainOf,
  contactProposal,
  contractCallProposal,
  requestIdOf,
  textOf,
  tokenApprovalProposal,
  tokenTransferProposal,
  ToolInputError,
  transferProposal,
  wholeOf,
  type ActionPayload,
  type Facts,
} from "../logic/tools.ts"
import {
  assetsOf,
  bitcoinToken,
  chainText,
  evmToken,
  kindText,
  ledgerOf,
  tokenOf,
  type Token,
} from "../logic/tokens.ts"
import { useCanisters } from "./any.ts"
import { useWallet } from "./canister.ts"
import { useEvm } from "./evm.ts"

/**
 * The assistant's tools, as calls of the wallet by the signed-in member
 * (decision 0020). Every read is a certified call, and every proposal is
 * the wallet's own `propose` or `propose_for`: what the wallet refuses a
 * member of this page, it refuses the assistant. There is no call here of
 * `approve`, `approve_shown`, `reject` or `execute`.
 */
export function useToolbox(id: Principal, local: boolean): Toolbox {
  const client = useClient()
  const { wallet } = useWallet(id)
  const evm = useEvm(id)
  const canisters = useCanisters(id, local)

  const facts = async () => {
    const [accounts, assets, status, contacts] = await Promise.all([
      wallet.accounts(),
      wallet.assets(),
      wallet.status(),
      wallet.contacts(),
    ])
    return { accounts, assets, bitcoin: status.bitcoin_network, contacts } satisfies Facts
  }

  /** The token of an asset: its ledger's own word for ICP and ICRC-1 tokens. */
  const tokenFor = async (asset: Chain): Promise<Token> => {
    if (asset.tag === "Bitcoin") return bitcoinToken(asset.value)
    if (asset.tag === "Evm") return evmToken(asset.value)
    const ledger = ledgerOf(asset)
    if (ledger === undefined) throw new ToolInputError(`${chainText(asset)} has no ledger`)
    const metadata = await client
      .canister<Ledger>(ledgerActor, { id: ledger, certified: true })
      .icrc1_metadata()
    const token = tokenOf(metadata)
    if (token === undefined) {
      throw new ToolInputError(`the ledger ${ledger} does not say its symbol and decimals`)
    }
    return token
  }

  const evmTokenFacts = async (chain: bigint, contract: string) => ({
    contract,
    ...(await evm.token(chain, contract)),
  })

  const waiting = (approvals: readonly Approval[]) =>
    approvals.map((approval) => ({
      action_id: String(approval.id),
      the_wallet_says: approval.words,
      details: approval.details,
      guard: approval.guard,
      guard_left_something_to_weigh: approval.flagged,
      state: approval.state,
      proposed: approval.proposed,
      answers_request: approval.request,
    }))

  const read: Toolbox["read"] = async (name, input) => {
    switch (name) {
      case "wallet_overview": {
        const [known, me, requests] = await Promise.all([
          facts(),
          wallet.whoami(),
          wallet.requests(),
        ])
        const contacts = known.contacts
        return {
          wallet: String(id),
          you: me ? { role: me.role.tag, label: me.label } : "not a member",
          accounts: known.accounts.map((account) => ({
            id: account.id,
            label: account.label,
            kind: kindText(account.kind),
            address: account.address,
            holds: assetsOf(account, known.assets).map(assetKey),
          })),
          evm_chains: known.assets.flatMap((asset) =>
            asset.tag === "Evm" ? [{ chain_id: Number(asset.value), name: chainText(asset) }] : [],
          ),
          contacts: contacts.map((contact) => ({
            name: contact.name,
            addresses: contact.addresses.map((entry) => ({
              kind: kindText(entry.kind),
              address: entry.address,
            })),
          })),
          owners_open_requests: requests
            .filter((request) => request.open)
            .map((request) => ({
              id: String(request.id),
              text: request.text,
              answered_by_actions: request.answers.map(String),
            })),
        }
      }
      case "wallet_balance": {
        const known = await facts()
        const account = accountOf(input, "account", known)
        const asset = assetOf(textOf(input, "asset", true), account, known)
        const [balance, token] = await Promise.all([
          wallet.balance(account.id, asset),
          tokenFor(asset),
        ])
        return {
          account: account.label,
          asset: assetKey(asset),
          amount: formatUnits(balance.amount, token.decimals),
          symbol: token.symbol,
          base_units: String(balance.amount),
          ledger_fee: token.fee === null ? null : formatUnits(token.fee, token.decimals),
        }
      }
      case "wallet_waiting":
        return waiting(await wallet.approvals())
      case "wallet_history": {
        const limit = Math.min(wholeOf(input, "limit", true) ?? 10, 50)
        const account = wholeOf(input, "account", true) ?? null
        return toJson(await wallet.history({ limit, account, before_seq: null }))
      }
      case "evm_token": {
        const known = await facts()
        const chain = chainOf(input, known)
        const contract = addressOf(input, "token")
        const token = await evmTokenFacts(chain, contract)
        const holder = textOf(input, "holder", true)
        if (holder === undefined) return token
        const [held = "0"] = await evm.read({
          chain,
          contract,
          call: "balanceOf(address) returns (uint256)",
          args: [addressOf(input, "holder")],
        })
        return {
          ...token,
          holder,
          balance: formatUnits(BigInt(held), token.decimals),
          balance_in_smallest_units: held,
        }
      }
      case "evm_read": {
        const known = await facts()
        const chain = chainOf(input, known)
        const contract = addressOf(input, "contract")
        const { signature, outputs } = readFunction(textOf(input, "function"))
        const data = await evm.readData(chain, contract, encodeCall(signature, argsOf(input)))
        return outputs.length === 0
          ? { data: hexOf(data), note: "Name what the function returns to have this decoded." }
          : { returns: decodeResult(outputs, data) }
      }
      case "canister_interface": {
        const target = await canisters.load(canisterOf(input))
        return {
          canister: String(target.id),
          interface_from: target.source,
          methods: target.methods.slice(0, 200).map((method) => ({
            name: method.name,
            only_reads: method.reads,
            arguments: method.args,
            results: method.results,
          })),
          left_out: target.omitted,
        }
      }
      case "canister_read": {
        const target = await canisters.load(canisterOf(input))
        const all = input as Record<string, unknown>
        return canisters.call(target, textOf(input, "method"), all.args ?? [])
      }
      default:
        throw new ToolInputError(`there is no tool named ${name}`)
    }
  }

  const prepare: Toolbox["prepare"] = async (name, input) => {
    const known = await facts()
    switch (name) {
      case "propose_transfer": {
        const from = accountOf(input, "from_account", known)
        const asset = assetOf(textOf(input, "asset", true), from, known)
        const requestId = requestIdOf(input)
        const [token, request] = await Promise.all([
          tokenFor(asset),
          requestId === undefined ? undefined : wallet.request(requestId),
        ])
        return transferProposal(
          input,
          known,
          token,
          asset,
          request ? { id: request.id, text: request.text } : undefined,
        )
      }
      case "propose_token_transfer":
        return tokenTransferProposal(
          input,
          known,
          await evmTokenFacts(chainOf(input, known), addressOf(input, "token")),
        )
      case "propose_token_approval":
        return tokenApprovalProposal(
          input,
          known,
          await evmTokenFacts(chainOf(input, known), addressOf(input, "token")),
        )
      case "propose_contract_call":
        return contractCallProposal(input, known)
      case "propose_contact":
        return contactProposal(input, known)
      default:
        throw new ToolInputError(`there is no tool named ${name}`)
    }
  }

  const propose: Toolbox["propose"] = async (proposal: Proposal) => {
    const { action, request } = proposal.payload as ActionPayload
    const pending =
      request === undefined
        ? await wallet.propose(action)
        : await wallet.propose_for(request, action)
    // The page's own lists of what is open read the wallet again.
    void client.queryClient.invalidateQueries({ queryKey: client.queryKey(wallet) })
    const said = await wallet.approvals().then(
      (approvals) => approvals.find((approval) => approval.id === pending.id),
      () => undefined,
    )
    return {
      proposed: true,
      action_id: String(pending.id),
      state: pending.state.tag,
      ...(said ? waiting([said])[0] : {}),
      next: "An owner approves it with a passkey on the wallet's own page. Nothing is sent before that.",
    }
  }

  return { read, prepare, propose }
}
