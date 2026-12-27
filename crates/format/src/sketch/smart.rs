//! Smart layouts: groups and symbols whose layers keep their distances along one axis when one of
//! them changes its size (Sketch's older layouts; the newer ones are stacks, see `stack`).

use serde_json::{Value, json};

use super::shared::Shared;
use super::symbols::Symbols;
use super::tree::str_field;

/// The axis a layer's smart layout runs along, and where it stays when it grows (0 its start, 1
/// its middle, 2 its end).
fn layout(l: &Value) -> Option<(Axis, i64)> {
    let g = l.get("groupLayout").filter(|g| str_field(g, "_class") == Some("MSImmutableInferredGroupLayout"))?;
    let axis = match g.get("axis").and_then(Value::as_i64)? {
        0 => ("x", "width"),
        1 => ("y", "height"),
        _ => return None,
    };
    Some((axis, g.get("layoutAnchor").and_then(Value::as_i64).unwrap_or(0)))
}

/// The names of an axis's place and length in a frame.
type Axis = (&'static str, &'static str);

fn length(l: &Value, key: &str) -> f64 {
    l.get("frame").and_then(|f| f.get(key)).and_then(Value::as_f64).filter(|v| v.is_finite()).unwrap_or(0.0)
}

/// How much longer along `len` instance `now` becomes by the overrides that made it from `was`: by
/// another symbol's size, or by what changes inside it. One sized by hand or scaled keeps its size.
fn swapped(now: &Value, was: &Value, len: &str, (shared, symbols): (&Shared, &Symbols), budget: &mut u64, depth: usize) -> f64 {
    let master = |l: &Value| str_field(l, "symbolID").and_then(|s| symbols.master(s));
    let (Some(from), Some(to)) = (master(was), master(now)) else { return 0.0 };
    if depth > 8 || super::scale::of(was).is_some() {
        return 0.0;
    }
    if str_field(now, "symbolID") != str_field(was, "symbolID") {
        let had = length(was, len);
        return if (had - length(from, len)).abs() < 1e-6 { length(to, len) - had } else { 0.0 };
    }
    let count = |l: &Value| l.get("overrideValues").and_then(Value::as_array).map_or(0, Vec::len);
    if count(now) == count(was) || layout(to).is_none_or(|((_, l), _)| l != len) {
        return 0.0;
    }
    let mut natural = |l: &Value| {
        let overrides = super::symbols::overrides(l, to);
        let Some(left) = budget.checked_sub(symbols.weight(str_field(l, "symbolID").unwrap_or(""))).filter(|_| !overrides.is_empty()) else {
            return 0.0;
        };
        *budget = left;
        let mut copy = to.clone();
        if let Some(layers) = copy.get_mut("layers").and_then(Value::as_array_mut) {
            super::symbols::apply(layers, &overrides, &super::symbols::nested(&overrides), shared, symbols, 0, budget);
        }
        settle(&mut copy, to, (shared, symbols), Texts::Measured, budget, depth + 1);
        length(&copy, len) - length(to, len)
    };
    natural(now) - natural(was)
}

/// Lay out the layers of `l` again (a symbol master's copy or a group in one) where an override
/// swapped an instance for one of a symbol of another size, `was` being `l` before the overrides:
/// along a smart layout the instance takes the new symbol's size, what comes after it moves by the
/// change and what reaches past it on both sides grows; one an override hides goes with the gap
/// after it. `l` grows with them. `text`: how much longer the texts with another string are.
fn settle(l: &mut Value, was: &Value, file: (&Shared, &Symbols), text: Texts, budget: &mut u64, depth: usize) {
    if depth > 64 {
        return;
    }
    let along = layout(l);
    let old = along.map(|((_, len), _)| length(was, len));
    let Some(kids) = l.get_mut("layers").and_then(Value::as_array_mut) else { return };
    let before = was.get("layers").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    if kids.len() != before.len() {
        return;
    }
    // (start, end, change of its length) of each layer that changes.
    let mut changes: Vec<(f64, f64, f64)> = Vec::new();
    for (k, was) in kids.iter_mut().zip(before) {
        match str_field(k, "_class") {
            Some("symbolInstance") => {
                if let Some(((_, len), _)) = along {
                    let change = swapped(k, was, len, file, budget, depth);
                    if change != 0.0 {
                        k["frame"][len] = json!(length(k, len) + change);
                    }
                }
            }
            Some("group") => settle(k, was, file, text, budget, depth + 1),
            Some("text") => {
                let change = |len: &str| match text {
                    Texts::Kept => None,
                    Texts::Known(id, change) => (str_field(k, "do_objectID") == Some(id)).then_some(change),
                    Texts::Measured if len == "width" && string(k) != string(was) => Some(width(k, file.1)? - length(k, len)),
                    Texts::Measured => None,
                };
                if let Some(((_, len), _)) = along
                    && let Some(change) = change(len)
                {
                    k["frame"][len] = json!((length(k, len) + change).max(0.0));
                }
            }
            _ => {}
        }
        if let Some(((pos, len), _)) = along {
            let (start, had) = (length(was, pos), length(was, len));
            if shown(was) && !shown(k) {
                let end = start + had;
                let next = before.iter().filter(|b| shown(b)).map(|b| length(b, pos)).filter(|s| *s >= end - 1e-6).reduce(f64::min);
                let last =
                    || before.iter().filter(|b| shown(b)).map(|b| length(b, pos) + length(b, len)).filter(|e| *e <= start + 1e-6).reduce(f64::max);
                // The gap after it, or the one before the last one.
                let gap = next.map(|n| n - end).or_else(|| last().map(|e| start - e)).unwrap_or(0.0);
                changes.push((start, end, -(had + gap)));
                continue;
            }
            let change = length(k, len) - had;
            if change.abs() > 1e-6 {
                k["frame"][pos] = json!(start);
                changes.push((start, start + had, change));
            }
        }
    }
    let (Some(((pos, len), anchor)), Some(old)) = (along, old) else { return };
    let total: f64 = changes.iter().map(|c| c.2).sum();
    if changes.is_empty() || old + total <= 0.0 {
        return;
    }
    const HAIR: f64 = 1e-6;
    // A symbol that doesn't adjust its content on resizing keeps what lies behind the rest as long as it is.
    let adjusts = was.get("resizesContent").is_none_or(|v| v.as_i64() != Some(0) && v.as_bool() != Some(false));
    for (k, was) in kids.iter_mut().zip(before) {
        let (start, end) = (length(was, pos), length(was, pos) + length(was, len));
        // After it: past its end, or lapping over it.
        let moved: f64 = changes.iter().filter(|c| c.1 <= start + HAIR || c.0 + HAIR < start && c.1 + HAIR < end).map(|c| c.2).sum();
        let changed = (length(k, len) - (end - start)).abs() > HAIR;
        if !shown(k) {
            continue;
        }
        let stretches = |c: &&(f64, f64, f64)| !changed && adjusts && c.0 >= start - HAIR && c.1 <= end + HAIR;
        let grown: f64 = changes.iter().filter(stretches).map(|c| c.2).sum();
        if moved != 0.0 {
            k["frame"][pos] = json!(start + moved);
        }
        if grown != 0.0 {
            super::symbols::stretch(k, len, end - start + grown);
        }
    }
    let place = length(l, pos);
    let shift = match anchor {
        1 => total / 2.0,
        2 => total,
        _ => 0.0,
    };
    l["frame"][len] = json!(length(l, len) + total);
    if depth > 0 && shift != 0.0 {
        l["frame"][pos] = json!(place - shift);
    }
}

