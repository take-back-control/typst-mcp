//! Running the compiler and turning a document into bytes.

use std::collections::HashSet;
use std::sync::Arc;

use thiserror::Error;
use typst::utils::{PicoStr, Scalar};
use typst_layout::PagedDocument;
use typst_library::diag::Warned;
use typst_library::foundations::{Datetime, Label, Selector, Smart};
use typst_library::introspection::{Introspector as _, MetadataElem};
use typst_library::layout::{Frame, FrameItem};
use typst_pdf::PdfOptions;
use typst_render::RenderOptions;

use crate::bundle::Bundle;
use crate::diagnostics::{self, Diagnostic, Severity};
use crate::fonts::FontLibrary;
use crate::templates::GENERATED_UNUSED;
use crate::world::{BundleWorld, WorldError, utc_today};

/// How many memoisation generations to keep between compiles.
///
/// `comemo`'s cache is global and grows without this; `typst-cli` evicts with the
/// same value after every compile in its watch loop. In this process a compile is
/// one-shot, so eviction is belt-and-braces — but a future in-process caller would
/// leak steadily without it, and the call is free.
const COMEMO_RETAIN: usize = 10;

/// Pixels per point of a picture for a person, before clamping: 216 dpi.
const PICTURE_SCALE: f32 = 3.0;

/// Knobs the caller controls, all of them bounded.
#[derive(Debug, Clone)]
pub struct CompileOptions {
    /// Refuse documents longer than this rather than rendering them.
    pub max_pages: usize,
    /// 1-based page numbers to rasterise. Empty means no preview.
    pub preview_pages: Vec<usize>,
    /// Requested preview scale, before clamping.
    pub preview_scale: f32,
    /// Longest edge any preview may have, in pixels.
    pub preview_max_px: u32,
    /// 1-based page numbers to rasterise at a size fit to hand to a person.
    pub picture_pages: Vec<usize>,
    /// Fixed date for `datetime.today()`. `None` uses the real UTC date.
    pub today: Option<Datetime>,
}

impl Default for CompileOptions {
    fn default() -> Self {
        Self {
            max_pages: 200,
            preview_pages: vec![1],
            preview_scale: 1.0,
            preview_max_px: 2000,
            picture_pages: vec![],
            today: None,
        }
    }
}

/// One rasterised page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preview {
    /// 1-based page number.
    pub page: usize,
    pub width: u32,
    pub height: u32,
    /// PNG bytes.
    pub png: Vec<u8>,
}

/// A successful compile.
#[derive(Debug, Clone)]
pub struct CompileOutput {
    pub pdf: Vec<u8>,
    pub pages: usize,
    /// Every size in use, in order of appearance, such as `210 × 297 mm`.
    pub page_size: String,
    /// JSON, see [`values`].
    pub values: Option<String>,
    pub previews: Vec<Preview>,
    /// Larger than the previews, for a person.
    pub pictures: Vec<Preview>,
    /// Warnings. A successful compile can still have plenty.
    pub diagnostics: Vec<Diagnostic>,
}

/// Why a compile did not produce a PDF.
#[derive(Debug, Error)]
pub enum CompileErrorKind {
    /// The document did not compile. The diagnostics are the useful part.
    #[error("compilation failed")]
    Source,
    /// The document compiled but is longer than the caller is allowed to produce.
    #[error("document has {pages} pages; the limit is {limit}")]
    TooManyPages { pages: usize, limit: usize },
    /// PDF export failed after a successful layout. Rare.
    #[error("PDF export failed")]
    Export,
    /// The page is too large to rasterise within the pixel budget.
    #[error(
        "page {page} is {width_pt:.0}x{height_pt:.0}pt, which cannot be previewed within \
         {max_px}px per side"
    )]
    PageTooLarge {
        page: usize,
        width_pt: f32,
        height_pt: f32,
        max_px: u32,
    },
    /// Rasterising a page produced no image.
    #[error("could not encode a preview for page {page}")]
    Preview { page: usize },
    /// A bundle path the compiler itself refused.
    #[error(transparent)]
    World(#[from] WorldError),
}

