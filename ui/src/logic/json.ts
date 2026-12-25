import {
  isBoxedOpt,
  resolveSchema,
  serviceMethods,
  type AnyFieldSchema,
  type ResolvedNode,
  type ServiceMethod,
} from "@meantjs/schema"

/**
 * Candid values as JSON, for a form a person types into and for the tools
 * an assistant calls: the values of `@meantjs/schema`, with what JSON
 * cannot hold written as text.
 *
 * - `nat`, `int` and the 64-bit numbers are strings of digits (a JSON number
 *   is taken too when it is a whole number).
 * - A `blob` is `0x` and hex digits.
 * - A principal is its text.
 * - A variant is `{ "tag": "Name" }`, with `"value"` when the arm carries one.
 * - `opt T` is the value or `null`; an opt of an opt, of `null` or of
 *   `reserved` boxes a present value as `{ "some": … }`.
 * - A record is an object, a tuple an array.
 *
 * The schema's own validation and encoding still run on what this gives;
 * this only makes the leaves what the schema expects.
 */

export class JsonValueError extends Error {
  override name = "JsonValueError"
}

const resolved = new WeakMap<object, ResolvedNode>()

function nodeOf(schema: AnyFieldSchema): ResolvedNode {
  let node = resolved.get(schema)
  if (node === undefined) {
    node = resolveSchema(schema)
    resolved.set(schema, node)
  }
  return node
}

const BIG = new Set(["nat", "int", "nat64", "int64"])
const SMALL = new Set(["nat8", "nat16", "nat32", "int8", "int16", "int32", "float32", "float64"])

function own<T>(object: Readonly<Record<string, T>>, key: string): T | undefined {
  return Object.hasOwn(object, key) ? object[key] : undefined
}

function set(object: Record<string, unknown>, key: string, value: unknown): void {
  Object.defineProperty(object, key, {
    value,
    enumerable: true,
    writable: true,
    configurable: true,
  })
}

function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function bytesOf(text: string, path: string): Uint8Array {
  const digits = text.replace(/^0x/i, "")
  if (digits.length % 2 !== 0 || !/^[0-9a-fA-F]*$/.test(digits)) {
    throw new JsonValueError(`${path}: a blob is "0x" and pairs of hex digits`)
  }
  const bytes = new Uint8Array(digits.length / 2)
  for (let at = 0; at < bytes.length; at += 1) {
    bytes[at] = Number.parseInt(digits.slice(at * 2, at * 2 + 2), 16)
  }
  return bytes
}

