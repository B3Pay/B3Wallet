import { isPrincipal, principal, type Principal } from "@meantjs/schema"
import { useMutation, useQuery } from "@tanstack/react-query"
import { useState } from "react"
import type { Action, Member, Pending } from "../generated/wallet.ts"
import { useWallet } from "../ic/canister.ts"
import { failureText } from "../logic/describe.ts"
import { CopyButton } from "./copy.tsx"
import { LayersIcon } from "./icons.tsx"
import { usePlace, walletPage } from "./place.ts"

/**
 * The wallet's frontend canister, which serves this page (decision 0018):
 * who may upload files to it, and the two actions that change that. Letting
 * someone upload and putting the default UI back each wait for an owner's
 * approval on the wallet's own page. An uploader puts files on the frontend
 * and does nothing else: it is not a member, so its UI calls the wallet as
 * whoever signs in there.
 */
export function FrontendCard({ wallet: id, me }: { wallet: Principal; me: Member }) {
  const { client, wallet } = useWallet(id)
  const frontend = useQuery(client.queryOptions(wallet, "frontend"))
  const propose = useMutation(
    client.mutationOptions(wallet, "propose", { invalidates: [[wallet, "pending"]] }),
  )
  const place = usePlace()
  const [typed, setTyped] = useState("")
  const [proposed, setProposed] = useState<Pending>()
  const proposes = me.role.tag === "Owner" || me.role.tag === "Operator"
  const send = (action: Action) =>
    propose.mutate(action, {
      onSuccess: (result) => {
        setProposed(result)
        setTyped("")
      },
    })
  const valid = isPrincipal(typed.trim())
  return (
    <section id="frontend" className="card">
      <div className="card-head">
        <LayersIcon />
        <h2>Frontend</h2>
      </div>
      {frontend.isError ? (
        <p className="error">{failureText(frontend.error)}</p>
      ) : frontend.data === undefined ? (
        <span className="skeleton wide" />
      ) : frontend.data.canister === null ? (
        <p className="quiet">This wallet has no frontend canister.</p>
      ) : (
        <>
          <dl className="settings-rows">
            <div>
              <dt>Canister id</dt>
              <dd className="with-copy">
                <code>{frontend.data.canister}</code>
                <CopyButton text={frontend.data.canister} label="Copy the frontend's id" />
              </dd>
            </div>
            <div>
              <dt>Uploaders</dt>
              <dd>
                {frontend.data.uploaders.length === 0 ? (
                  <p className="quiet">None: it serves the release&apos;s UI.</p>
                ) : (
                  <ul className="details">
                    {frontend.data.uploaders.map((uploader) => (
                      <li key={uploader}>
                        <code>{uploader}</code>
                      </li>
                    ))}
                  </ul>
                )}
              </dd>
            </div>
          </dl>
          {proposes && (
            <form
              className="form"
              onSubmit={(event) => {
                event.preventDefault()
                if (valid) send({ tag: "AuthorizeUploader", value: principal(typed.trim()) })
              }}
            >
              <label>
                Let a principal upload another UI here
                <input
                  value={typed}
                  onChange={(event) => setTyped(event.target.value)}
                  placeholder="Its principal, from icp identity principal"
                  autoComplete="off"
                  spellCheck={false}
                />
              </label>
              <p className="quiet small">
                It can then change every page of this frontend, and nothing else: it cannot approve,
                reject, move funds or join the wallet.
              </p>
              <div className="buttons">
                <button type="submit" disabled={!valid || propose.isPending}>
                  Propose it
                </button>
                <button
                  type="button"
                  className="danger"
                  disabled={propose.isPending}
                  onClick={() => send({ tag: "ResetFrontend" })}
                >
                  Put the default UI back
                </button>
              </div>
            </form>
          )}
          {propose.isError && <p className="error">{failureText(propose.error)}</p>}
          {proposed && place && (
            <p className="notice" role="status">
              Proposed as action {String(proposed.id)}.{" "}
              <a href={walletPage(place, proposed.id)} target="_blank" rel="noopener noreferrer">
                Approve it on the wallet&apos;s page
              </a>
              , then run it on Approvals.
            </p>
          )}
        </>
      )}
    </section>
  )
}
