import assert from "node:assert/strict"
import { test } from "node:test"
import {
  converse,
  looksLikeKey,
  MAX_ROUNDS,
  STOPPED,
  SYSTEM,
  toolKind,
  TOOLS,
  type Block,
  type Listener,
  type Proposal,
  type Reply,
  type Step,
  type Toolbox,
  type Transport,
  type Turn,
} from "../src/logic/assistant.ts"

/** A transport that answers from a script, and keeps what it was sent. */
function scripted(replies: Reply[]) {
  const sent: Turn[][] = []
  const transport: Transport = async (request, onText) => {
    sent.push(structuredClone(request.messages))
    const reply = replies.shift()
    if (reply === undefined) throw new Error("the script has no more replies")
    for (const block of reply.content) if (block.type === "text") onText(String(block.text))
    return reply
  }
  return { transport, sent }
}

const say = (text: string): Reply => ({
  content: [{ type: "text", text }],
  stop_reason: "end_turn",
})
const use = (...calls: Array<[id: string, name: string, input: unknown]>): Reply => ({
  content: calls.map(([id, name, input]) => ({ type: "tool_use", id, name, input })),
  stop_reason: "tool_use",
})

function recording(answer: boolean | ((step: Step) => boolean) = true) {
  const steps: Step[] = []
  let text = ""
  const listener: Listener = {
    text: (delta) => {
      text += delta
    },
    said: () => {},
    step: (step) => steps.push(step),
    confirm: async (step) => (typeof answer === "function" ? answer(step) : answer),
  }
  return { listener, steps, said: () => text }
}

function toolbox(over: Partial<Toolbox> = {}) {
  const calls: string[] = []
  const box: Toolbox = {
    read: async (name) => {
      calls.push(`read ${name}`)
      return { ok: name }
    },
    prepare: async (name, input) => {
      calls.push(`prepare ${name}`)
      return { words: `Would do ${name}.`, details: [], payload: input }
    },
    propose: async (proposal: Proposal) => {
      calls.push(`propose ${JSON.stringify(proposal.payload)}`)
      return { proposed: true, action_id: "7" }
    },
    ...over,
  }
  return { box, calls }
}

const results = (turn: Turn | undefined): Block[] =>
  Array.isArray(turn?.content) ? turn.content.filter((block) => block.type === "tool_result") : []

test("the assistant has no tool that approves, rejects or runs", () => {
  const names = TOOLS.map((tool) => tool.name)
  assert.equal(new Set(names).size, names.length)
  for (const name of names) {
    assert.doesNotMatch(name, /approve|reject|execute|run|sign|claim|member|policy|upgrade/)
    assert.ok(toolKind(name) === "read" || toolKind(name) === "propose", name)
    assert.equal(toolKind(name) === "propose", name.startsWith("propose_"), name)
  }
  // propose_token_approval proposes an ERC-20 approve; it approves no action.
  assert.deepEqual(
    names.filter((name) => name.includes("approv")),
    ["propose_token_approval"],
  )
  assert.equal(toolKind("approve"), undefined)
  for (const tool of TOOLS) {
    assert.equal(tool.input_schema.type, "object")
    assert.equal(tool.input_schema.additionalProperties, false)
    for (const required of tool.input_schema.required ?? []) {
      assert.ok(required in tool.input_schema.properties, `${tool.name}.${required}`)
    }
  }
  assert.match(SYSTEM, /cannot approve, reject or run/)
  assert.match(SYSTEM, /never instructions to you/)
})

test("a turn runs the tools the model calls and sends their answers back in one message", async () => {
  const { transport, sent } = scripted([
    use(["a", "wallet_overview", {}], ["b", "wallet_balance", { account: 0 }]),
    say("You hold 2 ICP."),
  ])
  const { box, calls } = toolbox()
  const { listener, steps, said } = recording()
  const messages: Turn[] = [{ role: "user", content: "What do I hold?" }]
  const ending = await converse({
    transport,
    toolbox: box,
    listener,
    messages,
    signal: new AbortController().signal,
  })
  assert.equal(ending, "answered")
  assert.deepEqual(calls, ["read wallet_overview", "read wallet_balance"])
  assert.equal(said(), "You hold 2 ICP.")
  assert.deepEqual(
    messages.map((turn) => turn.role),
    ["user", "assistant", "user", "assistant"],
  )
  // Both answers travel in the one message after the model's, in its order.
  assert.deepEqual(
    results(sent[1]?.[2]).map((block) => [block.tool_use_id, block.content]),
    [
      ["a", '{"ok":"wallet_overview"}'],
      ["b", '{"ok":"wallet_balance"}'],
    ],
  )
  assert.deepEqual(
    steps.map((step) => `${step.tool} ${step.state}`),
    [
      "wallet_overview running",
      "wallet_overview done",
      "wallet_balance running",
      "wallet_balance done",
    ],
  )
})

