// Builds the frontend's default UI into canisters/wallet/frontend, which the
// wallet embeds in its Wasm and puts on its frontend canister (decision
// 0018): app.js and app.css for the browser, the files app.js is split into
// (decision 0020), the Candid compiler, one prerendered HTML file per page,
// and files.rs, the list the wallet embeds them by. It also bundles the IC's
// SDK for the wallet's own approve page into canisters/wallet/pages/ic.js;
// the page's other files are written as they ship. The same sources,
// lockfile, Node and esbuild give the same bytes; CI builds twice in two
// directories and compares them.
//
//   node build.mjs [--out <dir>]   # writes <dir>/frontend and <dir>/pages/ic.js
import { Buffer } from "node:buffer"
import { execFileSync } from "node:child_process"
import { mkdir, readdir, readFile, rm, writeFile } from "node:fs/promises"
import { dirname, join, resolve } from "node:path"
import { fileURLToPath, pathToFileURL } from "node:url"
import { gzipSync } from "node:zlib"
import * as esbuild from "esbuild"

const ui = dirname(fileURLToPath(import.meta.url))
const args = process.argv.slice(2)
const root = resolve(args[0] === "--out" && args[1] ? args[1] : join(ui, "../canisters/wallet"))
const out = join(root, "frontend")

const { engines } = JSON.parse(await readFile(join(ui, "package.json"), "utf8"))
if (process.version !== `v${engines.node}`) {
  throw new Error(`the build is pinned to Node ${engines.node}, and this is ${process.version}`)
}

// The bindings come from the wallet's interface on every build, so the app
// cannot call the wallet with an interface it no longer has; the ledger's
// are of the part of ICRC-1 the app reads.
execFileSync(
  process.execPath,
  [
    join(ui, "node_modules/@meantjs/cli/bin/cli.js"),
    "gen",
    join(ui, "../candid/wallet.did"),
    join(ui, "candid/icrc1.did"),
    "-o",
    join(ui, "src/generated"),
  ],
  { stdio: ["ignore", "ignore", "inherit"] },
)

// The pages are written against React, and ship on Preact: every import of
// React, including ic-reactor's React bindings' and TanStack Query's, is
// preact/compat, which keeps React's semantics (onChange on every keystroke,
// className, portals, useSyncExternalStore) at a tenth of react-dom's size.
// React itself stays installed for its types and as those packages' peer, and
// is never bundled. Decision 0011 has the comparison behind it.
const alias = {
  react: "preact/compat",
  "react-dom": "preact/compat",
  "react-dom/client": "preact/compat/client",
  "react-dom/server": "preact/compat/server",
  "react/jsx-runtime": "preact/compat/jsx-runtime",
  "react/jsx-dev-runtime": "preact/compat/jsx-runtime",
}

const shared = {
  absWorkingDir: ui,
  alias,
  bundle: true,
  charset: "utf8",
  define: { "process.env.NODE_ENV": '"production"' },
  legalComments: "eof",
  logLevel: "warning",
}

// The browser's bundle, written to memory first so a failed build leaves the
// pages as they were. app.js is what every page starts; a page most visits
// never open (the assistant, contracts, canisters) is a file of its own that
// app.js imports when the page is opened, and code two files share is a file
// both import. esbuild names such a file by a hash of its contents, so the
// same sources give the same names.
const browser = await esbuild.build({
  ...shared,
  entryPoints: [
    { in: "src/main.tsx", out: "app" },
    { in: "src/app.css", out: "app" },
  ],
  chunkNames: "[name]-[hash]",
  // The Candid compiler reads its WebAssembly from disk on Node only; in a
  // browser the page hands it the bytes (src/ic/meant.ts).
  external: ["node:fs/promises"],
  format: "esm",
  metafile: true,
  minify: true,
  outdir: out,
  platform: "browser",
  splitting: true,
  target: "es2022",
  write: false,
})

// The packages app.js may hold. Each ships in the signed release, so a
// package that is not listed stops the build until someone has read it and
// listed it; React is never among them (decision 0011).
const PACKAGES = [
  "@dfinity/cbor",
  "@ic-reactor/core",
  "@ic-reactor/react",
  "@icp-sdk/auth",
  "@icp-sdk/core",
  "@icp-sdk/signer",
  "@meantjs/consent",
  "@meantjs/format",
  "@meantjs/profile",
  "@meantjs/schema",
  "@noble/curves",
  "@noble/hashes",
  "@tanstack/query-core",
  "@tanstack/react-query",
  "idb",
  "preact",
  "uqr",
]
// What only a file fetched on demand may hold besides (decision 0020):
// Anthropic's SDK with the packages it imports, for the assistant's page
// alone, and the Candid compiler's JavaScript, for the pages that read a
// canister's interface. A page that opens neither never downloads them.
const LATER_PACKAGES = [
  "@anthropic-ai/sdk",
  "@meantjs/cli",
  "@opentelemetry/api",
  "@stablelib/base64",
  "fast-sha256",
  "standardwebhooks",
]
const outputs = Object.entries(browser.metafile.outputs)
  .filter(([path]) => path.endsWith(".js"))
  .map(([path, output]) => ({ ...output, file: path.split("/").pop() }))
