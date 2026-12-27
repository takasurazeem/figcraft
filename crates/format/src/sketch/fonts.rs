//! The fonts a `.sketch` file carries (Sketch 7x and newer: `fontReferences` with `fontData`).

use std::io::{Cursor, Read};

use serde_json::Value;

/// The most fonts read from a file, and the largest one and all of them together, unpacked.
const MAX_FONTS: usize = 64;
const MAX_FONT: u64 = 64 << 20;
const MAX_ALL: u64 = 256 << 20;

/// `options` of a reference: the font may be embedded, and is.
const EMBEDDED: i64 = 3;

/// Whether font reference `r` says that its font may be in the file, and is.
pub(super) fn may_embed(r: &Value) -> bool {
    r.get("options").and_then(Value::as_i64).is_some_and(|o| o & EMBEDDED == EMBEDDED)
}

/// The font files in `bytes`, a `.sketch` file, whose references say that they may be there and are.
/// Empty for a file without any, or one that can't be read.
pub fn embedded_fonts(bytes: &[u8]) -> Vec<Vec<u8>> {
    let Ok(mut zip) = zip::ZipArchive::new(Cursor::new(bytes)) else { return Vec::new() };
    let mut left = MAX_ALL;
    let mut read = |name: &str, most: u64| -> Option<Vec<u8>> {
        let member = zip.by_name(name).ok()?;
        let most = most.min(left);
        let mut data = Vec::new();
        member.take(most + 1).read_to_end(&mut data).ok()?;
        let len = data.len() as u64;
        left = left.saturating_sub(len);
        (len <= most).then_some(data)
    };
    let Some(document) = read("document.json", super::MAX_JSON_MEMBER).and_then(|d| serde_json::from_slice::<Value>(&d).ok()) else {
        return Vec::new();
    };
    let refs = document.get("fontReferences").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    refs.iter()
        .filter(|r| may_embed(r))
        .filter_map(|r| r.get("fontData")?.get("_ref")?.as_str())
        .filter(|name| {
            name.strip_prefix("fonts/")
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_')))
        })
        .take(MAX_FONTS)
        .filter_map(|name| read(name, MAX_FONT))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::fixture::{document, page, sketch_zip};
    use serde_json::json;

    /// Fonts come in only where the reference allows them, has them, and names a plain member.
    #[test]
    fn only_fonts_marked_as_embedded_are_read() {
        let font =
            |options: i64, name: &str| json!({"_class": "fontReference", "fontFamilyName": "F", "options": options, "fontData": {"_ref": name}});
        let mut d = document(&["P"]);
        d["fontReferences"] = json!([
            font(3, "fonts/yes"),
            font(7, "fonts/too"),
            font(1, "fonts/not"),
            font(3, "fonts/missing"),
            font(3, "../fonts/yes"),
            {"_class": "fontReference", "fontFamilyName": "F", "options": 3},
        ]);
        let z = sketch_zip("2026.3.1", 196, d, &[page("P", "Page", vec![])], &[("fonts/yes", b"a"), ("fonts/too", b"b"), ("fonts/not", b"c")]);
        assert_eq!(super::embedded_fonts(&z), [b"a", b"b"]);
        assert!(super::embedded_fonts(b"not a zip").is_empty());
    }
}
