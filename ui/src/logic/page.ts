/**
 * The pages the wallet's frontend serves, each prerendered into its own
 * file. The claim is on the wallet's own page, where a passkey claims
 * (decision 0018).
 */
export const PAGES = [
  { page: "home", file: "index.html", title: "B3Wallet" },
  { page: "send", file: "send.html", title: "Send · B3Wallet" },
  { page: "receive", file: "receive.html", title: "Receive · B3Wallet" },
  { page: "account", file: "account.html", title: "Account · B3Wallet" },
  { page: "members", file: "members.html", title: "Members · B3Wallet" },
  { page: "notifications", file: "notifications.html", title: "Inbox · B3Wallet" },
  { page: "settings", file: "settings.html", title: "Settings · B3Wallet" },
  { page: "approvals", file: "approvals.html", title: "Approvals · B3Wallet" },
  { page: "assistant", file: "assistant.html", title: "Assistant · B3Wallet" },
  { page: "contracts", file: "contracts.html", title: "Contracts · B3Wallet" },
  { page: "canisters", file: "canisters.html", title: "Canisters · B3Wallet" },
  { page: "missing", file: "404.html", title: "Not found · B3Wallet" },
] as const

export type Page = (typeof PAGES)[number]["page"]

/**
 * Where a link may go: a page of the wallet's own, by its path from the root,
 * or a fragment of this one. The pages link nowhere else.
 */
export type Path = `/${string}` | `#${string}`

/** The page a prerendered file names in its root's `data-page`. */
export function pageNamed(name: string | undefined): Page {
  return PAGES.find((entry) => entry.page === name)?.page ?? "missing"
}

/**
 * The page a path of this origin opens, as the frontend's routes serve it:
 * `/` is the start page and `/send` is `send.html`. Undefined for a path
 * that is no page, which the browser then asks the frontend for.
 */
export function pageAt(pathname: string): Exclude<Page, "missing"> | undefined {
  const path = pathname.replace(/\/+$/, "") || "/"
  for (const { page, file } of PAGES) {
    if (page === "missing") continue
    const route = file === "index.html" ? "/" : `/${file.replace(/\.html$/, "")}`
    if (path === route) return page
  }
  return undefined
}

/** A page's title, as its prerendered file has it. */
export function titleOf(page: Page): string {
  return PAGES.find((entry) => entry.page === page)?.title ?? "B3Wallet"
}