/** The value of `schema` that `json` writes; throws a `JsonValueError` that names the place. */
export function fromJson(schema: AnyFieldSchema, json: unknown, path = "$"): unknown {
  const node = nodeOf(schema)
  switch (node.kind) {
    case "primitive": {
      if (BIG.has(node.primitive)) {
        if (typeof json === "number" && Number.isSafeInteger(json)) return BigInt(json)
        if (typeof json === "string" && /^-?[0-9][0-9_]*$/.test(json.trim())) {
          return BigInt(json.trim().replace(/_/g, ""))
        }
        throw new JsonValueError(
          `${path}: ${node.primitive} is a whole number, as digits in a string`,
        )
      }
      if (SMALL.has(node.primitive) && typeof json === "string" && json.trim() !== "") {
        const number = Number(json)
        if (!Number.isNaN(number)) return number
      }
      return json
    }
    case "blob": {
      if (typeof json === "string") return bytesOf(json, path)
      if (Array.isArray(json) && json.every((byte) => Number.isInteger(byte))) {
        return Uint8Array.from(json as number[])
      }
      throw new JsonValueError(`${path}: a blob is "0x" and pairs of hex digits`)
    }
    case "opt": {
      if (json === null || json === undefined) return null
      if (isBoxedOpt(schema)) {
        if (!isObject(json) || !Object.hasOwn(json, "some")) {
          throw new JsonValueError(`${path}: this opt is null or { "some": value }`)
        }
        return { some: fromJson(node.inner, json.some, `${path}.some`) }
      }
      return fromJson(node.inner, json, path)
    }
    case "vec": {
      if (!Array.isArray(json)) throw new JsonValueError(`${path}: a vec is an array`)
      return json.map((item, at) => fromJson(node.inner, item, `${path}[${at}]`))
    }
    case "record": {
      if (!isObject(json)) throw new JsonValueError(`${path}: a record is an object`)
      const fields = node.fields as Record<string, AnyFieldSchema>
      const out: Record<string, unknown> = {}
      for (const [name, field] of Object.entries(fields)) {
        const given = own(json, name)
        // A field left out is `null` where the field is an opt, as a form leaves it.
        if (given === undefined && nodeOf(field).kind !== "opt") {
          throw new JsonValueError(`${path}: the field "${name}" is missing`)
        }
        set(out, name, fromJson(field, given ?? null, `${path}.${name}`))
      }
      for (const name of Object.keys(json)) {
        if (own(fields, name) === undefined) {
          throw new JsonValueError(`${path}: the record has no field "${name}"`)
        }
      }
      return out
    }
    case "tuple": {
      const elements = node.elements as readonly AnyFieldSchema[]
      if (!Array.isArray(json) || json.length !== elements.length) {
        throw new JsonValueError(
          `${path}: a tuple of ${elements.length} is an array of ${elements.length}`,
        )
      }
      return elements.map((element, at) => fromJson(element, json[at], `${path}[${at}]`))
    }
    case "variant": {
      const arms = node.arms as Record<string, AnyFieldSchema>
      const names = Object.keys(arms)
      // `"Name"` alone is taken for `{ "tag": "Name" }`.
      const tagged = typeof json === "string" ? { tag: json } : json
      if (!isObject(tagged) || typeof tagged.tag !== "string") {
        throw new JsonValueError(`${path}: a variant is { "tag": one of ${names.join(", ")} }`)
      }
      const arm = own(arms, tagged.tag)
      if (arm === undefined) {
        throw new JsonValueError(`${path}: "${tagged.tag}" is not one of ${names.join(", ")}`)
      }
      const inner = nodeOf(arm)
      if (inner.kind === "primitive" && inner.primitive === "null") return { tag: tagged.tag }
      return { tag: tagged.tag, value: fromJson(arm, tagged.value, `${path}.value`) }
    }
    case "unit":
      return {}
    case "func":
    case "service":
      return json
  }
}

/** A value as JSON: a bigint as its digits, bytes as hex, the rest as it is. */
export function toJson(value: unknown): unknown {
  if (typeof value === "bigint") return value.toString()
  if (value instanceof Uint8Array) {
    let text = "0x"
    for (const byte of value) text += byte.toString(16).padStart(2, "0")
    return text
  }
  if (Array.isArray(value)) return value.map(toJson)
  if (isObject(value)) {
    const out: Record<string, unknown> = {}
    for (const [name, field] of Object.entries(value)) set(out, name, toJson(field))
    return out
  }
  return value === undefined ? null : value
}

/** JSON text of a value, indented, for a person or an assistant to read. */
export function jsonText(value: unknown): string {
  return JSON.stringify(toJson(value), null, 2) ?? "null"
}

/**
 * A type as Candid writes it, cut off at `depth` levels and at a type
 * that holds itself, so any interface prints in a few lines.
 */
export function typeText(schema: AnyFieldSchema, depth = 4, seen: ResolvedNode[] = []): string {
  const node = nodeOf(schema)
  if (seen.includes(node) || depth < 0) return "…"
  const inner = (child: AnyFieldSchema) => typeText(child, depth - 1, [...seen, node])
  switch (node.kind) {
    case "primitive":
      return node.primitive
    case "blob":
      return "blob"
    case "unit":
      return "record {}"
    case "opt":
      return `opt ${inner(node.inner)}`
    case "vec":
      return `vec ${inner(node.inner)}`
    case "record":
      return `record { ${Object.entries(node.fields as Record<string, AnyFieldSchema>)
        .map(([name, field]) => `${name} : ${inner(field)}`)
        .join("; ")} }`
    case "tuple":
      return `record { ${(node.elements as readonly AnyFieldSchema[]).map(inner).join("; ")} }`
    case "variant":
      return `variant { ${Object.entries(node.arms as Record<string, AnyFieldSchema>)
        .map(([name, arm]) => {
          const text = inner(arm)
          return text === "null" ? name : `${name} : ${text}`
        })
        .join("; ")} }`
    case "func":
      return "func"
    case "service":
      return "service"
  }
}

