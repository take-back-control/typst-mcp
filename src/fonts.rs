//! Font discovery.

use std::collections::BTreeSet;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use typst::utils::LazyHash;
use typst_kit::fonts::{self, FontPath, FontStore};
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

/// Used for East Asian letters unless the text is clearly Japanese or Korean.
const CHINESE_FAMILY: &str = "Noto Sans SC";
/// The first letter of Korean when it is written in parts, below all others.
const EAST_ASIAN: char = '\u{1100}';

/// What is known of the fonts in some directories. The server reads it once at start:
/// for a worker, which lives for one document, reading every font again takes longer than
/// many a document.
#[derive(Default, Serialize, Deserialize)]
pub struct FontList(Vec<(PathBuf, Vec<ListedFont>)>);

#[derive(Serialize, Deserialize)]
struct ListedFont {
    path: PathBuf,
    index: u32,
    info: FontInfo,
}

impl FontList {
    pub fn of(dirs: &[PathBuf]) -> Self {
        let list = |dir: &PathBuf| {
            let listed = |(at, info): (FontPath, FontInfo)| ListedFont {
                path: at.path,
                index: at.index,
                info,
            };
            (dir.clone(), fonts::scan(dir).map(listed).collect())
        };
        Self(dirs.iter().map(list).collect())
    }

    /// The list that the server wrote to `path`.
    pub fn read(path: &Path) -> Option<Self> {
        serde_json::from_slice(&std::fs::read(path).ok()?).ok()
    }

