// ============================================================================
// Invoice: rendered from data alone.
//
// Seller and buyer blocks, invoice number and dates, a table of line items with
// quantity, unit price, tax rate and amount, a summary with tax grouped by rate,
// payment details and notes. Line items are read from `data.json`, which the
// service mounts beside every template; the other fields arrive as arguments.
//
// Amounts are `decimal`, never float: every number is converted through its
// string form, so 0.1 + 0.2 is 0.3 and totals match what an accountant adds up.
// ============================================================================

#let invoice-ink = rgb("#1F2328")
#let invoice-muted = rgb("#5B6470")
#let invoice-accent = rgb("#2F5D8A")
#let invoice-rule = rgb("#D0D7DE")

#let _dec(value) = if type(value) == decimal { value } else { decimal(str(value)) }

// Decimals of a currency by ISO 4217; most have 2.
#let _currency-digits(currency) = {
  let none-at-all = ("BIF", "CLP", "DJF", "GNF", "ISK", "JPY", "KMF", "KRW", "PYG", "RWF", "UGX", "VND", "VUV", "XAF", "XOF", "XPF")
  let three = ("BHD", "IQD", "JOD", "KWD", "LYD", "OMR", "TND")
  if currency in none-at-all { 0 } else if currency in three { 3 } else { 2 }
}

// 1234567.5 -> "1,234,567.50", or "1.234.567,50" in German
#let _money(value, digits: 2, language: "en") = {
  let (thousands, point) = if language == "de" { (".", ",") } else { (",", ".") }
  let rounded = calc.round(_dec(value), digits: digits)
  let negative = rounded < decimal("0")
  let parts = str(calc.abs(rounded)).split(".")
  let whole = parts.at(0)
  let fraction = (parts.at(1, default: "") + "0" * digits).slice(0, digits)
  let groups = ()
  while whole.len() > 3 {
    groups.insert(0, whole.slice(whole.len() - 3))
    whole = whole.slice(0, whole.len() - 3)
  }
  groups.insert(0, whole)
  (if negative { "−" } else { "" }) + groups.join(thousands) + if digits > 0 { point + fraction }
}

// Decimals a unit price needs, up to 6: 0.085 would print as 0.09 and not match its amount.
#let _price-digits(price, least: 2) = {
  let decimals = str(calc.round(price, digits: 6)).split(".").at(1, default: "")
  calc.max(least, decimals.trim("0", at: end).len())
}

// Quantities and tax rates keep the precision they were given: 2 stays 2, 1.5 stays 1.5.
#let _quantity(value, language: "en") = {
  let text = str(_dec(value))
  if language == "de" { text.replace(".", ",") } else { text }
}

#let _lines(value) = if value == none { () } else if type(value) == str { (value,) } else { value }

// Line items, subtotal, tax grouped by rate and total, from the raw `items` array.
// Each line amount is rounded to cents (`digits`) before anything is added up, so the printed
// rows always sum to the printed subtotal; tax is computed per rate on those sums.
#let invoice-totals(items, default-rate: 0, digits: 2) = {
  let default-rate = _dec(default-rate)
  let cents(value) = calc.round(value, digits: digits)
  let rows = items.map(item => {
    let quantity = _dec(item.at("quantity", default: 1))
    let price = _dec(item.at("unit_price", default: 0))
    let rate = if "tax_rate" in item { _dec(item.tax_rate) } else { default-rate }
    (
      description: item.at("description", default: ""),
      detail: item.at("detail", default: none),
      unit: item.at("unit", default: none),
      quantity: quantity,
      price: price,
      rate: rate,
      amount: cents(quantity * price),
    )
  })
  let subtotal = rows.fold(decimal("0"), (sum, r) => sum + r.amount)
  let taxes = rows
    .map(r => r.rate)
    .dedup()
    .sorted()
    .filter(rate => rate != decimal("0"))
    .map(rate => {
      let base = rows.filter(r => r.rate == rate).fold(decimal("0"), (sum, r) => sum + r.amount)
      (rate: rate, amount: cents(base * rate / decimal("100")))
    })
  (rows: rows, subtotal: subtotal, taxes: taxes, total: taxes.fold(subtotal, (sum, t) => sum + t.amount))
}

