//! The fonts imported files bring with them, kept on this computer: a document names its fonts and never carries them, so
//! without this a file saved from such an import opens in whatever is installed.
//!
//! They lie in a folder of the app's own settings ([`use_dir`]; none, and nothing is kept: tests, the browser), each file once,
//! named by its SHA-256, with a list of the faces in it beside it. Opening a document looks up the faces it recorded
//! ([`figcraft_doc::font_record`]) by PostScript name and version and loads those that aren't here as they were. Nothing else
//! reads the folder, and it can be emptied at any time: [`differences`] then tells what a document misses.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{PoisonError, RwLock};

use figcraft_doc::{Document, FontRecord};

use super::record::{FontMatch, UsedFont};

static DIR: RwLock<Option<PathBuf>> = RwLock::new(None);

/// The folder's name in the app's settings folder.
pub const FOLDER: &str = "Kept fonts";

/// Keeps fonts in `dir` from now on, for this process.
pub fn use_dir(dir: Option<PathBuf>) {
    *DIR.write().unwrap_or_else(PoisonError::into_inner) = dir;
}

/// Where fonts are kept, if they are.
pub fn dir() -> Option<PathBuf> {
    DIR.read().unwrap_or_else(PoisonError::into_inner).clone()
}

#[cfg(not(target_arch = "wasm32"))]
mod folder {
    use std::collections::BTreeSet;
    use std::path::{Path, PathBuf};

    use figcraft_doc::{Document, FontRecord};
    use serde_json::{Value, json};
    use sha2::{Digest, Sha256};

    use super::dir;
    use crate::file_access::{app_owned, create_dir_all, read_capped, read_dir, write};

    /// The most kept fonts looked through, and the largest list of faces read.
    const MOST: usize = 4096;
    const MAX_LIST: u64 = 1 << 20;

    fn sum(bytes: &[u8]) -> String {
        Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
    }

    fn font_file(dir: &Path, sum: &str) -> PathBuf {
        dir.join(format!("{sum}.font"))
    }

    fn list_file(dir: &Path, sum: &str) -> PathBuf {
        dir.join(format!("{sum}.json"))
    }

    /// The (PostScript name, version) of each face in the list at `path`.
    fn faces(path: &Path) -> Option<Vec<(String, String)>> {
        let list: Value = serde_json::from_slice(&read_capped(path, MAX_LIST).ok()?).ok()?;
        let face = |f: &Value| Some((f.get("postscript")?.as_str()?.to_string(), f.get("version")?.as_str()?.to_string()));
        Some(list.get("faces")?.as_array()?.iter().filter_map(face).collect())
    }

    /// Makes `dir`, for this user only.
    fn make(dir: &Path) -> crate::Result<()> {
        create_dir_all(dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).map_err(|e| crate::EngineError::Other(e.to_string()))?;
        }
        Ok(())
    }

    /// Keeps font file `bytes`, unless it is kept already. Whether it is now.
    pub fn keep(bytes: &[u8]) -> bool {
        app_owned(|| kept(bytes))
    }

    fn kept(bytes: &[u8]) -> bool {
        let Some(dir) = dir().filter(|_| bytes.len() as u64 <= figcraft_text::fontdb::MAX_FONT_FILE) else { return false };
        let sum = sum(bytes);
        let (font, list) = (font_file(&dir, &sum), list_file(&dir, &sum));
        let whole = read_capped(&font, bytes.len() as u64).is_ok_and(|kept| kept == bytes);
        if whole && faces(&list).is_some() {
            return true;
        }
        let faces: Vec<Value> =
            figcraft_text::font_file_identities(bytes).into_iter().map(|f| json!({"postscript": f.postscript, "version": f.version})).collect();
        if faces.is_empty() {
            return false;
        }
        let store = || -> crate::Result<()> {
            make(&dir)?;
            if !whole {
                write(&font, bytes)?;
            }
            // Last: a font without its list isn't found.
            write(&list, json!({ "faces": faces }).to_string().as_bytes())
        };
        store().inspect_err(|e| log::warn!("a font wasn't kept: {e}")).is_ok()
    }

    /// The kept font named `sum_is`, if it is there and whole. ([`keep`] writes a damaged one anew when it comes again.)
    fn read(dir: &Path, sum_is: &str) -> Option<Vec<u8>> {
        let bytes = read_capped(font_file(dir, sum_is), figcraft_text::fontdb::MAX_FONT_FILE).ok()?;
        let whole = sum(&bytes) == sum_is;
        if !whole {
            log::warn!("a kept font is damaged and isn't used");
        }
        whole.then_some(bytes)
    }

    /// Loads the kept fonts with the faces that `doc` recorded and that aren't here as they were.
    pub fn bring_back(doc: &Document) {
        app_owned(|| look_up(doc));
    }

    fn look_up(doc: &Document) {
        let known = |r: &&FontRecord| r.postscript.is_some() && r.version.is_some();
        let Some(dir) = dir().filter(|_| doc.fonts.iter().any(|r| known(&r))) else { return };
        let Ok(entries) = read_dir(&dir) else { return };
        let is_sum = |s: &str| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit());
        let mut kept: Vec<(String, Vec<(String, String)>)> = entries
            .into_iter()
            .filter(|p| p.extension().is_some_and(|e| e == "json"))
            .filter_map(|p| Some((p.file_stem()?.to_str().filter(|s| is_sum(s))?.to_string(), p)))
            .take(MOST)
            .filter_map(|(sum, p)| Some((sum, faces(&p)?)))
            .collect();
        kept.sort();
        let has = |r: &FontRecord| {
            kept.iter().find(|(_, faces)| faces.iter().any(|(p, v)| r.postscript.as_ref() == Some(p) && r.version.as_ref() == Some(v)))
        };
        let found: Vec<(&FontRecord, &String)> = doc.fonts.iter().filter(known).filter_map(|r| Some((r, &has(r)?.0))).collect();
        if found.is_empty() {
            return;
        }
        // Whether they are here is known once the installed fonts are.
        figcraft_text::scan_system_fonts();
        let here = |r: &FontRecord| {
            figcraft_text::face_identity(&r.family, &r.style).is_some_and(|f| f.postscript == r.postscript && f.version == r.version)
        };
        let wanted: BTreeSet<&String> = found.into_iter().filter(|(r, _)| !here(r)).map(|(_, sum)| sum).collect();
        for bytes in wanted.into_iter().filter_map(|sum| read(&dir, sum)) {
            figcraft_text::load_font_bytes(bytes);
        }
    }
}

