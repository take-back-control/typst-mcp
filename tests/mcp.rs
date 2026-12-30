//! The MCP endpoint over its real transport, with a mock identity provider.
//!
//! Driven with raw JSON-RPC and real RS256 tokens rather than a client library, so the
//! test asserts what actually goes over the wire: the negotiated protocol version, the
//! tool list a model will see, and — the one that matters — that a render comes back
//! with an image block the model can look at.
//!
//! The mock provider serves a real OIDC discovery document and JWKS, and tokens are
//! signed with the key in `tests/fixtures/`. That exercises signature verification,
//! issuer, audience, tenant and scope checks for real, rather than stubbing past them.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::Json;
use axum::routing::get;
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use serde::Serialize;
use typst_mcp::config::Config;
use typst_mcp::server::Server;

const SALT: &str = "0123456789abcdef0123456789abcdef";
const AUDIENCE: &str = "api://typst-mcp";
const DIRECTORY: &str = "test-directory-id";
const KID: &str = "test-key-1";
const API_KEY: &str = "sk_alice_0123456789abcdef0123456789abcdef";

/// The protocol revision these tests speak, matching what the server advertises.
const PROTOCOL: &str = "2026-07-28";

/// The test signing key. Generated for these tests and used nowhere else.
const SIGNING_KEY: &str = include_str!("fixtures/test-signing-key.pem");

/// Its modulus, as the JWKS serves it.
const JWK_N: &str = "59Tsi8qMkutH-wixqmwcx99VjsUVIe5_iclBtDjicEsySKvuO_aaMwrnjvtRV7TyXfi7JYfnS1uxAnWqHlne9pI31r8PjAT1tIGsMlF17IbFY0Oi0Rbb9UXFPV4R0mgxE_-g9rJ3oIWnmffONp8HIMQ0P_J_gpVMOBjjm1z-574H__bzUTWxS-hM12kffKVWjsGTqIYwIYcGLgp-6SWKowa_tkj10z6zQYsMAP5U2JqdpcgPm7EdUXW9Qga7Dicph9SONn7wv4yxCC15-hzdOLx2N_rPMYIgCuQQmwoJmtTSEIpvdnrr82OecDxs2lfM6rmdisEWShUwfcTFz29wPQ";

fn repo(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(rel)
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_secs()
}

/// Claims for a minted token.
#[derive(Serialize)]
struct Claims {
    sub: String,
    iss: String,
    aud: String,
    tid: String,
    scp: String,
    exp: u64,
    nbf: u64,
    iat: u64,
}

/// A stand-in identity provider: discovery plus JWKS, nothing else.
struct MockIdp {
    issuer: String,
    offline: Arc<AtomicBool>,
}

impl MockIdp {
    async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let issuer = format!("http://{addr}");

        let discovery_issuer = issuer.clone();
        let jwks_issuer = issuer.clone();
        let offline = Arc::new(AtomicBool::new(false));
        let discovery_offline = Arc::clone(&offline);
        let jwks_offline = Arc::clone(&offline);
        let app = axum::Router::new()
            .route(
                "/.well-known/openid-configuration",
                get(move || {
                    let issuer = discovery_issuer.clone();
                    let offline = Arc::clone(&discovery_offline);
                    async move {
                        if offline.load(Ordering::SeqCst) {
                            (
                                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                                Json(serde_json::json!({ "error": "offline" })),
                            )
                        } else {
                            (
                                axum::http::StatusCode::OK,
                                Json(serde_json::json!({
                                    "issuer": issuer,
                                    "jwks_uri": format!("{issuer}/keys"),
                                })),
                            )
                        }
                    }
                }),
            )
            .route(
                "/keys",
                get(move || {
                    let _ = &jwks_issuer;
                    let offline = Arc::clone(&jwks_offline);
                    async move {
                        if offline.load(Ordering::SeqCst) {
                            (
                                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                                Json(serde_json::json!({ "error": "offline" })),
                            )
                        } else {
                            (
                                axum::http::StatusCode::OK,
                                Json(serde_json::json!({
                                    "keys": [{
                                        "kty": "RSA",
                                        "kid": KID,
                                        "use": "sig",
                                        "alg": "RS256",
                                        "n": JWK_N,
                                        "e": "AQAB",
                                    }],
                                })),
                            )
                        }
                    }
                }),
            );

        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self { issuer, offline }
    }

    /// Mint a token, overriding any claim a test wants to break.
    fn token(&self, subject: &str) -> String {
        self.token_with(subject, |_| {})
    }

    fn token_with(&self, subject: &str, adjust: impl FnOnce(&mut Claims)) -> String {
        let mut claims = Claims {
            sub: subject.to_owned(),
            iss: self.issuer.clone(),
            aud: AUDIENCE.to_owned(),
            tid: DIRECTORY.to_owned(),
            scp: "render".to_owned(),
            exp: now() + 3600,
            nbf: now() - 60,
            iat: now() - 60,
        };
        adjust(&mut claims);

        let mut header = Header::new(Algorithm::RS256);
        header.kid = Some(KID.to_owned());
        let key = EncodingKey::from_rsa_pem(SIGNING_KEY.as_bytes()).expect("test key");
        jsonwebtoken::encode(&header, &claims, &key).expect("encode")
    }

    fn go_offline(&self) {
        self.offline.store(true, Ordering::SeqCst);
    }
}

struct TestServer {
    base: String,
    client: reqwest::Client,
    idp: MockIdp,
    metrics: axum::Router,
    _data: tempfile::TempDir,
}

impl TestServer {
    async fn start() -> Self {
        Self::start_with(&[]).await
    }

    async fn start_with(overrides: &[(&str, &str)]) -> Self {
        Self::start_inner(overrides, None).await
    }

    /// Start with a `PUBLIC_URL` that is *not* the loopback address bound.
    ///
    /// Everything derived from the public URL — the RFC 9728 resource, and the
    /// `Host` values the MCP endpoint will answer to — then differs from where the
    /// test actually connects, which is the arrangement a real deployment is in
    /// and the only way to test it.
    async fn start_with_public_url(public_url: &str) -> Self {
        Self::start_inner(&[], Some(public_url)).await
    }

    async fn start_inner(overrides: &[(&str, &str)], public_url: Option<&str>) -> Self {
        Self::start_full(overrides, public_url, false).await
    }

    /// Serve the router with its access log, exactly as `serve` does.
    async fn start_logged(overrides: &[(&str, &str)]) -> Self {
        Self::start_full(overrides, None, true).await
    }

