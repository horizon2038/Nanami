use super::Rect;

pub(crate) fn intersect_rect(a: Rect, b: Rect) -> Option<Rect> {
    let x0 = a.x.max(b.x);
    let y0 = a.y.max(b.y);
    let x1 = a.x.saturating_add(a.width).min(b.x.saturating_add(b.width));
    let y1 =
        a.y.saturating_add(a.height)
            .min(b.y.saturating_add(b.height));
    let r = Rect::new(x0, y0, x1 - x0, y1 - y0);
    if r.is_empty() {
        None
    } else {
        Some(r)
    }
}

/// Fit one native presentation without collapsing distant damage into a
/// screen-sized box. At most four candidates are considered at each step.
pub(crate) fn compact_present_damage(rects: &mut [Rect], limit: usize) -> usize {
    let area = |rect: Rect| i64::from(rect.width) * i64::from(rect.height);
    for next in limit..rects.len() {
        rects[limit] = rects[next];
        let mut best = (0, 1);
        let mut least_extra = i64::MAX;
        for left in 0..limit {
            for right in left + 1..=limit {
                let a = rects[left];
                let b = rects[right];
                let overlap = intersect_rect(a, b).map_or(0, area);
                let extra = area(union_rect(a, b)) - area(a) - area(b) + overlap;
                if extra < least_extra {
                    best = (left, right);
                    least_extra = extra;
                }
            }
        }
        rects[best.0] = union_rect(rects[best.0], rects[best.1]);
        rects[best.1] = rects[limit];
    }
    rects.len().min(limit)
}

pub(crate) fn union_rect(a: Rect, b: Rect) -> Rect {
    if a.is_empty() {
        return b;
    }
    if b.is_empty() {
        return a;
    }
    let x0 = a.x.min(b.x);
    let y0 = a.y.min(b.y);
    let x1 = a.x.saturating_add(a.width).max(b.x.saturating_add(b.width));
    let y1 =
        a.y.saturating_add(a.height)
            .max(b.y.saturating_add(b.height));
    Rect::new(x0, y0, x1.saturating_sub(x0), y1.saturating_sub(y0))
}
