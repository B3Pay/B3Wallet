import assert from "node:assert/strict"
import { test } from "node:test"
import {
  AbiError,
  ANY_AMOUNT,
  bytesOf,
  checksummed,
  decodeResult,
  encodeCall,
  hexOf,
  isAddress,
  readOutputs,
  readSignature,
  selectorOf,
  tokenCall,
} from "../src/logic/abi.ts"

const FRIEND = "0x3535353535353535353535353535353535353535"
// What ethers 6.13.4 encodes for transfer(0x35…35, 5000000): the vector of
// the wallet's own tests (`canisters/wallet/src/evm.rs`).
const TRANSFER =
  "0xa9059cbb000000000000000000000000353535353535353535353535353535353535353500000000000000000000000000000000000000000000000000000000004c4b40"

test("a signature gives the selector the chain knows the function by", () => {
  for (const [text, selector] of [
    ["transfer(address,uint256)", "0xa9059cbb"],
    ["function approve(address spender, uint256 amount) external returns (bool)", "0x095ea7b3"],
    ["decimals()", "0x313ce567"],
    ["balanceOf(address owner)", "0x70a08231"],
    ["mint(address to, uint amount)", "0x40c10f19"],
  ] as const) {
    assert.equal(hexOf(selectorOf(readSignature(text))), selector, text)
  }
  assert.deepEqual(readSignature(" swap ( uint256 amountIn , address[] path ) "), {
    name: "swap",
    inputs: ["uint256", "address[]"],
  })
})

test("a signature the form cannot encode says so", () => {
  for (const text of ["transfer", "f(tuple)", "f((address,uint256))", "f(uint7)", "f(bytes33)"]) {
    assert.throws(() => readSignature(text), AbiError, text)
  }
})

test("a call encodes as the chain reads it", () => {
  const transfer = readSignature("transfer(address,uint256)")
  assert.equal(hexOf(encodeCall(transfer, [FRIEND, "5000000"])), TRANSFER)
  assert.equal(hexOf(encodeCall(transfer, [FRIEND, "0x4c4b40"])), TRANSFER)
  // Solidity's documentation's example: f(uint256,uint32[],bytes10,bytes)
  // with (0x123, [0x456, 0x789], "1234567890", "Hello, world!").
  const f = readSignature("f(uint256,uint32[],bytes10,bytes)")
  assert.equal(
    hexOf(
      encodeCall(f, [
        "0x123",
        "[1110, 1929]",
        hexOf(new TextEncoder().encode("1234567890")),
        hexOf(new TextEncoder().encode("Hello, world!")),
      ]),
    ),
    "0x8be65246" +
      "0000000000000000000000000000000000000000000000000000000000000123" +
      "0000000000000000000000000000000000000000000000000000000000000080" +
      "3132333435363738393000000000000000000000000000000000000000000000" +
      "00000000000000000000000000000000000000000000000000000000000000e0" +
      "0000000000000000000000000000000000000000000000000000000000000002" +
      "0000000000000000000000000000000000000000000000000000000000000456" +
      "0000000000000000000000000000000000000000000000000000000000000789" +
      "000000000000000000000000000000000000000000000000000000000000000d" +
      "48656c6c6f2c20776f726c642100000000000000000000000000000000000000",
  )
  // The documentation's g(uint256[][],string[]) needs nested arrays; an
  // array of strings alone is within reach.
  const names = readSignature("names(string[])")
  assert.equal(
    hexOf(encodeCall(names, ['["one","two"]'])).slice(10),
    "0000000000000000000000000000000000000000000000000000000000000020" +
      "0000000000000000000000000000000000000000000000000000000000000002" +
      "0000000000000000000000000000000000000000000000000000000000000040" +
      "0000000000000000000000000000000000000000000000000000000000000080" +
      "0000000000000000000000000000000000000000000000000000000000000003" +
      "6f6e650000000000000000000000000000000000000000000000000000000000" +
      "0000000000000000000000000000000000000000000000000000000000000003" +
      "74776f0000000000000000000000000000000000000000000000000000000000",
  )
  assert.equal(
    hexOf(encodeCall(readSignature("set(int8,bool)"), ["-1", "true"])).slice(10),
    "f".repeat(64) + "0".repeat(63) + "1",
  )
})