    /// The fonts in `dir`, from the list or else from the disk, also when one is gone since.
    fn take(&mut self, dir: &Path) -> Vec<(FontPath, FontInfo)> {
        let known = |(listed, fonts): &(PathBuf, Vec<ListedFont>)| {
            listed == dir && fonts.iter().all(|font| font.path.is_file())
        };
        let Some(at) = self.0.iter().position(known) else {
            return fonts::scan(dir).collect();
        };
        let font = |font: ListedFont| {
            let ListedFont { path, index, info } = font;
            (FontPath { path, index }, info)
        };
        self.0.swap_remove(at).1.into_iter().map(font).collect()
    }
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
        Self::listed(dirs, FontList::default())
    }

    /// The same, with what `list` knows already.
    pub fn listed<P: AsRef<Path>>(dirs: &[P], list: FontList) -> Self {
        Self::for_text(dirs, list, &[""])
    }

    /// The same fonts, in the order that suits the first of `texts` that shows its language:
    /// where a document names no font that has a letter, Typst takes the first of several
    /// equally good ones. Chinese, Japanese and Korean share letters whose shapes differ.
    pub fn for_text<P: AsRef<Path>, S: AsRef<str>>(
        dirs: &[P],
        mut list: FontList,
        texts: &[S],
    ) -> Self {
        let mut store = FontStore::new();
        store.extend(fonts::embedded());
        for dir in dirs {
            let mut found = list.take(dir.as_ref());
            let first = east_asian_family(&found, texts);
            found.sort_by(|(a, left), (b, right)| {
                let later = |info: &FontInfo| info.family != first;
                (later(left), &a.path, a.index).cmp(&(later(right), &b.path, b.index))
            });
            store.extend(found);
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

/// The family for the East Asian letters of the first of `texts` that has any. Kana means
/// Japanese and Hangul Korean, unless the text also has a letter that font lacks, as
/// beside Chinese. Without either, the language that the caller names or else the document
/// sets decides between Japanese, Korean and Chinese.
fn east_asian_family<T, S: AsRef<str>>(found: &[(T, FontInfo)], texts: &[S]) -> &'static str {
    let own = texts.first().and_then(|text| named_language(text.as_ref()));
    let language = own.or_else(|| texts.last().and_then(|all| set_language(all.as_ref())));
    let set_to = |code: &str| {
        let main = language.and_then(|language| language.split(['-', '_']).next());
        main.is_some_and(|main| main.eq_ignore_ascii_case(code))
    };
    for text in texts {
        // Each letter once: a data file can have millions.
        let letters: BTreeSet<char> = text.as_ref().chars().filter(|c| *c >= EAST_ASIAN).collect();
        let has = |range: RangeInclusive<char>| letters.range(range).next().is_some();
        // Both also in their other form: half-width, and in parts.
        let kana = has('\u{3041}'..='\u{30fa}') || has('\u{ff66}'..='\u{ff9d}');
        let hangul = has('\u{ac00}'..='\u{d7a3}') || has('\u{1100}'..='\u{11ff}');
        if !kana && !hangul && !has('\u{3400}'..='\u{9fff}') {
            continue;
        }
        let family = if kana || !hangul && set_to("ja") {
            "Noto Sans JP"
        } else if hangul || set_to("ko") {
            "Noto Sans KR"
        } else {
            return CHINESE_FAMILY;
        };
        let complete = found.iter().any(|(_, info)| {
            info.family == family
                && letters
                    .range('\u{3041}'..='\u{9fff}')
                    .all(|c| info.coverage.contains(*c as u32))
        });
        return if complete { family } else { CHINESE_FAMILY };
    }
    CHINESE_FAMILY
}

/// The text in quotes that `text` begins with, after a colon.
fn quoted(text: &str) -> Option<&str> {
    let text = text.trim_start().strip_prefix(':')?.trim_start();
    text.strip_prefix('"')?.split('"').next()
}

/// Whether the shapes of Chinese characters depend on this language.
fn has_own_shapes(language: &&str) -> bool {
    let main = language.split(['-', '_']).next().unwrap_or_default();
    ["ja", "ko", "zh"]
        .iter()
        .any(|code| main.eq_ignore_ascii_case(code))
}

/// Whether `text` ends inside of one of these brackets.
fn is_open(text: &str, opening: &[char], closing: &[char]) -> bool {
    text.matches(opening).count() > text.matches(closing).count()
}

/// The language in the data of the caller, as in `"language": "ja"`. A word says nothing: a
/// list of skills has `"language": "English"`, or `"sql"`, which looks like a code.
fn named_language(data: &str) -> Option<&str> {
    let is_code = |language: &&str| {
        let main = language.split(['-', '_']).next().unwrap_or_default();
        (2..=3).contains(&main.len()) && main.bytes().all(|c| c.is_ascii_alphabetic())
    };
    let named = |in_lists: bool| {
        ["\"language\"", "\"lang\""]
            .iter()
            .flat_map(|key| data.match_indices(key))
            .filter(move |(at, _)| in_lists || !is_open(&data[..*at], &['['], &[']']))
            .filter_map(|(at, key)| quoted(&data[at + key.len()..]))
    };
    named(true)
        .find(has_own_shapes)
        .or_else(|| named(false).find(is_code))
}

/// The language that `#set text(lang: "ja")` sets, if the document sets only one. Without such a
/// rule the one that it hands to a function, as in `conf.with(lang: "ja")`, but not that of a
/// single `#text(lang: "ja")[..]` or `text.with(lang: "ja")`.
fn set_language(source: &str) -> Option<&str> {
    fn languages(text: &str) -> impl Iterator<Item = &str> {
        text.split("lang").skip(1).filter_map(quoted)
    }
    // Where the arguments of each `text` begin, and whether they count for all that follows.
    let calls: Vec<(usize, usize, bool)> = source
        .match_indices("text")
        .filter_map(|(at, name)| {
            let (open, rule) = [("(", "set"), (".with(", "show:")]
                .into_iter()
                .find(|(open, _)| source[at + name.len()..].starts_with(open))?;
            let is_rule = source[..at].trim_end().ends_with(rule);
            Some((at, at + name.len() + open.len(), is_rule))
        })
        .collect();
    let first = calls.first().map_or(source.len(), |call| call.0);
    let (mut set, mut handed) = (Vec::new(), Vec::new());
    handed.extend(languages(&source[..first]));
    // Whether the whole document has another language.
    let mut other = false;
    for (i, &(at, from, is_rule)) in calls.iter().enumerate() {
        let part = &source[from..calls.get(i + 1).map_or(source.len(), |next| next.0)];
        let mut open = 1;
        let end = part.find(|c| {
            open += i32::from(c == '(') - i32::from(c == ')');
            open == 0
        });
        if let Some(end) = end {
            if is_rule {
                set.extend(languages(&part[..end]));
                other |= !is_open(&source[..at], &['[', '{'], &[']', '}'])
                    && languages(&part[..end]).any(|language| !has_own_shapes(&language));
            }
            handed.extend(languages(&part[end..]));
        }
    }
    // A document in English that has a word in Japanese is still in English.
    set.retain(has_own_shapes);
    handed.retain(has_own_shapes);
    if set.is_empty() && other {
        return None;
    }
    let found = if set.is_empty() { handed } else { set };
    let first = *found.first()?;
    found.iter().all(|other| *other == first).then_some(first)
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
    fn the_language_is_the_one_that_is_set() {
        let set = |source| set_language(source);
        assert_eq!(
            set("#set text(font: (\"A\", \"B\"), lang: \"ja\")"),
            Some("ja")
        );
        assert_eq!(
            set("set text(lang:\"ko\", 10pt)\nset text(9pt)"),
            Some("ko")
        );
        assert_eq!(set("#text(lang: \"ja\")[x]\n#set text(9pt)"), None);
        assert_eq!(
            set("#set text(lang: \"zh\")\n#set text(lang: \"ja\")"),
            None
        );
        // Neither a part in another language nor a function hides it.
        for source in [
            "#set text(lang: \"ja\")\n#[#set text(lang: \"en\")\nx]",
            "#let doc(lang: \"ja\", body) = { set text(lang: lang); body }",
            "#show: conf.with(lang: \"ja\")\n#text(lang: \"zh\")[x]",
        ] {
            assert_eq!(set(source), Some("ja"), "{source}");
        }
        for one_word in [
            "#set text(lang: \"en\")\n#let jp = text.with(lang: \"ja\")",
            "#let jp = text.with(lang: \"ja\")\n#jp[x]",
        ] {
            assert_eq!(set(one_word), None, "{one_word}");
        }
        assert_eq!(set("#show: text.with(lang: \"ko\")"), Some("ko"));
        assert_eq!(
            named_language("{\"skills\":[{\"language\":\"English\"}]}"),
            None
        );
        // The caller's choice counts more than the default of a template.
        assert_eq!(named_language("{\"language\":\"en\"}"), Some("en"));
        assert_eq!(
            named_language("{\"skills\":[{\"language\":\"SQL\"}]}"),
            None
        );
        let part = "#show: report.with(lang: \"ja\")\n#[#set text(lang: \"en\") Abstract]";
        assert_eq!(set(part), Some("ja"));
        let english = "#set text(lang: \"en\")\n";
        for one in [
            "#let jp(body, lang: \"ja\") = body",
            "#term(lang: \"ja\")[x]",
        ] {
            let source = format!("{english}{one}");
            assert_eq!(set_language(&source), None, "{one}");
        }
        assert_eq!(named_language("{\"language\":\"EN\"}"), Some("EN"));
        let skill = "{\"skills\":[{\"language\":\"sql\"}]}";
        assert_eq!(named_language(skill), None);
        assert_eq!(set("#set text(lang: language)"), None);
        assert_eq!(set("#set text(lang: \"ja\""), None);
        assert_eq!(
            named_language("{\"to\":\"x\",\"language\" : \"ja-JP\"}"),
            Some("ja-JP")
        );
        assert_eq!(
            named_language("{\"language\":3,\"lang\":\"ko\"}"),
            Some("ko")
        );
        assert_eq!(named_language("a \"language\""), None);
    }

    #[test]
    fn a_listed_font_that_is_gone_is_not_offered() {
        let dir = tempfile::tempdir().expect("dir");
        let font = "/fonts/google/ofl/passionone/PassionOne-Bold.ttf";
        let path = dir.path().join("a.ttf");
        std::fs::copy(env!("CARGO_MANIFEST_DIR").to_owned() + font, &path).expect("copy");
        let list = FontList::of(&[dir.path().to_owned()]);
        std::fs::remove_file(path).expect("remove");
        let count = |fonts: FontLibrary| fonts.families().iter().map(|f| f.variants).sum::<usize>();
        let listed = FontLibrary::listed(&[dir.path()], list);
        assert_eq!(count(listed), count(FontLibrary::embedded_only()));
    }

    #[test]
    fn missing_font_directories_are_not_fatal() {
        let fonts = FontLibrary::new(&["/nonexistent/font/dir"]);
        assert!(!fonts.families().is_empty());
    }
}
