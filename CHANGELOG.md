# Changelog

All notable changes to typst-mcp. Format: [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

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