const entry = outputs.find((output) => output.entryPoint === "src/main.tsx")
// What a visit downloads before any page is opened: app.js and every file it
// imports with a plain import, and those they import so.
const first = new Set([entry.file])
for (const file of first) {
  const output = outputs.find((candidate) => candidate.file === file)
  for (const imported of output?.imports ?? []) {
    if (imported.kind === "import-statement" && !imported.external) {
      first.add(imported.path.split("/").pop())
    }
  }
}
const packagesOf = (output) =>
  new Set(
    Object.keys(output.inputs).flatMap(
      (input) => input.match(/.*node_modules\/((?:@[^/]+\/)?[^/]+)\//)?.[1] ?? [],
    ),
  )
for (const output of outputs) {
  const allowed = first.has(output.file) ? PACKAGES : [...PACKAGES, ...LATER_PACKAGES]
  const unlisted = [...packagesOf(output)].filter((name) => !allowed.includes(name))
  if (unlisted.length > 0) {
    throw new Error(
      `${output.file} would bundle ${unlisted.join(", ")}, which build.mjs does not list for it`,
    )
  }
}
// Only api.anthropic.com is another origin the frontend's CSP lets a page
// reach, and only the assistant's page fetches the SDK that calls it: no
// other page's file imports a file that holds it, at once or later.
const reach = (start) => {
  const seen = new Set([start])
  for (const file of seen) {
    const output = outputs.find((candidate) => candidate.file === file)
    for (const imported of output?.imports ?? []) {
      if (!imported.external) seen.add(imported.path.split("/").pop())
    }
  }
  return seen
}
const holdsSdk = (file) =>
  packagesOf(outputs.find((candidate) => candidate.file === file)).has("@anthropic-ai/sdk")
const assistant = outputs.find((output) => output.entryPoint === "src/pages/assistant.tsx")
if (assistant === undefined) throw new Error("the assistant's page is not a file of its own")
for (const output of outputs) {
  if (output.file === entry.file || output.file === assistant.file) continue
  if (reach(assistant.file).has(output.file) && !output.entryPoint?.startsWith("src/pages/")) {
    continue
  }
  const sdk = [...reach(output.file)].filter(holdsSdk)
  if (sdk.length > 0 && output.entryPoint?.startsWith("src/pages/")) {
    throw new Error(`${output.file} would fetch Anthropic's SDK, which is the assistant's alone`)
  }
}

// What no file of the bundle may hold, the packages' code included. The CSP
// refuses eval and the Function constructor, and its Trusted Types refuse
// markup from strings, so code that used them would fail in the browser; the
// build fails first. Preact writes innerHTML only for a dangerouslySetInnerHTML
// prop, which nothing sets.
const REFUSED = [
  "eval(",
  "new Function(",
  "dangerouslySetInnerHTML:",
  "insertAdjacentHTML",
  "outerHTML",
  "document.write",
  "srcdoc",
]
for (const file of browser.outputFiles) {
  const text = Buffer.from(file.contents).toString("utf8")
  const found = REFUSED.filter((code) => text.includes(code))
  if (found.length > 0) {
    throw new Error(`${file.path.slice(out.length + 1)} holds ${found.join(", ")}`)
  }
}

// The same App, rendered in Node to the HTML each page starts from. Its
// packages are bundled too, so the aliases reach the React that ic-reactor's
// and TanStack Query's React packages import, and one Preact renders it all.
const scratch = join(ui, ".build")
await rm(scratch, { recursive: true, force: true })
await esbuild.build({
  ...shared,
  entryPoints: ["src/prerender.tsx"],
  format: "esm",
  outfile: join(scratch, "prerender.mjs"),
  platform: "node",
  target: "node22",
})
const { prerender } = await import(pathToFileURL(join(scratch, "prerender.mjs")).href)
// Each page asks for the files app.js imports at once, beside app.js itself.
const pages = prerender([...first].filter((file) => file !== entry.file).sort())
await rm(scratch, { recursive: true, force: true })

// The Candid compiler's WebAssembly, packed: the pages that read a canister's
// interface fetch it from this origin and unpack it (src/ic/meant.ts). The
// header's byte for the operating system is set to "unknown", so the bytes
// are the same wherever the build runs.
const compiler = gzipSync(
  await readFile(join(ui, "node_modules/@meantjs/cli/wasm/candid_core_wasm_bg.wasm")),
  { level: 9 },
)
compiler[9] = 255

const files = [
  ...browser.outputFiles.map((file) => ({
    file: file.path.slice(out.length + 1),
    bytes: file.contents,
  })),
  ...pages.map(({ file, html }) => ({ file, bytes: Buffer.from(html, "utf8") })),
  { file: "meant.wasm.gz", bytes: compiler },
].sort((a, b) => (a.file < b.file ? -1 : 1))
const expected = [
  "404.html",
  "account.html",
  "app.css",
  "app.js",
  "approvals.html",
  "assistant.html",
  "canisters.html",
  "contracts.html",
  "index.html",
  "meant.wasm.gz",
  "members.html",
  "notifications.html",
  "receive.html",
  "send.html",
  "settings.html",
]
// Besides those, only the files app.js is split into, each named by its
// source and the hash of its contents.
const SPLIT = /^[a-z.]+-[A-Z0-9]{8}\.js$/
const names = files.map(({ file }) => file).filter((file) => !SPLIT.test(file))
if (names.join() !== expected.join()) {
  throw new Error(`the build made ${names.join(", ")}, not ${expected.join(", ")}`)
}

// The most bytes each file may have. A member downloads app.js and the files
// it imports at once on every visit, uncompressed unless the gateway
// compresses them, so they share app.js's budget; a file fetched on demand
// has its own, and the assistant's is Anthropic's SDK. The wallet puts a file
// on its frontend in one message of at most 1,500,000 bytes. Raising a budget
// is a decision for the review of the change that needs it.
const BUDGET = {
  first: 600_000,
  later: 80_000,
  assistant: 420_000,
  "app.css": 48_000,
  "meant.wasm.gz": 620_000,
  page: 20_000,
}
const sizeOf = (file) => files.find((candidate) => candidate.file === file).bytes.length
const firstBytes = [...first].reduce((sum, file) => sum + sizeOf(file), 0)
if (firstBytes > BUDGET.first) {
  throw new Error(
    `app.js and what it imports at once are ${firstBytes} bytes, over their budget of ${BUDGET.first}`,
  )
}
for (const { file, bytes } of files) {
  if (first.has(file)) continue
  const budget = SPLIT.test(file)
    ? file === assistant.file
      ? BUDGET.assistant
      : BUDGET.later
    : (BUDGET[file] ?? BUDGET.page)
  if (bytes.length > budget) {
    throw new Error(`${file} is ${bytes.length} bytes, over its budget of ${budget}`)
  }
}

// files.rs: the list the wallet embeds the UI by (canisters/wallet/src/
// frontend.rs includes it), a path, the file and its content type each.
const TYPES = {
  html: "text/html; charset=utf-8",
  js: "text/javascript; charset=utf-8",
  css: "text/css; charset=utf-8",
  gz: "application/gzip",
}
const listed = files
  .map(({ file }) => {
    const type = TYPES[file.split(".").pop()]
    if (type === undefined) throw new Error(`${file} has no content type`)
    return `    ("/${file}", include_bytes!("${file}") as &[u8], "${type}"),`
  })
  .join("\n")
files.push({
  file: "files.rs",
  bytes: Buffer.from(
    `// Written by ui/build.mjs with the files it names: do not edit.\n[\n${listed}\n]\n`,
    "utf8",
  ),
})

// The approve page's SDK: only the IC's own packages, so the page that
// approves holds no UI framework and no package an uploader's UI shares.
const sdk = await esbuild.build({
  ...shared,
  entryPoints: [{ in: "approve/ic.ts", out: "ic" }],
  format: "esm",
  metafile: true,
  minify: true,
  outdir: join(root, "pages"),
  platform: "browser",
  target: "es2022",
  write: false,
})
const SDK_PACKAGES = ["@dfinity/cbor", "@icp-sdk/core", "@noble/curves", "@noble/hashes"]
const sdkInputs = Object.values(sdk.metafile.outputs).find((output) => output.entryPoint)
const sdkUnlisted = [
  ...new Set(
    Object.keys(sdkInputs?.inputs ?? {}).flatMap(
      (input) => input.match(/.*node_modules\/((?:@[^/]+\/)?[^/]+)\//)?.[1] ?? [],
    ),
  ),
].filter((name) => !SDK_PACKAGES.includes(name))
if (sdkUnlisted.length > 0) {
  throw new Error(`ic.js would bundle ${sdkUnlisted.join(", ")}, which build.mjs does not list`)
}
const [icJs] = sdk.outputFiles
const icText = Buffer.from(icJs.contents).toString("utf8")
const icRefused = REFUSED.filter((code) => icText.includes(code))
if (icRefused.length > 0) throw new Error(`ic.js holds ${icRefused.join(", ")}`)
if (icJs.contents.length > 230_000) {
  throw new Error(`ic.js is ${icJs.contents.length} bytes, over its budget of 230000`)
}

await mkdir(out, { recursive: true })
// A file an earlier build split off under another hash is not part of this one.
for (const old of await readdir(out)) {
  if (!files.some(({ file }) => file === old)) await rm(join(out, old))
}
for (const { file, bytes } of files) {
  await writeFile(join(out, file), bytes)
  console.log(`${file.padEnd(24)} ${String(bytes.length).padStart(8)} bytes`)
}
console.log(`${"at once".padEnd(24)} ${String(firstBytes).padStart(8)} bytes`)
await mkdir(join(root, "pages"), { recursive: true })
await writeFile(join(root, "pages", "ic.js"), icJs.contents)
console.log(`${"ic.js".padEnd(24)} ${String(icJs.contents.length).padStart(8)} bytes`)
