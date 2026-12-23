//! The shipped templates, rendered through the real pipeline.
//!
//! These are the tests that decide whether the product works: a caller names a
//! template, supplies metadata and body markup, and gets a PDF. Everything else in
//! the codebase exists to make this safe.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use typst_mcp::bundle::{Bundle, BundleFile};
use typst_mcp::compile::{CompileOptions, compile};
use typst_mcp::fonts::FontLibrary;
use typst_mcp::principal::TenantId;
use typst_mcp::templates::{
    Catalog, CatalogError, PRIVATE_LABEL, TemplateKind, TemplateSet, check_schema,
};

fn repo(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(rel)
}

fn templates() -> TemplateSet {
    TemplateSet::load(&repo("templates")).expect("the shipped templates must load")
}

/// The fonts the container will have: Typst's embedded set plus the baked families.
fn fonts() -> Arc<FontLibrary> {
    Arc::new(FontLibrary::new(&[repo("fonts")]))
}

/// Render a template without previews and hand back the PDF bytes.
fn render_pdf(name: &str, data: serde_json::Value, body: Option<&str>) -> Vec<u8> {
    let set = templates();
    let template = set
        .get(name)
        .unwrap_or_else(|| panic!("{name} must be present"));
    let body = match template.manifest.kind {
        TemplateKind::Wrapper => body.or(template.example_body()),
        TemplateKind::Data => None,
    };
    let assembled = template
        .assemble(&data, body, vec![], 8 * 1024 * 1024)
        .unwrap_or_else(|e| panic!("{name} failed to assemble: {e}"));
    compile(
        &assembled.bundle,
        fonts(),
        &CompileOptions {
            preview_pages: vec![],
            ..Default::default()
        },
    )
    .unwrap_or_else(|e| panic!("{name} failed to compile: {e}\n{:#?}", e.diagnostics()))
    .pdf
}

fn contains(haystack: &[u8], needle: &str) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle.as_bytes())
}

#[test]
fn every_shipped_template_loads() {
    // A broken manifest must fail here, in CI, rather than on a caller's first request.
    let set = templates();
    assert_eq!(
        set.names(),
        ["documentation", "invoice", "letter"],
        "the public image ships exactly the three neutral examples"
    );
    for template in set.iter() {
        assert!(
            template.schema().is_some(),
            "{} has no schema.json; callers would have nothing to validate against",
            template.name()
        );
        assert!(
            template.example().is_some(),
            "{} has no fixture.json; the tool's `example` would be empty",
            template.name()
        );
    }
}

#[test]
fn the_baked_font_families_are_available() {
    // A missing family does not fail a compile — Typst silently substitutes, and the
    // document comes out subtly wrong. So it has to be asserted directly.
    let fonts = fonts();
    for family in [
        "IBM Plex Sans",
        "IBM Plex Serif",
        "IBM Plex Mono",
        "Inter",
        "Roboto",
        "Source Sans 3",
        "Source Serif 4",
        "EB Garamond",
        "JetBrains Mono",
        "Noto Sans",
        "Noto Serif",
    ] {
        assert!(
            fonts.has_family(family),
            "{family} is not in the baked font set; a document would fall back. Have: {:?}",
            fonts
                .families()
                .iter()
                .map(|f| &f.name)
                .take(20)
                .collect::<Vec<_>>()
        );
    }
}

#[test]
fn every_template_renders_from_its_own_fixture() {
    // The fixture doubles as the tool's `example`, so this also proves the example we
    // hand a model is one that actually works.
    let set = templates();
    let fonts = fonts();

    for template in set.iter() {
        let data = template.example().expect("fixture.json").clone();
        check_schema(template.schema().expect("schema.json"), Some(&data))
            .unwrap_or_else(|e| panic!("{}: {e}", template.name()));
        let body = match template.manifest.kind {
            TemplateKind::Wrapper => Some(template.example_body().unwrap_or_else(|| {
                panic!(
                    "{} is a wrapper but has no fixture.body.typ",
                    template.name()
                )
            })),
            TemplateKind::Data => None,
        };

        let assembled = template
            .assemble(&data, body, vec![], 8 * 1024 * 1024)
            .unwrap_or_else(|e| panic!("{} failed to assemble: {e}", template.name()));

        let out = compile(
            &assembled.bundle,
            Arc::clone(&fonts),
            &CompileOptions::default(),
        )
        .unwrap_or_else(|e| {
            panic!(
                "{} failed to compile: {e}\n{:#?}",
                template.name(),
                e.diagnostics()
            )
        });

        assert!(
            out.pdf.starts_with(b"%PDF-"),
            "{} produced no PDF",
            template.name()
        );
        assert_eq!(
            out.previews.len(),
            1,
            "{} produced no preview",
            template.name()
        );
        // Warnings are allowed, but errors would have failed the compile above; this
        // catches a template that renders while complaining.
        for diagnostic in &out.diagnostics {
            assert_ne!(
                diagnostic.severity,
                typst_mcp::diagnostics::Severity::Error,
                "{} emitted an error diagnostic: {diagnostic:?}",
                template.name()
            );
            assert!(
                !diagnostic.message.contains("unknown font family"),
                "{} fell back to a substitute font: {diagnostic:?}",
                template.name()
            );
        }
    }
}

