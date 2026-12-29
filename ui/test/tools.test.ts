import assert from "node:assert/strict"
import { test } from "node:test"
import type { Account, Action } from "../src/generated/wallet.ts"
import { hexOf, tokenCall } from "../src/logic/abi.ts"
import {
  accountOf,
  addressKind,
  argsOf,
  assetKey,
  assetOf,
  canisterOf,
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
} from "../src/logic/tools.ts"

const LEDGER = "mxzaz-hqaaa-aaaar-qaada-cai" as never
const account = (id: number, label: string, kind: Account["kind"], address: string): Account => ({
  id,
  kind,
  label,
  address,
  index: 0,
  icp_account_id: null,
  holder: { tag: "Wallet" } as never,
})
const main = account(0, "Main", { tag: "InternetComputer" }, "rrkah-fqaaa-aaaaa-aaaaq-cai")
const coins = account(1, "Coins", { tag: "Bitcoin", value: { tag: "Mainnet" } }, "bc1qxyz")
const eth = account(2, "Ether", { tag: "Evm" }, "0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed")
const facts: Facts = {
  accounts: [main, coins, eth],
  assets: [
    { tag: "Icp" },
    { tag: "Icrc", value: LEDGER },
    { tag: "Evm", value: 1n },
    { tag: "Evm", value: 8453n },
  ],
  bitcoin: { tag: "Mainnet" },
}
const USDC = { contract: "0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48", symbol: "USDC", decimals: 6 }
const FRIEND = "0xfB6916095ca1df60bB79Ce92cE3Ea74c37c5d359"
const actionOf = (payload: unknown): Action => (payload as ActionPayload).action

test("a tool's input is read field by field, and what is wrong is said", () => {
  assert.equal(textOf({ to: " a " }, "to"), "a")
  assert.equal(textOf({}, "to", true), undefined)
  assert.throws(() => textOf({ to: 5 }, "to"), ToolInputError)
  assert.throws(() => textOf("to", "to"), ToolInputError)
  // A field of the prototype is not a field of the input.
  assert.throws(() => textOf({}, "toString"), ToolInputError)
  assert.equal(wholeOf({ account: "3" }, "account"), 3)
  assert.equal(wholeOf({}, "account", true), undefined)
  for (const bad of [1.5, -1, "x", 2 ** 32, null]) {
    assert.throws(() => wholeOf({ account: bad }, "account"), ToolInputError, String(bad))
  }
  assert.deepEqual(argsOf({ args: ["1", 2, ["0x00"]] }), ["1", "2", '["0x00"]'])
  assert.deepEqual(argsOf({}), [])
  assert.throws(() => argsOf({ args: "1" }), ToolInputError)
  assert.equal(requestIdOf({ request_id: "12" }), 12n)
  assert.equal(requestIdOf({ request_id: 3 }), 3n)
  assert.equal(requestIdOf({}), undefined)
  assert.throws(() => requestIdOf({ request_id: "twelve" }), ToolInputError)
  assert.equal(
    canisterOf({ canister_id: "RYJL3-tyaaa-aaaaa-aaaba-cai" }),
    "ryjl3-tyaaa-aaaaa-aaaba-cai",
  )
  assert.throws(() => canisterOf({ canister_id: "example.com" }), ToolInputError)
})

test("an account and an asset are ones the wallet has, or the tool says which it has", () => {
  assert.equal(accountOf({ account: 1 }, "account", facts), coins)
  assert.throws(
    () => accountOf({ account: 9 }, "account", facts),
    /0 \(Main\), 1 \(Coins\), 2 \(Ether\)/,
  )
  assert.deepEqual(facts.assets.map(assetKey), ["ICP", `ICRC:${LEDGER}`, "EVM:1", "EVM:8453"])
  assert.deepEqual(assetOf(undefined, main, facts), { tag: "Icp" })
  assert.deepEqual(assetOf(`icrc:${LEDGER}`, main, facts), { tag: "Icrc", value: LEDGER })
  assert.deepEqual(assetOf("btc", coins, facts), { tag: "Bitcoin", value: { tag: "Mainnet" } })
  assert.deepEqual(assetOf(undefined, eth, facts), { tag: "Evm", value: 1n })
  assert.deepEqual(assetOf("EVM:8453", eth, facts), { tag: "Evm", value: 8453n })
  assert.throws(() => assetOf("EVM:10", eth, facts), /it holds EVM:1, EVM:8453/)
  assert.throws(() => assetOf("ICP", eth, facts), ToolInputError)
  assert.throws(
    () => assetOf(undefined, eth, { ...facts, assets: [{ tag: "Icp" }] }),
    /tracks no asset/,
  )
})

