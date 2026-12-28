//! Compiler diagnostics, flattened into something a caller can act on.
//!
//! When a compile fails these *are* the result — the model reads them and fixes its
//! own source — so they carry file, line and column rather than a rendered blob.
//!
//! Byte offsets are converted with Typst's own line index, never by slicing. Slicing
//! a byte offset that lands inside a multi-byte character panics, and with
//! `panic = "abort"` in release that takes the process down.

use serde::{Deserialize, Serialize};
use typst::WorldExt;
use typst_library::World;
use typst_library::diag::{Severity as TypstSeverity, SourceDiagnostic};

/// How bad a diagnostic is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
}

impl From<TypstSeverity> for Severity {
    fn from(value: TypstSeverity) -> Self {
        match value {
            TypstSeverity::Error => Self::Error,
            TypstSeverity::Warning => Self::Warning,
        }
    }
}

/// One error or warning, positioned in the caller's own source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    pub severity: Severity,
    /// Bundle-relative path, absent when the span points at no file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// 1-based line, as an editor would show it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
    /// 1-based column, counted in characters rather than bytes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub col: Option<usize>,
    pub message: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hints: Vec<String>,
}

impl Diagnostic {
    /// Convert one Typst diagnostic, resolving its span against `world`.
    pub fn from_typst(world: &dyn World, diag: &SourceDiagnostic) -> Self {
        let mut file = None;
        let mut line = None;
        let mut col = None;
        let mut hints: Vec<String> = diag.hints.iter().map(|h| h.v.to_string()).collect();

        // A span can point at no file at all (diagnostics raised outside any source),
        // so every step here is fallible and simply yields less position information.
        if let Some(id) = diag.span.id() {
            file = Some(id.vpath().get_without_slash().to_owned());
            if let (Some(range), Ok(source)) = (world.range(diag.span), world.source(id)) {
                let lines = source.lines();
                line = lines.byte_to_line(range.start).map(|l| l + 1);
                col = lines.byte_to_column(range.start).map(|c| c + 1);
                add_markdown_hint(&diag.message, source.text(), range.start, &mut hints);
            }
        }

        Self {
            severity: diag.severity.into(),
            file,
            line,
            col,
            message: diag.message.to_string(),
            hints,
        }
    }

    /// A diagnostic that is not tied to any source location.
    pub fn bare(severity: Severity, message: impl Into<String>) -> Self {
        Self {
            severity,
            file: None,
            line: None,
            col: None,
            message: message.into(),
            hints: vec![],
        }
    }
}

/// Say what to write instead where Markdown or a plain character was taken for Typst.
fn add_markdown_hint(message: &str, text: &str, at: usize, hints: &mut Vec<String>) {
    let (Some(before), Some(after)) = (text.get(..at), text.get(at..)) else {
        return;
    };
    let line_start = before.rsplit('\n').next().unwrap_or_default().trim();
    let hint = if !line_start.is_empty()
        && line_start.chars().all(|c| c == '#')
        && after.starts_with([' ', '#'])
    {
        // Typst advises to escape the hash, which only leads to the next error.
        hints.clear();
        "this is Typst, not Markdown: headings are `= Title` and `== Subtitle`"
    } else if message == "unclosed delimiter" && after.starts_with('$') {
        "write `\\$` for a dollar sign"
    } else if message.starts_with("label ")
        && after.starts_with('@')
        && before.ends_with(char::is_alphanumeric)
    {
        "write `\\@` for the @ in an email address"
    } else if message == "no text within stars" {
        "this is Typst, not Markdown: bold is `*text*`"
    } else {
        return;
    };
    hints.push(hint.to_owned());
}

/// Most diagnostics reported for one compile. A document can produce one per loop step.
const MAX_DIAGNOSTICS: usize = 50;

/// Characters kept of one message or hint. `panic` and `assert` print whole values.
const MAX_MESSAGE_CHARS: usize = 2000;

fn shorten(text: &mut String) {
    if let Some((at, _)) = text.char_indices().nth(MAX_MESSAGE_CHARS) {
        text.truncate(at);
        text.push('…');
    }
}

/// Keep the first [`MAX_DIAGNOSTICS`] and say how many were left out; cut long messages.
pub fn cap(mut diagnostics: Vec<Diagnostic>) -> Vec<Diagnostic> {
    let omitted = diagnostics.len().saturating_sub(MAX_DIAGNOSTICS);
    if omitted > 0 {
        diagnostics.truncate(MAX_DIAGNOSTICS);
        diagnostics.push(Diagnostic::bare(
            Severity::Warning,
            format!("{omitted} more diagnostics omitted"),
        ));
    }
    for diagnostic in &mut diagnostics {
        shorten(&mut diagnostic.message);
        diagnostic.hints.iter_mut().for_each(shorten);
    }
    diagnostics
}

/// Convert a batch, preserving order.
pub fn collect(world: &dyn World, diags: &[SourceDiagnostic]) -> Vec<Diagnostic> {
    diags
        .iter()
        .map(|d| Diagnostic::from_typst(world, d))
        .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use crate::bundle::{Bundle, BundleFile};
    use crate::compile::{CompileOptions, compile};
    use crate::fonts::FontLibrary;

    fn hints(source: &str) -> Vec<String> {
        let files = vec![BundleFile::text("main.typ", source)];
        let bundle = Bundle::new("main.typ", files, BTreeMap::new(), 1 << 20).expect("bundle");
        let fonts = Arc::new(FontLibrary::embedded_only());
        let diagnostics = match compile(&bundle, fonts, &CompileOptions::default()) {
            Ok(output) => output.diagnostics,
            Err(error) => error.diagnostics(),
        };
        diagnostics.into_iter().flat_map(|d| d.hints).collect()
    }

    #[test]
    fn a_long_message_is_cut() {
        let long = super::Diagnostic::bare(super::Severity::Error, "ü".repeat(5000));
        let message = &super::cap(vec![long])[0].message;
        assert_eq!(message.chars().count(), super::MAX_MESSAGE_CHARS + 1);
        assert!(message.ends_with('…'));
    }

    #[test]
    fn markdown_and_plain_characters_get_a_hint_that_works() {
        for (source, expected) in [
            ("Ü\n# Heading", "headings are `= Title`"),
            ("## Heading", "headings are `= Title`"),
            ("It costs $5 today", "write `\\$`"),
            ("Mail ü@kanjo.sg", "write `\\@`"),
            ("Some **bold** text", "bold is `*text*`"),
        ] {
            let hints = hints(source).join("; ");
            assert!(hints.contains(expected), "{source:?}: {hints}");
            assert!(!hints.contains("escaping the preceding hash"), "{hints}");
        }
        for source in ["see @kanjo", "#let x = (", "ticket # 5"] {
            assert_eq!(hints(source), Vec::<String>::new(), "{source:?}");
        }
        assert!(hints("a #; #% b").join("; ").contains("escaping"));
    }
}
