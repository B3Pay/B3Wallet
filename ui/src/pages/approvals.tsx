import type { Principal } from "@meantjs/schema"
import { useQuery } from "@tanstack/react-query"
import type { Account, Member, Pending } from "../generated/wallet.ts"
import { useWallet } from "../ic/canister.ts"
import { useToken } from "../ic/ledger.ts"
import {
  actionDetails,
  actionText,
  canRun,
  failureText,
  isJoinRequest,
  joinRequestText,
  roleText,
  sourceOf,
  stateText,
} from "../logic/describe.ts"
import { joinCode } from "../logic/join-code.ts"
import { dateOf } from "../logic/time.ts"
import { transferAsset } from "../logic/tokens.ts"
import {
  ApprovalDots,
  OutcomeLine,
  StateChip,
  useDecide,
  WalletPageLink,
} from "../parts/decide.tsx"
import { GuardLine, Requests } from "../parts/guard.tsx"
import { ContactLines, useContacts } from "../parts/contacts.tsx"
import { CheckIcon } from "../parts/icons.tsx"
import { AsMember, Reading } from "../parts/member.tsx"
import { useNowNs } from "../parts/now.ts"
import { TermsLine, termsAllow, useTermsCheck } from "../parts/terms.tsx"

/**
 * The approvals page: every open action, with what each member may do about
 * it. Owners and approvers approve and reject on the wallet's own page, which
 * each action links to; owners, approvers and operators run what is ready
 * here; a proposer only reads what waits.
 */
export function Approvals({ wallet }: { wallet: Principal }) {
  return (
    <section className="column">
      <div className="page-head">
        <p className="eyebrow">Open actions</p>
        <h1>Approvals</h1>
        <p className="quiet">
          Every open action, with what your role lets you do. An action runs once it has its
          approvals and its wait is over.
        </p>
      </div>
      <AsMember wallet={wallet}>
        {(me) => (
          <>
            <Requests wallet={wallet} me={me} />
            <OpenActions wallet={wallet} me={me} />
          </>
        )}
      </AsMember>
    </section>
  )
}

function OpenActions({ wallet: id, me }: { wallet: Principal; me: Member }) {
  const { client, wallet } = useWallet(id)
  const pending = useQuery(client.queryOptions(wallet, "pending"))
  const accounts = useQuery(client.queryOptions(wallet, "accounts"))
  const members = useQuery(client.queryOptions(wallet, "members"))
  const { busy, outcome, run } = useDecide(id)
  const now = useNowNs()

  return (
    <>
      {outcome && <OutcomeLine outcome={outcome} now={now} />}
      {pending.isError ? (
        <p className="card error">{failureText(pending.error)}</p>
      ) : pending.data === undefined ? (
        <div className="card">
          <Reading>Reading the open actions…</Reading>
        </div>
      ) : pending.data.length === 0 ? (
        <div className="card empty">
          <p className="done-badge" aria-hidden="true">
            <CheckIcon />
          </p>
          <p>Nothing waits for approval.</p>
        </div>
      ) : (
        <ul className="list">
          {pending.data.map((action) => (
            <OpenAction
              key={String(action.id)}
              wallet={id}
              pending={action}
              accounts={accounts.data}
              members={members.data}
              me={me}
              now={now}
              busy={busy}
              onExecute={() => run("execute", action.id)}
            />
          ))}
        </ul>
      )}
    </>
  )
}

function OpenAction({
  wallet,
  pending,
  accounts,
  members,
  me,
  now,
  busy,
  onExecute,
}: {
  wallet: Principal
  pending: Pending
  accounts: Account[] | undefined
  members: Member[] | undefined
  me: Member
  now: bigint
  busy: boolean
  onExecute: () => void
}) {
  const { action, state } = pending
  const from = sourceOf(action, accounts)
  const { token } = useToken(transferAsset(action, from))
  const join = isJoinRequest(pending)
  const details = actionDetails(action)
  const approves = me.role.tag === "Owner" || me.role.tag === "Approver"
  const runs = approves || me.role.tag === "Operator"
  const approved = pending.approvals.includes(me.id)
  // A transfer outside the terms an owner confirmed is offered no Approve and no Run (decision 0014).
  const terms = useTermsCheck({ wallet, pending, from, accounts, now, active: approves })
  const allowed = termsAllow(terms)
  const contacts = useContacts(wallet)
  return (
    <li className="item">
      <p className="item-head">
        <strong>Action {String(pending.id)}</strong>
        <StateChip pending={pending} now={now} />
        <ApprovalDots pending={pending} />
      </p>
      <p>
        {join ? joinRequestText(pending) : actionText(action, from, token, { accounts, members })}.
      </p>
      {details.length > 0 && (
        <ul className="details">
          {details.map((line, index) => (
            <li key={index}>{line}</li>
          ))}
        </ul>
      )}
      <ContactLines action={action} from={from} accounts={accounts} contacts={contacts} />
      <GuardLine wallet={wallet} pending={pending} />
      <TermsLine check={terms} />
      {join && (
        <>
          <p className="quiet">Approve it only if the device that asks shows this code:</p>
          <p className="code">{joinCode(pending.proposed_by)}</p>
        </>
      )}
      {!join && (
        <p className="quiet">
          Proposed by {proposerText(pending.proposed_by, me, members)} on{" "}
          {dateOf(pending.proposed_at_ns)}.
        </p>
      )}
      <p>
        {stateText(pending, now)}
        {approved && " You approved it."}
      </p>
      <p className="quiet">Open until {dateOf(pending.expires_at_ns)}.</p>
      <div className="buttons">
        {state.tag === "Waiting" && !approved && <WalletPageLink id={pending.id} />}
        {runs && allowed && canRun(pending, now) && (
          <button type="button" className="primary" disabled={busy} onClick={onExecute}>
            Run it
          </button>
        )}
      </div>
    </li>
  )
}

/**
 * Who proposed an action: you, or a member by label and role, so a proposer
 * such as an AI agent stands out. A member who has left shows as a principal.
 */
export function proposerText(id: Principal, me: Member, members: Member[] | undefined): string {
  if (id === me.id) return "you"
  const member = members?.find((member) => member.id === id)
  return member ? `“${member.label}”, ${roleText(member.role)} (${id})` : id
}