/// A failed compile, with everything the compiler had to say about it.
///
/// One shape for every failure, so warnings gathered before a late failure are not lost.
#[derive(Debug, Error)]
#[error("{kind}")]
pub struct CompileError {
    pub kind: CompileErrorKind,
    /// Errors first, then warnings. For [`CompileErrorKind::Source`] this *is* the
    /// result: the caller reads it and fixes their document.
    diagnostics: Vec<Diagnostic>,
}

impl CompileError {
    fn new(kind: impl Into<CompileErrorKind>) -> Self {
        Self {
            kind: kind.into(),
            diagnostics: Vec::new(),
        }
    }

    fn with(kind: impl Into<CompileErrorKind>, diagnostics: Vec<Diagnostic>) -> Self {
        Self {
            kind: kind.into(),
            diagnostics,
        }
    }

    /// Append warnings gathered before the failure.
    fn extend(mut self, warnings: Vec<Diagnostic>) -> Self {
        self.diagnostics.extend(warnings);
        self
    }

    /// Everything to report: the compiler's own diagnostics, or a synthesised one
    /// describing the failure when the compiler had nothing to say.
    pub fn diagnostics(&self) -> Vec<Diagnostic> {
        if self
            .diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error)
        {
            return self.diagnostics.clone();
        }
        let mut all = vec![Diagnostic::bare(Severity::Error, self.kind.to_string())];
        all.extend(self.diagnostics.iter().cloned());
        all
    }
}

impl From<WorldError> for CompileError {
    fn from(err: WorldError) -> Self {
        Self::new(CompileErrorKind::World(err))
    }
}

/// Compile a bundle to a PDF, plus any requested page previews.
pub fn compile(
    bundle: &Bundle,
    fonts: Arc<FontLibrary>,
    opts: &CompileOptions,
) -> Result<CompileOutput, CompileError> {
    let today = opts.today.or_else(utc_today);
    let world = BundleWorld::new(bundle, fonts, today)?;
    let result = compile_in(&world, opts);

    // Always evict, including on the error path: a failed compile populates the cache
    // just as a successful one does.
    comemo::evict(COMEMO_RETAIN);
    result
}

fn compile_in(world: &BundleWorld, opts: &CompileOptions) -> Result<CompileOutput, CompileError> {
    let Warned { output, warnings } = typst::compile::<PagedDocument>(world);
    let mut warnings = diagnostics::collect(world, &warnings);

    let document = match output {
        Ok(doc) => doc,
        Err(errors) => {
            // Errors first: whoever reads this wants the failure, not the warnings.
            let syntax = errors.iter().any(|error| world.is_syntax_error(error));
            let mut errors = diagnostics::collect(world, &errors);
            if syntax {
                errors.push(Diagnostic::bare(
                    Severity::Warning,
                    "only the syntax was checked; wrong names and values show once it is right",
                ));
            }
            return Err(CompileError::with(CompileErrorKind::Source, errors).extend(warnings));
        }
    };

    // First, so that a flood of other warnings cannot cut it off.
    warnings.splice(0..0, unreadable_pictures(world));
    warnings.splice(0..0, unused_fields(world));
    warnings.splice(0..0, missing_glyphs(&document));

    let values = match values(&document) {
        Some(json) if json.len() > MAX_VALUES => {
            warnings.push(Diagnostic::bare(
                Severity::Warning,
                format!("the metadata labelled <values> is left out: more than {MAX_VALUES} bytes"),
            ));
            None
        }
        values => values,
    };

    // Everything past here can still fail, and the warnings gathered above have to
    // survive that: `.extend(warnings)` on the single error path is what guarantees it.
    export(&document, world, opts)
        .map_err(|err| err.extend(warnings.clone()))
        .map(|(pdf, pages, [previews, pictures])| CompileOutput {
            pdf,
            pages,
            page_size: page_size(&document),
            values,
            previews,
            pictures,
            diagnostics: warnings,
        })
}

/// The longest answer of [`values`], in bytes.
const MAX_VALUES: usize = 4000;

