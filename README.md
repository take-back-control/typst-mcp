# typst-mcp

Renders PDFs with [Typst](https://typst.app) for an AI assistant or a service,
from named templates or from Typst source, on behalf of the signed-in caller.

Part of [Take Back Control](https://github.com/take-back-control): self-hosted MCP servers
for services you run or own.

Two doors to one renderer: MCP over Streamable HTTP at `/mcp` behind Microsoft
Entra, and a REST API at `/api/v1` behind static API keys for services. Every
compile runs in a short-lived subprocess, so Typst's process-global interners
cannot accumulate across documents.

## What it can do

| Tool | Access | What it does |
|---|---|---|
| `typst_compile` | write · additive | Compile a Typst document with no template. |
| `typst_fonts` | read | List the font families installed on this server. |
| `typst_link` | read | Mint a fresh link to a rendered document that opens in a browser without a credential. |
| `typst_render` | write · additive | Render a branded document from a named template and return its `job_id` (pass it to `typst_link` for a link a person can open) plus a preview image of the result. |
| `typst_template_schema` | read | Get a template's full JSON Schema and a worked example. |
| `typst_templates` | read | List the available document templates, with the data fields each one takes. |
| `typst_upload_template` | write · additive | Create a tenant-scoped ephemeral template from text files. |

*Access* comes from each tool's MCP annotations (`readOnlyHint`, `destructiveHint`,
`idempotentHint`, `openWorldHint`), which are set on every tool.
Clients use them to decide what to confirm with you first. Rendering, compiling and
uploading write a tenant-scoped cache entry, so they are not read-only; none of them
reaches anyone else.

**Templates.** The image ships three neutral examples, each with a JSON Schema and a working fixture:

| Template | Kind | What it renders |
|---|---|---|
| `letter` | wrapper | Business letter: letterhead, window-envelope address block, date and reference, subject, body, closing |
| `documentation` | wrapper | Technical documentation: title page, contents, numbered sections, code blocks, callouts, tables |
| `invoice` | data | Invoice from data alone: line items, tax grouped by rate, exact decimal totals |

All three take `language`: `en` (the default) or `de` for German dates and labels.

**Fonts.** Latin, Greek, Cyrillic, Chinese (Noto Sans SC), Japanese (Noto Sans JP), Korean (Noto Sans KR), Thai (Noto Sans Thai), Tamil (Noto Sans Tamil) and Arabic (Noto Naskh Arabic) text
prints with the fonts in the image. Caveat looks handwritten, also in Cyrillic. Chinese, Japanese and Korean share letters that look different: the text of the document decides
which font comes first. A template in Japanese or Korean sets `lang`, so that a name alone gets the right letters too. A render warns about characters no font has, such as
emoji. Text inside an SVG image is not checked, and Chinese prints very thin there.

A deployment can add its own templates from a second directory that only allowlisted
tenants can list or render (`TYPST_MCP_PRIVATE_TEMPLATE_DIR` with
`TYPST_MCP_PRIVATE_TEMPLATE_TENANTS`). To every other caller a private template answers
exactly as a name that does not exist, and metrics and audit logs record it only as
`private`. Callers can also upload their own templates for a week with
`typst_upload_template`. The format is described in [`docs/templates.md`](docs/templates.md).

## Quick start

```sh
docker run --rm --platform linux/amd64 -p 3000:3000 --env-file .env -v typst-data:/data ghcr.io/take-back-control/typst-mcp:latest
```

[`.env.example`](.env.example) lists every variable; copy it to `.env` and fill it in first.
The image is `linux/amd64` only. On an ARM machine, such as an Apple silicon Mac, Docker has to emulate it.

Then add `https://<your-host>/mcp` as a remote MCP server in your client. `/mcp` exists
only when `TYPST_MCP_OIDC_ISSUER` is set; with API keys alone the server offers just the
REST API.
The Entra registration (two apps: the API and a public client) is described in
[`docs/entra.md`](docs/entra.md).

## Connecting a client

| Client | How |
|---|---|
| Claude (web, desktop, mobile) | Customize → Connectors → Add → Add custom connector → `https://<your-host>/mcp` |
| ChatGPT | Plugins → + → Add custom MCP server → `https://<your-host>/mcp` (OAuth) |
| Claude Code | `claude mcp add --transport http typst https://<your-host>/mcp` |
| Other | Any client that speaks MCP Streamable HTTP; services use the REST API with an API key |

## Authentication

`/mcp` accepts Microsoft Entra access tokens, validated locally against the
issuer's signing keys: issuer, audience, tenant (when `TYPST_MCP_OIDC_TENANT_ID`
is set), the `render` scope or application role, and algorithm must all match.
For clients that require dynamic client registration, the server also fronts
Entra: RFC 8414 metadata, a `/register` shim that hands out a pre-provisioned
public client, and same-origin `/authorize` and `/token` proxies. Entra only
ever sees `{origin}/oauth/callback`, and only redirect URIs listed in
`TYPST_MCP_OAUTH_REDIRECT_URIS` are accepted. Details:
[`docs/entra.md`](docs/entra.md).

