//! Font discovery.

use std::path::Path;

use typst::utils::LazyHash;
use typst_kit::fonts::{self, FontStore};
use typst_library::text::{Font, FontBook, FontFlags, FontInfo, FontStyle, Tag};

/// A font family as reported to callers.
///
/// Exists so a model can look up what is actually installed instead of guessing a
/// name: `#set text(font: "Helvetica")` falls back to another font with only a warning.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct FontFamily {
    pub name: String,
    pub variants: usize,
    /// The weights, as in `400, 700, italic` or, for a variable font, `100-900`, then
    /// `monospace`.
    pub styles: String,
}

/// The fonts available to a compile: Typst's embedded defaults plus any scanned dirs.
pub struct FontLibrary {
    store: FontStore,
}

impl FontLibrary {
    /// Embedded defaults only. Used by tests and by anything that does not ship fonts.
    pub fn embedded_only() -> Self {
        let mut store = FontStore::new();
        store.extend(fonts::embedded());
        Self { store }
    }

    /// Embedded defaults plus every font found under `dirs`.
    ///
    /// Directories are scanned in order, and a missing directory is not an error —
    /// the same binary runs in a container with baked fonts and on a laptop without.
    pub fn new<P: AsRef<Path>>(dirs: &[P]) -> Self {
        let mut store = FontStore::new();
        store.extend(fonts::embedded());
        for dir in dirs {
            store.extend(fonts::scan(dir.as_ref()));
        }
        Self { store }
    }

    /// Metadata for every known font. Satisfies `World::book`.
    pub fn book(&self) -> &LazyHash<FontBook> {
        self.store.book()
    }

    /// Load one font by index. Satisfies `World::font`.
    pub fn font(&self, index: usize) -> Option<Font> {
        self.store.font(index)
    }

    /// Every family, sorted, with how many variants each has.
    pub fn families(&self) -> Vec<FontFamily> {
        let mut families: Vec<FontFamily> = self
            .book()
            .families()
            .map(|(name, infos)| {
                let infos: Vec<_> = infos.filter_map(|index| self.book().info(index)).collect();
                FontFamily {
                    name: name.to_owned(),
                    variants: infos.len(),
                    styles: styles(&infos),
                }
            })
            .collect();
        families.sort_by(|a, b| a.name.cmp(&b.name));
        families
    }

    /// For each script beyond Latin, the families that have its letters.
    pub fn scripts(&self) -> std::collections::BTreeMap<&'static str, Vec<String>> {
        const SCRIPTS: [(&str, &str); 13] = [
            ("Arabic", "ابةي"),
            ("Bengali", "কখি"),
            ("Chinese (simplified)", "们这国"),
            ("Chinese (traditional)", "們這國"),
            ("Cyrillic", "жщяіїєґ"),
            ("Devanagari", "कखि"),
            ("Greek", "αβωάέήίόύώϊ"),
            ("Hebrew", "אבש"),
            ("Japanese", "あア語"),
            ("Korean", "한글"),
            ("Tamil", "கஙி"),
            ("Thai", "กขิ"),
            ("Vietnamese", "ếộữ"),
        ];
        SCRIPTS
            .into_iter()
            .map(|(script, letters)| {
                let mut families: Vec<String> = self
                    .book()
                    .families()
                    .filter_map(|(name, mut infos)| {
                        infos
                            .any(|index| {
                                self.book().info(index).is_some_and(|info| {
                                    letters
                                        .chars()
                                        .all(|letter| info.coverage.contains(letter as u32))
                                })
                            })
                            .then(|| name.to_owned())
                    })
                    .collect();
                families.sort();
                (script, families)
            })
            .collect()
    }

    /// Whether a family is present, matched the way Typst matches it.
    pub fn has_family(&self, name: &str) -> bool {
        self.book()
            .select_family(&name.to_lowercase())
            .next()
            .is_some()
    }
}

fn styles(infos: &[&FontInfo]) -> String {
    let slanted = |info: &&&FontInfo| info.variant.style != FontStyle::Normal;
    let mut weights: Vec<String> = infos
        .iter()
        .map(|info| {
            let axis = info
                .axes
                .iter()
                .find(|axis| axis.tag == Tag::from_bytes(b"wght"));
            axis.map_or_else(
                || info.variant.weight.to_number().to_string(),
                |axis| format!("{}-{}", axis.min, axis.max),
            )
        })
        .collect();
    weights.sort();
    weights.dedup();
    if infos.iter().any(|info| slanted(&info)) {
        weights.push("italic".to_owned());
    }
    // Serif fonts do not say so reliably; Libertinus Serif does not.
    if infos
        .iter()
        .any(|info| info.flags.contains(FontFlags::MONOSPACE))
    {
        weights.push("monospace".to_owned());
    }
    weights.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_family_says_its_weights() {
        let fonts = FontLibrary::embedded_only().families();
        let styles = |name: &str| &fonts.iter().find(|f| f.name == name).expect(name).styles;
        assert_eq!(styles("DejaVu Sans Mono"), "400, 700, italic, monospace");
    }

    #[test]
    fn scripts_name_the_families_that_have_their_letters() {
        let scripts = FontLibrary::embedded_only().scripts();
        assert!(scripts["Greek"].contains(&"DejaVu Sans Mono".to_owned()));
        assert!(scripts["Arabic"].contains(&"DejaVu Sans Mono".to_owned()));
        assert!(!scripts["Arabic"].contains(&"New Computer Modern".to_owned()));
        assert_eq!(scripts["Korean"], Vec::<String>::new());
    }

    #[test]
    fn embedded_fonts_are_available() {
        let fonts = FontLibrary::embedded_only();
        let families = fonts.families();
        assert!(
            !families.is_empty(),
            "typst-assets should provide embedded fonts"
        );
        // Whatever else moves, Typst's own default family ships with the crate.
        assert!(
            fonts.has_family("libertinus serif") || fonts.has_family("new computer modern"),
            "expected a Typst default family, got: {:?}",
            families.iter().map(|f| &f.name).collect::<Vec<_>>()
        );
    }

    #[test]
    fn families_are_sorted_and_deduplicated() {
        let fonts = FontLibrary::embedded_only();
        let names: Vec<_> = fonts.families().into_iter().map(|f| f.name).collect();
        let mut sorted = names.clone();
        sorted.sort();
        assert_eq!(names, sorted);
        let unique: std::collections::BTreeSet<_> = names.iter().collect();
        assert_eq!(unique.len(), names.len());
    }

    #[test]
    fn missing_font_directories_are_not_fatal() {
        let fonts = FontLibrary::new(&["/nonexistent/font/dir"]);
        assert!(!fonts.families().is_empty());
    }
}
