#!/usr/bin/env bash
# Puts a wallet of this checkout on mainnet for you to try, without the factory
# or a release channel, on a subnet you choose, such as the SEV-SNP subnet
# re2t4-faa75-v3vhk-kdmdr-uyrkl-aik2l-ixd6u-p3fyr-zlfkc-6c5af-zae:
#
#   scripts/try-mainnet.sh install [--subnet SUBNET] [--cycles CYCLES]
#       creates the wallet's canister with 3T cycles (or CYCLES) and its
#       frontend canister with 1T (or --frontend-cycles), from your icp-cli
#       identity's cycles ledger account, hands the frontend to the wallet,
#       installs the wallet, and prints its claim link, for you to claim it
#       with a passkey on the wallet's own page
#   scripts/try-mainnet.sh upgrade [--passkey-claim [--no-snapshot]]
#       installs this checkout over the wallet, which keeps its state. A
#       wallet from before decision 0018 gets its frontend canister here.
#       With --passkey-claim it also takes a snapshot of the wallet first,
#       once, and opens a claim for one more owner, by a passkey, for 23 hours: a
#       wallet claimed with Internet Identity needs it, since this release's
#       page signs only with passkeys and no page signs as its old owner.
#       --no-snapshot leaves the snapshot out, for a wallet that holds nothing
#       worth going back to: restore then has nothing to put back
#   scripts/try-mainnet.sh restore
#       puts the wallet back as the last snapshot holds it: the code and the
#       state from before upgrade --passkey-claim
#   scripts/try-mainnet.sh link
#       prints the claim link again
#
# The wallet's page, https://<wallet>.icp0.io, approves and rejects with a
# passkey; the frontend, https://<frontend>.icp0.io, is the full UI, where
# you sign in with Internet Identity and ask to join as an operator.
#
# Unlike a wallet from the factory, this one stays controlled by your icp-cli
# identity, not by itself: you can upgrade it in place, or stop and delete it
# to get its cycles back, and its settings page shows you as its controller.
# It trusts only a release signer key made here, which signs nothing, so it
# never upgrades itself. It holds real ICP and Bitcoin: keep to small amounts.
#
# -e ENVIRONMENT runs it elsewhere, such as -e local on icp-cli's local
# network.
#
# Needs icp-cli, Node, curl, the Rust toolchain of rust-toolchain.toml, and a
# clang that compiles to WebAssembly (on a Mac, Homebrew's LLVM).
set -euo pipefail
cd "$(dirname "$0")/.."

usage() {
  echo "usage: $0 install [--subnet SUBNET] [--cycles CYCLES] [--frontend-cycles CYCLES] [-e ENVIRONMENT]" >&2
  echo "       $0 upgrade [--passkey-claim [--no-snapshot]] [--frontend-cycles CYCLES] [-e ENVIRONMENT]" >&2
  echo "       $0 restore [-e ENVIRONMENT]" >&2
  echo "       $0 link [-e ENVIRONMENT]" >&2
  exit 2
}
command=${1:-}
case $command in
  install | upgrade | restore | link) shift ;;
  *) usage ;;
esac
env=ic subnet= cycles=3t frontend_cycles=1t passkey_claim= snapshot=1
while [ $# -gt 0 ]; do
  case $1 in
    -e) env=${2:-}; [ -n "$env" ] || usage; shift 2 ;;
    --subnet) [ "$command" = install ] && [ -n "${2:-}" ] || usage; subnet=$2; shift 2 ;;
    --cycles) [ "$command" = install ] && [ -n "${2:-}" ] || usage; cycles=$2; shift 2 ;;
    --frontend-cycles)
      { [ "$command" = install ] || [ "$command" = upgrade ]; } && [ -n "${2:-}" ] || usage
      frontend_cycles=$2; shift 2 ;;
    --passkey-claim) [ "$command" = upgrade ] || usage; passkey_claim=1; shift ;;
    --no-snapshot) [ "$command" = upgrade ] || usage; snapshot=; shift ;;
    *) usage ;;
  esac
done
[ -n "$snapshot" ] || [ -n "$passkey_claim" ] || usage
net=(-e "$env")
state=.icp/try-mainnet/$env
target=target/wasm32-unknown-unknown/release

