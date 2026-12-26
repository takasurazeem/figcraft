//! Page groups in the pages list: which pages show, the fold arrow, and dragging a page onto
//! another to put it under it, or between rows to move it (a line shows the place and level).

use std::collections::BTreeSet;

use egui::{Id, Pos2, Rect, Sense, Ui, pos2, vec2};
use figcraft_doc::{NodeGuid, NodeId, PageRow};

use crate::icons::{self, Icon};
use crate::theme::{Tokens, regular};
use crate::{FigApp, a11y, widgets};

/// How far each level is indented.
const INDENT: f32 = 12.0;
/// Deeper levels than this are drawn at this one, so names keep some room.
const MAX_INDENT_LEVELS: usize = 8;
/// The room the fold arrow takes before a name, in a list with groups.
pub(crate) const ARROW: f32 = 14.0;
/// Folded groups remembered in the preferences; the oldest go first.
const MAX_REMEMBERED: usize = 500;

/// A page as the list draws it.
#[derive(Clone)]
pub(crate) struct Page {
    pub row: PageRow,
    pub name: String,
    pub divider: bool,
    /// The pages under it are hidden.
    pub folded: bool,
    /// What the preferences remember its fold by.
    key: String,
}

/// The open file's pages in list order.
pub(crate) fn pages(app: &FigApp) -> Vec<Page> {
    let Ok(ds) = app.session.ds() else { return Vec::new() };
    let folded: BTreeSet<&str> = app.session.prefs.folded_pages.iter().map(String::as_str).collect();
    ds.doc
        .page_rows()
        .into_iter()
        .filter_map(|row| {
            let n = ds.doc.node(row.id)?;
            // The page's token follows it between files and sessions; pages saved before tokens
            // existed go by file and id.
            let key = if n.guid == NodeGuid::ZERO {
                format!("{}#{}", ds.path.as_deref().unwrap_or_default(), row.id)
            } else {
                format!("{:032x}", n.guid.0)
            };
            let folded = row.holds > 0 && folded.contains(key.as_str());
            Some(Page { row, name: n.name.clone(), divider: ds.doc.is_divider(row.id), folded, key })
        })
        .collect()
}

/// Fold or unfold the pages under `page`, and remember it.
pub(crate) fn set_folded(app: &mut FigApp, page: &mut Page, folded: bool) {
    if page.folded == folded {
        return;
    }
    page.folded = folded;
    let kept = &mut app.session.prefs.folded_pages;
    kept.retain(|k| *k != page.key);
    if folded {
        kept.push(page.key.clone());
        let extra = kept.len().saturating_sub(MAX_REMEMBERED);
        kept.drain(..extra);
    }
    app.panels_unsaved = true;
}

/// Unfold every group `id` is in, so its row shows.
pub(crate) fn reveal(app: &mut FigApp, pages: &mut [Page], id: NodeId) {
    let mut wanted = pages.iter().find(|p| p.row.id == id).and_then(|p| p.row.parent);
    for k in (0..pages.len()).rev() {
        let Some(page) = pages.get_mut(k) else { continue };
        if Some(page.row.id) == wanted {
            wanted = page.row.parent;
            set_folded(app, page, false);
        }
    }
}

/// The indices of `pages` whose rows show: all but those inside a folded group.
pub(crate) fn shown(pages: &[Page]) -> Vec<usize> {
    let mut hidden_below: Option<usize> = None;
    let mut out = Vec::new();
    for (k, p) in pages.iter().enumerate() {
        if hidden_below.is_some_and(|d| p.row.depth > d) {
            continue;
        }
        hidden_below = p.folded.then_some(p.row.depth);
        out.push(k);
    }
    out
}

/// How far in a row `depth` levels down starts.
pub(crate) fn indent(depth: usize) -> f32 {
    depth.min(MAX_INDENT_LEVELS) as f32 * INDENT
}

/// The fold arrow of a page that holds pages, in the row `r`; `true` when clicked.
pub(crate) fn fold_arrow(ui: &mut Ui, r: Rect, page: &Page, rtl: bool) -> bool {
    let t = Tokens::get(ui.ctx());
    let at = pos2(widgets::flip_x(rtl, r, r.min.x + 4.0 + indent(page.row.depth) + ARROW / 2.0), r.center().y);
    let hit = Rect::from_center_size(at, vec2(ARROW + 4.0, 24.0));
    let resp = ui.interact(hit, Id::unique(("page_fold", page.row.id)), Sense::click());
    a11y::toggle(&resp, &crate::i18n::trf("Show pages under {name}", &[("name", &page.name)]), !page.folded);
    a11y::ring_around(ui, hit, &resp);
    let icon = match (page.folded, rtl) {
        (false, _) => Icon::Chevron,
        (true, false) => Icon::ChevronRight,
        (true, true) => Icon::ChevronLeft,
    };
    let tint = if resp.hovered() { t.icon } else { t.icon_secondary };
    icons::paint(ui.painter(), Rect::from_center_size(at, vec2(10.0, 10.0)), icon, tint);
    resp.clicked()
}

/// Where a dragged page would go: `page.move`'s `parent` and `index`, and how to show it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Drop {
    pub parent: Option<NodeId>,
    /// `None`: after the parent's last page.
    pub index: Option<usize>,
    mark: Mark,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Mark {
    /// A ring around the row the page goes under.
    Into(Rect),
    /// A line between rows, starting at the level the page lands on.
    Line { y: f32, depth: usize },
}

