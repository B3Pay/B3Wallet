//! The wallet's pages, as decision 0001 says: files embedded in the release
//! with `include_bytes!`, certified in `init` and `post_upgrade`, and served
//! by `http_request`. Every response for a path, the 404 included, carries a
//! certificate and the security headers below.

use crate::HttpResponse;
use ic_asset_certification::{Asset, AssetConfig, AssetFallbackConfig, AssetRouter};
use ic_http_certification::{HttpRequest, StatusCode};
use serde_bytes::ByteBuf;
use std::cell::RefCell;

/// The Content-Security-Policy of every page. Nothing is allowed unless named:
/// scripts, styles, images and fonts come only from the wallet's own origin,
/// calls go only to it and to the IC API hosts the agent uses, and nothing may
/// frame the wallet, be framed by it, post a form or change its base URL.
/// Trusted Types are required and no policy may make them, so a browser that
/// enforces them refuses every string written as markup or script, and every
/// `javascript:` URL.
pub const CONTENT_SECURITY_POLICY: &str = "default-src 'none'; \
    script-src 'self'; \
    style-src 'self'; \
    img-src 'self' data:; \
    font-src 'self'; \
    connect-src 'self' https://icp-api.io https://icp0.io; \
    frame-src 'none'; \
    frame-ancestors 'none'; \
    object-src 'none'; \
    base-uri 'none'; \
    form-action 'none'; \
    require-trusted-types-for 'script'; \
    trusted-types 'none'; \
    upgrade-insecure-requests";

// The wallet's own page (decision 0018): written as they ship, except ic.js,
// the IC's SDK, which `ui/` bundles (`npm run build`); CI checks it is that
// build's output. The full UI is on the frontend canister.
const APPROVE_HTML: &[u8] = include_bytes!("../pages/approve.html");
const APPROVE_JS: &[u8] = include_bytes!("../pages/approve.js");
const APPROVE_CSS: &[u8] = include_bytes!("../pages/approve.css");
const IC_JS: &[u8] = include_bytes!("../pages/ic.js");
const NOT_FOUND_HTML: &[u8] = include_bytes!("../pages/404.html");
const HTML: &str = "text/html; charset=utf-8";
const JAVASCRIPT: &str = "text/javascript; charset=utf-8";
const CSS: &str = "text/css; charset=utf-8";

/// The Content-Security-Policy of the default UI on the wallet's frontend
/// (decision 0020): the wallet's own, with two things more. `connect-src`
/// names `https://api.anthropic.com`, so the assistant's page can send a
/// conversation there with the key its member pasted; and `script-src` has
/// `'wasm-unsafe-eval'`, so the page can run the Candid compiler it fetches
/// from its own origin. `'wasm-unsafe-eval'` lets WebAssembly compile and
/// nothing else: `eval` and the Function constructor stay refused. The
/// wallet's own page, where owners approve, keeps the policy above.
pub const FRONTEND_CONTENT_SECURITY_POLICY: &str = "default-src 'none'; \
    script-src 'self' 'wasm-unsafe-eval'; \
    style-src 'self'; \
    img-src 'self' data:; \
    font-src 'self'; \
    connect-src 'self' https://icp-api.io https://icp0.io https://api.anthropic.com; \
    frame-src 'none'; \
    frame-ancestors 'none'; \
    object-src 'none'; \
    base-uri 'none'; \
    form-action 'none'; \
    require-trusted-types-for 'script'; \
    trusted-types 'none'; \
    upgrade-insecure-requests";

/// Served and certified with every page, so a replica can neither drop nor
/// change them.
pub fn security_headers() -> Vec<(String, String)> {
    headers_with(CONTENT_SECURITY_POLICY)
}

/// The headers of the default UI's files on the frontend: the same, with the
/// frontend's policy.
pub fn frontend_headers() -> Vec<(String, String)> {
    headers_with(FRONTEND_CONTENT_SECURITY_POLICY)
}

fn headers_with(policy: &str) -> Vec<(String, String)> {
    [
        ("content-security-policy", policy),
        ("x-content-type-options", "nosniff"),
        ("x-frame-options", "DENY"),
        ("referrer-policy", "no-referrer"),
        (
            "strict-transport-security",
            "max-age=31536000; includeSubDomains",
        ),
        // Pages change only with a release; revalidate them on every visit.
        ("cache-control", "no-cache"),
    ]
    .into_iter()
    .map(|(name, value)| (name.to_string(), value.to_string()))
    .collect()
}

thread_local! {
    static ROUTER: RefCell<AssetRouter<'static>> = RefCell::new(AssetRouter::default());
}