missing=()
need() { command -v "$1" >/dev/null 2>&1 || missing+=("  $1: $2"); }
need icp "npm install -g @icp-sdk/icp-cli"
need node "https://nodejs.org"
need cargo "https://rustup.rs"
need curl "your system's package manager"
# secp256k1's C code, under the bitcoin crate, needs a clang that compiles to
# WebAssembly and an ar that archives what it compiles. Apple's ar writes an
# empty archive of Wasm objects, even where Apple's clang compiles them, so on
# a Mac the build uses Homebrew's LLVM for both, as scripts/try-local.sh does.
compiles_wasm() { echo 'int x;' | "$1" --target=wasm32-unknown-unknown -x c -c - -o /dev/null 2>/dev/null; }
if [ -z "${CC_wasm32_unknown_unknown:-}" ] && { [ "$(uname)" = Darwin ] || ! compiles_wasm clang; }; then
  llvm=$(brew --prefix llvm 2>/dev/null)/bin || llvm=
  if [ -n "$llvm" ] && compiles_wasm "$llvm/clang"; then
    export CC_wasm32_unknown_unknown=$llvm/clang AR_wasm32_unknown_unknown=$llvm/llvm-ar
  else
    missing+=("  a clang and an ar that build WebAssembly (Apple's cannot): brew install llvm")
  fi
elif ! compiles_wasm "${CC_wasm32_unknown_unknown:-clang}"; then
  missing+=("  a clang that compiles to WebAssembly: brew install llvm")