fn shown(l: &Value) -> bool {
    l.get("isVisible").and_then(Value::as_bool) != Some(false)
}

fn string(l: &Value) -> Option<&str> {
    l.get("attributedString").and_then(|a| str_field(a, "string"))
}

/// How long the texts are whose string an override changed.
#[derive(Clone, Copy)]
enum Texts<'a> {
    /// As before.
    Kept,
    /// The one with this id, longer by this much; others as before.
    Known(&'a str, f64),
    /// As measured (see [`super::TextWidth`]), those that are as wide as their letters.
    Measured,
}

/// The width of text layer `l` in one style, measured, when it is as wide as its letters.
fn width(l: &Value, symbols: &Symbols) -> Option<f64> {
    let int = |k: &str| l.get(k).and_then(Value::as_i64);
    let fits = match (int("textBehaviour"), int("horizontalSizing")) {
        (Some(b), _) => b == 0,
        (None, sizing) => sizing.is_none_or(|s| s == 1),
    };
    let [run] = l.get("attributedString")?.get("attributes")?.as_array()?.as_slice() else { return None };
    let a = run.get("attributes")?;
    if !fits || a.get("MSAttributedStringTextTransformAttribute").and_then(Value::as_i64).unwrap_or(0) != 0 {
        return None;
    }
    let font = a.get("MSAttributedStringFontAttribute")?.get("attributes")?;
    let kerning = a.get("kerning").and_then(Value::as_f64).unwrap_or(0.0);
    let w = symbols.widths.as_ref()?(string(l)?, str_field(font, "name")?, font.get("size")?.as_f64()?, kerning)?;
    (w.is_finite() && w >= 0.0).then_some(w)
}

/// The texts of `l` whose string isn't the one they had in `was`, up to two.
fn retyped<'a>(l: &'a Value, was: &Value, out: &mut Vec<&'a str>, depth: usize) {
    let kids = |l: &'a Value| l.get("layers").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    let before = was.get("layers").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    for (k, was) in kids(l).iter().zip(before) {
        if out.len() > 1 || depth > 64 {
            return;
        }
        match str_field(k, "_class") {
            Some("text") if shown(k) && string(k) != string(was) => out.extend(str_field(k, "do_objectID")),
            Some("group") => retyped(k, was, out, depth + 1),
            _ => {}
        }
    }
}

/// [`settle`] the copy `l` of symbol master `was` for an instance `to` long along its smart layout,
/// at the master's scale. Where only one text has a new string, it is as long as the instance's length leaves
/// for it, or longer where it needs more (then the instance grows with it: true); others are measured.
pub(super) fn lay_out(l: &mut Value, was: &Value, to: (f64, f64), file: (&Shared, &Symbols), budget: &mut u64) -> bool {
    let Some(((_, len), _)) = layout(was) else {
        settle(l, was, file, Texts::Measured, budget, 0);
        return false;
    };
    let mut texts = Vec::new();
    retyped(l, was, &mut texts, 0);
    let [text] = texts[..] else {
        settle(l, was, file, Texts::Measured, budget, 0);
        return false;
    };
    let text = text.to_string();
    let mut without = l.clone();
    settle(&mut without, was, file, Texts::Kept, budget, 0);
    let to = if len == "width" { to.0 } else { to.1 };
    let left = to - length(&without, len);
    let mut measured = l.clone();
    settle(&mut measured, was, file, Texts::Measured, budget, 0);
    // An instance saved shorter than its text needs (one swapped or retyped elsewhere) grows with it.
    if length(&measured, len) > (to + 1.5).max(length(&without, len) + 1e-6) {
        *l = measured;
        return true;
    }
    settle(l, was, file, Texts::Known(&text, left), budget, 0);
    false
}
