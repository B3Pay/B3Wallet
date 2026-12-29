import { HttpAgent, LookupPathStatus, StatePaths } from "@icp-sdk/core/agent"
import { Principal as IcPrincipal } from "@icp-sdk/core/principal"
import { useClient } from "@ic-reactor/react"
import { isPrincipal, principal, type AnySchema, type Principal } from "@meantjs/schema"
import { schemaFromContract } from "@meantjs/schema/contract"
import { useMutation, useQuery } from "@tanstack/react-query"
import { actor as walletActor } from "../generated/wallet.ts"
import { argsFromJson, methodsOf, toJson, varsOf, type MethodInfo } from "../logic/json.ts"
import { contractOf } from "./meant.ts"

/**
 * Any canister, called from its own Candid (decision 0020). The page reads
 * the interface a canister publishes from the IC's certified state, compiles
 * it with Meant, and calls the canister through ic-reactor with the schemas
 * that gives: every argument is checked against the canister's types before
 * it is sent, and every answer decoded by them.
 *
 * A call goes out as whoever is signed in here, never as the wallet: what a
 * canister lets that person do is all a call can do. The wallet's funds move
 * only through its own actions.
 */

/** The largest interface the page compiles. Internet Identity's, the largest known, is 100 KB. */
const MAX_CANDID_BYTES = 256 * 1024

/** A canister's interface, ready to call. */
export type Interface = {
  id: Principal
  /** The Candid it was built from. */
  candid: string
  /** Where the Candid came from: the canister's certified metadata, a person's paste, or this build. */
  source: "certified" | "pasted" | "built-in"
  service: AnySchema
  methods: MethodInfo[]
  /** Methods and types Meant left out, each with its reason. */
  omitted: string[]
}

/** Why an interface could not be read, in words for a person. */
export class InterfaceError extends Error {
  override name = "InterfaceError"
}

function agentOf(local: boolean): Promise<HttpAgent> {
  return HttpAgent.create({
    host: local ? window.location.origin : "https://icp-api.io",
    shouldFetchRootKey: local,
  })
}

/**
 * The Candid a canister publishes as `candid:service`, from the IC's
 * certified state; undefined when the certificate proves it publishes none.
 */
export async function readCandid(id: Principal, local: boolean): Promise<string | undefined> {
  const canisterId = IcPrincipal.fromText(id)
  const path = StatePaths.canisterCandid(canisterId)
  const agent = await agentOf(local)
  const response = await agent.readState({ canisterId }, { paths: [path] })
  const found = response.verifiedCertificate.lookup_path(path.path)
  if (found.status === LookupPathStatus.Found) return path.decode(found.value)
  if (found.status === LookupPathStatus.Absent) return undefined
  throw new InterfaceError(
    "the IC's answer neither shows this canister's interface nor rules it out",
  )
}

/** The interface some Candid describes, for the canister `id`. */
export async function interfaceOf(
  id: Principal,
  candid: string,
  source: Interface["source"],
): Promise<Interface> {
  if (new TextEncoder().encode(candid).length > MAX_CANDID_BYTES) {
    throw new InterfaceError(`the interface is larger than ${MAX_CANDID_BYTES / 1024} KB`)
  }
  const built = schemaFromContract(await contractOf(candid))
  if (!built.ok) {
    throw new InterfaceError(built.issues[0]?.message ?? "the interface could not be read")
  }
  if (built.actor === undefined) {
    throw new InterfaceError(
      "the Candid describes types and no service, so there is nothing to call",
    )
  }
  return {
    id,
    candid,
    source,
    service: built.actor,
    methods: methodsOf(built.actor),
    omitted: built.omitted.map((entry) => `${entry.name}: ${entry.reason.replaceAll("_", " ")}`),
  }
}

const loaded = new Map<string, Promise<Interface>>()

/**
 * The interface of a canister by its id, read once for each page. The
 * wallet's own is the one this build was generated from, so the page calls
 * the wallet with the interface it was tested against.
 */
export function loadInterface(
  id: Principal,
  wallet: Principal,
  local: boolean,
): Promise<Interface> {
  const key = `${local ? "local" : "ic"} ${id}`
  let reading = loaded.get(key)
  if (reading === undefined) {
    reading = (async (): Promise<Interface> => {
      if (id === wallet) {
        return {
          id,
          candid: "",
          source: "built-in",
          service: walletActor,
          methods: methodsOf(walletActor),
          omitted: [],
        }
      }
      const candid = await readCandid(id, local)
      if (candid === undefined) {
        throw new InterfaceError(
          "this canister does not publish its interface: paste its Candid to call it",
        )
      }
      return interfaceOf(id, candid, "certified")
    })()
    loaded.set(key, reading)
    reading.catch(() => loaded.delete(key))
  }
  return reading
}

/** A canister id a person typed, or undefined when it is not one. */
export function canisterId(text: string): Principal | undefined {
  const trimmed = text.trim().toLowerCase()
  return isPrincipal(trimmed) ? principal(trimmed) : undefined
}

/** A method called by its name: what ic-reactor's canister of an interface read at run time is. */
type AnyActor = Record<string, (vars?: unknown) => Promise<unknown>>

/**
 * Calls of canisters by their interfaces, as the signed-in person. A read
 * goes out as a replicated call, so its answer is certified; `call` refuses
 * a method that changes state unless `write` says the person asked for it.
 */
export function useCanisters(wallet: Principal, local: boolean) {
  const client = useClient()
  const load = (id: Principal) => loadInterface(id, wallet, local)
  const call = async (
    target: Interface,
    name: string,
    json: unknown,
    write = false,
  ): Promise<unknown> => {
    const info = target.methods.find((method) => method.name === name)
    if (info === undefined) {
      throw new InterfaceError(`the canister has no method "${name}"`)
    }
    if (!info.reads && !write) {
      throw new InterfaceError(`${name} changes the canister's state, and this only reads`)
    }
    const canister = client.canister<AnyActor>(target.service, {
      id: target.id,
      // A composite query has no certified path, so it goes out as a query.
      certified: info.method.mode === "query",
    })
    const vars = varsOf(argsFromJson(info.method, json))
    const method = canister[name]
    if (method === undefined) throw new InterfaceError(`the canister has no method "${name}"`)
    return toJson(await method(vars))
  }
  return { load, call }
}

/** A canister's interface, read when the id is one. */
export function useInterface(id: Principal | undefined, wallet: Principal, local: boolean) {
  return useQuery({
    queryKey: ["interface", local, id],
    queryFn: () => loadInterface(id as Principal, wallet, local),
    enabled: id !== undefined,
    staleTime: Infinity,
    retry: false,
  })
}

/** One call of a method of an interface, with its arguments as JSON. */
export function useMethodCall(wallet: Principal, local: boolean) {
  const { call } = useCanisters(wallet, local)
  return useMutation({
    mutationFn: (request: { target: Interface; method: string; json: unknown; write: boolean }) =>
      call(request.target, request.method, request.json, request.write),
    retry: false,
  })
}

/** The interface a person pasted as Candid, for a canister that publishes none. */
export function usePastedInterface() {
  return useMutation({
    mutationFn: (pasted: { id: Principal; candid: string }) =>
      interfaceOf(pasted.id, pasted.candid, "pasted"),
    retry: false,
  })
}
