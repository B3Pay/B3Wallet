import type { Principal } from "@meantjs/schema"
import { useMutation, useQuery } from "@tanstack/react-query"
import { useState } from "react"
import type { Member, Pending } from "../generated/wallet.ts"
import { useWallet } from "../ic/canister.ts"
import { useLedgerTokens } from "../ic/ledger.ts"
import { failureText } from "../logic/describe.ts"
import { dateOf } from "../logic/time.ts"
import { ICP_ONLY } from "../logic/tokens.ts"
import { useNowNs } from "./now.ts"
import { usePlace, walletPage } from "./place.ts"
import { RequestTermsView } from "./terms.tsx"

/** The longest request the guard reads, in bytes of UTF-8. */
const MAX_REQUEST_BYTES = 280

/**
 * Requests (decisions 0012 and 0019): owners write what they ask their agent
 * to do, in their own words, on the wallet's own page. The agent reads the
 * open ones and answers one with a transfer, and the wallet's guard reads
 * that transfer against these words as it is proposed, so no one pastes
 * anything and the agent cannot change what was asked. A request from before
 * decision 0019 may still carry terms (decision 0014), shown here.
 */
export function Requests({ wallet: id, me }: { wallet: Principal; me: Member }) {
  const { client, wallet } = useWallet(id)
  const requests = useQuery(client.queryOptions(wallet, "requests"))
  const accounts = useQuery(client.queryOptions(wallet, "accounts"))
  const assets = useQuery(client.queryOptions(wallet, "assets"))
  const tokens = useLedgerTokens(assets.isError ? ICP_ONLY : assets.data)
  const now = useNowNs()
  const ask = useMutation(
    client.mutationOptions(wallet, "ask", { invalidates: [[wallet, "requests"]] }),
  )
  const close = useMutation(
    client.mutationOptions(wallet, "close_request", { invalidates: [[wallet, "requests"]] }),
  )
  const [text, setText] = useState("")
  const place = usePlace()
  const owner = me.role.tag === "Owner"
  const bytes = new TextEncoder().encode(text.trim()).length
  return (
    <div className="card">
      <p className="item-head">
        <strong>Requests to your agent</strong>
      </p>
      <p className="quiet">
        What an owner asks the AI agent to do, in their own words. The agent answers a request with
        one transfer. The wallet&apos;s guard reads that transfer against the owner&apos;s words
        when it is proposed, and what it says shows under the transfer, here and on the
        wallet&apos;s own page.
      </p>
      {!owner && place && (
        <p className="quiet">
          An owner writes a request <a href={walletPage(place)}>on the wallet&apos;s own page</a>,
          with their passkey.
        </p>
      )}
      {owner && (
        <form
          className="form"
          onSubmit={(event) => {
            event.preventDefault()
            ask.mutate(text, { onSuccess: () => setText("") })
          }}
        >
          <label>
            Ask your agent
            <input
              value={text}
              onChange={(event) => setText(event.target.value)}
              placeholder="Send 1.5 ICP to rrkah-fqaaa-aaaaa-aaaaq-cai"
              autoComplete="off"
            />
            {bytes > MAX_REQUEST_BYTES && (
              <span className="error">At most {MAX_REQUEST_BYTES} bytes.</span>
            )}
          </label>
          <div className="buttons">
            <button
              type="submit"
              className="primary"
              disabled={bytes === 0 || bytes > MAX_REQUEST_BYTES || ask.isPending}
            >
              {ask.isPending ? "Writing…" : "Write the request"}
            </button>
          </div>
          {ask.isError && <p className="error">{failureText(ask.error)}</p>}
        </form>
      )}
      {requests.isError ? (
        <p className="error">{failureText(requests.error)}</p>
      ) : requests.data?.length === 0 ? (
        <p className="quiet">No open requests.</p>
      ) : (
        <ul className="details">
          {requests.data?.map((request) => (
            <li key={String(request.id)}>
              Request {String(request.id)}: “{request.text}”, {dateOf(request.asked_at_ns)}
              {request.answers.length > 0 &&
                `, answered by action ${request.answers.map(String).join(", ")}`}
              {owner && (
                <>
                  {" "}
                  <button
                    type="button"
                    disabled={close.isPending}
                    onClick={() => close.mutate(request.id)}
                  >
                    Close
                  </button>
                </>
              )}
              <RequestTermsView
                wallet={id}
                request={request}
                me={me}
                tokens={tokens}
                accounts={accounts.data}
                now={now}
              />
            </li>
          ))}
        </ul>
      )}
      {close.isError && <p className="error">{failureText(close.error)}</p>}
    </div>
  )
}

/**
 * What the wallet's guard said of a transfer when it was proposed (decision
 * 0019): the request it answers and the guard's sentences, as the wallet
 * keeps them and as its own page shows them to the owner who approves. This
 * page only repeats them: an approval is made on the wallet's page, and
 * covers the sentences shown there.
 */
export function GuardLine({ wallet: id, pending }: { wallet: Principal; pending: Pending }) {
  const { client, wallet } = useWallet(id)
  const shown = useQuery(client.queryOptions(wallet, "approvals"))
  const said = shown.data?.find((approval) => approval.id === pending.id)
  if (pending.action.tag !== "Transfer" || said === undefined || said.guard.length === 0) {
    return null
  }
  const [heading, ...lines] = said.guard
  return (
    <div>
      <p>
        <span className={`pill ${said.flagged ? "failed" : "confirmed"}`}>
          <span className="pill-mark" aria-hidden="true" />
          {heading}
        </span>{" "}
        {said.request}
      </p>
      <ul className="details">
        {lines.map((line) => (
          <li key={line}>{line}</li>
        ))}
      </ul>
    </div>
  )
}