/// What a document tells its caller: the first `#metadata(..) <values>`, as JSON.
fn values(document: &PagedDocument) -> Option<String> {
    let label = Label::new(PicoStr::intern("values"))?;
    document
        .introspector()
        .query(&Selector::Label(label))
        .iter()
        .find_map(|found| found.to_packed::<MetadataElem>())
        .and_then(|found| serde_json::to_string(&found.value).ok())
}

/// Names the SVG files with a picture inside that cannot be read. The SVG
/// library leaves such a picture out without a word.
fn unreadable_pictures(world: &BundleWorld) -> Option<Diagnostic> {
    let broken: Vec<String> = world
        .files_read()
        .into_iter()
        .filter_map(|(path, content)| Some((path, std::str::from_utf8(content).ok()?)))
        .filter(|(_, text)| text.contains("<svg") || text.contains(":svg"))
        .filter(|(_, svg)| crate::pictures::has_unreadable(svg))
        .map(|(path, _)| format!("`{path}`"))
        .take(5)
        .collect();
    (!broken.is_empty()).then(|| {
        Diagnostic::bare(
            Severity::Warning,
            format!(
                "a picture inside {} cannot be read and may be missing in the document; it must \
                 be a PNG, JPEG, GIF, WebP or SVG file whose `data:` address names that type",
                broken.join(", ")
            ),
        )
    })
}

/// The note about data fields that the template has no argument for, unless
/// the document read them from the data file itself.
fn unused_fields(world: &BundleWorld) -> Option<Diagnostic> {
    let note = world.text(GENERATED_UNUSED)?;
    let read = world
        .files_read()
        .iter()
        .any(|(path, _)| *path == "data.json");
    (!read).then(|| Diagnostic::bare(Severity::Warning, note))
}

/// Most characters named in the warning about missing glyphs.
const MAX_MISSING_LISTED: usize = 40;

