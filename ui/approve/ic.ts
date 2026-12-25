// The IC's SDK, as the wallet's own approve page loads it (decision 0018):
// canisters/wallet/pages/ic.js. The page itself, approve.js, is written as
// it ships and imports these names from ./ic.js.
export { Actor, AnonymousIdentity, HttpAgent } from "@icp-sdk/core/agent"
export { IDL } from "@icp-sdk/core/candid"
export { Ed25519KeyIdentity, WebAuthnIdentity } from "@icp-sdk/core/identity"
export { Principal } from "@icp-sdk/core/principal"