    async fn start_full(
        overrides: &[(&str, &str)],
        public_url: Option<&str>,
        logged: bool,
    ) -> Self {
        let idp = MockIdp::start().await;
        let data = tempfile::tempdir().expect("tempdir");

        let mut env: HashMap<String, String> = [
            ("PUBLIC_URL", "http://127.0.0.1:0".to_owned()),
            ("TENANT_SALT", SALT.to_owned()),
            ("SIGNING_SECRET", SALT.to_owned()),
            (
                "API_KEYS",
                "alice:sk_alice_0123456789abcdef0123456789abcdef".to_owned(),
            ),
            ("DATA_DIR", data.path().display().to_string()),
            ("TEMPLATE_DIR", repo("templates").display().to_string()),
            ("FONT_DIRS", repo("fonts").display().to_string()),
            ("BIND_ADDR", "127.0.0.1:0".to_owned()),
            ("WORKER_EXE", env!("CARGO_BIN_EXE_typst-mcp").to_owned()),
            ("OIDC_ISSUER", idp.issuer.clone()),
            ("OIDC_AUDIENCE", AUDIENCE.to_owned()),
            ("OIDC_TENANT_ID", DIRECTORY.to_owned()),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect();
        for (k, v) in overrides {
            if v.is_empty() {
                env.remove(*k);
            } else {
                env.insert((*k).to_owned(), (*v).to_owned());
            }
        }

        let config = Config::from_source(&move |name| env.get(name).cloned()).expect("config");
        let listener = tokio::net::TcpListener::bind(config.bind_addr)
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let base = format!("http://{addr}");

        let mut config = config;
        config.public_url = public_url.map_or_else(|| base.clone(), str::to_owned);
        let server = Server::build(config).expect("build");
        let metrics = server.metrics_router();
        let app = if logged {
            server.logged_router()
        } else {
            server.router()
        };
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        Self {
            base,
            client: reqwest::Client::new(),
            idp,
            metrics,
            _data: data,
        }
    }

    async fn metrics_text(&self) -> String {
        let request = axum::http::Request::get("/metrics")
            .body(axum::body::Body::empty())
            .expect("request");
        let response = tower::ServiceExt::oneshot(self.metrics.clone(), request)
            .await
            .expect("metrics");
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body");
        String::from_utf8(body.to_vec()).expect("utf8")
    }

    /// POST a raw JSON-RPC body, exactly as given.
    async fn rpc(&self, token: Option<&str>, body: serde_json::Value) -> reqwest::Response {
        let method = body["method"].as_str().unwrap_or_default().to_owned();
        let mut request = self
            .client
            .post(format!("{}/mcp", self.base))
            // A streamable-HTTP client advertises both; rmcp refuses without it.
            .header("accept", "application/json, text/event-stream")
            .json(&body);
        if !method.is_empty() && method != "initialize" {
            // SEP-2243: from 2026-07-28 a POST must name its method in a header as well
            // as in the body, and the two have to agree. `tools/call` additionally
            // names the tool, so an intermediary can route or audit without parsing
            // the body.
            request = request
                .header("mcp-protocol-version", PROTOCOL)
                .header("mcp-method", &method);
            if method == "tools/call"
                && let Some(name) = body["params"]["name"].as_str()
            {
                request = request.header("mcp-name", name);
            }
        }
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        request.send().await.expect("request")
    }

    /// Send a JSON-RPC call and return the parsed `result`.
    ///
    /// Builds the 2026-07-28 request shape: the protocol removed the `initialize`
    /// handshake and sessions, so every request declares its own protocol version and
    /// client capabilities in `_meta` instead.
    async fn call(
        &self,
        token: &str,
        method: &str,
        params: serde_json::Value,
    ) -> serde_json::Value {
        let mut params = params;
        if !params.is_object() {
            params = serde_json::json!({});
        }
        params["_meta"] = serde_json::json!({
            "io.modelcontextprotocol/protocolVersion": PROTOCOL,
            "io.modelcontextprotocol/clientCapabilities": {},
            "io.modelcontextprotocol/clientInfo": { "name": "typst-mcp-tests", "version": "1" },
        });

        let response = self
            .rpc(
                Some(token),
                serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": method,
                    "params": params,
                }),
            )
            .await;
        assert!(
            response.status().is_success(),
            "{method} failed with {}: {}",
            response.status(),
            response.text().await.unwrap_or_default()
        );
        parse_rpc(&response.text().await.expect("body"))
    }
}

/// Parse a JSON-RPC response, which may arrive as JSON or as an SSE frame.
fn parse_rpc(body: &str) -> serde_json::Value {
    let json = if body.starts_with("event:") || body.starts_with("data:") {
        body.lines()
            .find_map(|line| line.strip_prefix("data:"))
            .expect("an SSE data frame")
            .trim()
    } else {
        body.trim()
    };
    let parsed: serde_json::Value = serde_json::from_str(json).expect("json-rpc body");
    assert!(parsed.get("error").is_none(), "json-rpc error: {parsed}");
    parsed["result"].clone()
}

