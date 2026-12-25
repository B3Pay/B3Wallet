import type { Principal } from "@meantjs/schema"
import { useQuery } from "@tanstack/react-query"
import { decodeResult, encodeCall, isAddress, readFunction } from "../logic/abi.ts"
import { useWallet } from "./canister.ts"

/**
 * Reads of EVM contracts, through the wallet (decision 0020). The browser
 * never talks to an Ethereum node: the wallet asks the EVM RPC canister,
 * which asks three providers and answers only what two of them agree on.
 * A read sends no transaction and moves nothing. The wallet pays for each
 * one and meters them, so a page reads what it shows and no more.
 */

/** What a token's contract says of itself. */
export type TokenInfo = { symbol: string; decimals: number }

/** One read of a contract: the function as Solidity writes it, and its arguments as text. */
export type ContractRead = {
  chain: bigint
  contract: string
  /** `balanceOf(address) returns (uint256)`. */
  call: string
  args: readonly string[]
  /** The EVM account the call is read as from, when the contract minds. */
  from?: number
}

export function useEvm(id: Principal) {
  const { wallet } = useWallet(id)
  /** The contract's answer, one text for each type after `returns`. */
  const read = async (request: ContractRead): Promise<string[]> => {
    const { signature, outputs } = readFunction(request.call)
    const data = await wallet.evm_read({
      chain: request.chain,
      to: request.contract.trim(),
      data: encodeCall(signature, request.args),
      from: request.from ?? null,
    })
    return decodeResult(outputs, data)
  }
  /** The raw answer of a call given as its data. */
  const readData = (chain: bigint, contract: string, data: Uint8Array, from?: number) =>
    wallet.evm_read({ chain, to: contract.trim(), data, from: from ?? null })
  /** A token's symbol and decimals, as its contract answers. */
  const token = async (chain: bigint, contract: string): Promise<TokenInfo> => {
    const [decimals] = await read({
      chain,
      contract,
      call: "decimals() returns (uint8)",
      args: [],
    })
    // Some old tokens answer their symbol as bytes32, which does not decode
    // as a string: such a token is named by its address alone.
    const symbol = await read({
      chain,
      contract,
      call: "symbol() returns (string)",
      args: [],
    }).then(
      ([text]) => text ?? "",
      () => "",
    )
    return { symbol: symbol.slice(0, 32), decimals: Number(decimals) }
  }
  return { read, readData, token }
}

/** A token's symbol and decimals, read once for each contract while the page is open. */
export function useEvmToken(id: Principal, chain: bigint | undefined, contract: string) {
  const { token } = useEvm(id)
  const address = contract.trim()
  const known = chain !== undefined && isAddress(address)
  return useQuery({
    queryKey: ["evm-token", id, String(chain), address.toLowerCase()],
    queryFn: () => token(chain as bigint, address),
    enabled: known,
    staleTime: Infinity,
    retry: false,
  })
}
