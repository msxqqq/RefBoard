use super::{HashMap, HashSet, Item, Value};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy)]
struct Rect {
    index: usize,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

// Use the same visible rectangle as the canvas, including asymmetric crops and flips.
fn visible(item: &Item, index: usize) -> Rect {
    let (s, c) = item.angle.sin_cos();
    let (mut x, mut y, mut w, mut h) = (item.x, item.y, item.w, item.h);
    if let Some(crop) = item.props.get("crop").and_then(Value::as_array)
        && let [t, r, b, l] = crop.as_slice()
    {
        let [t, r, b, l] = [t, r, b, l].map(|v| v.as_f64().unwrap_or_default());
        let sign = |key: &str| {
            if item.props.get(key) == Some(&Value::Bool(true)) {
                -1.
            } else {
                1.
            }
        };
        let dx = (l - r) * w * sign("flipX") / 2.;
        let dy = (t - b) * h * sign("flipY") / 2.;
        x += c * dx - s * dy;
        y += s * dx + c * dy;
        w *= 1. - l - r;
        h *= 1. - t - b;
    }
    Rect {
        index,
        x,
        y,
        w: w * c.abs() + h * s.abs(),
        h: h * c.abs() + w * s.abs(),
    }
}

fn group_ids(item: &Item) -> impl Iterator<Item = u64> + '_ {
    item.props
        .get("group")
        .and_then(Value::as_u64)
        .into_iter()
        .chain(
            item.props
                .get("innerGroups")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_u64),
        )
        .filter(|&group| group != 0)
}

// Connected components determine selection and locking, not layout order.
fn groups(items: &[Item]) -> Vec<Vec<usize>> {
    let by_id: HashMap<_, _> = items
        .iter()
        .enumerate()
        .map(|(i, item)| (item.id, i))
        .collect();
    let mut links = vec![vec![]; items.len()];
    let mut first = HashMap::new();
    for (i, item) in items.iter().enumerate() {
        let mut connect = |j: usize| {
            links[i].push(j);
            links[j].push(i);
        };
        for id in group_ids(item) {
            let j = *first.entry(id).or_insert(i);
            if i != j {
                connect(j);
            }
        }
        if item.is_frame()
            && let Some(ids) = item.props.get("memberIds").and_then(Value::as_array)
        {
            for id in ids.iter().filter_map(Value::as_u64) {
                if let Some(&j) = by_id.get(&id)
                    && !items[j].is_frame()
                {
                    connect(j);
                }
            }
        }
    }
    let mut seen = vec![false; items.len()];
    let mut groups = vec![];
    // Start with media in board order, not the bottom layer of frames.
    for (i, item) in items.iter().enumerate() {
        if item.is_frame() || seen[i] {
            continue;
        }
        let mut group = vec![i];
        seen[i] = true;
        let mut cursor = 0;
        while cursor < group.len() {
            for &j in &links[group[cursor]] {
                if !seen[j] {
                    seen[j] = true;
                    group.push(j);
                }
            }
            cursor += 1;
        }
        group.sort_unstable();
        groups.push(group);
    }
    groups
}

// Frames store their media IDs so older boards already describe nesting by
// containment. An explicit group can itself contain frames or other groups.
fn subgroups(items: &[Item], indices: &[usize]) -> Vec<Vec<usize>> {
    let media: HashMap<_, _> = indices
        .iter()
        .copied()
        .filter(|&i| !items[i].is_frame())
        .map(|i| (items[i].id, i))
        .collect();
    let mut layers = vec![];
    let mut manual: HashMap<u64, Vec<usize>> = HashMap::new();
    for &i in indices {
        let item = &items[i];
        if item.is_frame() {
            let members: Vec<_> = item
                .props
                .get("memberIds")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_u64)
                .filter_map(|id| media.get(&id).copied())
                .collect();
            for id in group_ids(item) {
                manual.entry(id).or_default().extend_from_slice(&members);
            }
            layers.push(members);
        } else {
            for id in group_ids(item) {
                manual.entry(id).or_default().push(i);
            }
        }
    }
    layers.extend(manual.into_values());
    for layer in &mut layers {
        layer.sort_unstable();
        layer.dedup();
    }
    layers.retain(|ids| ids.len() > 1 && ids.len() < media.len());
    layers.sort_unstable_by(|a, b| a.len().cmp(&b.len()).then(a.cmp(b)));
    layers.dedup();
    layers
}