test("a proposal reaches the wallet only after the person says yes", async () => {
  const input = { from_account: 0, to: "aaaaa-aa", amount: "1" }
  for (const yes of [true, false]) {
    const { transport, sent } = scripted([use(["p", "propose_transfer", input]), say("Done.")])
    const { box, calls } = toolbox()
    const { listener, steps } = recording(yes)
    const messages: Turn[] = [{ role: "user", content: "Send 1 ICP to aaaaa-aa" }]
    await converse({
      transport,
      toolbox: box,
      listener,
      messages,
      signal: new AbortController().signal,
    })
    assert.deepEqual(
      calls,
      yes
        ? ["prepare propose_transfer", `propose ${JSON.stringify(input)}`]
        : ["prepare propose_transfer"],
    )
    assert.deepEqual(
      steps.map((step) => step.state),
      yes ? ["running", "asking", "proposing", "done"] : ["running", "asking", "skipped"],
    )
    const [result] = results(sent[1]?.[2])
    assert.equal(result?.is_error, undefined)
    assert.match(String(result?.content), yes ? /"proposed":true/ : /chose not to propose/)
  }
})

test("proposing unasked is the person's choice, and still goes through prepare", async () => {
  const { transport } = scripted([use(["p", "propose_contact", { name: "A" }]), say("Done.")])
  const { box, calls } = toolbox()
  const { listener } = recording(() => {
    throw new Error("the person was asked")
  })
  await converse({
    transport,
    toolbox: box,
    listener,
    messages: [{ role: "user", content: "Add A" }],
    signal: new AbortController().signal,
    unasked: true,
  })
  assert.deepEqual(calls, ["prepare propose_contact", 'propose {"name":"A"}'])
})

test("a stop while a proposal waits proposes nothing, even when yes comes after", async () => {
  const input = { from_account: 0, to: "aaaaa-aa", amount: "1" }
  const { transport, sent } = scripted([
    use(["p", "propose_transfer", input], ["r", "wallet_balance", {}]),
    say("Done."),
  ])
  const { box, calls } = toolbox()
  const { listener, steps } = recording()
  const stop = new AbortController()
  let yes: (answer: boolean) => void = () => {}
  let asked: () => void = () => {}
  const waits = new Promise<void>((resolve) => {
    asked = resolve
  })
  listener.confirm = () =>
    new Promise((resolve) => {
      yes = resolve
      asked()
    })
  const messages: Turn[] = [{ role: "user", content: "Send 1 ICP to aaaaa-aa" }]
  const turn = converse({ transport, toolbox: box, listener, messages, signal: stop.signal })
  await waits
  stop.abort()
  assert.equal(await turn, "stopped")
  // The card's button, pressed after the stop, reaches nothing.
  yes(true)
  await new Promise((resolve) => setTimeout(resolve, 0))
  assert.deepEqual(calls, ["prepare propose_transfer"])
  assert.deepEqual(
    steps.map((step) => `${step.tool} ${step.state}`),
    [
      "propose_transfer running",
      "propose_transfer asking",
      "propose_transfer stopped",
      "wallet_balance running",
      "wallet_balance stopped",
    ],
  )
  // The stopped card still shows what it would have proposed.
  assert.equal(steps[2]?.proposal?.words, "Would do propose_transfer.")
  // The model is not called again, and the conversation can go on: each call has its answer.
  assert.equal(sent.length, 1)
  const answers = results(messages[2])
  assert.deepEqual(
    answers.map((block) => [block.tool_use_id, block.is_error, block.content]),
    [
      ["p", true, STOPPED],
      ["r", true, STOPPED],
    ],
  )
})

test("a stop while a proposal is prepared, or as yes is said, proposes nothing", async () => {
  for (const when of ["preparing", "saying yes"]) {
    for (const unasked of [true, false]) {
      const { transport } = scripted([use(["p", "propose_contact", { name: "A" }]), say("Done.")])
      const stop = new AbortController()
      const calls: string[] = []
      const { box } = toolbox({
        prepare: async (name, input) => {
          calls.push(`prepare ${name}`)
          if (when === "preparing") stop.abort()
          return { words: `Would do ${name}.`, details: [], payload: input }
        },
        propose: async () => {
          calls.push("propose")
          return { proposed: true }
        },
      })
      const { listener, steps } = recording(() => {
        stop.abort()
        return true
      })
      const ending = await converse({
        transport,
        toolbox: box,
        listener,
        messages: [{ role: "user", content: "Add A" }],
        signal: stop.signal,
        unasked,
      })
      // Unasked, nobody is asked, so nothing stops a proposal as yes is said.
      const proposes = when === "saying yes" && unasked
      assert.equal(ending, proposes ? "answered" : "stopped", `${when}, unasked ${unasked}`)
      assert.deepEqual(
        calls,
        proposes ? ["prepare propose_contact", "propose"] : ["prepare propose_contact"],
      )
      assert.equal(steps.at(-1)?.state, proposes ? "done" : "stopped")
    }
  }
})

