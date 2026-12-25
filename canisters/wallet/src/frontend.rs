//! The wallet's frontend canister (decision 0018): the IC's certified-assets
//! canister, on an origin of its own, controlled by the wallet and nothing
//! else. It serves the full UI, whose members read and propose and never
//! approve. The wallet lets a principal upload files there, and puts the
//! release's default UI back by installing the canister again, which drops
//! every uploader and every file, `.well-known` ones included.
//!
//! The canister is certified-assets 0.4.3, the latest of the 0.4 series that
//! the icp-cli recipe `@dfinity/static-site@v0.4.3` pins with its sync plugin.

use crate::calls::{self, CallFailure};
use candid::{CandidType, Principal};
use serde::Deserialize;
use serde_bytes::ByteBuf;
use sha2::{Digest, Sha256};

/// `canister-release.wasm.gz` of dfinity/certified-assets v0.4.3; a test pins
/// its SHA-256, the one the release and its recipe publish.
pub const ASSETS_WASM: &[u8] = include_bytes!("../assets-canister/certified-assets-0.4.3.wasm.gz");
pub const ASSETS_WASM_SHA256: &str =
    "6eb732ce269c9ea5f1fdefb6011be68d4e332464df4a05bfed3b211aed1f4026";

/// The release's default UI: `ui/`'s build, which CI checks is these files.
/// The build writes the list too, since it names the files it splits its
/// script into by their contents (decision 0020): each entry is a path, the
/// file's bytes and its content type.
pub const DEFAULT_UI: &[(&str, &[u8], &str)] = &include!("../frontend/files.rs");

/// The most uploaders at once.
pub const MAX_UPLOADERS: usize = 4;

/// The bytes the wallet sends in one `upload_chunks` call, well below the
/// 2 MiB of a message between subnets.
const MAX_BATCH: usize = 1_500_000;

#[derive(CandidType, Deserialize, Clone, Copy, Debug)]
enum Encoding {
    Identity,
}

#[derive(CandidType, Deserialize)]
struct CreateAssetArguments {
    key: String,
    content_type: String,
    headers: Vec<(String, String)>,
}

#[derive(CandidType, Deserialize)]
struct SetAssetContentArguments {
    key: String,
    encoding: Encoding,
    chunk_ids: Vec<u64>,
    sha256: ByteBuf,
    chunk_sha256: Vec<ByteBuf>,
}

#[derive(CandidType, Deserialize)]
enum RulePattern {
    Exact(String),
    Subtree(String),
}

#[derive(CandidType, Deserialize)]
struct RedirectRule {
    from: RulePattern,
    to: String,
    status: u16,
    headers: Vec<(String, String)>,
}

#[derive(CandidType, Deserialize)]
struct SetRedirectRulesArguments {
    rules: Vec<RedirectRule>,
}

#[derive(CandidType, Deserialize)]
enum Operation {
    CreateAsset(CreateAssetArguments),
    SetAssetContent(SetAssetContentArguments),
    SetRedirectRules(SetRedirectRulesArguments),
}

/// The default UI's routes: each page at its clean URL, `/` for the start
/// page, as icp-cli's sync would set them, and the 404 page with status 404
/// for any other path. A rule that serves a file sends that file's headers.
fn routes() -> Vec<RedirectRule> {
    let mut rules: Vec<RedirectRule> = DEFAULT_UI
        .iter()
        .filter_map(|(key, _, _)| key.strip_suffix(".html"))
        .filter(|page| *page != "/404")
        .map(|page| RedirectRule {
            from: RulePattern::Exact(if page == "/index" { "/" } else { page }.to_string()),
            to: format!("{page}.html"),
            status: 200,
            headers: Vec::new(),
        })
        .collect();
    rules.push(RedirectRule {
        from: RulePattern::Subtree("/".to_string()),
        to: "/404.html".to_string(),
        status: 404,
        headers: Vec::new(),
    });
    rules
}

#[derive(CandidType, Deserialize)]
enum StartSyncResult {
    Started {
        session_id: u64,
    },
    Busy {
        owner: Principal,
        idle_for_secs: u64,
    },
}

#[derive(CandidType, Deserialize)]
struct UploadChunksArguments {
    session_id: u64,
    chunks: Vec<ByteBuf>,
}

#[derive(CandidType, Deserialize)]
struct ExecuteOperationsArguments {
    session_id: u64,
    operations: Vec<Operation>,
    is_final: bool,
}

#[derive(CandidType, Deserialize)]
enum InstallMode {
    #[serde(rename = "reinstall")]
    Reinstall,
}

#[derive(CandidType)]
struct InstallCodeArgs {
    mode: InstallMode,
    canister_id: Principal,
    wasm_module: ByteBuf,
    arg: ByteBuf,
}

const WHO: &str = "the frontend canister";