// A single gap for the whole board, independent of the number of items in each group.
fn spacing(items: &[Item]) -> f64 {
    let mut sides: Vec<_> = items
        .iter()
        .enumerate()
        .filter(|(_, item)| !item.is_frame())
        .map(|(i, item)| {
            let r = visible(item, i);
            r.w.min(r.h)
        })
        .collect();
    if sides.is_empty() {
        return 0.;
    }
    let mid = sides.len() / 2;
    let (_, median, _) = sides.select_nth_unstable_by(mid, f64::total_cmp);
    *median * 0.005
}

// Each span records the occupied height over one horizontal interval. Start
// the next rectangle at the lowest available position, breaking ties on the left.
fn compact(rects: &mut [Rect], limit: f64, gap: f64) -> (f64, f64) {
    let mut spans = vec![(0., limit + gap, 0_f64)];
    let (mut width, mut height) = (0_f64, 0_f64);
    for r in rects {
        let (mut first, mut last, mut y) = (0, 0, f64::INFINITY);
        for (start, &(x, _, floor)) in spans.iter().enumerate() {
            if x + r.w > limit {
                break;
            }
            if floor >= y {
                continue;
            }
            let mut level = floor;
            for (end, &(_, right, bottom)) in spans.iter().enumerate().skip(start) {
                level = level.max(bottom);
                if level >= y {
                    break;
                }
                if right >= x + r.w + gap {
                    (first, last, y) = (start, end, level);
                    break;
                }
            }
        }
        let x = spans[first].0;
        let right = x + r.w + gap;
        let (_, end, old_height) = spans[last];
        spans.splice(first..=last, [(x, right, y + r.h + gap)]);
        if right < end {
            spans.insert(first + 1, (right, end, old_height));
        }
        r.x += x;
        r.y += y;
        width = width.max(x + r.w);
        height = height.max(y + r.h);
    }
    (width, height)
}

fn pack(rects: &mut [Rect], gap: f64, action: &str, name: impl Fn(usize) -> String) -> (f64, f64) {
    if let [only] = rects {
        return (only.w, only.h);
    }
    let area: f64 = rects.iter().map(|r| r.w * r.h).sum();
    let limit = (area * 1.5).sqrt();
    if action == "pack" {
        rects.sort_by(|a, b| b.h.total_cmp(&a.h));
        let widest = rects.iter().map(|r| r.w).fold(0., f64::max);
        // Try nearby widths to avoid a mostly empty final row. Prefer a compact
        // footprint over long, thin strips when the occupied areas are similar.
        let original = rects.to_vec();
        let mut trial = original.clone();
        let mut best = (f64::INFINITY, 0., 0.);
        for factor in [1., 0.8, 1.25, 1.5] {
            trial.copy_from_slice(&original);
            let (w, h) = compact(&mut trial, (limit * factor).max(widest), gap);
            let score = w * h + 0.065 * (w * w + h * h);
            if score < best.0 {
                best = (score, w, h);
                rects.copy_from_slice(&trial);
            }
        }
        return (best.1, best.2);
    } else if action == "byName" {
        rects.sort_by_cached_key(|r| name(r.index));
    }
    // Explicit name and board order must remain readable from left to right.
    let (mut x, mut y, mut row, mut width) = (0., 0., 0_f64, 0_f64);
    for r in rects {
        if x > 0. && x + r.w > limit {
            y += row + gap;
            x = 0.;
            row = 0.;
        }
        r.x += x;
        r.y += y;
        width = width.max(x + r.w);
        x += r.w + gap;
        row = row.max(r.h);
    }
    (width, y + row)
}

struct Block {
    w: f64,
    h: f64,
    members: Vec<Rect>,
}