test("an argument that does not fit its type is refused, not cut", () => {
  const cases: Array<[string, string[]]> = [
    ["transfer(address,uint256)", [FRIEND]],
    ["transfer(address,uint256)", ["0x35", "1"]],
    ["transfer(address,uint256)", [FRIEND, "1.5"]],
    ["transfer(address,uint256)", [FRIEND, "-1"]],
    ["f(uint8)", ["256"]],
    ["f(int8)", ["128"]],
    ["f(bool)", ["yes"]],
    ["f(bytes4)", ["0x0102"]],
    ["f(bytes)", ["0x012"]],
    // A checksum that is wrong: one letter's case changed.
    ["f(address)", ["0x5AAeb6053F3E94C9b9A09f33669435E7Ef1BeAed"]],
  ]
  for (const [signature, args] of cases) {
    assert.throws(() => encodeCall(readSignature(signature), args), AbiError, signature)
  }
})

test("addresses carry their checksum", () => {
  // EIP-55's own examples.
  for (const address of [
    "0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed",
    "0xfB6916095ca1df60bB79Ce92cE3Ea74c37c5d359",
  ]) {
    assert.equal(checksummed(address.toLowerCase()), address)
    assert.ok(isAddress(address))
    assert.ok(isAddress(address.toLowerCase()))
  }
  assert.ok(!isAddress("0x5AAeb6053F3E94C9b9A09f33669435E7Ef1BeAed"))
  assert.ok(!isAddress("5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed"))
})

test("an answer decodes by its types", () => {
  assert.deepEqual(readOutputs("(uint8)"), ["uint8"])
  assert.deepEqual(readOutputs("uint256 balance, string"), ["uint256", "string"])
  assert.deepEqual(decodeResult(["uint8"], bytesOf("0".repeat(63) + "6")), ["6"])
  assert.deepEqual(decodeResult(["int256"], bytesOf("f".repeat(64))), ["-1"])
  assert.deepEqual(
    decodeResult(
      ["address", "bool"],
      bytesOf("0".repeat(24) + "35".repeat(20) + "0".repeat(63) + "1"),
    ),
    [FRIEND, "true"],
  )
  // symbol() of a token: one string.
  const symbol =
    "0000000000000000000000000000000000000000000000000000000000000020" +
    "0000000000000000000000000000000000000000000000000000000000000004" +
    "5553444300000000000000000000000000000000000000000000000000000000"
  assert.deepEqual(decodeResult(["string"], bytesOf(symbol)), ["USDC"])
  const list =
    "0000000000000000000000000000000000000000000000000000000000000020" +
    "0000000000000000000000000000000000000000000000000000000000000002" +
    "0000000000000000000000000000000000000000000000000000000000000007" +
    "0000000000000000000000000000000000000000000000000000000000000009"
  assert.deepEqual(decodeResult(["uint256[]"], bytesOf(list)), ['["7","9"]'])
  // An answer cut short, or whose lengths point past its end, is an error.
  assert.throws(() => decodeResult(["uint256"], bytesOf("00")), AbiError)
  assert.throws(() => decodeResult(["string"], bytesOf(symbol.slice(0, 128))), AbiError)
  assert.throws(() => decodeResult(["string"], bytesOf("f".repeat(64))), AbiError)
})

test("a token's transfer and approve are read as the wallet reads them", () => {
  assert.deepEqual(tokenCall(bytesOf(TRANSFER)), {
    kind: "transfer",
    to: FRIEND,
    amount: 5_000_000n,
  })
  const approve = "0x095ea7b3" + TRANSFER.slice(10, 74) + "f".repeat(64)
  assert.deepEqual(tokenCall(bytesOf(approve)), {
    kind: "approve",
    spender: FRIEND,
    amount: ANY_AMOUNT,
  })
  // One byte more, a dirty address word, or another function: not a token call.
  assert.equal(tokenCall(bytesOf(TRANSFER + "00")), undefined)
  assert.equal(tokenCall(bytesOf(TRANSFER.slice(0, 10) + "01" + TRANSFER.slice(12))), undefined)
  assert.equal(tokenCall(bytesOf("0x23b872dd" + TRANSFER.slice(10))), undefined)
})
