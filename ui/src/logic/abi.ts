import { keccak_256 } from "@noble/hashes/sha3.js"

/**
 * The EVM's contract ABI, as far as a wallet's forms need it: a function's
 * selector from its signature, its arguments encoded from text, and an
 * answer decoded to text. It knows the elementary types (address, bool,
 * uintN, intN, bytesN, bytes, string) and one-dimensional arrays of them
 * (`T[]`). A tuple or a nested array is refused, and such a call is made
 * from its data in hex instead.
 */

export class AbiError extends Error {
  override name = "AbiError"
}

const WORD = 32

/** `0x` and lower-case hex digits of `bytes`. */
export function hexOf(bytes: Uint8Array): string {
  let text = "0x"
  for (const byte of bytes) text += byte.toString(16).padStart(2, "0")
  return text
}

/** The bytes `text` writes in hex, with or without `0x`. */
export function bytesOf(text: string): Uint8Array {
  const digits = text.trim().replace(/^0x/i, "")
  if (digits.length % 2 !== 0 || !/^[0-9a-fA-F]*$/.test(digits)) {
    throw new AbiError("hex is pairs of the digits 0-9 and a-f")
  }
  const bytes = new Uint8Array(digits.length / 2)
  for (let at = 0; at < bytes.length; at += 1) {
    bytes[at] = Number.parseInt(digits.slice(at * 2, at * 2 + 2), 16)
  }
  return bytes
}

/** An address in its EIP-55 form, which mixes case as a checksum. */
export function checksummed(address: string): string {
  const digits = address.trim().replace(/^0x/i, "").toLowerCase()
  if (!/^[0-9a-f]{40}$/.test(digits)) throw new AbiError("an address is 0x and 40 hex digits")
  const hash = keccak_256(new TextEncoder().encode(digits))
  let text = "0x"
  for (let at = 0; at < 40; at += 1) {
    const nibble = ((hash[at >> 1] ?? 0) >> (at % 2 === 0 ? 4 : 0)) & 15
    const digit = digits.charAt(at)
    text += nibble >= 8 ? digit.toUpperCase() : digit
  }
  return text
}

/** Whether `text` is an address: all one case, or with a correct checksum. */
export function isAddress(text: string): boolean {
  const trimmed = text.trim()
  if (!/^0x[0-9a-fA-F]{40}$/.test(trimmed)) return false
  const digits = trimmed.slice(2)
  if (digits === digits.toLowerCase() || digits === digits.toUpperCase()) return true
  return checksummed(trimmed) === trimmed
}

/** A function's name and the types of its arguments, as its signature writes them. */
export type Signature = { name: string; inputs: string[] }

/**
 * Reads `transfer(address,uint256)`, or the same as Solidity declares it:
 * `function transfer(address to, uint256 amount) external returns (bool)`.
 * Argument names, `function` and what follows the arguments are dropped;
 * `uint` and `int` are their 256-bit types.
 */
export function readSignature(text: string): Signature {
  const match = /^\s*(?:function\s+)?([A-Za-z_$][A-Za-z0-9_$]*)\s*\(([^()]*)\)/.exec(text)
  if (!match) {
    throw new AbiError("write a function as name(type,type), such as transfer(address,uint256)")
  }
  const [, name = "", list = ""] = match
  const inputs = list
    .split(",")
    .map((part) => part.trim())
    .filter((part) => part !== "")
    .map((part) => canonical(part.split(/\s+/)[0] ?? ""))
  return { name, inputs }
}

function canonical(type: string): string {
  const array = type.endsWith("[]")
  const base = array ? type.slice(0, -2) : type
  const full = base === "uint" ? "uint256" : base === "int" ? "int256" : base
  elementary(full)
  return array ? `${full}[]` : full
}

type Elementary =
  | { kind: "address" | "bool" | "bytes" | "string" }
  | { kind: "uint" | "int"; bits: number }
  | { kind: "fixedBytes"; size: number }

function elementary(type: string): Elementary {
  if (type === "address" || type === "bool" || type === "bytes" || type === "string") {
    return { kind: type }
  }
  const number = /^(u?int)([0-9]+)$/.exec(type)
  if (number) {
    const bits = Number(number[2])
    if (bits >= 8 && bits <= 256 && bits % 8 === 0) {
      return { kind: number[1] === "uint" ? "uint" : "int", bits }
    }
  }
  const fixed = /^bytes([0-9]+)$/.exec(type)
  if (fixed) {
    const size = Number(fixed[1])
    if (size >= 1 && size <= 32) return { kind: "fixedBytes", size }
  }
  throw new AbiError(
    `the type ${type || "(empty)"} is not one this form encodes; give the call's data in hex`,
  )
}