/**
 * A value of the type to start typing from: zeros, empty text, the first
 * arm of a variant, `null` for an opt, and an empty vec.
 */
export function exampleOf(schema: AnyFieldSchema, depth = 6): unknown {
  const node = nodeOf(schema)
  if (depth < 0) return null
  switch (node.kind) {
    case "primitive":
      if (BIG.has(node.primitive)) return "0"
      if (SMALL.has(node.primitive)) return 0
      if (node.primitive === "text") return ""
      if (node.primitive === "bool") return false
      if (node.primitive === "principal") return "aaaaa-aa"
      return null
    case "blob":
      return "0x"
    case "unit":
      return {}
    case "opt":
      return null
    case "vec":
      return []
    case "record": {
      const out: Record<string, unknown> = {}
      for (const [name, field] of Object.entries(node.fields as Record<string, AnyFieldSchema>)) {
        set(out, name, exampleOf(field, depth - 1))
      }
      return out
    }
    case "tuple":
      return (node.elements as readonly AnyFieldSchema[]).map((element) =>
        exampleOf(element, depth - 1),
      )
    case "variant": {
      const [first] = Object.entries(node.arms as Record<string, AnyFieldSchema>)
      if (first === undefined) return null
      const [tag, arm] = first
      const inner = nodeOf(arm)
      return inner.kind === "primitive" && inner.primitive === "null"
        ? { tag }
        : { tag, value: exampleOf(arm, depth - 1) }
    }
    case "func":
    case "service":
      return null
  }
}

/** One method of a canister, with its types as text. */
export type MethodInfo = {
  name: string
  /** Whether a call of it changes nothing: a query or a composite query. */
  reads: boolean
  method: ServiceMethod
  args: string[]
  results: string[]
}

/** The methods of a service schema, reads first, each by name. */
export function methodsOf(service: AnyFieldSchema): MethodInfo[] {
  const methods = [...serviceMethods(service).values()].map((method) => ({
    name: method.name,
    reads: method.mode === "query" || method.mode === "composite_query",
    method,
    args: method.args.map((arg) => typeText(arg)),
    results: method.results.map((result) => typeText(result)),
  }))
  return methods.sort(
    (a, b) => Number(b.reads) - Number(a.reads) || (a.name < b.name ? -1 : a.name > b.name ? 1 : 0),
  )
}

/**
 * The arguments of a call from JSON: an array with one item for each
 * argument. A method of one argument also takes that argument alone, when
 * it is not an array of one itself.
 */
export function argsFromJson(method: ServiceMethod, json: unknown): unknown[] {
  const count = method.args.length
  const [only] = method.args
  // An array of one is the list of arguments, unless the one argument is
  // itself written as an array and this array is not a list holding one.
  const listed =
    Array.isArray(json) &&
    json.length === 1 &&
    (only === undefined || !["vec", "tuple"].includes(nodeOf(only).kind) || Array.isArray(json[0]))
  const list =
    count === 1 && !listed
      ? [json]
      : count === 0 && (json === null || json === undefined)
        ? []
        : json
  if (!Array.isArray(list) || list.length !== count) {
    throw new JsonValueError(
      `${method.name} takes ${count} argument${count === 1 ? "" : "s"}: give a JSON array of ${count}`,
    )
  }
  return method.args.map((arg, at) => fromJson(arg, list[at], `$[${at}]`))
}

/**
 * Arguments as the one value ic-reactor's calls take: nothing for none, the
 * value itself for one, and the tuple for more.
 */
export function varsOf(args: readonly unknown[]): unknown {
  return args.length === 0 ? undefined : args.length === 1 ? args[0] : [...args]
}
