"use strict";

// Annotation membership, title layout, editing and PureRef text import.
const isFrame = (i) => i.type === "note" && i.frame === true;
const hasMembers = (i) => isFrame(i) && i.memberIds.length > 0;
// The item order also determines the layer list, saved scene and exported image.
function framesFirst(list) {
  return [...list.filter(isFrame), ...list.filter((i) => !isFrame(i))];
}

const frameLines = (i) => (i.text ?? "").split(/\r\n?|\n/);
// Use the same breaks for display, hit testing, stacked titles and PNG export.
// Only the title grows. Frames keep the exact bounds of their contents.
const labelCache = new WeakMap();
const labelMeasure = document.createElement("canvas").getContext("2d");
labelMeasure.font = '600 64px "Microsoft YaHei UI", sans-serif';
const graphemes = new Intl.Segmenter(undefined, { granularity: "grapheme" });
const words = new Intl.Segmenter(undefined, { granularity: "word" });
function frameLabel(i) {
  const fitted = hasMembers(i);
  const font = Math.min(
    i.w / 8,
    fitted ? Math.min(i.titleH / 2, i.h / 6) : (i.titleH * i.w) / i.baseW / 2,
  );
  const cached = labelCache.get(i);
  if (
    cached &&
    cached.text === i.text &&
    cached.font === font &&
    cached.w === i.w &&
    cached.fitted === fitted
  )
    return cached;
  const measure = (s) => (labelMeasure.measureText(s).width * font) / 64;
  const lines = [];
  const max = i.w - 1.7 * font;
  for (const row of frameLines(i)) {
    const text = row.replaceAll("\t", "    ");
    if (measure(text) <= max) {
      lines.push(text);
      continue;
    }
    let line = "",
      width = 0;
    function append(segment, advance) {
      if (line && width + advance > max) {
        lines.push(line);
        line = "";
        width = 0;
      }
      line += segment;
      width += advance;
    }
    for (const { segment } of words.segment(text)) {
      const advance = measure(segment);
      if (advance <= max) append(segment, advance);
      else
        for (const part of graphemes.segment(segment)) append(part.segment, measure(part.segment));
    }
    lines.push(line);
  }
  const width = fitted
    ? Math.min(i.w, lines.reduce((w, s) => Math.max(w, measure(s)), 0) + 1.7 * font)
    : i.w;
  const layout = {
    text: i.text,
    w: i.w,
    fitted,
    lines,
    width,
    font,
    height: font * (2 + 1.4 * (lines.length - 1)),
  };
  labelCache.set(i, layout);
  return layout;
}
const frameTitleHeight = (i) => frameLabel(i).height;
function frameTitleOffset(i) {
  return nodes.get(i.id)?.titleOffset || 0;
}
function positionFrameTitles() {
  // Nested frames can share a corner. Stack only their labels, outside the packed bounds.
  const heights = new Map();
  const frames = items.filter(hasMembers).sort((a, b) => a.memberIds.length - b.memberIds.length);
  for (const f of frames) {
    const key = Math.round((f.x - f.w / 2) * 1e5) + "," + Math.round((f.y - f.h / 2) * 1e5);
    const node = nodes.get(f.id);
    node.titleOffset = heights.get(key) || 0;
    node.frameTitle.style.bottom = "calc(100% + " + node.titleOffset + "px)";
    heights.set(key, node.titleOffset + frameTitleHeight(f));
  }
}
function fitFrame(frame, members) {
  const b = bounds(members.map(visibleRect));
  // Frame geometry is exactly the union of the visible member rectangles.
  frame.x = b.x;
  frame.y = b.y;
  frame.baseW = frame.w = b.w;
  frame.baseH = frame.h = b.h;
  frame.angle = 0;
  delete frame.flipX;
  delete frame.flipY;
}
// Freeze the original frame boundaries until release. A frame following its
// dragged member would always remain a drop target, even far outside it.
function frameDropZones() {
  return items
    .filter((i) => isFrame(i) && !i.locked)
    .reverse()
    .map((frame) => {
      const node = nodes.get(frame.id);
      return {
        frame,
        node,
        title: node.frameTitle.getBoundingClientRect(),
        ids: new Set(frame.memberIds),
      };
    });
}
function frameAtPointer(zones, pos) {
  const [sx, sy] = pos;
  const title = zones.find(
    ({ title: r }) => sx >= r.left && sx <= r.right && sy >= r.top && sy <= r.bottom,
  );
  if (title) return title;
  const [x, y] = toWorld(pos);
  let best;
  for (const zone of zones) {
    const f = zone.frame;
    const c = Math.cos(f.angle),
      s = Math.sin(f.angle);
    const dx = x - f.x,
      dy = y - f.y;
    if (Math.abs(dx * c + dy * s) > f.w / 2 || Math.abs(dy * c - dx * s) > f.h / 2) continue;
    if (
      !best ||
      f.w * f.h < best.frame.w * best.frame.h ||
      (f.w * f.h === best.frame.w * best.frame.h && zone.ids.size < best.ids.size)
    )
      best = zone;
  }
  return best;
}
function dragBetweenFrames(g, pos) {
  const dx = pos[0] - g.start[0],
    dy = pos[1] - g.start[1];
  if (!g.moved && Math.hypot(dx, dy) < 3) return;
  g.moved = true;
  let tx = dx / g.cam[2],
    ty = dy / g.cam[2];
  if (prefs.snap) {
    const anchor = g.base.find((i) => i.id === g.i.id);
    tx = Math.round((anchor.x + tx) / 50) * 50 - anchor.x;
    ty = Math.round((anchor.y + ty) / 50) * 50 - anchor.y;
  }
  for (const old of g.base) {
    const i = byId(old.id);
    i.x = old.x + tx;
    i.y = old.y + ty;
    place(i, nodes.get(i.id));
  }
  const drop = frameAtPointer(g.dropZones, pos);
  if (drop !== g.drop) {
    g.drop?.node.classList.remove("drop-target");
    drop?.node.classList.add("drop-target");
    g.drop = drop;
  }
  positionPlayer();
}
function commitRegroup(g) {
  const moved = new Set(g.base.map((i) => i.id));
  const target = g.drop;
  const original = target ? [...target.ids] : [];
  const targetIndex = g.dropZones.indexOf(target);
  const current = new Map(items.map((i) => [i.id, i]));
  // Nested annotations store the same leaf IDs as their children. Determine
  // ancestors from the original membership, before changing either frame.
  for (const [index, zone] of g.dropZones.entries()) {
    const { frame, ids } = zone;
    // A parent can temporarily have exactly the same leaves as its child.
    // In that case use the same back-to-front order as the stacked titles.
    const surrounds =
      ids.size > original.length || (ids.size === original.length && index > targetIndex);
    const parent = original.length && surrounds && original.every((id) => ids.has(id));
    const join = zone === target || parent;
    if (!join && !frame.memberIds.some((id) => moved.has(id))) continue;
    frame.memberIds = join
      ? [...new Set([...ids, ...moved])]
      : frame.memberIds.filter((id) => !moved.has(id));
    const members = frame.memberIds.map((id) => current.get(id)).filter(Boolean);
    if (members.length) fitFrame(frame, members);
  }
  // Locked frames keep their membership, just as on a normal drag.
  for (const f of items) {
    if (isFrame(f) && f.locked && f.memberIds.some((id) => moved.has(id)))
      fitFrame(f, f.memberIds.map((id) => current.get(id)).filter(Boolean));
  }
}
function linkedFrames(changed, current = new Map(items.map((i) => [i.id, i]))) {
  const result = new Map();
  for (const frame of items) {
    if (!isFrame(frame) || !frame.memberIds.some((id) => changed.has(id))) continue;
    const members = frame.memberIds.map((id) => current.get(id)).filter((i) => i && !isFrame(i));
    if (members.length !== frame.memberIds.length) frame.memberIds = members.map((i) => i.id);
    if (members.length) result.set(frame, members);
  }
  return result;
}
function refitChangedFrames(previous, refitIds = []) {
  if (!items.some(isFrame)) return;
  const current = new Map(items.map((i) => [i.id, i]));
  const changed = new Set(refitIds);
  for (const old of previous) {
    if (isFrame(old)) continue;
    const i = current.get(old.id);
    if (
      !i ||
      i.x !== old.x ||
      i.y !== old.y ||
      i.w !== old.w ||
      i.h !== old.h ||
      i.angle !== old.angle ||
      i.flipX !== old.flipX ||
      i.flipY !== old.flipY ||
      JSON.stringify(i.crop) !== JSON.stringify(old.crop)
    ) {
      changed.add(old.id);
    }
  }
  if (!changed.size) return;
  for (const [frame, members] of linkedFrames(changed, current)) fitFrame(frame, members);
}
function restoreFrameMembers() {
  // Older scenes only stored the rectangle. Infer containment once, before any edits.
  const legacy = items.filter((i) => isFrame(i) && !Array.isArray(i.memberIds));
  if (!legacy.length) return;
  const candidates = items.filter((i) => !isFrame(i)).map((i) => [i.id, bounds([visibleRect(i)])]);
  for (const frame of legacy) {
    const box = bounds([frame]);
    frame.memberIds = candidates
      .filter(([, b]) => b.l >= box.l && b.r <= box.r && b.t >= box.t && b.b <= box.b)
      .map(([id]) => id);
  }
}
// Qt writes a complete rich-text document, including a stylesheet. Parse it
// in an inert template, never attach its nodes or load linked resources.
function purNoteText(raw) {
  if (
    !/^\s*<(?:!doctype\s+html|(?:html|body|p|pre|div|span|ul|ol|table|blockquote|h[1-6])\b)/i.test(
      raw,
    )
  )
    return raw.replace(/\r\n?/g, "\n");
  const template = el("template");
  template.innerHTML = raw;
  const doc = template.content;
  doc.querySelectorAll("style,script,title,noscript").forEach((n) => n.remove());
  doc.querySelectorAll("img").forEach((n) => n.replaceWith(n.getAttribute("alt") || ""));
  for (const br of doc.querySelectorAll("br")) {
    // Qt uses one <br> as the placeholder in an empty paragraph.
    const empty = br.parentElement?.matches("p,pre") && br.parentElement.childNodes.length === 1;
    br.replaceWith(empty ? "" : "\n");
  }
  // Preserve inline text between blocks, ignoring only the source formatting
  // whitespace that Qt inserts between paragraphs.
  const blocks = "p,pre,div,ul,ol,li,table,tbody,tr,td,th,blockquote,h1,h2,h3,h4,h5,h6";
  function readBlock(parent) {
    const parts = [];
    let inline = "";
    for (const node of parent.childNodes) {
      if (node.nodeType === Node.COMMENT_NODE) continue;
      if (node.nodeType === Node.ELEMENT_NODE && node.matches(blocks)) {
        if (inline.trim()) parts.push(inline);
        inline = "";
        parts.push(readBlock(node));
      } else inline += node.textContent;
    }
    if (!parts.length) return inline;
    if (inline.trim()) parts.push(inline);
    return parts.join(parent.nodeName === "TR" ? "\t" : "\n");
  }
  return readBlock(doc);
}
function preparePurNotes(list) {
  let g;
  for (const i of list) {
    if (!isFrame(i)) continue;
    i.text = purNoteText(i.text);
    if (!g) {
      g = el("canvas").getContext("2d");
      g.font = '600 22px "Microsoft YaHei UI", sans-serif';
    }
    const lines = frameLines(i);
    const width = lines.reduce((w, line) => Math.max(w, g.measureText(line).width), 0);
    // Keep the original center and scale. Leave a small empty area below
    // the label for dropping media, even when the source had only text.
    i.baseW = i.w = (Math.max(88, width + 40) * i.titleH) / 44;
    i.baseH = i.h = (lines.length + 0.5) * i.titleH;
  }
}
function addNote(position) {
  const ids = new Set(chosen().flatMap((i) => (isFrame(i) ? i.memberIds : [i.id])));
  const selected = items.filter((i) => !isFrame(i) && ids.has(i.id)),
    z = cam[2];
  const names = new Set(items.filter((i) => i.type === "note").map((i) => i.text));
  let n = 1;
  while (names.has("注释 " + n)) n++;
  const frame = {
    id: ++uid,
    asset: 0,
    type: "note",
    frame: true,
    text: "注释 " + n,
    memberIds: selected.map((i) => i.id),
    titleH: 32 / z,
    angle: 0,
  };
  if (selected.length) {
    fitFrame(frame, selected);
  } else {
    const width = Math.min(320, innerWidth - 32),
      height = Math.min(200, innerHeight - 32);
    frame.baseW = frame.w = width / z;
    frame.baseH = frame.h = height / z;
    [frame.x, frame.y] = toWorld([
      clamp(position[0], width / 2 + 16, innerWidth - width / 2 - 16),
      clamp(position[1], height / 2 + 16, innerHeight - height / 2 - 16),
    ]);
  }
  edit(() => {
    items.unshift(frame);
    selection = new Set([frame.id]);
  });
  // A newly imported image may already fill the viewport, leaving its title offscreen.
  const { x, y, w, h } = displayRect(frame);
  const [sx, sy] = screen([x, y]);
  if (
    Math.min(sx, innerWidth - sx) < (w * z) / 2 + 6 ||
    Math.min(sy, innerHeight - sy) < (h * z) / 2 + 6
  ) {
    focusMode = null;
    fit([frame]);
  }
}
function editNote(item) {
  if (isFrame(item)) {
    const multiline = frameLines(item).length > 1;
    const input = el(multiline ? "textarea" : "input");
    input.value = item.text;
    function rename() {
      const name = input.value;
      if (name.trim() && name !== item.text) edit(() => (item.text = name));
    }
    dialog("注释名称", input, [["取消"], ["确定", rename]]);
    input.select();
    input.onkeydown = (e) => {
      if (e.key === "Enter" && !e.isComposing && (!multiline || e.ctrlKey)) {
        e.preventDefault();
        e.stopPropagation();
        modal.close();
        rename();
      }
    };
    return;
  }
  // Keep existing multiline text notes editable without converting them to frames.
  const area = el("textarea");
  area.value = item.text;
  area.placeholder = "输入注释";
  function apply() {
    if (!area.value.trim()) return;
    edit(() => {
      const text = area.value,
        lines = text.split("\n");
      const baseW = clamp(
        Math.max(
          ...lines.map((s) =>
            Array.from(s).reduce((sum, c) => sum + (c.charCodeAt(0) > 255 ? 22 : 13), 0),
          ),
        ) + 18,
        100,
        780,
      );
      const rows = lines.reduce(
        (n, s) => n + Math.max(1, Math.ceil((s.length * 22) / (baseW - 12))),
        0,
      );
      const scale = item.w / item.baseW;
      Object.assign(item, { text, baseW, w: baseW * scale, h: (rows * 29 + 14) * scale });
      selection = new Set([item.id]);
    });
  }
  dialog("注释", area, [["取消"], ["确定", apply]]);
  area.focus();
  area.onkeydown = (e) => {
    if (e.key === "Enter" && e.ctrlKey) {
      modal.close();
      apply();
    }
  };
}

function drawFrameTitle(g, i, title) {
  const { lines, height: h, font: fs, width } = frameLabel(i);
  g.font = "600 " + fs + 'px "Microsoft YaHei UI", sans-serif';
  if (!hasMembers(i)) g.translate(0, Math.min(0, i.h - h));
  g.fillStyle = title.backgroundColor;
  g.fillRect(0, 0, width, h);
  g.fillStyle = title.color;
  g.textBaseline = "middle";
  lines.forEach((line, n) => g.fillText(line, fs * 0.75, (1.4 * n + 1) * fs, width - fs * 1.5));
}