/** The 4 bytes that name a function: the start of the Keccak-256 of its signature. */
export function selectorOf(signature: Signature): Uint8Array {
  const text = `${signature.name}(${signature.inputs.join(",")})`
  return keccak_256(new TextEncoder().encode(text)).slice(0, 4)
}

function word(value: bigint): Uint8Array {
  const bytes = new Uint8Array(WORD)
  let rest = BigInt.asUintN(256, value)
  for (let at = WORD - 1; at >= 0; at -= 1) {
    bytes[at] = Number(rest & 0xffn)
    rest >>= 8n
  }
  return bytes
}

function padded(bytes: Uint8Array): Uint8Array {
  const out = new Uint8Array(Math.ceil(bytes.length / WORD) * WORD)
  out.set(bytes)
  return out
}

function concat(parts: Uint8Array[]): Uint8Array {
  const out = new Uint8Array(parts.reduce((total, part) => total + part.length, 0))
  let at = 0
  for (const part of parts) {
    out.set(part, at)
    at += part.length
  }
  return out
}

function integer(text: string, type: string): bigint {
  const trimmed = text.trim().replace(/_/g, "")
  if (!/^-?(0x[0-9a-fA-F]+|[0-9]+)$/.test(trimmed)) {
    throw new AbiError(`${type} takes a whole number, and “${text}” is not one`)
  }
  return trimmed.startsWith("-") ? -BigInt(trimmed.slice(1)) : BigInt(trimmed)
}

/** One elementary value as its word, or for `bytes` and `string` its tail. */
function encodeOne(type: string, text: string): { head?: Uint8Array; tail?: Uint8Array } {
  const kind = elementary(type)
  switch (kind.kind) {
    case "address": {
      if (!isAddress(text)) throw new AbiError(`“${text}” is not an address`)
      return { head: word(BigInt(text.trim())) }
    }
    case "bool": {
      const value = text.trim().toLowerCase()
      if (value !== "true" && value !== "false") throw new AbiError("a bool is true or false")
      return { head: word(value === "true" ? 1n : 0n) }
    }
    case "uint": {
      const value = integer(text, type)
      if (value < 0n || value >= 1n << BigInt(kind.bits)) {
        throw new AbiError(`${text.trim()} does not fit ${type}`)
      }
      return { head: word(value) }
    }
    case "int": {
      const value = integer(text, type)
      const limit = 1n << BigInt(kind.bits - 1)
      if (value < -limit || value >= limit)
        throw new AbiError(`${text.trim()} does not fit ${type}`)
      return { head: word(value) }
    }
    case "fixedBytes": {
      const bytes = bytesOf(text)
      if (bytes.length !== kind.size) throw new AbiError(`${type} takes ${kind.size} bytes in hex`)
      return { head: padded(bytes) }
    }
    case "bytes": {
      const bytes = bytesOf(text)
      return { tail: concat([word(BigInt(bytes.length)), padded(bytes)]) }
    }
    case "string": {
      const bytes = new TextEncoder().encode(text)
      return { tail: concat([word(BigInt(bytes.length)), padded(bytes)]) }
    }
  }
}

/** The items of an array argument: a JSON array, or values between commas. */
function items(text: string): string[] {
  const trimmed = text.trim()
  if (trimmed.startsWith("[")) {
    let parsed: unknown
    try {
      parsed = JSON.parse(trimmed)
    } catch {
      throw new AbiError("an array is written as [a, b] or as a, b")
    }
    if (!Array.isArray(parsed)) throw new AbiError("an array is written as [a, b] or as a, b")
    return parsed.map((item) => String(item))
  }
  return trimmed === "" ? [] : trimmed.split(",").map((item) => item.trim())
}

function encodeArgument(type: string, text: string): { head?: Uint8Array; tail?: Uint8Array } {
  if (!type.endsWith("[]")) return encodeOne(type, text)
  const element = type.slice(0, -2)
  const values = items(text)
  const encoded = values.map((value) => encodeOne(element, value))
  if (encoded.every((item) => item.head !== undefined)) {
    return {
      tail: concat([word(BigInt(values.length)), ...encoded.map((item) => item.head!)]),
    }
  }
  // An array of `bytes` or `string`: offsets first, then each item's tail.
  let offset = values.length * WORD
  const heads: Uint8Array[] = []
  for (const item of encoded) {
    heads.push(word(BigInt(offset)))
    offset += item.tail!.length
  }
  return {
    tail: concat([word(BigInt(values.length)), ...heads, ...encoded.map((item) => item.tail!)]),
  }
}

