//! Page groups: a page may sit under another page in the pages list. It is list organisation only
//! (`page_parent` on the page node): every page keeps its own canvas, and `pages` stays one flat
//! list, which the page commands keep in tree order (each page before the pages under it), so a
//! reader that ignores the field shows the same order.

use std::collections::BTreeMap;

use crate::{DocError, DocResult, Document, Node, NodeId, NodeKind};

/// One page of the pages list, in the order the list shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageRow {
    pub id: NodeId,
    /// The page it sits under; `None` at the top level.
    pub parent: Option<NodeId>,
    /// How many pages it sits under.
    pub depth: usize,
    /// How many pages sit under it, at every depth.
    pub holds: usize,
}

/// Whether `before` and `after` are the same page but for where it sits in the pages list.
pub fn only_regrouped(before: &Node, after: &Node) -> bool {
    let mut moved = before.clone();
    match (&mut moved.kind, &after.kind) {
        (NodeKind::Page { page_parent, .. }, NodeKind::Page { page_parent: now, .. }) => *page_parent = *now,
        _ => return false,
    }
    before != after && moved == *after
}

impl Document {
    /// The `page_parent` written on page `id`, valid or not.
    fn stored_page_parent(&self, id: NodeId) -> Option<NodeId> {
        match self.node(id).map(|n| &n.kind) {
            Some(NodeKind::Page { page_parent, .. }) => *page_parent,
            _ => None,
        }
    }

    /// The parent each listed page really has: links to a page that isn't listed or to itself are
    /// ignored, and a loop (two people each grouping the other's page at once) is cut at one link.
    fn page_parents(&self) -> BTreeMap<NodeId, Option<NodeId>> {
        let listed: std::collections::BTreeSet<NodeId> = self.pages.iter().copied().collect();
        let mut parents: BTreeMap<NodeId, Option<NodeId>> =
            self.pages.iter().map(|id| (*id, self.stored_page_parent(*id).filter(|p| p != id && listed.contains(p)))).collect();
        // Each page is walked up once: a walk stops at a page an earlier walk settled.
        let mut settled = std::collections::BTreeSet::new();
        for start in &self.pages {
            let mut path = std::collections::BTreeSet::new();
            let mut cur = *start;
            while !settled.contains(&cur) {
                path.insert(cur);
                let Some(parent) = parents.get(&cur).copied().flatten() else { break };
                if path.contains(&parent) {
                    parents.insert(cur, None);
                    break;
                }
                cur = parent;
            }
            settled.append(&mut path);
        }
        parents
    }

    /// The pages list as a tree: each page followed by the pages under it, siblings in `pages`
    /// order.
    pub fn page_rows(&self) -> Vec<PageRow> {
        let parents = self.page_parents();
        let mut under: BTreeMap<Option<NodeId>, Vec<NodeId>> = BTreeMap::new();
        for id in &self.pages {
            under.entry(parents.get(id).copied().flatten()).or_default().push(*id);
        }
        let mut rows: Vec<PageRow> = Vec::with_capacity(self.pages.len());
        // A stack instead of recursion: a hostile file can nest every page under the one before.
        let mut stack: Vec<(NodeId, usize)> = under.get(&None).into_iter().flatten().rev().map(|id| (*id, 0)).collect();
        while let Some((id, depth)) = stack.pop() {
            rows.push(PageRow { id, parent: parents.get(&id).copied().flatten(), depth, holds: 0 });
            stack.extend(under.get(&Some(id)).into_iter().flatten().rev().map(|c| (*c, depth + 1)));
        }
        // Children come after their parent, so counting from the end adds each subtree once.
        let mut holds: BTreeMap<NodeId, usize> = BTreeMap::new();
        for row in rows.iter_mut().rev() {
            row.holds = holds.get(&row.id).copied().unwrap_or(0);
            if let Some(p) = row.parent {
                *holds.entry(p).or_default() += row.holds + 1;
            }
        }
        rows
    }

    /// The page `id` sits under in the pages list.
    pub fn page_parent(&self, id: NodeId) -> Option<NodeId> {
        self.page_parents().get(&id).copied().flatten()
    }

    /// Drop `page_parent` links that lead nowhere (see [`Self::page_parents`]).
    pub(crate) fn repair_page_parents(&mut self) {
        let parents = self.page_parents();
        for (id, parent) in parents {
            if self.stored_page_parent(id) != parent {
                self.set_page_parent(id, parent);
            }
        }
    }

    /// Whether some listed page's `page_parent` link leads nowhere.
    pub(crate) fn has_stray_page_parent(&self) -> bool {
        self.page_parents().into_iter().any(|(id, parent)| self.stored_page_parent(id) != parent)
    }

    fn set_page_parent(&mut self, id: NodeId, parent: Option<NodeId>) {
        if let Some(n) = self.node_mut(id)
            && let NodeKind::Page { page_parent, .. } = &mut n.kind
        {
            *page_parent = parent;
        }
    }

    /// The pages directly under `removed` move up to where it was.
    pub(crate) fn lift_pages_under(&mut self, removed: NodeId) {
        let up = self.page_parent(removed);
        let children: Vec<NodeId> = self.pages.iter().copied().filter(|p| self.stored_page_parent(*p) == Some(removed)).collect();
        for c in children {
            self.set_page_parent(c, up.filter(|p| *p != c));
        }
    }

