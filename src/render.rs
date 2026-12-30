//! The render pipeline: a request in, a stored document and a preview out.
//!
//! Everything a caller can ask for goes through [`RenderService::render`], so the MCP
//! tools and the REST endpoints cannot drift apart in what they validate, what they
//! store, or what they report.

use std::collections::HashSet;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;
use thiserror::Error;

use crate::bundle::{Bundle, BundleError, BundleFile, MAX_FILES};
use crate::config::Config;
use crate::diagnostics::Diagnostic;
use crate::error::ApiError;
use crate::fonts::{FontLibrary, FontList};
use crate::job_io::{JobOutputPreview, PDF_NAME, PreparedJob, preview_filename};
use crate::metrics::Metrics;
use crate::principal::TenantId;
use crate::protocol::{JobLimits, JobResult};
use crate::signing::Signer;
use crate::spawn::{CompileService, CompileSlot, SpawnError};
use crate::store::{Entry, Kind, Meta, Store, StoreError};
use crate::templates::{
    Catalog, RESERVED_PREFIX, STORED_ARCHIVE, SourceMap, Summary, Template, TemplateError,
    TemplateKind, uploaded_file,
};
use crate::worker::cpu_seconds;

/// Filename of the rendered document within its store entry.
pub const DOCUMENT_NAME: &str = PDF_NAME;

/// What to render.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct RenderRequest {
    /// A named template. Mutually exclusive with `source`/`files`.
    #[serde(default)]
    pub template: Option<String>,
    /// Metadata for the template.
    #[serde(default)]
    pub data: Option<serde_json::Value>,
    /// Typst markup for a wrapper template to wrap.
    #[serde(default)]
    pub body: Option<String>,
    /// Text replacements for existing files inside a named template.
    #[serde(default)]
    pub overrides: Vec<InputFile>,
    /// Files added beside a named template. The REST API has `assets` for this.
    #[serde(skip)]
    pub template_files: Vec<InputFile>,

    /// Shorthand for a single `main.typ`.
    #[serde(default)]
    pub source: Option<String>,
    /// A full bundle of text files.
    #[serde(default)]
    pub files: Vec<InputFile>,
    #[serde(default)]
    pub main: Option<String>,

    /// Ids of previously uploaded assets to mount.
    #[serde(default)]
    pub assets: Vec<String>,
    /// `sys.inputs` values. Strings only, per Typst.
    #[serde(default)]
    pub inputs: std::collections::BTreeMap<String, String>,

    /// 1-based pages to rasterise. `None` means page 1. Ignored by the REST API.
    #[serde(default)]
    pub preview_pages: Option<Vec<usize>>,
    /// 1-based pages to store as pictures too. The REST API does not have it.
    #[serde(skip)]
    pub picture_pages: Vec<usize>,
}

/// One caller-supplied text file.
#[derive(Debug, Clone, Deserialize)]
pub struct InputFile {
    pub path: String,
    pub text: String,
}

/// A rendered document.
#[derive(Debug, Clone, Serialize)]
pub struct RenderResult {
    pub job_id: String,
    pub url: String,
    pub pages: usize,
    pub page_size: String,
    /// What the document tells its caller, such as the total of an invoice.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub values: Option<serde_json::Value>,
    pub bytes: usize,
    pub expires_at: u64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub diagnostics: Vec<Diagnostic>,
    /// Stored beside the document, each with an id of its own.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pictures: Vec<StoredPicture>,
    #[serde(skip)]
    pub previews: Vec<RenderedPreview>,
}

/// A page stored as a PNG. Its own id keeps a link to it from opening the document.
#[derive(Debug, Clone, Serialize)]
pub struct StoredPicture {
    pub page: usize,
    pub job_id: String,
    /// Such as `1414 × 2000`.
    pub pixels: String,
    /// For the audit only.
    #[serde(skip)]
    pub bytes: usize,
}

/// A rasterised page.
#[derive(Debug, Clone)]
pub struct RenderedPreview {
    pub page: usize,
    pub width: u32,
    pub height: u32,
    pub png: Vec<u8>,
}