#[cfg(target_arch = "wasm32")]
mod folder {
    pub fn keep(_: &[u8]) -> bool {
        false
    }

    pub fn bring_back(_: &figcraft_doc::Document) {}
}

pub(crate) use folder::{bring_back, keep};

/// How much of a name or version is told.
const SHOWN: usize = 64;

/// The fonts `doc` recorded that aren't on this computer, or not as they were, a line for each family. Nothing for a document
/// that recorded none.
pub fn differences(doc: &Document) -> Vec<String> {
    if doc.fonts.is_empty() {
        return Vec::new();
    }
    figcraft_text::scan_system_fonts();
    let short = |s: &str| s.trim().chars().take(SHOWN).collect::<String>();
    let version = |v: Option<&String>| v.map(|v| short(v.trim().trim_start_matches("Version ")));
    let mut families: BTreeMap<String, (String, Vec<String>, Option<String>)> = BTreeMap::new();
    for r in &doc.fonts {
        let used = UsedFont { recorded: r.clone(), here: figcraft_text::face_identity(&r.family, &r.style) };
        let known = |r: &FontRecord| r.postscript.is_some() || r.version.is_some();
        let entry = || (short(&r.family), Vec::new(), None);
        match used.matches() {
            // A style that no face here has by name may have been drawn by a near one when the file was saved, too.
            FontMatch::Missing if known(r) || !figcraft_text::has_family(&r.family) => {
                families.entry(r.family.to_lowercase()).or_insert_with(entry).1.push(short(&r.style));
            }
            FontMatch::OtherVersion => {
                let versions = (version(r.version.as_ref()), version(used.here.as_ref().and_then(|h| h.version.as_ref())));
                let told = match versions {
                    (Some(was), Some(is)) if was != is => format!(" (saved with {was}, here {is})"),
                    _ => String::new(),
                };
                families.entry(r.family.to_lowercase()).or_insert_with(entry).2.get_or_insert(told);
            }
            _ => {}
        }
    }
    families
        .into_values()
        .map(|(family, missing, other)| match other {
            _ if !missing.is_empty() => format!("{family} ({}) isn't on this computer", missing.join(", ")),
            other => format!("{family} is another version than the file was saved with{}", other.unwrap_or_default()),
        })
        .collect()
}

/// [`differences`] in one sentence, for the user; none without any.
pub fn told(differences: &[String]) -> Option<String> {
    let first = differences.iter().take(3).cloned().collect::<Vec<_>>().join("; ");
    match differences.len() {
        0 => None,
        n if n <= 3 => Some(format!("{first}. Text may look different.")),
        n => Some(format!("{first}; and {} more fonts. Text may look different.", n - 3)),
    }
}
