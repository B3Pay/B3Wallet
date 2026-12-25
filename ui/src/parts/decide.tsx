import type { Principal } from "@meantjs/schema"
import { useMutation } from "@tanstack/react-query"
import { useState } from "react"
import type { Pending } from "../generated/wallet.ts"
import { useWallet } from "../ic/canister.ts"
import { canRun, failureText, stateText, walletSending } from "../logic/describe.ts"
import { usePlace, walletPage } from "./place.ts"

/** What the last button did, which stays once its action leaves the list. */
export type Outcome = { id: bigint; pending: Pending } | { id: bigint; error: unknown }

/**
 * The call behind the Run button, wherever it is, and what the last run did.
 * Nothing here approves or rejects: only the wallet's own page does, signed
 * by a passkey (decision 0018), and `WalletPageLink` leads there.
 */
export function useDecide(id: Principal) {
  const { client, wallet } = useWallet(id)
  // Running an action can change anything the pages read: members, balances,
  // the upgrade.
  const execute = useMutation(client.mutationOptions(wallet, "execute"))
  const [outcome, setOutcome] = useState<Outcome>()
  const busy = execute.isPending
  const run = (_call: "execute", actionId: bigint) => {
    setOutcome(undefined)
    execute.mutate(actionId, {
      onSuccess: (result) => setOutcome({ id: actionId, pending: result }),
      onError: (error) => setOutcome({ id: actionId, error }),
    })
  }
  return { busy, outcome, run }
}

/**
 * The way to approve or reject an action: the wallet's own page, opened at
 * that action, where an owner's passkey signs.
 */
export function WalletPageLink({ id, small = false }: { id: bigint; small?: boolean }) {
  const place = usePlace()
  if (!place) return null
  return (
    <a
      className={small ? "button primary small" : "button primary"}
      href={walletPage(place, id)}
      target="_blank"
      rel="noopener noreferrer"
    >
      Approve or reject on the wallet&apos;s page
    </a>
  )
}

/** What the last button did to an action. */
export function OutcomeLine({ outcome, now }: { outcome: Outcome; now: bigint }) {
  return (
    <p className={"error" in outcome ? "error" : "notice"} role="status">
      Action {String(outcome.id)}:{" "}
      {"error" in outcome ? failureText(outcome.error) : stateText(outcome.pending, now)}
    </p>
  )
}

/**
 * Where an action stands, as the design system's status pill: a shape and a
 * word. Waiting for approvals is pending, approved but in its timelock is
 * scheduled, ready to run is confirmed, as is one the wallet is sending
 * itself, and a run is done.
 */
export function StateChip({ pending, now }: { pending: Pending; now: bigint }) {
  const { state } = pending
  const [look, text] =
    state.tag === "Waiting"
      ? ["pending", "Waiting"]
      : state.tag === "Ready"
        ? walletSending(pending, now)
          ? ["confirmed", "Sending"]
          : canRun(pending, now)
            ? ["confirmed", "Ready"]
            : ["scheduled", "Timelocked"]
        : state.tag === "Executed"
          ? ["done", "Done"]
          : state.tag === "Expired"
            ? ["pending", "Expired"]
            : ["failed", state.tag]
  return (
    <span className={`pill ${look}`}>
      <span className="pill-mark" aria-hidden="true" />
      {text}
    </span>
  )
}

/** An action's approvals, a dot each for as many as its quorum. */
export function ApprovalDots({ pending }: { pending: Pending }) {
  const count = pending.approvals.length
  return (
    <span className="dots" title={`${count} of ${pending.quorum} approvals`}>
      {Array.from({ length: pending.quorum }, (_, index) => (
        <span key={index} className={index < count ? "dot on" : "dot"} />
      ))}
      <span className="visually-hidden">
        {count} of {pending.quorum} approvals
      </span>
    </span>
  )
}