// Pack only siblings. Once packed, all descendants receive the same translation.
fn pack_blocks(
    mut blocks: Vec<Block>,
    gap: f64,
    action: &str,
    name: impl Fn(usize) -> String,
) -> Block {
    if blocks.len() == 1 {
        return blocks.pop().unwrap();
    }
    let mut rects: Vec<_> = blocks
        .iter()
        .enumerate()
        .map(|(index, b)| Rect {
            index,
            x: 0.,
            y: 0.,
            w: b.w,
            h: b.h,
        })
        .collect();
    let (w, h) = pack(&mut rects, gap, action, |i| {
        name(blocks[i].members[0].index)
    });
    let mut members = vec![];
    for rect in rects {
        for mut member in blocks[rect.index].members.drain(..) {
            member.x += rect.x;
            member.y += rect.y;
            members.push(member);
        }
    }
    Block { w, h, members }
}

fn pack_group(
    items: &[Item],
    indices: &[usize],
    mut members: Vec<Rect>,
    gap: f64,
    action: &str,
    name: impl Fn(usize) -> String + Copy,
) -> Block {
    let layers = if members.len() > 2 {
        subgroups(items, indices)
    } else {
        vec![]
    };
    if layers.is_empty() {
        let (w, h) = pack(&mut members, gap, action, name);
        return Block { w, h, members };
    }
    // The lowest original index keeps byOrder stable. For overlapping sets,
    // consume the existing block once instead of duplicating shared media.
    let mut owner = HashMap::new();
    let mut roots = BTreeMap::new();
    for r in members {
        owner.insert(r.index, r.index);
        roots.insert(
            r.index,
            Block {
                w: r.w,
                h: r.h,
                members: vec![r],
            },
        );
    }
    for layer in layers {
        let keys: BTreeSet<_> = layer.iter().map(|i| owner[i]).collect();
        if keys.len() < 2 {
            continue;
        }
        let key = *keys.first().unwrap();
        let children = keys
            .into_iter()
            .map(|k| roots.remove(&k).unwrap())
            .collect();
        let block = pack_blocks(children, gap, action, name);
        for r in &block.members {
            owner.insert(r.index, key);
        }
        roots.insert(key, block);
    }
    pack_blocks(roots.into_values().collect(), gap, action, name)
}

pub(super) fn arrange(items: &mut [Item], selected: &HashSet<u64>, action: &str) -> Vec<u64> {
    let gap = spacing(items);
    let name = |i: usize| {
        items[i]
            .props
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let mut arranged = vec![];
    let mut blocks = vec![];
    let mut fixed = vec![];
    let (mut left, mut top) = (f64::INFINITY, f64::INFINITY);
    for indices in groups(items) {
        let active =
            selected.is_empty() || indices.iter().any(|&i| selected.contains(&items[i].id));
        // A locked member anchors the whole group during automatic arrangement.
        if !active || indices.iter().any(|&i| items[i].locked()) {
            for i in indices {
                // The frame body already matches its contents. Labels occupy no layout space.
                fixed.push(visible(&items[i], i));
            }
            continue;
        }
        let mut members = vec![];
        for &i in &indices {
            let item = &items[i];
            arranged.push(item.id);
            if !item.is_frame() {
                members.push(visible(item, i));
            }
        }
        let mut group_left = f64::INFINITY;
        let mut group_top = f64::INFINITY;
        for r in &mut members {
            group_left = group_left.min(r.x - r.w / 2.);
            group_top = group_top.min(r.y - r.h / 2.);
            // The packed top-left corner must be converted back to the uncropped center.
            r.x = r.w / 2. + (items[r.index].x - r.x);
            r.y = r.h / 2. + (items[r.index].y - r.y);
        }
        left = left.min(group_left);
        top = top.min(group_top);
        blocks.push(pack_group(items, &indices, members, gap, action, name));
    }
    if blocks.is_empty() {
        return arranged;
    }
    let Block {
        w: width,
        h: height,
        members,
    } = pack_blocks(blocks, gap, action, name);
    // Keep new group boundaries clear of untouched items and locked groups.
    fixed.sort_by(|a, b| (a.y - a.h / 2.).total_cmp(&(b.y - b.h / 2.)));
    for r in fixed {
        if r.x - r.w / 2. < left + width
            && r.x + r.w / 2. > left
            && r.y - r.h / 2. < top + height
            && r.y + r.h / 2. > top
        {
            top = r.y + r.h / 2. + gap;
        }
    }
    for r in members {
        let item = &mut items[r.index];
        item.x = left + r.x;
        item.y = top + r.y;
    }
    arranged
}
