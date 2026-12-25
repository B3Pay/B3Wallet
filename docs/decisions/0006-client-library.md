# 0006: ic-reactor 4 is the UI's client library

Status: accepted, 2026-10-21. Behrad chose option A. On 4.2.0 since
2026-11-10 (below).

**Decision: the wallet's UI calls the wallet with ic-reactor 4
(`@ic-reactor/core` and `@ic-reactor/react`), pinned to the exact
4.0.0-beta.6 until 4.0.0 ships.**

Whatever the UI bundles ships inside the signed release, so each dependency
is code the release signers vouch for. The UI reads with TanStack Query's
`useQuery(client.queryOptions(...))` and writes with
`useMutation(client.mutationOptions(...))`, over bindings `candid-core-cli
gen` writes from `candid/wallet.did` on every build. Users sign in with
Internet Identity through `@icp-sdk/auth`'s `AuthClient`, which ic-reactor
drives.

| Option | What it is | For | Against |
| --- | --- | --- | --- |
| **A. ic-reactor 4** | `@ic-reactor/core` and `@ic-reactor/react` on TanStack Query, with Internet Identity sign-in | Typed calls from the interface file, cache keys per caller, writes refused after a switch of account, and errors that say whether a write may have run; the wallet also tests 4.0 before its release | A beta, and TanStack Query as an extra dependency |
| B. ic-reactor 3 | The stable 3.13.0 | Stable today | A migration to 4 later |
| C. Plain agent | `@icp-sdk/core` and `@icp-sdk/auth`, with small hooks of the wallet's own | The fewest dependencies | More code of our own to get right |

Every version is exact in `ui/package.json` and `ui/package-lock.json`, so a
release changes a dependency only through a reviewed lockfile change. Moving
from the beta to 4.0.0 is one such change.

## On 4.2.0, since 2026-11-10

The UI and the MCP server moved from 4.0.0-beta.6 to ic-reactor 4.2.0, each
in one lockfile change. From 4.1.0 on, ic-reactor is built on Meant, the new
name of the candid-core pair, and its core pins Meant's schema exactly, so the
pair moved with it:

- `@meantjs/schema` 0.6.0 in place of `@candid-core/schema` 0.4.0, in every
  import of the schema. It is `@candid-core/schema` 0.5.0 under its new name.
- `@meantjs/cli` 0.5.1 in place of `@candid-core/cli` 0.3.0. Its `meant gen`
  writes the bindings on every build of the UI and every install of the MCP
  server, where `candid-core-cli gen` did.
- `@meantjs/consent`, `@meantjs/format` and `@meantjs/profile` at 0.8.0,
  where they were at 0.5.0. 0.8.0 depends on `@meantjs/schema` 0.6.0, so one
  copy of the schema is installed and no `@candid-core` package is. What the
  UI and the server import of them, `@meantjs/consent/terms`,
  `@meantjs/format` and `@meantjs/profile/evm` with every file those import,
  is the same in both versions, byte for byte.

Of ic-reactor's changes since beta.6, these reach the pages: a sign-out, an
expired session or a switch of account removes the previous member's reads
from the client's cache before any component hears of it, and two sign-ins
started together are one. The others do not apply to the wallet: it names
its canisters by id, serves no `ic_env` cookie, signs with an Internet
Identity session key that asks no prompt per call, and sends no write again
with `resendOf`. ic-reactor's changelog lists them all.

`app.js` grows by 2,674 bytes, to 595,556 of its 600,000-byte budget; the
prerendered pages and `app.css` keep their bytes.
