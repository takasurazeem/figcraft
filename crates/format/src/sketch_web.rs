//! Recognize Sketch archives in the browser without linking the desktop converter.

use crate::FormatError;
use figcraft_doc::Document;

pub use craft_sketch::{MIN_SKETCH, NEWEST_TESTED_VERSION, TOO_OLD, is_sketch};

pub use crate::sketch_api::{FontLookup, TextWidth, import, try_import, try_import_measured, try_import_with_fonts};

/// Sketch imports require the desktop converter, regardless of available fonts.
pub fn import_with_fonts(_bytes: &[u8], _name: &str, _fonts: Option<FontLookup>) -> Result<(Document, Vec<String>), FormatError> {
    Err(FormatError::Corrupt("Sketch import requires the desktop app; save as .figcraft there to open the document in the browser".into()))
}

/// [`import_with_fonts`]: as little to import here.
pub fn import_measured(
    bytes: &[u8],
    name: &str,
    fonts: Option<FontLookup>,
    _widths: Option<TextWidth>,
) -> Result<(Document, Vec<String>), FormatError> {
    import_with_fonts(bytes, name, fonts)
}
