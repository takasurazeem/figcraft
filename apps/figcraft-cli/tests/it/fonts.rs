//! Headless runs lay text out with the installed fonts, like the desktop app, unless
//! `--no-system-fonts` or `FIGCRAFT_NO_SYSTEM_FONTS=1` opts out.

use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};

/// The result of one `figcraft-cli run` step (script file `name`); `opt_out` sets the environment
/// variable.
fn run_one(name: &str, step: Value, args: &[&str], opt_out: bool) -> Value {
    static NEXT_SCRIPT: AtomicU64 = AtomicU64::new(0);
    let d = std::env::temp_dir().join(format!("figcraft-cli-fonts-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    // Tests in this binary run concurrently. `sketch_imports_keep_to_no_system_fonts` also calls
    // `families`, so a shared `families.json` could be truncated while another child reads it;
    // an empty script is valid and makes the CLI exit successfully without printing result JSON.
    let sequence = NEXT_SCRIPT.fetch_add(1, Ordering::Relaxed);
    let script = d.join(format!("{name}-{sequence}.json"));
    std::fs::write(&script, json!([step]).to_string()).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_figcraft-cli"));
    cmd.arg("run").arg(&script).args(args);
    if opt_out {
        cmd.env("FIGCRAFT_NO_SYSTEM_FONTS", "1");
    } else {
        cmd.env_remove("FIGCRAFT_NO_SYSTEM_FONTS");
    }
    let out = cmd.output().unwrap();
    assert!(
        out.status.success(),
        "{name}: CLI status {:?}; stdout={:?}; stderr={}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    let line: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|error| {
        panic!(
            "{name} {:?}: CLI returned success without JSON: {error}; stdout={:?}; stderr={}",
            args,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        )
    });
    line["result"].clone()
}

fn families(args: &[&str], opt_out: bool) -> Vec<String> {
    serde_json::from_value(run_one("families", json!({"command": "text.fonts"}), args, opt_out)).unwrap()
}

#[test]
fn headless_runs_resolve_installed_families_unless_opted_out() {
    let built_in = families(&["--no-system-fonts"], false);
    assert_eq!(families(&[], true), built_in, "FIGCRAFT_NO_SYSTEM_FONTS=1 opts out like the flag");
    // Any family this machine adds (scanned here, in the test); none (CI): nothing to check.
    figcraft_text::scan_system_fonts();
    let Some(installed) = figcraft_text::family_names().into_iter().find(|f| !built_in.contains(f)) else {
        eprintln!("skipped: no installed fonts beyond the built-in ones");
        return;
    };
    assert!(families(&[], false).contains(&installed), "headless runs list {installed}");
    let face = json!({"command": "text.fonts", "params": {"family": installed, "axes": true}});
    assert_eq!(run_one("face", face.clone(), &[], false)["family"], json!(installed), "text uses the installed family");
    assert_ne!(run_one("face", face, &["--no-system-fonts"], false)["family"], json!(installed), "opted out, it falls back");
}

#[test]
fn info_lists_the_fonts_a_file_uses_that_are_missing() {
    let d = std::env::temp_dir().join(format!("figcraft-cli-missing-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    let (script, file) = (d.join("make.json"), d.join("doc.figcraft"));
    let text =
        |family: &str| json!({"command": "text.create", "params": {"text": "Hamburgefonstiv", "x": 0, "y": 0, "props": {"fontFamily": family}}});
    std::fs::write(&script, json!([text("FigCraft Missing CLI"), text("FigCraft Missing CLI")]).to_string()).unwrap();
    let cli = || Command::new(env!("CARGO_BIN_EXE_figcraft-cli"));
    let made = cli().arg("run").arg(&script).arg("--out").arg(&file).output().unwrap();
    assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));

    let out = cli().arg("info").arg(&file).arg("--json").output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    let shown_in: Vec<String> = serde_json::from_value(v["missingFonts"][0]["shownIn"].clone()).unwrap();
    assert_eq!(v["missingFonts"], json!([{"family": "FigCraft Missing CLI", "layers": 2, "shownIn": shown_in}]));
    assert!(shown_in.len() <= 1, "one style, one family: {shown_in:?}");

    let out = cli().arg("info").arg(&file).output().unwrap();
    let shown = String::from_utf8_lossy(&out.stdout);
    // The line names the family its text is shown in: the default face's, here.
    let shown_in = shown_in.first().map_or("a fallback font", String::as_str);
    assert!(shown.contains(&format!("missing font \"FigCraft Missing CLI\": 2 text layers (shown in {shown_in})")), "{shown}");
}

/// A synthetic `.sketch` file: one page with one Helvetica text.
const SKETCH: &str = "UEsDBBQAAAAIAOFFVl2B8d55RwAAAFcAAAANAAAAZG9jdW1lbnQuanNvbqtWik/OSSwuVrJSUErJTy7NTc0rUdJRUCpITE8FCUZXIynwDfYK9vdzy8xJDUpNSy1KzUtOBamNL0pNA0mD9egHKNXG1gIAUEsDBBQAAAAIAOFFVl0B3thgPQAAAEkAAAAJAAAAbWV0YS5qc29uq1ZKLChQslJQSs7P1UvKz0jNzUzMS85PycxL1yvOTi1JzjBW0lEAKQpLLSrOzM8DqTUzAYmVwQUMjUxrAVBLAwQUAAAACADhRVZdo5nc2bkAAABnAQAADAAAAHBhZ2VzL1AuanNvbm1PQQrCMBD8StmzB1voxZsgUg+CUG8iJU3XNhITaVZtLf27SWylFEPIzgyzs5sOMi6ZMbAK4M5KhEUAhc50fkVOu42TD05T7IaeDB7JWqxd16mbJBA29CfhOE3w5FJ/WQeNfZdWaYf6EgVVFseOVCjKiiwL495SRlSL/EFYpBao0geYEUIiYGoatpOaMxJaDfkSVekHRHNvB/t0PZuw1Yp+mvfMWsZfJSifSIIzt4IRbyeGUW/P2d0PUEsBAhQDFAAAAAgA4UVWXYHx3nlHAAAAVwAAAA0AAAAAAAAAAAAAAIABAAAAAGRvY3VtZW50Lmpzb25QSwECFAMUAAAACADhRVZdAd7YYD0AAABJAAAACQAAAAAAAAAAAAAAgAFyAAAAbWV0YS5qc29uUEsBAhQDFAAAAAgA4UVWXaOZ3Nm5AAAAZwEAAAwAAAAAAAAAAAAAAIAB1gAAAHBhZ2VzL1AuanNvblBLBQYAAAAAAwADAKwAAAC5AQAAAAA=";

/// Opening a `.sketch` file (whose import matches fonts against the installed ones) keeps to
/// `--no-system-fonts` too: the run still knows only the built-in families.
#[test]
fn sketch_imports_keep_to_no_system_fonts() {
    let d = std::env::temp_dir().join(format!("figcraft-cli-fonts-sketch-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    let script = d.join("open.json");
    let steps = json!([{"command": "file.open", "params": {"data": SKETCH, "name": "x.sketch"}}, {"command": "text.fonts"}]);
    std::fs::write(&script, steps.to_string()).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_figcraft-cli"))
        .arg("run")
        .arg(&script)
        .arg("--no-system-fonts")
        .env_remove("FIGCRAFT_NO_SYSTEM_FONTS")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let lines: Vec<Value> = String::from_utf8_lossy(&out.stdout).lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(lines[0]["ok"], json!(true), "{lines:?}");
    let fonts: Vec<String> = serde_json::from_value(lines[1]["result"].clone()).unwrap();
    assert_eq!(fonts, families(&["--no-system-fonts"], false), "the import didn't scan the system fonts");
}

/// A `.sketch` file with a text in `font`, which it carries.
fn sketch_carrying(family: &str, font: &[u8]) -> Vec<u8> {
    let postscript = format!("{family}-Regular").replace(' ', "");
    let attributes = json!({
        "MSAttributedStringFontAttribute": {"_class": "fontDescriptor", "attributes": {"name": postscript, "size": 14}},
        "paragraphStyle": {"_class": "paragraphStyle", "alignment": 0},
    });
    let text = json!({
        "_class": "text", "do_objectID": "T", "name": "T", "isVisible": true, "textBehaviour": 1,
        "frame": {"_class": "rect", "x": 0, "y": 0, "width": 100, "height": 20},
        "attributedString": {"_class": "attributedString", "string": "abc",
            "attributes": [{"_class": "stringAttribute", "location": 0, "length": 3, "attributes": attributes}]},
    });
    let page = json!({"_class": "page", "do_objectID": "P", "name": "Page", "isVisible": true, "layers": [text],
        "frame": {"_class": "rect", "x": 0, "y": 0, "width": 0, "height": 0}});
    let document = json!({
        "_class": "document", "do_objectID": "DOC", "currentPageIndex": 0,
        "pages": [{"_class": "MSJSONFileReference", "_ref_class": "MSImmutablePage", "_ref": "pages/P"}],
        "fontReferences": [{"_class": "fontReference", "fontFamilyName": family, "options": 3, "fontData": {"_ref": "fonts/one"}}],
    });
    let meta = json!({"app": "com.bohemiancoding.sketch3", "appVersion": "2026.1", "version": 196, "compatibilityVersion": 99});
    let [document, meta, page] = [document, meta, page].map(|v| v.to_string().into_bytes());
    figcraft_format::zip_files([
        ("document.json", document.as_slice()),
        ("meta.json", meta.as_slice()),
        ("pages/P.json", page.as_slice()),
        ("fonts/one", font),
    ])
    .unwrap()
}

/// A file converted from one that carries its fonts opens in them in a run of its own, by what it recorded and what the first
/// run kept; with those gone, opening it names what it misses.
#[test]
fn a_converted_file_finds_the_fonts_its_source_carried() {
    let dir = std::env::temp_dir().join(format!("figcraft-cli-kept-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let family = "FigCraft Carried Sans";
    let font = figcraft_engine::fonts::synthetic_font_version(family, "Regular", Some("Version 3.1"), &['a', 'b', 'c']);
    std::fs::write(dir.join("in.sketch"), sketch_carrying(family, &font)).unwrap();
    std::fs::write(dir.join("used.json"), r#"[{"command": "text.usedFonts"}]"#).unwrap();
    let run = |args: &[&str]| {
        let mut c = std::process::Command::new(env!("CARGO_BIN_EXE_figcraft-cli"));
        let out = c.current_dir(&dir).env("FIGCRAFT_CONFIG_DIR", dir.join("settings")).env("CRAFT_FLAGS", "-AI-MCP").args(args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    };
    run(&["convert", "in.sketch", "saved.figcraft"]);
    let match_of = || {
        let line = run(&["run", "used.json", "--in", "saved.figcraft"]);
        let v: serde_json::Value = serde_json::from_str(line.lines().next().unwrap()).unwrap();
        v["result"]["fonts"].as_array().unwrap().iter().find(|f| f["family"] == family).unwrap()["match"].as_str().unwrap().to_string()
    };
    assert_eq!(match_of(), "exact");
    std::fs::remove_dir_all(dir.join("settings").join(figcraft_engine::fonts::kept::FOLDER)).unwrap();
    assert_eq!(match_of(), "missing");
    std::fs::remove_dir_all(&dir).unwrap();
}