`/api/v1` accepts labelled static API keys (`TYPST_MCP_API_KEYS`), never on
`/mcp`. Rendered files are reachable through short-lived signed links.

The server stores rendered output, uploaded assets and uploaded templates in
`TYPST_MCP_DATA_DIR`, partitioned per caller (tenant) and expired by TTL. It
stores no tokens.

Clients that support [MCP Apps](https://modelcontextprotocol.io/extensions/apps/overview)
show the rendered pages with a button that opens the PDF, or the compiler's errors with
their place. The view is a static page without network access; other clients get the same
result as before.

## Configuration

Variables are prefixed `TYPST_MCP_`, except the last two and `POD_IP`. The process refuses to start if a
required secret is missing or shorter than 32 bytes, or if neither API keys nor
OIDC is configured.

| Variable | Required | Default | Meaning |
|---|---|---|---|
| `TYPST_MCP_PUBLIC_URL` | yes | — | Public origin, no trailing slash. Also the allowed `Host` and default `Origin`. |
| `TYPST_MCP_TENANT_SALT` | yes | — | At least 32 bytes. Derives per-caller storage partitions; rotating it re-partitions every tenant. |
| `TYPST_MCP_SIGNING_SECRET` | yes | — | At least 32 bytes. Keys signed download links; rotating it invalidates them. |
| `TYPST_MCP_OIDC_ISSUER` | one door | — | Entra issuer, `https://login.microsoftonline.com/<tenant-id>/v2.0`. |
| `TYPST_MCP_OIDC_AUDIENCE` | with issuer | — | Comma-separated `aud` values: the App ID URI first, then the API's client id. |
| `TYPST_MCP_OIDC_TENANT_ID` | no | — | Directory GUID checked against the token's `tid`. |
| `TYPST_MCP_OIDC_SCOPE` | no | `render` | Scope a token must carry, bare or as the full `api://…/render`. |
| `TYPST_MCP_DCR_CLIENT_ID` | no | — | Public client id that `/register` hands out; turns on the OAuth proxy. |
| `TYPST_MCP_OAUTH_REDIRECT_URIS` | with DCR | — | Client redirect URIs, comma-separated, e.g. `https://claude.ai/api/mcp/auth_callback,https://chatgpt.com/connector_platform_oauth_redirect,http://localhost/callback`. Matched exactly, except that the port of an `http` loopback entry is ignored; `http` only on loopback. |
| `TYPST_MCP_API_KEYS` | one door | — | `name:secret,…` for `/api/v1`; secrets at least 32 bytes, unique labels. |
| `TYPST_MCP_ALLOWED_ORIGINS` | no | public origin plus loopback | Browser origins `/mcp` accepts (scheme required, `:*` any port, `null` allowed). Replaces the default. |
| `TYPST_MCP_READ_ONLY` | no | `false` | `true` offers only the MCP tools that change nothing, so no rendering. |
| `TYPST_MCP_TOOLS` | no | all | Comma-separated MCP tools to offer; `*` stands for any text, as in `typst_template*`. |
| `TYPST_MCP_DISABLED_TOOLS` | no | none | Comma-separated MCP tools to switch off, also with `*`. Wins over the two settings above. A name that matches no tool stops startup. |
| `TYPST_MCP_BIND_ADDR` | no | `0.0.0.0:3000` | Listener. |
| `TYPST_MCP_METRICS_BIND_ADDR` | no | `127.0.0.1:9090`, or `$POD_IP:9090` | Separate listener serving only `GET /metrics`, without authentication. |
| `POD_IP` | no | — | Used for the metrics listener when `TYPST_MCP_METRICS_BIND_ADDR` is unset. |
| `TYPST_MCP_DATA_DIR` | no | `/data` | Tenant-partitioned store. |
| `TYPST_MCP_TEMPLATE_DIR` | no | `/usr/share/typst-mcp/templates` | Shipped templates. |
| `TYPST_MCP_PRIVATE_TEMPLATE_DIR` | no | — | Second template directory visible only to the tenants below; startup fails if set but empty. |
| `TYPST_MCP_PRIVATE_TEMPLATE_TENANTS` | with the directory | — | Comma-separated tenant ids allowed to see private templates: the 16-character id in a caller's document URLs, `/files/<id>/…`, not the Entra tenant id. |
| `TYPST_MCP_FONT_DIRS` | no | `/usr/share/fonts/typst` | Colon-separated font directories. |
| `TYPST_MCP_LOG_FORMAT` | no | `json` | `json` or `pretty`. |
| `TYPST_MCP_COMPILE_TIMEOUT` | no | `20s` | Per-compile deadline (`20`, `20s`, `15m`, `2h`, `7d`). |
| `TYPST_MCP_MAX_CONCURRENT_COMPILES` | no | CPUs, at most 4 | Parallel compile workers. |
| `TYPST_MCP_WORKER_MEMORY_BYTES` | no | `536870912` | Memory limit per compile worker. |
| `TYPST_MCP_WORKER_EXE` | no | this binary | Compile worker executable. |
| `TYPST_MCP_MAX_MCP_SESSIONS` | no | `256` | Concurrent MCP sessions; one user can hold at most 32. |
| `TYPST_MCP_MAX_BUNDLE_BYTES` | no | `8388608` | Largest compile bundle, and largest single asset. |
| `TYPST_MCP_MAX_UPLOAD_BYTES` | no | `16777216` | Largest request body, on REST and `/mcp`. |
| `TYPST_MCP_MAX_PAGES` | no | `200` | Page limit per document. |
| `TYPST_MCP_PREVIEW_MAX_PX` | no | `2000` | Preview image size limit. |
| `TYPST_MCP_SIGNED_URL_TTL` | no | `15m` | Lifetime of a signed link, at most until the document expires. |
| `TYPST_MCP_OUTPUT_TTL` | no | `2h` | Lifetime of rendered output. |
| `TYPST_MCP_ASSET_TTL` | no | `24h` | Lifetime of uploaded assets. |
| `TYPST_MCP_TEMPLATE_TTL` | no | `7d` | Lifetime of uploaded templates. |
| `TYPST_MCP_MAX_TENANT_BYTES` | no | `536870912` | Store quota per tenant. |
| `TYPST_MCP_MAX_STORE_BYTES` | no | `2147483648` | Store quota overall. |
| `TYPST_MCP_MAX_TENANT_ENTRIES` | no | `10000` | Entries per tenant. |
| `TYPST_MCP_MAX_STORE_ENTRIES` | no | `50000` | Entries overall. |
| `OTEL_EXPORTER_OTLP_ENDPOINT` | no | — | Enables OTLP/gRPC trace export. An `https` collector needs a certificate from a public CA. |
| `OTEL_SERVICE_NAME` | no | `typst-mcp` | Service name for traces. |

An MCP tool that is switched off is missing from the list and refused when called. The
REST API is not affected.

To check your settings without starting the server:

```sh
docker run --rm --platform linux/amd64 --env-file .env ghcr.io/take-back-control/typst-mcp:latest --check-config
```

## Security

- **Transport:** Streamable HTTP. `Host` is checked against the host of
  `TYPST_MCP_PUBLIC_URL` plus loopback, and `Origin` against
  `TYPST_MCP_ALLOWED_ORIGINS`; requests without `Origin` (non-browser clients)
  are accepted.
- **Logging:** method, path, status and fixed reason codes only. Never tokens, query
  strings, request bodies, document source or content. Metrics and audit events carry
  bounded labels and counts only. Do not run with `RUST_LOG=debug` in production: the
  MCP SDK logs full tool results at debug level.
- **Compile isolation:** each compile runs in a credential-free subprocess that is
  discarded afterwards, with a time and memory limit. Design, limits and threat
  controls: [`docs/security.md`](docs/security.md).
- **Image:** distroless, non-root, digest-pinned base; every release image is scanned with
  Trivy before it is published.
- Report vulnerabilities privately: see [SECURITY.md](SECURITY.md).

## Operations

Health: `GET /health` (status, version, template count, store bytes).
Metrics: `/metrics` (Prometheus) on `TYPST_MCP_METRICS_BIND_ADDR`. Rendered output is a re-creatable cache with
TTL and quotas, not durable storage; one replica with a `ReadWriteOnce` volume and
a `Recreate` rollout is the tested shape. CI builds the image, scans it and runs
`scripts/smoke.sh` against that exact image without pushing it.

## Compatibility

| | |
|---|---|
| MCP protocol | 2026-07-28 with `server/discover`, plus 2024-11-05 to 2025-11-25 via `initialize` |
| SDK | rmcp 3 |
| Rust | 1.93 |

## Development

```sh
cargo fmt --all --check
cargo clippy --all-targets --all-features --locked -- -D warnings
cargo test --all-features --locked
```

To run locally without Entra:

```sh
export TYPST_MCP_PUBLIC_URL=http://127.0.0.1:3000
export TYPST_MCP_TENANT_SALT=0123456789abcdef0123456789abcdef
export TYPST_MCP_SIGNING_SECRET=0123456789abcdef0123456789abcdef
export TYPST_MCP_API_KEYS=dev:sk_dev_0123456789abcdef0123456789abcdef
export TYPST_MCP_TEMPLATE_DIR=./templates
export TYPST_MCP_FONT_DIRS=./fonts
export TYPST_MCP_DATA_DIR=./data
export TYPST_MCP_LOG_FORMAT=pretty
cargo run
```

Then render a document over REST:

```sh
curl -H 'Authorization: Bearer sk_dev_0123456789abcdef0123456789abcdef' \
  -H 'Content-Type: application/json' -d '{"source":"= Hi"}' \
  'http://127.0.0.1:3000/api/v1/render?output=pdf' -o hi.pdf
```

Routes under `/api/v1`, all with an API key:

| Route | Parameters |
|---|---|
| `POST /render` (also `/compile`) | JSON: `source`, or `files` (`[{path, text}]`) and `main`, or `template` with `data`, `body` and `overrides`. Also `inputs` and `assets` (ids). `?output=pdf` returns the PDF instead of storing it. |
| `GET /templates` | `?include_ephemeral=false` leaves out uploaded templates. |
| `POST /templates` | Body: a tar or tar.gz of the template's files. |
| `GET /templates/{name}` | A name or `tpl_` id. Returns the schema and example. |
| `DELETE /templates/{name}` | The `tpl_` id of an uploaded template. |
| `GET /assets` | `?kind=image`, `font` or `data`; `?limit=`, default 100, at most 1000. |
| `POST /assets` | `?path=images/logo.png`, the path the document uses; optional `?kind=`. Body: the file. |
| `GET /fonts` | `?query=` filters by family name. |
| `POST /links` | JSON: `job_id`, optional `ttl_seconds` (at least 1). |

Engineering notes for contributors and agents are in [`AGENTS.md`](AGENTS.md).

## License

MIT (SPDX: `MIT`) — Copyright (c) 2026 Julian Lindner, as in [LICENSE](LICENSE). Bundled fonts keep their
own licences (SIL OFL, and Apache 2.0 for Roboto Slab): see [`fonts/LICENSES.md`](fonts/LICENSES.md).
