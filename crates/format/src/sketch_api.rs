//! Shared public Sketch import entry points for the native and browser policies.

use crate::FormatError;
use figcraft_doc::Document;

/// Finds the installed face a PostScript name belongs to: its family and style.
pub type FontLookup = Box<dyn Fn(&str) -> Option<(String, String)>>;

/// Measures a line of text: its string, its font's PostScript name and size, and its kerning, in pixels.
pub type TextWidth = Box<dyn Fn(&str, &str, f64, f64) -> Option<f64>>;

/// Import `bytes` when they are a `.sketch` file; `None` when they are something else.
pub fn try_import(bytes: &[u8], name: &str) -> Option<Result<(Document, Vec<String>), FormatError>> {
    try_import_with_fonts(bytes, name, None)
}

/// [`try_import`] with `fonts` finding the installed faces the file's fonts (PostScript names)
/// belong to; families of fonts it doesn't find are read from their names.
pub fn try_import_with_fonts(bytes: &[u8], name: &str, fonts: Option<FontLookup>) -> Option<Result<(Document, Vec<String>), FormatError>> {
    craft_sketch::is_sketch(bytes).then(|| crate::sketch::import_with_fonts(bytes, name, fonts))
}

/// [`try_import_with_fonts`] with `widths` measuring texts that an override changed: what lies beside one in a
/// smart layout moves by it.
pub fn try_import_measured(
    bytes: &[u8],
    name: &str,
    fonts: Option<FontLookup>,
    widths: Option<TextWidth>,
) -> Option<Result<(Document, Vec<String>), FormatError>> {
    craft_sketch::is_sketch(bytes).then(|| crate::sketch::import_measured(bytes, name, fonts, widths))
}

/// Build a document from a `.sketch` file. Returns it with the warnings about what was skipped or
/// approximated. `name`: the document name.
pub fn import(bytes: &[u8], name: &str) -> Result<(Document, Vec<String>), FormatError> {
    crate::sketch::import_with_fonts(bytes, name, None)
}
