//! The MCP tool surface.
//!
//! Shaped around one loop: discover a template, render it, *look at the result*, fix
//! it, render again. The preview image block is what makes that possible — a model
//! that cannot see its own output writes plausible Typst and ships a broken layout
//! with complete confidence.
//!
//! Every tool goes through [`RenderService`], the same path the REST API uses, so the
//! two surfaces cannot disagree about what is valid or what gets stored.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
    CallToolResult, ContentBlock, Implementation, ProtocolVersion, ServerCapabilities, ServerConfig,
};
use rmcp::{ErrorData as McpError, ServerHandler, schemars, tool, tool_handler, tool_router};
use serde::Deserialize;

use rmcp::RoleServer;
use rmcp::service::RequestContext;

use crate::arguments::wrong_types;
use crate::auth::Authenticated;
use crate::bundle::BundleFile;
use crate::config::Config;
use crate::error::ApiError;
use crate::missing::{short_errors, wrong_arguments};
use crate::principal::TenantId;
use crate::render::{InputFile, RenderRequest, RenderService};
use crate::templates::Template;
use crate::tool_access::ToolAccess;
use crate::views;
use crate::world::utc_minute;

/// The protocol revision this server speaks.
///
/// Set explicitly rather than taking `ProtocolVersion::LATEST`. The two may be
/// the same revision, but pinning it here means the negotiated version is a
/// decision rather than a side effect of a dependency bump.
const PROTOCOL: ProtocolVersion = ProtocolVersion::V_2026_07_28;