test("a transfer is the amount the person wrote, exactly, in base units", () => {
  const icp = { symbol: "ICP", decimals: 8, fee: 10_000n }
  const proposal = transferProposal(
    { from_account: 0, to: "aaaaa-aa", amount: "1.5" },
    facts,
    icp,
    { tag: "Icp" },
    { id: 4n, text: "pay the rent" },
  )
  assert.deepEqual(proposal.payload, {
    action: {
      tag: "Transfer",
      value: {
        from: 0,
        asset: { tag: "Icp" },
        to: "aaaaa-aa",
        amount: 150_000_000n,
        fee: null,
        memo: null,
      },
    },
    request: 4n,
  })
  assert.equal(proposal.words, "Send 1.5 ICP from “Main” to aaaaa-aa.")
  assert.match(proposal.details.join("\n"), /request 4: “pay the rent”/)
  for (const amount of ["0", "-1", "1.123456789", "one", "1e3", ""]) {
    assert.throws(
      () =>
        transferProposal({ from_account: 0, to: "aaaaa-aa", amount }, facts, icp, { tag: "Icp" }),
      ToolInputError,
      amount,
    )
  }
})

test("a token's transfer and approve are the calls the wallet's own page reads back", () => {
  const sent = tokenTransferProposal(
    { from_account: 2, chain_id: 1, token: USDC.contract, to: FRIEND, amount: "25.5" },
    facts,
    USDC,
  )
  const transfer = actionOf(sent.payload)
  assert.equal(transfer.tag, "EvmCall")
  if (transfer.tag !== "EvmCall") return
  assert.deepEqual(
    { ...transfer.value, data: undefined },
    { from: 2, chain: 1n, to: USDC.contract, value: 0n, fee: null, data: undefined },
  )
  assert.deepEqual(tokenCall(transfer.value.data), {
    kind: "transfer",
    to: FRIEND,
    amount: 25_500_000n,
  })
  assert.equal(
    sent.words,
    `Send 25.5 USDC (the token at ${USDC.contract}) from “Ether” to ${FRIEND} on Ethereum.`,
  )
  assert.match(sent.details.join("\n"), /6 decimals/)

  const allowed = tokenApprovalProposal(
    { from_account: 2, chain_id: 8453, token: USDC.contract, spender: FRIEND, amount: "100" },
    facts,
    USDC,
  )
  const approve = actionOf(allowed.payload)
  assert.ok(approve.tag === "EvmCall" && approve.value.chain === 8453n)
  assert.deepEqual(approve.tag === "EvmCall" && tokenCall(approve.value.data), {
    kind: "approve",
    spender: FRIEND,
    amount: 100_000_000n,
  })
  assert.match(allowed.words, /^Let 0xfB69.* spend up to 100 USDC .* on Base\.$/)

  const revoked = tokenApprovalProposal(
    { from_account: 2, chain_id: 1, token: USDC.contract, spender: FRIEND, amount: "0" },
    facts,
    USDC,
  )
  assert.match(revoked.words, /^Take back what/)
  assert.throws(
    () =>
      tokenTransferProposal(
        { from_account: 2, chain_id: 1, token: USDC.contract, to: FRIEND, amount: "0" },
        facts,
        USDC,
      ),
    ToolInputError,
  )
  // From an account that is not an EVM account, on a chain the wallet does not track, to no address.
  for (const input of [
    { from_account: 0, chain_id: 1, token: USDC.contract, to: FRIEND, amount: "1" },
    { from_account: 2, chain_id: 10, token: USDC.contract, to: FRIEND, amount: "1" },
    { from_account: 2, chain_id: 1, token: USDC.contract, to: "friend", amount: "1" },
    { from_account: 2, chain_id: 1, token: USDC.contract, to: FRIEND, amount: "1.0000001" },
  ]) {
    assert.throws(
      () => tokenTransferProposal(input, facts, USDC),
      ToolInputError,
      JSON.stringify(input),
    )
  }
})

