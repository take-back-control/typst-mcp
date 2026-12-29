//! Wiring the pieces together and serving.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use tokio::net::TcpListener;

use crate::api::{AppState, router};
use crate::auth::{ApiKeyAuth, OidcAuth};
use crate::config::Config;
use crate::mcp::TypstMcp;
use crate::metrics::Metrics;
use crate::render::RenderService;
use crate::signing::Signer;
use crate::spawn::{CompileService, SpawnConfig};
use crate::store::Store;
use crate::templates::Catalog;

/// Below the 10 seconds `docker stop` waits before it kills the process.
const SHUTDOWN_DRAIN: Duration = Duration::from_secs(8);

/// Everything constructed, ready to serve.
pub struct Server {
    pub state: AppState,
    store: Arc<Store>,
}

impl Server {
    /// Build from configuration.
    pub fn build(config: Config) -> anyhow::Result<Self> {
        let config = Arc::new(config);

        let store = Arc::new(Store::open(&config.data_dir, config.limits.clone())?);
        let metrics = Arc::new(Metrics::default());
        let templates = Catalog::load(
            &config.template_dir,
            config.private_template_dir.as_deref(),
            &config.private_template_tenants,
        )?;

        let mut spawn = match &config.worker_exe {
            Some(exe) => SpawnConfig::for_exe(exe),
            None => SpawnConfig::new()?,
        };
        spawn.timeout = config.compile_timeout;
        spawn.max_concurrent = config.max_concurrent_compiles;

        let render = Arc::new(RenderService::new(
            Arc::clone(&config),
            CompileService::new(spawn),
            templates,
            Arc::clone(&store),
            Signer::new(config.signing_secret.clone()),
            Arc::clone(&metrics),
        ));

        let state = AppState {
            api_key_auth: ApiKeyAuth::with_metrics(config.api_keys.clone(), Arc::clone(&metrics)),
            oidc_auth: OidcAuth::with_metrics(
                config.oidc.clone(),
                &config.metadata_url(),
                Arc::clone(&metrics),
            ),
            render,
            metrics,
            tools: Arc::new(TypstMcp::router(&config.tool_access)?),
            config,
        };

        Ok(Self { state, store })
    }

    /// The axum router, for tests that drive it directly.
    pub fn router(&self) -> axum::Router {
        router(self.state.clone())
    }

    /// The metrics listener's router, for tests that read the exposition.
    pub fn metrics_router(&self) -> axum::Router {
        crate::metrics::router(Arc::clone(&self.state.metrics), Arc::clone(&self.store))
    }

    /// The router with its access log, as served: one line per request, at INFO.
    ///
    /// `TraceLayer::new_for_http()` on its own emits nothing here: its request and
    /// response events are DEBUG.
    ///
    /// **The matched route, never the URI or the raw path.** An authorization code
    /// arrives on the query of `/oauth/callback`, and a code in a log file is a credential
    /// in a log file. A template name in `/api/v1/templates/{name}` may be a private
    /// template's, which only its tenants may learn. The route pattern carries neither;
    /// a request no route matched is logged as `<unmatched>`.
    pub fn logged_router(&self) -> axum::Router {
        let access_log = tower_http::trace::TraceLayer::new_for_http()
            .make_span_with(|request: &axum::http::Request<axum::body::Body>| {
                let route = request
                    .extensions()
                    .get::<axum::extract::MatchedPath>()
                    .map_or("<unmatched>", |path| path.as_str());
                tracing::info_span!("http", method = %request.method(), route = %route)
            })
            .on_request(())
            .on_response(
                |response: &axum::http::Response<axum::body::Body>,
                 latency: Duration,
                 _: &tracing::Span| {
                    let status = response.status().as_u16();
                    let latency_ms = latency.as_millis();
                    // Clients without a login knock all day; a metric counts them.
                    if status == 401 {
                        tracing::debug!(status, latency_ms, "handled");
                    } else {
                        tracing::info!(status, latency_ms, "handled");
                    }
                },
            );
        self.router().layer(access_log)
    }