    /// Move page `id`, with the pages under it, to sit under `parent` (`None`: the top level).
    /// `index` is the place it takes in the pages list counted without the moved pages; it snaps to
    /// the nearest place a page under `parent` can start. `None` puts it after `parent`'s last page.
    /// Returns the index it took.
    pub fn move_page(&mut self, id: NodeId, parent: Option<NodeId>, index: Option<usize>) -> DocResult<usize> {
        let invalid = |msg: &str| Err(DocError::Invalid(msg.into()));
        let rows = self.page_rows();
        let Some(at) = rows.iter().position(|r| r.id == id) else { return invalid("not a page") };
        let len = rows.get(at).map_or(0, |r| r.holds) + 1;
        let block: Vec<NodeId> = rows.iter().skip(at).take(len).map(|r| r.id).collect();
        if let Some(p) = parent {
            if block.contains(&p) {
                return invalid("a page can't go under itself or a page it holds");
            }
            if !rows.iter().any(|r| r.id == p) {
                return invalid("the parent isn't a page");
            }
            if self.is_divider(p) {
                return invalid("a divider can't hold pages");
            }
        }
        let rest: Vec<PageRow> = rows.iter().filter(|r| !block.contains(&r.id)).copied().collect();
        // Where a page under `parent` can start: before each sibling and after the last one's pages.
        let end = match parent {
            None => rest.len(),
            Some(p) => {
                let pi = rest.iter().position(|r| r.id == p).unwrap_or(0);
                // Counted by depth: `holds` may still include the moved pages.
                let depth = rest.get(pi).map_or(0, |r| r.depth);
                pi + 1 + rest.iter().skip(pi + 1).take_while(|r| r.depth > depth).count()
            }
        };
        let to = match index {
            None => end,
            Some(k) => rest
                .iter()
                .enumerate()
                .filter(|(_, r)| r.parent == parent)
                .map(|(i, _)| i)
                .chain(std::iter::once(end))
                // Nearest; of two as near, the later.
                .min_by_key(|i| (i.abs_diff(k), usize::MAX - i))
                .unwrap_or(end),
        };
        let mut pages: Vec<NodeId> = rest.iter().map(|r| r.id).collect();
        pages.splice(to.min(pages.len())..to.min(pages.len()), block);
        self.pages = pages;
        if self.stored_page_parent(id) != parent {
            self.set_page_parent(id, parent);
        }
        Ok(to)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pages `A`, `B`, `C`, `D`; returns them in order.
    fn four() -> (Document, [NodeId; 4]) {
        let mut d = Document::new("t");
        let a = d.pages[0];
        let [b, c, e] = ["B", "C", "D"].map(|n| d.add_page(n));
        (d, [a, b, c, e])
    }

    fn shape(d: &Document) -> Vec<(NodeId, usize)> {
        d.page_rows().iter().map(|r| (r.id, r.depth)).collect()
    }

    /// A moved page takes its pages along, lands between the parent's children and never inside
    /// one of their groups.
    #[test]
    fn a_page_moves_with_the_pages_under_it() {
        let (mut d, [a, b, c, e]) = four();
        d.move_page(c, Some(b), None).unwrap();
        d.move_page(b, Some(a), None).unwrap();
        assert_eq!(shape(&d), [(a, 0), (b, 1), (c, 2), (e, 0)]);
        assert_eq!(d.page_rows()[0].holds, 2);
        // Index 1 counted without `e` is between `a` and `b`; 2 is inside `b`'s group and snaps out.
        d.move_page(e, Some(a), Some(1)).unwrap();
        assert_eq!(shape(&d), [(a, 0), (e, 1), (b, 1), (c, 2)]);
        d.move_page(e, Some(a), Some(2)).unwrap();
        assert_eq!(shape(&d), [(a, 0), (b, 1), (c, 2), (e, 1)]);
        d.move_page(b, None, Some(0)).unwrap();
        assert_eq!(shape(&d), [(b, 0), (c, 1), (a, 0), (e, 1)]);
        assert_eq!(d.pages, [b, c, a, e], "the flat list follows the tree");
    }

    #[test]
    fn a_page_cannot_go_under_itself_its_own_pages_or_a_divider() {
        let (mut d, [a, b, c, _]) = four();
        d.move_page(b, Some(a), None).unwrap();
        let divider = d.add_page("-");
        let before = shape(&d);
        for (page, parent) in [(a, a), (a, b), (c, divider)] {
            assert!(d.move_page(page, Some(parent), None).is_err());
        }
        assert_eq!(shape(&d), before);
    }

    #[test]
    fn removing_a_parent_lifts_its_pages_a_level() {
        let (mut d, [a, b, c, e]) = four();
        d.move_page(b, Some(a), None).unwrap();
        d.move_page(c, Some(b), None).unwrap();
        d.remove(b).unwrap();
        assert_eq!(shape(&d), [(a, 0), (c, 1), (e, 0)]);
        d.remove(a).unwrap();
        assert_eq!(shape(&d), [(c, 0), (e, 0)]);
    }

    /// Loops and dangling links (merged edits, hostile files) still list every page once, and
    /// repair removes them.
    #[test]
    fn broken_links_list_every_page_and_are_repaired() {
        let (mut d, [a, b, c, e]) = four();
        d.set_page_parent(a, Some(b));
        d.set_page_parent(b, Some(a));
        d.set_page_parent(c, Some(c));
        d.set_page_parent(e, Some(NodeId(9999)));
        let mut listed: Vec<NodeId> = d.page_rows().iter().map(|r| r.id).collect();
        listed.sort();
        assert_eq!(listed, [a, b, c, e]);
        assert!(!d.validate().is_empty());
        d.repair();
        assert!(d.validate().is_empty(), "{:?}", d.validate());
    }
}
