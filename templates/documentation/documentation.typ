// ============================================================================
// Documentation: a technical document or manual.
//
// A title page with product, version, status and date; a table of contents;
// decimal-numbered sections; running heads with the title and version; code
// blocks and inline code in IBM Plex Mono; callouts for notes, tips and warnings;
// tables with a header rule. Body in IBM Plex Serif, headings in IBM Plex Sans.
//
// Usage:
//   #show: documentation.with(title: "...", product: "...", version: "1.2")
//   = Section          -> 1. Section, new page for each top-level section
//   == Subsection      -> 1.1 Subsection
//   #note[..]  #tip[..]  #warning[..]
//   ```sh  code  ```   -> a framed code block
// ============================================================================

#let doc-ink = rgb("#1F2328")
#let doc-muted = rgb("#5B6470")
#let doc-accent = rgb("#2F5D8A")
#let doc-rule = rgb("#D0D7DE")
#let doc-code-ground = rgb("#F6F8FA")

// 28 December 2026, or 28. Dezember 2026. Typst has only English month names.
#let _long-date(date, language) = if language == "de" {
  let months = (
    "Januar", "Februar", "März", "April", "Mai", "Juni",
    "Juli", "August", "September", "Oktober", "November", "Dezember",
  )
  [#date.day(). #months.at(date.month() - 1) #date.year()]
} else {
  date.display("[day padding:none] [month repr:long] [year]")
}

// The callouts are called from the body, which does not know the language.
#let _language = state("documentation-language", "en")
#let _callout-label(en, de) = context if _language.get() == "de" { de } else { en }

#let _callout(label, colour, body) = block(
  width: 100%,
  breakable: false,
  above: 1.2em,
  below: 1.2em,
  inset: (left: 12pt, right: 10pt, y: 9pt),
  fill: colour.lighten(92%),
  stroke: (left: 2.5pt + colour),
  {
    text(font: "IBM Plex Sans", size: 8pt, weight: 600, tracking: 0.6pt, fill: colour, upper(label))
    v(3pt)
    set par(first-line-indent: 0pt)
    body
  },
)

#let note(body) = _callout(_callout-label("Note", "Hinweis"), doc-accent, body)
#let tip(body) = _callout(_callout-label("Tip", "Tipp"), rgb("#2E7D4F"), body)
#let warning(body) = _callout(_callout-label("Warning", "Warnung"), rgb("#B54708"), body)

