# Changelog

All notable changes to typst-mcp. Format: [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [Unreleased]

### Fixed

- An SVG nested thousands of levels deep gets a compile error instead of an internal error (roxmltree 0.21.3).
- An error no longer repeats an oversized argument in full.

## [0.6.0] - 2026-12-27

### Added

- Rendered pages, compile errors and a button for the PDF appear in clients that support MCP Apps. Other clients get the same result as before.
- `TYPST_MCP_READ_ONLY`, `TYPST_MCP_TOOLS` and `TYPST_MCP_DISABLED_TOOLS` choose which MCP tools the server offers.
- `--check-config` checks the settings and prints which tools are on, without starting the server.
- The server's address shows a page with instructions for connecting when opened in a browser.
- A sign-in error or an expired file link shows a readable page in a browser. Apps get the same answer as before.

### Changed

- A wrong or expired id is called what the caller knows it as (`job`, not `Output`), and `body` and `source` say how to write a plain `$`, `#` or `@`.
- A call that lacks arguments is told all of them at once, each with its description, instead of only the first name.
- The tool list is shorter: schemas no longer repeat names and empty defaults.
- MCP library rmcp 3.17. A session no longer ends while a request is running, and a malformed request is answered with 400.
- An unknown command-line option stops the start.
- A new session no longer builds the tool list again.
- Requests without any login are logged at debug level. `typst_mcp_auth_failures_total` still counts them. A wrong login is still a warning.

## [0.5.0] - 2026-12-25

### Changed

- At most 32 requests wait for a compile slot. Any more get 503 at once.
- An asset larger than `TYPST_MCP_MAX_BUNDLE_BYTES` is refused at upload. It could be stored but never used.
- At most 50 diagnostics are returned per compile, with a note that counts the rest.
- `ttl_seconds` for a link must be at least 1, and a link never outlives its document.
- An unknown `TYPST_MCP_LOG_FORMAT` stops the start instead of meaning `pretty`. An empty one means `json`.
- An uploaded template's name, version, description, notice and field names may take 8 KiB together.

### Fixed

- Listing templates no longer loads every uploaded template into memory.
- Renders and template uploads that wait for a compile slot no longer hold their files in memory and on disk.
- `/mcp` accepts requests up to `TYPST_MCP_MAX_UPLOAD_BYTES`. The limit was 4 MiB whatever the setting.
- An `https` address in `OTEL_EXPORTER_OTLP_ENDPOINT` works. The server did not start with one.
- Sign-ins keep working for up to 24 hours when the identity provider cannot be reached to refresh its keys.
- A wrapper template with `fixture.json` but no `fixture.body.typ` can be uploaded.
- `TYPST_MCP_OIDC_SCOPE` accepts the full form `api://…/render`, and an empty value means `render`. Both refused every token.
- An uploaded `.typ` asset can be imported.
- Downloading a document with an Entra token is no longer counted as an authentication failure.
- A failed write to the store no longer leaves a partial file behind.
- Compile workers have a CPU time limit, so they end even when the server was killed.

### Documentation

- `docs/templates.md` describes the template format, and the README lists the REST parameters.
- The README names the Apache 2.0 licence of Roboto Slab.

## [0.4.0] - 2026-12-23

Initial public release. The notes below are for installations that ran an earlier build.

### Before you upgrade

- Metrics listen on `127.0.0.1:9090`, or on `POD_IP` port 9090 when that is set, no longer on every interface. To scrape from elsewhere, set `TYPST_MCP_METRICS_BIND_ADDR=0.0.0.0:9090`.
- `TYPST_MCP_PUBLIC_URL` must be a bare `http` or `https` origin such as `https://typst.example.com`. With a path or without a scheme the server does not start.
- REST and MCP callers must not send `body` to a template of kind `data`, such as `invoice`. It is now an error; the text used to be dropped without notice.

### Changed

- One user can hold at most 32 MCP sessions, so one user can no longer lock out the others.
- An MCP session works only for the user who opened it. Anyone else gets 404.
- `/register` and `/token` accept at most 64 KiB.
- Without `TYPST_MCP_DCR_CLIENT_ID`, the server names the OIDC issuer as the authorization server instead of offering a sign-in that refuses every client.
- Preview images are no longer stored or counted towards the storage quota, and REST renders no longer make them.
- The tool descriptions explain `data`, `body`, uploaded templates and when to use `typst_link`.

### Removed

- The MCP tool `typst_assets` and the `assets` parameter of the MCP tools. They never worked, because assets belong to the API key that uploaded them. The REST API keeps them.

### Fixed

- A page in `preview_pages` that is repeated or does not exist no longer makes the render fail.
- An uploaded template that no longer loads is left out of the template list instead of making the whole list fail.
- The template list names every data field in a template's schema. `items` was missing for `invoice`.
- Template archives made with `tar` from a whole directory are accepted.
- An uploaded template's schema is checked under the compile time and memory limits. A small schema could block the whole server.
- An asset uploaded as `meta.json` keeps its content.
- Work files left by a server that was killed during a render are deleted at the next start.
- The server stops on SIGTERM and gives running requests up to 8 seconds to finish.
- A token whose `nbf` claim is not a number is refused (GHSA-h395-gr6q-cpjc).
- A token with the wrong audience or issuer is logged with the values it carries and the ones expected.
- `/token` answers 502 when the provider's response breaks off, instead of 200 with an empty body.
- Opening a signed link no longer counts as an authentication failure in the metrics.