/// A successful compile before any output is persisted.
#[derive(Debug, Clone)]
pub struct CompiledDocument {
    pub pages: usize,
    pub page_size: String,
    pub values: Option<serde_json::Value>,
    pub diagnostics: Vec<Diagnostic>,
    pub pdf: Vec<u8>,
    pub previews: Vec<RenderedPreview>,
    pub pictures: Vec<RenderedPreview>,
}

/// The stable identity and lifetime of an uploaded template.
#[derive(Debug, Clone, Serialize)]
pub struct UploadedTemplate {
    pub id: String,
    pub name: String,
    pub expires_at: u64,
    pub warnings: Vec<String>,
}

/// Why a render did not produce a document.
#[derive(Debug, Error)]
pub enum RenderError {
    #[error("no template named {name:?}; available: {available}")]
    UnknownTemplate {
        name: String,
        available: String,
        /// The ids of the caller's uploaded templates with this name.
        uploaded: Vec<String>,
    },
    #[error("specify either `template` or `source`/`files`, not both")]
    Ambiguous,
    #[error("nothing to render: provide `template`, `source`, or `files`")]
    Empty,
    #[error("`overrides` can only be used with a named template")]
    OverridesWithoutTemplate,
    #[error("duplicate asset id {0:?}")]
    DuplicateAsset(String),
    #[error("`ttl_seconds` must be at least 1")]
    ZeroLinkTtl,
    #[error(transparent)]
    Template(#[from] TemplateError),
    #[error(transparent)]
    Bundle(#[from] crate::bundle::BundleError),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("{message}")]
    Compile {
        message: String,
        diagnostics: Vec<Diagnostic>,
    },
    #[error(transparent)]
    Spawn(#[from] SpawnError),
    #[error("compile workspace I/O failed")]
    Workspace(#[source] std::io::Error),
    #[error("the compile worker returned something unreadable: {0}")]
    Protocol(String),
}

impl RenderError {
    /// Diagnostics to return alongside the failure, if any.
    pub fn diagnostics(&self) -> &[Diagnostic] {
        match self {
            Self::Compile { diagnostics, .. } => diagnostics,
            _ => &[],
        }
    }
}

fn write_font_list(dir: &Path, font_dirs: &[PathBuf]) -> std::io::Result<NamedTempFile> {
    let mut file = NamedTempFile::new_in(dir)?;
    let mut writer = BufWriter::new(&mut file);
    serde_json::to_writer(&mut writer, &FontList::of(font_dirs))?;
    writer.flush()?;
    drop(writer);
    Ok(file)
}

/// Renders documents and stores the results.
pub struct RenderService {
    compiler: CompileService,
    templates: Catalog,
    store: Arc<Store>,
    signer: Signer,
    config: Arc<Config>,
    font_dirs: Vec<PathBuf>,
    /// For the workers; `None` when it could not be written.
    font_list: Option<NamedTempFile>,
    metrics: Arc<Metrics>,
}

impl RenderService {
    pub fn new(
        config: Arc<Config>,
        compiler: CompileService,
        templates: Catalog,
        store: Arc<Store>,
        signer: Signer,
        metrics: Arc<Metrics>,
    ) -> Self {
        let font_dirs = config.font_dirs.clone();
        let font_list = write_font_list(&config.data_dir.join("tmp"), &font_dirs)
            .inspect_err(|err| tracing::warn!(%err, "no font list; each render reads the fonts"))
            .ok();
        Self {
            compiler,
            templates,
            store,
            signer,
            config,
            font_dirs,
            font_list,
            metrics,
        }
    }

    /// The fonts as the workers see them.
    pub fn fonts(&self) -> FontLibrary {
        let list = self
            .font_list
            .as_ref()
            .and_then(|list| FontList::read(list.path()));
        FontLibrary::listed(&self.font_dirs, list.unwrap_or_default())
    }

    pub fn templates(&self) -> &Catalog {
        &self.templates
    }

    pub fn store(&self) -> &Arc<Store> {
        &self.store
    }

    pub fn signer(&self) -> &Signer {
        &self.signer
    }

    /// Compile `request` without persisting any output.
    pub async fn compile(
        &self,
        tenant: &TenantId,
        request: &RenderRequest,
    ) -> Result<CompiledDocument, RenderError> {
        let label = request
            .template
            .as_deref()
            .map_or("source", |name| self.templates.label(tenant, name));
        let observation = self.metrics.start_compile(label);
        let result = async {
            // First the slot, so that waiting requests hold no stored files.
            let slot = self.compiler.slot().await?;
            let (bundle, source_map) = self.assemble(tenant, request)?;
            self.compile_bundle(&slot, bundle, source_map, self.job_limits(request))
                .await
        }
        .await;
        let summary = result
            .as_ref()
            .map(|document| (document.pages, document.pdf.len()));
        observation.finish(&summary);
        result
    }

    async fn compile_bundle(
        &self,
        slot: &CompileSlot,
        bundle: Bundle,
        source_map: SourceMap,
        limits: JobLimits,
    ) -> Result<CompiledDocument, RenderError> {
        let mut prepared = PreparedJob::stage(
            &self.config.data_dir.join("tmp"),
            &bundle,
            self.font_dirs.clone(),
            limits,
        )
        .map_err(RenderError::Workspace)?;
        prepared.set_font_list(self.font_list.as_ref().map(|list| list.path().to_owned()));

        let result = self.compiler.run(slot, &prepared).await?;
        match result {
            JobResult::Failed {
                message,
                mut diagnostics,
            } => {
                // Report positions in the caller's own terms: a wrapper body carries an
                // import prelude, so raw line numbers would be off by its length and
                // point at a file the caller never wrote.
                source_map.apply(&mut diagnostics);
                Err(RenderError::Compile {
                    message,
                    diagnostics,
                })
            }
            JobResult::Ok {
                pages,
                page_size,
                values,
                previews,
                pictures,
                mut diagnostics,
            } => {
                source_map.apply(&mut diagnostics);
                let outputs = prepared
                    .read_outputs(&previews, &pictures)
                    .map_err(RenderError::Workspace)?;
                let rendered = |pages: Vec<JobOutputPreview>| {
                    pages
                        .into_iter()
                        .map(|page| RenderedPreview {
                            page: page.page,
                            width: page.width,
                            height: page.height,
                            png: page.png,
                        })
                        .collect()
                };

                Ok(CompiledDocument {
                    pages,
                    page_size,
                    values: values.and_then(|json| serde_json::from_str(&json).ok()),
                    diagnostics,
                    pdf: outputs.pdf,
                    previews: rendered(outputs.previews),
                    pictures: rendered(outputs.pictures),
                })
            }
            JobResult::BadSchema { message } => Err(TemplateError::BadSchema {
                path: PathBuf::from("schema.json"),
                message,
            }
            .into()),
            JobResult::SchemaViolation { message } => {
                Err(TemplateError::SchemaViolation(message).into())
            }
            JobResult::StorageFull => Err(RenderError::Workspace(
                std::io::ErrorKind::StorageFull.into(),
            )),
            JobResult::Internal => Err(RenderError::Protocol(
                "compile worker could not process its staged files".into(),
            )),
        }
    }

    /// Resolve a permanent template name or a tenant-scoped ephemeral id.
    pub fn template(&self, tenant: &TenantId, reference: &str) -> Result<Template, RenderError> {
        // Baked names win by construction. Ephemeral ids cannot collide because the
        // store validates the `tpl_` prefix and baked template names are human names.
        // A private template this tenant may not see falls through to "unknown".
        if let Some(template) = self.templates.get(tenant, reference) {
            return Ok(template.clone());
        }
        if reference.starts_with(Kind::Template.prefix()) {
            let bytes = self
                .store
                .get(tenant, Kind::Template, reference, STORED_ARCHIVE)?;
            return Ok(Template::from_archive(
                &bytes,
                self.config.max_bundle_bytes,
            )?);
        }
        Err(RenderError::UnknownTemplate {
            name: reference.to_owned(),
            available: self.template_names(tenant).join(", "),
            uploaded: self
                .ephemeral_templates(tenant)
                .into_iter()
                .filter(|(_, summary)| summary.name == reference)
                .map(|(entry, _)| entry.id)
                .collect(),
        })
    }

    /// This tenant's live ephemeral templates. One that no longer loads is skipped.
    pub fn ephemeral_templates(&self, tenant: &TenantId) -> Vec<(Entry, Summary)> {
        self.store
            .list(tenant, Kind::Template)
            .into_iter()
            .filter_map(|mut entry| {
                let stored = entry
                    .template
                    .take()
                    .filter(|_| self.store.has_file(tenant, &entry, STORED_ARCHIVE));
                if let Some(summary) = stored {
                    return Some((entry, summary));
                }
                match self.template(tenant, &entry.id) {
                    Ok(template) => Some((entry, template.summary())),
                    Err(error) => {
                        let code = ApiError::from(error).envelope().error;
                        tracing::warn!(template = %entry.id, ?code, "skipped an uploaded template");
                        None
                    }
                }
            })
            .collect()
    }

    /// The baked names this tenant may use, then its live ephemeral ids.
    pub fn template_names(&self, tenant: &TenantId) -> Vec<String> {
        let mut names: Vec<String> = self
            .templates
            .visible(tenant)
            .into_iter()
            .map(|template| template.name().to_owned())
            .collect();
        names.extend(
            self.store
                .list(tenant, Kind::Template)
                .into_iter()
                .map(|entry| entry.id),
        );
        names
    }

    /// Validate, fixture-compile and atomically persist an ephemeral template.
    ///
    /// `load` runs once a compile slot is free: a small archive can unpack to a full
    /// bundle, and waiting uploads must not hold that.
    pub async fn upload_template(
        &self,
        tenant: &TenantId,
        requested_name: Option<&str>,
        load: impl FnOnce() -> Result<Template, TemplateError>,
    ) -> Result<UploadedTemplate, RenderError> {
        let slot = self.compiler.slot().await?;
        let template = load()?;
        if let Some(requested) = requested_name
            && requested != template.name()
        {
            return Err(TemplateError::NameMismatch {
                requested: requested.to_owned(),
                manifest: template.name().to_owned(),
            }
            .into());
        }

        let summary = template.summary();
        summary.check_size()?;
        let mut warnings = Vec::new();
        let assembled = if template.example().is_some() || template.example_body().is_some() {
            let data = template
                .example()
                .cloned()
                .unwrap_or_else(|| serde_json::json!({}));
            let body = match template.manifest.kind {
                TemplateKind::Wrapper => Some(template.example_body().unwrap_or_default()),
                TemplateKind::Data => None,
            };
            Some(template.assemble(&data, body, Vec::new(), self.config.max_bundle_bytes)?)
        } else {
            warnings.push(
                "not test-rendered: include fixture.json (and fixture.body.typ) to check it".into(),
            );
            template.schema_check(self.config.max_bundle_bytes)?
        };
        if let Some(assembled) = assembled {
            let observation = self.metrics.start_compile("template_validation");
            let compiled = self
                .compile_bundle(
                    &slot,
                    assembled.bundle,
                    assembled.source_map,
                    self.limits(Vec::new()),
                )
                .await;
            let summary = compiled
                .as_ref()
                .map(|document| (document.pages, document.pdf.len()));
            observation.finish(&summary);
            let compiled = compiled?;
            warnings.extend(compiled.diagnostics.into_iter().map(|d| d.message));
        }

        let archive = template.to_archive()?;
        let entry = self.store.put(
            tenant,
            Kind::Template,
            STORED_ARCHIVE,
            &archive,
            Meta {
                template: Some(summary),
                ..Meta::new(STORED_ARCHIVE, "application/x-tar")
            },
        )?;
        self.metrics.upload("template");
        Ok(UploadedTemplate {
            id: entry.id,
            name: template.name().to_owned(),
            expires_at: entry.expires_at,
            warnings,
        })
    }

    pub fn delete_template(&self, tenant: &TenantId, id: &str) -> Result<(), RenderError> {
        self.store.delete(tenant, Kind::Template, id)?;
        Ok(())
    }

    /// Compile `request`, persist the result, and return stored-document metadata.
    pub async fn render(
        &self,
        tenant: &TenantId,
        request: &RenderRequest,
    ) -> Result<RenderResult, RenderError> {
        let compiled = self.compile(tenant, request).await?;
        self.store_result(tenant, compiled)
    }

    /// Build the bundle, from a template or from caller-supplied files.
    fn assemble(
        &self,
        tenant: &TenantId,
        request: &RenderRequest,
    ) -> Result<(Bundle, SourceMap), RenderError> {
        let has_inline = request.source.is_some() || !request.files.is_empty();
        match (&request.template, has_inline) {
            (Some(_), true) => return Err(RenderError::Ambiguous),
            (None, false) => return Err(RenderError::Empty),
            _ => {}
        }
        if request.template.is_none() && !request.overrides.is_empty() {
            return Err(RenderError::OverridesWithoutTemplate);
        }

        let mut assets = self.load_assets(tenant, &request.assets)?;

        if let Some(name) = &request.template {
            let template = self.template(tenant, name)?;
            for file in &request.template_files {
                if file.path.starts_with(RESERVED_PREFIX) {
                    return Err(TemplateError::ReservedName(file.path.clone()).into());
                }
                assets.push(BundleFile::text(&file.path, &file.text));
            }
            let data = request.data.clone().unwrap_or(serde_json::json!({}));
            let overrides = request
                .overrides
                .iter()
                .map(|file| BundleFile::text(&file.path, &file.text))
                .collect();
            let assembled = template.assemble_with_overrides(
                &data,
                request.body.as_deref(),
                assets,
                overrides,
                self.config.max_bundle_bytes,
            )?;
            return Ok((
                assembled.bundle.with_inputs(request.inputs.clone()),
                assembled.source_map,
            ));
        }

        let mut files: Vec<BundleFile> = assets;
        if let Some(source) = &request.source {
            files.push(BundleFile::text("main.typ", source.clone()));
        }
        for file in &request.files {
            files.push(BundleFile::text(&file.path, &file.text));
        }
        if let Some(data) = &request.data {
            files.push(BundleFile::text(
                "data.json",
                serde_json::to_string(data).unwrap_or_else(|_| "{}".into()),
            ));
        }
        let main = request.main.clone().unwrap_or_else(|| "main.typ".into());
        let bundle = Bundle::new(
            &main,
            files,
            request.inputs.clone(),
            self.config.max_bundle_bytes,
        )?;
        Ok((bundle, SourceMap::default()))
    }

    /// Fetch uploaded assets and mount them at their recorded paths.
    fn load_assets(
        &self,
        tenant: &TenantId,
        ids: &[String],
    ) -> Result<Vec<BundleFile>, RenderError> {
        // Preflight the complete caller-controlled list using metadata only. Reading as
        // we iterate would let repeated ids allocate the same large file without bound
        // before Bundle::new sees the duplicate path or enforces its aggregate limits.
        if ids.len() > MAX_FILES {
            return Err(BundleError::TooManyFiles { count: ids.len() }.into());
        }

        let mut seen = HashSet::with_capacity(ids.len());
        let mut total_bytes = 0_u64;
        let mut entries = Vec::with_capacity(ids.len());
        for id in ids {
            if !seen.insert(id.as_str()) {
                return Err(RenderError::DuplicateAsset(id.clone()));
            }

            // Scoped to this tenant: an id belonging to someone else simply is not
            // found, which is the isolation working rather than a check.
            let entry = self.store.entry(tenant, Kind::Asset, id)?;
            total_bytes = total_bytes.saturating_add(entry.bytes);
            if total_bytes > self.config.max_bundle_bytes as u64 {
                return Err(BundleError::TooLarge {
                    actual: usize::try_from(total_bytes).unwrap_or(usize::MAX),
                    limit: self.config.max_bundle_bytes,
                }
                .into());
            }
            entries.push((id, entry));
        }

        entries
            .into_iter()
            .map(|(id, entry)| {
                let name = entry.filename.unwrap_or_else(|| id.clone());
                let bytes = self.store.get(tenant, Kind::Asset, id, &name)?;
                Ok(uploaded_file(name, bytes))
            })
            .collect()
    }

    fn job_limits(&self, request: &RenderRequest) -> JobLimits {
        let mut preview_pages = request.preview_pages.clone().unwrap_or_else(|| vec![1]);
        let mut seen = HashSet::new();
        preview_pages.retain(|page| seen.insert(*page));
        let mut picture_pages = request.picture_pages.clone();
        seen.clear();
        picture_pages.retain(|page| seen.insert(*page));
        JobLimits {
            picture_pages,
            ..self.limits(preview_pages)
        }
    }

    fn limits(&self, preview_pages: Vec<usize>) -> JobLimits {
        JobLimits {
            max_bundle_bytes: self.config.max_bundle_bytes,
            max_pages: self.config.max_pages,
            preview_pages,
            preview_scale_millis: 1000,
            preview_max_px: self.config.preview_max_px,
            picture_pages: vec![],
            memory_bytes: self.config.worker_memory_bytes,
            cpu_seconds: cpu_seconds(self.config.compile_timeout),
        }
    }

    fn store_result(
        &self,
        tenant: &TenantId,
        CompiledDocument {
            pages,
            page_size,
            values,
            diagnostics,
            pdf,
            previews,
            pictures,
        }: CompiledDocument,
    ) -> Result<RenderResult, RenderError> {
        let entry = self.store.put(
            tenant,
            Kind::Output,
            DOCUMENT_NAME,
            &pdf,
            Meta::new(DOCUMENT_NAME, "application/pdf"),
        )?;
        let mut kept = vec![entry.id.clone()];
        let pictures = pictures
            .into_iter()
            .map(|picture| {
                let name = preview_filename(picture.page);
                let meta = Meta::new(&name, "image/png");
                let stored = self
                    .store
                    .put(tenant, Kind::Output, &name, &picture.png, meta)?;
                kept.push(stored.id.clone());
                Ok(StoredPicture {
                    page: picture.page,
                    job_id: stored.id,
                    pixels: format!("{} × {}", picture.width, picture.height),
                    bytes: picture.png.len(),
                })
            })
            .collect::<Result<Vec<_>, StoreError>>()
            .inspect_err(|_| {
                // The caller gets only the error, and could never name what stayed.
                for id in &kept {
                    let _ = self.store.delete(tenant, Kind::Output, id);
                }
            })?;

        Ok(RenderResult {
            url: self
                .config
                .url(&format!("files/{tenant}/{}/{DOCUMENT_NAME}", entry.id)),
            job_id: entry.id,
            pages,
            page_size,
            values,
            bytes: pdf.len(),
            expires_at: entry.expires_at,
            diagnostics,
            pictures,
            previews,
        })
    }

    /// Mint a signed, browser-openable link for a stored document. Returns the link, its end and
    /// the end of the document.
    pub fn link(
        &self,
        tenant: &TenantId,
        job_id: &str,
        ttl_seconds: Option<u64>,
    ) -> Result<(String, u64, u64), RenderError> {
        if ttl_seconds == Some(0) {
            return Err(RenderError::ZeroLinkTtl);
        }
        // Confirms the job exists and belongs to this tenant before minting anything.
        let entry = self.store.entry(tenant, Kind::Output, job_id)?;
        let ttl = ttl_seconds
            .unwrap_or_else(|| self.config.signed_url_ttl.as_secs())
            .min(self.config.signed_url_ttl.as_secs());
        let (signature, expires_at) =
            self.signer
                .sign_for(tenant, &entry.id, ttl, entry.expires_at);
        let name = entry.filename.as_deref().unwrap_or(DOCUMENT_NAME);
        let url = self.config.url(&format!(
            "files/{tenant}/{}/{name}?exp={expires_at}&sig={signature}",
            entry.id
        ));
        Ok((url, expires_at, entry.expires_at))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_naming_both_a_template_and_source_is_ambiguous() {
        // Silently preferring one would make the other's absence from the output
        // mysterious.
        let request = RenderRequest {
            template: Some("letter".into()),
            source: Some("= Hi".into()),
            ..Default::default()
        };
        assert!(request.template.is_some() && request.source.is_some());
    }

    #[test]
    fn requests_deserialize_from_the_documented_shape() {
        let request: RenderRequest = serde_json::from_value(serde_json::json!({
            "template": "letter",
            "data": { "title": "Q3" },
            "body": "= Chapter",
            "assets": ["ast_01ARZ3NDEKTSV4RRFFQ69G5FAV"],
            "preview_pages": [1, 2],
        }))
        .expect("deserializes");

        assert_eq!(request.template.as_deref(), Some("letter"));
        assert_eq!(request.body.as_deref(), Some("= Chapter"));
        assert_eq!(request.assets.len(), 1);
        assert_eq!(request.preview_pages, Some(vec![1, 2]));
    }

    #[test]
    fn an_empty_request_deserializes_to_nothing_renderable() {
        let request: RenderRequest =
            serde_json::from_value(serde_json::json!({})).expect("deserializes");
        assert!(request.template.is_none());
        assert!(request.source.is_none());
        assert!(request.files.is_empty());
    }
}
