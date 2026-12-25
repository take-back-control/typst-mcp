# typst-mcp

Rust (`axum` + `rmcp`) server that renders PDFs with Typst: MCP at `/mcp` behind
Microsoft Entra, REST at `/api/v1` behind API keys. This repository and its images
are public. Never copy anything from a private template (text, embedded SVG paths,
fonts, previews) into the code, tests, docs or scripts.

## Verification

```sh
cargo fmt --all --check
cargo clippy --all-targets --all-features --locked -- -D warnings
cargo test --all-features --locked
cargo deny check
```

Give each checkout its own `CARGO_TARGET_DIR`. Cargo checks freshness by mtime, so a
shared one can run the test binary of another copy.

## Typst

- `typst::World` is the sandbox: `BundleWorld` serves files from an in-memory bundle, so
  Typst never gets a filesystem or a network. Do not replace it with the Typst CLI.
- One subprocess per compile, no pool. Typst's `FileId` interner leaks every path and
  panics after 65,535, `comemo`'s cache only grows, and only a process can be killed at
  the deadline. Never use `FileId::unique()`.
- `comemo` must be the version Typst resolves to, or `comemo::evict()` clears an unused
  second cache. After a bump, `cargo tree -p comemo` must show one version.
- `typst_render::render` panics on a pixmap that is too large. `predicted_pixels` must
  mirror its arithmetic exactly, and `clamp_scale` must not raise the scale again after
  the clamp.
- Diagnostic spans are byte offsets. Never slice by them: use
  `Source::lines().byte_to_line()` and `byte_to_column()`. A panic aborts the process.
- Every `CompileError` variant carries its diagnostics, also for late failures such as
  the page limit.
- An `#include`d file does not see the importer's scope, so a wrapper's body gets a
  prelude. `templates::SourceMap` subtracts those lines from diagnostics.
- PDFs carry no timestamp: the same input gives the same bytes.

## Worker

- `WORKER_THREADS` fixes rayon's pool. One thread per core would use up `RLIMIT_AS` on a
  large host.
- The worker starts from `env_clear()`; only the backtrace variables are passed on.
- `write_frame` and `read_frame` enforce the same `MAX_FRAME_BYTES`.
- Check duplicates, count and total size of an asset list from metadata before reading
  the first asset into the server.
- Take the compile slot before loading or staging any file: a waiting request must not
  hold a bundle in memory or on disk.
- Limit decompressed archive bytes including tar metadata, and the number and size of
  schema errors. Uploaded schemas are compiled only in the worker: `$ref` fan-out can
  make a small one run very long.
- A debug worker needs more memory than a release one. Raise the limit in the heavy
  test, not in the default. Memory for production is tested by `scripts/smoke.sh` on
  the real image with all fonts.

## Requests and storage

- Untrusted paths are interpreted only in `bundle.rs`. Reject them, never rewrite them.
- Caller data reaches generated Typst source only through `typst_value.rs`, as typed
  literals. Bare identifiers come from the template author's allowlist.
- Every store lookup takes `(tenant, id)`. Store ids are random, not content hashes: a
  hash would show that two tenants hold the same file.
- Lists are built from `Entry` metadata, never from stored files.
- Quota check, write and accounting happen under one lock. Entry counts are capped too.
- A private template answers exactly like a missing one: `templates::Catalog` handles
  every lookup, and metrics and audit get `private` instead of the name.
- `bounded_template_label` in `metrics.rs` lists the shipped templates; add a new one
  there. No other text from a request may become a label or an audit field.
- All failures go through `ApiError`, so REST and MCP give the same code and message. An
  expired link is 410, a link with a wrong signature 404.
- Log the matched route, never the URI: `/oauth/callback` carries a code in its query.
- Metrics keep counters and buckets, never samples.

## OAuth and MCP

- ChatGPT uses its stable callback only when the metadata advertises
  `authorization_response_iss_parameter_supported` and `/oauth/callback` returns our
  `iss` on success and error. Never forward the provider's `iss`.
- `/register` refuses a redirect URI with the RFC 7591 JSON error `invalid_redirect_uri`
  and a log line; clients show little else.
- Redirect URIs match exactly. Only `http` loopback entries ignore the port
  (RFC 8252 §7.3); an `https` or private-use entry must not.
- Sign-in state travels in signed, expiring values. Keep no table of pending logins:
  anonymous requests could fill it.
- The `kid` of a token is chosen by the caller. Check the signing algorithm first, keep
  JWKS refreshes single-flight and rate-limited, and never hold the key cache lock
  during a fetch.
- An Entra v2.0 token carries the API's client id in `aud`, not the `api://` URI, so
  `TYPST_MCP_OIDC_AUDIENCE` needs both, the URI first.
- `TYPST_MCP_PUBLIC_URL` is the OAuth issuer, the base of the resource URL and the
  allowed `Host`. `rmcp` accepts only loopback hosts by default and answers 403 after
  the token was accepted.
- API keys fail closed: a malformed entry, a duplicate label or a duplicate secret stops
  startup, and the error never contains the secret.
- A signed link works while the provider is down.
- `rmcp` builds one service per session. Read the caller from each request's
  `RequestContext.extensions`, never from the service.
- axum's `DefaultBodyLimit` does not reach the nested `/mcp` service; `rmcp` has its own limit.
- `rmcp` does not limit sessions; `session.rs` does.
- Keep `#[tool_handler(router = self.tool_router)]`; the default rebuilds the tool list
  on every call.

## Tests

- In an integration test `current_exe()` is the test harness. Use
  `SpawnConfig::for_exe(env!("CARGO_BIN_EXE_typst-mcp"))`.
- A deadline test needs a long finite computation, such as nested `range(20000)` loops.
  Typst stops `#while true {}` itself, and one huge `range(N)` runs out of memory instead.

## CI and releases

- Require the `cargo` check on `main`, never `container`: a job skipped because its
  `needs:` failed counts as passed. Keep `pull_request:` bare in
  `.github/workflows/ci.yml`: with a filter, a pull request can end up without the
  required check.
- Release: set the version in `Cargo.toml` and `CHANGELOG.md`, then push a signed
  `vX.Y.Z` tag on `main`. The tag must equal the `Cargo.toml` version. The Release
  workflow scans and publishes the image and creates the GitHub release.
