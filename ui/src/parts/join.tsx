import type { Principal } from "@meantjs/schema"
import { useMutation, useQueryClient } from "@tanstack/react-query"
import { useState } from "react"
import { useWallet } from "../ic/canister.ts"
import { failureText } from "../logic/describe.ts"
import { joinCode } from "../logic/join-code.ts"
import { dateOf } from "../logic/time.ts"
import { usePlace, walletPage } from "./place.ts"

/**
 * For someone signed in who is not a member: asks to join as an operator,
 * the frontend's member that reads, proposes and runs, and never approves
 * (decision 0018). An owner approves the request with a passkey on the
 * wallet's own page; this device then runs it, which makes it a member. The
 * request is open for an hour; asking again while it is open returns the
 * same request, also once it is approved.
 */
export function JoinRequest({ wallet: id }: { wallet: Principal }) {
  const { client, wallet } = useWallet(id)
  const queryClient = useQueryClient()
  const join = useMutation(client.mutationOptions(wallet, "request_join", { invalidates: [] }))
  const finish = useMutation(client.mutationOptions(wallet, "execute", { invalidates: [] }))
  const place = usePlace()
  const [label, setLabel] = useState("")

  if (join.isSuccess) {
    const request = join.data
    const ready = request.state.tag === "Ready"
    return (
      <section className="card empty">
        <h2>Your request to join</h2>
        <p>
          An owner approves it with a passkey on the wallet&apos;s own page
          {place && (
            <>
              ,{" "}
              <a href={walletPage(place, request.id)} target="_blank" rel="noopener noreferrer">
                action {String(request.id)}
              </a>
            </>
          )}
          , where it shows the code
        </p>
        <p className="code">{joinCode(request.proposed_by)}</p>
        <p>
          Check with them that it is this code, so they approve this device and no other. The
          request is open until {dateOf(request.expires_at_ns)}.
        </p>
        <div className="buttons">
          {ready ? (
            <button
              type="button"
              className="primary"
              disabled={finish.isPending}
              onClick={() =>
                finish.mutate(request.id, {
                  onSuccess: () => queryClient.invalidateQueries(),
                })
              }
            >
              {finish.isPending ? "Joining…" : "Finish joining"}
            </button>
          ) : (
            <button
              type="button"
              disabled={join.isPending}
              onClick={() =>
                join.mutate([
                  request.action.tag === "AddMember" ? request.action.value.label : label.trim(),
                  OPERATOR,
                ])
              }
            >
              {join.isPending ? "Checking…" : "Check whether it is approved"}
            </button>
          )}
        </div>
        {finish.isError && <p className="error">{failureText(finish.error)}</p>}
        {finish.isSuccess && (
          <p className="notice" role="status">
            {finish.data.state.tag === "Executed"
              ? "You are a member now. Reload the page."
              : `It did not run: ${failureText(finish.data.state)}`}
          </p>
        )}
      </section>
    )
  }
  return (
    <form
      className="card form"
      onSubmit={(event) => {
        event.preventDefault()
        if (label.trim()) join.mutate([label.trim(), OPERATOR])
      }}
    >
      <h2>Ask to join</h2>
      <p className="quiet">
        You are not a member of this wallet. Ask to join as an operator: you read the wallet,
        propose, and run what an owner approved on the wallet&apos;s own page. Your approval never
        counts.
      </p>
      <label>
        A name for this device
        <input
          value={label}
          onChange={(event) => setLabel(event.target.value)}
          placeholder="Laptop"
          autoComplete="off"
        />
      </label>
      <div className="buttons">
        <button type="submit" className="primary" disabled={!label.trim() || join.isPending}>
          {join.isPending ? "Asking…" : "Ask to join"}
        </button>
      </div>
      {join.isError && <p className="error">{failureText(join.error)}</p>}
    </form>
  )
}

const OPERATOR = { tag: "Operator" } as const
