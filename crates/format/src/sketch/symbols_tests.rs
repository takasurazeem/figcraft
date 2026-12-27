//! Sketch symbols → components and instances with overrides.

use figcraft_doc::color::BlendMode;
use figcraft_doc::{Document, Node, NodeKind};
use serde_json::{Value, json};

use super::fixture::*;
use super::{import, import_within_nodes};

const BLACK: [f64; 4] = [0.0, 0.0, 0.0, 1.0];

/// A 1×1 PNG whose red channel is `n`: images the importer can decode, one per `n`.
fn png(n: u8) -> Vec<u8> {
    let mut out = Vec::new();
    image::RgbaImage::from_pixel(1, 1, image::Rgba([n, 0, 0, 255])).write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png).unwrap();
    out
}

/// One page with `layers`, one "Symbols" page with `masters`, and `document` changes.
fn open_doc(doc_json: Value, layers: Vec<Value>, masters: Vec<Value>) -> (Document, Vec<String>) {
    let z = sketch_zip("50.2", 103, doc_json, &[page("P", "Page", layers), page("S", "Symbols", masters)], &[]);
    import(&z, "f").unwrap()
}

/// [`open`] for a file saved by another Sketch.
fn open_version(app: &str, version: u64, layers: Vec<Value>, masters: Vec<Value>) -> (Document, Vec<String>) {
    let z = sketch_zip(app, version, document(&["P", "S"]), &[page("P", "Page", layers), page("S", "Symbols", masters)], &[]);
    import(&z, "f").unwrap()
}

fn open(layers: Vec<Value>, masters: Vec<Value>) -> (Document, Vec<String>) {
    let mut d = document(&["P", "S"]);
    d["do_objectID"] = json!("DOC");
    open_doc(d, layers, masters)
}

fn named<'d>(doc: &'d Document, name: &str) -> Vec<&'d Node> {
    doc.nodes().filter(|n| n.name == name).collect()
}

fn inside<'d>(doc: &'d Document, root: &Node, name: &str) -> &'d Node {
    doc.subtree(root.id).into_iter().filter_map(|id| doc.node(id)).find(|n| n.name == name).unwrap_or_else(|| panic!("no {name}"))
}

fn chars(n: &Node) -> &str {
    match &n.kind {
        NodeKind::Text(td) => &td.characters,
        other => panic!("{other:?}"),
    }
}

fn instance_of<'d>(doc: &'d Document, name: &str) -> (&'d Node, &'d Node) {
    let inst = named(doc, name).into_iter().find(|n| matches!(n.kind, NodeKind::Instance { .. })).unwrap_or_else(|| panic!("no instance {name}"));
    let NodeKind::Instance { component, .. } = inst.kind else { panic!("not an instance") };
    (inst, doc.node(component).unwrap())
}

fn button() -> Value {
    master("M1", "S1", "Button", 100.0, 40.0, vec![text("Label", 10.0, 10.0, 80.0, 20.0, "Go", &[(0, 2, "Helvetica", 14.0, BLACK)])])
}

#[test]
fn master_is_component_instance_links() {
    let (doc, _) = open(vec![instance("I1", "S1", 0.0, 0.0, 100.0, 40.0, &[])], vec![button()]);
    let (inst, main) = instance_of(&doc, "I1");
    assert!(matches!(main.kind, NodeKind::Component { .. }));
    assert_eq!(main.name, "Button");
    assert_eq!(chars(inside(&doc, inst, "Label")), "Go");
}

#[test]
fn string_override() {
    let (doc, _) = open(vec![instance("I1", "S1", 0.0, 0.0, 100.0, 40.0, &[("Label_stringValue", json!("OK"))])], vec![button()]);
    let (inst, main) = instance_of(&doc, "I1");
    assert_eq!(chars(inside(&doc, inst, "Label")), "OK");
    assert_eq!(chars(inside(&doc, main, "Label")), "Go");
}

#[test]
fn nested_symbol_swap_and_hide() {
    let icon_a = master("MA", "SA", "Icon A", 20.0, 20.0, vec![rect("Dot A", 0.0, 0.0, 20.0, 20.0)]);
    let icon_b = master("MB", "SB", "Icon B", 20.0, 20.0, vec![rect("Dot B", 0.0, 0.0, 20.0, 20.0)]);
    let card = master("MC", "SC", "Card", 100.0, 40.0, vec![instance("N", "SA", 0.0, 0.0, 20.0, 20.0, &[])]);
    let swapped = instance("Swapped", "SC", 0.0, 0.0, 100.0, 40.0, &[("N_symbolID", json!("SB"))]);
    let hidden = instance("Hidden", "SC", 0.0, 100.0, 100.0, 40.0, &[("N_symbolID", json!(""))]);
    let (doc, _) = open(vec![swapped, hidden], vec![icon_a, icon_b, card]);
    let (sw, _) = instance_of(&doc, "Swapped");
    assert!(doc.subtree(sw.id).into_iter().filter_map(|i| doc.node(i)).any(|n| n.name == "Dot B"));
    assert!(!doc.subtree(sw.id).into_iter().filter_map(|i| doc.node(i)).any(|n| n.name == "Dot A"));
    let (hd, _) = instance_of(&doc, "Hidden");
    let nested = doc.node(hd.children[0]).unwrap();
    assert!(!nested.visible);
}

/// Where the symbol swapped in holds an instance of the same symbol as the one before it, by the same name, and both
/// override the same thing in it, that stays as it was. What only the new one overrides, or in another instance, is its own.
#[test]
fn a_swap_keeps_what_an_instance_in_both_overrides() {
    let key =
        |id: &str| master(id, id, id, 20.0, 20.0, vec![text(&format!("{id} text"), 0.0, 0.0, 20.0, 20.0, "-", &[(0, 1, "Helvetica", 12.0, BLACK)])]);
    let on = |id: &str, name: &str, of: &str, v: Option<&str>| {
        let o = v.map(|v| (format!("{of} text_stringValue"), json!(v)));
        let mut i = instance(id, of, 0.0, 0.0, 20.0, 20.0, &o.iter().map(|(k, v)| (k.as_str(), v.clone())).collect::<Vec<_>>());
        i["name"] = json!(name);
        i
    };
    let upper =
        master("MU", "U", "Upper", 90.0, 20.0, vec![on("u1", "One", "K", Some("A")), on("u2", "Two", "K", None), on("u3", "Three", "K", Some("C"))]);
    let lower = master(
        "ML",
        "L",
        "Lower",
        90.0,
        20.0,
        vec![on("l1", "One", "K", Some("a")), on("l2", "Two", "K", Some("b")), on("l3", "Three", "O", Some("c"))],
    );
    let board = master("MB", "B", "Board", 90.0, 20.0, vec![instance("Pad", "U", 0.0, 0.0, 90.0, 20.0, &[])]);
    let (doc, _) =
        open(vec![instance("I", "B", 0.0, 0.0, 90.0, 20.0, &[("Pad_symbolID", json!("L"))])], vec![key("K"), key("O"), upper, lower, board]);
    let (i, _) = instance_of(&doc, "I");
    let texts: Vec<_> = ["One", "Two", "Three"]
        .iter()
        .map(|n| {
            let held = doc.subtree(inside(&doc, i, n).id);
            held.into_iter().filter_map(|t| doc.node(t)).find(|t| matches!(t.kind, NodeKind::Text(_))).map(|t| chars(t).to_string()).unwrap()
        })
        .collect();
    assert_eq!(texts, ["A", "b", "c"]);
}

