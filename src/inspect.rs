//! Developer tooling: layout tree dump.

use crate::dom::Dom;
use crate::layout::LayoutBox;

pub fn dump_layout(dom: &Dom, root: &LayoutBox) -> String {
    let mut out = String::new();
    walk(dom, root, 0, &mut out);
    out
}

fn walk(dom: &Dom, b: &LayoutBox, depth: usize, out: &mut String) {
    let label = match b.node.and_then(|n| dom.element(n)) {
        Some(e) => {
            let mut s = e.tag.clone();
            if let Some(id) = e.id() {
                s.push('#');
                s.push_str(id);
            }
            for c in e.classes() {
                s.push('.');
                s.push_str(c);
            }
            s
        }
        None => "#anonymous".to_string(),
    };
    let r = b.border_rect;
    let mut extra = String::new();
    if !b.lines.is_empty() {
        extra.push_str(&format!(" lines={}", b.lines.len()));
    }
    if b.replaced != crate::layout::Replaced::No {
        extra.push_str(&format!(" replaced={:?}", b.replaced));
    }
    out.push_str(&format!("{}{} [{:.1},{:.1} {:.1}x{:.1}] {:?}{}\n", "  ".repeat(depth), label, r.x, r.y, r.w, r.h, b.style.display, extra));
    for c in &b.children {
        walk(dom, c, depth + 1, out);
    }
    for c in &b.abs_children {
        walk(dom, c, depth + 1, out);
    }
}
