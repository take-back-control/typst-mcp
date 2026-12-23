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

// 1234567.5 -> "1,234,567.50"
#let _money(value) = {
  let rounded = calc.round(_dec(value), digits: 2)
  let negative = rounded < decimal("0")
  let parts = str(calc.abs(rounded)).split(".")
  let whole = parts.at(0)
  let fraction = (parts.at(1, default: "") + "00").slice(0, 2)
  let groups = ()
  while whole.len() > 3 {
    groups.insert(0, whole.slice(whole.len() - 3))
    whole = whole.slice(0, whole.len() - 3)
  }
  groups.insert(0, whole)
  (if negative { "−" } else { "" }) + groups.join(",") + "." + fraction
}

// Quantities keep the precision they were given: 2 stays 2, 1.5 stays 1.5.
#let _quantity(value) = str(_dec(value))

#let _lines(value) = if value == none { () } else if type(value) == str { (value,) } else { value }

// Line items, subtotal, tax grouped by rate and total, from the raw `items` array.
// Each line amount is rounded to cents before anything is added up, so the printed
// rows always sum to the printed subtotal; tax is computed per rate on those sums.
#let invoice-totals(items, default-rate: 0) = {
  let default-rate = _dec(default-rate)
  let cents(value) = calc.round(value, digits: 2)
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
) = {
  let totals = invoice-totals(json("data.json").at("items", default: ()), default-rate: tax-rate)
  let rows = totals.rows

  set document(title: "Invoice " + number, author: seller)
  set text(font: "IBM Plex Sans", size: 9.5pt, fill: invoice-ink, lang: "en", number-type: "lining")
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
        [#seller · Invoice #number],
        [Page #counter(page).display() of #counter(page).final().first()],
      )
    },
    footer-descent: 8mm,
  )

  let label(body) = text(size: 7.5pt, weight: 600, tracking: 0.7pt, fill: invoice-muted, upper(body))
  let date-text(d) = d.display("[day padding:none] [month repr:short] [year]")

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
      text(size: 22pt, weight: 300, tracking: 3pt, fill: invoice-accent)[INVOICE]
      v(8pt)
      let facts = (
        ("Invoice no.", number),
        ("Issued", date-text(issue-date)),
        ("Due", if due-date != none { date-text(due-date) }),
        ("Currency", currency),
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
  label[Bill to]
  v(3pt)
  text(weight: 600, buyer)
  linebreak()
  _lines(buyer-address).join(linebreak())
  if buyer-reference != none {
    v(3pt)
    text(size: 8.5pt, fill: invoice-muted)[Your reference: #buyer-reference]
  }
  v(9mm)

  // ---- Line items ----
  table(
    columns: (1fr, auto, auto, auto, auto),
    stroke: (x, y) => (bottom: if y == 0 { 0.8pt + invoice-ink } else { 0.4pt + invoice-rule }),
    inset: (x: 6pt, y: 7pt),
    align: (x, y) => if x == 0 { left + top } else { right + top },
    table.header(
      label[Description], label[Qty], label[Unit price], label[Tax], label[Amount],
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
        [#_quantity(r.quantity)#if r.unit != none [ #r.unit]],
        _money(r.price),
        [#str(r.rate)%],
        _money(r.amount),
      ))
      .flatten(),
  )

  // ---- Summary: subtotal, tax grouped by rate, total ----
  let (subtotal, taxes, total) = (totals.subtotal, totals.taxes, totals.total)
  v(4mm)
  align(right, block(width: 78mm, breakable: false, {
    grid(
      columns: (1fr, auto),
      row-gutter: 7pt,
      align: (left, right),
      [Subtotal], _money(subtotal),
      ..taxes.map(t => ([Tax #str(t.rate)%], _money(t.amount))).flatten(),
    )
    v(6pt)
    line(length: 100%, stroke: 0.8pt + invoice-ink)
    v(6pt)
    grid(
      columns: (1fr, auto),
      align: (left + horizon, right + horizon),
      text(weight: 600)[Total due],
      text(size: 12pt, weight: 600, fill: invoice-accent)[#currency #_money(total)],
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
        label[Payment details]
        v(3pt)
        payment.join(linebreak())
      },
      if notes != none {
        label[Notes]
        v(3pt)
        notes
      },
    )
  }
}