test("any other call shows its function, its arguments and every byte of its data", () => {
  const proposal = contractCallProposal(
    {
      from_account: 2,
      chain_id: 1,
      contract: USDC.contract,
      function: "function deposit(uint256 amount, address receiver) external",
      args: ["1000", FRIEND],
      value: "0.01",
    },
    facts,
  )
  const action = actionOf(proposal.payload)
  assert.ok(action.tag === "EvmCall")
  if (action.tag !== "EvmCall") return
  assert.equal(action.value.value, 10_000_000_000_000_000n)
  assert.equal(hexOf(action.value.data).slice(0, 10), "0x6e553f65")
  assert.match(
    proposal.words,
    /^Call deposit of the contract .* on Ethereum from “Ether”, sending 0\.01 ETH/,
  )
  assert.ok(proposal.details.includes("The function: deposit(uint256,address)."))
  assert.ok(proposal.details.includes(`The call's data: ${hexOf(action.value.data)}`))
  // A value left out, an empty box and zero all send nothing with the call.
  for (const value of [undefined, null, "", "  ", "0", "0.0"]) {
    const plain = contractCallProposal(
      {
        from_account: 2,
        chain_id: 1,
        contract: USDC.contract,
        function: "pause()",
        args: [],
        ...(value === undefined ? {} : { value }),
      },
      facts,
    )
    const call = actionOf(plain.payload)
    assert.ok(call.tag === "EvmCall" && call.value.value === 0n, JSON.stringify(value))
    assert.doesNotMatch(plain.words, /sending/)
  }
  assert.throws(
    () =>
      contractCallProposal(
        {
          from_account: 2,
          chain_id: 1,
          contract: USDC.contract,
          function: "deposit(uint256)",
          args: [],
        },
        facts,
      ),
    /takes 1 arguments/,
  )
})

test("a contact's kind is read from its address", () => {
  assert.deepEqual(addressKind(FRIEND, facts.bitcoin), { tag: "Evm" })
  assert.deepEqual(addressKind("bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4", facts.bitcoin), {
    tag: "Bitcoin",
    value: { tag: "Mainnet" },
  })
  assert.deepEqual(addressKind("ryjl3-tyaaa-aaaaa-aaaba-cai", facts.bitcoin), {
    tag: "InternetComputer",
  })
  assert.throws(
    () => addressKind("0xfb6916095ca1df60bB79Ce92cE3Ea74c37c5d359", facts.bitcoin),
    /checksum/,
  )
  assert.throws(() => addressKind("my friend", facts.bitcoin), ToolInputError)
  const proposal = contactProposal({ name: "Ali", address: FRIEND.toLowerCase() }, facts)
  assert.deepEqual(actionOf(proposal.payload), {
    tag: "SetContact",
    value: { id: null, name: "Ali", addresses: [{ kind: { tag: "Evm" }, address: FRIEND }] },
  })
})

test("a proposal names whom it pays beside the address, and a token without a symbol by its address", () => {
  const withFriend: Facts = {
    ...facts,
    contacts: [{ name: "Ali", addresses: [{ address: FRIEND.toLowerCase() }] }],
  }
  const input = { from_account: 2, chain_id: 1, token: USDC.contract, to: FRIEND, amount: "5" }
  assert.equal(
    tokenTransferProposal(input, withFriend, USDC).words,
    `Send 5 USDC (the token at ${USDC.contract}) from “Ether” to “Ali” (${FRIEND}) on Ethereum.`,
  )
  // One of the wallet's own accounts is named the same way.
  assert.match(
    tokenTransferProposal({ ...input, to: eth.address }, withFriend, USDC).words,
    /to “Ether” \(0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed\) on Ethereum\.$/,
  )
  // Two names for one address name nobody.
  const twice: Facts = {
    ...withFriend,
    contacts: [...(withFriend.contacts ?? []), { name: "Bo", addresses: [{ address: FRIEND }] }],
  }
  assert.match(tokenTransferProposal(input, twice, USDC).words, new RegExp(` to ${FRIEND} on `))
  assert.equal(
    tokenTransferProposal(input, facts, { ...USDC, symbol: "" }).words,
    `Send 5 of the token at ${USDC.contract} from “Ether” to ${FRIEND} on Ethereum.`,
  )
})
