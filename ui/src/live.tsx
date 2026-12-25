import { principal, type Principal } from "@meantjs/schema"
import { ReactorProvider } from "@ic-reactor/react"
import { lazy, Suspense, useEffect, useState } from "react"
import { createPortal } from "react-dom"
import { walletClient } from "./ic/client.ts"
import { readFacts } from "./ic/facts.ts"
import { where } from "./logic/host.ts"
import type { Page } from "./logic/page.ts"
import { AccountPage } from "./pages/account.tsx"
import { Approvals } from "./pages/approvals.tsx"
import { Home } from "./pages/home.tsx"
import { NotificationsPage } from "./pages/notifications.tsx"
import { Send } from "./pages/send.tsx"
import { Reading } from "./parts/member.tsx"
import { PlaceContext } from "./parts/place.ts"
import { ApprovalsCount, InboxCount, Rail } from "./parts/rail.tsx"
import { Account } from "./parts/session.tsx"

// The pages most visits never open are files of their own, fetched when
// one is opened: the assistant with Anthropic's SDK, the two that call
// contracts and canisters, and members, settings and receive (decision 0020).
const MembersPage = lazy(() =>
  import("./pages/members.tsx").then((module) => ({ default: module.MembersPage })),
)
const Settings = lazy(() =>
  import("./pages/settings.tsx").then((module) => ({ default: module.Settings })),
)
const Receive = lazy(() =>
  import("./pages/receive.tsx").then((module) => ({ default: module.Receive })),
)
const AssistantPage = lazy(() =>
  import("./pages/assistant.tsx").then((module) => ({ default: module.AssistantPage })),
)
const ContractsPage = lazy(() =>
  import("./pages/contracts.tsx").then((module) => ({ default: module.ContractsPage })),
)
const CanistersPage = lazy(() =>
  import("./pages/canisters.tsx").then((module) => ({ default: module.CanistersPage })),
)

/** The elements the frame leaves empty for what only the browser knows. */
export type Slots = {
  account: HTMLElement | null
  rail: HTMLElement | null
  approvals: HTMLElement | null
  inbox: HTMLElement | null
}

/**
 * The part of a page that calls the wallet, with what it renders into the
 * frame's slots: the account, the counts beside Approvals and Inbox, and the
 * rail. The page runs on the wallet's frontend canister, whose one
 * controller is the wallet. `walletClient` picks where calls go; the agent
 * verifies every answer.
 */
export function Live({
  page,
  at,
  slots,
}: {
  page: Exclude<Page, "missing">
  /** The address the page was opened at; a new one starts the page afresh. */
  at: string
  slots: Slots
}) {
  const here = where(window.location.hostname)
  const [found, setFound] = useState<{ wallet: Principal } | { reason: string }>()
  const frontend = here.ok ? here.wallet : undefined
  const local = here.ok && here.local
  useEffect(() => {
    if (frontend === undefined) return
    walletOf(frontend, local).then(setFound, (error: unknown) =>
      setFound({ reason: `the IC did not say who controls this frontend: ${String(error)}` }),
    )
  }, [frontend, local])
  if (!here.ok || (found && "reason" in found)) {
    return (
      <section className="column">
        <div className="card empty">
          <h1>Wrong address</h1>
          <p>
            {here.ok && found && "reason" in found ? found.reason : !here.ok && here.reason}. This
            UI works only at its wallet&apos;s frontend, https://&lt;frontend id&gt;.icp0.io.
          </p>
        </div>
      </section>
    )
  }
  if (found === undefined) {
    return (
      <section className="column">
        <div className="card">
          <p>Finding the wallet this frontend belongs to…</p>
        </div>
      </section>
    )
  }
  const wallet = found.wallet
  return (
    <PlaceContext.Provider value={{ wallet, frontend: here.wallet, local: here.local }}>
      <ReactorProvider client={() => walletClient(here.local)}>
        {slots.account && createPortal(<Account wallet={wallet} />, slots.account)}
        {slots.approvals && createPortal(<ApprovalsCount wallet={wallet} />, slots.approvals)}
        {slots.inbox && createPortal(<InboxCount wallet={wallet} />, slots.inbox)}
        {slots.rail && createPortal(<Rail wallet={wallet} page={page} />, slots.rail)}
        <Suspense
          fallback={
            <section className="column">
              <div className="card">
                <Reading>Loading the page…</Reading>
              </div>
            </section>
          }
        >
          <Wallet key={at} page={page} wallet={wallet} local={here.local} />
        </Suspense>
      </ReactorProvider>
    </PlaceContext.Provider>
  )
}

/**
 * The wallet this frontend belongs to: its one controller, as the IC's
 * certified state says (decision 0018). A frontend with any other set of
 * controllers is not a wallet's, and the page says so.
 */
async function walletOf(
  frontend: Principal,
  local: boolean,
): Promise<{ wallet: Principal } | { reason: string }> {
  const { controllers } = await readFacts(frontend, local)
  const [only] = controllers
  return controllers.length === 1 && only !== undefined
    ? { wallet: principal(only) }
    : {
        reason: `this frontend has ${controllers.length} controllers, and a wallet's frontend has one: the wallet`,
      }
}

/**
 * The page's own part. `local` is for the settings page only, whose read of
 * the IC's certified state needs the local network's root key.
 */
function Wallet({
  page,
  wallet,
  local,
}: {
  page: Exclude<Page, "missing">
  wallet: Principal
  local: boolean
}) {
  switch (page) {
    case "home":
      return <Home wallet={wallet} />
    case "send":
      return <Send wallet={wallet} />
    case "receive":
      return <Receive wallet={wallet} />
    case "account":
      return <AccountPage wallet={wallet} />
    case "members":
      return <MembersPage wallet={wallet} />
    case "notifications":
      return <NotificationsPage wallet={wallet} />
    case "settings":
      return <Settings wallet={wallet} local={local} />
    case "approvals":
      return <Approvals wallet={wallet} />
    case "assistant":
      return <AssistantPage wallet={wallet} local={local} />
    case "contracts":
      return <ContractsPage wallet={wallet} />
    case "canisters":
      return <CanistersPage wallet={wallet} local={local} />
  }
}
