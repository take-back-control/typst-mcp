//! The shipped templates, rendered through the real pipeline.
//!
//! These are the tests that decide whether the product works: a caller names a
//! template, supplies metadata and body markup, and gets a PDF. Everything else in
//! the codebase exists to make this safe.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use typst_layout::PagedDocument;
use typst_library::layout::{Frame, FrameItem};
use typst_mcp::bundle::{Bundle, BundleFile};
use typst_mcp::compile::{CompileOptions, compile};
use typst_mcp::fonts::{FontLibrary, FontList};
use typst_mcp::principal::TenantId;
use typst_mcp::templates::{
    Catalog, CatalogError, PRIVATE_LABEL, TemplateKind, TemplateSet, check_schema,
};
use typst_mcp::world::{BundleWorld, utc_today};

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
        let schema = template.schema().expect("schema").to_string();
        assert!(
            schema.contains("today in UTC; send the user's local date"),
            "{} does not say which day its default date is",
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
    // A missing family does not fail a compile: Typst warns and substitutes. So it has
    // to be asserted directly.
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
        "Noto Sans SC",
        "Noto Sans JP",
        "Noto Sans KR",
        "Noto Sans Thai",
        "Noto Sans Tamil",
        "Noto Naskh Arabic",
        "Caveat",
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

/// The text a template prints, page by page, as laid out.
fn printed(name: &str, data: serde_json::Value, body: Option<&str>) -> String {
    fn walk(frame: &Frame, out: &mut String) {
        for (_, item) in frame.items() {
            match item {
                FrameItem::Group(group) => walk(&group.frame, out),
                FrameItem::Text(text) => {
                    out.push_str(&text.text);
                    out.push('|');
                }
                _ => {}
            }
        }
    }
    let set = templates();
    let template = set.get(name).expect("template");
    check_schema(template.schema().expect("schema"), Some(&data)).expect("valid data");
    let assembled = template
        .assemble(&data, body, vec![], 1 << 20)
        .expect("assembles");
    let world = BundleWorld::new(&assembled.bundle, fonts(), utc_today()).expect("world");
    let document = typst::compile::<PagedDocument>(&world)
        .output
        .expect("compiles");
    let mut out = String::new();
    for page in document.pages() {
        walk(&page.frame, &mut out);
    }
    out
}

#[test]
fn a_german_letter_is_german_throughout() {
    let data = serde_json::json!({
        "language": "de", "sender": "Mei Tan", "recipient": ["Marco Rossi"],
        "place": "Köln", "date": "2026-12-28", "reference": "MT-7",
    });
    let text = printed("letter", data.clone(), Some("Eins #pagebreak() Zwei"));
    for german in [
        "Köln, 28. Dezember 2026",
        "Seite 2 von 2",
        "Zeichen: MT-7",
        "Mit freundlichen Grüßen",
    ] {
        assert!(text.contains(german), "{german}: {text}");
    }
    let mut english = data;
    english.as_object_mut().expect("object").remove("language");
    let text = printed("letter", english, Some("One #pagebreak() Two"));
    for word in [
        "Köln, 28 December 2026",
        "Page 2 of 2",
        "Reference: MT-7",
        "Kind regards",
    ] {
        assert!(text.contains(word), "{word}: {text}");
    }
}

#[test]
fn a_german_invoice_has_german_labels_and_numbers() {
    let data = serde_json::json!({
        "language": "de", "number": "7", "issue_date": "2026-03-01", "due_date": "2026-03-31",
        "currency": "EUR", "seller": "Mei Tan", "buyer": "Marco Rossi", "buyer_reference": "PO-1",
        "tax_rate": 7.5, "payment": ["IBAN"], "notes": "Danke",
        "items": [{ "description": "Strom", "quantity": 1000.5, "unit_price": 2.085 }],
    });
    let text = printed("invoice", data, None);
    for german in [
        "RECHNUNG",
        "RECHNUNGSNR.",
        "01.03.2026",
        "31.03.2026",
        "Ihr Zeichen: PO-1",
        "1000,5",
        "2,085",
        "2.086,04",
        "7,5\u{a0}%",
        "Gesamtbetrag",
        "EUR 2.242,49",
        "Seite 1 von 1",
    ] {
        assert!(text.contains(german), "{german}: {text}");
    }
    for english in [
        "INVOICE", "Invoice", "BILL", "ISSUED", "TAX", "Tax", "Total", "NOTES",
    ] {
        assert!(!text.contains(english), "{english}: {text}");
    }
}

#[test]
fn an_invoice_without_tax_has_no_tax_column() {
    let mut data = serde_json::json!({
        "number": "7", "seller": "Mei Tan", "buyer": "Marco Rossi",
        "items": [{ "description": "Piano lesson", "quantity": 14, "unit_price": 65 }],
    });
    let text = printed("invoice", data.clone(), None);
    assert!(text.contains("910.00"), "{text}");
    assert!(!text.contains("TAX") && !text.contains('%'), "{text}");
    // A rate of 0 that an item names itself is a statement, and stays.
    data["items"][0]["tax_rate"] = serde_json::json!(0);
    let text = printed("invoice", data, None);
    assert!(text.contains("TAX") && text.contains("0%"), "{text}");
}

#[test]
fn german_documentation_has_german_labels() {
    let data = serde_json::json!({
        "language": "de", "title": "Handbuch", "authors": ["Mei Tan"], "date": "2026-12-28",
    });
    let text = printed(
        "documentation",
        data,
        Some("= Start\n#note[a] #tip[b] #warning[c]"),
    );
    for german in [
        "28. Dezember 2026",
        "DATUM",
        "AUTOREN",
        "Inhalt",
        "ABSCHNITT",
        "HINWEIS",
        "TIPP",
        "WARNUNG",
    ] {
        assert!(text.contains(german), "{german}: {text}");
    }
    let data = serde_json::json!({ "title": "Guide" });
    let text = printed("documentation", data, Some("= Start\n#note[a]"));
    assert!(text.contains("NOTE") && text.contains("SECTION"), "{text}");
}

#[test]
fn east_asian_and_thai_text_prints_and_other_missing_scripts_are_named() {
    let set = templates();
    let diagnostics = |body: &str| {
        let data = serde_json::json!({ "sender": "Tan Mei Ling", "recipient": ["陈伟明先生"] });
        let assembled = set
            .get("letter")
            .expect("letter")
            .assemble(&data, Some(body), vec![], 1 << 20)
            .expect("assembles");
        compile(&assembled.bundle, fonts(), &CompileOptions::default())
            .expect("compiles")
            .diagnostics
    };
    assert_eq!(diagnostics("尊敬的 *陈先生*：您好。 สวัสดีครับ 안녕"), vec![]);
    let found = diagnostics("কখ 😀");
    assert!(found[0].message.ends_with(": কখ😀"), "{found:?}");
}

#[test]
fn a_unit_price_keeps_the_decimals_its_amount_needs() {
    invoice_probe(
        r#"
#import "invoice.typ": _money, _price-digits, _dec
#let price(value) = _money(_dec(value), digits: _price-digits(_dec(value)))
#assert.eq(price(0.085), "0.085")
#assert.eq(price(18.335), "18.335")
#assert.eq(price(1200), "1,200.00")
#assert.eq(price(4.5), "4.50")
#assert.eq(price(0.1 + 0.2), "0.30")
#assert.eq(_money(1234567.5, language: "de"), "1.234.567,50")
Done.
"#,
        &serde_json::json!({}),
    );
    let data = serde_json::json!({
        "number": "1", "seller": "A", "buyer": "B",
        "items": [{ "description": "Power", "quantity": 1000, "unit_price": 0.085 }],
    });
    let text = printed("invoice", data, None);
    assert!(
        text.contains("|0.085|") && text.contains("|85.00|"),
        "{text}"
    );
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
#assert.eq(_money(1234.5, digits: 0), "1,235")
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

/// The fonts a PDF embeds, for one line of text in the default font.
fn fonts_in(text: &str) -> Vec<&'static str> {
    let bundle = Bundle::new(
        "main.typ",
        vec![BundleFile::text("main.typ", text)],
        BTreeMap::new(),
        1 << 20,
    )
    .expect("bundle");
    let fonts = Arc::new(FontLibrary::for_text(
        &[repo("fonts")],
        FontList::default(),
        &[text],
    ));
    let options = CompileOptions {
        preview_pages: vec![],
        ..Default::default()
    };
    let out = compile(&bundle, fonts, &options).expect("compiles");
    let known = [
        "NotoSansSC",
        "NotoSansJP",
        "NotoSansKR",
        "NotoNaskhArabic",
        "DejaVuSansMono",
    ];
    known
        .into_iter()
        .filter(|name| contains(&out.pdf, name))
        .collect()
}

/// The other font with Arabic letters is monospace, which leaves gaps inside the words.
#[test]
fn arabic_text_is_not_set_in_the_monospace_font() {
    for text in [
        "فاتورة",
        "#set text(font: \"Inter\")\nفاتورة",
        "= فاتورة *خبز* _قهوة_",
        "Invoice فاتورة 200",
    ] {
        assert_eq!(fonts_in(text), ["NotoNaskhArabic"], "{text}");
    }
}

/// A worker gets the list as JSON and must see the same fonts as by reading them.
#[test]
fn a_font_list_stands_for_the_fonts_themselves() {
    let dirs = [repo("fonts")];
    let list = serde_json::to_vec(&FontList::of(&dirs)).expect("list");
    let list: FontList = serde_json::from_slice(&list).expect("list");
    let listed = FontLibrary::for_text(&dirs, list, &["안녕"]);
    let read = FontLibrary::for_text(&dirs, FontList::default(), &["안녕"]);
    let mut count = 0;
    while let Some(info) = read.book().info(count) {
        assert_eq!(listed.book().info(count), Some(info));
        count += 1;
    }
    assert!(count > 50 && listed.book().info(count).is_none());
    assert!(listed.font(count - 1).is_some());
}

#[test]
fn each_east_asian_language_gets_its_own_letter_shapes() {
    assert_eq!(fonts_in("我们直接写国家的名字"), ["NotoSansSC"]);
    assert_eq!(fonts_in("佐藤さんへ、直接ご連絡ください"), ["NotoSansJP"]);
    assert_eq!(fonts_in("새해 복 많이 받으세요 大韓民國"), ["NotoSansKR"]);
    // Half-width kana, and Korean in parts as in file names of a Mac.
    let font = |text: &str| fonts_in(text).first().copied();
    assert_eq!(font("直接 国 ｻﾄｳ"), Some("NotoSansJP"));
    assert_eq!(
        fonts_in("大韓民國 \u{1112}\u{1161}\u{11ab}"),
        ["NotoSansKR"]
    );
    // Kana beside Chinese: the font that has most of it, not a mix within a word.
    assert_eq!(fonts_in("我们写日本语 ありがとう"), ["NotoSansSC"]);
    assert_eq!(
        fonts_in("我们 #text(font: \"Noto Sans JP\")[直接ありがとう]"),
        ["NotoSansSC", "NotoSansJP"]
    );
}
