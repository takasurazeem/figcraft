//! Pictures made from drawings: a file's PDF image fills are pixels here, which say how large the drawing was.

/// In a PNG made from a drawing (a PDF kept as an image fill): the text chunk that says so, before the drawing's width and
/// height in points.
pub(crate) const NOTE: &[u8] = b"tEXtSource\0Drawing ";

/// The size in points of the drawing that `image`, a PNG, was made from ([`NOTE`]); `None` for any other picture.
pub fn size_of(image: &[u8]) -> Option<(f64, f64)> {
    let head = image.get(..128).unwrap_or(image);
    let at = head.windows(NOTE.len()).position(|w| w == NOTE)? + NOTE.len();
    let digit = |c: &u8| c.is_ascii_digit() || matches!(c, b'.' | b'x');
    let text: String = head.get(at..)?.iter().take_while(|c| digit(c)).map(|c| char::from(*c)).collect();
    let (w, h) = text.split_once('x')?;
    let (w, h) = (w.parse().ok()?, h.parse().ok()?);
    (w > 0.0 && h > 0.0).then_some((w, h))
}
