//! Fonts kept on this computer for the files saved from an import: found again, told when they can't be, never in the way.

use std::path::PathBuf;
use std::sync::OnceLock;

use base64::Engine as _;
use figcraft_doc::FontRecord;
use serde_json::{Value, json};

use super::kept::{FOLDER, keep, use_dir};
use super::{NodeKind, synthetic_font_version};
use crate::Session;

const CHARS: [char; 3] = ['a', 'b', 'c'];

/// The folder of this process's tests.
fn folder() -> &'static PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("figcraft-kept-tests-{}", std::process::id())).join(FOLDER);
        use_dir(Some(dir.clone()));
        dir
    })
}

fn font(family: &str, version: &str) -> Vec<u8> {
    synthetic_font_version(family, "Regular", Some(version), &CHARS)
}

/// A file with a text in `family`, which recorded `version` of it.
fn file(family: &str, version: &str) -> Vec<u8> {
    let mut s = Session::new();
    let id = crate::params::id_of(&s.execute("text.create", &json!({"text": "abc", "x": 0, "y": 0})).unwrap()["id"]).unwrap();
    let doc = s.doc_mut().unwrap();
    if let NodeKind::Text(t) = &mut doc.get_mut(id).unwrap().kind {
        (t.style.font_family, t.style.font_style) = (family.into(), "Regular".into());
    }
    let postscript = Some(format!("{family}-Regular").replace(' ', ""));
    doc.fonts = vec![FontRecord { postscript, version: Some(version.into()), ..FontRecord::named(family, "Regular") }];
    figcraft_format::save_bytes(doc, None).unwrap()
}

/// What opening it says of its fonts.
fn opened(file: &[u8]) -> Vec<String> {
    let data = base64::engine::general_purpose::STANDARD.encode(file);
    let r = Session::new().execute("file.open", &json!({"data": data, "name": "saved.figcraft"})).unwrap();
    r["fontWarnings"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect()
}

fn version_here(family: &str) -> Option<String> {
    figcraft_text::face_identity(family, "Regular")?.version
}

fn copies(font: &[u8]) -> Vec<PathBuf> {
    let all = std::fs::read_dir(folder()).unwrap().map(|e| e.unwrap().path());
    all.filter(|p| std::fs::read(p).is_ok_and(|b| b == font)).collect()
}

#[test]
fn a_kept_font_comes_back_for_a_file_that_recorded_it() {
    folder();
    let family = "FigCraft Kept Once";
    let font = font(family, "Version 1.5");
    assert!(keep(&font) && keep(&font));
    assert_eq!(copies(&font).len(), 1, "kept once");
    assert_eq!(version_here(family), None, "keeping one doesn't load it");
    let file = file(family, "Version 1.5");
    assert_eq!(opened(&file), [""; 0]);
    assert_eq!(version_here(family).as_deref(), Some("Version 1.5"));
    let holds = |all: &[u8], part: &[u8]| all.windows(part.len()).any(|w| w == part);
    assert!(!holds(&file, &font), "the file doesn't carry it");
}

#[test]
fn a_damaged_or_missing_kept_font_is_told_and_opens_all_the_same() {
    folder();
    let family = "FigCraft Kept Damaged";
    let font = font(family, "Version 1.5");
    let file = file(family, "Version 1.5");
    let told = opened(&file);
    assert!(told.len() == 1 && told[0].contains(family), "{told:?}");
    assert!(keep(&font));
    let path = copies(&font).remove(0);
    let mut damaged = font.clone();
    damaged[200] ^= 0xff;
    std::fs::write(&path, &damaged).unwrap();
    assert_eq!(opened(&file), told);
    assert_eq!(version_here(family), None, "a damaged font isn't used");
    // It is kept anew when it comes again, also over a list that is no list.
    std::fs::write(path.with_extension("json"), "{").unwrap();
    assert_eq!(opened(&file), told);
    assert!(keep(&font));
    assert_eq!(opened(&file), [""; 0]);
}

#[test]
fn a_file_gets_the_version_it_was_saved_with() {
    folder();
    let family = "FigCraft Kept Twice";
    let [one, two] = ["Version 1.0", "Version 2.0"].map(|v| font(family, v));
    figcraft_text::load_font_bytes(two.clone());
    let told = opened(&file(family, "Version 1.0"));
    assert!(told.len() == 1 && [family, "1.0", "2.0"].iter().all(|w| told[0].contains(w)), "{told:?}");
    assert!(keep(&one) && keep(&two));
    // Each file its own, whichever came last.
    for version in ["Version 1.0", "Version 2.0", "Version 1.0"] {
        assert_eq!(opened(&file(family, version)), [""; 0]);
        assert_eq!(version_here(family).as_deref(), Some(version));
    }
    assert!(!keep(b"not a font"));
}