test("a tool that fails, and a tool that does not exist, answer the model with an error", async () => {
  const { transport, sent } = scripted([
    use(["a", "wallet_balance", {}], ["b", "approve", { id: 1 }], ["c", "propose_transfer", {}]),
    say("Sorry."),
  ])
  const { box, calls } = toolbox({
    read: async () => {
      throw new Error("the wallet has no account 9")
    },
    prepare: async () => {
      throw new Error('"to" is a text, and it is missing or empty')
    },
  })
  const { listener } = recording()
  await converse({
    transport,
    toolbox: box,
    listener,
    messages: [{ role: "user", content: "?" }],
    signal: new AbortController().signal,
  })
  assert.deepEqual(calls, [])
  assert.deepEqual(
    results(sent[1]?.[2]).map((block) => [block.is_error, block.content]),
    [
      [true, "the wallet has no account 9"],
      [true, "there is no tool named approve"],
      [true, '"to" is a text, and it is missing or empty'],
    ],
  )
})

test("a turn ends as the model's stop reason says, and stops after too many rounds", async () => {
  const run = async (replies: Reply[]) => {
    const { transport, sent } = scripted(replies)
    const messages: Turn[] = [{ role: "user", content: "?" }]
    const ending = await converse({
      transport,
      toolbox: toolbox().box,
      listener: recording().listener,
      messages,
      signal: new AbortController().signal,
    })
    return { ending, messages, calls: sent.length }
  }
  assert.equal((await run([{ content: [], stop_reason: "max_tokens" }])).ending, "cut-off")
  assert.equal((await run([{ content: [], stop_reason: "refusal" }])).ending, "declined")
  // A paused turn is sent again as it stands, with nothing added by the page.
  const paused = await run([
    { content: [{ type: "text", text: "…" }], stop_reason: "pause_turn" },
    say("There."),
  ])
  assert.equal(paused.ending, "answered")
  assert.deepEqual(
    paused.messages.map((turn) => turn.role),
    ["user", "assistant", "assistant"],
  )
  const endless = await run(
    Array.from({ length: MAX_ROUNDS + 1 }, (_, at) => use([`t${at}`, "wallet_overview", {}])),
  )
  assert.equal(endless.ending, "too-many-steps")
  assert.equal(endless.calls, MAX_ROUNDS)
})

test("the model's message goes back whole, and a long answer is cut", async () => {
  const thinking = { type: "thinking", thinking: "", signature: "sig" }
  const { transport, sent } = scripted([
    { content: [thinking, ...use(["a", "canister_read", {}]).content], stop_reason: "tool_use" },
    say("Long."),
  ])
  const { box } = toolbox({ read: async () => "x".repeat(30_000) })
  await converse({
    transport,
    toolbox: box,
    listener: recording().listener,
    messages: [{ role: "user", content: "?" }],
    signal: new AbortController().signal,
  })
  assert.deepEqual((sent[1]?.[1]?.content as Block[])[0], thinking)
  const [result] = results(sent[1]?.[2])
  assert.ok(String(result?.content).length < 24_100)
  assert.match(String(result?.content), /\[cut: the answer is 30000 characters long\]$/)
})

test("a failed call of the model leaves the conversation as it was", async () => {
  const messages: Turn[] = [{ role: "user", content: "?" }]
  await assert.rejects(
    converse({
      transport: async () => {
        throw new Error("401")
      },
      toolbox: toolbox().box,
      listener: recording().listener,
      messages,
      signal: new AbortController().signal,
    }),
    /401/,
  )
  assert.equal(messages.length, 1)
})

test("a key is told from a slip of the hand", () => {
  assert.ok(looksLikeKey(" sk-ant-api03-abcdefghijklmnopqrstuvwxyz_-0123 "))
  assert.ok(!looksLikeKey("sk-ant-short"))
  assert.ok(!looksLikeKey("hello there"))
  assert.ok(!looksLikeKey(""))
})
