import type { Principal } from "@meantjs/schema"
import { useQuery } from "@tanstack/react-query"
import type { ReactNode } from "react"
import type { Account, AuditEntry, AuditEvent, Member } from "../generated/wallet.ts"
import { useWallet } from "../ic/canister.ts"
import { auditText, failureText, whoText } from "../logic/describe.ts"
import { agoText, dateOf } from "../logic/time.ts"
import {
  AlertIcon,
  CheckIcon,
  CrossIcon,
  DotIcon,
  KeyIcon,
  LayersIcon,
  PlusIcon,
  PulseIcon,
} from "./icons.tsx"

/** How many of the newest audit entries the start page shows. */
const SHOWN = 8

/**
 * The read of the newest entries: the start page's card and the dot in the
 * bar make the same one, so on the start page they share it.
 */
export const NEWEST = { before_seq: null, limit: SHOWN }

/** The newest entries of the wallet's audit log, newest first. */
export function Activity({
  wallet: id,
  me,
  members,
  accounts,
  now,
}: {
  wallet: Principal
  me: Member
  members: Member[] | undefined
  accounts: Account[] | undefined
  now: bigint
}) {
  const { client, wallet } = useWallet(id)
  const log = useQuery(client.queryOptions(wallet, "audit_log", NEWEST))
  return (
    <section className="card">
      <div className="card-head">
        <PulseIcon />
        <h2>Activity</h2>
      </div>
      {log.isError ? (
        <p className="error">{failureText(log.error)}</p>
      ) : log.data === undefined ? (
        <ul className="timeline">
          {[0, 1, 2].map((row) => (
            <li key={row} className="event">
              <span className="event-dot skeleton" />
              <span className="skeleton wide" />
            </li>
          ))}
        </ul>
      ) : log.data.length === 0 ? (
        <p className="quiet">Nothing has happened yet.</p>
      ) : (
        <ol className="timeline">
          {log.data.map((entry) => (
            <EventItem
              key={String(entry.seq)}
              entry={entry}
              me={me}
              members={members}
              accounts={accounts}
              now={now}
            />
          ))}
        </ol>
      )}
    </section>
  )
}

/** One audit entry: who did what, and when; marked when it is new to you. */
export function EventItem({
  entry,
  me,
  members,
  accounts,
  now,
  fresh = false,
}: {
  entry: AuditEntry
  me: Member
  members: Member[] | undefined
  accounts: Account[] | undefined
  now: bigint
  fresh?: boolean
}) {
  const [tone, icon] = look(entry.event)
  return (
    <li className={fresh ? "event fresh" : "event"}>
      <span className={`event-dot ${tone}`}>{icon}</span>
      <p className="event-text">
        <strong>{whoText(entry.by, me, members)}</strong> {auditText(entry.event, accounts)}
        {fresh && <span className="new-mark">New</span>}
      </p>
      <time
        className="event-time"
        dateTime={new Date(Number(entry.at_ns / 1_000_000n)).toISOString()}
        title={dateOf(entry.at_ns)}
      >
        {agoText(entry.at_ns, now)}
      </time>
    </li>
  )
}

/** The tone and icon of an event: done, refused, low, or just begun. */
function look(event: AuditEvent): [string, ReactNode] {
  switch (event.tag) {
    case "Approved":
    case "Executed":
    case "UpgradeInstalled":
    case "TermsConfirmed":
      return ["good", <CheckIcon key="icon" />]
    case "Rejected":
    case "UpgradeFailed":
    case "TermsDeclined":
      return ["bad", <CrossIcon key="icon" />]
    case "CyclesLow":
    case "ApprovedFlagged":
      return ["warn", <AlertIcon key="icon" />]
    case "Claimed":
      return ["accent", <KeyIcon key="icon" />]
    case "UpgradeStaged":
      return ["accent", <LayersIcon key="icon" />]
    case "Proposed":
    case "JoinRequested":
    case "AccountAdded":
    case "AssetTracked":
    case "Asked":
    case "TermsProposed":
      return ["accent", <PlusIcon key="icon" />]
    case "GuardLoaded":
      return ["accent", <LayersIcon key="icon" />]
    case "AssetUntracked":
    case "ExtensionCall":
    case "RequestClosed":
    case "AccountRenamed":
      return ["", <DotIcon key="icon" />]
  }
}
