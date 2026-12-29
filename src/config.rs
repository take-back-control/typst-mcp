//! Configuration, read once from the environment at startup.
//!
//! Required secrets are checked here, before anything binds a port. A server that
//! boots with a missing salt and only fails on the first request is far worse than one
//! that refuses to start: the deploy looks green and the failure lands on a user.
//!
//! There are deliberately no generated defaults for the secrets. A generated tenant
//! salt would silently re-partition every caller's storage on each restart, and a
//! generated signing secret would invalidate every outstanding link — both of which
//! present as data loss rather than as the misconfiguration they are.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::time::Duration;

use thiserror::Error;

use crate::oauth_redirect;
use crate::principal::{ApiKeyConfigError, ApiKeys, TenantId};
use crate::store::Limits;
use crate::tool_access::ToolAccess;

/// Prefix for every variable this reads.
const PREFIX: &str = "TYPST_MCP_";

/// Every variable with [`PREFIX`], so that `--check-config` can name one that is misspelled.
const KNOWN: &[&str] = &[
    "PUBLIC_URL",
    "TENANT_SALT",
    "SIGNING_SECRET",
    "OIDC_ISSUER",
    "OIDC_AUDIENCE",
    "OIDC_TENANT_ID",
    "OIDC_SCOPE",
    "DCR_CLIENT_ID",
    "OAUTH_REDIRECT_URIS",
    "API_KEYS",
    "ALLOWED_ORIGINS",
    "READ_ONLY",
    "TOOLS",
    "DISABLED_TOOLS",
    "BIND_ADDR",
    "METRICS_BIND_ADDR",
    "DATA_DIR",
    "TEMPLATE_DIR",
    "PRIVATE_TEMPLATE_DIR",
    "PRIVATE_TEMPLATE_TENANTS",
    "FONT_DIRS",
    "LOG_FORMAT",
    "COMPILE_TIMEOUT",
    "MAX_CONCURRENT_COMPILES",
    "WORKER_MEMORY_BYTES",
    "WORKER_EXE",
    "MAX_MCP_SESSIONS",
    "MAX_BUNDLE_BYTES",
    "MAX_UPLOAD_BYTES",
    "MAX_PAGES",
    "PREVIEW_MAX_PX",
    "SIGNED_URL_TTL",
    "OUTPUT_TTL",
    "ASSET_TTL",
    "TEMPLATE_TTL",
    "MAX_TENANT_BYTES",
    "MAX_STORE_BYTES",
    "MAX_TENANT_ENTRIES",
    "MAX_STORE_ENTRIES",
];

/// Minimum length for a secret, in bytes.
///
/// 32 bytes of entropy. Enforced rather than documented, because a placeholder like
/// `changeme` otherwise works perfectly until someone looks.
const MIN_SECRET_BYTES: usize = 32;

/// Why the process cannot start.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ConfigError {
    #[error("{PREFIX}{name} is required but not set")]
    Missing { name: &'static str },
    #[error("{PREFIX}{name} must be at least {MIN_SECRET_BYTES} bytes; it is {actual}")]
    SecretTooShort { name: &'static str, actual: usize },
    #[error("{PREFIX}{name}={value:?} is not a valid {expected}")]
    Invalid {
        name: &'static str,
        value: String,
        expected: &'static str,
    },
    #[error(
        "{PREFIX}OAUTH_REDIRECT_URIS is required when {PREFIX}DCR_CLIENT_ID is set, \
         for example https://claude.ai/api/mcp/auth_callback"
    )]
    NoRedirectUris,
    #[error("{0}")]
    ToolAccess(String),
    #[error("POD_IP={0:?} is not a valid IP address")]
    PodIp(String),
    #[error("{PREFIX}API_KEYS: {0}")]
    ApiKeys(#[from] ApiKeyConfigError),
    #[error(
        "no credentials configured: set {PREFIX}API_KEYS, {PREFIX}OIDC_ISSUER, or both. \
         Starting without either would expose an unauthenticated renderer."
    )]
    NoCredentials,
}

/// Microsoft Entra (or any OIDC provider) settings for the MCP endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OidcConfig {
    /// e.g. `https://login.microsoftonline.com/{tenant}/v2.0`.
    pub issuer: String,
    /// The directory GUID, checked against the token's `tid`. Without it a token from
    /// any other Entra directory would validate against the same issuer.
    pub tenant_id: Option<String>,
    /// The App ID URI or client id this server accepts as `aud`.
    pub audience: String,
    /// The scope a token must carry.
    pub scope: String,
    pub extra_audiences: Vec<String>,
}

/// Everything the server needs to run.
#[derive(Debug, Clone)]
pub struct Config {
    pub public_url: String,
    pub bind_addr: SocketAddr,
    pub metrics_bind_addr: SocketAddr,
    pub data_dir: PathBuf,
    pub template_dir: PathBuf,
    /// A second template directory, mounted separately from the image, whose templates
    /// exist only for [`Self::private_template_tenants`].
    pub private_template_dir: Option<PathBuf>,
    pub private_template_tenants: Vec<TenantId>,
    pub font_dirs: Vec<PathBuf>,