/// Lets `uploader` sync files to the frontend. Only a controller may.
pub async fn authorize(frontend: Principal, uploader: Principal) -> Result<(), String> {
    calls::call::<()>(frontend, WHO, "authorize", uploader, 0)
        .await
        .map_err(calls::reason)
}

/// Installs the frontend again with the certified-assets canister. The
/// install drops every file, rule, header and uploader; `sync_default_ui`
/// then writes the default UI's files with the wallet's security headers.
pub async fn reinstall(frontend: Principal) -> Result<(), String> {
    let install = InstallCodeArgs {
        mode: InstallMode::Reinstall,
        canister_id: frontend,
        wasm_module: ByteBuf::from(ASSETS_WASM.to_vec()),
        // No argument: no governance and no uploader.
        arg: ByteBuf::from(candid::encode_args(()).expect("no arguments encode")),
    };
    calls::call::<()>(
        Principal::management_canister(),
        "the management canister",
        "install_code",
        install,
        0,
    )
    .await
    .map_err(calls::reason)
}

/// Writes the release's default UI to a frontend installed afresh.
pub async fn sync_default_ui(frontend: Principal) -> Result<(), String> {
    let session_id = match calls::call_without_args::<StartSyncResult>(frontend, WHO, "start_sync")
        .await
        .map_err(calls::reason)?
    {
        StartSyncResult::Started { session_id } => session_id,
        StartSyncResult::Busy { owner, .. } => {
            return Err(format!("{owner} holds the frontend's sync"));
        }
    };
    let mut operations = Vec::new();
    let mut batch: Vec<(&str, &[u8])> = Vec::new();
    let mut batch_bytes = 0;
    let mut pending = DEFAULT_UI.iter().peekable();
    while let Some((key, body, content_type)) = pending.next() {
        operations.push(Operation::CreateAsset(CreateAssetArguments {
            key: key.to_string(),
            content_type: content_type.to_string(),
            headers: crate::http::frontend_headers(),
        }));
        batch.push((key, body));
        batch_bytes += body.len();
        let next_fits = pending
            .peek()
            .is_some_and(|(_, next, _)| batch_bytes + next.len() <= MAX_BATCH);
        if !next_fits {
            upload(frontend, session_id, &batch, &mut operations).await?;
            batch.clear();
            batch_bytes = 0;
        }
    }
    operations.push(Operation::SetRedirectRules(SetRedirectRulesArguments {
        rules: routes(),
    }));
    calls::call::<Option<ByteBuf>>(
        frontend,
        WHO,
        "execute_operations",
        ExecuteOperationsArguments {
            session_id,
            operations,
            is_final: true,
        },
        0,
    )
    .await
    .map_err(calls::reason)
    .map(drop)
}

/// Stages one batch of files and adds the operation that sets each one's
/// content.
async fn upload(
    frontend: Principal,
    session_id: u64,
    batch: &[(&str, &[u8])],
    operations: &mut Vec<Operation>,
) -> Result<(), String> {
    let ids: Vec<u64> = calls::call(
        frontend,
        WHO,
        "upload_chunks",
        UploadChunksArguments {
            session_id,
            chunks: batch
                .iter()
                .map(|(_, body)| ByteBuf::from(body.to_vec()))
                .collect(),
        },
        0,
    )
    .await
    .map_err(|failure: CallFailure| calls::reason(failure))?;
    if ids.len() != batch.len() {
        return Err("the frontend answered another number of chunk ids".to_string());
    }
    for ((key, body), id) in batch.iter().zip(ids) {
        let sha256 = ByteBuf::from(Sha256::digest(body).to_vec());
        operations.push(Operation::SetAssetContent(SetAssetContentArguments {
            key: key.to_string(),
            encoding: Encoding::Identity,
            chunk_ids: vec![id],
            sha256: sha256.clone(),
            chunk_sha256: vec![sha256],
        }));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_embedded_canister_is_certified_assets_0_4_3() {
        let hash: String = Sha256::digest(ASSETS_WASM)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert_eq!(hash, ASSETS_WASM_SHA256);
    }

    #[test]
    fn every_file_fits_one_batch() {
        for (key, body, content_type) in DEFAULT_UI {
            assert!(body.len() <= MAX_BATCH, "{key}");
            assert!(key.starts_with('/'));
            assert!(!content_type.is_empty(), "{key}");
        }
    }

    /// Every page has its route, the script and styles the pages name are
    /// there, and no two files share a path.
    #[test]
    fn the_default_ui_has_its_pages_its_script_and_no_file_twice() {
        let keys: Vec<&str> = DEFAULT_UI.iter().map(|(key, _, _)| *key).collect();
        for key in ["/index.html", "/404.html", "/app.js", "/app.css"] {
            assert!(keys.contains(&key), "{key}");
        }
        let mut unique = keys.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), keys.len());
        let pages = keys.iter().filter(|key| key.ends_with(".html")).count();
        // Each page but the 404 at its clean URL, and the 404 for the rest.
        assert_eq!(routes().len(), pages);
    }
}