#[test]
fn nested_path_override() {
    let inner = master("MB", "SB", "Badge", 50.0, 20.0, vec![text("Count", 0.0, 0.0, 50.0, 20.0, "1", &[(0, 1, "Helvetica", 12.0, BLACK)])]);
    let outer = master("MA", "SA", "Row", 100.0, 20.0, vec![instance("N", "SB", 50.0, 0.0, 50.0, 20.0, &[])]);
    let (doc, _) = open(vec![instance("I1", "SA", 0.0, 0.0, 100.0, 20.0, &[("N/Count_stringValue", json!("42"))])], vec![inner, outer]);
    let (inst, _) = instance_of(&doc, "I1");
    assert_eq!(chars(inside(&doc, inst, "Count")), "42");
}

#[test]
fn image_override() {
    let mut bitmap = rect("Photo", 0.0, 0.0, 40.0, 40.0);
    bitmap["_class"] = json!("bitmap");
    bitmap["image"] = json!({"_class": "MSJSONFileReference", "_ref": "images/a.png"});
    let m = master("M", "S", "Avatar", 40.0, 40.0, vec![bitmap]);
    let png = {
        let mut out = Vec::new();
        image::RgbaImage::new(1, 1).write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png).unwrap();
        out
    };
    let mut png2 = Vec::new();
    image::RgbaImage::new(2, 1).write_to(&mut std::io::Cursor::new(&mut png2), image::ImageFormat::Png).unwrap();
    let inst = instance("I1", "S", 0.0, 0.0, 40.0, 40.0, &[("Photo_image", json!({"_class": "MSJSONFileReference", "_ref": "images/b.png"}))]);
    let z = sketch_zip(
        "50.2",
        103,
        document(&["P", "S"]),
        &[page("P", "Page", vec![inst]), page("S", "Symbols", vec![m])],
        &[("images/a.png", &png), ("images/b.png", &png2)],
    );
    let (doc, _) = import(&z, "f").unwrap();
    assert_eq!(doc.images.len(), 2);
}

#[test]
fn foreign_symbols_are_components() {
    let mut d = document(&["P", "S"]);
    d["foreignSymbols"] = json!([{"_class": "MSImmutableForeignSymbol", "sourceLibraryName": "Kit", "symbolMaster": button()}]);
    let (doc, warnings) = open_doc(d, vec![instance("I1", "S1", 0.0, 0.0, 100.0, 40.0, &[])], vec![]);
    let (_, main) = instance_of(&doc, "I1");
    assert_eq!(main.name, "Button");
    let page = doc.pages.iter().copied().find(|p| doc.is_ancestor(*p, main.id)).unwrap();
    assert_eq!(doc.node(page).unwrap().name, "Library symbols");
    assert!(warnings.iter().any(|w| w.contains("Kit")), "{warnings:?}");
}

#[test]
fn missing_master_warns() {
    let (doc, warnings) = open(vec![instance("Lost", "NOPE", 0.0, 0.0, 30.0, 30.0, &[])], vec![]);
    let n = named(&doc, "Lost")[0];
    assert!(matches!(n.kind, NodeKind::Frame));
    assert_eq!((n.width, n.height), (30.0, 30.0));
    assert!(warnings.iter().any(|w| w.contains("symbol")), "{warnings:?}");
}

#[test]
fn self_containing_master_stops() {
    let a = master("MA", "SA", "Loop A", 50.0, 50.0, vec![instance("Self", "SA", 0.0, 0.0, 10.0, 10.0, &[])]);
    let b = master("MB", "SB", "Loop B", 50.0, 50.0, vec![instance("ToC", "SC", 0.0, 0.0, 10.0, 10.0, &[])]);
    let c = master("MC", "SC", "Loop C", 50.0, 50.0, vec![instance("ToB", "SB", 0.0, 0.0, 10.0, 10.0, &[])]);
    let (_, warnings) = open(vec![instance("I1", "SA", 0.0, 0.0, 50.0, 50.0, &[]), instance("I2", "SB", 100.0, 0.0, 50.0, 50.0, &[])], vec![a, b, c]);
    assert!(warnings.iter().any(|w| w.contains("contains itself")), "{warnings:?}");
}

#[test]
fn instance_explosion_is_bounded() {
    let big = master("M", "S", "Big", 100.0, 100.0, (0..1000).map(|i| rect(&format!("R{i}"), 0.0, 0.0, 1.0, 1.0)).collect());
    let many: Vec<Value> = (0..1000).map(|i| instance(&format!("I{i}"), "S", 0.0, 0.0, 100.0, 100.0, &[])).collect();
    let z = sketch_zip("50.2", 103, document(&["P", "S"]), &[page("P", "Page", many), page("S", "Symbols", vec![big])], &[]);
    let (doc, warnings) = import_within_nodes(&z, "f", 20_000).unwrap();
    assert!(doc.nodes().count() <= 20_100);
    assert!(warnings.iter().any(|w| w.contains("more than")), "{warnings:?}");
}

#[test]
fn resized_instance_follows_constraints() {
    // Pinned right with a fixed width (bits 1 and 2 cleared); a Sketch 64 file.
    let pinned = with(rect("Tag", 80.0, 0.0, 20.0, 40.0), "resizingConstraint", json!(60));
    let m = master("M", "S", "Bar", 100.0, 40.0, vec![pinned]);
    let (doc, _) = open_version("64", 125, vec![instance("Wide", "S", 0.0, 0.0, 200.0, 40.0, &[])], vec![m]);
    let (inst, _) = instance_of(&doc, "Wide");
    let tag = inside(&doc, inst, "Tag");
    let b = doc.world_bounds(tag.id).unwrap();
    assert!((b.x0 - 180.0).abs() < 1e-6 && (b.width() - 20.0).abs() < 1e-6, "{b:?}");
}

/// Overrides pointing at junk (a shared style that isn't an object, text runs that aren't) never
/// panic.
#[test]
fn override_application_survives_junk() {
    let mut d = document(&["P", "S"]);
    d["layerStyles"]["objects"] = json!([{"_class": "sharedStyle", "do_objectID": "S1", "name": "Junk", "value": 5}]);
    d["layerTextStyles"]["objects"] =
        json!([{"_class": "sharedStyle", "do_objectID": "T1", "name": "Junk text", "value": {"textStyle": {"encodedAttributes": {}}}}]);
    let mut t = text("Label", 0.0, 0.0, 50.0, 20.0, "x", &[(0, 1, "Helvetica", 9.0, BLACK)]);
    t["attributedString"]["attributes"] = json!([5, "x", null]);
    let m = master("M", "S", "Junk master", 50.0, 20.0, vec![rect("C", 0.0, 0.0, 10.0, 10.0), t]);
    let inst = instance(
        "I1",
        "S",
        0.0,
        0.0,
        50.0,
        20.0,
        &[("C_layerStyle", json!("S1")), ("Label_textStyle", json!("T1")), ("Label_stringValue", json!("y"))],
    );
    let z = sketch_zip("50.2", 103, d, &[page("P", "Page", vec![inst]), page("S", "Symbols", vec![m])], &[]);
    assert!(import(&z, "f").is_ok());
}