/// The text of every non-image content block in a tool result.
fn text_of(result: &serde_json::Value) -> String {
    result["content"]
        .as_array()
        .map(|blocks| {
            blocks
                .iter()
                .filter_map(|b| b["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

fn images_in(result: &serde_json::Value) -> Vec<&serde_json::Value> {
    result["content"]
        .as_array()
        .map(|blocks| blocks.iter().filter(|b| b["type"] == "image").collect())
        .unwrap_or_default()
}

fn error_envelope_of(result: &serde_json::Value) -> serde_json::Value {
    assert_eq!(result["isError"], true, "{result}");
    serde_json::from_str(&text_of(result)).expect("tool error envelope")
}

fn json_content_of(result: &serde_json::Value) -> serde_json::Value {
    serde_json::from_str(&text_of(result)).expect("JSON content block")
}

#[tokio::test]
async fn mcp_is_not_mounted_without_oidc() {
    // An MCP endpoint on static keys would put a long-lived shared secret into a
    // desktop client's config file, which is what the OAuth flow exists to avoid.
    let server = TestServer::start_with(&[("OIDC_ISSUER", ""), ("OIDC_AUDIENCE", "")]).await;
    let response = server
        .rpc(
            None,
            serde_json::json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
        )
        .await;
    assert_eq!(response.status(), 404);
}

#[tokio::test]
async fn a_request_without_a_token_says_where_to_get_one() {
    let server = TestServer::start().await;
    let response = server
        .rpc(
            None,
            serde_json::json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
        )
        .await;

    assert_eq!(response.status(), 401);
    let challenge = response
        .headers()
        .get("www-authenticate")
        .expect("a 401 must carry a challenge")
        .to_str()
        .expect("ascii");
    // Without `resource_metadata` a client cannot discover the auth server, which is
    // precisely what the MCP authorization spec requires here.
    assert!(challenge.contains("resource_metadata="), "{challenge}");
    assert!(
        challenge.contains(".well-known/oauth-protected-resource/mcp"),
        "{challenge}"
    );
}

#[tokio::test]
async fn an_api_key_is_not_accepted_on_mcp() {
    // The two doors stay separate: static keys are for services.
    let server = TestServer::start().await;
    let response = server
        .rpc(
            Some("sk_alice_0123456789abcdef0123456789abcdef"),
            serde_json::json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
        )
        .await;
    assert_eq!(response.status(), 401);
}

#[tokio::test]
async fn a_token_that_fails_any_check_is_refused() {
    let server = TestServer::start().await;

    let cases = [
        // Well past the clock-skew tolerance, so this tests expiry rather than leeway.
        (
            "expired",
            server.idp.token_with("alice", |c| c.exp = now() - 3600),
        ),
        (
            "not yet valid",
            server.idp.token_with("alice", |c| c.nbf = now() + 3600),
        ),
        // Audience is what stops a token minted for another application being used here.
        (
            "wrong audience",
            server
                .idp
                .token_with("alice", |c| c.aud = "api://something-else".into()),
        ),
        // Without the tid check, a token from any other Entra directory would pass.
        (
            "wrong directory",
            server
                .idp
                .token_with("alice", |c| c.tid = "another-directory".into()),
        ),
        (
            "missing scope",
            server
                .idp
                .token_with("alice", |c| c.scp = "openid profile".into()),
        ),
        (
            "wrong issuer",
            server
                .idp
                .token_with("alice", |c| c.iss = "https://evil.example".into()),
        ),
    ];

    for (what, token) in cases {
        let response = server
            .rpc(
                Some(&token),
                serde_json::json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
            )
            .await;
        assert_eq!(response.status(), 401, "a token with a {what} was accepted");
    }
}

#[tokio::test]
async fn a_token_just_inside_the_skew_tolerance_is_still_accepted() {
    // Documents the deliberate tolerance: a token that expired seconds ago is honoured,
    // because the alternative is rejecting good tokens whenever two clocks disagree.
    let server = TestServer::start().await;
    let token = server.idp.token_with("alice", |c| c.exp = now() - 5);
    let response = server
        .rpc(
            Some(&token),
            serde_json::json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/list",
                "params": {"_meta": {
                    "io.modelcontextprotocol/protocolVersion": PROTOCOL,
                    "io.modelcontextprotocol/clientCapabilities": {},
                }},
            }),
        )
        .await;
    assert!(
        response.status().is_success(),
        "a token inside the skew tolerance should be accepted, got {}",
        response.status()
    );
}

#[tokio::test]
async fn a_valid_token_lists_the_tools() {
    let server = TestServer::start().await;
    let token = server.idp.token("alice");
    let result = server
        .call(&token, "tools/list", serde_json::json!({}))
        .await;

    let names: Vec<&str> = result["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();

    for expected in [
        "typst_render",
        "typst_compile",
        "typst_templates",
        "typst_template_schema",
        "typst_upload_template",
        "typst_fonts",
        "typst_link",
    ] {
        assert!(names.contains(&expected), "missing {expected}: {names:?}");
    }
    assert_eq!(names.len(), 7, "the public contract is exactly seven tools");

    let render = result["tools"]
        .as_array()
        .and_then(|tools| tools.iter().find(|t| t["name"] == "typst_render"))
        .expect("typst_render");
    let data = &render["inputSchema"]["properties"]["data"];
    assert_eq!(data["type"], serde_json::json!(["object", "null"]));
}

#[tokio::test]
async fn mcp_uploads_and_renders_a_text_only_ephemeral_template() {
    let server = TestServer::start().await;
    let alice = server.idp.token("alice");
    let bob = server.idp.token("bob");
    let uploaded = server
        .call(
            &alice,
            "tools/call",
            serde_json::json!({
                "name": "typst_upload_template",
                "arguments": {
                    "name": "mcp-draft",
                    "files": [
                        {
                            "path": "template.toml",
                            "text": "name = \"mcp-draft\"\nkind = \"wrapper\"\nentrypoint = \"draft.typ\"\nwrapper_fn = \"draft\"\n"
                        },
                        {
                            "path": "draft.typ",
                            "text": "#let draft(body) = { set page(width: 100mm, height: 100mm); body }\n"
                        },
                        { "path": "fixture.json", "text": "{}\n" },
                        { "path": "fixture.body.typ", "text": "= Fixture\n" }
                    ]
                }
            }),
        )
        .await;
    let payload = json_content_of(&uploaded);
    let id = payload["id"].as_str().expect("template id");
    assert!(id.starts_with("tpl_"));

    let listed = server
        .call(
            &alice,
            "tools/call",
            serde_json::json!({
                "name": "typst_templates", "arguments": {}
            }),
        )
        .await;
    let listed = json_content_of(&listed);
    assert!(
        listed["templates"]
            .as_array()
            .is_some_and(|templates| templates.iter().any(|t| t["id"] == id))
    );

    let rendered = server
        .call(
            &alice,
            "tools/call",
            serde_json::json!({
                "name": "typst_render",
                "arguments": { "template": id, "body": "= Draft\n\nLooks good." }
            }),
        )
        .await;
    assert!(!images_in(&rendered).is_empty());

    let denied = server
        .call(
            &bob,
            "tools/call",
            serde_json::json!({
                "name": "typst_template_schema",
                "arguments": { "template": id }
            }),
        )
        .await;
    assert_eq!(error_envelope_of(&denied)["error"], "not_found");
}

#[tokio::test]
async fn the_protected_resource_metadata_is_reachable_without_a_token() {
    // A client reads this precisely because it has no credential yet.
    let server = TestServer::start().await;
    let response = server
        .client
        .get(format!(
            "{}/.well-known/oauth-protected-resource/mcp",
            server.base
        ))
        .send()
        .await
        .expect("request");

    assert_eq!(response.status(), 200);
    let body: serde_json::Value = response.json().await.expect("json");
    assert_eq!(body["authorization_servers"][0], server.idp.issuer);
    assert_eq!(body["resource"], format!("{}/mcp", server.base));

    // Origin probe returns the same document — clients that skip path-insertion
    // still see resource = {origin}/mcp.
    let origin = server
        .client
        .get(format!(
            "{}/.well-known/oauth-protected-resource",
            server.base
        ))
        .send()
        .await
        .expect("request");
    assert_eq!(origin.status(), 200);
    let origin_body: serde_json::Value = origin.json().await.expect("json");
    assert_eq!(origin_body["resource"], format!("{}/mcp", server.base));
}

#[tokio::test]
async fn rendering_returns_a_link_and_an_image_the_model_can_see() {
    // The point of the whole tool surface. Without the image block a model cannot tell
    // a good layout from a broken one.
    let server = TestServer::start().await;
    let token = server.idp.token("alice");

    let result = server
        .call(
            &token,
            "tools/call",
            serde_json::json!({
                "name": "typst_render",
                "arguments": {
                    "template": "documentation",
                    "data": { "title": "MCP Test", "date": "2026-08-15" },
                    "body": "= Chapter\n\nSome text.",
                },
            }),
        )
        .await;

    let text = text_of(&result);
    assert!(text.contains("job_id"), "{text}");
    assert!(text.contains("/files/"), "{text}");

    let images = images_in(&result);
    assert_eq!(
        images.len(),
        1,
        "expected exactly one preview image: {result}"
    );
    assert_eq!(images[0]["mimeType"], "image/png");
    assert!(!images[0]["data"].as_str().expect("data").is_empty());
}

#[tokio::test]
async fn mcp_compile_accepts_multifile_data_inputs_and_main() {
    let server = TestServer::start().await;
    let token = server.idp.token("alice");
    let result = server
        .call(
            &token,
            "tools/call",
            serde_json::json!({
                "name": "typst_compile",
                "arguments": {
                    "files": [
                        {
                            "path": "document.typ",
                            "text": "#let data = json(\"data.json\")\n= #data.title\n#include \"part.typ\"\n#sys.inputs.at(\"locale\")"
                        },
                        { "path": "part.typ", "text": "== Included file\n" }
                    ],
                    "main": "document.typ",
                    "data": { "title": "Complete MCP shape" },
                    "inputs": { "locale": "de-SG" },
                    "preview_pages": [1, 1]
                }
            }),
        )
        .await;

    assert_eq!(result["isError"], false, "{result}");
    assert_eq!(images_in(&result).len(), 1);
    assert!(text_of(&result).contains("job_id"));
}

#[tokio::test]
async fn a_request_larger_than_the_sdk_default_is_accepted() {
    let server = TestServer::start().await;
    let token = server.idp.token("alice");
    let padding = "x".repeat(5 * 1024 * 1024);
    let result = server
        .call(
            &token,
            "tools/call",
            serde_json::json!({
                "name": "typst_compile",
                "arguments": {
                    "files": [
                        { "path": "main.typ", "text": "= Large bundle" },
                        { "path": "notes.txt", "text": padding },
                    ],
                },
            }),
        )
        .await;
    assert_eq!(json_content_of(&result)["pages"], 1);
}

#[tokio::test]
async fn an_oidc_bearer_fetches_only_its_own_pdf() {
    let server = TestServer::start().await;
    let alice = server.idp.token("alice");
    let bob = server.idp.token("bob");

    let rendered = server
        .call(
            &alice,
            "tools/call",
            serde_json::json!({
                "name": "typst_compile",
                "arguments": { "source": "= Bearer download" },
            }),
        )
        .await;
    let payload = json_content_of(&rendered);
    let pdf_url = payload["url"].as_str().expect("PDF URL");

    let response = server
        .client
        .get(pdf_url)
        .bearer_auth(&alice)
        .send()
        .await
        .expect("Alice download");
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["content-type"], "application/pdf");
    let metrics = server.metrics_text().await;
    assert!(!metrics.contains("auth_failures_total{"), "{metrics}");

    let denied = server
        .client
        .get(pdf_url)
        .bearer_auth(&bob)
        .send()
        .await
        .expect("Bob download");
    assert_eq!(denied.status(), 404, "wrong tenant must not reveal the PDF");

    let expired = server
        .idp
        .token_with("alice", |claims| claims.exp = now() - 3600);
    assert_eq!(
        server
            .client
            .get(pdf_url)
            .bearer_auth(expired)
            .send()
            .await
            .expect("expired token")
            .status(),
        404
    );
    let metrics = server.metrics_text().await;
    assert!(
        metrics.contains("auth_failures_total{reason=\"rejected\"} 1"),
        "{metrics}"
    );

    let no_header = server
        .client
        .get(pdf_url)
        .send()
        .await
        .expect("missing bearer");
    assert_eq!(no_header.status(), 401);
    assert!(
        no_header
            .headers()
            .get("www-authenticate")
            .is_some_and(|value| value
                .to_str()
                .is_ok_and(|v| v.contains("resource_metadata")))
    );

    let query_token = format!("{pdf_url}?token={alice}");
    assert_ne!(
        server
            .client
            .get(query_token)
            .send()
            .await
            .expect("query token")
            .status(),
        200,
        "credentials in query parameters must never authenticate"
    );
}

#[tokio::test]
async fn a_valid_signature_survives_an_oidc_provider_outage() {
    let server = TestServer::start().await;
    let rendered: serde_json::Value = server
        .client
        .post(format!("{}/api/v1/render", server.base))
        .bearer_auth(API_KEY)
        .json(&serde_json::json!({ "source": "= Signed fallback" }))
        .send()
        .await
        .expect("render")
        .json()
        .await
        .expect("render JSON");
    let unsigned_url = rendered["url"].as_str().expect("URL");
    let signed: serde_json::Value = server
        .client
        .post(format!("{}/api/v1/links", server.base))
        .bearer_auth(API_KEY)
        .json(&serde_json::json!({ "job_id": rendered["job_id"] }))
        .send()
        .await
        .expect("link")
        .json()
        .await
        .expect("link JSON");
    let signed_url = signed["url"].as_str().expect("signed URL");
    let token = server.idp.token("alice");

    server.idp.go_offline();

    let fallback = server
        .client
        .get(signed_url)
        .bearer_auth(&token)
        .send()
        .await
        .expect("signed fallback");
    assert_eq!(fallback.status(), 200);
    assert!(fallback.bytes().await.expect("PDF").starts_with(b"%PDF-"));

    let unavailable = server
        .client
        .get(unsigned_url)
        .bearer_auth(token)
        .send()
        .await
        .expect("provider failure");
    assert_eq!(unavailable.status(), 503);
    let body: serde_json::Value = unavailable.json().await.expect("error envelope");
    assert_eq!(body["error"], "provider_unavailable");
}

#[tokio::test]
async fn a_broken_document_returns_diagnostics_rather_than_a_protocol_error() {
    // A model is expected to read these and try again; a protocol error would throw
    // them away.
    let server = TestServer::start().await;
    let token = server.idp.token("alice");

    let result = server
        .call(
            &token,
            "tools/call",
            serde_json::json!({
                "name": "typst_compile",
                "arguments": { "source": "= Fine\n\n#let broken =" },
            }),
        )
        .await;

    assert_eq!(result["isError"], true, "{result}");
    let text = text_of(&result);
    assert!(text.contains("diagnostics"), "{text}");
    assert!(text.contains("main.typ"), "{text}");
    assert!(text.contains("line"), "{text}");

    // Many errors stay one JSON object, which the preview reads.
    let source = (0..40).fold(String::new(), |all, n| all + &format!("## Heading {n}\n\n"));
    let arguments = serde_json::json!({"name": "typst_compile", "arguments": {"source": source}});
    let result = server.call(&token, "tools/call", arguments).await;
    let text = text_of(&result);
    assert!(text.len() > 4_000, "{text}");
    let read: serde_json::Value = serde_json::from_str(&text).expect("valid JSON");
    assert!(
        read["diagnostics"]
            .as_array()
            .is_some_and(|all| all.len() >= 40)
    );
}

#[tokio::test]
async fn rest_and_mcp_share_the_same_compile_error_envelope() {
    let server = TestServer::start().await;
    let source = "= Fine\n\n#let broken =";

    let rest = server
        .client
        .post(format!("{}/api/v1/compile", server.base))
        .bearer_auth(API_KEY)
        .json(&serde_json::json!({ "source": source }))
        .send()
        .await
        .expect("REST request");
    assert_eq!(rest.status(), 422);
    let rest: serde_json::Value = rest.json().await.expect("REST envelope");

    let token = server.idp.token("alice");
    let mcp = server
        .call(
            &token,
            "tools/call",
            serde_json::json!({
                "name": "typst_compile",
                "arguments": { "source": source },
            }),
        )
        .await;
    let mcp = error_envelope_of(&mcp);

    assert_eq!(mcp, rest);
    assert_eq!(rest["error"], "compile_failed");
    assert!(
        rest["diagnostics"]
            .as_array()
            .is_some_and(|d| !d.is_empty())
    );
}

#[tokio::test]
async fn the_template_schema_comes_with_a_worked_example() {
    // A schema alone leaves a model guessing at shape; the example is what makes the
    // first call succeed.
    let server = TestServer::start().await;
    let token = server.idp.token("alice");

    let result = server
        .call(
            &token,
            "tools/call",
            serde_json::json!({
                "name": "typst_template_schema",
                "arguments": { "template": "documentation" },
            }),
        )
        .await;

    let text = text_of(&result);
    assert!(text.contains("example_data"), "{text}");
    assert!(text.contains("example_body"), "{text}");
    assert!(text.contains("title"), "{text}");
}

#[tokio::test]
async fn two_callers_never_see_each_others_documents() {
    // The property the per-request tenant derivation exists to guarantee: rmcp builds
    // one service per session, but identity has to come from the request.
    let server = TestServer::start().await;
    let alice = server.idp.token("alice");
    let bob = server.idp.token("bob");

    let rendered = server
        .call(
            &alice,
            "tools/call",
            serde_json::json!({
                "name": "typst_compile",
                "arguments": { "source": "= Alice's document" },
            }),
        )
        .await;
    let text = text_of(&rendered);
    let job_id = text
        .split("job_")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .map(|id| format!("job_{id}"))
        .expect("a job id");

    // Bob asks for a link to Alice's document, with the exact id.
    let denied = server
        .call(
            &bob,
            "tools/call",
            serde_json::json!({
                "name": "typst_link",
                "arguments": { "job_id": job_id },
            }),
        )
        .await;
    let denied_text = text_of(&denied);
    assert!(
        !denied_text.contains("/files/"),
        "bob was handed a link to alice's document: {denied_text}"
    );
}

#[tokio::test]
async fn fonts_can_be_queried_so_a_model_stops_guessing() {
    let server = TestServer::start().await;
    let token = server.idp.token("alice");
    let result = server
        .call(
            &token,
            "tools/call",
            serde_json::json!({
                "name": "typst_fonts",
                "arguments": { "query": "plex" },
            }),
        )
        .await;
    assert!(text_of(&result).contains("IBM Plex Sans"), "{result}");
    let found = json_content_of(&result);
    assert!(found.get("scripts").is_none(), "{found}");
    let find = async |query: &str| {
        let query = serde_json::json!({ "query": query });
        json_content_of(&call_tool(&server, "typst_fonts", query).await)
    };
    let tamil = find("tamil").await;
    assert_eq!(tamil["scripts"]["Tamil"][0], "Noto Sans Tamil", "{tamil}");
    // A script brings its fonts with their weights.
    let arabic = find("arabic").await;
    assert_eq!(
        arabic["families"]["Noto Naskh Arabic"], "400-700",
        "{arabic}"
    );
    assert_eq!(arabic["total"], 2, "{arabic}");
    let fixed = find("monospace").await;
    assert!(fixed["families"]["IBM Plex Mono"].is_string(), "{fixed}");
    assert!(fixed["families"].get("Inter").is_none(), "{fixed}");
}

#[tokio::test]
async fn preview_pages_are_capped_even_when_many_are_requested() {
    // Each image costs roughly 1.37 tokens per byte, twice.
    let server = TestServer::start().await;
    let token = server.idp.token("alice");

    let result = server
        .call(
            &token,
            "tools/call",
            serde_json::json!({
                "name": "typst_compile",
                "arguments": {
                    "source": "#for i in range(12) { pagebreak(weak: true); [Page] }",
                    "preview_pages": [1, 2, 3, 4, 5, 6, 7, 8, 9, 10],
                },
            }),
        )
        .await;

    assert!(images_in(&result).len() <= 4, "over the preview cap");
}

/// Call one tool as Alice.
async fn call_tool(
    server: &TestServer,
    name: &str,
    arguments: serde_json::Value,
) -> serde_json::Value {
    let params = serde_json::json!({ "name": name, "arguments": arguments });
    server
        .call(&server.idp.token("alice"), "tools/call", params)
        .await
}

#[tokio::test]
async fn a_result_says_which_pages_it_shows_and_who_can_open_the_url() {
    let server = TestServer::start().await;
    let result = call_tool(
        &server,
        "typst_compile",
        serde_json::json!({
            "source": "a #pagebreak() b #pagebreak() c", "preview_pages": [2, 9, 0]
        }),
    )
    .await;
    let answer = json_content_of(&result);
    assert_eq!(images_in(&result).len(), 1);
    assert_eq!(answer["preview_pages"], serde_json::json!([2]));
    let note = answer["note"].as_str().expect("note");
    assert_eq!(answer["page_size"], "210 × 297 mm");
    assert!(note.contains("not shown: 1, 3;"), "{note}");
    assert!(note.contains("typst_link"), "{note}");
}

#[tokio::test]
async fn a_page_can_be_handed_over_as_a_picture() {
    let server = TestServer::start().await;
    let arguments = serde_json::json!({
        "source": "a #pagebreak() b", "picture_pages": [2, 2, 9, 0], "preview_pages": [1]
    });
    let result = call_tool(&server, "typst_compile", arguments).await;
    let answer = json_content_of(&result);
    assert_eq!(images_in(&result).len(), 1, "the large picture stays out");
    let pictures = answer["pictures"].as_array().expect("pictures");
    assert_eq!(pictures.len(), 1, "{answer}");
    assert_eq!(pictures[0]["page"], 2);
    assert_eq!(pictures[0]["pixels"], "1414 × 2000");
    assert_ne!(pictures[0]["job_id"], answer["job_id"]);

    let link = serde_json::json!({ "job_id": pictures[0]["job_id"] });
    let link = json_content_of(&call_tool(&server, "typst_link", link).await);
    let url = link["url"].as_str().expect("url");
    assert!(url.contains("/page-2.png?"), "{url}");
    let fetch = async |url: &str| {
        let path = &url[url.find("/files/").expect("path")..];
        reqwest::get(format!("{}{path}", server.base))
            .await
            .expect("fetch")
    };
    let picture = fetch(url).await;
    assert_eq!(picture.headers()["content-type"], "image/png");
    assert!(picture.bytes().await.expect("body").starts_with(b"\x89PNG"));

    // The link to the picture must not open the whole document.
    let document = answer["job_id"].as_str().expect("id");
    let picture = pictures[0]["job_id"].as_str().expect("id");
    let other = url
        .replace(picture, document)
        .replace("page-2.png", "doc.pdf");
    assert_eq!(fetch(&other).await.status(), 404);
}

/// The caller gets only the error, so a document that stayed would fill the store unseen.
#[tokio::test]
async fn a_picture_that_does_not_fit_leaves_nothing_behind() {
    let server = TestServer::start_with(&[("MAX_TENANT_ENTRIES", "2")]).await;
    let arguments = serde_json::json!({
        "source": "a #pagebreak() b", "picture_pages": [1, 2]
    });
    let refused = call_tool(&server, "typst_compile", arguments).await;
    assert_eq!(refused["isError"], true, "{refused}");
    let one = serde_json::json!({ "source": "a", "picture_pages": [1] });
    let made = call_tool(&server, "typst_compile", one).await;
    assert_ne!(made["isError"], true, "{made}");
}

#[tokio::test]
async fn a_link_says_when_it_ends_and_that_it_is_shorter_than_asked() {
    let server = TestServer::start().await;
    let made = call_tool(
        &server,
        "typst_compile",
        serde_json::json!({ "source": "Hello" }),
    )
    .await;
    let made = json_content_of(&made);
    assert!(
        made["note"]
            .as_str()
            .expect("note")
            .contains("is kept until 20")
    );
    for (ttl, cut) in [(1, false), (604_800, true)] {
        let link = call_tool(
            &server,
            "typst_link",
            serde_json::json!({ "job_id": made["job_id"], "ttl_seconds": ttl }),
        )
        .await;
        let link = json_content_of(&link);
        assert!(link["expires"].as_str().expect("expires").ends_with(" UTC"));
        assert_eq!(link.get("note").is_some(), cut, "{link}");
    }
}

#[tokio::test]
async fn a_picture_can_be_added_to_a_template_render() {
    let server = TestServer::start().await;
    let render = |path: &str| {
        serde_json::json!({
            "template": "letter",
            "data": { "sender": "Mei Tan", "recipient": ["Marco Rossi"] },
            "body": "#image(\"logo.svg\")",
            "files": [{
                "path": path,
                "text": "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"9\" height=\"9\"/>",
            }],
        })
    };
    let result = call_tool(&server, "typst_render", render("logo.svg")).await;
    assert_eq!(json_content_of(&result)["pages"], 1, "{result}");
    // Neither the template's own files nor the generated ones can be replaced.
    for path in ["letter.typ", "__schema.json", "__other.svg"] {
        let result = call_tool(&server, "typst_render", render(path)).await;
        let message = error_envelope_of(&result)["message"].to_string();
        assert!(message.contains(path), "{message}");
    }
}

#[tokio::test]
async fn wrong_arguments_are_named() {
    let server = TestServer::start().await;
    let result = call_tool(
        &server,
        "typst_compile",
        serde_json::json!({ "source": "Hi", "preview_page": 2 }),
    )
    .await;
    assert_eq!(result["isError"], true, "{result}");
    let text = text_of(&result);
    assert!(text.contains("no argument `preview_page`"), "{text}");
    assert!(text.contains("`preview_pages`"), "{text}");

    let result = call_tool(
        &server,
        "typst_render",
        serde_json::json!({ "template": "letter", "data": "{}", "preview_pages": "1" }),
    )
    .await;
    let text = text_of(&result);
    assert_eq!(result["isError"], true, "{result}");
    assert!(text.contains("`data`: expected object"), "{text}");
    assert!(text.contains("`preview_pages`: expected array"), "{text}");

    let result = call_tool(&server, "typst_compile", serde_json::json!({})).await;
    let text = text_of(&result);
    assert!(text.contains("provide `source` or `files`"), "{text}");
    assert!(!text.contains("template"), "{text}");
}

#[tokio::test]
async fn an_upload_without_a_fixture_says_it_was_not_tested() {
    let server = TestServer::start().await;
    let upload = |fixture: bool| {
        let mut files = vec![
            serde_json::json!({
                "path": "template.toml",
                "text": "name = \"memo\"\nkind = \"wrapper\"\nentrypoint = \"memo.typ\"\nwrapper_fn = \"memo\"\n"
            }),
            serde_json::json!({ "path": "memo.typ", "text": "#let memo(body) = body" }),
        ];
        if fixture {
            files.push(serde_json::json!({ "path": "fixture.json", "text": "{}" }));
        }
        serde_json::json!({ "name": "memo", "files": files })
    };
    let result = call_tool(&server, "typst_upload_template", upload(false)).await;
    let warnings = json_content_of(&result)["warnings"].to_string();
    assert!(warnings.contains("not test-rendered"), "{warnings}");
    let result = call_tool(&server, "typst_upload_template", upload(true)).await;
    assert_eq!(json_content_of(&result)["warnings"], serde_json::json!([]));
    let note = json_content_of(&result)["note"].to_string();
    assert!(note.contains(" UTC"), "{note}");
    let id = json_content_of(&result)["id"].as_str().unwrap().to_owned();
    let by_name = serde_json::json!({ "template": "memo", "body": "Hi" });
    let refused = call_tool(&server, "typst_render", by_name).await;
    assert!(refused.to_string().contains(&id), "{refused}");
}

/// A client that speaks an older MCP revision must still get the tool list.
///
/// Grok Bot and Cursor negotiate 2025-06-18 / 2025-11-25: they open with an
/// `initialize` handshake, echo back the `Mcp-Session-Id` they are handed, and
/// send none of the SEP-2243 `Mcp-*` headers that 2026-07-28 requires. The server
/// pins 2026-07-28 for itself, so it would be easy to assume such a client is the
/// reason a connector shows zero tools. It is not — and this test is what keeps
/// that answer trustworthy, so the next "0 tools" report is diagnosed instead of
/// guessed at.
#[tokio::test]
async fn a_client_on_an_older_protocol_revision_still_gets_the_tools() {
    let server = TestServer::start().await;
    let token = server.idp.token("alice");

    let init = server
        .rpc(
            Some(&token),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-06-18",
                    "capabilities": {},
                    "clientInfo": { "name": "older-client", "version": "1" }
                }
            }),
        )
        .await;
    assert!(
        init.status().is_success(),
        "initialize -> {}",
        init.status()
    );
    let session = init
        .headers()
        .get("mcp-session-id")
        .expect("an older client is handed a session id")
        .to_str()
        .expect("ascii")
        .to_owned();

    let listed = server
        .client
        .post(format!("{}/mcp", server.base))
        .header("accept", "application/json, text/event-stream")
        .header("mcp-session-id", &session)
        .bearer_auth(&token)
        .json(&serde_json::json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}))
        .send()
        .await
        .expect("request");
    assert!(
        listed.status().is_success(),
        "tools/list in the old shape -> {}",
        listed.status()
    );
    let body = listed.text().await.expect("body");
    assert!(
        body.contains("typst_render"),
        "an older client must see the tools: {}",
        &body[..body.len().min(300)]
    );
}

