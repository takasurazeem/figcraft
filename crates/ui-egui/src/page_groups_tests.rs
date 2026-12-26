//! Page groups in the pages list, driven through egui headless: a page dragged onto another goes
//! under it, dragged to a row's edge it moves there, and the arrow folds a group.

use egui::{Event, Modifiers, PointerButton, Pos2, accesskit};
use figcraft_doc::NodeId;
use figcraft_engine::Session;
use serde_json::json;

use crate::layers_drag_tests::Ui;

/// Pages `Page 1`, `Desktop`, `Home`, `Cases`, all at the top level, with `Page 1` open.
fn four_pages() -> (Ui, [NodeId; 4]) {
    let mut s = Session::new();
    let first = s.page().unwrap();
    for name in ["Desktop", "Home", "Cases"] {
        s.execute("page.add", &json!({"name": name})).unwrap();
    }
    s.execute("page.select", &json!({"id": first})).unwrap();
    let pages: [NodeId; 4] = s.doc().unwrap().pages.clone().try_into().unwrap();
    let u = Ui::new(s);
    u.ctx.enable_accesskit();
    (u, pages)
}

/// The middle of the pages-list row (or fold arrow) labelled `label`, `None` when it isn't shown.
fn find(u: &mut Ui, role: accesskit::Role, label: &str) -> Option<Pos2> {
    u.frame(vec![]);
    let out = u.frame_output(vec![]);
    let nodes = out.platform_output.accesskit_update.expect("an AccessKit update").nodes;
    let bounds = nodes.iter().find(|(_, n)| n.role() == role && n.label() == Some(label))?.1.bounds()?;
    Some(Pos2::new(((bounds.x0 + bounds.x1) / 2.0) as f32, ((bounds.y0 + bounds.y1) / 2.0) as f32))
}

fn row(u: &mut Ui, name: &str) -> Pos2 {
    find(u, accesskit::Role::ListBoxOption, name).unwrap_or_else(|| panic!("no row for {name}"))
}

fn button(u: &mut Ui, pos: Pos2, pressed: bool) {
    u.frame(vec![Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }]);
}

/// Drag the row at `from` and let go at `to`.
fn drag(u: &mut Ui, from: Pos2, to: Pos2) {
    u.frame(vec![Event::PointerMoved(from)]);
    button(u, from, true);
    for k in 1..=4 {
        u.frame(vec![Event::PointerMoved(from + (to - from) * (k as f32 / 4.0))]);
    }
    button(u, to, false);
}

fn parent(u: &Ui, id: NodeId) -> Option<NodeId> {
    u.app.session.doc().unwrap().page_parent(id)
}

#[test]
fn a_page_is_dragged_under_another_and_back_out() {
    let (mut u, [first, desktop, home, cases]) = four_pages();
    let (to, from) = (row(&mut u, "Desktop"), row(&mut u, "Home"));
    drag(&mut u, from, to);
    assert_eq!(parent(&u, home), Some(desktop), "dropped on a row's middle");
    // Just below the open group's own row: its first page.
    let (to, from) = (row(&mut u, "Desktop"), row(&mut u, "Cases"));
    drag(&mut u, from, to + egui::vec2(0.0, 13.0));
    assert_eq!(parent(&u, cases), Some(desktop));
    assert_eq!(u.app.session.doc().unwrap().pages, [first, desktop, cases, home]);
    // The top edge of a top-level row: before it, at the top level.
    let (to, from) = (row(&mut u, "Page 1"), row(&mut u, "Home"));
    drag(&mut u, from, to - egui::vec2(0.0, 13.0));
    assert_eq!(parent(&u, home), None);
    assert_eq!(u.app.session.doc().unwrap().pages, [home, first, desktop, cases]);
    assert_eq!(u.app.session.page().unwrap(), first, "dragging opens no page");
}

#[test]
fn folding_a_group_hides_its_pages_until_one_of_them_is_opened() {
    let (mut u, [_, desktop, home, _]) = four_pages();
    u.app.session.execute("page.move", &json!({"id": home, "parent": desktop})).unwrap();
    let arrow = find(&mut u, accesskit::Role::Button, "Show pages under Desktop").expect("a fold arrow");
    for pressed in [true, false] {
        button(&mut u, arrow, pressed);
    }
    assert!(find(&mut u, accesskit::Role::ListBoxOption, "Home").is_none(), "folded away");
    assert!(find(&mut u, accesskit::Role::ListBoxOption, "Cases").is_some(), "the next group stays");
    assert_eq!(u.app.session.prefs.folded_pages.len(), 1, "remembered");
    u.app.session.execute("page.select", &json!({"id": home})).unwrap();
    assert!(find(&mut u, accesskit::Role::ListBoxOption, "Home").is_some(), "the open page shows");
}

#[test]
fn a_folded_groups_count_shows_on_a_highlighted_row() {
    let (mut u, [_, desktop, home, _]) = four_pages();
    u.app.session.execute("page.move", &json!({"id": home, "parent": desktop})).unwrap();
    let arrow = find(&mut u, accesskit::Role::Button, "Show pages under Desktop").expect("a fold arrow");
    for pressed in [true, false] {
        button(&mut u, arrow, pressed);
    }
    let at = row(&mut u, "Desktop");
    u.frame(vec![Event::PointerMoved(at)]);
    u.frame(vec![]);
    let shapes = u.frame_output(vec![]).shapes;
    let fill = shapes
        .iter()
        .position(|s| matches!(&s.shape, egui::Shape::Rect(r) if r.fill.a() > 0 && r.rect.height() == 32.0 && r.rect.contains(at)))
        .expect("the hovered row is filled");
    let count = shapes
        .iter()
        .position(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == "1" && (t.pos.y - at.y).abs() < 16.0))
        .expect("the folded row counts its pages");
    assert!(count > fill, "the row's fill is painted over the count");
}