/// A huge master expanded by many instances stops at the file's work budget.
#[test]
fn expansion_work_is_bounded() {
    let long = "x".repeat(200_000);
    let m = master("M", "S", "Heavy", 50.0, 20.0, vec![text("Long", 0.0, 0.0, 50.0, 20.0, &long, &[(0, 200_000, "Helvetica", 9.0, BLACK)])]);
    let many: Vec<Value> = (0..3000).map(|i| instance(&format!("I{i}"), "S", 0.0, 0.0, 50.0, 20.0, &[])).collect();
    let z = sketch_zip("50.2", 103, document(&["P", "S"]), &[page("P", "Page", many), page("S", "Symbols", vec![m])], &[]);
    let (_, warnings) = import(&z, "f").unwrap();
    assert!(warnings.iter().any(|w| w.contains("expand")), "{warnings:?}");
}

/// Outer overrides fanned out to many nested instances stop at the work budget.
#[test]
fn override_fan_out_is_bounded() {
    let inner = master("MB", "SB", "Cell", 10.0, 10.0, vec![text("T", 0.0, 0.0, 10.0, 10.0, "1", &[(0, 1, "Helvetica", 9.0, BLACK)])]);
    let cells: Vec<Value> = (0..3000).map(|_| instance("X", "SB", 0.0, 0.0, 10.0, 10.0, &[])).collect();
    let grid = master("MA", "SA", "Grid", 100.0, 100.0, cells);
    let overrides: Vec<(String, Value)> = (0..3000).map(|i| (format!("X/N{i}_stringValue"), json!("v"))).collect();
    let refs: Vec<(&str, Value)> = overrides.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
    let z = sketch_zip(
        "50.2",
        103,
        document(&["P", "S"]),
        &[page("P", "Page", vec![instance("I", "SA", 0.0, 0.0, 100.0, 100.0, &refs)]), page("S", "Symbols", vec![inner, grid])],
        &[],
    );
    let (_, warnings) = import(&z, "f").unwrap();
    assert!(warnings.iter().any(|w| w.contains("expand")), "{warnings:?}");
}

/// An override too large for what is left of the budget is skipped with those after it, and that is
/// reported: a nested instance's own fill colour comes before the ones for the layers inside it.
#[test]
fn an_override_past_the_budget_is_reported() {
    use super::symbols::{Symbols, apply, nested, weight};
    let (red, green) = (color(1.0, 0.0, 0.0, 1.0), color(0.0, 1.0, 0.0, 1.0));
    let ov = [("Nested_color:fill-0", &red), ("Nested/Leaf_fillColor", &green)].map(|(k, v)| (k.to_owned(), v.clone())).into();
    let shared = super::shared::Shared::read(&json!({}));
    let symbols = Symbols::read(&json!({}), &[]);
    let one = 8 + weight(&red, 0);
    for (mut budget, whole, names) in
        [(2 * one, true, vec!["_color:fill-0", "Leaf_fillColor"]), (2 * one - 1, false, vec!["_color:fill-0"]), (one - 1, false, vec![])]
    {
        let mut layers = [instance("Nested", "SI", 0.0, 0.0, 40.0, 40.0, &[])];
        assert_eq!(apply(&mut layers, &ov, &nested(&ov), &shared, &symbols, 0, &mut budget), whole);
        let handed = layers[0]["overrideValues"].as_array().unwrap();
        assert_eq!(handed.iter().filter_map(|o| o["overrideName"].as_str()).collect::<Vec<_>>(), names);
    }
    // Nor are more read than an instance may have.
    for (has, whole) in [(99_998, true), (99_999, false)] {
        let mut layers = [instance("Nested", "SI", 0.0, 0.0, 40.0, 40.0, &[])];
        layers[0]["overrideValues"] = json!(vec![json!({}); has]);
        assert_eq!(apply(&mut layers, &ov, &nested(&ov), &shared, &symbols, 0, &mut (2 * one)), whole, "{has} of its own");
    }
}

/// Sketch 50 stores "not scaled" as `scale: 0`.
#[test]
fn scale_zero_is_unscaled() {
    let mut i = instance("I1", "S1", 0.0, 0.0, 100.0, 40.0, &[]);
    i["scale"] = json!(0);
    let (_, warnings) = open(vec![i], vec![button()]);
    assert!(!warnings.iter().any(|w| w.contains("scaled")), "{warnings:?}");
}

/// A master's background shows in its instances only when the master includes it both in
/// instances and in exports (Sketch's own renders and canvas, on files built for it).
#[test]
fn master_background_in_instances_only_when_included() {
    let bg = |id: &str, sid: &str, instances: bool, exports: bool| {
        let mut m = master(id, sid, id, 20.0, 20.0, vec![]);
        m["hasBackgroundColor"] = json!(true);
        m["backgroundColor"] = json!({"_class": "color", "red": 0, "green": 0, "blue": 0, "alpha": 1});
        m["includeBackgroundColorInInstance"] = json!(instances);
        m["includeBackgroundColorInExport"] = json!(exports);
        m
    };
    let (doc, _) = open(
        vec![
            instance("Hidden", "SH", 0.0, 0.0, 20.0, 20.0, &[]),
            instance("InstancesOnly", "SI", 25.0, 0.0, 20.0, 20.0, &[]),
            instance("ExportsOnly", "SE", 50.0, 0.0, 20.0, 20.0, &[]),
            instance("Shown", "SS", 75.0, 0.0, 20.0, 20.0, &[]),
        ],
        vec![bg("MH", "SH", false, false), bg("MI", "SI", true, false), bg("ME", "SE", false, true), bg("MS", "SS", true, true)],
    );
    let (hidden, main) = instance_of(&doc, "Hidden");
    assert!(hidden.fills.is_empty(), "{:?}", hidden.fills);
    assert_eq!(main.fills.len(), 1, "the master shows its background");
    assert!(instance_of(&doc, "InstancesOnly").0.fills.is_empty());
    assert!(instance_of(&doc, "ExportsOnly").0.fills.is_empty());
    assert_eq!(instance_of(&doc, "Shown").0.fills.len(), 1);
}

/// Sketch 2025+: a symbol's (`groupBehavior` 0) or frame master's fills are its background, shown
/// in instances on the same terms.
#[test]
fn style_background_in_instances_only_when_included() {
    let m = |id: &str, sid: &str, behaviour: i64, shown: bool| {
        let mut m = master(id, sid, id, 20.0, 20.0, vec![]);
        m["groupBehavior"] = json!(behaviour);
        m["style"]["fills"] = json!([solid_fill(1.0, 1.0, 1.0, 1.0)]);
        m["includeBackgroundColorInInstance"] = json!(shown);
        m["includeBackgroundColorInExport"] = json!(shown);
        m
    };
    let (doc, _) = open_version(
        "2026.3.1",
        196,
        vec![
            instance("Symbol", "S0", 0.0, 0.0, 20.0, 20.0, &[]),
            instance("Frame", "S1", 25.0, 0.0, 20.0, 20.0, &[]),
            instance("Shown", "S2", 50.0, 0.0, 20.0, 20.0, &[]),
        ],
        vec![m("M0", "S0", 0, false), m("M1", "S1", 1, false), m("M2", "S2", 0, true)],
    );
    assert!(instance_of(&doc, "Symbol").0.fills.is_empty());
    assert!(instance_of(&doc, "Frame").0.fills.is_empty());
    assert_eq!(instance_of(&doc, "Shown").0.fills.len(), 1);
}