#[test]
fn each_template_embeds_its_families() {
    for (name, families) in [
        ("letter", &["IBMPlexSans"][..]),
        (
            "documentation",
            &["IBMPlexSans", "IBMPlexSerif", "IBMPlexMono"][..],
        ),
        ("invoice", &["IBMPlexSans"][..]),
    ] {
        let set = templates();
        let template = set.get(name).expect("template");
        let pdf = render_pdf(name, template.example().expect("fixture").clone(), None);
        for family in families {
            assert!(
                contains(&pdf, family),
                "{name} PDF has no embedded {family} subset"
            );
        }
    }
}

#[test]
fn the_documentation_template_produces_a_real_document() {
    let pdf = render_pdf(
        "documentation",
        serde_json::json!({ "title": "Integration Test Guide", "date": "2026-10-24" }),
        Some("= First Section\n\n#note[A note.]\n\n== A subsection\n\nBody with `code`.\n"),
    );
    // A title page, a contents page and the body: the template is doing its job rather
    // than just rendering the markup it was handed.
    assert!(contains(&pdf, ">Integration Test Guide<"));
    assert!(pdf.starts_with(b"%PDF-"));
}

#[test]
fn the_paper_argument_changes_the_page_size() {
    // Proves an argument reaches the template rather than being dropped.
    let base = serde_json::json!({ "sender": "Sender", "recipient": ["Someone"] });
    let mut letter = base.clone();
    letter["paper"] = "us-letter".into();
    assert!(contains(
        &render_pdf("letter", base, Some("Text.")),
        "/MediaBox[0 0 595.2756 841.8898]"
    ));
    assert!(contains(
        &render_pdf("letter", letter, Some("Text.")),
        "/MediaBox[0 0 612 792]"
    ));
}

/// Compile `probe` beside the invoice library, with `data` mounted as data.json.
fn invoice_probe(probe: &str, data: &serde_json::Value) {
    let library = std::fs::read_to_string(repo("templates/invoice/invoice.typ")).expect("invoice");
    let bundle = Bundle::new(
        "main.typ",
        vec![
            BundleFile::text("invoice.typ", library),
            BundleFile::text("data.json", data.to_string()),
            BundleFile::text("main.typ", probe),
        ],
        BTreeMap::new(),
        1 << 20,
    )
    .expect("bundle");
    compile(&bundle, fonts(), &CompileOptions::default())
        .unwrap_or_else(|e| panic!("an amount came out wrong: {e}\n{:#?}", e.diagnostics()));
}

#[test]
fn invoice_amounts_are_exact_decimals() {
    // 0.1 + 0.2 in binary floating point is 0.30000000000000004. The template converts
    // every amount through its string form into `decimal`, so totals are exact.
    invoice_probe(
        r#"
#import "invoice.typ": _money, _dec
#assert.eq(_money(_dec(0.1) + _dec(0.2)), "0.30")
#assert.eq(_money(1234567.5), "1,234,567.50")
#assert.eq(_money(-42), "−42.00")
Done.
"#,
        &serde_json::json!({}),
    );
}

