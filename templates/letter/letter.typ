// ============================================================================
// Letter: a business letter on one or more pages.
//
// A sender line above the address window, the recipient's address, a date line
// with an optional reference, the subject, the body, and a closing with the
// signatory's name. Continuation pages repeat the sender and the page number.
// Set in IBM Plex Sans; the address block sits where a DL window envelope shows it.
//
// Usage:
//   #show: letter.with(sender: "...", recipient: ("...", "..."), subject: "...")
//   Dear ...,
//
//   Body paragraphs.
// ============================================================================

#let letter-ink = rgb("#1F2328")
#let letter-muted = rgb("#5B6470")
#let letter-accent = rgb("#2F5D8A")
#let letter-rule = rgb("#D0D7DE")

#let _lines(value) = if value == none { () } else if type(value) == str { (value,) } else { value }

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

#let letter(
  sender: "Sender",
  sender-address: (),
  sender-contact: (),
  recipient: (),
  date: datetime.today(),
  place-name: none,
  reference: none,
  subject: none,
  closing: none,
  signatory: none,
  signatory-role: none,
  paper: "a4",
  language: "en",
  body,
) = {
  let address = _lines(sender-address)
  let contact = _lines(sender-contact)
  // The fixed words in the document's language.
  let t(en, de) = if language == "de" { de } else { en }

  set document(title: if subject != none { subject } else { t("Letter", "Brief") }, author: sender)
  set text(font: "IBM Plex Sans", size: 10.5pt, fill: letter-ink, lang: language, hyphenate: false)
  set par(justify: false, leading: 0.72em, spacing: 1.15em)

  // Continuation pages carry the sender and "Page n of N"; the first page carries the
  // full letterhead instead.
  let continuation = context {
    if counter(page).get().first() == 1 { return }
    set text(size: 8pt, fill: letter-muted)
    grid(
      columns: (1fr, auto),
      sender,
      [#t("Page", "Seite") #counter(page).display() #t("of", "von") #counter(page).final().first()],
    )
    v(2pt)
    line(length: 100%, stroke: 0.5pt + letter-rule)
  }
  let footer = context {
    if counter(page).get().first() != 1 or contact.len() == 0 { return }
    set text(size: 7.8pt, fill: letter-muted)
    line(length: 100%, stroke: 0.5pt + letter-rule)
    v(4pt)
    contact.join(h(0.6em) + text(fill: letter-rule)[|] + h(0.6em))
  }

  set page(
    paper: paper,
    margin: (left: 25mm, right: 20mm, top: 27mm, bottom: 25mm),
    header: continuation,
    footer: footer,
    header-ascent: 8mm,
    footer-descent: 8mm,
  )

  // Letterhead: the sender's name over a short accent rule, the address to its right.
  // It stays above the address window, which starts 18 mm into the text area.
  grid(
    columns: (1fr, auto),
    {
      text(size: 15pt, weight: 600, tracking: 0.2pt, sender)
      v(5pt)
      line(length: 14mm, stroke: 1.5pt + letter-accent)
    },
    align(right, text(size: 8.5pt, fill: letter-muted, address.join(linebreak()))),
  )

  // The address window: 45 mm from the top edge on A4, with a one-line return
  // address above the recipient.
  place(top + left, dy: 18mm, block(width: 85mm, height: 40mm, {
    if address.len() > 0 {
      text(size: 6.8pt, fill: letter-muted, ((sender,) + address).join(" · "))
      v(3pt)
    }
    set par(leading: 0.6em)
    _lines(recipient).join(linebreak())
  }))
  v(58mm)

  // Date line, right-aligned, with an optional reference on the left.
  grid(
    columns: (1fr, auto),
    text(size: 9pt, fill: letter-muted, if reference != none [#t("Reference", "Zeichen"): #reference]),
    text(
      size: 9.5pt,
      [#if place-name != none [#place-name, ]#_long-date(date, language)],
    ),
  )
  v(9mm)
  if subject != none {
    block(below: 6mm, text(weight: 600, size: 11pt, subject))
  }

  // Tables in the body: thin rules, the first row in bold.
  set table(
    stroke: (x, y) => (bottom: if y == 0 { 0.8pt + letter-ink } else { 0.4pt + letter-rule }),
    inset: (x: 6pt, y: 6pt),
  )
  show table: set text(size: 9.5pt)
  show table: set par(leading: 0.6em)
  show table.cell.where(y: 0): set text(weight: 600)

  body

  v(7mm)
  block(breakable: false, {
    if closing != none { closing } else { t("Kind regards", "Mit freundlichen Grüßen") }
    v(14mm)
    if signatory != none {
      text(weight: 600, signatory)
      if signatory-role != none {
        linebreak()
        text(size: 9pt, fill: letter-muted, signatory-role)
      }
    }
  })
}