/// An instance fades its master as it is, so a half-transparent master stays one in an opaque
/// instance.
#[test]
fn an_instance_is_as_faded_as_its_master_and_itself_together() {
    let faded = |mut l: Value, opacity: f64| {
        l["style"]["contextSettings"] = json!({"_class": "graphicsContextSettings", "blendMode": 0, "opacity": opacity});
        l
    };
    let mut m = faded(master("M", "S", "Main", 20.0, 20.0, vec![]), 0.5);
    m["groupBehavior"] = json!(1);
    let i = |id: &str| instance(id, "S", 0.0, 0.0, 20.0, 20.0, &[]);
    let (doc, _) = open_version("2026.3.1", 196, vec![i("Plain"), faded(i("Opaque"), 1.0), faded(i("Half"), 0.5)], vec![m]);
    for (name, opacity) in [("Plain", 0.5), ("Opaque", 0.5), ("Half", 0.25)] {
        assert_eq!(instance_of(&doc, name).0.opacity, opacity, "{name}");
    }
}

/// A blend mode is the layer's that has it: a multiplied master shows plain in its instances, and
/// an instance multiplies only when it says so.
#[test]
fn an_instance_blends_by_its_own_mode() {
    let blended = |mut l: Value, mode: i64| {
        l["style"]["contextSettings"] = json!({"_class": "graphicsContextSettings", "blendMode": mode, "opacity": 1});
        l
    };
    let mut m = blended(master("M", "S", "Main", 20.0, 20.0, vec![]), 2);
    m["groupBehavior"] = json!(1);
    let i = |id: &str| instance(id, "S", 0.0, 0.0, 20.0, 20.0, &[]);
    let (doc, _) = open_version("2026.3.1", 196, vec![i("Bare"), blended(i("Normal"), 0), blended(i("Multiplied"), 2)], vec![m]);
    let multiplies = |name: &str| instance_of(&doc, name).0.blend == BlendMode::Multiply;
    assert_eq!([multiplies("Bare"), multiplies("Normal"), multiplies("Multiplied")], [false, false, true]);
    assert_eq!(doc.nodes().find(|n| n.name == "Main").unwrap().blend, BlendMode::Multiply);
}

/// A symbol clips its layers only with `clippingBehavior` 1, whatever its `groupBehavior`.
#[test]
fn symbols_clip_only_when_asked() {
    let m = |id: &str, sid: &str, behaviour: Option<i64>, clipping: Option<i64>| {
        let mut m = master(id, sid, id, 20.0, 20.0, vec![rect(&format!("R{id}"), 0.0, 10.0, 20.0, 20.0)]);
        if let Some(b) = behaviour {
            m["groupBehavior"] = json!(b);
        }
        if let Some(c) = clipping {
            m["clippingBehavior"] = json!(c);
        }
        m
    };
    let masters = vec![
        m("M0", "S0", Some(0), Some(0)),
        m("M1", "S1", Some(1), Some(0)),
        m("M2", "S2", Some(2), Some(0)),
        m("M3", "S3", Some(1), Some(1)),
        m("M4", "S4", Some(1), Some(2)),
        m("M5", "S5", None, None),
    ];
    let layers = (0..6).map(|i| instance(&format!("I{i}"), &format!("S{i}"), 30.0 * f64::from(i), 0.0, 20.0, 20.0, &[])).collect();
    let (doc, _) = open_version("2026.3.1", 196, layers, masters);
    let clips: Vec<bool> = (0..6).map(|i| instance_of(&doc, &format!("I{i}")).0.clip).collect();
    assert_eq!(clips, [false, false, false, true, false, false]);
}

/// An image override on a shape replaces its top image fill's image.
#[test]
fn image_overrides_on_shapes() {
    let pattern = |r: &str| {
        json!({"_class": "fill", "isEnabled": true, "fillType": 4, "patternFillType": 1, "patternTileScale": 1,
            "image": {"_class": "MSJSONFileReference", "_ref_class": "MSImageData", "_ref": r}})
    };
    let avatar = styled(rect("Avatar", 0.0, 0.0, 20.0, 20.0), "fills", json!([pattern("images/a.png"), pattern("images/b.png")]));
    let over = json!({"_class": "MSJSONFileReference", "_ref_class": "MSImageData", "_ref": "images/c.png"});
    let (a, b, c) = (png(1), png(2), png(3));
    let z = sketch_zip(
        "2026.3.1",
        196,
        document(&["P", "S"]),
        &[
            page("P", "Page", vec![instance("I", "S", 0.0, 0.0, 20.0, 20.0, &[("Avatar_image", over)])]),
            page("S", "Symbols", vec![master("M", "S", "Contact", 20.0, 20.0, vec![avatar])]),
        ],
        &[("images/a.png", &a), ("images/b.png", &b), ("images/c.png", &c)],
    );
    let (doc, _) = import(&z, "f").unwrap();
    let (inst, main) = instance_of(&doc, "I");
    let images = |n: &Node| -> Vec<String> {
        n.fills
            .iter()
            .filter_map(|p| match &p.kind {
                figcraft_doc::color::PaintKind::Image(i) => Some(i.image.clone()),
                _ => None,
            })
            .collect()
    };
    let (shown, master_images) = (images(inside(&doc, inst, "Avatar")), images(inside(&doc, main, "Avatar")));
    assert_eq!(shown.len(), 2);
    assert_ne!(master_images[0], master_images[1]);
    assert_eq!(shown[0], master_images[0], "the lower fill keeps its image");
    assert_ne!(shown[1], master_images[1], "the top fill takes the override");
}

/// An image override still shows when the same layer's style is overridden too (the style comes
/// first, then the image).
#[test]
fn image_overrides_survive_layer_style_overrides() {
    let pattern = |r: &str| {
        json!({"_class": "fill", "isEnabled": true, "fillType": 4, "patternFillType": 1, "patternTileScale": 1,
            "image": {"_class": "MSJSONFileReference", "_ref_class": "MSImageData", "_ref": r}})
    };
    let mut d = document(&["P", "S"]);
    d["layerStyles"]["objects"] = json!([{"_class": "sharedStyle", "do_objectID": "LS", "name": "Round",
        "value": {"_class": "style", "fills": [pattern("images/a.png")], "borders": []}}]);
    let avatar = styled(rect("Avatar", 0.0, 0.0, 20.0, 20.0), "fills", json!([pattern("images/a.png")]));
    let over = json!({"_class": "MSJSONFileReference", "_ref_class": "MSImageData", "_ref": "images/c.png"});
    let (a, c) = (png(1), png(3));
    let z = sketch_zip(
        "2026.3.1",
        196,
        d,
        &[
            page("P", "Page", vec![instance("I", "S", 0.0, 0.0, 20.0, 20.0, &[("Avatar_layerStyle", json!("LS")), ("Avatar_image", over)])]),
            page("S", "Symbols", vec![master("M", "S", "Contact", 20.0, 20.0, vec![avatar])]),
        ],
        &[("images/a.png", &a), ("images/c.png", &c)],
    );
    let (doc, _) = import(&z, "f").unwrap();
    let (inst, main) = instance_of(&doc, "I");
    let image = |n: &Node| {
        n.fills.iter().find_map(|p| match &p.kind {
            figcraft_doc::color::PaintKind::Image(i) => Some(i.image.clone()),
            _ => None,
        })
    };
    let (shown, original) = (image(inside(&doc, inst, "Avatar")), image(inside(&doc, main, "Avatar")));
    assert!(shown.is_some() && shown != original, "{shown:?} {original:?}");
}

