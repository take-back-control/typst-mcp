# Changelog

All notable changes to typst-mcp. Format: [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [Unreleased]

### Added

- `picture_pages` in `typst_compile` and `typst_render` keeps up to 4 pages as PNG pictures too. `typst_link` gives a link to each.
- Korean text prints, with Noto Sans KR.
- Japanese text prints in Japanese letter shapes, with Noto Sans JP. Before, it had the Chinese ones.
- Tamil text prints, with Noto Sans Tamil.
- Arabic text prints in a text font, Noto Naskh Arabic. Before, it had a monospace one with gaps inside the words.
- Caveat, a handwriting font with Latin and Cyrillic letters.
- `typst_fonts` says which fonts are monospace, and `query` also finds this word and scripts such as `Tamil`.

### Changed

- `typst_fonts` with the name of a script lists the fonts for it with their weights. Before, `families` was empty.
- The descriptions of the templates say in which languages they come.
- A document is ready sooner: the server reads the fonts once at start and no longer for every document. Fonts added to its folder later count after a restart, also in `typst_fonts`.
- `typst_fonts` with a `query` leaves out the scripts that do not match it.
- `typst_upload_template` says in `note` until when the template is kept, and `typst_link` that links are short-lived.
- The instructions say how long a link works and a document is kept on this server.
- `typst_compile` says beforehand that packages are not available.
- `typst_link` says that a mail tool can attach the document by its link.
- An invoice without tax has no tax column. Before, it said 0% in every line.
- After an error in the syntax, a warning says that names and values are only checked once it is right.

### Fixed

- A font is no longer refused because the letters `SVG ` happen to be somewhere in it. Only a font that has pictures is.

## [0.7.0] - 2026-12-30

### Breaking

- An argument that an MCP tool does not have stops the call, and the answer lists the valid names. Before, it was dropped and the call reported success.
- `typst_fonts` returns `families` as an object with the weights of each font. Before, it was a list of names.
- An uploaded font that contains SVG pictures is refused, see Security.

### Security

- A font with SVG pictures in an uploaded template, a bundle or an asset could show image files from the disk of the server to a caller with access. Such a font is now refused.

### Added

- Chinese and Thai text prints. Inside an SVG image, Chinese prints very thin. Noto Sans SC and Noto Sans Thai are part of the fonts, which makes the image 18 MB larger.
- `language: "de"` gives a letter, an invoice or a documentation German dates and labels, and an invoice German numbers.
- An invoice comes with its subtotal, tax and total as `values`. Any document can do so with `#metadata(..) <values>`.
- `typst_render` takes `files`, so that an SVG can be shown in a template. The description says how to include a PNG or JPEG.
- A render gives the page size as `page_size`. Over MCP it also lists the pages it shows as `preview_pages`, and its `note` names the pages not shown, how to get a link for a person and until when the document is kept.
- `typst_link` says when the link ends, how many minutes are left, until when the document is kept and whether the link is shorter than asked.
- `typst_fonts` says which weights each font has, and which families have Arabic, Chinese, Thai and nine other scripts.
- `--check-config` names each `TYPST_MCP_` variable that it does not know, such as a misspelled one.
- Characters that the fonts in use lack are listed in a warning. They were printed as empty boxes without a word. Text inside an SVG image is not checked.
- A warning names an SVG with a picture inside that cannot be read. Before, the picture was missing without a word.
- A template without a schema warns about data fields that it does not use. Before, a misspelt one was dropped without a word.
- A template uploaded without a fixture gets a warning that it was not test-rendered.
- Markdown headings and bold, a plain `$` and an email address in the source get a hint that says what to write.

### Changed

- `letter`: a table in the body has thin rules and a bold first row instead of a black grid.
- Wrong types, bad dates, unknown and missing top-level data fields are reported together, with the allowed names for an unknown field. Other schema errors follow once these are fixed.
- A call that lacks fields inside an object or a list is told all of them at once.
- An argument of the wrong type is named in the error, and an error about a field inside an argument starts with "The tool did not run: …".
- `typst_compile` without content asks only for `source` or `files`.
- When the disk of the server is full, the error says so (HTTP 507, `storage_full`) and the log names the cause. Before, it was "could not complete this request" (HTTP 500).
- When a port is already in use, the startup error names the address and the variable that sets it.
- The error for `TYPST_MCP_DCR_CLIENT_ID` without `TYPST_MCP_OAUTH_REDIRECT_URIS` says which variable is missing and gives an example.
- The descriptions say that a default date is the UTC date, that at most 4 pages are shown and that a render warns about a missing font.
- The start page and the README name the current menus of Claude and ChatGPT.

### Fixed

- `invoice`: amounts in currencies such as JPY have no decimals, and those in KWD or TND have three. All had two before.
- An invoice prints a unit price with up to 6 decimals. 0.085 was printed as 0.09.
- `documentation`: long words in tables are hyphenated instead of printed over each other. A long name in backticks still needs a wider column.
- A date that does not exist, such as 30 February, is reported with its field.
- An API key sent to `/mcp` is told that API keys work only on `/api/v1`. Before, the error blamed the format of the header.
- An uploaded template that is called by its name gets its id in the error, and a bundle without `main.typ` is told to use `main`.
- An image uploaded over REST without an image `Content-Type` is stored as an image.
- An SVG nested thousands of levels deep gets a compile error instead of an internal error (roxmltree 0.21.3).
- A compile message has at most 2,000 characters. Before, a value printed by `panic` came back whole.
- A schema error gives the reason and leaves out a long value, and no MCP error repeats an oversized argument in full.
- The quick start works on ARM machines, where Docker has to emulate the `linux/amd64` image.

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