/// A request arriving with the deployment's public `Host` must reach the tools.
///
/// rmcp validates `Host` against an allowlist to stop DNS rebinding, and its
/// default is loopback only. On a public deployment that turns every call into a
/// 403 — *after* the bearer token has been accepted, so the client sees OAuth
/// succeed and then "failed to load MCP server / 0 tools", which looks like an
/// auth bug and is not one. Every other test here connects to 127.0.0.1, which
/// is on the default list, so this is the only shape that catches it.
#[tokio::test]
async fn a_request_carrying_the_public_host_is_not_refused() {
    let server = TestServer::start_with_public_url("https://typst-mcp.example.test").await;
    let token = server.idp.token("alice");

    // The server's PUBLIC_URL is its loopback base, so borrow a host that is
    // definitely not loopback and assert the guard is still doing its job...
    let rebinding = server
        .client
        .post(format!("{}/mcp", server.base))
        .header("accept", "application/json, text/event-stream")
        .header("host", "attacker.example")
        .bearer_auth(&token)
        .json(&serde_json::json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {"protocolVersion": "2025-06-18", "capabilities": {},
                       "clientInfo": {"name": "probe", "version": "1"}}
        }))
        .send()
        .await
        .expect("request");
    assert_eq!(
        rebinding.status(),
        403,
        "an unknown Host must still be refused"
    );

    // ...while the host this deployment publishes is accepted. `PUBLIC_URL` is
    // what clients are told to connect to, so it is the Host they will send.
    let allowed = server
        .client
        .post(format!("{}/mcp", server.base))
        .header("accept", "application/json, text/event-stream")
        .header("host", "typst-mcp.example.test")
        .bearer_auth(&token)
        .json(&serde_json::json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {"protocolVersion": "2025-06-18", "capabilities": {},
                       "clientInfo": {"name": "probe", "version": "1"}}
        }))
        .send()
        .await
        .expect("request");
    assert_ne!(
        allowed.status(),
        403,
        "the deployment's own public host must not be treated as a rebinding attempt"
    );
    assert!(allowed.status().is_success(), "-> {}", allowed.status());
}