/// So do the colours of single fills: the style replaces the fills, then each gets its colour.
#[test]
fn fill_colours_survive_layer_style_overrides() {
    let solid = |r: f64, g: f64, b: f64| json!({"_class": "fill", "isEnabled": true, "fillType": 0, "color": color(r, g, b, 1.0)});
    let mut d = document(&["P", "S"]);
    d["layerStyles"]["objects"] = json!([{"_class": "sharedStyle", "do_objectID": "LS", "name": "Two",
        "value": {"_class": "style", "fills": [solid(1.0, 0.0, 0.0), solid(0.0, 1.0, 0.0)], "borders": []}}]);
    let tile = styled(rect("Tile", 0.0, 0.0, 20.0, 20.0), "fills", json!([solid(0.0, 0.0, 0.0)]));
    let over = [("Tile_layerStyle", json!("LS")), ("Tile_color:fill-1", color(0.0, 0.0, 1.0, 1.0))];
    let pages = [
        page("P", "Page", vec![instance("I", "S", 0.0, 0.0, 20.0, 20.0, &over)]),
        page("S", "Symbols", vec![master("M", "S", "Card", 20.0, 20.0, vec![tile])]),
    ];
    let (doc, _) = import(&sketch_zip("2026.3.1", 196, d, &pages, &[]), "f").unwrap();
    let fills: Vec<_> = inside(&doc, instance_of(&doc, "I").0, "Tile")
        .fills
        .iter()
        .filter_map(|p| match &p.kind {
            figcraft_doc::color::PaintKind::Solid { color } => Some([color.r, color.g, color.b]),
            _ => None,
        })
        .collect();
    assert_eq!(fills, [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0]]);
}

/// How Sketch lays out a resized instance's layers, measured on its renders: a master of 200×100
/// with a 100×40 rectangle at (20, 30), shown at 320×60.
#[test]
fn resized_instances_lay_out_like_sketch() {
    let case = |mask: i64, version: u64| {
        let r = with(rect("R", 20.0, 30.0, 100.0, 40.0), "resizingConstraint", json!(mask));
        let m = master("M", "S", "Box", 200.0, 100.0, vec![r]);
        let (doc, _) = open_version("64", version, vec![instance("I", "S", 0.0, 0.0, 320.0, 60.0, &[])], vec![m]);
        let (inst, _) = instance_of(&doc, "I");
        let b = doc.world_bounds(inside(&doc, inst, "R").id).unwrap();
        (b.x0, b.y0, b.width(), b.height())
    };
    let near = |a: (f64, f64, f64, f64), b: (f64, f64, f64, f64)| {
        (a.0 - b.0).abs() < 0.5 && (a.1 - b.1).abs() < 0.5 && (a.2 - b.2).abs() < 0.5 && (a.3 - b.3).abs() < 0.5
    };
    // Sketch 52 and newer (format 110+).
    for (mask, want) in [
        (63, (32.0, 18.0, 160.0, 24.0)),
        (59, (20.0, 18.0, 166.67, 24.0)),
        (62, (40.0, 18.0, 200.0, 24.0)),
        (61, (62.0, 18.0, 100.0, 24.0)),
        (58, (20.0, 18.0, 220.0, 24.0)),
        (57, (20.0, 18.0, 100.0, 24.0)),
        (60, (140.0, 18.0, 100.0, 24.0)),
        (54, (40.0, 12.86, 200.0, 17.14)),
        (0, (32.0, 18.0, 160.0, 24.0)),
        (47, (32.0, 10.0, 160.0, 40.0)),
    ] {
        let got = case(mask, 125);
        assert!(near(got, want), "mask {mask}: {got:?} vs {want:?}");
    }
    // Older files: everything scales.
    for mask in [59, 62, 61, 0] {
        let got = case(mask, 103);
        assert!(near(got, (32.0, 18.0, 160.0, 24.0)), "legacy mask {mask}: {got:?}");
    }
}

/// A nested swap to a symbol the file doesn't have keeps the original, as Sketch shows it.
#[test]
fn swap_to_a_missing_symbol_keeps_the_original() {
    let icon = master("MA", "SA", "Icon A", 20.0, 20.0, vec![rect("Dot A", 0.0, 0.0, 20.0, 20.0)]);
    let card = master("MC", "SC", "Card", 100.0, 40.0, vec![instance("N", "SA", 0.0, 0.0, 20.0, 20.0, &[])]);
    let (doc, warnings) = open(vec![instance("I", "SC", 0.0, 0.0, 100.0, 40.0, &[("N_symbolID", json!("GONE"))])], vec![icon, card]);
    let (inst, _) = instance_of(&doc, "I");
    assert!(doc.subtree(inst.id).into_iter().filter_map(|i| doc.node(i)).any(|n| n.name == "Dot A"));
    assert!(!warnings.iter().any(|w| w.contains("empty frames")), "{warnings:?}");
}

/// Overrides of a text's size, weight and alignment, of the colour of a border or a shadow, and of a
/// layer's sizing.
#[test]
fn overrides_of_type_lines_and_sizing() {
    let label = text("Label", 0.0, 0.0, 80.0, 20.0, "Go", &[(0, 2, "SFPro-RegularItalic", 14.0, BLACK)]);
    let line = json!({"_class": "border", "isEnabled": true, "fillType": 0, "thickness": 1, "position": 1, "color": color(0.0, 0.0, 0.0, 1.0)});
    let cast =
        json!({"_class": "shadow", "isEnabled": true, "blurRadius": 4, "offsetX": 0, "offsetY": 2, "spread": 0, "color": color(0.0, 0.0, 0.0, 1.0)});
    let mut row = styled(styled(frame_group("Row", 0.0, 0.0, 60.0, 20.0, vec![]), "borders", json!([line])), "shadows", json!([cast]));
    row["horizontalSizing"] = json!(0);
    let mut inner = styled(master("MI", "SI", "Inner", 60.0, 20.0, vec![]), "shadows", json!([cast]));
    inner["groupBehavior"] = json!(1);
    let nested = instance("Nested", "SI", 0.0, 0.0, 60.0, 20.0, &[]);
    let m = stack(master("M", "S", "Main", 100.0, 80.0, vec![label, row, nested]), 1, 0, 0, 0.0, [0.0; 4]);
    let red = || color(1.0, 0.0, 0.0, 1.0);
    let over = [
        ("Label_textSize", json!("20.00")),
        ("Label_textWeight", json!({"NSCTFontWeightTrait": 0.3, "NSCTFontSlantTrait": 0})),
        ("Label_textHAlign", json!("center")),
        ("Row_color:border-0", red()),
        ("Row_color:shadow-0", red()),
        ("Row_horizontalSizing", json!(2)),
        ("Nested_color:shadow-0", red()),
    ];
    let own = instance("Own", "SI", 200.0, 0.0, 60.0, 20.0, &[("Own_color:shadow-0", red())]);
    let (doc, _) = open_version("2026.3.1", 196, vec![instance("I", "S", 0.0, 0.0, 100.0, 80.0, &over), own], vec![m, inner]);
    let top = doc.nodes().find(|n| n.name == "I").unwrap();
    let at = |name: &str| top.children.iter().filter_map(|c| doc.node(*c)).find(|n| n.name == name).unwrap();
    let NodeKind::Text(t) = &at("Label").kind else { panic!("not text") };
    assert_eq!((t.style.font_size, t.style.font_style.as_str(), t.align_h), (20.0, "Semi Bold Italic", figcraft_doc::TextAlignH::Center));
    let is_red = |c: figcraft_doc::color::Color| (c.r, c.g) == (1.0, 0.0);
    let shadow = |n: &figcraft_doc::Node| matches!(&n.effects[0].kind, figcraft_doc::EffectKind::DropShadow(s) if is_red(s.color));
    let row = at("Row");
    assert!(matches!(&row.strokes[0].kind, figcraft_doc::color::PaintKind::Solid { color } if is_red(*color)));
    assert_eq!(row.child_layout.sizing_h, figcraft_doc::Sizing::Fill);
    assert!(shadow(row) && shadow(at("Nested")) && shadow(instance_of(&doc, "Own").0));
}