#let invoice(
  number: "0001",
  issue-date: datetime.today(),
  due-date: none,
  currency: "USD",
  seller: "Seller",
  seller-address: (),
  seller-details: (),
  buyer: "Buyer",
  buyer-address: (),
  buyer-reference: none,
  tax-rate: 0,
  payment: (),
  notes: none,
  language: "en",
) = {
  // The fixed words in the document's language.
  let t(en, de) = if language == "de" { de } else { en }
  let digits = _currency-digits(currency)
  let money = _money.with(language: language, digits: digits)
  let quantity = _quantity.with(language: language)
  let percent(rate) = quantity(rate) + t("%", "\u{a0}%")
  let totals = invoice-totals(json("data.json").at("items", default: ()), default-rate: tax-rate, digits: digits)
  let rows = totals.rows

  set document(title: t("Invoice ", "Rechnung ") + number, author: seller)
  set text(font: "IBM Plex Sans", size: 9.5pt, fill: invoice-ink, lang: language, number-type: "lining")
  set par(justify: false, leading: 0.62em, spacing: 0.9em)
  set page(
    paper: "a4",
    margin: (x: 20mm, top: 20mm, bottom: 22mm),
    footer: context {
      set text(size: 7.8pt, fill: invoice-muted)
      line(length: 100%, stroke: 0.5pt + invoice-rule)
      v(4pt)
      grid(
        columns: (1fr, auto),
        [#seller · #t("Invoice", "Rechnung") #number],
        [#t("Page", "Seite") #counter(page).display() #t("of", "von") #counter(page).final().first()],
      )
    },
    footer-descent: 8mm,
  )

  let label(body) = text(size: 7.5pt, weight: 600, tracking: 0.7pt, fill: invoice-muted, upper(body))
  let date-text(d) = d.display(t("[day padding:none] [month repr:short] [year]", "[day].[month].[year]"))

  // ---- Heading: seller left, INVOICE and the key facts right ----
  grid(
    columns: (1fr, auto),
    column-gutter: 12mm,
    {
      text(size: 14pt, weight: 600, seller)
      v(4pt)
      set text(size: 8.5pt, fill: invoice-muted)
      (_lines(seller-address) + _lines(seller-details)).join(linebreak())
    },
    {
      set align(right)
      text(size: 22pt, weight: 300, tracking: 3pt, fill: invoice-accent, t("INVOICE", "RECHNUNG"))
      v(8pt)
      let facts = (
        (t("Invoice no.", "Rechnungsnr."), number),
        (t("Issued", "Datum"), date-text(issue-date)),
        (t("Due", "Fällig am"), if due-date != none { date-text(due-date) }),
        (t("Currency", "Währung"), currency),
      ).filter(f => f.at(1) != none)
      grid(
        columns: (auto, auto),
        column-gutter: 10pt,
        row-gutter: 5pt,
        align: (right, right),
        ..facts.map(f => (label(f.at(0)), text(weight: 500, f.at(1)))).flatten(),
      )
    },
  )
  v(12mm)

  // ---- Bill to ----
  label(t("Bill to", "Rechnung an"))
  v(3pt)
  text(weight: 600, buyer)
  linebreak()
  _lines(buyer-address).join(linebreak())
  if buyer-reference != none {
    v(3pt)
    text(size: 8.5pt, fill: invoice-muted)[#t("Your reference", "Ihr Zeichen"): #buyer-reference]
  }
  v(9mm)

  // ---- Line items ----
  // Without any tax there is no column for it, unless an item says so itself.
  let taxed = totals.taxes.len() > 0 or json("data.json").at("items", default: ()).any(item => "tax_rate" in item)
  table(
    columns: (1fr, auto, auto) + if taxed { (auto,) } + (auto,),
    stroke: (x, y) => (bottom: if y == 0 { 0.8pt + invoice-ink } else { 0.4pt + invoice-rule }),
    inset: (x: 6pt, y: 7pt),
    align: (x, y) => if x == 0 { left + top } else { right + top },
    table.header(
      label(t("Description", "Beschreibung")),
      label(t("Qty", "Menge")),
      label(t("Unit price", "Einzelpreis")),
      ..if taxed { (label(t("Tax", "USt.")),) },
      label(t("Amount", "Betrag")),
    ),
    ..rows
      .map(r => (
        {
          r.description
          if r.detail != none {
            linebreak()
            text(size: 8pt, fill: invoice-muted, r.detail)
          }
        },
        [#quantity(r.quantity)#if r.unit != none [ #r.unit]],
        money(r.price, digits: _price-digits(r.price, least: digits)),
        ..if taxed { (percent(r.rate),) },
        money(r.amount),
      ))
      .flatten(),
  )

  // ---- Summary: subtotal, tax grouped by rate, total ----
  let (subtotal, taxes, total) = (totals.subtotal, totals.taxes, totals.total)
  // Read back by whoever rendered it, as printed.
  [#metadata((
    subtotal: money(subtotal),
    tax: taxes.map(tax => (rate: percent(tax.rate), amount: money(tax.amount))),
    total: currency + " " + money(total),
  )) <values>]
  v(4mm)
  align(right, block(width: 78mm, breakable: false, {
    grid(
      columns: (1fr, auto),
      row-gutter: 7pt,
      align: (left, right),
      t("Subtotal", "Zwischensumme"), money(subtotal),
      ..taxes.map(tax => ([#t("Tax", "USt.") #percent(tax.rate)], money(tax.amount))).flatten(),
    )
    v(6pt)
    line(length: 100%, stroke: 0.8pt + invoice-ink)
    v(6pt)
    grid(
      columns: (1fr, auto),
      align: (left + horizon, right + horizon),
      text(weight: 600, t("Total due", "Gesamtbetrag")),
      text(size: 12pt, weight: 600, fill: invoice-accent)[#currency #money(total)],
    )
  }))

  // ---- Payment and notes ----
  let payment = _lines(payment)
  if payment.len() > 0 or notes != none {
    v(12mm)
    grid(
      columns: (1fr, 1fr),
      column-gutter: 12mm,
      if payment.len() > 0 {
        label(t("Payment details", "Zahlungsangaben"))
        v(3pt)
        payment.join(linebreak())
      },
      if notes != none {
        label(t("Notes", "Hinweise"))
        v(3pt)
        notes
      },
    )
  }
}