    /// Serve until shutdown.
    pub async fn serve(self) -> anyhow::Result<()> {
        let config = Arc::clone(&self.state.config);
        let listener = bind(config.bind_addr, "TYPST_MCP_BIND_ADDR").await?;
        let metrics_listener =
            bind(config.metrics_bind_addr, "TYPST_MCP_METRICS_BIND_ADDR").await?;

        tracing::info!(
            addr = %config.bind_addr,
            public_url = %config.public_url,
            templates = self.state.render.templates().public_set().len(),
            // A count, never names: it confirms the private mount loaded.
            private_templates = self.state.render.templates().private_len(),
            api_keys = config.api_keys.len(),
            oidc = self.state.oidc_auth.is_configured(),
            "typst-mcp listening"
        );
        tracing::info!(addr = %config.metrics_bind_addr, "metrics listening");

        self.spawn_reaper();

        let app = self
            .logged_router()
            .layer(axum::extract::DefaultBodyLimit::max(
                config.max_upload_bytes,
            ));

        let metrics_app =
            crate::metrics::router(Arc::clone(&self.state.metrics), Arc::clone(&self.store));
        serve_until_shutdown(listener, app, metrics_listener, metrics_app).await
    }

    /// Delete expired entries on a timer.
    ///
    /// Retention is one of three independent guards on disk (the others being the
    /// per-tenant and global ceilings), so this running is not what keeps the volume
    /// bounded — it is what keeps documents from outliving their promised lifetime.
    fn spawn_reaper(&self) {
        let store = Arc::clone(&self.store);
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(60));
            loop {
                ticker.tick().await;
                let removed = store.reap();
                if removed > 0 {
                    tracing::info!(removed, used_bytes = store.used_bytes(), "reaped expired");
                }
            }
        });
    }
}

async fn bind(addr: SocketAddr, variable: &str) -> anyhow::Result<TcpListener> {
    TcpListener::bind(addr)
        .await
        .with_context(|| format!("cannot listen on {addr} ({variable})"))
}

/// Serves until SIGTERM or SIGINT, then lets running requests finish for up
/// to [`SHUTDOWN_DRAIN`].
async fn serve_until_shutdown(
    listener: TcpListener,
    app: axum::Router,
    metrics_listener: TcpListener,
    metrics_app: axum::Router,
) -> anyhow::Result<()> {
    tokio::select! {
        result = axum::serve(listener, app).with_graceful_shutdown(shutdown_signal()) => result?,
        // No graceful shutdown here: an idle metrics server would drain at
        // once and end the select while renders are still running.
        result = axum::serve(metrics_listener, metrics_app) => result?,
        // An open SSE stream never finishes by itself.
        () = async {
            shutdown_signal().await;
            tokio::time::sleep(SHUTDOWN_DRAIN).await;
        } => {}
    }
    Ok(())
}

async fn shutdown_signal() {
    use tokio::signal::unix::{SignalKind, signal};

    let mut sigterm = signal(SignalKind::terminate()).expect("install SIGTERM handler at startup");
    let mut sigint = signal(SignalKind::interrupt()).expect("install SIGINT handler at startup");
    tokio::select! {
        _ = sigterm.recv() => tracing::info!("received SIGTERM"),
        _ = sigint.recv() => tracing::info!("received SIGINT"),
    }
}