/// A warning that lists the characters no font could draw. Typst prints an empty box
/// for each and says nothing.
fn missing_glyphs(document: &PagedDocument) -> Option<Diagnostic> {
    fn walk(frame: &Frame, seen: &mut HashSet<char>, missing: &mut Vec<char>) {
        for (_, item) in frame.items() {
            match item {
                FrameItem::Group(group) => walk(&group.frame, seen, missing),
                FrameItem::Text(text) => {
                    for glyph in text.glyphs.iter().filter(|glyph| glyph.id == 0) {
                        for ch in text.text.get(glyph.range()).unwrap_or_default().chars() {
                            if !ch.is_whitespace() && !ch.is_control() && seen.insert(ch) {
                                missing.push(ch);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    let (mut seen, mut missing) = (HashSet::new(), Vec::new());
    for page in document.pages() {
        walk(&page.frame, &mut seen, &mut missing);
    }
    if missing.is_empty() {
        return None;
    }
    let listed: String = missing.iter().take(MAX_MISSING_LISTED).collect();
    let more = match missing.len().saturating_sub(MAX_MISSING_LISTED) {
        0 => String::new(),
        more => format!(" and {more} more"),
    };
    Some(Diagnostic::bare(
        Severity::Warning,
        format!(
            "the fonts in use lack these characters, so they print as empty boxes: {listed}{more}"
        ),
    ))
}

/// The page sizes in whole millimetres, at most three of them.
fn page_size(document: &PagedDocument) -> String {
    let mut sizes: Vec<String> = Vec::new();
    for page in document.pages() {
        let size = page.frame.size();
        let size = format!("{:.0} × {:.0} mm", size.x.to_mm(), size.y.to_mm());
        if !sizes.contains(&size) {
            if sizes.len() == 3 {
                sizes.push("…".to_owned());
                break;
            }
            sizes.push(size);
        }
    }
    sizes.join(", ")
}

/// The PDF, its pages, and the previews and pictures of them.
type Exported = (Vec<u8>, usize, [Vec<Preview>; 2]);

/// Everything after a successful layout: cap, PDF, previews, pictures.
fn export(
    document: &PagedDocument,
    world: &BundleWorld,
    opts: &CompileOptions,
) -> Result<Exported, CompileError> {
    let pages = document.pages().len();
    if pages > opts.max_pages {
        return Err(CompileError::new(CompileErrorKind::TooManyPages {
            pages,
            limit: opts.max_pages,
        }));
    }

    // No timestamp, ever: it is the only nondeterministic field in the output, and
    // leaving it unset makes the PDF a pure function of the input. That is what lets
    // `output_is_reproducible` be a one-line assertion rather than a fuzzy diff.
    let pdf_options = PdfOptions {
        ident: Smart::Auto,
        timestamp: None,
        ..Default::default()
    };

    let pdf = typst_pdf::pdf(document, &pdf_options).map_err(|errors| {
        CompileError::with(
            CompileErrorKind::Export,
            diagnostics::collect(world, &errors),
        )
    })?;

    let max_px = opts.preview_max_px;
    let previews = rasterise(document, &opts.preview_pages, opts.preview_scale, max_px)?;
    let pictures = rasterise(document, &opts.picture_pages, PICTURE_SCALE, max_px)?;
    Ok((pdf, pages, [previews, pictures]))
}

fn rasterise(
    document: &PagedDocument,
    pages: &[usize],
    scale: f32,
    max_px: u32,
) -> Result<Vec<Preview>, CompileError> {
    let mut previews = Vec::with_capacity(pages.len());

    for &number in pages {
        // The caller cannot know the page count beforehand, so a missing page is skipped.
        let Some(page) = number
            .checked_sub(1)
            .and_then(|index| document.pages().get(index))
        else {
            continue;
        };

        let size = page.frame.size();
        let (width_pt, height_pt) = (size.x.to_pt() as f32, size.y.to_pt() as f32);
        let scale = clamp_scale(scale, width_pt, height_pt, max_px);

        // Predict what typst-render will allocate and refuse it here if it is out of
        // budget. `typst_render::render` ends in `Pixmap::new(w, h).unwrap()`, so a
        // page big enough to saturate the `as u32` cast is a panic — and with
        // `panic = "abort"` in release that is the whole worker. Clamping the scale
        // should already prevent it; this is the check that makes it true rather than
        // likely.
        let (px_w, px_h) = predicted_pixels(width_pt, height_pt, scale).ok_or_else(|| {
            CompileError::new(CompileErrorKind::PageTooLarge {
                page: number,
                width_pt,
                height_pt,
                max_px,
            })
        })?;
        if px_w > max_px || px_h > max_px {
            return Err(CompileError::new(CompileErrorKind::PageTooLarge {
                page: number,
                width_pt,
                height_pt,
                max_px,
            }));
        }

        let pixmap = typst_render::render(
            page,
            &RenderOptions {
                pixel_per_pt: Scalar::new(scale as f64),
                render_bleed: false,
            },
        );

        let png = pixmap
            .encode_png()
            .map_err(|_| CompileError::new(CompileErrorKind::Preview { page: number }))?;
        previews.push(Preview {
            page: number,
            width: pixmap.width(),
            height: pixmap.height(),
            png,
        });
    }

    Ok(previews)
}

/// Shrink `requested` until neither edge exceeds `max_px`.
///
/// Without this a document that sets an enormous page asks for a pixmap of billions
/// of pixels, and the allocator — not the caller — decides what happens next.
///
/// The result is never raised back above the computed ceiling.
fn clamp_scale(requested: f32, width_pt: f32, height_pt: f32, max_px: u32) -> f32 {
    // Sanitise first: a non-finite or non-positive request means "use the default".
    let requested = if requested.is_finite() && requested > 0.0 {
        requested
    } else {
        1.0
    };

    let longest = width_pt.max(height_pt);
    if !longest.is_finite() || longest <= 0.0 {
        // A degenerate page cannot overflow anything; typst-render floors at 1px.
        return requested;
    }

    // Then bound, and never undo it.
    (max_px as f32 / longest).min(requested)
}

/// The pixmap dimensions `typst_render::render` will allocate, or `None` if they are
/// not representable.
///
/// Mirrors typst-render 0.15.1 exactly — `(pixel_per_pt * size).round().max(1.0) as u32`
/// — because the point is to predict its behaviour, not to approximate it. The `as u32`
/// cast there saturates, so a value beyond `u32::MAX` reaches `Pixmap::new` and panics;
/// checking finiteness and range here is what turns that into a diagnostic.
fn predicted_pixels(width_pt: f32, height_pt: f32, scale: f32) -> Option<(u32, u32)> {
    let axis = |pt: f32| -> Option<u32> {
        let px = (scale * pt).round().max(1.0);
        // `as u32` saturates rather than wrapping, so an out-of-range float would
        // silently become u32::MAX. Reject it instead.
        (px.is_finite() && px <= u32::MAX as f32).then_some(px as u32)
    };
    Some((axis(width_pt)?, axis(height_pt)?))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::bundle::{Bundle, BundleFile};

    fn bundle(source: &str) -> Bundle {
        Bundle::new(
            "main.typ",
            vec![BundleFile::text("main.typ", source)],
            BTreeMap::new(),
            1 << 20,
        )
        .expect("bundle")
    }

    fn fonts() -> Arc<FontLibrary> {
        Arc::new(FontLibrary::embedded_only())
    }

    #[test]
    fn compiles_a_minimal_document() {
        let out = compile(
            &bundle("= Hello\n\nWorld."),
            fonts(),
            &CompileOptions::default(),
        )
        .expect("compiles");
        assert!(out.pdf.starts_with(b"%PDF-"), "expected a PDF header");
        assert_eq!(out.pages, 1);
        assert_eq!(out.previews.len(), 1);
        assert!(out.previews[0].png.starts_with(&[0x89, b'P', b'N', b'G']));
    }

    #[test]
    fn reports_syntax_errors_with_a_position() {
        let err = compile(&bundle("#let x ="), fonts(), &CompileOptions::default())
            .expect_err("should fail");
        let diags = err.diagnostics();
        let first = diags.first().expect("at least one diagnostic");
        assert_eq!(first.severity, Severity::Error);
        assert_eq!(first.file.as_deref(), Some("main.typ"));
        assert!(
            first.line.is_some(),
            "diagnostics must carry a line: {first:?}"
        );
        assert!(diags[1].message.starts_with("only the syntax"), "{diags:?}");
        // A broken file that the document does not read is not the cause.
        let files = vec![
            BundleFile::text("main.typ", "#totl"),
            BundleFile::text("old.typ", "#let x = ("),
        ];
        let wrong_name = Bundle::new("main.typ", files, BTreeMap::new(), 1 << 20).expect("bundle");
        let err =
            compile(&wrong_name, fonts(), &CompileOptions::default()).expect_err("should fail");
        assert_eq!(err.diagnostics().len(), 1);
    }

    #[test]
    fn characters_without_a_glyph_are_listed_once() {
        let render = |source: &str| {
            compile(&bundle(source), fonts(), &CompileOptions::default())
                .expect("compiles")
                .diagnostics
        };
        assert_eq!(render("Plain text, Größe."), vec![]);
        // Inside a group, on a page without a preview, and repeated.
        let found = render("a #pagebreak() #rotate(9deg)[年年 度] 年");
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].severity, Severity::Warning);
        assert!(found[0].message.ends_with(": 年度"), "{found:?}");
        // The list is bounded.
        let found = render("#for i in range(100) { str.from-unicode(0x4e00 + i) }");
        assert!(found[0].message.ends_with(" and 60 more"), "{found:?}");
    }

    #[test]
    fn a_document_can_tell_its_caller_values() {
        let render = |source: &str| {
            compile(&bundle(source), fonts(), &CompileOptions::default()).expect("compiles")
        };
        let told =
            render("#context [#metadata((width: measure[Hi].width > 1pt, sum: 2 + 3)) <values>]");
        assert_eq!(told.values.as_deref(), Some(r#"{"width":true,"sum":5}"#));
        assert_eq!(render("Hi <values>").values, None);
        let long = render("#metadata(\"x\" * 5000) <values>");
        assert_eq!(long.values, None);
        assert!(long.diagnostics[0].message.contains("left out"));
    }

    #[test]
    fn an_unreadable_picture_in_an_svg_is_reported_if_the_svg_is_used() {
        const SVG: &str = "<svg xmlns='http://www.w3.org/2000/svg' width='40' height='40'>\
             <image width='40' height='40' href='data:image/png;base64,SUkqAA=='/></svg>";
        for (main, reported) in [
            ("#image(\"logo.xml\", format: \"svg\")", true),
            ("No picture.", false),
        ] {
            let files = vec![
                BundleFile::text("main.typ", main),
                BundleFile::text("logo.xml", SVG),
            ];
            let bundle = Bundle::new("main.typ", files, BTreeMap::new(), 1 << 20).expect("valid");
            let found = compile(&bundle, fonts(), &CompileOptions::default())
                .expect("compiles")
                .diagnostics;
            assert_eq!(found.len(), usize::from(reported), "{found:?}");
            assert!(
                !reported || found[0].message.contains("`logo.xml`"),
                "{found:?}"
            );
        }
    }

    #[test]
    fn refuses_to_read_outside_the_bundle() {
        for source in [r#"#read("/etc/passwd")"#, r#"#read("../../secrets.txt")"#] {
            let err = compile(&bundle(source), fonts(), &CompileOptions::default())
                .expect_err("must not resolve");
            let text = format!("{:?}", err.diagnostics());
            assert!(
                !text.contains("root:"),
                "a real /etc/passwd would contain 'root:' — leaked: {text}"
            );
        }
    }

    #[test]
    fn explains_that_packages_are_unavailable() {
        let err = compile(
            &bundle("#import \"@preview/cetz:0.3.1\": *"),
            fonts(),
            &CompileOptions::default(),
        )
        .expect_err("no packages");
        let text = format!("{:?}", err.diagnostics());
        assert!(text.contains("not available"), "got {text}");
    }

    #[test]
    fn enforces_the_page_cap() {
        let opts = CompileOptions {
            max_pages: 2,
            preview_pages: vec![],
            ..Default::default()
        };
        let err = compile(
            &bundle("#pagebreak()\n#pagebreak()\n#pagebreak()"),
            fonts(),
            &opts,
        )
        .expect_err("too long");
        assert!(
            matches!(err.kind, CompileErrorKind::TooManyPages { limit: 2, .. }),
            "{err:?}"
        );
    }

    #[test]
    fn output_is_reproducible() {
        let opts = CompileOptions {
            preview_pages: vec![],
            ..Default::default()
        };
        let b = bundle("= Same\n\nInput.");
        let a = compile(&b, fonts(), &opts).expect("first");
        let c = compile(&b, fonts(), &opts).expect("second");
        assert_eq!(a.pdf, c.pdf, "identical input must produce identical bytes");
    }

    #[test]
    fn a_missing_font_is_reported_as_a_warning() {
        // The most valuable warning this service can surface: Typst substitutes a
        // missing family silently, so without this the document simply comes out
        // looking wrong with no indication why.
        let out = compile(
            &bundle("#set text(font: \"NoSuchFontFamily\")\n= Fine"),
            fonts(),
            &CompileOptions {
                preview_pages: vec![],
                ..Default::default()
            },
        )
        .expect("a missing font is not fatal");

        assert!(
            out.diagnostics
                .iter()
                .any(|d| d.severity == Severity::Warning && d.message.contains("font")),
            "expected a font warning, got {:?}",
            out.diagnostics
        );
    }

    #[test]
    fn preview_scale_is_clamped_to_the_pixel_budget() {
        // A4 is ~595x842pt. At scale 100 that would be 84 200px on the long edge.
        let scale = clamp_scale(100.0, 595.0, 842.0, 2000);
        assert!((scale - 2000.0 / 842.0).abs() < 1e-6, "got {scale}");
        // A modest request is left alone.
        assert_eq!(clamp_scale(1.0, 595.0, 842.0, 2000), 1.0);
    }

    #[test]
    fn the_pixel_budget_holds_for_absurdly_large_pages() {
        // Regression: a trailing `.max(0.01)` used to undo the clamp for any page
        // longer than max_px/0.01 pt, so a 400000pt page rendered at 4000x4000 against
        // a 2000px cap. The A4 case above passes either way, which is why the bug
        // survived — these are the sizes that actually exercise the ceiling.
        for longest in [200_000.0, 400_000.0, 2_000_000.0, 1e12, f32::MAX] {
            let scale = clamp_scale(1.0, longest, longest, 2000);
            let (w, h) = predicted_pixels(longest, longest, scale)
                .unwrap_or_else(|| panic!("{longest}pt produced unrepresentable pixels"));
            assert!(
                w <= 2000 && h <= 2000,
                "{longest}pt rendered {w}x{h}px, over the 2000px cap (scale {scale})"
            );
        }
    }

    #[test]
    fn predicted_pixels_matches_typst_render_and_rejects_the_unrepresentable() {
        // Mirrors typst-render's own arithmetic; if that ever changes, this is the test
        // that should fail rather than a panic in production.
        assert_eq!(predicted_pixels(595.0, 842.0, 1.0), Some((595, 842)));
        assert_eq!(predicted_pixels(100.0, 100.0, 2.0), Some((200, 200)));
        // typst-render floors at one pixel, so a vanishing scale is not an error.
        assert_eq!(predicted_pixels(100.0, 100.0, 1e-9), Some((1, 1)));
        // Beyond u32 the `as` cast would saturate and Pixmap::new would panic.
        assert_eq!(predicted_pixels(f32::MAX, f32::MAX, 1.0), None);
        assert_eq!(predicted_pixels(1e30, 1e30, 1.0), None);
    }

    #[test]
    fn absurd_page_sizes_preview_within_budget_instead_of_aborting() {
        // Regression: these used to reach `Pixmap::new(..).unwrap()` inside typst-render
        // and abort the process — which `panic = "abort"` makes fatal to the worker.
        // With the clamp fixed they render correctly, just very small.
        let opts = CompileOptions {
            preview_pages: vec![1],
            preview_max_px: 2000,
            ..Default::default()
        };
        for size in ["1000000pt", "1000000000000pt"] {
            let source = format!("#set page(width: {size}, height: {size})\n= Big");
            let out = compile(&bundle(&source), fonts(), &opts)
                .unwrap_or_else(|e| panic!("{size} failed: {e}"));
            let preview = out.previews.first().expect("a preview");
            assert!(
                preview.width <= 2000 && preview.height <= 2000,
                "{size} rendered {}x{}px, over the cap",
                preview.width,
                preview.height
            );
        }
    }

    #[test]
    fn a_degenerate_scale_request_falls_back_rather_than_exploding() {
        for requested in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            let scale = clamp_scale(requested, 595.0, 842.0, 2000);
            assert!(scale.is_finite() && scale > 0.0, "{requested} gave {scale}");
            let (w, h) = predicted_pixels(595.0, 842.0, scale).expect("representable");
            assert!(w <= 2000 && h <= 2000, "{requested} gave {w}x{h}");
        }
    }

    #[test]
    fn warnings_survive_a_late_failure() {
        // Regression: warnings gathered during a successful layout were dropped when a
        // later stage failed, so a page-cap trip reported the cap and silently lost
        // everything the compiler had said.
        let opts = CompileOptions {
            max_pages: 1,
            preview_pages: vec![],
            ..Default::default()
        };
        // An unknown font family warns; the pagebreaks then trip the page cap.
        let source = "#set text(font: \"NoSuchFontFamily\")\n#pagebreak()\n#pagebreak()";
        let err = compile(&bundle(source), fonts(), &opts).expect_err("over the cap");
        assert!(
            matches!(err.kind, CompileErrorKind::TooManyPages { .. }),
            "{err:?}"
        );

        let diagnostics = err.diagnostics();
        assert!(
            diagnostics.iter().any(|d| d.severity == Severity::Error),
            "the failure itself must be reported: {diagnostics:?}"
        );
        assert!(
            diagnostics.iter().any(|d| d.severity == Severity::Warning),
            "warnings from before the failure must survive: {diagnostics:?}"
        );
    }

    #[test]
    fn a_preview_page_that_does_not_exist_is_skipped() {
        let opts = CompileOptions {
            preview_pages: vec![0, 1, 7],
            ..Default::default()
        };
        let out = compile(&bundle("= One page"), fonts(), &opts).expect("compiles");
        assert_eq!(out.pages, 1);
        assert_eq!(out.previews.len(), 1);
        assert_eq!(out.previews[0].page, 1);
    }
}