/// The embedded files, certified: the approve page at `/`, `/approvals` and
/// `/claim` (and `/approve.html`), its script, styles and SDK, and any other
/// path, `/.well-known/` ones included, is the 404 page with status 404.
fn router() -> AssetRouter<'static> {
    let files: [(&str, &[u8], &str, &[&str]); 5] = [
        (
            "approve.html",
            APPROVE_HTML,
            HTML,
            &["/", "/approvals", "/claim"],
        ),
        ("approve.js", APPROVE_JS, JAVASCRIPT, &[]),
        ("approve.css", APPROVE_CSS, CSS, &[]),
        ("ic.js", IC_JS, JAVASCRIPT, &[]),
        ("404.html", NOT_FOUND_HTML, HTML, &[]),
    ];
    let assets = files.map(|(path, body, _, _)| Asset::new(path, body));
    let configs = files.map(|(path, _, content_type, aliases)| AssetConfig::File {
        path: path.to_string(),
        content_type: Some(content_type.to_string()),
        headers: security_headers(),
        fallback_for: match path {
            "404.html" => vec![AssetFallbackConfig {
                scope: "/".to_string(),
                status_code: Some(StatusCode::NOT_FOUND),
            }],
            _ => vec![],
        },
        aliased_by: aliases.iter().map(|alias| alias.to_string()).collect(),
        encodings: vec![],
    });
    let mut router = AssetRouter::default();
    router
        .certify_assets(assets, configs)
        .expect("the embedded pages certify");
    router
}

/// Certifies the embedded pages and sets the canister's certified data to
/// their root hash. `init` and `post_upgrade` call it, because the heap and
/// the certified data both start empty after an install or an upgrade.
pub fn certify() {
    let router = router();
    ic_cdk::api::certified_data_set(router.root_hash());
    ROUTER.with_borrow_mut(|current| *current = router);
}