/// A layer style given to an instance is its symbol's in that place, by the instance itself or by the
/// one around it.
#[test]
fn a_layer_style_override_of_an_instance_restyles_its_symbol() {
    let mut shown = styled(master("MI", "SI", "Inner", 20.0, 20.0, vec![]), "fills", json!([solid_fill(0.0, 0.0, 0.0, 1.0)]));
    shown["groupBehavior"] = json!(1);
    (shown["includeBackgroundColorInInstance"], shown["includeBackgroundColorInExport"]) = (json!(true), json!(true));
    let m = master("M", "S", "Main", 40.0, 40.0, vec![instance("Nested", "SI", 0.0, 0.0, 20.0, 20.0, &[])]);
    let mut d = document(&["P", "S"]);
    let red = json!({"_class": "style", "fills": [solid_fill(1.0, 0.0, 0.0, 1.0)]});
    d["layerStyles"] =
        json!({"_class": "sharedStyleContainer", "objects": [{"_class": "sharedStyle", "do_objectID": "RED", "name": "Red", "value": red}]});
    let own = instance("Own", "SI", 100.0, 0.0, 20.0, 20.0, &[("Own_layerStyle", json!("RED"))]);
    let layers = vec![instance("I", "S", 0.0, 0.0, 40.0, 40.0, &[("Nested_layerStyle", json!("RED"))]), own];
    let z = sketch_zip("2026.3.1", 196, d, &[page("P", "Page", layers), page("S", "Symbols", vec![shown, m])], &[]);
    let (doc, _) = import(&z, "f").unwrap();
    let is_red = |n: &figcraft_doc::Node| matches!(&n.fills[..], [p] if matches!(&p.kind, figcraft_doc::color::PaintKind::Solid { color } if (color.r, color.g) == (1.0, 0.0)));
    let nested = instance_of(&doc, "I").0.children.iter().filter_map(|c| doc.node(*c)).find(|n| n.name == "Nested").unwrap();
    assert!(is_red(instance_of(&doc, "Own").0) && is_red(nested));
}

/// An instance can be the mask of the layers after it: it clips them by what it draws, and shows
/// itself under them as other masks do.
#[test]
fn an_instance_masks_the_layers_after_it() {
    let mut clip = instance("Clip", "S1", 0.0, 0.0, 40.0, 40.0, &[]);
    clip["hasClippingMask"] = json!(true);
    clip["clippingMaskMode"] = json!(0);
    let dot = styled(rect("Dot", 0.0, 0.0, 10.0, 10.0), "fills", json!([solid_fill(1.0, 0.0, 0.0, 1.0)]));
    let under = styled(rect("Under", 0.0, 0.0, 40.0, 40.0), "fills", json!([solid_fill(0.0, 0.0, 1.0, 1.0)]));
    let (doc, _) = open(vec![group("G", 0.0, 0.0, 40.0, 40.0, vec![clip, under])], vec![master("M1", "S1", "Shape", 40.0, 40.0, vec![dot])]);
    let clip = named(&doc, "Clip").into_iter().find(|n| n.is_mask).expect("the instance masks");
    assert_eq!(clip.mask_type, figcraft_doc::MaskType::Vector);
    let drawn = named(&doc, "Clip (drawn)");
    assert_eq!(drawn.len(), 1, "and shows itself");
    assert!(!drawn[0].is_mask);
}

/// Masks inside masks: each one's drawn copy holds the copies in it, so thirty symbols would come to
/// a billion layers. The file's budget ends that.
#[test]
fn instances_that_mask_inside_one_another_stop_at_the_budget() {
    let masking = |id: &str| {
        let mut l = instance("Clip", id, 0.0, 0.0, 40.0, 40.0, &[]);
        (l["hasClippingMask"], l["clippingMaskMode"]) = (json!(true), json!(0));
        l
    };
    let dot = styled(rect("Dot", 0.0, 0.0, 10.0, 10.0), "fills", json!([solid_fill(1.0, 0.0, 0.0, 1.0)]));
    let mut masters = vec![master("M0", "S0", "Shape", 40.0, 40.0, vec![dot])];
    for i in 1..30 {
        masters.push(master(&format!("M{i}"), &format!("S{i}"), "Shape", 40.0, 40.0, vec![masking(&format!("S{}", i - 1))]));
    }
    let z = sketch_zip("50.2", 103, document(&["P", "S"]), &[page("P", "Page", vec![masking("S29")]), page("S", "Symbols", masters)], &[]);
    let (_, warnings) = super::import_within_nodes(&z, "f", 10_000).unwrap();
    assert!(warnings.iter().any(|w| w.contains("only mask")), "{warnings:?}");
}

/// An instance's `scale` scales what its master holds: letters, borders and effects too, unlike a
/// change of its size. A nested instance is scaled by both.
#[test]
fn a_scaled_instance_scales_what_it_holds() {
    let mut star = json!({"_class": "star", "radius": 0.5});
    super::scale::lengths(&mut star, 0.5, true);
    assert_eq!(star["radius"], json!(0.5), "a share, not a length");
    let shadow = json!({"_class": "shadow", "isEnabled": true, "blurRadius": 8, "offsetX": 0, "offsetY": 4, "spread": 2,
        "color": color(0.0, 0.0, 0.0, 0.5), "contextSettings": {"_class": "graphicsContextSettings", "blendMode": 0, "opacity": 1}});
    let border = json!({"_class": "border", "isEnabled": true, "fillType": 0, "color": color(0.0, 0.0, 0.0, 1.0), "position": 1, "thickness": 2});
    let box_ = styled(styled(rect("Box", 0.0, 0.0, 40.0, 40.0), "borders", json!([border])), "shadows", json!([shadow]));
    let mut inner = instance("Inner", "S1", 0.0, 0.0, 20.0, 20.0, &[]);
    inner["scale"] = json!(0.5);
    let mut outer = instance("Outer", "S2", 0.0, 0.0, 50.0, 50.0, &[]);
    outer["scale"] = json!(0.5);
    let (doc, warnings) = open(
        vec![outer],
        vec![
            master("M1", "S1", "Icon", 40.0, 40.0, vec![box_, text("Label", 0.0, 0.0, 40.0, 20.0, "Go", &[(0, 2, "Helvetica", 16.0, BLACK)])]),
            master("M2", "S2", "Card", 100.0, 100.0, vec![inner]),
        ],
    );
    let (outer, _) = instance_of(&doc, "Outer");
    let (b, label) = (inside(&doc, outer, "Box"), inside(&doc, outer, "Label"));
    assert_eq!((b.width, b.height), (10.0, 10.0));
    assert_eq!(b.stroke.weight, 0.5);
    let figcraft_doc::EffectKind::DropShadow(s) = &b.effects[0].kind else { panic!("{:?}", b.effects) };
    assert_eq!((s.radius, s.offset.1, s.spread), (2.0, 1.0, 0.5));
    let NodeKind::Text(t) = &label.kind else { panic!("{:?}", label.kind) };
    assert_eq!(t.style.font_size, 4.0);
    assert!(!warnings.iter().any(|w| w.contains("scaled")), "{warnings:?}");
}

