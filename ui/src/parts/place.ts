import type { Principal } from "@meantjs/schema"
import { createContext, useContext } from "react"

/**
 * Where this page runs: the frontend canister that serves it, the wallet
 * that controls that canister, and whether both are on icp-cli's local
 * network (decision 0018).
 */
export type Place = { wallet: Principal; frontend: Principal; local: boolean }

export const PlaceContext = createContext<Place | undefined>(undefined)

/** This page's place; undefined outside a wallet's frontend, as in tests. */
export function usePlace(): Place | undefined {
  return useContext(PlaceContext)
}

/**
 * The wallet's own page, where owners approve with a passkey (decision
 * 0018): `https://<wallet id>.icp0.io`, or on icp-cli's local network at
 * this frontend's port. With an action id, the link opens that action
 * alone; the fragment never leaves the browser.
 */
export function walletPage(place: Place, action?: bigint): string {
  const { protocol, port } = window.location
  const origin = place.local
    ? `${protocol}//${place.wallet}.localhost${port ? `:${port}` : ""}`
    : `https://${place.wallet}.icp0.io`
  return action === undefined ? `${origin}/` : `${origin}/#${action}`
}