/// The certified response for `request`, given the data certificate of this
/// query. A URL that cannot be read gets a 400 without a certificate, which
/// the gateway refuses to show; there is no page it could be certified for.
pub fn serve(data_certificate: &[u8], request: &HttpRequest) -> HttpResponse {
    ROUTER.with_borrow(
        |router| match router.serve_asset(data_certificate, request) {
            Ok(response) => HttpResponse {
                status_code: response.status_code().as_u16(),
                headers: response.headers().to_vec(),
                body: ByteBuf::from(response.body()),
            },
            Err(error) => HttpResponse {
                status_code: StatusCode::BAD_REQUEST.as_u16(),
                headers: security_headers(),
                body: ByteBuf::from(format!("cannot serve {}: {error}", request.url())),
            },
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get(url: &str) -> HttpResponse {
        ROUTER.with_borrow_mut(|current| *current = router());
        serve(&[], &HttpRequest::get(url).build())
    }

    fn header<'a>(response: &'a HttpResponse, name: &str) -> Option<&'a str> {
        response
            .headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    #[test]
    fn the_approve_page_answers_at_the_root_the_approvals_and_the_claim() {
        for url in [
            "/",
            "/approve.html",
            "/approvals",
            "/claim",
            "/?from=link",
            "/#4",
            "https://wallet.icp0.io/",
        ] {
            let response = get(url);
            assert_eq!(response.status_code, 200, "{url}");
            assert_eq!(response.body.as_slice(), APPROVE_HTML, "{url}");
            assert_eq!(header(&response, "content-type"), Some(HTML), "{url}");
        }
        for (url, body, content_type) in [
            ("/approve.js", APPROVE_JS, JAVASCRIPT),
            ("/approve.css", APPROVE_CSS, CSS),
            ("/ic.js", IC_JS, JAVASCRIPT),
        ] {
            let response = get(url);
            assert_eq!(response.status_code, 200, "{url}");
            assert_eq!(response.body.as_slice(), body, "{url}");
            assert_eq!(
                header(&response, "content-type"),
                Some(content_type),
                "{url}"
            );
        }
    }

    /// Safety rule 7 of decision 0018: the wallet never serves a file that
    /// would lend its passkeys or its members' principals to another origin
    /// or app. `webauthn` lists the origins that may use its passkeys (related
    /// origin requests), `ii-alternative-origins` the origins that may sign in
    /// with Internet Identity as it, `apple-app-site-association` and
    /// `assetlinks.json` the native apps that may use its passkeys, and
    /// `ic-domains` the custom domains a gateway would serve it under.
    #[test]
    fn the_wallet_lends_its_passkeys_and_principals_to_no_other_origin() {
        for url in [
            "/.well-known/webauthn",
            "/.well-known/ii-alternative-origins",
            "/.well-known/apple-app-site-association",
            "/apple-app-site-association",
            "/.well-known/assetlinks.json",
            "/.well-known/ic-domains",
            "/.well-known/webauthn?x=1",
            "/.well-known/",
        ] {
            let response = get(url);
            assert_eq!(response.status_code, 404, "{url}");
            assert_eq!(response.body.as_slice(), NOT_FOUND_HTML, "{url}");
        }
    }

    /// The full UI moved to the frontend canister; its pages are gone from
    /// the wallet.
    #[test]
    fn any_other_path_is_the_404_page() {
        for url in [
            "/claims",
            "/claim/",
            "/send",
            "/receive",
            "/account",
            "/settings",
            "/members",
            "/notifications",
            "/app.js",
            "/app.css",
            "/index.html",
            "/a/b/c.js",
            "/404",
        ] {
            let response = get(url);
            assert_eq!(response.status_code, 404, "{url}");
            assert_eq!(response.body.as_slice(), NOT_FOUND_HTML, "{url}");
        }
    }

    /// The mainnet gate asks the HTTP gateway for these paths once it has
    /// paid for a release channel, a factory and a wallet, and stops at the
    /// first that is not a 200 (`check_pages` in `scripts/mainnet-gate.sh`).
    /// It still asked for the full UI's pages after they had moved to the
    /// frontend canister, and a local rehearsal stopped at `/index.html`.
    #[test]
    fn the_mainnet_gate_asks_only_for_pages_the_wallet_serves() {
        let script = include_str!("../../../scripts/mainnet-gate.sh");
        let lists: Vec<&str> = script
            .lines()
            .filter_map(|line| {
                line.trim()
                    .strip_prefix("for path in ")?
                    .strip_suffix("; do")
            })
            .collect();
        assert_eq!(lists.len(), 1, "check_pages lists its paths on one line");
        let paths: Vec<&str> = lists[0].split_whitespace().collect();
        assert!(paths.contains(&"/"), "the gate asks for the approve page");
        for path in paths {
            assert_eq!(get(path).status_code, 200, "{path}");
        }
    }

    #[test]
    fn every_response_carries_a_certificate_and_the_security_headers() {
        for url in [
            "/",
            "/approvals",
            "/claim",
            "/approve.js",
            "/approve.css",
            "/ic.js",
            "/nothing-here",
            "/.well-known/webauthn",
        ] {
            let response = get(url);
            assert!(header(&response, "ic-certificate").is_some(), "{url}");
            for (name, value) in security_headers() {
                assert_eq!(
                    header(&response, &name),
                    Some(value.as_str()),
                    "{url}: {name}"
                );
            }
        }
    }

    /// The frontend's policy is the wallet's and two things more, and the
    /// wallet's own page, where owners approve, has neither.
    #[test]
    fn the_frontends_policy_adds_anthropic_and_webassembly_and_nothing_else() {
        assert!(!CONTENT_SECURITY_POLICY.contains("anthropic"));
        assert!(!CONTENT_SECURITY_POLICY.contains("unsafe"));
        let narrowed = FRONTEND_CONTENT_SECURITY_POLICY
            .replace(" 'wasm-unsafe-eval'", "")
            .replace(" https://api.anthropic.com", "");
        assert_eq!(narrowed, CONTENT_SECURITY_POLICY);
        assert_eq!(
            FRONTEND_CONTENT_SECURITY_POLICY.matches("unsafe").count(),
            1
        );
        let policy = |headers: Vec<(String, String)>| {
            headers
                .into_iter()
                .find(|(name, _)| name == "content-security-policy")
                .map(|(_, value)| value)
        };
        assert_eq!(
            policy(security_headers()).as_deref(),
            Some(CONTENT_SECURITY_POLICY)
        );
        assert_eq!(
            policy(frontend_headers()).as_deref(),
            Some(FRONTEND_CONTENT_SECURITY_POLICY)
        );
    }

    #[test]
    fn a_url_that_cannot_be_read_is_a_400_without_a_certificate() {
        let response = get("/%FF");
        assert_eq!(response.status_code, 400);
        assert!(header(&response, "ic-certificate").is_none());
        assert_eq!(
            header(&response, "content-security-policy"),
            Some(CONTENT_SECURITY_POLICY)
        );
    }

    /// The CSP would block them, so a page that has them is broken. Each page
    /// loads its script and styles from the wallet's own origin, and nothing
    /// else, and the script writes no markup.
    #[test]
    fn the_pages_hold_no_inline_script_or_style_and_write_no_markup() {
        const SCRIPT: &str = r#"<script type="module" src="/approve.js"></script>"#;
        const STYLES: &str = r#"<link rel="stylesheet" href="/approve.css">"#;
        for (page, scripts) in [(APPROVE_HTML, 1), (NOT_FOUND_HTML, 0)] {
            let page = std::str::from_utf8(page).unwrap().to_ascii_lowercase();
            assert_eq!(
                page.matches(SCRIPT).count(),
                scripts,
                "a page loads the script once"
            );
            assert_eq!(
                page.matches(STYLES).count(),
                1,
                "a page loads its styles once"
            );
            let page = page.replace(SCRIPT, "");
            for banned in ["<script", "<style", " style=", "javascript:"] {
                assert!(!page.contains(banned), "a page contains {banned:?}");
            }
            // Event handler attributes: ` on` and letters, then `=`.
            let handler = page.match_indices(" on").any(|(at, _)| {
                let rest = &page[at + 3..];
                let name = rest.bytes().take_while(u8::is_ascii_lowercase).count();
                name > 0 && rest[name..].starts_with('=')
            });
            assert!(!handler, "a page has an event handler attribute");
        }
        let script = std::str::from_utf8(APPROVE_JS).unwrap();
        for banned in [
            "innerHTML",
            "outerHTML",
            "insertAdjacentHTML",
            "document.write",
            "eval(",
            "new Function(",
        ] {
            assert!(!script.contains(banned), "approve.js holds {banned:?}");
        }
        assert!(
            script.contains(r#"from "./ic.js""#),
            "approve.js loads the SDK from the wallet's own origin"
        );
    }
}