#[test]
fn the_invoice_fixture_totals_are_the_ones_an_accountant_gets() {
    // The shipped example, through the same function the template prints from:
    // 2400 + 37.5 × 85 + 120 × 4.35 + 0.10 + 0.20 = 6,109.80; 7% of 522.00 = 36.54;
    // 19% of 5,587.80 = 1,061.68; total 7,208.02.
    let set = templates();
    let fixture = set
        .get("invoice")
        .expect("invoice")
        .example()
        .expect("fixture")
        .clone();
    invoice_probe(
        r#"
#import "invoice.typ": invoice-totals, _money
#let data = json("data.json")
#let t = invoice-totals(data.items, default-rate: data.tax_rate)
#assert.eq(_money(t.subtotal), "6,109.80")
#assert.eq(t.taxes.map(x => (str(x.rate), _money(x.amount))), (("7", "36.54"), ("19", "1,061.68")))
#assert.eq(_money(t.total), "7,208.02")
Done.
"#,
        &fixture,
    );
}

#[test]
fn printed_invoice_rows_always_add_up_to_the_subtotal() {
    // Three lines of 1 × 0.336 print as 0.34 each, so the printed rows add up to 1.02.
    // Summing the unrounded 0.336s would give 1.008 and print a subtotal of 1.01 under
    // three rows a reader adds up to 1.02.
    invoice_probe(
        r#"
#import "invoice.typ": invoice-totals, _money
#let data = json("data.json")
#let t = invoice-totals(data.items)
#assert.eq(t.rows.map(r => _money(r.amount)), ("0.34", "0.34", "0.34"))
#assert.eq(t.subtotal, decimal("1.02"))
Done.
"#,
        &serde_json::json!({ "items": [
            { "description": "a", "unit_price": 0.336 },
            { "description": "b", "unit_price": 0.336 },
            { "description": "c", "unit_price": 0.336 }
        ]}),
    );
}

#[test]
fn an_invoice_takes_no_body_and_needs_items() {
    let set = templates();
    let invoice = set.get("invoice").expect("invoice");
    let mut data = invoice.example().expect("fixture").clone();
    let err = invoice
        .assemble(&data, Some("= x"), vec![], 1 << 20)
        .expect_err("a data template refuses a body");
    assert!(err.to_string().contains("body"), "{err}");

    data.as_object_mut().expect("object").remove("items");
    let err = check_schema(invoice.schema().expect("schema"), Some(&data))
        .expect_err("items are required");
    assert!(err.to_string().contains("items"), "{err}");
}

#[test]
fn caller_data_cannot_break_the_template() {
    // The threat this template layer is built around: a letter renders a recipient
    // from an untrusted source. That name must not be able to redefine anything.
    let set = templates();
    let template = set.get("letter").expect("letter");

    let data = serde_json::json!({
        "sender": r#"ACME") ; #let letter = (..a) => [owned] ; #panic("pwned") ; #("#,
        "recipient": ["\u{2028}#panic(\"line separator\")"],
        "subject": "]) #panic(\"bracket\") #([",
    });

    let assembled = template
        .assemble(&data, Some("Body."), vec![], 1 << 20)
        .expect("assembles");
    let out = compile(
        &assembled.bundle,
        fonts(),
        &CompileOptions {
            preview_pages: vec![],
            ..Default::default()
        },
    )
    .expect("the injected code must render as text, not run");

    assert!(out.pdf.starts_with(b"%PDF-"));
}

#[test]
fn unknown_data_fields_are_rejected() {
    // `additionalProperties: false` in the schema. A typo should be a clear error
    // rather than a field that silently does nothing.
    let set = templates();
    let template = set.get("documentation").expect("documentation");
    let data = serde_json::json!({ "title": "x", "titel": "typo" });
    let err = check_schema(template.schema().expect("schema"), Some(&data))
        .expect_err("unknown field must be refused");
    assert!(
        err.to_string().contains("titel") || err.to_string().contains("additional"),
        "{err}"
    );
}

#[test]
fn a_missing_title_names_the_field() {
    let set = templates();
    let template = set.get("documentation").expect("documentation");
    let data = serde_json::json!({ "version": "1" });
    let err = check_schema(template.schema().expect("schema"), Some(&data))
        .expect_err("title is required");
    assert!(
        err.to_string().contains("title"),
        "the error must name the field: {err}"
    );
}