/// Cap on preview pages returned in one call.
///
/// Each page is a base64 PNG in the response, and an image costs roughly 1.37 tokens
/// per byte — twice, since it stays in the transcript. Ten full-page previews would
/// cost more than the rest of the conversation put together.
const MAX_PREVIEW_PAGES: usize = 4;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct RenderArgs {
    /// Template name, e.g. `letter`, or the `tpl_` id of an uploaded template.
    /// Use `typst_templates` to see what is available.
    pub template: String,
    /// Metadata for the template, matching its schema. See `typst_template_schema`.
    #[serde(default)]
    pub data: Option<serde_json::Map<String, serde_json::Value>>,
    /// Typst markup for the template to wrap. Required for `wrapper`
    /// templates, refused for `data` templates.
    ///
    /// Write ordinary Typst, not Markdown: `= Chapter`, `== Section`, `- bullet`,
    /// `*bold*`, `_italic_`, `#link("url")[text]`, `#table(..)`, `#figure(..)`.
    /// The template's own helpers and brand colours are in scope. For the plain
    /// characters write `\$`, `\#` and `\@`.
    #[serde(default)]
    pub body: Option<String>,
    /// `sys.inputs` values available to the template. Strings only, per Typst.
    #[serde(default)]
    pub inputs: BTreeMap<String, String>,
    /// Replacements for existing text files in the template.
    #[serde(default)]
    pub overrides: Vec<TemplateTextFile>,
    /// Text files to add beside the template, such as an SVG that `body` shows with
    /// `#image("logo.svg")`. Put a PNG or JPEG in an SVG as
    /// `<image href="data:image/png;base64,..."/>`. Text inside an SVG is not checked
    /// for missing characters, and Chinese prints very thin there: put it in `body`.
    #[serde(default)]
    pub files: Vec<TemplateTextFile>,
    /// 1-based pages to return as images, at most 4. Defaults to the first page.
    #[serde(default)]
    pub preview_pages: Option<Vec<usize>>,
    /// 1-based pages to keep as large PNG pictures too, at most 4, for a person who wants
    /// a picture instead of the PDF. The answer gives each a `job_id` for `typst_link`.
    #[serde(default)]
    pub picture_pages: Option<Vec<usize>>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct CompileArgs {
    /// A complete Typst document, shorthand for one `main.typ` file. For the
    /// plain characters write `\$`, `\#` and `\@`. The answer returns what the document puts in
    /// `#metadata(..) <values>`, such as a sum or a `measure`d width, as `values`.
    /// `measure` counts the small space beside the letters too.
    #[serde(default)]
    pub source: Option<String>,
    /// A multi-file text bundle. SVG images work; binary files do not. Put a PNG or
    /// JPEG in an SVG as `<image href="data:image/png;base64,..."/>`. Text inside an
    /// SVG is not checked for missing characters, and Chinese prints very thin there:
    /// put it in the Typst source.
    #[serde(default)]
    pub files: Vec<TemplateTextFile>,
    /// Entrypoint within `files`. Defaults to `main.typ`.
    #[serde(default)]
    pub main: Option<String>,
    /// Structured data mounted as `data.json`.
    #[serde(default)]
    pub data: Option<serde_json::Value>,
    /// `sys.inputs` values. Strings only, per Typst.
    #[serde(default)]
    pub inputs: BTreeMap<String, String>,
    /// 1-based pages to return as images, at most 4. Defaults to the first page.
    #[serde(default)]
    pub preview_pages: Option<Vec<usize>>,
    /// 1-based pages to keep as large PNG pictures too, at most 4, for a person who wants
    /// a picture instead of the PDF. The answer gives each a `job_id` for `typst_link`.
    #[serde(default)]
    pub picture_pages: Option<Vec<usize>>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct TemplateArgs {
    /// Template name, or the `tpl_` id of an uploaded template.
    pub template: String,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct TemplateListArgs {
    /// Include this caller's live ephemeral templates. Defaults to true.
    #[serde(default)]
    pub include_ephemeral: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct TemplateTextFile {
    /// Bundle-relative path such as `template.toml` or `draft.typ`.
    pub path: String,
    /// UTF-8 text. SVG images work; binary files do not.
    pub text: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct UploadTemplateArgs {
    /// Draft name; must exactly match `name` in template.toml.
    pub name: String,
    /// Complete text source tree, including template.toml.
    pub files: Vec<TemplateTextFile>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct FontArgs {
    /// Part of a family name, of a script such as `Tamil`, or `monospace`.
    #[serde(default)]
    pub query: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct LinkArgs {
    /// The `job_id` of a previous render, or of one of its `pictures`.
    pub job_id: String,
    /// How long the link should stay valid, at least 1. Without it, as long as the server
    /// allows, 15 minutes unless it is set up otherwise. Never longer than the document is kept.
    #[serde(default)]
    pub ttl_seconds: Option<u64>,
}

/// The MCP service.
///
/// Holds no caller identity. The tenant is derived from each request's own
/// authenticated principal — see [`TypstMcp::tenant`] — because rmcp builds one
/// service per session and a session is not a caller. Caching the tenant on the
/// service would make two concurrent sessions able to swap identities.
#[derive(Clone)]
pub struct TypstMcp {
    render: Arc<RenderService>,
    config: Arc<Config>,
    tool_router: Arc<ToolRouter<TypstMcp>>,
}

#[tool_router]
impl TypstMcp {
    pub fn new(
        render: Arc<RenderService>,
        config: Arc<Config>,
        tool_router: Arc<ToolRouter<Self>>,
    ) -> Self {
        Self {
            render,
            config,
            tool_router,
        }
    }

    /// The tools the operator left on, each with its view.
    pub fn router(access: &ToolAccess) -> anyhow::Result<ToolRouter<Self>> {
        let mut router = Self::tool_router();
        for name in access.switched_off(&router.list_all())? {
            router.remove_route(&name);
        }
        for route in router.map.values_mut() {
            views::attach(&mut route.attr);
        }
        Ok(router)
    }

    #[cfg(test)]
    pub fn all_tools() -> Vec<rmcp::model::Tool> {
        Self::tool_router().list_all()
    }

    /// The calling tenant for this request.
    ///
    /// rmcp injects the HTTP request's `Parts` into the tool's context, and the auth
    /// middleware has already put an [`Authenticated`] there. Reading it per request
    /// is what keeps two concurrent sessions from ever seeing each other's storage.
    ///
    /// An absent principal is an error rather than a default: the only way to get here
    /// without one is a routing mistake, and inventing a tenant would turn that mistake
    /// into silent cross-tenant access.
    fn tenant(&self, ctx: &RequestContext<RoleServer>) -> Result<TenantId, McpError> {
        Ok(self.caller(ctx)?.principal.tenant(&self.config.tenant_salt))
    }

    fn caller(&self, ctx: &RequestContext<RoleServer>) -> Result<Authenticated, McpError> {
        ctx.extensions
            .get::<http::request::Parts>()
            .and_then(|parts| parts.extensions.get::<Authenticated>())
            .cloned()
            .ok_or_else(|| {
                McpError::invalid_request("this request carried no authenticated caller", None)
            })
    }

    #[tool(
        description = "Render a branded document from a named template and return its \
                       job_id (pass it to typst_link for a link a person can open) \
                       plus a preview image of the result. Look at the preview: it is how \
                       you catch a layout problem before handing the document over.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false,
        )
    )]
    async fn typst_render(
        &self,
        Parameters(args): Parameters<RenderArgs>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let request = RenderRequest {
            template: Some(args.template),
            data: args.data.map(serde_json::Value::Object),
            body: args.body,
            inputs: args.inputs,
            overrides: args
                .overrides
                .into_iter()
                .map(|file| InputFile {
                    path: file.path,
                    text: file.text,
                })
                .collect(),
            template_files: args
                .files
                .into_iter()
                .map(|file| InputFile {
                    path: file.path,
                    text: file.text,
                })
                .collect(),
            preview_pages: clamp_pages(args.preview_pages),
            picture_pages: clamp_pages(args.picture_pages).unwrap_or_default(),
            ..Default::default()
        };
        let caller = self.caller(&ctx)?;
        self.run(
            &caller.principal.tenant(&self.config.tenant_salt),
            &caller.fingerprint,
            "typst_render",
            request,
        )
        .await
    }

    #[tool(
        description = "Compile a Typst document with no template. Use this for one-off \
                       documents, or to try something out before committing it to a template. \
                       Packages (`@preview/...`) are not available: draw a chart with Typst \
                       shapes or give it as an SVG in `files`. The result is a PDF, and with \
                       `picture_pages` also pictures. \
                       The returned `url` needs the caller's token; for a link a person can \
                       open, pass job_id to typst_link.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false,
        )
    )]
    async fn typst_compile(
        &self,
        Parameters(args): Parameters<CompileArgs>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        if args.source.is_none() && args.files.is_empty() {
            return ApiError::bad_request("nothing to compile: provide `source` or `files`")
                .into_mcp_result();
        }
        let request = RenderRequest {
            source: args.source,
            files: args
                .files
                .into_iter()
                .map(|file| InputFile {
                    path: file.path,
                    text: file.text,
                })
                .collect(),
            main: args.main,
            data: args.data,
            inputs: args.inputs,
            preview_pages: clamp_pages(args.preview_pages),
            picture_pages: clamp_pages(args.picture_pages).unwrap_or_default(),
            ..Default::default()
        };
        let caller = self.caller(&ctx)?;
        self.run(
            &caller.principal.tenant(&self.config.tenant_salt),
            &caller.fingerprint,
            "typst_compile",
            request,
        )
        .await
    }

    #[tool(
        description = "List the available document templates, with the data fields each \
                       one takes.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false,
        )
    )]
    async fn typst_templates(
        &self,
        Parameters(args): Parameters<TemplateListArgs>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        json_result(crate::api::template_list(
            &self.render,
            &self.tenant(&ctx)?,
            args.include_ephemeral.unwrap_or(true),
        ))
    }

    #[tool(
        description = "Get a template's full JSON Schema and a worked example. Call this \
                       before rendering a template you have not used before.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false,
        )
    )]
    async fn typst_template_schema(
        &self,
        Parameters(args): Parameters<TemplateArgs>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let template = match self.render.template(&self.tenant(&ctx)?, &args.template) {
            Ok(template) => template,
            Err(error) => return ApiError::from(error).into_mcp_result(),
        };
        json_result(serde_json::json!({
            "name": template.name(),
            "kind": template.manifest.kind.as_str(),
            "description": template.manifest.description,
            "notice": template.manifest.notice,
            "schema": template.schema(),
            "example_data": template.example(),
            "example_body": template.example_body(),
        }))
    }

    #[tool(
        description = "Create a template of the caller's own from text files. It is kept for \
                       a limited time only; the answer says until when. Include \
                       the Typst sources and a template.toml such as:\n\n\
                       name = \"memo\"\n\
                       kind = \"wrapper\"\n\
                       entrypoint = \"memo.typ\"\n\
                       wrapper_fn = \"memo\"\n\
                       [args.title]\n\
                       arg = \"title\"\n\
                       type = \"str\"\n\n\
                       with memo.typ: #let memo(title: none, body) = { heading(title); body }\n\n\
                       A `wrapper` function takes the caller's `body` last; for kind `data` it \
                       takes only the args. An arg's type is str, int, float, bool, date, \
                       strings or ident. Optional files: schema.json (JSON Schema for `data`), \
                       fixture.json (example `data`) and fixture.body.typ (example `body`). A \
                       supplied fixture is compiled before the draft is stored; without one \
                       the draft is stored untested, with a warning.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false,
        )
    )]
    async fn typst_upload_template(
        &self,
        Parameters(args): Parameters<UploadTemplateArgs>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let started = std::time::Instant::now();
        let caller = self.caller(&ctx)?;
        let tenant = caller.principal.tenant(&self.config.tenant_salt);
        let template_name = args.name.clone();
        let source_bytes = args.files.iter().map(|file| file.text.len()).sum();
        let files = args
            .files
            .into_iter()
            .map(|file| BundleFile::text(file.path, file.text))
            .collect();
        match self
            .render
            .upload_template(&tenant, Some(&args.name), || {
                Template::from_source_files(files, self.config.max_bundle_bytes)
            })
            .await
        {
            Ok(uploaded) => {
                crate::audit::AuditEvent {
                    tenant_fp: &caller.fingerprint,
                    operation: "typst_upload_template",
                    job_id: None,
                    template: Some(&template_name),
                    bytes: source_bytes,
                    pages: 0,
                    duration_ms: started.elapsed().as_millis(),
                    outcome: "success",
                    diagnostic_count: uploaded.warnings.len(),
                }
                .emit();
                let kept_until = utc_minute(uploaded.expires_at);
                let mut answer = serde_json::to_value(uploaded)
                    .map_err(|error| McpError::internal_error(error.to_string(), None))?;
                answer["note"] = format!(
                    "Render with this id as `template`. The template is kept until {kept_until} at the \
                     latest; keep its files to upload it again after that."
                )
                .into();
                json_result(answer)
            }
            Err(error) => {
                crate::audit::AuditEvent {
                    tenant_fp: &caller.fingerprint,
                    operation: "typst_upload_template",
                    job_id: None,
                    template: Some(&template_name),
                    bytes: source_bytes,
                    pages: 0,
                    duration_ms: started.elapsed().as_millis(),
                    outcome: "error",
                    diagnostic_count: error.diagnostics().len(),
                }
                .emit();
                ApiError::from(error).into_mcp_result()
            }
        }
    }

    #[tool(
        description = "List the font families installed on this server. A render warns about \
                       an unavailable family and uses another one; this lists the ones that \
                       work, with their weights and whether they are monospace, and for scripts beyond Latin which families have them. An \
                       empty list there means that no font can print it. Chinese, Japanese and \
                       Korean share signs whose shapes differ: a document with more than one \
                       of them names the font for each part, such as \
                       `#text(font: \"Noto Sans JP\")[..]`.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false,
        )
    )]
    async fn typst_fonts(
        &self,
        Parameters(args): Parameters<FontArgs>,
    ) -> Result<CallToolResult, McpError> {
        let fonts = self.render.fonts();
        let needle = args.query.map(|q| q.to_lowercase());
        let wanted = |text: &str| {
            needle
                .as_ref()
                .is_none_or(|n| text.to_lowercase().contains(n))
        };
        let mut scripts = fonts.scripts();
        scripts.retain(|script, _| wanted(script));
        // Who asks for a script wants the weights of its fonts too.
        let of_script = |name: &String| {
            needle.is_some() && scripts.values().any(|families| families.contains(name))
        };
        let families: std::collections::BTreeMap<String, String> = fonts
            .families()
            .into_iter()
            .filter(|f| wanted(&f.name) || wanted(&f.styles) || of_script(&f.name))
            .map(|f| (f.name, f.styles))
            .collect();
        let mut answer = serde_json::json!({ "total": families.len(), "families": families });
        if !scripts.is_empty() {
            answer["scripts"] = serde_json::json!(scripts);
        }
        json_result(answer)
    }

    #[tool(
        description = "Mint a fresh link to a rendered document that opens in a browser \
                       without a credential. Use this to hand a document to a person. The \
                       server limits how long, often to minutes for a link and hours for the \
                       document; the answer says until when. A link \
                       that has ended can be replaced by a new one while the document is kept. A \
                       mail tool that attaches files by URL can take the link too, if it can \
                       reach this server.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false,
        )
    )]
    async fn typst_link(
        &self,
        Parameters(args): Parameters<LinkArgs>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        match self
            .render
            .link(&self.tenant(&ctx)?, &args.job_id, args.ttl_seconds)
        {
            Ok((url, expires_at, kept_until)) => {
                let mut answer = serde_json::json!({
                    "url": url,
                    "expires_at": expires_at,
                    "expires": utc_minute(expires_at),
                    "minutes_left": expires_at.saturating_sub(crate::signing::now()).div_ceil(60),
                    // Until then a new link can be made.
                    "document_kept_until": utc_minute(kept_until),
                });
                let asked = args
                    .ttl_seconds
                    .map(|ttl| crate::signing::now().saturating_add(ttl));
                if asked.is_some_and(|end| end > expires_at + 1) {
                    answer["note"] = "The link ends earlier than asked: this is the longest the \
                                      server allows. Tell the person to save the document before \
                                      then."
                        .into();
                }
                json_result(answer)
            }
            Err(err) => ApiError::from(err).into_mcp_result(),
        }
    }

    /// Run a render and shape the result for a model.
    async fn run(
        &self,
        tenant: &TenantId,
        tenant_fp: &str,
        operation: &'static str,
        request: RenderRequest,
    ) -> Result<CallToolResult, McpError> {
        let started = std::time::Instant::now();
        // The audit names a private template only as "private".
        let template = request
            .template
            .as_deref()
            .map(|name| self.render.templates().label(tenant, name).to_owned());
        match self.render.render(tenant, &request).await {
            Ok(result) => {
                crate::audit::AuditEvent {
                    tenant_fp,
                    operation,
                    job_id: Some(&result.job_id),
                    template: template.as_deref(),
                    bytes: result.bytes,
                    pages: result.pages,
                    duration_ms: started.elapsed().as_millis(),
                    outcome: "success",
                    diagnostic_count: result.diagnostics.len(),
                }
                .emit();
                // Each has an id of its own, which a link shows.
                for picture in &result.pictures {
                    crate::audit::AuditEvent {
                        tenant_fp,
                        operation,
                        job_id: Some(&picture.job_id),
                        template: template.as_deref(),
                        bytes: picture.bytes,
                        pages: 1,
                        duration_ms: started.elapsed().as_millis(),
                        outcome: "success",
                        diagnostic_count: 0,
                    }
                    .emit();
                }
                let shown: Vec<usize> = result.previews.iter().map(|p| p.page).collect();
                let mut answer = serde_json::json!({
                    "job_id": result.job_id,
                    "url": result.url,
                    "pages": result.pages,
                    "page_size": result.page_size,
                    "preview_pages": shown,
                    "note": result_note(result.pages, &shown, result.expires_at),
                    "bytes": result.bytes,
                    "expires_at": result.expires_at,
                    "diagnostics": result.diagnostics,
                });
                if let Some(values) = result.values {
                    answer["values"] = values;
                }
                if !result.pictures.is_empty() {
                    answer["pictures"] = serde_json::json!(result.pictures);
                }
                let mut blocks = vec![ContentBlock::json(answer)?];
                // The point of the whole tool: the model sees the page it produced.
                for preview in &result.previews {
                    blocks.push(ContentBlock::image(
                        BASE64.encode(&preview.png),
                        "image/png",
                    ));
                }
                Ok(CallToolResult::success(blocks))
            }
            // Domain failures are tool-error content, not JSON-RPC transport errors:
            // the diagnostics remain available for the model to fix and retry.
            Err(err) => {
                crate::audit::AuditEvent {
                    tenant_fp,
                    operation,
                    job_id: None,
                    template: template.as_deref(),
                    bytes: 0,
                    pages: 0,
                    duration_ms: started.elapsed().as_millis(),
                    outcome: "error",
                    diagnostic_count: err.diagnostics().len(),
                }
                .emit();
                ApiError::from(err).into_mcp_result()
            }
        }
    }
}

