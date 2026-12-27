const state = { data: null, images: [] };
const size = (n) => (n >= 1e6 ? (n / 1e6).toFixed(1) + " MB" : Math.max(1, Math.round(n / 1000)) + " KB");
const images = (answer) => (answer.content || []).filter((c) => c.type === "image" && /^image\/(png|jpeg|webp)$/.test(c.mimeType) && /^[A-Za-z0-9+/=]+$/.test(c.data)).map((c) => `data:${c.mimeType};base64,${c.data}`);
/** The compiler's remarks, errors first. */
function hints(list) {
  const place = (d) => [d.file, d.line && `line ${d.line}`, d.col && `column ${d.col}`].filter(Boolean).join(", ");
  return list?.length > 0 && h("ul", { class: "hints" }, [...list].sort((a, b) => (a.severity === "error" ? 0 : 1) - (b.severity === "error" ? 0 : 1)).map((d) =>
    h("li", { class: d.severity }, h("b", {}, d.severity === "error" ? "Error: " : "Note: "), d.message, h("small", {}, place(d)), (d.hints || []).map((x) => h("small", {}, x)))));
}
/** The address in the answer needs the token; this asks for one that a person can open. */
async function openPdf() {
  state.failed = null;
  try {
    const link = webLink((await callTool("typst_link", { job_id: state.data.job_id })).url);
    if (link) return openLink(link);
    state.failed = "The PDF has no link that can be opened.";
  } catch (error) { state.failed = error.message || "The PDF could not be opened."; }
  draw();
}
function draw() {
  const d = state.data;
  if (!d) return;
  if (d.pages === undefined) return show(h("header", { class: "top" }, h("h1", {}, "The document could not be made")), hints(d.diagnostics) || h("p", {}, d.message || "The server gave no reason."));
  const until = new Date(typeof d.expires_at === "number" ? d.expires_at * 1000 : d.expires_at || NaN), more = d.pages - state.images.length;
  const facts = [`${d.pages} page${d.pages === 1 ? "" : "s"}`, d.bytes && size(d.bytes), !isNaN(until) && "kept until " + new Intl.DateTimeFormat(host.locale, { timeZone: host.timeZone, dateStyle: "medium", timeStyle: "short" }).format(until)].filter(Boolean).join(" · ");
  show(h("header", { class: "top" }, h("div", {}, h("h1", {}, "Document"), h("span", { class: "muted" }, facts)), d.job_id && host.canOpenLinks && host.canCallTools ? h("button", { class: "btn", onclick: openPdf }, "Open PDF") : ""),
    state.failed ? h("p", { role: "alert" }, state.failed) : "",
    hints(d.diagnostics) || "", state.images.length ? h("div", { class: "pages" }, state.images.map((src, i) => h("img", { src, alt: `Preview ${i + 1} of ${state.images.length}` })), more > 0 && h("span", { class: "muted" }, `${more} more page${more === 1 ? "" : "s"} in the PDF`)) : "");
}
start({
  name: "preview",
  result: (data, answer) => { state.data = data; state.failed = null; state.images = images(answer); draw(); },
  refused: (answer) => { try { state.data = JSON.parse(answer.content[0].text); } catch { return false; } draw(); return true; },
  redraw: draw,
});
