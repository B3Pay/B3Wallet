import type { ContractEnvelope } from "@meantjs/cli"

/**
 * The Meant compiler in the browser: it turns a canister's Candid into the
 * contract `@meantjs/schema` builds schemas from, so the page can call a
 * canister it has never seen with checked values (decision 0020).
 *
 * The compiler is WebAssembly, 2 MB, so it is its own file on this origin,
 * `/meant.wasm.gz`, and only a page that reads an interface fetches it. It
 * runs under the frontend's `'wasm-unsafe-eval'`, which lets WebAssembly
 * compile and still refuses `eval`.
 */

type Compiler = typeof import("@meantjs/cli")

let compiler: Promise<Compiler> | undefined

function load(): Promise<Compiler> {
  // A failed download is not kept: the next read tries again.
  compiler ??= Promise.all([import("@meantjs/cli"), compilerBytes()])
    .then(async ([library, bytes]) => {
      await library.init(bytes)
      return library
    })
    .catch((error: unknown) => {
      compiler = undefined
      throw error
    })
  return compiler
}

/** The compiler's bytes: the file as served, unpacked when it is gzip. */
async function compilerBytes(): Promise<ArrayBuffer> {
  const response = await fetch("/meant.wasm.gz")
  if (!response.ok) {
    throw new Error(`this frontend did not serve the Candid compiler (HTTP ${response.status})`)
  }
  const served = await response.arrayBuffer()
  const [first, second] = new Uint8Array(served, 0, 2)
  // A gateway that unpacked it on the way has left the module itself.
  if (first !== 0x1f || second !== 0x8b) return served
  const unpacked = new Blob([served]).stream().pipeThrough(new DecompressionStream("gzip"))
  return new Response(unpacked).arrayBuffer()
}

/** What the compiler said of Candid it refused, a line for each problem. */
export class CandidError extends Error {
  override name = "CandidError"
}

/** The contract of an interface written in Candid; throws a `CandidError` for Candid that does not compile. */
export async function contractOf(did: string): Promise<ContractEnvelope> {
  const { didToContract } = await load()
  const result = await didToContract(did)
  if ("contract" in result) return result
  const lines = result.diagnostics.slice(0, 5).map((problem) => problem.message)
  throw new CandidError(lines.join("\n") || "the Candid did not compile")
}