fi
if [ ${#missing[@]} -gt 0 ]; then
  echo "Install these first:" >&2
  printf '%s\n' "${missing[@]}" >&2
  exit 1
fi

me=$(icp identity principal)
if [ "$me" = 2vxsx-fae ]; then
  echo "The anonymous identity cannot pay for or control a wallet. Make another one the default:" >&2
  echo "  icp identity new me && icp identity default me" >&2
  exit 1
fi
if [ "$env" = local ]; then
  page_of() { echo "http://$1.localhost:8000"; }
  icp network status >/dev/null 2>&1 || icp network start -d
else
  page_of() { echo "https://$1.icp0.io"; }
fi

# Ed25519 keys, as scripts/try-local.sh makes them: `new` writes a key and
# prints its public key, `sign` prints a signature, both as Candid blob text,
# and `seed` prints the key as a claim link's fragment holds it.
ed25519() {
  node -e '
    const crypto = require("crypto"), fs = require("fs");
    const [command, pem, message] = process.argv.slice(1);
    const blob = (bytes) => [...bytes].map((b) => "\\" + b.toString(16).padStart(2, "0")).join("");
    if (command === "new") {
      const { privateKey } = crypto.generateKeyPairSync("ed25519");
      fs.writeFileSync(pem, privateKey.export({ format: "pem", type: "pkcs8" }), { mode: 0o600 });
    }
    const key = crypto.createPrivateKey(fs.readFileSync(pem));
    console.log(command === "sign"
      ? blob(crypto.sign(null, Buffer.from(message), key))
      : command === "seed"
      ? key.export({ format: "der", type: "pkcs8" }).subarray(-32).toString("base64url")
      : blob(crypto.createPublicKey(key).export({ format: "der", type: "spki" }).subarray(-32)));
  ' "$@"
}

# The subnet a canister runs on, as the IC's public API reports it, or nothing
# while the API does not list the canister: it answers 404 for a new one for
# some minutes.
subnet_of() {
  { curl -sSf --max-time 10 "https://ic-api.internetcomputer.org/api/v3/canisters/$1" 2>/dev/null || true; } |
    node -e '
      let text = "";
      process.stdin.on("data", (d) => (text += d)).on("end", () => {
        try { console.log(JSON.parse(text).subnet_id ?? ""); } catch { console.log(""); }
      });'
}

# The link of the claim that is open: the one for one more owner, if an
# upgrade opened it, else the first.
claim_link() {
  local pem=$state/claim.pem
  [ ! -e "$state/owner-claim.pem" ] || pem=$state/owner-claim.pem
  echo "$(page_of "$1")/claim#$(ed25519 seed "$pem")"
}

if [ "$command" = link ]; then
  if [ ! -e "$state/wallet" ] || [ ! -e "$state/claim.pem" ]; then
    echo "No wallet yet: run $0 install first." >&2
    exit 1
  fi
  claim_link "$(cat "$state/wallet")"
  exit 0
fi

build() {
  echo "Building the wallet"
  cargo build -q -p wallet --target wasm32-unknown-unknown --release --locked
}

# The wallet's frontend canister (decision 0018), made once: a canister
# that only the wallet controls. The wallet installs the IC's certified-assets
# canister there and puts its release's UI on it. Its status is public, since
# icp-cli reads a canister's status before it uploads, which an uploader
# that is no controller could not do otherwise.
make_frontend() {
  local wallet=$1 on=()
  if [ ! -e "$state/frontend" ]; then
    [ -z "$subnet" ] || on=(--subnet "$subnet")
    echo "Creating the frontend canister with $frontend_cycles cycles from $me's cycles ledger account"
    icp canister create --detached -q --cycles "$frontend_cycles" "${on[@]}" "${net[@]}" >"$state/frontend.new"
    mv "$state/frontend.new" "$state/frontend"
  fi
  frontend=$(cat "$state/frontend")
  # Until the wallet alone controls it, this identity still does.
  if icp canister settings show "$frontend" "${net[@]}" 2>/dev/null | grep -q "$me"; then
    icp canister settings update "$frontend" --status-visibility public "${net[@]}" >/dev/null ||
      echo "The frontend's status stays private here: an uploader's icp sync will need a controller." >&2
    icp canister settings update "$frontend" --remove-all-controllers --add-controller "$wallet" --force \
      "${net[@]}" >/dev/null
    echo "Frontend $frontend is controlled by the wallet alone"
  fi
}

# How to reach both pages, and what to do there.
pages() {
  local wallet=$1 frontend=$2
  cat <<PAGES
The wallet's page, where a passkey approves and rejects:

  $(page_of "$wallet")/

The frontend, the full UI. The wallet puts this release's UI there a minute
after this, unless an uploader was let onto it: then its files stay until an
owner approves the default UI back. Sign in there with Internet Identity and
ask to join as an operator, then approve that request on the wallet's page
once its join code is the one you see:

  $(page_of "$frontend")/

docs/try-passkeys.md has the steps from there. An uploader's icp sync needs
the frontend's id in this project first:

  icp canister link frontend $frontend -e $env
PAGES
}

if [ "$command" = restore ]; then
  if [ ! -e "$state/wallet" ] || [ ! -e "$state/snapshot" ]; then
    echo "No snapshot: upgrade --passkey-claim takes one." >&2
    exit 1
  fi
  wallet=$(cat "$state/wallet")
  icp canister stop "$wallet" "${net[@]}" >/dev/null
  icp canister snapshot restore "$wallet" "$(cat "$state/snapshot")" "${net[@]}" >/dev/null
  icp canister start "$wallet" "${net[@]}" >/dev/null
  rm -f "$state/owner-claim.pem"
  echo "Wallet $wallet is as snapshot $(cat "$state/snapshot") holds it: $(page_of "$wallet")/"
  echo "What its accounts hold is on their ledgers, not in the snapshot: a transfer sent since stays sent."
  exit 0
fi

if [ "$command" = upgrade ]; then
  if [ ! -e "$state/wallet" ]; then
    echo "No wallet yet: run $0 install first." >&2
    exit 1
  fi
  wallet=$(cat "$state/wallet")
  if [ -n "$passkey_claim" ] && [ -n "$snapshot" ] && ! icp canister snapshot create --help >/dev/null 2>&1; then
    echo "This icp-cli takes no snapshots, the way back from this upgrade: update it first." >&2
    exit 1
  fi
  build
  if [ -n "$passkey_claim" ] && [ -n "$snapshot" ]; then
    # The way back: the wallet as it was before its first such upgrade, code
    # and state. A later one keeps that snapshot, which a new one would
    # replace with this release's wallet.
    if [ -e "$state/snapshot" ]; then
      echo "Keeping snapshot $(cat "$state/snapshot") of the wallet, taken before an earlier upgrade"
    else
      echo "Taking a snapshot of the wallet, which stops it for a moment"
      icp canister stop "$wallet" "${net[@]}" >/dev/null
      icp canister snapshot create "$wallet" -q "${net[@]}" >"$state/snapshot.new" || {
        icp canister start "$wallet" "${net[@]}" >/dev/null
        echo "No snapshot was taken, so nothing was upgraded." >&2
        exit 1
      }
      mv "$state/snapshot.new" "$state/snapshot"
      icp canister start "$wallet" "${net[@]}" >/dev/null
    fi
  fi
  # The frontend goes where the wallet runs, when the IC's API names its subnet.
  [ "$env" = local ] || [ -e "$state/frontend" ] || subnet=$(subnet_of "$wallet")
  make_frontend "$wallet"
  owner_claim=null
  if [ -n "$passkey_claim" ]; then
    # A claim stays open for at most a day, by the wallet's clock.
    expires=$(($(date +%s) + 23 * 60 * 60))000000000
    owner_claim="opt record {
      public_key = blob \"$(ed25519 new "$state/owner-claim.pem")\";
      expires_at_ns = $expires : nat64;
    }"
  fi
  icp canister install "$wallet" --mode upgrade --yes --wasm "$target/wallet.wasm" "${net[@]}" \
    --args "(variant { Upgrade = opt record {
      bitcoin_network = null;
      frontend = opt principal \"$frontend\";
      owner_claim = $owner_claim;
    } })" >/dev/null
  echo
  echo "Wallet $wallet runs this checkout now."
  if [ -n "$passkey_claim" ]; then
    cat <<CLAIM