/// Where `dragged` lands when dropped at `p` over `rows` (index into `pages` and the row's area,
/// top to bottom). The middle of a row puts it under that page; its top and bottom edges put it
/// before or after. `None` outside the list, over its own rows, or where it would stay put.
pub(crate) fn drop_at(pages: &[Page], rows: &[(usize, Rect)], dragged: NodeId, p: Pos2) -> Option<Drop> {
    let from = pages.iter().position(|x| x.row.id == dragged)?;
    let moved = pages.get(from)?;
    let block = from..from + moved.row.holds + 1;
    // The list without the dragged pages, which `page.move`'s index counts in.
    let rest: Vec<&PageRow> = pages.iter().enumerate().filter(|(k, _)| !block.contains(k)).map(|(_, x)| &x.row).collect();
    let in_rest = |k: usize| if k < from { k } else { k - block.len() };
    let (first, last) = (rows.first()?.1, rows.last()?.1);
    let slack = first.height() / 2.0;
    if p.x < first.min.x || p.x > first.max.x || p.y < first.min.y - slack || p.y > last.max.y + slack {
        return None;
    }
    let target = if p.y > last.max.y { None } else { rows.iter().position(|(_, r)| p.y <= r.max.y) };
    let (parent, index, mark) = match target {
        // Under the list: the end of the top level.
        None => (None, rest.len(), Mark::Line { y: last.max.y, depth: 0 }),
        Some(at) => {
            let (k, r) = *rows.get(at)?;
            if block.contains(&k) {
                return None;
            }
            let page = pages.get(k)?;
            let part = (p.y - r.min.y) / r.height();
            if !page.divider && (0.3..=0.7).contains(&part) {
                // Already there.
                if moved.row.parent == Some(page.row.id) {
                    return None;
                }
                return Some(Drop { parent: Some(page.row.id), index: None, mark: Mark::Into(r) });
            }
            let row = page.row;
            if part < 0.5 {
                (row.parent, in_rest(k), Mark::Line { y: r.min.y, depth: row.depth })
            } else if row.holds > 0 && !page.folded {
                // Below an open group's own row: its first page.
                (Some(row.id), in_rest(k) + 1, Mark::Line { y: r.max.y, depth: row.depth + 1 })
            } else {
                let after = rest.iter().position(|x| x.id == row.id)? + 1;
                let after = after + rest.iter().skip(after).take_while(|x| x.depth > row.depth).count();
                (row.parent, after, Mark::Line { y: r.max.y, depth: row.depth })
            }
        }
    };
    let stays = parent == moved.row.parent && index == from;
    (!stays).then_some(Drop { parent, index: Some(index), mark })
}

/// The dragged page (temp data).
fn drag_id() -> Id {
    Id::unique("page_drag")
}

/// The page being dragged, noting a drag that starts on `resp`'s row. Escape cancels.
pub(crate) fn dragged(ui: &mut Ui, started_on: Option<NodeId>) -> Option<NodeId> {
    if let Some(id) = started_on {
        ui.data_mut(|d| d.insert_temp(drag_id(), id));
    }
    let dragged: Option<NodeId> = ui.data(|d| d.get_temp(drag_id()));
    if dragged.is_some()
        && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape) || !(i.pointer.primary_down() || i.pointer.any_released()))
    {
        ui.data_mut(|d| d.remove::<NodeId>(drag_id()));
        return None;
    }
    dragged
}

/// After the rows: while dragging, the mark and the page's name at the pointer; on release, the
/// move to make.
pub(crate) fn finish_drag(ui: &mut Ui, pages: &[Page], rows: &[(usize, Rect)], rtl: bool) -> Option<(NodeId, Drop)> {
    let id: NodeId = ui.data(|d| d.get_temp(drag_id()))?;
    let (pointer, released) = ui.input(|i| (i.pointer.latest_pos(), i.pointer.any_released()));
    let drop = pointer.and_then(|p| drop_at(pages, rows, id, p));
    let t = Tokens::get(ui.ctx());
    match drop.map(|d| d.mark) {
        Some(Mark::Into(r)) => {
            let ring = egui::Stroke::new(2.0, crate::theme::accent_over(&t, t.panel));
            ui.painter().rect_stroke(r.shrink2(vec2(8.0, 0.0)), egui::CornerRadius::same(5), ring, egui::StrokeKind::Inside);
        }
        Some(Mark::Line { y, depth }) => {
            if let Some((_, r)) = rows.first() {
                let (a, b) = (r.min.x + widgets::PAD + indent(depth), r.max.x - widgets::PAD);
                let (a, b) = if rtl { (r.min.x + widgets::PAD, r.max.x - widgets::PAD - indent(depth)) } else { (a, b) };
                widgets::insertion_line(ui.painter(), a, b, y);
            }
        }
        None => {}
    }
    if let (Some(p), Some(page)) = (pointer, pages.iter().find(|x| x.row.id == id)) {
        let name = if page.divider { crate::i18n::tr("Divider").to_string() } else { page.name.clone() };
        let galley = ui.painter().layout_no_wrap(name, regular(11.0), t.text);
        widgets::drag_ghost(ui.ctx(), p, galley);
    }
    if !released {
        return None;
    }
    ui.data_mut(|d| d.remove::<NodeId>(drag_id()));
    drop.map(|d| (id, d))
}