/// `m` as a symbol with a smart layout along `axis` (0 across, 1 down).
fn smart(mut m: Value, axis: i64) -> Value {
    m["groupLayout"] = json!({"_class": "MSImmutableInferredGroupLayout", "axis": axis, "layoutAnchor": 0, "maxSize": 0, "minSize": 0});
    m
}

/// A symbol whose smart layout runs down: a header (an instance 10 high), 4 of space, a line, and a
/// background behind both.
fn smart_card() -> Vec<Value> {
    let part = |id: &str, sid: &str, h: f64| master(id, sid, id, 40.0, h, vec![rect("Fill", 0.0, 0.0, 40.0, h)]);
    let layers = vec![rect("Back", 0.0, 0.0, 40.0, 16.0), rect("Line", 0.0, 14.0, 40.0, 2.0), instance("Head", "SA", 0.0, 0.0, 40.0, 10.0, &[])];
    vec![smart(master("MC", "SC", "Card", 40.0, 16.0, layers), 1), part("Low", "SA", 10.0), part("Tall", "SB", 30.0)]
}

/// In a symbol with a smart layout, an override that swaps an instance for a taller symbol moves
/// what is below it down, and the background grows.
#[test]
fn a_smart_layout_makes_room_for_a_swapped_symbol() {
    let (doc, _) = open(vec![instance("I", "SC", 0.0, 0.0, 40.0, 36.0, &[("Head_symbolID", json!("SB"))])], smart_card());
    let (i, _) = instance_of(&doc, "I");
    let (line, back, head) = (inside(&doc, i, "Line"), inside(&doc, i, "Back"), inside(&doc, i, "Head"));
    assert_eq!((line.transform.translation().y, line.height), (34.0, 2.0));
    assert_eq!((back.height, head.height), (36.0, 30.0));
}

/// In a symbol that doesn't adjust its content on resizing, the background stays as long as it is.
#[test]
fn a_smart_layout_that_keeps_its_content_keeps_its_background() {
    let mut masters = smart_card();
    masters[0]["resizesContent"] = json!(0);
    let (doc, _) = open(vec![instance("I", "SC", 0.0, 0.0, 40.0, 2.0, &[("Head_symbolID", json!(""))])], masters);
    let (i, _) = instance_of(&doc, "I");
    let (line, back) = (inside(&doc, i, "Line"), inside(&doc, i, "Back"));
    assert_eq!((line.transform.translation().y, line.height, back.height), (0.0, 2.0, 16.0));
}

/// An override its symbol has turned off stays in the file and does nothing.
#[test]
fn an_override_the_symbol_has_turned_off_does_nothing() {
    let words = |id: &str| text(id, 0.0, 0.0, 80.0, 20.0, "Go", &[(0, 2, "Helvetica", 14.0, BLACK)]);
    let mut m = master("M", "S", "Main", 80.0, 40.0, vec![words("Fixed"), words("Free")]);
    let property = |name: &str, on: bool| json!({"_class": "MSImmutableOverrideProperty", "overrideName": name, "canOverride": on});
    m["overrideProperties"] = json!([property("Fixed_stringValue", false), property("Free_stringValue", true)]);
    let over = [("Fixed_stringValue", json!("Went")), ("Free_stringValue", json!("Went"))];
    let (doc, _) = open(vec![instance("I", "S", 0.0, 0.0, 80.0, 40.0, &over)], vec![m]);
    let (i, _) = instance_of(&doc, "I");
    let says = |name: &str| match &inside(&doc, i, name).kind {
        NodeKind::Text(t) => t.characters.clone(),
        _ => panic!("not a text"),
    };
    assert_eq!([says("Fixed"), says("Free")], ["Go", "Went"]);
}

/// One it hides goes with the space after it.
#[test]
fn a_smart_layout_closes_up_over_a_hidden_layer() {
    let (doc, _) = open(vec![instance("I", "SC", 0.0, 0.0, 40.0, 2.0, &[("Head_symbolID", json!(""))])], smart_card());
    let (i, _) = instance_of(&doc, "I");
    let line = inside(&doc, i, "Line");
    assert_eq!((line.transform.translation().y, line.height), (0.0, 2.0));
}

/// A longer label pushes what is after it as far as the instance grew.
#[test]
fn a_smart_layout_makes_room_for_a_longer_text() {
    let label = text("Label", 10.0, 0.0, 30.0, 20.0, "Go", &[(0, 2, "Helvetica", 14.0, BLACK)]);
    let m = smart(master("M", "S", "Button", 60.0, 20.0, vec![label, rect("Icon", 45.0, 5.0, 10.0, 10.0)]), 0);
    let (doc, _) = open(vec![instance("I", "S", 0.0, 0.0, 85.0, 20.0, &[("Label_stringValue", json!("Go further"))])], vec![m]);
    let (i, _) = instance_of(&doc, "I");
    let (label, icon) = (inside(&doc, i, "Label"), inside(&doc, i, "Icon"));
    assert_eq!((label.transform.translation().x, label.width), (10.0, 55.0));
    assert_eq!((icon.transform.translation().x, icon.width), (70.0, 10.0));
}

/// In an instance of another size, a stack's layer that is out of its layout follows its pins; its
/// items don't move by theirs, the layout places them. A hugging stack its pins stretch stays so.
#[test]
fn layers_out_of_a_stack_follow_their_pins() {
    // All four sides pinned: the size takes the change.
    let pinned = |mut l: Value| {
        l["resizingConstraint"] = json!(18);
        l
    };
    let mut back = pinned(rect("Back", 0.0, 0.0, 100.0, 40.0));
    back["flexItem"] = json!({"_class": "MSImmutableFlexItem", "ignoreLayout": true});
    let item = pinned(rect("Item", 10.0, 10.0, 20.0, 20.0));
    let bar = stack(master("M0", "S0", "Bar", 100.0, 40.0, vec![back, item]), 0, 0, 1, 0.0, [10.0; 4]);
    let mut row = pinned(stack(group("Row", 0.0, 0.0, 100.0, 40.0, vec![rect("In it", 0.0, 0.0, 30.0, 40.0)]), 0, 0, 1, 0.0, [0.0; 4]));
    (row["groupBehavior"], row["horizontalSizing"], row["verticalSizing"]) = (json!(1), json!(1), json!(1));
    // As newer files have the pins: the start and the end.
    (row["horizontalPins"], row["verticalPins"]) = (json!(5), json!(5));
    let plain = master("M1", "S1", "Plain", 100.0, 40.0, vec![row]);
    let (doc, _) = open_version(
        "2026.3.1",
        196,
        vec![instance("Wide", "S0", 0.0, 0.0, 150.0, 60.0, &[]), instance("Holder", "S1", 0.0, 100.0, 150.0, 40.0, &[])],
        vec![bar, plain],
    );
    let size = |n: &Node| (n.width, n.height);
    let wide = instance_of(&doc, "Wide").0;
    assert_eq!(size(inside(&doc, wide, "Back")), (150.0, 60.0));
    assert_eq!(size(inside(&doc, wide, "Item")), (20.0, 20.0));
    let row = inside(&doc, instance_of(&doc, "Holder").0, "Row");
    assert_eq!(size(row), (150.0, 40.0));
    let sizing = (row.child_layout.sizing_h, row.child_layout.sizing_v);
    assert_eq!(sizing, (figcraft_doc::Sizing::Fixed, figcraft_doc::Sizing::Hug), "only the side that changed");
}