#let documentation(
  title: "Untitled document",
  subtitle: none,
  product: none,
  version: none,
  status: none,
  authors: (),
  date: datetime.today(),
  organisation: none,
  contents: true,
  language: "en",
  body,
) = {
  let authors = if type(authors) == str { (authors,) } else { authors }
  // The fixed words in the document's language.
  let t(en, de) = if language == "de" { de } else { en }
  let version-label = if version != none [Version #version] else { none }

  set document(title: title, author: authors)
  set text(font: "IBM Plex Serif", size: 10.5pt, fill: doc-ink, lang: language)
  set par(justify: true, leading: 0.68em, spacing: 1.05em)
  set heading(numbering: "1.1")
  show heading: set text(font: "IBM Plex Sans", fill: doc-ink, hyphenate: false)
  show heading: set par(justify: false)
  show heading.where(level: 1): it => {
    pagebreak(weak: true)
    block(above: 0pt, below: 1.4em, {
      text(size: 9pt, weight: 600, fill: doc-accent, tracking: 0.8pt)[#t("SECTION", "ABSCHNITT") #counter(heading).display("1")]
      v(4pt)
      text(size: 21pt, weight: 600, it.body)
      v(6pt)
      line(length: 100%, stroke: 0.6pt + doc-rule)
    })
  }
  show heading.where(level: 2): it => block(above: 1.8em, below: 0.8em, text(size: 13.5pt, weight: 600, it))
  show heading.where(level: 3): it => block(above: 1.4em, below: 0.6em, text(size: 11pt, weight: 600, it))

  // Code: IBM Plex Mono, framed blocks on a light ground, inline code with a tint.
  show raw: set text(font: "IBM Plex Mono", size: 0.88em)
  show raw.where(block: true): it => block(
    width: 100%,
    fill: doc-code-ground,
    stroke: 0.5pt + doc-rule,
    radius: 3pt,
    inset: (x: 10pt, y: 8pt),
    above: 1.1em,
    below: 1.1em,
    {
      set par(justify: false, leading: 0.55em)
      it
    },
  )
  show raw.where(block: false): it => box(
    fill: doc-code-ground,
    inset: (x: 2.5pt, y: 0pt),
    outset: (y: 2.5pt),
    radius: 2pt,
    it,
  )
  show link: set text(fill: doc-accent)

  set list(indent: 0.6em, body-indent: 0.6em, marker: text(fill: doc-accent)[•])
  set enum(indent: 0.6em, body-indent: 0.6em)
  set table(
    stroke: (x, y) => (bottom: if y == 0 { 0.8pt + doc-ink } else { 0.4pt + doc-rule }),
    inset: (x: 7pt, y: 6pt),
    align: left + horizon,
  )
  show table: set text(font: "IBM Plex Sans", size: 9pt, hyphenate: true)
  show table: set par(justify: false)
  show table.cell.where(y: 0): set text(weight: 600)
  show figure.caption: set text(font: "IBM Plex Sans", size: 8.5pt, fill: doc-muted)
  set figure(gap: 0.8em)

  set page(
    paper: "a4",
    margin: (left: 24mm, right: 24mm, top: 26mm, bottom: 24mm),
    header: context {
      if counter(page).get().first() <= 1 { return }
      set text(font: "IBM Plex Sans", size: 8pt, fill: doc-muted)
      grid(columns: (1fr, auto), title, version-label)
      v(2pt)
      line(length: 100%, stroke: 0.5pt + doc-rule)
    },
    footer: context {
      if counter(page).get().first() <= 1 { return }
      set text(font: "IBM Plex Sans", size: 8pt, fill: doc-muted)
      grid(
        columns: (1fr, auto),
        if organisation != none { organisation },
        [#counter(page).display() / #counter(page).final().first()],
      )
    },
  )

  // ---------------- Title page ----------------
  page({
    _language.update(language)
    set text(font: "IBM Plex Sans")
    set par(justify: false)
    if product != none {
      text(size: 10pt, weight: 600, fill: doc-accent, tracking: 1pt, upper(product))
    }
    v(1fr)
    text(size: 30pt, weight: 600, hyphenate: false, title)
    if subtitle != none {
      v(6pt)
      text(size: 14pt, fill: doc-muted, subtitle)
    }
    v(14pt)
    line(length: 30mm, stroke: 2pt + doc-accent)
    v(1fr)
    let facts = (
      ("Version", version),
      ("Status", status),
      (t("Date", "Datum"), _long-date(date, language)),
      (t("Authors", "Autoren"), if authors.len() > 0 { authors.join(", ") } else { none }),
    ).filter(f => f.at(1) != none)
    grid(
      columns: (24mm, 1fr),
      row-gutter: 7pt,
      ..facts
        .map(f => (
          text(size: 8pt, weight: 600, fill: doc-muted, tracking: 0.6pt, upper(f.at(0))),
          text(size: 9.5pt, f.at(1)),
        ))
        .flatten(),
    )
    if organisation != none {
      v(10mm)
      text(size: 9pt, fill: doc-muted, organisation)
    }
  })

  if contents {
    block(below: 1.4em, text(font: "IBM Plex Sans", size: 21pt, weight: 600, t("Contents", "Inhalt")))
    show outline.entry.where(level: 1): set block(above: 1em)
    show outline.entry.where(level: 1): set text(font: "IBM Plex Sans", weight: 600)
    outline(title: none, depth: 2, indent: 1.4em)
    pagebreak()
  }

  body
}