    pub tenant_salt: Vec<u8>,
    pub signing_secret: Vec<u8>,
    pub signed_url_ttl: Duration,

    pub api_keys: ApiKeys,
    pub oidc: Option<OidcConfig>,
    pub dcr_client_id: Option<String>,
    pub oauth_redirect_uris: Vec<String>,
    /// Browser origins the MCP endpoint accepts in an `Origin` header, from
    /// `TYPST_MCP_ALLOWED_ORIGINS`. `None` means the default: the origin of
    /// [`Self::public_url`] plus loopback (see [`Self::mcp_allowed_origins`]).
    /// A request with no `Origin` header is never refused on this ground.
    pub allowed_origins: Option<Vec<String>>,

    /// Which MCP tools are offered. See [`crate::tool_access`].
    pub tool_access: ToolAccess,

    /// The binary to spawn for compiles. `None` re-execs this process, which is
    /// correct in production but wrong inside a test harness, where `current_exe()`
    /// is libtest rather than the server.
    pub worker_exe: Option<PathBuf>,
    pub compile_timeout: Duration,
    pub max_concurrent_compiles: usize,
    pub max_mcp_sessions: usize,
    pub worker_memory_bytes: u64,

    pub max_bundle_bytes: usize,
    pub max_upload_bytes: usize,
    pub max_pages: usize,
    pub preview_max_px: u32,

    pub limits: Limits,

    /// JSON log lines rather than human-readable ones.
    pub log_json: bool,
}

impl Config {
    /// The `Origin` values the MCP endpoint accepts (MCP Streamable HTTP: servers MUST
    /// validate `Origin` to stop DNS rebinding from a browser).
    ///
    /// `TYPST_MCP_ALLOWED_ORIGINS` when set; otherwise the origin of the public URL,
    /// with its port spelled out, plus `http://` and `https://` loopback on any port.
    /// Computed from `public_url` at the time of the call, not at parse time, so a
    /// caller that adjusts `public_url` after loading gets the matching default.
    pub fn mcp_allowed_origins(&self) -> Vec<String> {
        if let Some(explicit) = &self.allowed_origins {
            return explicit.clone();
        }
        let mut origins = Vec::new();
        if let Ok(url) = url::Url::parse(&self.public_url)
            && let Some(host) = url.host_str()
            && let Some(port) = url.port_or_known_default()
        {
            origins.push(format!("{}://{host}:{port}", url.scheme()));
        }
        for scheme in ["http", "https"] {
            for host in ["localhost", "127.0.0.1", "[::1]"] {
                origins.push(format!("{scheme}://{host}:*"));
            }
        }
        origins
    }

    /// Read from the process environment.
    pub fn from_env() -> Result<Self, ConfigError> {
        let mut config = Self::from_source(&|name| match name {
            "POD_IP" => std::env::var(name).ok(),
            _ => std::env::var(format!("{PREFIX}{name}")).ok(),
        })?;
        config.tool_access =
            ToolAccess::from_env().map_err(|error| ConfigError::ToolAccess(error.to_string()))?;
        Ok(config)
    }