// `router = self.tool_router` rather than the macro's default `Self::tool_router()`,
// which would rebuild the whole tool list on every single call.
#[tool_handler(router = self.tool_router)]
impl ServerHandler for TypstMcp {
    async fn call_tool(
        &self,
        request: rmcp::model::CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<rmcp::model::CallToolResponse, McpError> {
        if let Some(answer) = wrong_arguments(
            self.tool_router.get(&request.name),
            request.arguments.as_ref(),
        ) {
            return Ok(answer.into());
        }
        let tool = self.tool_router.get(&request.name);
        if let Some(answer) = wrong_types(tool, request.arguments.as_ref()) {
            return Ok(answer.into());
        }
        let call = rmcp::handler::server::tool::ToolCallContext::new(self, request, context);
        short_errors(self.tool_router.call(call).await)
    }

    async fn list_resources(
        &self,
        _: Option<rmcp::model::PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<rmcp::model::ListResourcesResult, McpError> {
        Ok(rmcp::model::ListResourcesResult::with_all_items(
            views::list(),
        ))
    }

    async fn read_resource(
        &self,
        request: rmcp::model::ReadResourceRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<rmcp::model::ReadResourceResponse, McpError> {
        Ok(rmcp::model::ReadResourceResult::new(vec![views::read(&request.uri)?]).into())
    }

    fn get_info(&self) -> ServerConfig {
        let mut capabilities = ServerCapabilities::builder()
            .enable_tools()
            .enable_resources()
            .build();
        capabilities.extensions = Some(views::extensions());
        ServerConfig::new(capabilities)
            .with_server_info(Implementation::from_build_env())
            .with_protocol_version(PROTOCOL)
            .with_instructions(format!(
                "Renders branded PDFs with Typst.\n\n\
                 Start with `typst_templates` to see what is available, then \
                 `typst_template_schema` for the one you want; for a one-off page without a \
                 template, use `typst_compile`. `typst_render` takes the \
                 template's metadata as `data` and, for a `wrapper` template, your content as \
                 `body` — ordinary Typst markup, with the template's colours and \
                 helpers already in scope.\n\n\
                 Every render returns a preview image. Look at it. It is the only way to \
                 catch a layout problem before handing the document to someone.\n\n\
                 Compile errors come back with a file, a line and a column pointing at your \
                 own markup: read them and try again. Use `typst_link` to produce a link a \
                 person can open. On this server a link works for at most {}, and a document \
                 is kept for {}.",
                spoken(self.config.signed_url_ttl),
                spoken(self.config.limits.output_ttl),
            ))
    }
}

/// `15 minutes`, `2 hours`: whole hours where they fit.
fn spoken(time: std::time::Duration) -> String {
    let minutes = time.as_secs().div_ceil(60);
    let (count, unit) = if minutes >= 60 && minutes.is_multiple_of(60) {
        (minutes / 60, "hour")
    } else {
        (minutes, "minute")
    };
    format!("{count} {unit}{}", if count == 1 { "" } else { "s" })
}

/// Bound how many pages a caller can ask to see at once.
fn clamp_pages(pages: Option<Vec<usize>>) -> Option<Vec<usize>> {
    pages.map(|mut pages| {
        pages.truncate(MAX_PREVIEW_PAGES);
        pages
    })
}

/// What the result itself does not show: who can open `url`, and which pages have no
/// picture.
fn result_note(pages: usize, shown: &[usize], expires_at: u64) -> String {
    let mut note = format!(
        "`url` needs the caller's token; for a link a person can open, call typst_link with \
         job_id. The document is kept until {} at the latest.",
        utc_minute(expires_at)
    );
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for page in (1..=pages).filter(|page| !shown.contains(page)) {
        match ranges.last_mut() {
            Some((_, last)) if *last + 1 == page => *last = page,
            _ => ranges.push((page, page)),
        }
    }
    if !ranges.is_empty() {
        let ranges: Vec<String> = ranges
            .into_iter()
            .map(|(first, last)| {
                if first == last {
                    first.to_string()
                } else {
                    format!("{first}-{last}")
                }
            })
            .collect();
        let _ = write!(
            note,
            " Pages not shown: {}; pass preview_pages to see them.",
            ranges.join(", ")
        );
    }
    note
}

fn json_result(value: serde_json::Value) -> Result<CallToolResult, McpError> {
    Ok(CallToolResult::success(vec![ContentBlock::json(value)?]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_is_said_in_words() {
        let said = |seconds| spoken(std::time::Duration::from_secs(seconds));
        assert_eq!(said(15 * 60), "15 minutes");
        assert_eq!(said(90 * 60), "90 minutes");
        assert_eq!(said(60 * 60), "1 hour");
        assert_eq!(said(7 * 24 * 60 * 60), "168 hours");
    }

    #[test]
    fn the_protocol_version_is_pinned_to_the_current_spec() {
        // Guards against a dependency bump silently changing what we negotiate.
        assert_eq!(PROTOCOL, ProtocolVersion::V_2026_07_28);
    }

    /// Every tool with its four MCP behaviour hints, in the shared convention:
    /// `readOnlyHint` only when no state changes anywhere (a render stores a job, an
    /// upload stores a draft); `destructiveHint` only when existing data can be
    /// replaced or removed (every write here stores under a fresh id);
    /// `idempotentHint` when a repeat has no further effect; `openWorldHint` when the
    /// call reaches beyond the caller's own data (nothing here does: a link is minted
    /// for the caller's own document and nothing is sent anywhere).
    const EXPECTED_HINTS: &[(&str, bool, bool, bool, bool)] = &[
        // (name, read_only, destructive, idempotent, open_world)
        ("typst_render", false, false, false, false),
        ("typst_compile", false, false, false, false),
        ("typst_upload_template", false, false, false, false),
        ("typst_templates", true, false, true, false),
        ("typst_template_schema", true, false, true, false),
        ("typst_fonts", true, false, true, false),
        ("typst_link", true, false, true, false),
    ];

    /// The README's tool table is generated from the tools; this keeps it from
    /// drifting. Every row names a tool with the access its hints give, and
    /// every tool has a row.
    #[test]
    fn readme_tool_table_matches_expected_hints() {
        fn access(read_only: bool, destructive: bool, open_world: bool) -> String {
            let base = if read_only {
                "read"
            } else if destructive {
                "write · destructive"
            } else {
                "write · additive"
            };
            if open_world {
                format!("{base} · reaches others")
            } else {
                base.to_owned()
            }
        }
        let readme = include_str!("../README.md");
        let rows: Vec<(&str, &str)> = readme
            .lines()
            .filter_map(|line| line.strip_prefix("| `"))
            .filter_map(|line| {
                let (name, rest) = line.split_once("` | ")?;
                let (access, _) = rest.split_once(" | ")?;
                Some((name, access))
            })
            .filter(|(_, access)| access.starts_with("read") || access.starts_with("write"))
            .collect();
        for &(name, listed) in &rows {
            let row = EXPECTED_HINTS.iter().find(|row| row.0 == name);
            assert!(row.is_some(), "README lists {name}, which is not a tool");
            let &(_, read_only, destructive, _, open_world) = row.unwrap();
            assert_eq!(
                listed,
                access(read_only, destructive, open_world),
                "README access for {name}"
            );
        }
        for row in EXPECTED_HINTS {
            assert!(
                rows.iter().any(|(name, _)| *name == row.0),
                "{} has no row in the README tool table",
                row.0
            );
        }
    }

    #[test]
    fn every_tool_declares_all_four_hints_as_the_table_says() {
        let tools = TypstMcp::tool_router().list_all();
        let mut listed: Vec<&str> = tools.iter().map(|tool| tool.name.as_ref()).collect();
        listed.sort_unstable();
        let mut expected: Vec<&str> = EXPECTED_HINTS.iter().map(|row| row.0).collect();
        expected.sort_unstable();
        assert_eq!(
            listed, expected,
            "a tool was added or removed: give it a row in EXPECTED_HINTS"
        );
        for tool in &tools {
            let row = EXPECTED_HINTS
                .iter()
                .find(|row| row.0 == tool.name.as_ref())
                .expect("checked above");
            let hints = tool
                .annotations
                .as_ref()
                .unwrap_or_else(|| panic!("{} has no annotations", tool.name));
            let actual = (
                hints.read_only_hint,
                hints.destructive_hint,
                hints.idempotent_hint,
                hints.open_world_hint,
            );
            assert_eq!(
                actual,
                (Some(row.1), Some(row.2), Some(row.3), Some(row.4)),
                "{}: (readOnly, destructive, idempotent, openWorld)",
                tool.name
            );
        }
    }

    #[test]
    fn preview_pages_are_capped() {
        // Each page is a base64 PNG in the response and costs roughly 1.37 tokens per
        // byte, twice. An unbounded list would dwarf the rest of the conversation.
        let asked = Some((1..=20).collect::<Vec<usize>>());
        assert_eq!(clamp_pages(asked).expect("some").len(), MAX_PREVIEW_PAGES);
        assert_eq!(clamp_pages(None), None);
        assert_eq!(clamp_pages(Some(vec![2])), Some(vec![2]));
    }

    #[test]
    fn descriptions_say_what_a_render_really_does() {
        let tools = TypstMcp::all_tools();
        let text = |name: &str| {
            let tool = tools.iter().find(|tool| tool.name == name);
            serde_json::to_string(tool.expect("tool")).expect("JSON")
        };
        assert!(text("typst_fonts").contains("warns about an unavailable family"));
        assert!(text("typst_compile").contains("pass job_id to typst_link"));
        assert!(text("typst_render").contains("not Markdown"));
        for tool in ["typst_render", "typst_compile"] {
            assert!(text(tool).contains("data:image/png;base64"), "{tool}");
            assert!(text(tool).contains(&format!("at most {MAX_PREVIEW_PAGES}")));
        }
    }

    #[test]
    fn the_note_names_the_pages_without_a_picture() {
        assert!(!result_note(1, &[1], 0).contains("not shown"));
        assert!(result_note(7, &[2, 5], 0).contains("not shown: 1, 3-4, 6-7;"));
        assert!(result_note(3, &[], 0).contains("not shown: 1-3;"));
    }

    #[test]
    fn render_arguments_deserialize_from_the_documented_shape() {
        let args: RenderArgs = serde_json::from_value(serde_json::json!({
            "template": "letter",
            "data": { "title": "Q3 Review" },
            "body": "= Chapter",
        }))
        .expect("deserializes");
        assert_eq!(args.template, "letter");
        assert_eq!(args.preview_pages, None);
    }

    #[test]
    fn only_the_template_name_is_required() {
        // A model should be able to call this with the minimum and let the template's
        // own defaults fill in the rest.
        let args: RenderArgs =
            serde_json::from_value(serde_json::json!({ "template": "letter" })).expect("minimal");
        assert!(args.data.is_none() && args.body.is_none());
    }
}
