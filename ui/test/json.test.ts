import assert from "node:assert/strict"
import { test } from "node:test"
import { c, serviceMethods } from "@meantjs/schema"
import { decodeArgs, encodeArgs } from "@meantjs/schema/codec"
import {
  argsFromJson,
  exampleOf,
  fromJson,
  JsonValueError,
  jsonText,
  methodsOf,
  toJson,
  typeText,
  varsOf,
} from "../src/logic/json.ts"

const Account = c.record({ owner: c.principal, subaccount: c.opt(c.blob()) })
const TransferArg = c.record({
  to: Account,
  amount: c.nat,
  fee: c.opt(c.nat),
  memo: c.opt(c.blob()),
  created_at_time: c.opt(c.nat64),
})
const Result = c.variant({ Ok: c.nat, Err: c.variant({ BadFee: c.null, Other: c.text }) })
const service = c.service({
  icrc1_transfer: c.func([TransferArg], [Result], "update"),
  icrc1_balance_of: c.func([Account], [c.nat], "query"),
  icrc1_fee: c.func([], [c.nat], "query"),
  list: c.func([c.vec(c.text), c.nat32], [c.vec(Account)], "query"),
  names: c.func([c.vec(c.text)], [], "update"),
})

const OWNER = "fvski-cdv2h-g6ldz-eacds-4wfcf-px5sn-yfwv7-bwtxb-wvytu-cm3qa-sae"

test("JSON becomes the values the schema encodes, and back", () => {
  const json = {
    to: { owner: OWNER, subaccount: "0x0102" },
    amount: "150000000",
    fee: 10000,
    created_at_time: "1700000000000000000",
  }
  const value = fromJson(TransferArg, json) as Record<string, unknown>
  assert.equal(value.amount, 150_000_000n)
  assert.equal(value.fee, 10_000n)
  assert.equal(value.memo, null)
  assert.equal(value.created_at_time, 1_700_000_000_000_000_000n)
  assert.deepEqual((value.to as { subaccount: Uint8Array }).subaccount, Uint8Array.of(1, 2))
  const encoded = encodeArgs([TransferArg], [value])
  assert.ok(encoded.ok)
  const decoded = decodeArgs([TransferArg], encoded.bytes)
  assert.ok(decoded.ok)
  assert.deepEqual(toJson(decoded.values[0]), {
    to: { owner: OWNER, subaccount: "0x0102" },
    amount: "150000000",
    fee: "10000",
    memo: null,
    created_at_time: "1700000000000000000",
  })
})

test("a variant is its tag, with a value when the arm carries one", () => {
  assert.deepEqual(fromJson(Result, { tag: "Ok", value: "7" }), { tag: "Ok", value: 7n })
  assert.deepEqual(fromJson(Result, { tag: "Err", value: "BadFee" }), {
    tag: "Err",
    value: { tag: "BadFee" },
  })
  assert.equal(
    jsonText({ tag: "Err", value: { tag: "Other", value: "no" } }),
    '{\n  "tag": "Err",\n  "value": {\n    "tag": "Other",\n    "value": "no"\n  }\n}',
  )
  const boxed = c.opt(c.opt(c.nat))
  assert.deepEqual(fromJson(boxed, { some: "3" }), { some: 3n })
  assert.deepEqual(fromJson(boxed, { some: null }), { some: null })
  assert.equal(fromJson(boxed, null), null)
})

test("JSON that is not a value of the type names the place", () => {
  const cases: Array<[unknown, RegExp]> = [
    [{ to: { owner: OWNER }, amount: "1.5" }, /\$\.amount: nat is a whole number/],
    [{ to: { owner: OWNER } }, /the field "amount" is missing/],
    [{ to: { owner: OWNER }, amount: "1", note: "x" }, /no field "note"/],
    [{ to: { owner: OWNER, subaccount: "0x1" }, amount: "1" }, /\$\.to\.subaccount: a blob/],
    [[], /a record is an object/],
  ]
  for (const [json, why] of cases) {
    assert.throws(
      () => fromJson(TransferArg, json),
      (error) => error instanceof JsonValueError && why.test(error.message),
      JSON.stringify(json),
    )
  }
  assert.throws(() => fromJson(Result, { tag: "Maybe" }), /"Maybe" is not one of Ok, Err/)
  assert.throws(() => fromJson(Result, 7), /a variant is/)
  // A key that is a property of every object is still no field, and no tag.
  assert.throws(() => fromJson(Result, { tag: "toString" }), JsonValueError)
  assert.throws(
    () => fromJson(c.record({ a: c.nat }), JSON.parse('{"a":"1","__proto__":1}')),
    /no field/,
  )
})

test("a type prints as Candid, and gives a value to start from", () => {
  assert.equal(
    typeText(TransferArg),
    "record { to : record { owner : principal; subaccount : opt blob }; amount : nat; fee : opt nat; memo : opt blob; created_at_time : opt nat64 }",
  )
  assert.equal(typeText(Result), "variant { Ok : nat; Err : variant { BadFee; Other : text } }")
  type List = { head: bigint; tail: List | null }
  const list: ReturnType<typeof c.rec<List>> = c.rec(() =>
    c.record({ head: c.nat, tail: c.opt(list) }),
  )
  assert.equal(typeText(list), "record { head : nat; tail : opt … }")
  const example = exampleOf(TransferArg)
  assert.deepEqual(example, {
    to: { owner: "aaaaa-aa", subaccount: null },
    amount: "0",
    fee: null,
    memo: null,
    created_at_time: null,
  })
  // The example is a value of the type.
  assert.ok(encodeArgs([TransferArg], [fromJson(TransferArg, example)]).ok)
  assert.deepEqual(exampleOf(Result), { tag: "Ok", value: "0" })
})

test("a service lists its methods, reads first, and takes arguments as JSON", () => {
  const methods = methodsOf(service)
  assert.deepEqual(
    methods.map((method) => [method.name, method.reads]),
    [
      ["icrc1_balance_of", true],
      ["icrc1_fee", true],
      ["list", true],
      ["icrc1_transfer", false],
      ["names", false],
    ],
  )
  assert.deepEqual(methods[2]?.args, ["vec text", "nat32"])
  assert.deepEqual(methods[0]?.results, ["nat"])
  const table = serviceMethods(service)
  const balance = table.get("icrc1_balance_of")!
  const account = { owner: OWNER, subaccount: null }
  // One argument: alone, or as a list of one.
  assert.deepEqual(argsFromJson(balance, { owner: OWNER }), [account])
  assert.deepEqual(argsFromJson(balance, [{ owner: OWNER }]), [account])
  assert.deepEqual(argsFromJson(table.get("icrc1_fee")!, null), [])
  assert.deepEqual(argsFromJson(table.get("icrc1_fee")!, []), [])
  assert.deepEqual(argsFromJson(table.get("list")!, [["a"], 2]), [["a"], 2])
  // One argument that is a vec: the array is the argument, or a list of it.
  assert.deepEqual(argsFromJson(table.get("names")!, ["a"]), [["a"]])
  assert.deepEqual(argsFromJson(table.get("names")!, [["a", "b"]]), [["a", "b"]])
  assert.throws(() => argsFromJson(table.get("list")!, [["a"]]), /takes 2 arguments/)
  assert.equal(varsOf([]), undefined)
  assert.equal(varsOf([account]), account)
  assert.deepEqual(varsOf([["a"], 2]), [["a"], 2])
})