/** The data of a call of `signature` with `args`, one text for each argument. */
export function encodeCall(signature: Signature, args: readonly string[]): Uint8Array {
  if (args.length !== signature.inputs.length) {
    throw new AbiError(
      `${signature.name} takes ${signature.inputs.length} arguments, and ${args.length} were given`,
    )
  }
  const encoded = signature.inputs.map((type, at) => encodeArgument(type, args[at] ?? ""))
  let offset = encoded.length * WORD
  const heads: Uint8Array[] = []
  const tails: Uint8Array[] = []
  for (const item of encoded) {
    if (item.head !== undefined) {
      heads.push(item.head)
    } else {
      heads.push(word(BigInt(offset)))
      offset += item.tail!.length
      tails.push(item.tail!)
    }
  }
  return concat([selectorOf(signature), ...heads, ...tails])
}

/** The types after `returns`, as `(uint256, string)` or `uint256,string` writes them. */
export function readOutputs(text: string): string[] {
  return text
    .trim()
    .replace(/^\(|\)$/g, "")
    .split(",")
    .map((part) => part.trim())
    .filter((part) => part !== "")
    .map((part) => canonical(part.split(/\s+/)[0] ?? ""))
}

/**
 * A function with what it answers: `balanceOf(address) returns (uint256)`.
 * One written without `returns` answers nothing this reads.
 */
export function readFunction(text: string): { signature: Signature; outputs: string[] } {
  const signature = readSignature(text)
  const returns = /\breturns\s*\(([^()]*)\)/.exec(text)
  return { signature, outputs: returns ? readOutputs(returns[1] ?? "") : [] }
}

function wordAt(data: Uint8Array, at: number): bigint {
  if (at < 0 || at + WORD > data.length) throw new AbiError("the answer is shorter than its types")
  let value = 0n
  for (let index = at; index < at + WORD; index += 1) value = (value << 8n) | BigInt(data[index]!)
  return value
}

function sizeAt(data: Uint8Array, at: number): number {
  const value = wordAt(data, at)
  if (value > BigInt(data.length)) throw new AbiError("the answer is shorter than its types")
  return Number(value)
}

function decodeOne(type: string, data: Uint8Array, at: number, base: number): string {
  const kind = elementary(type)
  switch (kind.kind) {
    case "address":
      return checksummed(hexOf(data.slice(at + 12, at + WORD)))
    case "bool":
      return wordAt(data, at) === 0n ? "false" : "true"
    case "uint":
      return wordAt(data, at).toString()
    case "int":
      return BigInt.asIntN(256, wordAt(data, at)).toString()
    case "fixedBytes":
      wordAt(data, at)
      return hexOf(data.slice(at, at + kind.size))
    case "bytes":
    case "string": {
      const start = base + sizeAt(data, at)
      const length = sizeAt(data, start)
      if (start + WORD + length > data.length) {
        throw new AbiError("the answer is shorter than its types")
      }
      const bytes = data.slice(start + WORD, start + WORD + length)
      return kind.kind === "bytes" ? hexOf(bytes) : new TextDecoder().decode(bytes)
    }
  }
}

/** A contract's answer as text, one for each of `types`; an array as a JSON list. */
export function decodeResult(types: readonly string[], data: Uint8Array): string[] {
  return types.map((type, index) => {
    const at = index * WORD
    if (!type.endsWith("[]")) return decodeOne(type, data, at, 0)
    const element = type.slice(0, -2)
    const start = sizeAt(data, at)
    const length = sizeAt(data, start)
    const base = start + WORD
    const values: string[] = []
    for (let item = 0; item < length; item += 1) {
      values.push(decodeOne(element, data, base + item * WORD, base))
    }
    return JSON.stringify(values)
  })
}

/** A token's `transfer` or `approve`, read from a call's data as the wallet reads it. */
export type TokenCall =
  | { kind: "transfer"; to: string; amount: bigint }
  | { kind: "approve"; spender: string; amount: bigint }

const TRANSFER = "0xa9059cbb"
const APPROVE = "0x095ea7b3"
/** The amount an `approve` gives to mean any amount: every bit of a word. */
export const ANY_AMOUNT = (1n << 256n) - 1n

/** Exactly a selector, an address and an amount, as the wallet's own reading takes it. */
export function tokenCall(data: Uint8Array): TokenCall | undefined {
  if (data.length !== 4 + 2 * WORD) return undefined
  const selector = hexOf(data.slice(0, 4))
  if (selector !== TRANSFER && selector !== APPROVE) return undefined
  if (data.slice(4, 16).some((byte) => byte !== 0)) return undefined
  const address = checksummed(hexOf(data.slice(16, 36)))
  const amount = wordAt(data, 36)
  return selector === TRANSFER
    ? { kind: "transfer", to: address, amount }
    : { kind: "approve", spender: address, amount }
}
