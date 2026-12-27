# Writing a template

A template is a directory of Typst files plus a `template.toml`. The same files work in
`TYPST_MCP_TEMPLATE_DIR`, in `TYPST_MCP_PRIVATE_TEMPLATE_DIR` (one subdirectory per
template), as an upload with `typst_upload_template`, and as a tar or tar.gz sent to
`POST /api/v1/templates`. [`templates/`](../templates) holds three complete ones.

## Example

A `memo` that wraps the caller's text:

### `template.toml`

```toml
name = "memo"
kind = "wrapper"
description = "Internal memo with a title and a priority."
entrypoint = "memo.typ"
wrapper_fn = "memo"

[args.title]
arg = "title"
type = "str"

[args.sent_on]
arg = "sent-on"
type = "date"

[args.priority]
arg = "accent"
type = "ident"
map = { normal = "black", urgent = "red" }
```

### `memo.typ`

```typst
#let memo(title: none, sent-on: none, accent: black, body) = {
  set page(paper: "a4")
  text(size: 18pt, fill: accent, title)
  if sent-on != none { par(sent-on.display()) }
  body
}
```

### `schema.json`

```json
{
  "type": "object",
  "required": ["title"],
  "additionalProperties": false,
  "properties": {
    "title": { "type": "string" },
    "sent_on": { "type": "string", "format": "date" },
    "priority": { "enum": ["normal", "urgent"] }
  }
}
```

### `fixture.json`

```json
{ "title": "Office move", "sent_on": "2026-03-01", "priority": "urgent" }
```

### `fixture.body.typ`

```typst
We move on *Monday*.
```

## `template.toml`

| Field | Required | Meaning |
|---|---|---|
| `name` | yes | The name callers use. An uploaded template is addressed by its `tpl_` id instead. |
| `kind` | yes | `wrapper`: the caller sends `body` markup, which `wrapper_fn` receives as its last argument. `data`: the caller sends only `data`. |
| `entrypoint` | yes | The Typst file that defines `wrapper_fn`. |
| `wrapper_fn` | for `wrapper` | The function to call. Defaults to `render` for `data`. |
| `version`, `description`, `notice` | no | Shown in the template list. |
| `[args.<field>]` | no | Passes the `data` field `<field>` to the function. A field the caller leaves out is not passed, so the function's default applies. |

Each `[args.<field>]` has `arg`, the name of the Typst parameter, and `type`:

| `type` | JSON value | Typst value |
|---|---|---|
| `str`, `int`, `float`, `bool` | string, integer, number, boolean | the same |
| `date` | `"YYYY-MM-DD"` | `datetime` |
| `strings` | array of strings | array |
| `ident` | a key of `map` | the identifier `map` gives for it |

All of `data` is also there as a file: `#let data = json("data.json")`.

## Optional files

- `schema.json`: JSON Schema that `data` must match.
- `fixture.json`: example `data`.
- `fixture.body.typ`: example `body` for a `wrapper`.

`typst_template_schema` returns all three. An upload with a fixture is compiled before it is
stored, and one without any fixture is stored untested, with a warning. Without
`fixture.body.typ` a `wrapper` is compiled with an empty body.

File names may not start with `__`. A template has at most 64 files and
`TYPST_MCP_MAX_BUNDLE_BYTES`; its name, version, description, notice and field names
together at most 8 KiB. Typst packages (`@preview/…`) are not available.
