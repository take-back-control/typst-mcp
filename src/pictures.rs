//! Whether the pictures inside an SVG can be read, by the rules of the SVG
//! library (`usvg`), which leaves out what it cannot read without a word.
//!
//! Only the header of a picture is read. One that is damaged further on stops
//! the export with an error of its own.

use std::io::Cursor;

use data_url::DataUrl;
use image::{ImageFormat, ImageReader};
use roxmltree::{Document, Node, ParsingOptions};

const SVG: &str = "http://www.w3.org/2000/svg";
const XLINK: &str = "http://www.w3.org/1999/xlink";

/// SVG files inside each other that are looked into.
const MAX_DEPTH: usize = 4;

/// Whether a picture embedded in this SVG cannot be read.
pub fn has_unreadable(svg: &str) -> bool {
    // Typst reports an SVG that cannot be read itself.
    parse(svg).is_some_and(|document| has_unreadable_picture(&document, 0))
}

fn parse(svg: &str) -> Option<Document<'_>> {
    let options = ParsingOptions {
        allow_dtd: true,
        ..ParsingOptions::default()
    };
    Document::parse_with_options(svg, options).ok()
}

fn has_unreadable_picture(document: &Document<'_>, depth: usize) -> bool {
    let is_picture = |node: &Node<'_, '_>| {
        node.has_tag_name((SVG, "image")) || node.has_tag_name((SVG, "feImage"))
    };
    document
        .descendants()
        .filter(is_picture)
        .filter_map(|node| {
            node.attribute("href")
                .or_else(|| node.attribute((XLINK, "href")))
        })
        .any(|href| !is_readable(href, depth))
}

fn is_readable(href: &str, depth: usize) -> bool {
    // Typst reports a linked file that it cannot load.
    let Ok(url) = DataUrl::process(href) else {
        return true;
    };
    let Ok((data, _)) = url.decode_to_vec() else {
        return false;
    };
    let mime = url.mime_type();
    let format = match (mime.type_.as_str(), mime.subtype.as_str()) {
        ("image", "jpg" | "jpeg") => Some(ImageFormat::Jpeg),
        ("image", "png") => Some(ImageFormat::Png),
        ("image", "gif") => Some(ImageFormat::Gif),
        ("image", "webp") => Some(ImageFormat::WebP),
        ("image", "svg+xml") => None,
        ("text", "plain") => image::guess_format(&data).ok(),
        _ => return false,
    };
    if let Some(format) = format {
        return ImageReader::with_format(Cursor::new(data), format)
            .into_dimensions()
            .is_ok();
    }
    // Compressed ones are left to the SVG library.
    data.starts_with(&[0x1f, 0x8b])
        || depth == MAX_DEPTH
        || std::str::from_utf8(&data)
            .ok()
            .and_then(parse)
            .is_some_and(|document| !has_unreadable_picture(&document, depth + 1))
}

#[cfg(test)]
mod tests {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;

    use super::*;

    fn picture(format: ImageFormat) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(40, 40)
            .write_to(&mut out, format)
            .expect("encodes");
        out.into_inner()
    }

    fn svg(content: &str) -> String {
        format!("<svg xmlns='{SVG}' xmlns:xlink='{XLINK}'>{content}</svg>")
    }

    #[test]
    fn pictures_are_judged_like_the_svg_library_does() {
        let png = STANDARD.encode(picture(ImageFormat::Png));
        let jpeg = STANDARD.encode(picture(ImageFormat::Jpeg));
        let nested = |inner: &str| STANDARD.encode(svg(inner));
        let good = format!("<image href='data:image/png;base64,{png}'/>");
        let bad = "<image href='data:image/png;base64,SUkqAA=='/>";
        for readable in [
            good.clone(),
            format!("<image xlink:href='data:image/jpg;base64,{jpeg}'/>"),
            format!("<image href = ' DATA:image/png;BASE64,{png}'/>"),
            format!(
                "<image href='data:image/png;base64,{}&#xA;{}'/>",
                &png[..20],
                &png[20..]
            ),
            format!(
                "<image href='data:image/png;base64,{}'/>",
                png.trim_end_matches('=')
                    .replace('+', "%2B")
                    .replace('/', "%2F")
            ),
            format!("<image href='data:;base64,{png}'/>"),
            format!(
                "<image href='data:image/svg+xml;base64,{}'/>",
                nested(&good)
            ),
            "<a href='data:text/plain;base64,SGk='>x</a>".to_owned(),
            format!("<!-- {bad} --><desc>href='data:image/png,x'</desc>"),
            "<image href='logo.png'/>".to_owned(),
        ] {
            assert!(!has_unreadable(&svg(&readable)), "{readable}");
        }
        for unreadable in [
            bad.to_owned(),
            format!("<image href='data:image/png;base64,{jpeg}'/>"),
            format!("<image href='data:image/x-png;base64,{png}'/>"),
            "<image href='data:image/png;base64,no base64!'/>".to_owned(),
            format!("<image href='data:image/svg+xml;base64,{}'/>", nested(bad)),
            "<image href='data:image/svg+xml,garbage'/>".to_owned(),
        ] {
            assert!(has_unreadable(&svg(&unreadable)), "{unreadable}");
        }
        assert!(!has_unreadable("no XML"));
    }
}
