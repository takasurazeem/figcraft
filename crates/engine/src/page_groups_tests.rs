//! Page groups through the commands: `page.add`, `page.move` and `page.list` take and report a
//! page's parent, and the grouping follows undo, saving, duplicating and importing.

use figcraft_doc::NodeId;
use serde_json::{Value, json};

use crate::Session;

fn ex(s: &mut Session, cmd: &str, p: Value) -> Value {
    s.execute(cmd, &p).unwrap_or_else(|e| panic!("{cmd}: {e}"))
}

fn add(s: &mut Session, name: &str, parent: Option<NodeId>) -> NodeId {
    NodeId(ex(s, "page.add", json!({"name": name, "parent": parent}))["id"].as_u64().unwrap())
}

/// `page.list` as `(name, parent's name)` in list order.
fn list(s: &mut Session) -> Vec<(String, String)> {
    let pages = ex(s, "page.list", json!({}));
    let pages = pages.as_array().unwrap();
    let name = |id: &Value| pages.iter().find(|p| p["id"] == *id).map_or(String::new(), |p| p["name"].as_str().unwrap().to_string());
    pages.iter().map(|p| (p["name"].as_str().unwrap().to_string(), name(&p["parent"]))).collect()
}

fn pairs(want: &[(&str, &str)]) -> Vec<(String, String)> {
    want.iter().map(|(n, p)| (n.to_string(), p.to_string())).collect()
}

/// A session with `Page 1`, `Desktop` holding `Home` and `Cases`, and `Cases` holding `One`.
fn grouped() -> (Session, [NodeId; 4]) {
    let mut s = Session::new();
    let desktop = add(&mut s, "Desktop", None);
    let home = add(&mut s, "Home", Some(desktop));
    let cases = add(&mut s, "Cases", Some(desktop));
    let one = add(&mut s, "One", Some(cases));
    (s, [desktop, home, cases, one])
}

const GROUPED: [(&str, &str); 5] = [("Page 1", ""), ("Desktop", ""), ("Home", "Desktop"), ("Cases", "Desktop"), ("One", "Cases")];

#[test]
fn pages_are_added_and_moved_under_a_parent_and_back() {
    let (mut s, [desktop, home, cases, _]) = grouped();
    assert_eq!(list(&mut s), pairs(&GROUPED));
    // `One` is the open page: regrouping another page is still its to undo, like a reorder.
    let depth = s.undo_depth().0;
    ex(&mut s, "page.move", json!({"id": cases, "parent": null}));
    assert_eq!(list(&mut s), pairs(&[("Page 1", ""), ("Desktop", ""), ("Home", "Desktop"), ("Cases", ""), ("One", "Cases")]));
    assert_eq!(s.undo_depth().0, depth + 1, "one undo step");
    ex(&mut s, "edit.undo", json!({}));
    assert_eq!(list(&mut s), pairs(&GROUPED), "undone");
    // An index alone keeps the parent: before `Home`, still under `Desktop`.
    ex(&mut s, "page.move", json!({"id": cases, "index": 2}));
    assert_eq!(list(&mut s), pairs(&[("Page 1", ""), ("Desktop", ""), ("Cases", "Desktop"), ("One", "Cases"), ("Home", "Desktop")]));
    let depth = s.undo_depth().0;
    for bad in [json!({"id": desktop, "parent": cases}), json!({"id": home, "parent": 999_999}), json!({"id": home})] {
        assert!(s.execute("page.move", &bad).is_err(), "{bad}");
    }
    assert!(s.execute("page.add", &json!({"parent": 999_999})).is_err());
    assert!(s.execute("page.rename", &json!({"id": desktop, "name": "-"})).is_err(), "a group can't become a divider");
    assert_eq!(s.undo_depth().0, depth, "refusals change nothing");
}

#[test]
fn deleting_a_parent_keeps_its_pages_and_duplicating_stays_beside_it() {
    let (mut s, [_, _, cases, _]) = grouped();
    ex(&mut s, "page.duplicate", json!({"id": cases}));
    assert_eq!(list(&mut s)[3..], pairs(&[("Cases", "Desktop"), ("One", "Cases"), ("Copy of Cases", "Desktop")])[..]);
    ex(&mut s, "page.delete", json!({"id": cases}));
    assert_eq!(list(&mut s)[3..], pairs(&[("One", "Desktop"), ("Copy of Cases", "Desktop")])[..]);
}

#[test]
fn groups_survive_saving_reopening_and_importing() {
    let (s, _) = grouped();
    let bytes = figcraft_format::save_bytes(s.doc().unwrap(), None).unwrap();
    let (back, issues) = figcraft_format::load_bytes(&bytes).unwrap();
    assert!(issues.is_empty(), "{issues:?}");
    assert_eq!(list(&mut Session::with_document(back)), pairs(&GROUPED));
    // Importing into another file gives the pages new ids; they stay grouped.
    let dir = std::env::temp_dir().join(format!("figcraft-page-groups-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("grouped.figcraft");
    std::fs::write(&path, &bytes).unwrap();
    let mut other = Session::new();
    add(&mut other, "Here", None);
    ex(&mut other, "file.import", json!({"path": path.to_string_lossy()}));
    std::fs::remove_dir_all(&dir).unwrap();
    let imported = list(&mut other);
    assert_eq!(imported[imported.len() - 4..], pairs(&GROUPED)[1..]);
}
