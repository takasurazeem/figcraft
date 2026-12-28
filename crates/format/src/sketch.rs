//! Import of `.sketch` files saved by Sketch 48 or newer (best effort), written from the public
//! description of the format only.
//!
//! A `.sketch` file is a zip archive holding `document.json` (the document: its pages in order,
//! shared styles, swatches and library symbols copied into it), `meta.json` (the app version and
//! format version that saved it), one `pages/<id>.json` per page (the layer tree), `images/` and,
//! in newer files, `fonts/`. Every object carries its kind in `_class`. [`tree`] maps the layers
//! onto the REST API file JSON shape and the REST importer builds the document, so this import
//! shares its mapping, budgets and import report with `.fig` and file JSON imports. Files older
//! than Sketch 48 (a SQLite database before 43, text as binary property lists until 47) are
//! refused with a message saying how to convert them. Anything not understood is skipped with a
//! warning; malformed input never panics.

#[cfg(test)]
mod fixture;
mod font_features;
mod fonts;
#[cfg(test)]
mod frames_tests;
mod path;
#[cfg(test)]
mod path_tests;
mod pdf_image;
#[cfg(test)]
mod pdf_image_tests;
mod proto;
#[cfg(test)]
mod proto_tests;
mod scale;
mod shared;
#[cfg(test)]
mod shared_tests;
mod smart;
mod stack;
mod style;
#[cfg(test)]
mod style_tests;
mod symbols;
#[cfg(test)]
mod symbols_tests;
#[cfg(test)]
mod tests;
mod text;
#[cfg(test)]
mod text_tests;
mod tree;
#[cfg(test)]
mod tree_tests;

use std::collections::BTreeSet;

use figcraft_doc::Document;
use serde_json::Value;

// Container parsing is shared; FigCraft document projection remains in this module.
pub(crate) use craft_sketch::Archive;

use crate::FormatError;

pub use fonts::embedded_fonts;

pub use craft_sketch::{MIN_SKETCH, NEWEST_TESTED_VERSION, TOO_OLD, is_sketch};
const MAX_JSON_MEMBER: u64 = craft_sketch::MAX_JSON_MEMBER;

pub use crate::sketch_api::{FontLookup, TextWidth, import, try_import, try_import_measured, try_import_with_fonts};

/// [`import`] with a font lookup (see [`try_import_with_fonts`]).
pub fn import_with_fonts(bytes: &[u8], name: &str, fonts: Option<FontLookup>) -> Result<(Document, Vec<String>), FormatError> {
    import_parts(bytes, name, MAX_JSON_MEMBER, crate::fig::layer_budget(bytes.len()), (fonts, None))
}

/// [`import`] with a font lookup and a measure of texts (see [`try_import_measured`]).
pub fn import_measured(
    bytes: &[u8],
    name: &str,
    fonts: Option<FontLookup>,
    widths: Option<TextWidth>,
) -> Result<(Document, Vec<String>), FormatError> {
    import_parts(bytes, name, MAX_JSON_MEMBER, crate::fig::layer_budget(bytes.len()), (fonts, widths))
}

/// [`import`] reading pages of at most `max_member` bytes of JSON each.
#[cfg(test)]
pub(crate) fn import_within(bytes: &[u8], name: &str, max_member: u64) -> Result<(Document, Vec<String>), FormatError> {
    import_parts(bytes, name, max_member, crate::fig::layer_budget(bytes.len()), (None, None))
}

/// [`import`] with at most `max_nodes` layers.
#[cfg(test)]
pub(crate) fn import_within_nodes(bytes: &[u8], name: &str, max_nodes: usize) -> Result<(Document, Vec<String>), FormatError> {
    import_parts(bytes, name, MAX_JSON_MEMBER, max_nodes, (None, None))
}

fn import_parts(
    bytes: &[u8],
    name: &str,
    max_member: u64,
    max_nodes: usize,
    fonts: (Option<FontLookup>, Option<TextWidth>),
) -> Result<(Document, Vec<String>), FormatError> {
    if bytes.starts_with(b"SQLite format 3\0") {
        return Err(FormatError::Io(TOO_OLD.into()));
    }
    let archive =
        Archive::open_with(bytes, craft_sketch::Limits { max_page: max_member, max_image: figcraft_doc::ImageData::MAX_BYTES, ..Default::default() })
            .map_err(|error| match error {
                craft_sketch::Error::TooOld => FormatError::Io(TOO_OLD.into()),
                craft_sketch::Error::Corrupt(message) => FormatError::Corrupt(format!("Sketch file: {message}")),
            })?;
    let map = tree::to_rest(&archive, name, max_nodes, fonts);
    if map.too_old {
        return Err(FormatError::Io(TOO_OLD.into()));
    }
    let mut warnings = archive.warnings.clone();
    warnings.extend(map.warnings);
    warnings.extend(embedded_notes(&archive.document));
    let images = |r: &str| pdf_image::read(r, |name| archive.image(name));
    let (mut doc, more) = crate::rest::import_with_networks_plain(&map.json, &images, map.networks, max_nodes)?;
    if archive.document.get("colorSpace").and_then(Value::as_i64) == Some(2) {
        doc.color_profile = figcraft_doc::color::ColorProfile::DisplayP3;
    }
    for p in doc.pages.clone() {
        if let Some(figcraft_doc::NodeKind::Page { system_drawing, .. }) = doc.node_mut(p).map(|n| &mut n.kind) {
            *system_drawing = true;
        }
    }
    warnings.extend(more);
    Ok((doc, warnings))
}

/// How long the fonts a file carries are used, as [`embedded_notes`] says it: an app that keeps them says so instead.
pub const UNTIL_CLOSED: &str = "until FigCraft closes";

/// The notes about fonts the file carries (Sketch 7x and newer can embed them, as `fontReferences`
/// with `fontData`). Those that may be embedded are used while the app runs ([`embedded_fonts`]); a
/// `.figcraft` document can't carry them, so a saved copy shows installed ones.
fn embedded_notes(document: &Value) -> Vec<String> {
    let refs = document.get("fontReferences").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    // A reference without font data only names a font the document uses.
    let families = |used: bool| -> BTreeSet<String> {
        refs.iter()
            .filter(|r| r.get("fontData").is_some() && fonts::may_embed(r) == used)
            .filter_map(|r| r.get("fontFamilyName").and_then(Value::as_str))
            .map(|f| f.chars().take(64).collect())
            .take(20)
            .collect()
    };
    let list = |families: BTreeSet<String>| (!families.is_empty()).then(|| families.into_iter().collect::<Vec<_>>().join(", "));
    let used = list(families(true)).map(|l| {
        format!("the file's embedded fonts ({l}) are used {UNTIL_CLOSED}; a saved copy can't carry them: install them to see its text as designed")
    });
    let not =
        list(families(false)).map(|l| format!("the file has embedded fonts FigCraft doesn't use ({l}); install them to see the text as designed"));
    used.into_iter().chain(not).collect()
}