/// An instance of a symbol that keeps its background out of its instances still casts the symbol's
/// shadows, from a fill at 0%. Without shadows it has no fill.
#[test]
fn an_instance_without_its_symbols_background_casts_its_shadows() {
    let m = |id: &str, sid: &str, shadows: Value| {
        let mut m = styled(master(id, sid, id, 20.0, 20.0, vec![]), "fills", json!([solid_fill(1.0, 1.0, 1.0, 1.0)]));
        m["style"]["shadows"] = shadows;
        m["groupBehavior"] = json!(1);
        (m["includeBackgroundColorInInstance"], m["includeBackgroundColorInExport"]) = (json!(false), json!(false));
        m
    };
    let shadow = json!({"_class": "shadow", "isEnabled": true, "blurRadius": 4, "offsetX": 0, "offsetY": 2, "spread": 0,
        "color": {"_class": "color", "red": 0, "green": 0, "blue": 0, "alpha": 0.5}});
    let (doc, _) = open_version(
        "2026.3.1",
        196,
        vec![instance("Raised", "S0", 0.0, 0.0, 20.0, 20.0, &[]), instance("Flat", "S1", 40.0, 0.0, 20.0, 20.0, &[])],
        vec![m("M0", "S0", json!([shadow])), m("M1", "S1", json!([]))],
    );
    let raised = instance_of(&doc, "Raised").0;
    assert_eq!(raised.fills.iter().map(|f| f.opacity).collect::<Vec<_>>(), [0.0]);
    assert_eq!(raised.effects.len(), 1);
    assert!(instance_of(&doc, "Flat").0.fills.is_empty());
}

/// An instance's image override without a layer's name is for the image its master is filled with; so
/// is one an outer instance has for it.
#[test]
fn image_overrides_on_an_instance_are_its_masters() {
    let file = |r: &str| json!({"_class": "MSJSONFileReference", "_ref_class": "MSImageData", "_ref": r});
    let mut avatar = master("M", "S", "Avatar", 20.0, 20.0, vec![]);
    avatar["style"]["fills"] =
        json!([{"_class": "fill", "isEnabled": true, "fillType": 4, "patternFillType": 1, "patternTileScale": 1, "image": file("images/a.png")}]);
    avatar["groupBehavior"] = json!(1);
    (avatar["includeBackgroundColorInInstance"], avatar["includeBackgroundColorInExport"]) = (json!(true), json!(true));
    let card = master("N", "T", "Card", 40.0, 40.0, vec![instance("Inner", "S", 0.0, 0.0, 20.0, 20.0, &[])]);
    let (a, b) = (png(1), png(2));
    let z = sketch_zip(
        "2026.3.1",
        196,
        document(&["P", "S"]),
        &[
            page(
                "P",
                "Page",
                vec![
                    instance("Plain", "S", 0.0, 0.0, 20.0, 20.0, &[]),
                    instance("Own", "S", 30.0, 0.0, 20.0, 20.0, &[("Own_image", file("images/b.png"))]),
                    instance("Outer", "T", 60.0, 0.0, 40.0, 40.0, &[("Inner_image", file("images/b.png"))]),
                ],
            ),
            page("S", "Symbols", vec![avatar, card]),
        ],
        &[("images/a.png", &a), ("images/b.png", &b)],
    );
    let (doc, _) = import(&z, "f").unwrap();
    let image = |n: &Node| match n.fills.first().map(|p| &p.kind) {
        Some(figcraft_doc::color::PaintKind::Image(i)) => i.image.clone(),
        other => panic!("{other:?}"),
    };
    let (plain, own, outer) = (instance_of(&doc, "Plain").0, instance_of(&doc, "Own").0, instance_of(&doc, "Outer").0);
    assert_ne!(image(own), image(plain));
    assert_eq!(image(inside(&doc, outer, "Inner")), image(own));
}

/// Layers nested as deep as the import takes them are all counted against its budgets.
#[test]
fn deep_layers_are_all_counted() {
    let mut deep = json!({"type": "RECTANGLE"});
    for _ in 0..299 {
        deep = json!({"type": "FRAME", "children": [deep]});
    }
    assert_eq!(super::tree::layers_in(&deep, 0), 300);
    assert!(super::symbols::weight(&deep, 0) > 600);
    // Deeper than any import nests them, they are past any budget.
    for _ in 0..600 {
        deep = json!({"type": "FRAME", "children": [deep]});
    }
    assert!(super::tree::layers_in(&deep, 0) >= super::tree::PAST_LAYERS && super::symbols::weight(&deep, 0) >= super::tree::PAST_WORK);
}

/// A group with a smart layout makes room for a text that an override changed, as wide as measured, before
/// the instance is laid out at its size: at twice the symbol's, the group's middle is twice as far.
#[test]
fn a_smart_group_makes_room_for_a_text_before_it_is_resized() {
    let mut label = text("Input", 0.0, 0.0, 30.0, 20.0, "In", &[(0, 2, "Helvetica", 14.0, BLACK)]);
    label["textBehaviour"] = json!(0);
    let content = smart(group("Content", 10.0, 0.0, 41.0, 20.0, vec![rect("Cursor", 40.0, 2.0, 1.0, 16.0), label]), 0);
    let fixed_width = |mut l: Value| {
        l["resizingConstraint"] = json!(61);
        l
    };
    let m = master("M", "S", "Field", 100.0, 20.0, vec![fixed_width(content)]);
    let z = sketch_zip(
        "2026.3.1",
        196,
        document(&["P", "S"]),
        &[
            page("P", "Page", vec![instance("I", "S", 0.0, 0.0, 200.0, 20.0, &[("Input_stringValue", json!("Longer"))])]),
            page("S", "Symbols", vec![m]),
        ],
        &[],
    );
    let widths: crate::sketch::TextWidth = Box::new(|s, _, _, _| Some(s.len() as f64 * 10.0));
    let (doc, _) = crate::sketch::import_measured(&z, "f", None, Some(widths)).unwrap();
    let (i, _) = instance_of(&doc, "I");
    let (group, input, cursor) = (inside(&doc, i, "Content"), inside(&doc, i, "Input"), inside(&doc, i, "Cursor"));
    // 60 wide instead of 30, the group 71; its middle at 10 + 35.5, twice that in the instance.
    assert_eq!((input.width, group.width), (60.0, 71.0));
    assert!((group.transform.translation().x - (91.0 - 35.5)).abs() < 1e-6, "{:?}", group.transform);
    assert_eq!(cursor.transform.translation().x, 70.0);
}