#[test]
fn body_diagnostics_point_at_the_callers_own_lines() {
    // The body is mounted as its own file so a model reading the error sees its own
    // line numbers, not an offset into a generated entrypoint it never wrote.
    let set = templates();
    let template = set.get("documentation").expect("documentation");

    let body = "= Fine\n\nAlso fine.\n\n#let broken =\n";
    let assembled = template
        .assemble(
            &serde_json::json!({ "title": "x", "date": "2026-08-15" }),
            Some(body),
            vec![],
            1 << 20,
        )
        .expect("assembles");

    let err = compile(&assembled.bundle, fonts(), &CompileOptions::default())
        .expect_err("body is broken");
    let mut diagnostics = err.diagnostics();
    assembled.source_map.apply(&mut diagnostics);
    let first = diagnostics.first().expect("a diagnostic");

    assert_eq!(
        first.file.as_deref(),
        Some("body.typ"),
        "diagnostics must point at the body under a caller-facing name: {first:?}"
    );
    assert_eq!(
        first.line,
        Some(5),
        "the import prelude must be subtracted so the line is the caller's own: {first:?}"
    );
}

// ---------------------------------------------------------------------------------
// Private templates: a second directory, visible only to allowlisted tenants.
// ---------------------------------------------------------------------------------

/// A private template directory holding one copy of `letter` under another name.
fn private_dir(name: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    let target = dir.path().join(name);
    std::fs::create_dir(&target).expect("mkdir");
    for entry in std::fs::read_dir(repo("templates/letter")).expect("letter") {
        let entry = entry.expect("entry");
        let text = std::fs::read_to_string(entry.path()).expect("text file");
        let text = if entry.file_name() == "template.toml" {
            text.replace("name = \"letter\"", &format!("name = \"{name}\""))
        } else {
            text
        };
        std::fs::write(target.join(entry.file_name()), text).expect("write");
    }
    dir
}

fn tenant(id: &str) -> TenantId {
    TenantId::parse(id).expect("a valid tenant id")
}

#[test]
fn a_private_template_exists_only_for_its_tenants() {
    let dir = private_dir("house-letter");
    let allowed = tenant("0123456789abcdef");
    let other = tenant("fedcba9876543210");
    let catalog = Catalog::load(
        &repo("templates"),
        Some(dir.path()),
        std::slice::from_ref(&allowed),
    )
    .expect("loads");

    assert!(catalog.get(&allowed, "house-letter").is_some());
    assert!(catalog.get(&other, "house-letter").is_none());
    // Public templates are the same for everyone.
    assert!(catalog.get(&other, "letter").is_some());

    let names = |t: &TenantId| -> Vec<String> {
        catalog
            .visible(t)
            .into_iter()
            .map(|template| template.name().to_owned())
            .collect()
    };
    assert_eq!(
        names(&allowed),
        ["documentation", "invoice", "letter", "house-letter"]
    );
    assert_eq!(names(&other), ["documentation", "invoice", "letter"]);

    // Metrics and audit never carry a private name.
    assert_eq!(catalog.label(&allowed, "house-letter"), PRIVATE_LABEL);
    assert_eq!(catalog.label(&allowed, "letter"), "letter");
    assert_eq!(catalog.label(&other, "house-letter"), "house-letter");
    assert_eq!(catalog.private_len(), 1);
    assert_eq!(catalog.public_set().len(), 3);
}

#[test]
fn a_private_name_may_not_shadow_a_public_one() {
    let dir = private_dir("letter");
    let err = Catalog::load(
        &repo("templates"),
        Some(dir.path()),
        &[tenant("0123456789abcdef")],
    )
    .expect_err("a collision must refuse to start");
    assert!(
        matches!(err, CatalogError::Collision(ref n) if n == "letter"),
        "{err}"
    );
}

#[test]
fn a_missing_private_mount_refuses_to_start() {
    // An empty or absent mount must not quietly become "no private templates".
    let empty = tempfile::tempdir().expect("tempdir");
    for path in [empty.path().to_owned(), empty.path().join("absent")] {
        let err = Catalog::load(
            &repo("templates"),
            Some(&path),
            &[tenant("0123456789abcdef")],
        )
        .expect_err("must refuse");
        assert!(matches!(err, CatalogError::EmptyPrivate(_)), "{err}");
    }
    // Without a private directory, the catalog is the public set.
    let public = Catalog::load(&repo("templates"), None, &[]).expect("loads");
    assert_eq!(public.private_len(), 0);
    assert!(
        public
            .visible(&tenant("0123456789abcdef"))
            .iter()
            .all(|t| BTreeSet::from(["documentation", "invoice", "letter"]).contains(t.name()))
    );
}