/// POST an `initialize` with a valid token and, optionally, an `Origin` header.
async fn initialize_from(server: &TestServer, origin: Option<&str>) -> reqwest::StatusCode {
    initialize_as(server, "alice", origin).await.status()
}

async fn initialize_as(server: &TestServer, user: &str, origin: Option<&str>) -> reqwest::Response {
    let mut request = server
        .client
        .post(format!("{}/mcp", server.base))
        .header("accept", "application/json, text/event-stream")
        .bearer_auth(server.idp.token(user))
        .json(&serde_json::json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {"protocolVersion": "2025-06-18", "capabilities": {},
                       "clientInfo": {"name": "probe", "version": "1"}}
        }));
    if let Some(origin) = origin {
        request = request.header("origin", origin);
    }
    request.send().await.expect("request")
}

#[tokio::test]
async fn one_user_cannot_take_all_sessions() {
    let server = TestServer::start().await;
    for _ in 0..typst_mcp::session::MAX_SESSIONS_PER_USER {
        assert!(
            initialize_as(&server, "alice", None)
                .await
                .status()
                .is_success()
        );
    }
    assert!(
        !initialize_as(&server, "alice", None)
            .await
            .status()
            .is_success()
    );
    assert!(
        initialize_as(&server, "bob", None)
            .await
            .status()
            .is_success()
    );
}