    /// Read from an arbitrary source, so this is testable without touching the
    /// process environment (which is global, and racy under a parallel test runner).
    pub fn from_source(get: &dyn Fn(&str) -> Option<String>) -> Result<Self, ConfigError> {
        let public_url = required(get, "PUBLIC_URL")?
            .trim_end_matches('/')
            .to_owned();
        if !is_origin(&public_url) {
            return Err(ConfigError::Invalid {
                name: "PUBLIC_URL",
                value: public_url,
                expected: "origin such as https://typst.example.com",
            });
        }
        let tenant_salt = secret(get, "TENANT_SALT")?;
        let signing_secret = secret(get, "SIGNING_SECRET")?;

        let api_keys = match get("API_KEYS").filter(|v| !v.trim().is_empty()) {
            Some(value) => ApiKeys::parse(&value)?,
            None => ApiKeys::default(),
        };
        let dcr_client_id = get("DCR_CLIENT_ID").filter(|v| !v.trim().is_empty());
        let oauth_redirect_uris =
            if let Some(raw) = get("OAUTH_REDIRECT_URIS").filter(|v| !v.trim().is_empty()) {
                oauth_redirect::parse_allowlist(&raw, oauth_redirect::ENV_OAUTH_REDIRECT_URIS)
                    .map_err(|_| ConfigError::Invalid {
                        name: "OAUTH_REDIRECT_URIS",
                        value: raw,
                        expected: "comma-separated redirect URIs",
                    })?
            } else {
                Vec::new()
            };
        if dcr_client_id.is_some() && oauth_redirect_uris.is_empty() {
            return Err(ConfigError::NoRedirectUris);
        }
        let allowed_origins = get("ALLOWED_ORIGINS")
            .filter(|v| !v.trim().is_empty())
            .map(|raw| parse_allowed_origins(&raw))
            .transpose()?;
        let oidc = match get("OIDC_ISSUER") {
            Some(issuer) if !issuer.trim().is_empty() => {
                // `OIDC_AUDIENCE` is a list, because one deployment legitimately has
                // more than one spelling of the same audience. Entra decides which it
                // mints: a **v2.0 access token's `aud` is the API's client-ID GUID**,
                // while the App ID URI (`api://typst-mcp`) only ever appears in v1.0
                // tokens. A server that accepts just the URI rejects every real token
                // and the client loops through re-auth forever.
                //
                // The **first** entry keeps its other job: qualifying a bare scope for
                // an Entra authorize request (`api://typst-mcp` + `render`), so it must
                // stay the App ID URI. The rest are accepted for `aud` and nothing else.
                let audiences: Vec<String> = required(get, "OIDC_AUDIENCE")?
                    .split(',')
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .map(str::to_owned)
                    .collect();
                let mut audiences = audiences.into_iter();
                let Some(audience) = audiences.next() else {
                    return Err(ConfigError::Invalid {
                        name: "OIDC_AUDIENCE",
                        value: String::new(),
                        expected: "at least one audience",
                    });
                };
                let mut extra_audiences: Vec<String> = audiences.collect();
                extra_audiences.push(format!("{public_url}/mcp"));
                Some(OidcConfig {
                    issuer: issuer.trim().trim_end_matches('/').to_owned(),
                    tenant_id: get("OIDC_TENANT_ID").filter(|v| !v.trim().is_empty()),
                    audience,
                    scope: get("OIDC_SCOPE")
                        .map(|v| v.trim().to_owned())
                        .filter(|v| !v.is_empty())
                        .unwrap_or_else(|| "render".into()),
                    extra_audiences,
                })
            }
            _ => None,
        };

        let private_template_dir = get("PRIVATE_TEMPLATE_DIR")
            .filter(|v| !v.trim().is_empty())
            .map(PathBuf::from);
        let private_template_tenants =
            match get("PRIVATE_TEMPLATE_TENANTS").filter(|v| !v.trim().is_empty()) {
                Some(raw) => raw
                    .split(',')
                    .map(|id| {
                        TenantId::parse(id.trim()).ok_or_else(|| ConfigError::Invalid {
                            name: "PRIVATE_TEMPLATE_TENANTS",
                            value: raw.clone(),
                            expected: "comma-separated list of 16-character tenant ids",
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()?,
                None => Vec::new(),
            };
        // Each without the other is a configuration mistake that would fail silently:
        // private templates nobody can reach, or an allowlist granting nothing.
        match (&private_template_dir, private_template_tenants.is_empty()) {
            (Some(_), true) => {
                return Err(ConfigError::Missing {
                    name: "PRIVATE_TEMPLATE_TENANTS",
                });
            }
            (None, false) => {
                return Err(ConfigError::Missing {
                    name: "PRIVATE_TEMPLATE_DIR",
                });
            }
            _ => {}
        }

        // Refusing to start beats starting open. A renderer with neither door
        // authenticated is an anonymous compute endpoint on the public internet.
        if api_keys.is_empty() && oidc.is_none() {
            return Err(ConfigError::NoCredentials);
        }

        Ok(Self {
            allowed_origins,
            tool_access: ToolAccess::default(),
            public_url,
            bind_addr: parse(get, "BIND_ADDR", "0.0.0.0:3000", "socket address")?,
            metrics_bind_addr: metrics_bind_addr(get)?,
            data_dir: path(get, "DATA_DIR", "/data"),
            template_dir: path(get, "TEMPLATE_DIR", "/usr/share/typst-mcp/templates"),
            private_template_dir,
            private_template_tenants,
            font_dirs: get("FONT_DIRS")
                .filter(|v| !v.trim().is_empty())
                .map(|v| v.split(':').map(PathBuf::from).collect())
                .unwrap_or_else(|| vec![PathBuf::from("/usr/share/fonts/typst")]),

            tenant_salt,
            signing_secret,
            signed_url_ttl: duration(get, "SIGNED_URL_TTL", 15 * 60)?,

            api_keys,
            oidc,
            dcr_client_id,
            oauth_redirect_uris,

            worker_exe: get("WORKER_EXE")
                .filter(|v| !v.trim().is_empty())
                .map(PathBuf::from),
            compile_timeout: duration(get, "COMPILE_TIMEOUT", 20)?,
            max_concurrent_compiles: number(get, "MAX_CONCURRENT_COMPILES", default_concurrency())?,
            max_mcp_sessions: number(get, "MAX_MCP_SESSIONS", 256)?,
            worker_memory_bytes: number(get, "WORKER_MEMORY_BYTES", 512 * 1024 * 1024)?,

            max_bundle_bytes: number(get, "MAX_BUNDLE_BYTES", 8 * 1024 * 1024)?,
            max_upload_bytes: number(get, "MAX_UPLOAD_BYTES", 16 * 1024 * 1024)?,
            max_pages: number(get, "MAX_PAGES", 200)?,
            preview_max_px: number(get, "PREVIEW_MAX_PX", 2000)?,

            limits: Limits {
                output_ttl: duration(get, "OUTPUT_TTL", 2 * 60 * 60)?,
                asset_ttl: duration(get, "ASSET_TTL", 24 * 60 * 60)?,
                template_ttl: duration(get, "TEMPLATE_TTL", 7 * 24 * 60 * 60)?,
                max_tenant_bytes: number(get, "MAX_TENANT_BYTES", 512 * 1024 * 1024)?,
                max_store_bytes: number(get, "MAX_STORE_BYTES", 2 * 1024 * 1024 * 1024)?,
                max_tenant_entries: number(get, "MAX_TENANT_ENTRIES", 10_000)?,
                max_store_entries: number(get, "MAX_STORE_ENTRIES", 50_000)?,
            },

            log_json: log_json(get)?,
        })
    }

    /// An absolute URL under the public base.
    pub fn url(&self, path: &str) -> String {
        format!("{}/{}", self.public_url, path.trim_start_matches('/'))
    }

    /// The canonical MCP resource identifier: `{origin}/mcp`.
    ///
    /// RFC 9728 §3.3 and the MCP authorization spec require `resource` to match the
    /// URL the client actually connects to. claude.ai tolerates a bare origin;
    /// stricter clients reject anything that is not the exact endpoint.
    pub fn mcp_resource_url(&self) -> String {
        self.url("mcp")
    }

    /// Where the RFC 9728 protected-resource metadata lives.
    ///
    /// Path-inserted form for the `{origin}/mcp` resource
    /// (`/.well-known/oauth-protected-resource/mcp`).
    pub fn metadata_url(&self) -> String {
        self.url(".well-known/oauth-protected-resource/mcp")
    }
}

/// The names that start with [`PREFIX`] but are no setting, sorted.
pub fn unknown_settings(names: impl Iterator<Item = String>) -> Vec<String> {
    let mut unknown: Vec<String> = names
        .filter(|name| {
            name.strip_prefix(PREFIX)
                .is_some_and(|rest| !KNOWN.contains(&rest))
        })
        .collect();
    without_service_links(PREFIX, &mut unknown);
    unknown.sort_unstable();
    unknown
}

/// Kubernetes sets `…SERVICE_HOST`, `…PORT` and more by itself where a Service
/// has the name of this server.
fn without_service_links(prefix: &str, names: &mut Vec<String>) {
    if names.contains(&format!("{prefix}SERVICE_HOST")) {
        let added = [format!("{prefix}SERVICE_"), format!("{prefix}PORT")];
        names.retain(|name| !added.iter().any(|start| name.starts_with(start)));
    }
}

fn required(
    get: &dyn Fn(&str) -> Option<String>,
    name: &'static str,
) -> Result<String, ConfigError> {
    get(name)
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
        .ok_or(ConfigError::Missing { name })
}

fn secret(
    get: &dyn Fn(&str) -> Option<String>,
    name: &'static str,
) -> Result<Vec<u8>, ConfigError> {
    let value = required(get, name)?;
    if value.len() < MIN_SECRET_BYTES {
        return Err(ConfigError::SecretTooShort {
            name,
            actual: value.len(),
        });
    }
    Ok(value.into_bytes())
}

fn log_json(get: &dyn Fn(&str) -> Option<String>) -> Result<bool, ConfigError> {
    let value = get("LOG_FORMAT").unwrap_or_default();
    match value.trim().to_ascii_lowercase().as_str() {
        "" | "json" => Ok(true),
        "pretty" => Ok(false),
        _ => Err(ConfigError::Invalid {
            name: "LOG_FORMAT",
            value,
            expected: "log format; use `json` or `pretty`",
        }),
    }
}

fn path(get: &dyn Fn(&str) -> Option<String>, name: &str, default: &str) -> PathBuf {
    get(name)
        .filter(|v| !v.trim().is_empty())
        .map_or_else(|| PathBuf::from(default), PathBuf::from)
}

fn number<T>(
    get: &dyn Fn(&str) -> Option<String>,
    name: &'static str,
    default: T,
) -> Result<T, ConfigError>
where
    T: std::str::FromStr,
{
    match get(name).filter(|v| !v.trim().is_empty()) {
        None => Ok(default),
        Some(value) => value.trim().parse().map_err(|_| ConfigError::Invalid {
            name,
            value,
            expected: "number",
        }),
    }
}

fn parse<T>(
    get: &dyn Fn(&str) -> Option<String>,
    name: &'static str,
    default: &str,
    expected: &'static str,
) -> Result<T, ConfigError>
where
    T: std::str::FromStr,
{
    let value = get(name)
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| default.to_owned());
    value.trim().parse().map_err(|_| ConfigError::Invalid {
        name,
        value,
        expected,
    })
}

/// The explicit address, else port 9090 on `POD_IP`, else on loopback: the listener has
/// no authentication.
fn metrics_bind_addr(get: &dyn Fn(&str) -> Option<String>) -> Result<SocketAddr, ConfigError> {
    let set = |name| get(name).filter(|v| !v.trim().is_empty());
    let ip = match set("POD_IP") {
        Some(ip) if set("METRICS_BIND_ADDR").is_none() => {
            ip.trim().parse().map_err(|_| ConfigError::PodIp(ip))?
        }
        _ => IpAddr::from(Ipv4Addr::LOCALHOST),
    };
    let default = SocketAddr::new(ip, 9090).to_string();
    parse(get, "METRICS_BIND_ADDR", &default, "socket address")
}

/// Parse a duration written as a bare number of seconds or with a unit suffix.
///
/// `20`, `20s`, `15m`, `2h`, `7d` all work, because a deployment reads `2h` far more
/// easily than `7200` and a mistyped unit should not become a plausible wrong number.
fn duration(
    get: &dyn Fn(&str) -> Option<String>,
    name: &'static str,
    default_secs: u64,
) -> Result<Duration, ConfigError> {
    let Some(raw) = get(name).filter(|v| !v.trim().is_empty()) else {
        return Ok(Duration::from_secs(default_secs));
    };
    let value = raw.trim();
    let invalid = || ConfigError::Invalid {
        name,
        value: raw.clone(),
        expected: "duration such as 30s, 15m, 2h or 7d",
    };

    let (digits, multiplier) = match value.as_bytes().last() {
        Some(b's') => (&value[..value.len() - 1], 1),
        Some(b'm') => (&value[..value.len() - 1], 60),
        Some(b'h') => (&value[..value.len() - 1], 60 * 60),
        Some(b'd') => (&value[..value.len() - 1], 24 * 60 * 60),
        _ => (value, 1),
    };
    let amount: u64 = digits.parse().map_err(|_| invalid())?;
    amount
        .checked_mul(multiplier)
        .map(Duration::from_secs)
        .ok_or_else(invalid)
}

fn default_concurrency() -> usize {
    std::thread::available_parallelism().map_or(4, |n| n.get().min(4))
}

/// Whether `value` is `http(s)://host[:port]` and nothing more.
fn is_origin(value: &str) -> bool {
    !value.ends_with('/')
        && url::Url::parse(value).is_ok_and(|url| {
            matches!(url.scheme(), "http" | "https")
                && url.host_str().is_some()
                && url.path() == "/"
                && url.query().is_none()
                && url.fragment().is_none()
                && url.username().is_empty()
        })
}

/// Parse `ALLOWED_ORIGINS`: comma-separated, each entry `null` or `scheme://host[:port|:*]`.
///
/// The scheme is required because an origin without one matches nothing, and a list
/// that silently matches nothing would refuse every browser client with a 403 that
/// looks like a server fault.
fn parse_allowed_origins(raw: &str) -> Result<Vec<String>, ConfigError> {
    let invalid = || ConfigError::Invalid {
        name: "ALLOWED_ORIGINS",
        value: raw.to_owned(),
        expected: "comma-separated origins with a scheme (or `null`)",
    };
    let mut origins = Vec::new();
    for entry in raw.split(',').map(str::trim).filter(|e| !e.is_empty()) {
        if entry == "null" {
            origins.push(entry.to_owned());
            continue;
        }
        let base = entry.strip_suffix(":*").unwrap_or(entry);
        if !is_origin(base) {
            return Err(invalid());
        }
        origins.push(entry.to_owned());
    }
    if origins.is_empty() {
        return Err(invalid());
    }
    Ok(origins)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    const SALT: &str = "0123456789abcdef0123456789abcdef";

    fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        let mut map: HashMap<String, String> = [
            ("PUBLIC_URL", "https://typst.example.com"),
            ("TENANT_SALT", SALT),
            ("SIGNING_SECRET", SALT),
            ("API_KEYS", "alice:sk_0123456789abcdef0123456789abcdef"),
        ]
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
        for (k, v) in pairs {
            if v.is_empty() {
                map.remove(*k);
            } else {
                map.insert((*k).to_owned(), (*v).to_owned());
            }
        }
        map
    }

    fn load(pairs: &[(&str, &str)]) -> Result<Config, ConfigError> {
        let map = env(pairs);
        Config::from_source(&move |name| map.get(name).cloned())
    }

    #[test]
    fn what_kubernetes_adds_is_not_called_unknown() {
        let left = |names: &[&str]| {
            let mut names = names.iter().map(|name| format!("X_{name}")).collect();
            without_service_links("X_", &mut names);
            names
        };
        let added = ["SERVICE_HOST", "SERVICE_PORT_HTTP", "PORT", "PORT_80_TCP"];
        assert!(left(&added).is_empty());
        assert_eq!(left(&["SERVICE_HOST", "READONLY"]), ["X_READONLY"]);
        assert_eq!(left(&["PORT"]), ["X_PORT"]);
    }

    #[test]
    fn a_minimal_environment_loads_with_defaults() {
        let config = load(&[]).expect("loads");
        assert_eq!(config.bind_addr.port(), 3000);
        assert_eq!(config.compile_timeout, Duration::from_secs(20));
        assert_eq!(config.max_pages, 200);
        assert_eq!(config.preview_max_px, 2000);
        assert_eq!(config.limits.output_ttl, Duration::from_secs(2 * 60 * 60));
        assert!(config.oidc.is_none());
    }

    #[test]
    fn the_log_format_is_json_unless_set_and_a_typo_is_refused() {
        let json = |value| load(&[("LOG_FORMAT", value)]).map(|config| config.log_json);
        assert_eq!(load(&[]).map(|config| config.log_json), Ok(true));
        assert_eq!(json(" "), Ok(true));
        assert_eq!(json("JSON"), Ok(true));
        assert_eq!(json("pretty"), Ok(false));
        let err = json("prety").expect_err("must fail");
        assert!(err.to_string().contains("TYPST_MCP_LOG_FORMAT"), "{err}");
    }

    #[test]
    fn a_blank_scope_means_the_default() {
        let config = load(&[
            ("OIDC_ISSUER", "https://id.example.com"),
            ("OIDC_AUDIENCE", "api://typst-mcp"),
            ("OIDC_SCOPE", " "),
        ])
        .expect("loads");
        assert_eq!(config.oidc.expect("oidc").scope, "render");
    }

    #[test]
    fn metrics_listen_on_loopback_unless_told_otherwise() {
        let addr =
            |pairs: &[(&str, &str)]| load(pairs).map(|config| config.metrics_bind_addr.to_string());
        assert_eq!(addr(&[]).as_deref(), Ok("127.0.0.1:9090"));
        assert_eq!(
            addr(&[("POD_IP", "10.0.0.7")]).as_deref(),
            Ok("10.0.0.7:9090")
        );
        assert_eq!(
            addr(&[("POD_IP", "fd00::7")]).as_deref(),
            Ok("[fd00::7]:9090")
        );
        assert_eq!(
            addr(&[("POD_IP", "x"), ("METRICS_BIND_ADDR", "0.0.0.0:9191")]).as_deref(),
            Ok("0.0.0.0:9191")
        );
        assert_eq!(
            addr(&[("POD_IP", "x")]),
            Err(ConfigError::PodIp("x".into()))
        );
    }

    #[test]
    fn every_required_variable_is_named_when_missing() {
        for name in ["PUBLIC_URL", "TENANT_SALT", "SIGNING_SECRET"] {
            let err = load(&[(name, "")]).expect_err("must fail");
            assert_eq!(err, ConfigError::Missing { name });
            // The message has to name the full variable, or an operator has to guess.
            assert!(
                err.to_string().contains(&format!("TYPST_MCP_{name}")),
                "{err}"
            );
        }
    }

    #[test]
    fn a_public_url_that_is_not_an_origin_is_refused() {
        for value in [
            "typst.example.com",
            "ftp://typst.example.com",
            "https://typst.example.com/mcp",
            "https://typst.example.com?a=b",
        ] {
            let err = load(&[("PUBLIC_URL", value)]).expect_err("must fail");
            assert!(
                err.to_string().contains("TYPST_MCP_PUBLIC_URL"),
                "{value}: {err}"
            );
        }
        let config = load(&[("PUBLIC_URL", "https://typst.example.com/")]).expect("loads");
        assert_eq!(config.public_url, "https://typst.example.com");
    }

    #[test]
    fn short_secrets_are_refused() {
        // `changeme` would otherwise work perfectly until someone looked.
        for name in ["TENANT_SALT", "SIGNING_SECRET"] {
            let err = load(&[(name, "changeme")]).expect_err("must fail");
            assert_eq!(err, ConfigError::SecretTooShort { name, actual: 8 });
        }
    }

    #[test]
    fn malformed_and_short_api_keys_are_refused_without_echoing_the_secret() {
        for value in [
            "alice:",
            ":sk_0123456789abcdef0123456789abcdef",
            "sk_0123456789abcdef0123456789abcdef",
            "alice:short",
        ] {
            let err = load(&[("API_KEYS", value)]).expect_err("must fail");
            let message = err.to_string();
            assert!(message.contains("TYPST_MCP_API_KEYS"), "{message}");
            assert!(!message.contains(value), "secret leaked in {message}");
        }
    }

    #[test]
    fn duplicate_api_key_labels_are_refused() {
        let err = load(&[(
            "API_KEYS",
            concat!(
                "alice:sk_0123456789abcdef0123456789abcdef,",
                "alice:sk_fedcba9876543210fedcba9876543210"
            ),
        )])
        .expect_err("must fail");
        assert!(err.to_string().contains("duplicate label \"alice\""));
    }

    #[test]
    fn starting_without_any_credentials_is_refused() {
        // The failure mode this prevents is an anonymous compute endpoint on the
        // public internet that looks like a successful deploy.
        let err = load(&[("API_KEYS", "")]).expect_err("must fail");
        assert_eq!(err, ConfigError::NoCredentials);
    }

    #[test]
    fn oidc_alone_is_enough() {
        let config = load(&[
            ("API_KEYS", ""),
            ("OIDC_ISSUER", "https://login.microsoftonline.com/abc/v2.0"),
            ("OIDC_AUDIENCE", "api://typst-mcp"),
        ])
        .expect("loads");
        assert!(config.api_keys.is_empty());
        let oidc = config.oidc.expect("configured");
        assert_eq!(oidc.audience, "api://typst-mcp");
        assert_eq!(oidc.scope, "render", "scope should default");
    }

    /// Entra mints `aud` as the API's **client-ID GUID** for v2.0 access tokens; the
    /// `api://` App ID URI appears only in v1.0 tokens. Configuring one spelling and
    /// receiving the other is a total outage that looks like a client bug: every
    /// request 401s, so the client re-runs OAuth, gets a token, 401s again, forever.
    /// Both spellings name the same application, so both are accepted — and the first
    /// stays the URI because it is also what qualifies a bare scope for Entra.
    #[test]
    fn oidc_audience_accepts_a_list_and_keeps_the_uri_first() {
        let config = load(&[
            ("OIDC_ISSUER", "https://login.microsoftonline.com/abc/v2.0"),
            (
                "OIDC_AUDIENCE",
                "api://typst-mcp, 11111111-2222-3333-4444-555555555555",
            ),
        ])
        .expect("loads");
        let oidc = config.oidc.expect("configured");
        assert_eq!(
            oidc.audience, "api://typst-mcp",
            "the first entry qualifies scopes, so it must stay the App ID URI"
        );
        assert!(
            oidc.extra_audiences
                .contains(&"11111111-2222-3333-4444-555555555555".to_owned()),
            "the v2.0 GUID audience must be accepted: {:?}",
            oidc.extra_audiences
        );
        assert!(
            oidc.extra_audiences.iter().any(|a| a.ends_with("/mcp")),
            "the RFC 8707 resource audience must survive the change: {:?}",
            oidc.extra_audiences
        );
    }

    #[test]
    fn oidc_without_an_audience_is_refused() {
        // Accepting any audience would let a token minted for another application
        // authenticate here.
        let err = load(&[("OIDC_ISSUER", "https://login.microsoftonline.com/abc/v2.0")])
            .expect_err("must fail");
        assert_eq!(
            err,
            ConfigError::Missing {
                name: "OIDC_AUDIENCE"
            }
        );
    }

    #[test]
    fn a_client_id_without_redirect_uris_names_both_variables() {
        let err = load(&[("DCR_CLIENT_ID", "x")]).expect_err("must fail");
        assert_eq!(
            err.to_string(),
            "TYPST_MCP_OAUTH_REDIRECT_URIS is required when TYPST_MCP_DCR_CLIENT_ID is set, \
             for example https://claude.ai/api/mcp/auth_callback"
        );
    }

    #[test]
    fn a_misspelled_setting_is_named_and_the_example_file_is_known() {
        let unknown = |names: &[&str]| unknown_settings(names.iter().map(|n| (*n).to_owned()));
        assert_eq!(
            unknown(&["TYPST_MCP_MAX_PAGE", "PATH", "TYPST_MCP_MAX_PAGES"]),
            ["TYPST_MCP_MAX_PAGE"]
        );

        let example: Vec<&str> = include_str!("../.env.example")
            .lines()
            .filter_map(|line| line.trim_start_matches("# ").split_once('='))
            .map(|(name, _)| name)
            .filter(|name| name.starts_with(PREFIX))
            .collect();
        assert!(example.len() > 30, "{example:?}");
        assert!(unknown(&example).is_empty(), "{:?}", unknown(&example));
    }

    #[test]
    fn durations_accept_units() {
        for (value, expected) in [
            ("30", 30),
            ("30s", 30),
            ("15m", 900),
            ("2h", 7200),
            ("7d", 604_800),
            ("  2h  ", 7200),
        ] {
            let config = load(&[("COMPILE_TIMEOUT", value)]).expect("loads");
            assert_eq!(
                config.compile_timeout,
                Duration::from_secs(expected),
                "{value:?}"
            );
        }
    }

    #[test]
    fn malformed_values_name_the_variable_and_what_was_expected() {
        for (name, value, expected) in [
            ("COMPILE_TIMEOUT", "soon", "duration"),
            ("COMPILE_TIMEOUT", "10x", "duration"),
            ("MAX_PAGES", "lots", "number"),
            ("BIND_ADDR", "not-an-address", "socket"),
            ("METRICS_BIND_ADDR", "not-an-address", "socket"),
        ] {
            let err = load(&[(name, value)]).expect_err("must fail");
            let message = err.to_string();
            assert!(message.contains(name), "{message}");
            assert!(message.contains(expected), "{message}");
        }
    }

    #[test]
    fn a_duration_that_would_overflow_is_refused() {
        let err = load(&[("COMPILE_TIMEOUT", "99999999999999999999d")]).expect_err("must fail");
        assert!(matches!(err, ConfigError::Invalid { .. }), "{err:?}");
    }

    #[test]
    fn urls_are_built_without_double_slashes() {
        let config = load(&[("PUBLIC_URL", "https://typst.example.com/")]).expect("loads");
        assert_eq!(
            config.url("files/x.pdf"),
            "https://typst.example.com/files/x.pdf"
        );
        assert_eq!(
            config.url("/files/x.pdf"),
            "https://typst.example.com/files/x.pdf"
        );
        assert_eq!(config.mcp_resource_url(), "https://typst.example.com/mcp");
        assert_eq!(
            config.metadata_url(),
            "https://typst.example.com/.well-known/oauth-protected-resource/mcp"
        );
    }

    #[test]
    fn font_directories_are_colon_separated() {
        let config = load(&[("FONT_DIRS", "/a:/b:/c")]).expect("loads");
        assert_eq!(config.font_dirs.len(), 3);
        assert_eq!(config.font_dirs[2], PathBuf::from("/c"));
    }

    #[test]
    fn private_templates_need_both_a_directory_and_an_allowlist() {
        let config = load(&[
            ("PRIVATE_TEMPLATE_DIR", "/srv/private/templates"),
            (
                "PRIVATE_TEMPLATE_TENANTS",
                "0123456789abcdef, fedcba9876543210",
            ),
        ])
        .expect("loads");
        assert_eq!(
            config.private_template_dir,
            Some(PathBuf::from("/srv/private/templates"))
        );
        assert_eq!(config.private_template_tenants.len(), 2);

        // Unset is the public-only default.
        let config = load(&[]).expect("loads");
        assert!(config.private_template_dir.is_none());
        assert!(config.private_template_tenants.is_empty());

        // Either without the other would fail silently, so neither starts.
        assert!(matches!(
            load(&[("PRIVATE_TEMPLATE_DIR", "/srv/private/templates")]),
            Err(ConfigError::Missing {
                name: "PRIVATE_TEMPLATE_TENANTS"
            })
        ));
        assert!(matches!(
            load(&[("PRIVATE_TEMPLATE_TENANTS", "0123456789abcdef")]),
            Err(ConfigError::Missing {
                name: "PRIVATE_TEMPLATE_DIR"
            })
        ));
        // A tenant id is validated like any other: no path separators, fixed length.
        assert!(matches!(
            load(&[
                ("PRIVATE_TEMPLATE_DIR", "/srv/private/templates"),
                ("PRIVATE_TEMPLATE_TENANTS", "../../etc/passwd"),
            ]),
            Err(ConfigError::Invalid {
                name: "PRIVATE_TEMPLATE_TENANTS",
                ..
            })
        ));
    }

    #[test]
    fn allowed_origins_default_to_the_public_origin_plus_loopback() {
        let config = load(&[]).expect("loads");
        assert_eq!(config.allowed_origins, None);
        let origins = config.mcp_allowed_origins();
        assert_eq!(origins[0], "https://typst.example.com:443");
        assert!(origins.contains(&"http://localhost:*".to_owned()));
        assert!(origins.contains(&"http://127.0.0.1:*".to_owned()));
        assert!(origins.contains(&"http://[::1]:*".to_owned()));
    }

    #[test]
    fn allowed_origins_are_read_from_the_environment() {
        let config = load(&[(
            "ALLOWED_ORIGINS",
            "https://claude.ai, https://app.example.test:8443,null,http://localhost:*",
        )])
        .expect("loads");
        assert_eq!(
            config.mcp_allowed_origins(),
            [
                "https://claude.ai",
                "https://app.example.test:8443",
                "null",
                "http://localhost:*"
            ]
        );
    }

    #[test]
    fn an_allowed_origin_without_a_scheme_is_refused() {
        for value in [
            "claude.ai",
            "https://claude.ai/",
            "https://claude.ai/path",
            "ftp://example.test",
            ",",
        ] {
            assert!(
                matches!(
                    load(&[("ALLOWED_ORIGINS", value)]),
                    Err(ConfigError::Invalid {
                        name: "ALLOWED_ORIGINS",
                        ..
                    })
                ),
                "{value:?} must be refused"
            );
        }
    }

    /// Every setting in the code is in the README table and in [`KNOWN`], and the other
    /// way round.
    #[test]
    fn the_readme_lists_every_setting() {
        let code = include_str!("config.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap_or_default();
        // Without the list itself, which would make every name look used.
        let (before, rest) = code.split_once("const KNOWN").expect("the list");
        let (_, after) = rest.split_once("];").expect("its end");
        let mut in_code: Vec<&str> = before
            .split('"')
            .chain(after.split('"'))
            .chain(include_str!("tool_access.rs").split('"'))
            .map(|text| text.strip_prefix(PREFIX).unwrap_or(text))
            .filter(|text| {
                text.len() > 3 && text.bytes().all(|b| b.is_ascii_uppercase() || b == b'_')
            })
            .filter(|name| *name != "POD_IP" && *name != PREFIX)
            .collect();
        in_code.sort_unstable();
        in_code.dedup();
        let mut in_readme: Vec<&str> = include_str!("../README.md")
            .lines()
            .filter_map(|line| line.strip_prefix("| `TYPST_MCP_")?.split_once('`'))
            .map(|(name, _)| name)
            .collect();
        in_readme.sort_unstable();
        assert_eq!(in_code, in_readme);
        let mut known = KNOWN.to_vec();
        known.sort_unstable();
        assert_eq!(in_code, known);
    }
}