Open this link within 23 hours and make a passkey: it becomes an owner of the
wallet, beside the owners it has, and approves on the wallet's page from then
on. The link holds the claim key, so whoever opens it first becomes an owner.

  $(claim_link "$wallet")

CLAIM
    if [ -e "$state/snapshot" ]; then
      echo "$0 restore puts the wallet back as it was before this upgrade, from"
      echo "snapshot $(cat "$state/snapshot")."
    else
      echo "No snapshot was taken: the wallet stays on this release."
    fi
    echo
  fi
  pages "$wallet" "$frontend"
  exit 0
fi

if [ -e "$state/wallet" ]; then
  echo "Wallet $(cat "$state/wallet") is installed already: $0 upgrade installs this checkout over it." >&2
  echo "To pay for another one, remove $state first." >&2
  exit 1
fi
build
mkdir -p "$state"
on_subnet=()
[ -z "$subnet" ] || on_subnet=(--subnet "$subnet")
echo "Creating the canister with $cycles cycles from $me's cycles ledger account"
wallet=$(icp canister create --detached -q --cycles "$cycles" "${on_subnet[@]}" "${net[@]}")
echo "$wallet" >"$state/wallet"
make_frontend "$wallet"
# The claim key's private half lives only in the claim link's fragment.
expires=$(($(date +%s) + 24 * 60 * 60))000000000
icp canister install "$wallet" --wasm "$target/wallet.wasm" "${net[@]}" --args "(variant { Init = record {
  claim_public_key = blob \"$(ed25519 new "$state/claim.pem")\";
  claim_expires_at_ns = $expires : nat64;
  release_channel = principal \"ryjl3-tyaaa-aaaaa-aaaba-cai\";
  release_signers = vec { blob \"$(ed25519 new "$state/release.pem")\" };
  release_threshold = 1 : nat8;
  factory = null;
  bitcoin_network = $([ "$env" = local ] && echo 'opt variant { Regtest }' || echo null);
  frontend = opt principal \"$frontend\";
} })" >/dev/null
if [ -n "$subnet" ] && [ "$env" != local ]; then
  echo "Checking its subnet on ic-api.internetcomputer.org, which can take a few minutes to list it"
  landed= deadline=$((SECONDS + 300))
  while :; do
    landed=$(subnet_of "$wallet")
    [ -z "$landed" ] && [ $SECONDS -lt "$deadline" ] || break
    sleep 15
  done
  if [ -n "$landed" ] && [ "$landed" != "$subnet" ]; then
    echo "Wallet $wallet runs on subnet $landed, not $subnet. To get its cycles back:" >&2
    echo "  icp canister stop $wallet -e $env && icp canister delete $wallet -e $env" >&2
    exit 1
  fi
  if [ -z "$landed" ]; then
    echo "The IC API does not list $wallet yet. Check its subnet later with:" >&2
    echo "  curl -s https://ic-api.internetcomputer.org/api/v3/canisters/$wallet" >&2
    subnet=
  fi
fi
cat <<DONE

Wallet $wallet is installed${subnet:+ on subnet $subnet}, controlled by your
icp-cli identity $me. Open its claim link within 24 hours and make a passkey
for the wallet's address: that passkey is the wallet's first owner.

  $(claim_link "$wallet")

$0 link prints it again.

The link holds the claim key, so whoever opens it first owns the wallet.

$(pages "$wallet" "$frontend")

To get the wallet's cycles back once you are done with it (the frontend's
stay with it, since only the wallet controls it):

  icp canister stop $wallet -e $env && icp canister delete $wallet -e $env
DONE