#[tokio::test]
async fn another_user_cannot_use_or_end_a_session() {
    let server = TestServer::start().await;
    let init = initialize_as(&server, "alice", None).await;
    let session = init.headers()["mcp-session-id"].clone();
    let send = async |user: &str, method: reqwest::Method| {
        let mut request = server
            .client
            .request(method.clone(), format!("{}/mcp", server.base))
            .header("mcp-session-id", &session)
            .bearer_auth(server.idp.token(user));
        request = if method == reqwest::Method::POST {
            request
                .header("accept", "application/json, text/event-stream")
                .json(
                    &serde_json::json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}),
                )
        } else {
            request.header("accept", "text/event-stream")
        };
        request.send().await.expect("request").status()
    };

    assert_eq!(send("bob", reqwest::Method::POST).await, 404);
    assert_eq!(send("bob", reqwest::Method::GET).await, 404);
    send("bob", reqwest::Method::DELETE).await;
    assert_eq!(send("alice", reqwest::Method::POST).await, 200);

    send("alice", reqwest::Method::DELETE).await;
    assert_eq!(send("alice", reqwest::Method::POST).await, 404);
}

#[tokio::test]
async fn the_origin_header_is_validated_against_the_default_allowlist() {
    // PUBLIC_URL defaults to the loopback base here, so the default list is that
    // origin plus loopback on any port.
    let server = TestServer::start().await;

    let absent = initialize_from(&server, None).await;
    assert!(
        absent.is_success(),
        "a request without Origin (any non-browser client) must pass -> {absent}"
    );
    let own = initialize_from(&server, Some(&server.base)).await;
    assert!(
        own.is_success(),
        "the server's own origin must pass -> {own}"
    );
    let foreign = initialize_from(&server, Some("https://attacker.example")).await;
    assert_eq!(foreign, 403, "a foreign Origin must be refused");
}