/// Set up logging from the configured format and `RUST_LOG`.
pub fn init_tracing(json: bool) -> anyhow::Result<Option<crate::telemetry::Telemetry>> {
    use tracing_subscriber::prelude::*;

    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("typst_mcp=info,warn"));

    let telemetry = crate::telemetry::Telemetry::from_env()?;
    if json {
        tracing_subscriber::registry()
            .with(filter)
            .with(tracing_subscriber::fmt::layer().json())
            .with(
                telemetry
                    .as_ref()
                    .map(|otel| tracing_opentelemetry::layer().with_tracer(otel.tracer())),
            )
            .try_init()?;
    } else {
        tracing_subscriber::registry()
            .with(filter)
            .with(tracing_subscriber::fmt::layer())
            .with(
                telemetry
                    .as_ref()
                    .map(|otel| tracing_opentelemetry::layer().with_tracer(otel.tracer())),
            )
            .try_init()?;
    }
    Ok(telemetry)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    use tower::ServiceExt;

    use super::*;
    use crate::principal::Principal;

    const SALT: &str = "0123456789abcdef0123456789abcdef";
    const ALICE: &str = "sk_alice_0123456789abcdef0123456789abcdef";
    const BOB: &str = "sk_bob_0123456789abcdef0123456789abcdef";

    #[derive(Clone, Default)]
    struct Captured(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for Captured {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().expect("log").extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn sigterm_lets_a_running_request_finish() {
        let started = Arc::new(tokio::sync::Notify::new());
        let notify = Arc::clone(&started);
        let app = axum::Router::new().route(
            "/",
            axum::routing::get(move || async move {
                notify.notify_one();
                tokio::time::sleep(Duration::from_secs(1)).await;
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let metrics_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let url = format!("http://{}/", listener.local_addr().expect("addr"));
        let server = tokio::spawn(serve_until_shutdown(
            listener,
            app,
            metrics_listener,
            axum::Router::new(),
        ));
        let request = tokio::spawn(reqwest::get(url));
        started.notified().await;
        std::process::Command::new("kill")
            .args(["-TERM", &std::process::id().to_string()])
            .status()
            .expect("kill");
        let response = request.await.expect("request task").expect("response");
        assert_eq!(response.status(), 200);
        server.await.expect("server task").expect("serve");
    }

    #[tokio::test]
    async fn a_taken_port_is_named_with_its_variable() {
        let taken = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = taken.local_addr().expect("addr");
        let error = bind(addr, "TYPST_MCP_METRICS_BIND_ADDR")
            .await
            .expect_err("taken");
        assert_eq!(
            error.to_string(),
            format!("cannot listen on {addr} (TYPST_MCP_METRICS_BIND_ADDR)")
        );
    }

    #[tokio::test]
    async fn the_access_log_records_routes_never_template_names() {
        // A unit test rather than an HTTP one: tracing caches callsite interest per
        // process, so only a binary in which nothing else reaches these callsites can
        // capture them with a thread-local subscriber.
        let captured = Captured::default();
        let writer = captured.clone();
        let _guard = tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_max_level(tracing::Level::INFO)
                .with_writer(move || writer.clone())
                .finish(),
        );

        let repo = Path::new(env!("CARGO_MANIFEST_DIR"));
        let private = tempfile::tempdir().expect("tempdir");
        let target = private.path().join("house-letter");
        std::fs::create_dir(&target).expect("mkdir");
        for entry in std::fs::read_dir(repo.join("templates/letter")).expect("letter") {
            let entry = entry.expect("entry");
            let text = std::fs::read_to_string(entry.path()).expect("text");
            std::fs::write(
                target.join(entry.file_name()),
                text.replace("name = \"letter\"", "name = \"house-letter\""),
            )
            .expect("write");
        }
        let data = tempfile::tempdir().expect("tempdir");
        let alice = Principal::Service {
            label: "alice".into(),
        }
        .tenant(SALT.as_bytes())
        .to_string();
        let env: HashMap<&str, String> = [
            ("PUBLIC_URL", "http://127.0.0.1:3000".to_owned()),
            ("TENANT_SALT", SALT.to_owned()),
            ("SIGNING_SECRET", SALT.to_owned()),
            ("API_KEYS", format!("alice:{ALICE},bob:{BOB}")),
            ("DATA_DIR", data.path().display().to_string()),
            ("TEMPLATE_DIR", repo.join("templates").display().to_string()),
            ("PRIVATE_TEMPLATE_DIR", private.path().display().to_string()),
            ("PRIVATE_TEMPLATE_TENANTS", alice),
        ]
        .into_iter()
        .collect();
        let config = Config::from_source(&|name| env.get(name).cloned()).expect("config");
        let app = Server::build(config).expect("build").logged_router();

        for key in [ALICE, BOB] {
            for (method, path) in [
                ("GET", "/api/v1/templates/house-letter"),
                ("DELETE", "/api/v1/templates/house-letter"),
                ("GET", "/no/such/route/house-letter"),
            ] {
                let request = axum::http::Request::builder()
                    .method(method)
                    .uri(path)
                    .header("authorization", format!("Bearer {key}"))
                    .body(axum::body::Body::empty())
                    .expect("request");
                app.clone().oneshot(request).await.expect("response");
            }
        }

        let log = String::from_utf8(captured.0.lock().expect("log").clone()).expect("utf8");
        assert!(log.contains("/api/v1/templates/{name}"), "{log}");
        assert!(log.contains("<unmatched>"), "{log}");
        assert!(
            !log.contains("house-letter"),
            "a template name reached the log:\n{log}"
        );
    }
}