#[tokio::test]
async fn the_origin_allowlist_can_be_configured() {
    let server =
        TestServer::start_with(&[("ALLOWED_ORIGINS", "https://app.example.test,null")]).await;

    let configured = initialize_from(&server, Some("https://app.example.test")).await;
    assert!(
        configured.is_success(),
        "a configured origin must pass -> {configured}"
    );
    let null = initialize_from(&server, Some("null")).await;
    assert!(null.is_success(), "a configured `null` must pass -> {null}");
    let absent = initialize_from(&server, None).await;
    assert!(absent.is_success(), "no Origin must still pass -> {absent}");
    // An explicit list replaces the default rather than extending it.
    let loopback = initialize_from(&server, Some(&server.base)).await;
    assert_eq!(
        loopback, 403,
        "an origin left off the explicit list is refused"
    );
    let foreign = initialize_from(&server, Some("https://attacker.example")).await;
    assert_eq!(foreign, 403, "a foreign Origin must be refused");
}

/// A `MakeWriter` that appends every log line to one shared buffer.
#[derive(Clone, Default)]
struct CapturedLogs(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for CapturedLogs {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("log buffer").extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for CapturedLogs {
    type Writer = Self;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

impl CapturedLogs {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().expect("log buffer")).into_owned()
    }
}

/// Rejections are logged as one fixed-field WARN line each, and nothing a caller
/// sent (credential, cookie, user agent, query string, body, redirect URI) ever
/// reaches the log.
///
/// The test runtime is single-threaded, so the server task runs on this thread and
/// a thread-local subscriber sees everything it logs, without racing other tests.
#[tokio::test(flavor = "current_thread")]
async fn rejections_are_logged_without_anything_the_caller_sent() {
    const AUTH: &str = "SENTINEL-AUTH-7f3a91";
    const COOKIE: &str = "SENTINEL-COOKIE-52be0c";
    const AGENT: &str = "SENTINEL-AGENT-0d4c77";
    const QUERY: &str = "SENTINEL-QUERY-a8e112";
    const BODY: &str = "SENTINEL-BODY-c61f05";
    const REDIRECT: &str = "SENTINEL-REDIRECT-93d2e4";

    let logs = CapturedLogs::default();
    let subscriber = tracing_subscriber::fmt()
        .json()
        .with_writer(logs.clone())
        .with_env_filter(tracing_subscriber::EnvFilter::new(
            "typst_mcp=trace,tower_http=trace,rmcp=debug,info",
        ))
        .finish();
    // Other tests in this binary run on other threads with no subscriber. With
    // exactly one live dispatcher, tracing-core registers a call site using only
    // the registering thread's default (`Rebuilder::JustOne` in callsite.rs), so a
    // site first hit on another thread is cached as disabled for everyone. A
    // second live dispatcher makes registration consult all of them.
    let _second_dispatcher = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
    let _guard = tracing::subscriber::set_default(subscriber);

    let server = TestServer::start_logged(&[
        ("DCR_CLIENT_ID", "00000000-0000-0000-0000-000000000001"),
        (
            "OAUTH_REDIRECT_URIS",
            "https://claude.ai/api/mcp/auth_callback",
        ),
    ])
    .await;

    let mcp = server
        .client
        .post(format!("{}/mcp?code={QUERY}", server.base))
        .header("accept", "application/json, text/event-stream")
        .header("authorization", format!("Bearer {AUTH}"))
        .header("cookie", format!("session={COOKIE}"))
        .header("user-agent", AGENT)
        .body(format!(r#"{{"jsonrpc":"2.0","id":1,"method":"{BODY}"}}"#))
        .send()
        .await
        .expect("request");
    assert_eq!(mcp.status(), 401);

    let wrong_audience = server
        .idp
        .token_with("alice", |c| c.aud = "api://something-else".into());
    let mcp = server
        .rpc(Some(&wrong_audience), serde_json::json!({}))
        .await;
    assert_eq!(mcp.status(), 401);

    let api = server
        .client
        .post(format!("{}/api/v1/render?token={QUERY}", server.base))
        .header("authorization", format!("Bearer {AUTH}"))
        .header("cookie", format!("session={COOKIE}"))
        .header("user-agent", AGENT)
        .body(format!(r#"{{"template":"{BODY}"}}"#))
        .send()
        .await
        .expect("request");
    assert_eq!(api.status(), 401);

    let register = server
        .client
        .post(format!("{}/register?state={QUERY}", server.base))
        .header("cookie", format!("session={COOKIE}"))
        .header("user-agent", AGENT)
        .json(&serde_json::json!({
            "redirect_uris": [format!("https://{REDIRECT}.example/cb")],
            "client_name": BODY,
        }))
        .send()
        .await
        .expect("request");
    assert_eq!(register.status(), 400);

    let text = logs.text();
    for sentinel in [AUTH, COOKIE, AGENT, QUERY, BODY, REDIRECT] {
        assert!(
            !text.contains(sentinel),
            "{sentinel} reached the log:\n{text}"
        );
    }
    let warnings: Vec<serde_json::Value> = text
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .filter(|line: &serde_json::Value| line["level"] == "WARN")
        .collect();
    let rejected = |class: &str| {
        warnings.iter().any(|line| {
            line["fields"]["message"] == "rejected request"
                && line["fields"]["status"] == 401
                && line["fields"]["method"] == "POST"
                && line["fields"]["path_class"] == class
                && line["fields"]["reason"].is_string()
        })
    };
    assert!(
        warnings
            .iter()
            .any(|line| line["fields"]["reason"] == "audience"
                && line["fields"]["token_aud"] == "api://something-else"
                && line["fields"]["expected_aud"] == AUDIENCE),
        "the audience mismatch is not explained:\n{text}"
    );
    assert!(rejected("mcp"), "no rejection line for /mcp:\n{text}");
    assert!(rejected("api"), "no rejection line for /api/v1:\n{text}");
    assert!(
        warnings.iter().any(
            |line| line["fields"]["reason"] == "redirect_uri_not_allowlisted"
                && line["fields"]["rejected"] == 1
        ),
        "no rejection line for /register:\n{text}"
    );
}

/// A private template directory holding `letter` under another name.
fn private_templates(name: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    let target = dir.path().join(name);
    std::fs::create_dir(&target).expect("mkdir");
    for entry in std::fs::read_dir(repo("templates/letter")).expect("letter") {
        let entry = entry.expect("entry");
        let text = std::fs::read_to_string(entry.path()).expect("text");
        let text = if entry.file_name() == "template.toml" {
            text.replace("name = \"letter\"", &format!("name = \"{name}\""))
        } else {
            text
        };
        std::fs::write(target.join(entry.file_name()), text).expect("write");
    }
    dir
}

#[tokio::test]
async fn over_mcp_a_private_template_answers_like_a_missing_one() {
    // The caller is not on the allowlist (it names an unrelated tenant), so listing,
    // schema and render must all behave as if the template did not exist.
    let private = private_templates("house-letter");
    let server = TestServer::start_with(&[
        (
            "PRIVATE_TEMPLATE_DIR",
            &private.path().display().to_string(),
        ),
        ("PRIVATE_TEMPLATE_TENANTS", "0123456789abcdef"),
    ])
    .await;
    let token = server.idp.token("alice");

    let listed = server
        .call(
            &token,
            "tools/call",
            serde_json::json!({ "name": "typst_templates", "arguments": {} }),
        )
        .await;
    let listed = text_of(&listed);
    assert!(listed.contains("\"letter\""), "{listed}");
    assert!(!listed.contains("house-letter"), "{listed}");

    let mut answers = Vec::new();
    for name in ["house-letter", "no-such-template"] {
        let schema = server
            .call(
                &token,
                "tools/call",
                serde_json::json!({
                    "name": "typst_template_schema",
                    "arguments": { "template": name },
                }),
            )
            .await;
        let render = server
            .call(
                &token,
                "tools/call",
                serde_json::json!({
                    "name": "typst_render",
                    "arguments": {
                        "template": name,
                        "data": { "sender": "Sender", "recipient": ["Someone"] },
                        "body": "Text.",
                    },
                }),
            )
            .await;
        answers.push((
            schema.to_string().replace(name, "NAME"),
            render.to_string().replace(name, "NAME"),
        ));
    }
    assert_eq!(
        answers[0], answers[1],
        "a private template must answer exactly like a missing one"
    );
    assert!(!answers[0].0.contains("house-letter") && !answers[0].1.contains("house-letter"));
}
