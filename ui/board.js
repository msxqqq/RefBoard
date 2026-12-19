"use strict";
const $ = (id) => document.getElementById(id),
  el = (tag) => document.createElement(tag);
const send = (kind, data = {}) => window.ipc.postMessage(JSON.stringify({ kind, ...data }));
const clamp = (v, min, max) => Math.max(min, Math.min(max, v));
const media = new Map(),
  nodes = new Map();
const world = $("world"),
  panel = $("player"),
  modal = $("modal");
let items = [],
  selection = new Set(),
  // Persistent bottom -> top order for raised cards. Missing ids append in
  // items order, so newly added cards start on top. Kept separate from the
  // document's items array so selecting a card neither reorders saved items
  // nor creates undo history.
  stackOrder = [],
  uid = 0,
  cam = [0, 0, 1],
  undo = [],
  redo = [],
  saved = "[]",
  dirty = false,
  afterSave = null;
let gesture = null,
  layer = "",
  locked = false,
  windowLock = false,
  maximized = false,
  grid = 0,
  gray = false,
  focusMode = null,
  draw = false,
  player = null,
  visibilityFrame = 0,
  zoomBusyUntil = 0,
  zoomIdleTimer = 0,
  shownGray = null,
  shownGrid = -1;
let mouse = [innerWidth / 2, innerHeight / 2],
  keys = new Set(),
  clipboard = [],
  toastTimer,
  recent = [],
  pending = 0;
let clipboardPending = false,
  clipboardSystem = false,
  clipboardSerial = 0,
  clipboardSeq = 0,
  clipboardJob = false,
  clipboardQueued = false;
function internalClipboardOnly() {
  return clipboard.length > 0 && (clipboardPending || !clipboardSystem);
}
const embedStreams = new Map();
let embedAnchor = null;
const directItems = new Map();
const directRects = new Map();
const directClosed = new Map();
let embedDialogMode = "direct";
let prefs = {
  mute: true,
  loop: true,
  light: false,
  snap: false,
  ...JSON.parse(localStorage.getItem("prefs") || "{}"),
};
function preferences() {
  document.documentElement.classList.toggle("light", prefs.light);
  localStorage.setItem("prefs", JSON.stringify(prefs));
}
preferences();
function symbol() {
  const g = $("prompt").querySelector("canvas").getContext("2d");
  g.scale(2, 2);
  g.lineWidth = 3;
  g.lineJoin = "round";
  g.strokeStyle = g.fillStyle = "#5d5d5d";
  g.setLineDash([14, 10]);
  g.strokeRect(2, 35, 146, 96);
  g.setLineDash([]);
  g.clearRect(18, 0, 103, 40);
  g.beginPath();
  g.roundRect(21, 3, 94, 70, 5);
  g.stroke();
  g.beginPath();
  g.arc(42, 24, 8, 0, Math.PI * 2);
  g.fill();
  g.beginPath();
  g.moveTo(29, 64);
  g.lineTo(49, 42);
  g.lineTo(65, 55);
  g.lineTo(84, 34);
  g.lineTo(107, 64);
  g.closePath();
  g.stroke();
  g.fill();
}
symbol();
function toast(text) {
  clearTimeout(toastTimer);
  $("toast").textContent = text;
  $("toast").hidden = false;
  toastTimer = setTimeout(() => ($("toast").hidden = true), 2600);
}
function button(label, action) {
  const b = el("button");
  b.textContent = label;
  b.onclick = action;
  return b;
}
function dialog(title, body, buttons) {
  closeMenus();
  $("modal").classList.remove("embed-dialog");
  $("modal").querySelector("h3").textContent = title;
  $("content").replaceChildren(body);
  $("modal")
    .querySelector("footer")
    .replaceChildren(
      ...buttons.map(([label, action, validate], index) => {
        const b = button(label, () => {
          if (!validate) modal.close();
          action?.();
        });
        if (index === buttons.length - 1) b.className = "primary";
        return b;
      }),
    );
  modal.showModal();
  syncDirectRects();
}
function convertFormatDialog(msg) {
  const formats = Array.isArray(msg.formats) ? msg.formats : [];
  if (!formats.length) {
    const p = el("p");
    p.textContent = msg.error || "当前没有可用的转换格式。";
    dialog("无法转换", p, [["关闭"]]);
    return;
  }
  let chosen = formats.find((f) => f.recommended) || formats[0];
  const body = el("div");
  const intro = el("p");
  intro.className = "convert-intro";
  intro.textContent = `将「${msg.name}」转换为：`;
  const options = el("div");
  options.className = "format-options";
  const note = el("p");
  note.className = "convert-note";
  note.textContent = "转换会生成新文件并替换画板上的当前素材；原文件不受影响，可撤销。";
  let primary = null;
  const update = () => {
    if (primary) primary.textContent = `转换为 ${chosen.label}`;
  };
  for (const f of formats) {
    const label = el("label");
    label.className = "format-option";
    const radio = el("input");
    radio.type = "radio";
    radio.name = "convert-format";
    radio.value = f.id;
    radio.checked = f.id === chosen.id;
    const text = el("span");
    text.className = "format-text";
    const title = el("b");
    title.textContent = f.label + (f.recommended ? " · 推荐" : "");
    const hint = el("small");
    hint.textContent = f.hint || "";
    text.append(title, hint);
    label.append(radio, text);
    radio.onchange = () => {
      if (radio.checked) {
        chosen = f;
        update();
      }
    };
    options.append(label);
  }
  body.append(intro, options, note);
  body.onkeydown = (e) => {
    if (e.key === "Enter" && !e.isComposing && e.target instanceof HTMLInputElement) {
      e.preventDefault();
      modal.close();
      send("convert", { asset: msg.asset, format: chosen.id });
    }
  };
  dialog(msg.kind === "video" ? "用 FFmpeg 转换视频" : "用 FFmpeg 转换图片", body, [
    ["取消"],
    ["开始转换", () => send("convert", { asset: msg.asset, format: chosen.id })],
  ]);
  primary = $("modal").querySelector("footer .primary");
  update();
  const checked = options.querySelector("input:checked");
  if (checked) checked.focus();
}
function home(list) {
  recent = list;
  $("cards").replaceChildren();
  for (const r of recent) {
    const b = button("", () => send("recent", { index: r.index })),
      img = el("img"),
      name = el("strong"),
      age = el("small");
    b.className = "card";
    name.textContent = r.name;
    b.title = r.name;
    if (r.preview?.startsWith("data:image/jpeg;base64,")) img.src = r.preview;
    age.textContent =
      (r.age < 1
        ? "刚刚"
        : r.age < 60
          ? r.age + " 分钟前"
          : r.age < 1440
            ? Math.floor(r.age / 60) + " 小时前"
            : Math.floor(r.age / 1440) + " 天前") + "编辑";
    b.append(img, name, age);
    $("cards").append(b);
  }
}
$("browse").onclick = () => send("open");
const byId = (id) => items.find((i) => i.id === id);
const chosen = () => items.filter((i) => selection.has(i.id));
const movable = () => chosen().filter((i) => !i.locked);
const single = () => (selection.size === 1 ? byId([...selection][0]) : null);
const itemAt = (target) => byId(Number(target.closest?.(".item, .embed-head")?.dataset.id));
function sourceAspect(i) {
  if (!i) return 0;
  if (i.type === "embed") {
    if (i.embedW > 0 && i.embedH > 0) return i.embedW / i.embedH;
    if (i.baseW > 0 && i.baseH > 0) return i.baseW / i.baseH;
    return 0;
  }
  if (i.type || isAttachment(i)) return 0;
  if (i.baseW > 0 && i.baseH > 0) return i.baseW / i.baseH;
  const node = nodes.get(i.id),
    content = node?.firstElementChild;
  if (content?.tagName === "VIDEO" && node?.videoOriginalAspect > 0)
    return node.videoOriginalAspect;
  if (content?.tagName === "VIDEO" && content.videoWidth > 0 && content.videoHeight > 0)
    return content.videoWidth / content.videoHeight;
  if (content?.tagName === "IMG" && content.naturalWidth > 0 && content.naturalHeight > 0)
    return content.naturalWidth / content.naturalHeight;
  if (node?.playback?.width > 0 && node?.playback?.height > 0)
    return node.playback.width / node.playback.height;
  return 0;
}
const canResetAspect = (i) => !!i && i.w > 0 && i.h > 0 && sourceAspect(i) > 0;
function stackSequence() {
  const known = new Set(items.map((i) => i.id));
  const seen = new Set();
  const raised = [];
  for (const id of stackOrder) {
    if (known.has(id) && !seen.has(id)) {
      seen.add(id);
      raised.push(id);
    }
  }
  // New annotation frames start at the bottom (behind cards), matching the
  // previous frames-first behaviour; other new cards start on top.
  const newFrames = items.filter((i) => !seen.has(i.id) && isFrame(i)).map((i) => i.id);
  const newCards = items.filter((i) => !seen.has(i.id) && !isFrame(i)).map((i) => i.id);
  const sequence = [...newFrames, ...raised, ...newCards];
  // A frame's own background must always stay behind its members. This can be
  // violated after a frame is raised and a lower card is later dropped into it;
  // move such members directly after their frame in the effective order.
  for (const frame of items) {
    if (!isFrame(frame) || !frame.memberIds?.length) continue;
    let frameIndex = sequence.indexOf(frame.id);
    if (frameIndex < 0) continue;
    for (const memberId of frame.memberIds) {
      const memberIndex = sequence.indexOf(memberId);
      if (memberIndex < 0 || memberIndex > frameIndex) continue;
      sequence.splice(memberIndex, 1);
      frameIndex = sequence.indexOf(frame.id);
      sequence.splice(frameIndex + 1, 0, memberId);
    }
  }
  return sequence;
}
function raiseSelection() {
  if (!selection.size) return;
  // Raised items stay above other cards after deselection. A selected frame
  // moves as a block: frame first, then other selected cards in click order,
  // then the frame's members so the frame background never covers them.
  const selectedItems = [...selection].map(byId).filter(Boolean);
  if (!selectedItems.length) return;
  const ordered = [];
  const add = (item) => {
    if (item && !ordered.some((x) => x.id === item.id)) ordered.push(item);
  };
  const frameMembers = new Set(
    selectedItems.filter(isFrame).flatMap((frame) => frame.memberIds || []),
  );
  for (const i of selectedItems) {
    if (isFrame(i)) add(i);
    else if (!frameMembers.has(i.id)) add(i);
  }
  for (const frame of selectedItems.filter(isFrame)) {
    for (const id of frame.memberIds || []) {
      const member = byId(id);
      if (member && !isFrame(member)) add(member);
    }
  }
  const moveIds = new Set(ordered.map((i) => i.id));
  const current = stackSequence();
  const rest = current.filter((id) => !moveIds.has(id));
  const next = [...rest, ...ordered.map((i) => i.id)];
  if (next.length === current.length && next.every((id, index) => id === current[index])) return;
  stackOrder = next;
}
const video = (i) => {
  const a = media.get(i?.asset);
  return !!(a?.movie && !a.still && !isAttachment(i));
};
const gif = (i) => !isAttachment(i) && media.get(i?.asset)?.ext === "gif";
const src = (i) => "/media/" + i.asset;
const toWorld = ([x, y]) => [
  (x - innerWidth / 2) / cam[2] + cam[0],
  (y - innerHeight / 2) / cam[2] + cam[1],
];
const screen = ([x, y]) => [
  (x - cam[0]) * cam[2] + innerWidth / 2,
  (y - cam[1]) * cam[2] + innerHeight / 2,
];
// Cropping happens before flips and rotation. Keep the visible center in world coordinates.
function visibleRect(i) {
  if (!i.crop) return i;
  const [top, right, bottom, left] = i.crop;
  const dx = ((left - right) * i.w * (i.flipX ? -1 : 1)) / 2,
    dy = ((top - bottom) * i.h * (i.flipY ? -1 : 1)) / 2;
  const c = Math.cos(i.angle),
    s = Math.sin(i.angle);
  return {
    x: i.x + c * dx - s * dy,
    y: i.y + s * dx + c * dy,
    w: i.w * (1 - left - right),
    h: i.h * (1 - top - bottom),
    angle: i.angle,
  };
}
function bounds(list) {
  let l = Infinity,
    t = Infinity,
    r = -Infinity,
    b = -Infinity;
  for (const i of list) {
    const sin = Math.abs(Math.sin(i.angle)),
      cos = Math.abs(Math.cos(i.angle));
    const x = (i.w * cos + i.h * sin) / 2,
      y = (i.w * sin + i.h * cos) / 2;
    l = Math.min(l, i.x - x);
    r = Math.max(r, i.x + x);
    t = Math.min(t, i.y - y);
    b = Math.max(b, i.y + y);
  }
  return { l, t, r, b, w: r - l, h: b - t, x: (r + l) / 2, y: (t + b) / 2 };
}
// The title is outside a fitted frame. Include it only for framing the view and export.
function displayRect(i) {
  if (!isFrame(i)) return visibleRect(i);
  const title = hasMembers(i)
    ? frameTitleHeight(i) + frameTitleOffset(i)
    : Math.max(0, frameTitleHeight(i) - i.h);
  return {
    x: i.x + (Math.sin(i.angle) * title) / 2,
    y: i.y - (Math.cos(i.angle) * title) / 2,
    w: i.w,
    h: i.h + title,
    angle: i.angle,
  };
}
function fit(list = items) {
  if (!list.length) return;
  anticipateZoom(null);
  const b = bounds(list.map(displayRect));
  const controls = list.length === 1 && (video(list[0]) || gif(list[0]));
  cam = [
    b.x,
    b.y,
    clamp(
      Math.min((innerWidth - 44) / b.w, (innerHeight - (controls ? 108 : 52)) / b.h),
      0.001,
      500,
    ),
  ];
  view();
}
function focus(list) {
  if (!list.length) return;
  const key = list.map((i) => i.id).join(",");
  if (focusMode?.key === key) {
    cam = focusMode.cam;
    focusMode = null;
    view();
    return;
  }
  focusMode = { key, cam: focusMode?.cam || [...cam] };
  fit(list);
}
function zoom(pos, factor) {
  if (previewNodes.size) anticipateZoom(factor > 1 ? pos : null);
  const [x, y] = toWorld(pos);
  cam[2] = clamp(cam[2] * factor, 0.001, 500);
  const [u, v] = toWorld(pos);
  cam[0] += x - u;
  cam[1] += y - v;
  focusMode = null;
  view();
  if (factor > 1 && previewNodes.size) advanceZoom(pos);
}
function view() {
  const z = cam[2],
    [x, y] = screen([0, 0]);
  world.style.transform = "translate(" + x + "px," + y + "px) scale(" + z + ")";
  world.style.setProperty("--inv", 1 / z);
  if (shownGray !== gray) {
    shownGray = gray;
    world.style.filter = gray ? "grayscale(1)" : "";
  }
  if (shownGrid !== grid) {
    shownGrid = grid;
    document.body.style.backgroundImage = [
      "none",
      "linear-gradient(var(--grid) 1px,transparent 1px),linear-gradient(90deg,var(--grid) 1px,transparent 1px)",
      "radial-gradient(var(--line) 1px,transparent 1px)",
    ][grid];
  }
  let step = 50 * z;
  while (step < 12) step *= 5;
  while (step > 160) step /= 5;
  document.body.style.backgroundSize = step + "px " + step + "px";
  document.body.style.backgroundPosition = x + "px " + y + "px";
  positionPlayer();
  syncDirectRects();
  schedulePreviews();
  schedulePlaybackSettle();
}
// Pause decode work that cannot be seen. Native animated images and video
// elements keep decoding even when they are far outside the viewport, so the
// camera, window visibility and selection decide which clips may stay active.
function itemOnScreen(i, margin = 0) {
  const z = cam[2],
    [x, y] = screen([i.x, i.y]),
    sin = Math.abs(Math.sin(i.angle)),
    cos = Math.abs(Math.cos(i.angle));
  const rx = ((cos * i.w + sin * i.h) * z) / 2 + margin,
    ry = ((cos * i.h + sin * i.w) * z) / 2 + margin;
  return x + rx >= 0 && x - rx <= innerWidth && y + ry >= 0 && y - ry <= innerHeight;
}
function settlePlayback() {
  visibilityFrame = 0;
  if (!nodes.size) return;
  const hidden = document.hidden;
  const focus = single()?.id;
  const details = detailGifIds(focus);
  const zooming = performance.now() < zoomBusyUntil;
  // Hysteresis: clips near the edge stay warm through normal zooming and
  // panning, and only decode work that moves well out of view is released.
  // Reactivation still requires entering the viewport.
  const retention = Math.max(innerWidth, innerHeight) * 0.35;
  for (const [id, node] of nodes) {
    const i = byId(id);
    if (!i) continue;
    // The selected clip remains active so its controls never stop working.
    const active =
      !hidden && (id === focus || itemOnScreen(i, node.mediaActive ? retention : 16));
    node.mediaActive = active;
    const playback = node.playback;
    if (playback instanceof GifPlayer) {
      // All visible GIFs (up to MAX_DETAIL_GIFS; selected/pointer/center first)
      // may switch to the full-resolution original when zoomed in. Hidden and
      // merely retained GIFs stay on the proxy, and source changes are deferred
      // until a wheel-zoom burst settles so the gesture itself stays smooth.
      if (!zooming) playback.retarget?.(i, cam[2], devicePixelRatio, details.has(id));
      playback.setActive?.(active);
    } else if (playback instanceof HTMLVideoElement) {
      if (!active) {
        if (!playback.paused) {
          node.autoPaused = true;
          playback.pause();
        }
      } else if (node.autoPaused) {
        node.autoPaused = false;
        playback.play().catch(() => {});
      }
      if (active) node.videoSeen = true;
      // Small or off-screen videos use a 480-wide H.264 proxy; large visible
      // videos (and the selected video, for exact controls/export) use the
      // original. Source changes wait for a wheel-zoom burst to settle and
      // preserve the current time, play state, rate, loop, mute and volume.
      if (!zooming && !playback.error && node.videoProxy && !media.get(i.asset)?.still) {
        const selected = id === focus;
        const visible = itemOnScreen(i, 0);
        const edge = Math.max(i.w, i.h) * cam[2] * devicePixelRatio;
        const wantProxy = !selected && (!visible || edge <= VIDEO_PROXY_MAX_EDGE);
        if (wantProxy) {
          if (node.videoSeen && !node.videoProxy.failed && node.videoOriginalAspect > 0) {
            if (node.videoProxy.url) switchVideoSource(i, node, playback, true);
            else requestVideoProxy(i, node);
          }
        } else if (node.videoProxyActive) {
          switchVideoSource(i, node, playback, false);
        }
      }
    }
  }
}
const MAX_DETAIL_GIFS = 4;
function detailGifIds(focusId) {
  const visible = items.filter((i) => gif(i) && itemOnScreen(i, 0));
  if (!visible.length) return new Set();
  const el = document.elementFromPoint(mouse[0], mouse[1])?.closest?.(".item");
  const underId = Number(el?.dataset.id);
  const rank = (i) => (i.id === focusId ? 0 : i.id === underId ? 1 : 2);
  const cx = innerWidth / 2,
    cy = innerHeight / 2;
  visible.sort((a, b) => {
    const r = rank(a) - rank(b);
    if (r) return r;
    const [ax, ay] = screen([a.x, a.y]),
      [bx, by] = screen([b.x, b.y]);
    return (
      (ax - cx) ** 2 + (ay - cy) ** 2 - ((bx - cx) ** 2 + (by - cy) ** 2) || a.id - b.id
    );
  });
  return new Set(visible.slice(0, MAX_DETAIL_GIFS).map((i) => i.id));
}
const VIDEO_PROXY_MAX_EDGE = 420;
function disposeVideoProxy(node) {
  const st = node?.videoProxy;
  if (!st) return;
  if (st.controller) {
    try {
      st.controller.abort();
    } catch {}
    st.controller = null;
  }
  if (st.url) {
    try {
      URL.revokeObjectURL(st.url);
    } catch {}
    st.url = null;
  }
  st.status = "disposed";
  if (node) {
    node.videoProxyActive = false;
    node.videoSwitching = false;
    node.videoRestoreTime = null;
  }
}
function requestVideoProxy(i, node) {
  const st = node?.videoProxy;
  if (!st || st.failed || st.url || st.status === "loading" || st.status === "disposed") return;
  if (!node.isConnected || nodes.get(i.id) !== node) return;
  st.status = "loading";
  const controller = new AbortController();
  st.controller = controller;
  fetch(src(i) + "?vproxy=480", { signal: controller.signal })
    .then((response) => {
      if (!response.ok) throw new Error("视频代理不可用");
      return response.blob();
    })
    .then((blob) => {
      if (
        !node.isConnected ||
        nodes.get(i.id) !== node ||
        node.videoProxy !== st ||
        st.status !== "loading"
      )
        return;
      if (!blob || !blob.size) throw new Error("视频代理为空");
      st.url = URL.createObjectURL(blob);
      st.controller = null;
      st.status = "ready";
      schedulePlaybackSettle();
    })
    .catch(() => {
      if (node.videoProxy !== st || st.status === "disposed") return;
      if (st.controller === controller) st.controller = null;
      if (st.status === "loading") {
        st.status = "failed";
        st.failed = true;
      }
    });
}
function switchVideoSource(i, node, content, wantProxy) {
  if (!(content instanceof HTMLVideoElement) || !node?.videoProxy) return false;
  if (!node.isConnected || nodes.get(i.id) !== node || content !== node.playback) return false;
  if (node.videoSwitching || content.error) return false;
  const st = node.videoProxy;
  const target = wantProxy ? st.url : src(i);
  if (!target) return false;
  const kind = wantProxy ? "proxy" : "original";
  if ((node.videoSourceKind || "original") === kind) return false;
  const wasPlaying = !content.paused && !content.ended;
  const time = content.currentTime || 0;
  const rate = content.playbackRate || 1;
  const loop = content.loop,
    muted = content.muted,
    volume = content.volume;
  node.videoSwitching = true;
  node.videoSourceKind = kind;
  node.videoProxyActive = wantProxy;
  node.videoRestoreTime = time;
  const apply = () => {
    content.removeEventListener("loadedmetadata", apply);
    if (!node.isConnected || nodes.get(i.id) !== node || content !== node.playback) {
      node.videoSwitching = false;
      return;
    }
    const duration = Number.isFinite(content.duration) ? content.duration : 0;
    const targetTime = duration > 0 ? Math.max(0, Math.min(time, duration - 0.01)) : time;
    try {
      content.currentTime = targetTime;
    } catch {}
    content.loop = loop;
    content.muted = muted;
    content.volume = volume;
    content.defaultPlaybackRate = content.playbackRate = rate;
    node.videoSwitching = false;
    node.videoRestoreTime = null;
    if (wasPlaying) content.play().catch(() => {});
    schedulePlaybackSettle();
  };
  content.addEventListener("loadedmetadata", apply);
  content.src = target;
  content.load();
  return true;
}
function schedulePlaybackSettle() {
  if (!visibilityFrame) visibilityFrame = requestAnimationFrame(settlePlayback);
}
function updateDirty() {
  const value = JSON.stringify(items) !== saved;
  if (dirty !== value) {
    dirty = value;
    send("dirty", { value });
  }
}
function snapshot() {
  return { items: structuredClone(items), ids: [...selection], stack: [...stackOrder] };
}
function record(before) {
  if (JSON.stringify(before.items) === JSON.stringify(items)) return;
  undo.push(before);
  if (undo.length > 80) undo.shift();
  redo = [];
  updateDirty();
}
function edit(fn, refitIds) {
  const before = snapshot();
  fn();
  refitChangedFrames(before.items, refitIds);
  record(before);
  render();
}
function history(from, to) {
  if (!from.length) return;
  to.push(snapshot());
  const old = from.pop();
  items = old.items;
  selection = new Set(old.ids);
  stackOrder = Array.isArray(old.stack) ? [...old.stack] : [];
  render();
  updateDirty();
}
function setSelection(list, persistRaise = true) {
  const groups = new Set(list.map((i) => i.group).filter(Boolean));
  selection = new Set(list.map((i) => i.id));
  for (const i of items) if (groups.has(i.group)) selection.add(i.id);
  if (persistRaise) raiseSelection();
  render();
}
function drawStroke(canvas, i) {
  canvas.width = Math.ceil(i.baseW);
  canvas.height = Math.ceil(i.baseH);
  const g = canvas.getContext("2d");
  g.strokeStyle = i.color;
  g.lineWidth = i.weight;
  g.lineJoin = g.lineCap = "round";
  g.beginPath();
  for (const [x, y] of i.points) g.lineTo(x, y);
  g.stroke();
}
// ---- Embedded application windows ----
function stopEmbedStream(id) {
  const st = embedStreams.get(id);
  if (!st) return;
  st.stop = true;
  st.controller?.abort();
  if (st.img) st.img.removeAttribute("src");
  embedStreams.delete(id);
  send("embedStop", { id });
}
function stopAllEmbeds() {
  for (const [id, st] of embedStreams) {
    st.stop = true;
    st.controller?.abort();
    if (st.img) st.img.removeAttribute("src");
    send("embedStop", { id });
  }
  embedStreams.clear();
}
function stopAllDirectEmbeds() {
  for (const id of directItems.keys()) send("embedDirectStop", { id });
  directItems.clear();
  directRects.clear();
  directClosed.clear();
}
function embedDialog(windows) {
  if (modal.open) return;
  const list = Array.isArray(windows) ? windows : [];
  const body = el("div");
  body.className = "window-picker";
  const hint = el("p");
  hint.className = "window-hint";
  hint.textContent = `共 ${list.length} 个已打开窗口，可滚轮或拖动滚动条查看更多。选择窗口及嵌入方式（包括浏览器窗口）：直接放入窗口最清晰流畅；不兼容时会自动回退实时画面。`;
  body.append(hint);
  const modes = el("div");
  modes.className = "embed-modes";
  for (const [value, label, note] of [
    ["direct", "直接放入窗口", "原生窗口，文字最清晰、帧率跟随原窗口，可直接操作；个别程序若显示空白请改用实时画面"],
    ["capture", "实时画面", "抓取窗口画面，可旋转/裁剪/导出截图；兼容性更好"],
  ]) {
    const option = el("label");
    option.className = "embed-mode";
    const radio = el("input");
    radio.type = "radio";
    radio.name = "embed-mode";
    radio.value = value;
    radio.checked = embedDialogMode === value;
    radio.onchange = () => {
      embedDialogMode = value;
    };
    const text = el("span");
    text.className = "embed-mode-text";
    const name = el("b");
    name.textContent = label;
    const small = el("small");
    small.textContent = note;
    text.append(name, small);
    option.append(radio, text);
    modes.append(option);
  }
  body.append(modes);
  if (!list.length) {
    const empty = el("p");
    empty.className = "window-empty";
    empty.textContent = "没有找到可嵌入的窗口。请先打开要嵌入的程序，再点「刷新列表」。";
    body.append(empty);
  } else {
    const search = el("input");
    search.type = "search";
    search.className = "window-search";
    search.placeholder = "筛选窗口标题或应用…";
    search.setAttribute("aria-label", "筛选窗口");
    const rows = el("div");
    rows.className = "window-list";
    rows.tabIndex = 0;
    rows.setAttribute("aria-label", "已打开的窗口列表");
    const empty = el("p");
    empty.className = "window-empty";
    empty.hidden = true;
    empty.textContent = "没有匹配的窗口";
    for (const w of list) {
      const b = button("", () => {
        modal.close();
        const at = embedAnchor || mouse;
        embedAnchor = null;
        addEmbedWindow(w, at, embedDialogMode === "direct");
      });
      b.className = "window-option";
      b.title = w.title + (w.minimized ? "（已最小化）" : "");
      b.dataset.search = (w.title + " " + (w.app || "")).toLowerCase();
      const title = el("b");
      title.textContent = w.title;
      const meta = el("small");
      meta.textContent = [w.app || "应用", `${w.width}×${w.height}`, w.minimized ? "已最小化" : ""]
        .filter(Boolean)
        .join(" · ");
      b.append(title, meta);
      rows.append(b);
    }
    search.oninput = () => {
      const q = search.value.trim().toLowerCase();
      let shown = 0;
      for (const b of rows.children) {
        b.hidden = !!q && !b.dataset.search.includes(q);
        if (!b.hidden) shown++;
      }
      empty.hidden = shown > 0;
      rows.scrollTop = 0;
    };
    body.append(search, rows, empty);
  }
  dialog("嵌入应用窗口", body, [["刷新列表", () => send("embedList")], ["关闭"]]);
  $("modal").classList.add("embed-dialog");
  body.querySelector(".window-search")?.focus();
}
function embedFitScale(fw, fh) {
  // Board units per source pixel. Keep the card at (or below) one source pixel
  // per displayed pixel at the current zoom so it is never stretched/blurred;
  // only shrink it when it would not fit comfortably on screen.
  const fit = Math.min(
    Math.min(560, innerWidth * 0.6) / (fw * cam[2]),
    Math.min(420, innerHeight * 0.6) / (fh * cam[2]),
  );
  const density = 1 / Math.max(0.1, cam[2] * (devicePixelRatio || 1));
  return Math.max(0.02, Math.min(fit, density));
}
function addEmbedWindow(w, position, direct = false) {
  const fw = Number(w.width) || 800,
    fh = Number(w.height) || 600;
  const [cx, cy] = toWorld(position || [innerWidth / 2, innerHeight / 2]);
  const scale = embedFitScale(fw, fh);
  const width = Math.max(80, fw * scale);
  const i = {
    id: ++uid,
    asset: 0,
    type: "embed",
    x: cx,
    y: cy,
    w: width,
    h: Math.max(60, fh * scale),
    angle: 0,
    baseW: fw,
    baseH: fh,
    embedHwnd: w.hwnd,
    embedTitle: w.title || "",
    embedApp: w.app || "",
    embedW: fw,
    embedH: fh,
  };
  if (direct) i.embedMode = "direct";
  edit(() => {
    items.push(i);
    selection = new Set([i.id]);
  });
}
function setEmbedSize(id, w, h) {
  // Minimizing/restoring a window briefly reports tiny transient sizes; keep
  // the last meaningful ratio until the real frame size is back.
  if (!(w >= 80 && h >= 60)) return;
  const i = byId(id);
  if (!i || i.type !== "embed") return;
  if (i.embedW === w && i.embedH === h) return;
  // Preserve the card's current scale factors (source pixel -> board units)
  // per axis so the card grows/shrinks with the external window. This keeps
  // both pixel density and a user's non-proportional resize of the card.
  const sx = i.embedW > 0 ? i.w / i.embedW : 1;
  const sy = i.embedH > 0 ? i.h / i.embedH : 1;
  i.embedW = w;
  i.embedH = h;
  i.baseW = w;
  i.baseH = h;
  i.w = Math.max(1, w * sx);
  i.h = Math.max(1, h * sy);
  for (const f of items) {
    if (!isFrame(f) || !f.memberIds?.includes(id)) continue;
    const members = f.memberIds.map(byId).filter(Boolean);
    fitFrame(f, members);
    const frameNode = nodes.get(f.id);
    if (frameNode) place(f, frameNode);
  }
  updateDirty();
  const node = nodes.get(id);
  if (node) place(i, node);
  else render();
  positionFrameTitles();
}
function closeEmbedStream(id, reason) {
  const st = embedStreams.get(id);
  if (!st) return;
  st.stop = true;
  st.closed = true;
  st.minimized = false;
  st.controller?.abort();
  st.reason = reason || "窗口已关闭";
  if (st.node) {
    st.node.classList.remove("embed-minimized");
    st.node.classList.add("embed-closed");
  }
  if (st.statusEl) {
    st.statusEl.hidden = false;
    st.statusEl.textContent = st.reason;
  }
}
function indexBytes(haystack, needle, from = 0) {
  outer: for (let i = from; i <= haystack.length - needle.length; i++) {
    for (let j = 0; j < needle.length; j++) if (haystack[i + j] !== needle[j]) continue outer;
    return i;
  }
  return -1;
}
function drawEmbedFrame(st, bitmap) {
  const frame = st.img;
  if (frame.width !== bitmap.width || frame.height !== bitmap.height) {
    frame.width = bitmap.width;
    frame.height = bitmap.height;
  }
  frame.getContext("2d", { alpha: false }).drawImage(bitmap, 0, 0);
  if (st.node?.embedUI) st.node.embedUI.ready = true;
  st.frames++;
  if (!st.minimized) st.statusEl.hidden = true;
}
async function fallbackEmbedPoll(st) {
  while (!st.stop && !st.closed) {
    try {
      const res = await fetch(`/embed/${st.id}?t=${Math.round(performance.now())}`, {
        cache: "no-store",
      });
      if (res.ok) {
        const bitmap = await createImageBitmap(await res.blob());
        if (st.stop || st.closed) {
          bitmap.close();
          break;
        }
        drawEmbedFrame(st, bitmap);
        bitmap.close();
      }
    } catch {}
    await new Promise((resolve) => setTimeout(resolve, 70));
  }
}
function startEmbedStream(st, url) {
  if (!st || st.stop || st.closed) return;
  if (!url) {
    st.statusEl.hidden = false;
    st.statusEl.textContent = "无法启动本地画面流";
    return;
  }
  if (st.streaming && st.streamUrl === url) return;
  st.controller?.abort();
  const controller = new AbortController();
  st.controller = controller;
  st.streamUrl = url;
  st.streaming = true;
  (async () => {
    let gotFrame = false;
    try {
      const res = await fetch(url, { signal: controller.signal, cache: "no-store" });
      if (!res.ok || !res.body) throw new Error(`stream ${res.status}`);
      const reader = res.body.getReader();
      const boundary = new TextEncoder().encode("--frame");
      const separator = new Uint8Array([13, 10, 13, 10]);
      let buffer = new Uint8Array(0);
      while (!st.stop && !st.closed && !controller.signal.aborted) {
        const { value, done } = await reader.read();
        if (done) break;
        if (value?.length) {
          const merged = new Uint8Array(buffer.length + value.length);
          merged.set(buffer);
          merged.set(value, buffer.length);
          buffer = merged;
        }
        while (!st.stop && !st.closed && !controller.signal.aborted) {
          const at = indexBytes(buffer, boundary);
          if (at < 0) {
            if (buffer.length >= boundary.length) buffer = buffer.slice(-(boundary.length - 1));
            break;
          }
          if (at) buffer = buffer.subarray(at);
          const headerEnd = indexBytes(buffer, separator, boundary.length);
          if (headerEnd < 0) break;
          const header = new TextDecoder().decode(buffer.subarray(boundary.length, headerEnd));
          const match = /content-length:\s*(\d+)/i.exec(header);
          if (!match) {
            buffer = buffer.subarray(headerEnd + separator.length);
            continue;
          }
          const start = headerEnd + separator.length;
          const length = Number(match[1]);
          if (buffer.length < start + length + 2) break;
          const jpeg = buffer.slice(start, start + length);
          buffer = buffer.subarray(start + length + 2);
          let bitmap;
          try {
            bitmap = await createImageBitmap(new Blob([jpeg], { type: "image/jpeg" }));
          } catch {
            continue;
          }
          if (st.stop || st.closed || controller.signal.aborted) {
            bitmap.close();
            return;
          }
          drawEmbedFrame(st, bitmap);
          bitmap.close();
          gotFrame = true;
        }
      }
    } catch {}
    if (st.controller === controller) st.streaming = false;
    if (!st.stop && !st.closed && !controller.signal.aborted && !gotFrame) fallbackEmbedPoll(st);
  })();
}
function syncEmbedVisibility() {
  const hidden = document.hidden;
  for (const [id, st] of embedStreams) {
    if (st.stop || st.closed) continue;
    const i = byId(id),
      node = nodes.get(id);
    if (!i || !node) continue;
    const onScreen = !hidden && itemOnScreen(i, 80);
    if (onScreen !== st.active) {
      st.active = onScreen;
      send("embedActive", { id, active: onScreen });
    }
  }
}
function syncEmbeds() {
  const embeds = new Map(
    items
      .filter((i) => i.type === "embed" && i.embedMode !== "direct")
      .map((i) => [i.id, i]),
  );
  for (const [id, st] of [...embedStreams]) {
    if (embeds.has(id)) continue;
    st.stop = true;
    st.controller?.abort();
    embedStreams.delete(id);
    send("embedStop", { id });
  }
  for (const [id, i] of embeds) {
    const node = nodes.get(id);
    if (!node?.embedUI) continue;
    const existing = embedStreams.get(id);
    if (existing) {
      if (existing.node !== node) {
        existing.controller?.abort();
        existing.streaming = false;
        existing.node = node;
        existing.img = node.embedUI.img;
        existing.statusEl = node.embedUI.status;
        existing.bar = node.embedUI.bar;
        existing.frames = 0;
        node.embedUI.ready = false;
        if (existing.closed) {
          node.classList.add("embed-closed");
          existing.statusEl.hidden = false;
          existing.statusEl.textContent = existing.reason || "窗口已关闭";
        } else if (existing.streamUrl) {
          startEmbedStream(existing, existing.streamUrl);
        }
      }
      continue;
    }
    const st = {
      id,
      node,
      img: node.embedUI.img,
      statusEl: node.embedUI.status,
      bar: node.embedUI.bar,
      stop: false,
      closed: false,
      active: true,
      frames: 0,
      minimized: false,
      streamUrl: "",
      streaming: false,
      controller: null,
    };
    embedStreams.set(id, st);
    st.statusEl.hidden = false;
    st.statusEl.textContent = "正在连接窗口…";
    send("embedStart", {
      id,
      hwnd: i.embedHwnd,
      title: i.embedTitle || "",
      app: i.embedApp || "",
    });
  }
}
function syncDirectEmbeds() {
  const direct = new Map(
    items.filter((i) => i.type === "embed" && i.embedMode === "direct").map((i) => [i.id, i]),
  );
  for (const id of [...directItems.keys()]) {
    if (direct.has(id)) continue;
    directItems.delete(id);
    directRects.delete(id);
    send("embedDirectStop", { id });
  }
  for (const id of [...directClosed.keys()]) {
    if (!direct.has(id) && !items.some((i) => i.id === id)) directClosed.delete(id);
  }
  for (const [id, i] of direct) {
    const node = nodes.get(id);
    if (!node?.embedUI) continue;
    if (directClosed.has(id)) {
      node.embedUI.status.hidden = false;
      node.embedUI.status.textContent = directClosed.get(id) || "窗口已关闭";
      continue;
    }
    if (directItems.has(id)) continue;
    directItems.set(id, true);
    send("embedDirectStart", {
      id,
      hwnd: i.embedHwnd,
      title: i.embedTitle || "",
      app: i.embedApp || "",
    });
  }
}
function syncDirectRects() {
  if (!directItems.size) return;
  const hide = modal.open || document.hidden || !$("busy").hidden || draw;
  // Native children always paint above WebView2. Collect the DOM layers that
  // are ranked above a card and pass their viewport rectangles as holes for
  // the native window region: selected cards, frame members, other embed
  // title bars and annotation frame titles. This keeps the visible stacking
  // order identical to the DOM stacking order.
  const above = [];
  for (const node of nodes.values()) {
    const i = byId(Number(node.dataset.id));
    if (!i) continue;
    if (isFrame(i)) {
      const bg = node.firstElementChild,
        bgZ = Number.parseInt(bg.style.zIndex, 10);
      if (Number.isFinite(bgZ))
        above.push({ z: bgZ, el: bg, pad: selection.has(i.id) ? 5 : 0 });
      const titleZ = Number.parseInt(node.frameTitle.style.zIndex, 10);
      if (Number.isFinite(titleZ)) above.push({ z: titleZ, el: node.frameTitle, pad: 0 });
    } else {
      const z = Number.parseInt(node.style.zIndex, 10);
      if (Number.isFinite(z))
        above.push({ z, el: node, pad: selection.has(i.id) ? 5 : 0 });
    }
    if (node.embedHead) {
      const headZ = Number.parseInt(node.embedHead.style.zIndex, 10);
      if (Number.isFinite(headZ)) above.push({ z: headZ, el: node.embedHead, pad: 0 });
    }
  }
  // Menus are outside #world and above every card, but they should not make
  // the whole native application vanish. Keep it visible and cut only the
  // menu's rectangles out of the native region instead.
  for (const menu of document.querySelectorAll("#menus .menu")) {
    above.push({ z: Number.MAX_SAFE_INTEGER, el: menu, pad: 1 });
  }
  const bounds = above.map((entry) => {
    const r = entry.el.getBoundingClientRect();
    // Selected cards carry 8px handles centered on their corners; include a
    // small screen-pixel margin so the whole selection frame stays visible
    // when the card sits on top of a native window.
    const p = entry.pad;
    return {
      z: entry.z,
      l: r.left - p,
      t: r.top - p,
      r: r.right + p,
      b: r.bottom + p,
    };
  });
  for (const id of directItems.keys()) {
    const i = byId(id),
      node = nodes.get(id);
    if (!i || i.type !== "embed" || i.embedMode !== "direct" || !node) continue;
    const z = cam[2];
    const [cx, cy] = screen([i.x, i.y]);
    const sw = i.w * z,
      sh = i.h * z;
    // The native window must fill the card boundary exactly at every card
    // size and zoom (no fixed screen-pixel border). Selected corner handles
    // are protected by small region cut-outs below, not by shrinking the app.
    const left = Math.round(cx - sw / 2),
      top = Math.round(cy - sh / 2);
    const w = Math.max(1, Math.round(sw)),
      h = Math.max(1, Math.round(sh));
    const visible =
      !hide &&
      i.angle === 0 &&
      left < innerWidth &&
      top < innerHeight &&
      left + w > 0 &&
      top + h > 0;
    const directZ = Number.parseInt(node.style.zIndex, 10) || 0;
    const occluders = [];
    if (visible) {
      const seen = new Set();
      const cut = (l, t, r, b) => {
        const ll = Math.max(left, Math.floor(l)),
          tt = Math.max(top, Math.floor(t)),
          rr = Math.min(left + w, Math.ceil(r)),
          bb = Math.min(top + h, Math.ceil(b));
        if (rr <= ll || bb <= tt) return;
        const rect = [ll, tt, rr, bb],
          key = rect.join(",");
        if (seen.has(key)) return;
        seen.add(key);
        occluders.push(rect);
      };
      for (const r of bounds) {
        if (r.z > directZ) cut(r.l, r.t, r.r, r.b);
      }
      // A selected direct card's own handles belong above its native canvas:
      // cut only their small corner boxes, leaving the app visible to the edge.
      if (selection.has(id)) {
        for (const handle of node.querySelectorAll(".handle")) {
          const hr = handle.getBoundingClientRect();
          if (hr.width > 0 && hr.height > 0)
            cut(hr.left - 1, hr.top - 1, hr.right + 1, hr.bottom + 1);
        }
      }
      occluders.sort((a, b) => a[0] - b[0] || a[1] - b[1] || a[2] - b[2] || a[3] - b[3]);
      if (occluders.length > 96) occluders.length = 96;
    }
    const occKey = occluders.map((r) => r.join(",")).join(";");
    const key = `${visible ? 1 : 0}:${left},${top},${w},${h}:${directZ}:${occKey}`;
    const prev = directRects.get(id);
    if (prev?.key === key) continue;
    const state = { x: left, y: top, w, h, visible, z: directZ, occluders, key };
    directRects.set(id, state);
    send("embedDirectRect", {
      id,
      x: left,
      y: top,
      w,
      h,
      visible,
      z: directZ,
      occluders,
    });
  }
}
setInterval(syncEmbedVisibility, 250);
setInterval(syncDirectRects, 80);
function makeNode(i) {
  const node = el("div");
  node.className = "item";
  node.dataset.id = i.id;
  node.dataset.asset = i.asset;
  node.dataset.embedMode = i.type === "embed" ? i.embedMode || "capture" : "";
  let content;
  if (isCard(i)) {
    content = el("canvas");
    content.className = "file-card";
  } else if (i.type === "embed" && i.embedMode === "direct") {
    content = el("div");
    content.className = "embed-card direct-embed";
    const status = el("div");
    status.className = "embed-status";
    status.textContent = directClosed.get(i.id) || "正在放入窗口…";
    content.append(status);
    const head = el("div");
    head.className = "embed-head";
    head.title =
      (i.embedApp ? i.embedApp + " · " : "") +
      (i.embedTitle || "嵌入窗口") +
      " · 直接嵌入（拖动标题移动，拖角等比缩放；按住 Ctrl 拖角可非等比缩放）";
    const dot = el("span");
    dot.className = "embed-dot";
    const app = el("span");
    app.className = "embed-name";
    app.textContent = i.embedApp || "应用";
    const title = el("span");
    title.className = "embed-title";
    title.textContent = i.embedTitle || "嵌入窗口";
    const tag = el("span");
    tag.className = "embed-direct-tag";
    tag.textContent = "直接嵌入";
    head.append(dot, app, title, tag);
    head.dataset.id = i.id;
    node.embedHead = head;
    // The title bar lives in the world layer alongside the cards so it can
    // rank above every card (but below annotation titles) even though the
    // card body keeps its normal layer. Its geometry is synced in place().
    world.append(head);
    node.embedUI = { img: null, status, bar: null, ready: false };
  } else if (i.type === "embed") {
    content = el("div");
    content.className = "embed-card";
    const image = el("canvas");
    image.className = "embed-frame";
    image.width = 300;
    image.height = 150;
    const bar = el("div");
    bar.className = "embed-bar";
    const dot = el("span");
    dot.className = "embed-dot";
    const app = el("span");
    app.className = "embed-name";
    app.textContent = i.embedApp || "应用";
    const title = el("span");
    title.className = "embed-title";
    title.textContent = i.embedTitle || "嵌入窗口";
    bar.append(dot, app, title);
    const status = el("div");
    status.className = "embed-status";
    status.textContent = "正在连接窗口…";
    content.append(image, bar, status);
    node.embedUI = { img: image, status, bar, ready: false };
  } else if (i.type === "note") {
    content = el("div");
    if (isFrame(i)) {
      node.classList.add("frame");
      content.className = "note-frame";
      node.frameTitle = el("span");
      node.frameTitle.className = "frame-title";
      node.append(node.frameTitle);
    } else content.className = "note";
  } else if (i.type === "ink") {
    content = el("canvas");
    content.className = "drawing";
    drawStroke(content, i);
  } else if (needsPreview(i)) {
    content = makePreview(node);
  } else {
    const asset = media.get(i.asset);
    const isVideo = video(i);
    const isGif = gif(i);
    content = el(isVideo ? "video" : isGif ? "canvas" : "img");
    if (isVideo || isGif) {
      const mark = button("▶", () => {
        setSelection([byId(i.id)]);
        togglePlay(node.playback);
      });
      mark.className = "playmark";
      mark.title = "播放 (K)";
      node.append(mark);
      const changed = () => {
        if (!node.playback) return;
        mark.hidden = !node.playback.paused;
        if (player === node.playback) syncPlayer();
      };
      if (isGif) {
        content.className = "animation";
        const autoplay = i.animate ?? (items.length < 64 && media.get(i.asset).size <= 8000000);
        node.playback = new GifPlayer(content, src(i), i, autoplay, prefs.loop, changed);
        mark.hidden = autoplay;
      } else {
        node.playback = content;
        content.onplay = () => {
          changed();
          node.startFrameSync?.();
        };
        content.onpause = content.onended = () => {
          changed();
          node.stopFrameSync?.();
        };
      }
    }
    if (isVideo) {
      node.videoProxy = { status: "idle", url: null, controller: null, failed: false };
      node.videoProxyActive = false;
      node.videoSwitching = false;
      node.videoSourceKind = "original";
      node.videoRestoreTime = null;
      node.videoSeen = false;
      node.videoOriginalAspect = 0;
      content.playsInline = true;
      content.preload = "metadata";
      content.muted = i.muted ?? prefs.mute;
      content.loop = i.loop ?? prefs.loop;
      // Assigning src resets playbackRate to the media element's default.
      content.defaultPlaybackRate = content.playbackRate = i.rate || 1;
      content.onloadedmetadata = () => {
        if (!content.videoWidth || !content.videoHeight) return fallback();
        if (!node.videoOriginalAspect)
          node.videoOriginalAspect = content.videoWidth / content.videoHeight;
        if (i.time > 0 && !node.videoSwitching && !node.videoProxyActive)
          content.currentTime = Math.min(i.time, content.duration);
        if (player === content) syncPlayer();
        ready();
        // The original metadata has now published videoOriginalAspect; let the
        // proxy scheduler start the 480p fetch for small / off-screen cards.
        schedulePlaybackSettle();
      };
      content.ontimeupdate = content.onseeked = () => {
        if (player === content) syncPlayer();
      };
      if (content.requestVideoFrameCallback) {
        let frameId = 0;
        const stop = () => {
          if (frameId) content.cancelVideoFrameCallback?.(frameId);
          frameId = 0;
        };
        const onFrame = (_now, metadata) => {
          frameId = 0;
          if (!node.isConnected || player !== content || content.paused) return;
          syncPlayer(metadata.mediaTime);
          frameId = content.requestVideoFrameCallback(onFrame);
        };
        // Only the selected clip needs per-frame UI updates. Leaving 24+ callbacks
        // registered while nothing reads them just adds main-thread work.
        node.startFrameSync = () => {
          if (!frameId && player === content && !content.paused && node.isConnected)
            frameId = content.requestVideoFrameCallback(onFrame);
        };
        node.stopFrameSync = stop;
      }
    }
    function ready() {
      node.dispatchEvent(new Event("mediaready"));
    }
    function failed() {
      if (!node.isConnected || nodes.get(i.id) !== node) return;
      asset.failed = true;
      ready();
      render();
    }
    function fallback() {
      // Native GIF playback swaps the original canvas for an <img>; a failed
      // GIF still reports its error through the original canvas.
      if (!node.isConnected || (content !== node.firstElementChild && !gif(i))) return;
      if (isGif || content.src.endsWith("?still")) return failed();
      // Only the display element changes. Save and extract still use the original asset.
      asset.still = true;
      const image = new Image();
      image.onload = ready;
      image.onerror = failed;
      content.replaceWith(image);
      if (isVideo) {
        disposeVideoProxy(node);
        content.pause();
        node.playback = null;
        node.querySelector(".playmark")?.remove();
        node.title = asset.name + " · 视频首帧预览，可右键转换为 MP4";
      }
      image.src = src(i) + "?still";
      render();
    }
    if (isVideo) {
      content.addEventListener("error", () => {
        if (node.videoProxyActive) {
          // The proxy blob failed to decode: discard it and fall back to the
          // original source without turning the video card into a still image.
          const st = node.videoProxy;
          if (st) {
            st.failed = true;
            if (st.controller) {
              try {
                st.controller.abort();
              } catch {}
              st.controller = null;
            }
            if (st.url) {
              try {
                URL.revokeObjectURL(st.url);
              } catch {}
              st.url = null;
            }
            st.status = "failed";
          }
          const restoreTime = content.currentTime || 0;
          const restorePlaying = !content.paused;
          node.videoProxyActive = false;
          node.videoSwitching = true;
          node.videoRestoreTime = restoreTime;
          node.videoSourceKind = "original";
          content.src = src(i);
          content.load();
          const restore = () => {
            content.removeEventListener("loadedmetadata", restore);
            if (!node.isConnected || nodes.get(i.id) !== node || content !== node.playback) {
              node.videoSwitching = false;
              return;
            }
            try {
              content.currentTime = restoreTime;
            } catch {}
            node.videoSwitching = false;
            node.videoRestoreTime = null;
            if (restorePlaying) content.play().catch(() => {});
            schedulePlaybackSettle();
          };
          content.addEventListener("loadedmetadata", restore);
          return;
        }
        fallback();
      });
    } else {
      content.addEventListener("error", fallback, { once: true });
    }
    if (!isVideo) content.addEventListener("load", ready, { once: true });
    if (!isGif) content.src = src(i) + (asset.still ? "?still" : "");
  }
  node.prepend(content);
  for (const dir of ["nw", "ne", "se", "sw"]) {
    const handle = el("i");
    handle.className = "handle " + dir;
    handle.title = "拖动等比缩放；按住 Ctrl 拖动可非等比缩放";
    handle.style.left = dir.includes("e") ? "100%" : "0";
    handle.style.top = dir.includes("s") ? "100%" : "0";
    node.append(handle);
  }
  world.append(node);
  nodes.set(i.id, node);
  return node;
}
function place(i, node) {
  Object.assign(node.style, {
    left: i.x - i.w / 2 + "px",
    top: i.y - i.h / 2 + "px",
    width: i.w + "px",
    height: i.h + "px",
    // Keep unrotated labels above media, separately from their backgrounds.
    transform: isFrame(i) && !i.angle ? "none" : "rotate(" + i.angle + "rad)",
  });
  if (node.embedHead) {
    // Header is a world-level sibling, so it must carry world coordinates.
    // The top offset stays in screen pixels through the inherited --inv.
    node.embedHead.style.left = i.x - i.w / 2 + "px";
    node.embedHead.style.top = "calc(" + (i.y - i.h / 2) + "px - 27px * var(--inv))";
    node.embedHead.style.width = i.w + "px";
    node.embedHead.classList.toggle("locked", !!i.locked);
  }
  const c = node.firstElementChild;
  if (i.type === "embed") {
    c.style.transform = "none";
    const image = node.embedUI?.img;
    if (image)
      image.style.transform = "scale(" + (i.flipX ? -1 : 1) + "," + (i.flipY ? -1 : 1) + ")";
    node.title = (i.embedApp ? i.embedApp + " · " : "") + (i.embedTitle || "嵌入窗口");
  } else {
    c.style.transform = "scale(" + (i.flipX ? -1 : 1) + "," + (i.flipY ? -1 : 1) + ")";
  }
  c.style.filter = i.gray ? "grayscale(1)" : "";
  c.style.opacity = i.opacity ?? 1;
  c.style.imageRendering = i.pixel ? "pixelated" : "auto";
  node.classList.toggle("cropped", !!i.crop);
  c.style.clipPath = i.crop ? "inset(" + i.crop.map((x) => x * 100 + "%").join(" ") + ")" : "";
  if (isCard(i)) {
    drawCard(c, i);
  } else if (isFrame(i)) {
    const title = node.frameTitle;
    node.classList.toggle("fitted", hasMembers(i));
    const layout = frameLabel(i);
    title.textContent = layout.lines.join("\n");
    title.title = i.text;
    title.style.width = layout.width + "px";
    title.style.height = layout.height + "px";
    title.style.fontSize = layout.font + "px";
    title.style.top = hasMembers(i) ? "auto" : Math.min(0, i.h - layout.height) + "px";
    if (!hasMembers(i)) title.style.bottom = "";
    title.style.opacity = c.style.opacity;
    title.style.filter = c.style.filter;
  } else if (i.type === "note") {
    c.textContent = i.text;
    c.style.color = i.color || "var(--text)";
    c.style.fontSize = (i.w / i.baseW) * 22 + "px";
  }
}
function render() {
  $("home").hidden = !!items.length;
  const current = new Map(items.map((i) => [i.id, i]));
  const highlighted = new Set(
    chosen()
      .filter(isFrame)
      .flatMap((i) => i.memberIds),
  );
  // Stacking scheme inside #world (which is its own stacking context):
  // persistent card order 1..n < selected cards < members of selected frames
  // < direct-embed title bars < annotation frame titles. The persistent order
  // (stackOrder) keeps the last clicked card above after deselection; selected
  // ranks come from the selection's insertion order, so the latest click wins.
  const n = items.length;
  const baseRank = new Map(stackSequence().map((id, rank) => [id, rank]));
  const selectedRank = new Map([...selection].map((id, rank) => [id, rank]));
  const selectedBase = n * 10 + 1;
  const memberBase = n * 11 + 1;
  const headBase = n * 20 + 1;
  const titleBase = n * 30 + 1;
  for (const [id, node] of nodes) {
    const i = current.get(id);
    if (
      !i ||
      Number(node.dataset.asset) !== i.asset ||
      isCard(i) !== node.firstElementChild.classList.contains("file-card") ||
      node.dataset.embedMode !== (i.type === "embed" ? i.embedMode || "capture" : "")
    ) {
      if (node.playback instanceof GifPlayer) node.playback.dispose();
      else node.playback?.pause();
      disposeVideoProxy(node);
      if (node.preview) forgetPreview(node);
      node.embedHead?.remove();
      node.remove();
      nodes.delete(id);
    }
  }
  items.forEach((i, index) => {
    const node = nodes.get(i.id) || makeNode(i);
    const rank = selectedRank.get(i.id);
    const base = baseRank.get(i.id) ?? index;
    if (isFrame(i)) {
      node.style.zIndex = "auto";
      node.firstElementChild.style.zIndex =
        rank === undefined ? base + 1 : selectedBase + rank;
      node.frameTitle.style.zIndex = titleBase + base;
    } else {
      node.style.zIndex = highlighted.has(i.id)
        ? memberBase + base
        : rank !== undefined
          ? selectedBase + rank
          : base + 1;
    }
    if (node.embedHead) node.embedHead.style.zIndex = headBase + base;
    node.classList.toggle("selected", selection.has(i.id));
    node.classList.toggle("frame-member", highlighted.has(i.id));
    node.classList.toggle("locked", !!i.locked);
    place(i, node);
  });
  positionFrameTitles();
  const nextPlayer = nodes.get(single()?.id)?.playback || null;
  if (player !== nextPlayer) {
    closeRates();
    if (player instanceof HTMLVideoElement) player.closest(".item")?.stopFrameSync?.();
    if (player instanceof GifPlayer) {
      player.selected = false;
      player.releaseIfIdle();
    }
    player = nextPlayer;
    if (player instanceof GifPlayer) {
      const selected = player;
      player.selected = true;
      prepareFrames(selected, media.get(single().asset))
        .then(() => {
          if (selected === player) syncPlayer();
        })
        .catch((error) => {
          if (selected === player) toast(error.message);
        });
    } else if (player instanceof HTMLVideoElement) {
      // Timeline probing starts with the first frame step instead of on click.
      player.closest(".item")?.startFrameSync?.();
    }
  }
  syncPlayer();
  syncEmbeds();
  syncDirectEmbeds();
  view();
  if (previewNodes.size) refreshPreviews();
}
const importQueue = [];
function addAssets(list, position) {
  if (pending) {
    importQueue.push([list, position]);
    return;
  }
  const [cx, cy] = toWorld(position || [innerWidth / 2, innerHeight / 2]);
  const before = snapshot(),
    added = [];
  let left = cx,
    top = cy;
  for (const a of list) {
    media.set(a.id, a);
    const i = {
      id: ++uid,
      asset: a.id,
      x: left,
      y: top,
      w: a.attachment ? cardWidth : a.movie ? 640 : 400,
      h: a.attachment ? cardHeight : 360,
      angle: 0,
      name: a.name,
    };
    if (a.dimensions) {
      [i.baseW, i.baseH] = a.dimensions;
      i.w = i.baseW;
      i.h = i.baseH;
    }
    items.push(i);
    added.push(i);
    left += 650;
  }
  selection = new Set(added.map((i) => i.id));
  render();
  updateDirty();
  pending++;
  const settled = added.map(
    (i) =>
      new Promise((resolve) => {
        const node = nodes.get(i.id);
        let done = false;
    const finish = () => {
          if (done) return;
          done = true;
          clearTimeout(timer);
          const c = node.firstElementChild;
          // Native overview GIFs may use a 360px proxy <img>; the logical GIF
          // dimensions still come from the original timeline/header.
          const playback = node.playback;
          const w =
              (playback instanceof GifPlayer && playback.width) ||
              c.videoWidth ||
              c.naturalWidth ||
              (gif(i) && c.width),
            h =
              (playback instanceof GifPlayer && playback.height) ||
              c.videoHeight ||
              c.naturalHeight ||
              (gif(i) && c.height);
          if (isAttachment(i)) {
            i.w = cardWidth;
            i.h = cardHeight;
          } else if (w && h) {
            i.w = w;
            i.h = h;
          }
          i.baseW = i.w;
          i.baseH = i.h;
          resolve();
        };
        const timer = setTimeout(finish, 18000);
        if (isAttachment(i) || nodes.get(i.id).preview) return finish();
        node.addEventListener("mediaready", finish, { once: true });
      }),
  );
  Promise.all(settled).then(() => {
    pending--;
    const cols = Math.ceil(Math.sqrt(added.length)),
      width = Math.max(...added.map((i) => i.w)),
      height = Math.max(...added.map((i) => i.h));
    added.forEach((i, j) => {
      i.x = cx + ((j % cols) - (cols - 1) / 2) * (width + 12);
      i.y = cy + (Math.floor(j / cols) - (Math.ceil(added.length / cols) - 1) / 2) * (height + 12);
    });
    record(before);
    render();
    if (!before.items.length) fit(added);
    if (importQueue.length) addAssets(...importQueue.shift());
  });
}
function timeText(t) {
  if (!Number.isFinite(t)) return "--:--";
  return Math.floor(t / 60) + ":" + String(Math.floor(t % 60)).padStart(2, "0");
}
function syncPlayer(time = player?.currentTime) {
  panel.hidden = !player;
  if (!player) return;
  $("play").textContent = player.paused ? "▶" : "Ⅱ";
  const isGif = player instanceof GifPlayer;
  $("now").textContent = timeText(time);
  $("duration").textContent = timeText(player.duration);
  $("seek").value = player.duration ? (time / player.duration) * 10000 : 0;
  $("sound").hidden = isGif;
  const times = player.times;
  const index = times ? frameAt(times, time) : 0;
  $("frameNumber").textContent = times
    ? String(index + 1).padStart(String(times.length).length) + " / " + times.length
    : "…";
  $("prevFrame").disabled = !!times && index === 0;
  $("nextFrame").disabled = !!times && index === times.length - 1;
  $("sound").textContent = player.muted ? "静音" : "有声";
  $("speed").textContent = player.playbackRate + "×";
}
function positionPlayer() {
  if (!player || !single()) return;
  const b = bounds([single()]),
    [x, y] = screen([b.x, b.b]);
  panel.style.left = clamp(x - panel.offsetWidth / 2, 5, innerWidth - panel.offsetWidth - 5) + "px";
  panel.style.top = clamp(y + 8, 5, innerHeight - 43) + "px";
  if (ratesOpen()) layoutRates();
}
function togglePlay(v = player) {
  if (!v) return;
  if (v.paused) {
    if (v instanceof HTMLVideoElement) {
      const node = v.closest(".item");
      if (node) node.autoPaused = false;
    }
    v.play().catch(() => toast("媒体无法播放，可右键选择转换格式"));
  } else v.pause();
}
async function frameStep(direction) {
  const target = player;
  if (!target) return;
  target.pause();
  if (!target.times) {
    try {
      await prepareFrames(target, media.get(single().asset));
    } catch (error) {
      toast(error.message);
      return;
    }
  }
  if (player !== target || !target.paused || !target.times) return;
  const times = target.times;
  const index = clamp(frameAt(times, target.currentTime) + direction, 0, times.length - 1);
  const start = times[index];
  // A short inset avoids rounding to the previous video frame at a time-base boundary.
  const gap = (times[index + 1] ?? target.duration) - start;
  const inset = target instanceof GifPlayer || !Number.isFinite(gap) ? 0 : clamp(gap / 4, 0, 0.002);
  target.currentTime = start + inset;
  syncPlayer();
}
$("prevFrame").onclick = () => frameStep(-1);
$("nextFrame").onclick = () => frameStep(1);
function changePlayback(key, value) {
  if (!player) return;
  if (key === "playbackRate" && player instanceof HTMLVideoElement)
    player.defaultPlaybackRate = value;
  player[key] = value;
  single()[key === "playbackRate" ? "rate" : key] = value;
  updateDirty();
  syncPlayer();
}
$("play").onclick = () => togglePlay();
$("seek").oninput = (e) => {
  if (player?.duration) {
    player.currentTime = (player.duration * e.target.value) / 10000;
    syncPlayer();
  }
};
$("sound").onclick = () => changePlayback("muted", !player.muted);
const playbackRates = [2, 1.5, 1.25, 1, 0.75, 0.5, 0.25];
const ratesOpen = () => $("speed").getAttribute("aria-expanded") === "true";
function closeRates() {
  $("speed").setAttribute("aria-expanded", "false");
  for (const box of [$("ratesAbove"), $("ratesBelow")]) {
    box.hidden = true;
    box.replaceChildren();
  }
}
function layoutRates() {
  const rect = $("speed").getBoundingClientRect();
  const rates = playbackRates.filter((rate) => rate !== player.playbackRate);
  // Keep the current rate on the original button and distribute the
  // other choices into the free space at either edge of the window.
  const above = Math.max(0, rect.top - 15);
  const below = Math.max(0, innerHeight - rect.bottom - 15);
  const height = Math.max(1, Math.min(29, Math.floor((above + below) / (rates.length + 1))));
  const split = clamp(
    rates.filter((rate) => rate > player.playbackRate).length,
    Math.max(0, rates.length - Math.floor(below / height)),
    Math.floor(above / height),
  );
  $("speedControl").style.setProperty("--rate-height", height + "px");
  for (const [box, choices] of [
    [$("ratesAbove"), rates.slice(0, split)],
    [$("ratesBelow"), rates.slice(split)],
  ]) {
    box.hidden = !choices.length;
    box.replaceChildren(
      ...choices.map((rate) =>
        button(rate + "×", () => {
          changePlayback("playbackRate", rate);
          closeRates();
          $("speed").focus({ preventScroll: true });
        }),
      ),
    );
  }
}
$("speed").onclick = () => {
  if (!player || ratesOpen()) return closeRates();
  $("speed").setAttribute("aria-expanded", "true");
  layoutRates();
};
$("speedControl").onfocusout = (e) => {
  if (e.relatedTarget && !$("speedControl").contains(e.relatedTarget)) closeRates();
};
function step(seconds) {
  if (player) {
    player.pause();
    player.currentTime = clamp(player.currentTime + seconds, 0, player.duration || 0);
  }
}

function edge(x, y) {
  if (windowLock || maximized) return "";
  const d = 6;
  return (
    (y < d ? "n" : y > innerHeight - d ? "s" : "") + (x < d ? "w" : x > innerWidth - d ? "e" : "")
  );
}
function point(e) {
  return [e.clientX, e.clientY];
}
const ui = "button,input,textarea,#player,#tools,.menu,dialog,#busy";
const titlebar = $("titlebar");
const opacitySlider = $("opacity");
for (const [id, command] of [
  ["pin", "onTop"],
  ["minimize", "minimize"],
  ["maximize", "maximize"],
  ["closeWindow", "exit"],
]) {
  $(id).onclick = () => action(command);
}
opacitySlider.oninput = () => send("opacity", { level: Number(opacitySlider.value) });
titlebar.addEventListener("pointerup", (e) => {
  if (e.target === opacitySlider) opacitySlider.blur();
});
titlebar.onmouseleave = () => {
  if (!opacitySlider.matches(":active")) titlebar.classList.remove("visible");
};
titlebar.ondblclick = (e) => {
  if (e.target === titlebar) action("maximize");
};
document.oncontextmenu = (e) => e.preventDefault();
document.onauxclick = (e) => e.preventDefault();
document.onwheel = (e) => {
  if (modal.open || e.target.closest(".menu")) return;
  e.preventDefault();
  if (ratesOpen()) closeRates();
  if (gesture?.mode === "regroup") return;
  mouse = point(e);
  zoomBusyUntil = performance.now() + 180;
  clearTimeout(zoomIdleTimer);
  zoomIdleTimer = setTimeout(() => {
    zoomIdleTimer = 0;
    zoomBusyUntil = 0;
    schedulePlaybackSettle();
  }, 200);
  zoom(mouse, Math.exp(-clamp(e.deltaY, -300, 300) * 0.0017));
};
document.onpointerdown = (e) => {
  if (ratesOpen() && !e.target.closest("#speedControl")) closeRates();
  const playmarkDrag = e.button !== 0 && e.target.closest(".playmark");
  if (modal.open || !$("busy").hidden || (e.target.closest(ui) && !playmarkDrag)) return;
  if ($("menus").children.length) {
    closeMenus();
    return;
  }
  e.preventDefault();
  const start = point(e),
    [x, y] = toWorld(start),
    dir = edge(...start);
  if (!e.button && dir) {
    send("resize", { dir });
    return;
  }
  if (gesture || pending) return;
  (playmarkDrag ? e.target.closest(".item") : e.target).setPointerCapture(e.pointerId);
  const before = snapshot();
  let i = itemAt(e.target),
    mode,
    onHandle = e.target.classList.contains("handle");
  if (e.target === titlebar && e.button === 0) mode = "titleMove";
  else if (e.button === 2) mode = "right";
  else if (e.button === 1 && e.ctrlKey && i && !isFrame(i) && !i.locked && !locked && !draw) {
    if (!selection.has(i.id)) setSelection([i]);
    mode = "regroup";
  } else if (e.button === 1 || locked || (e.altKey && !e.ctrlKey && !e.shiftKey)) mode = "pan";
  else if (draw) mode = "ink";
  else if (keys.has("z")) mode = "zoom";
  else if (!i) mode = "box";
  else {
    if (!selection.has(i.id)) setSelection(e.shiftKey ? [...chosen(), i] : [i]);
    else if (!e.shiftKey && [...selection].at(-1) !== i.id) {
      // Clicking a member of a multi-selection brings that card to the front.
      selection.delete(i.id);
      selection.add(i.id);
      raiseSelection();
      render();
    }
    mode = onHandle
      ? e.ctrlKey && !e.altKey && !e.shiftKey
        ? "stretch"
        : "handle"
      : keys.has("c")
        ? "crop"
        : e.ctrlKey && e.shiftKey && e.altKey
          ? "opacity"
          : e.ctrlKey && e.altKey
            ? "scale"
            : e.ctrlKey
              ? "rotate"
              : e.altKey && e.shiftKey
                ? "flip"
                : "move";
  }
  let targets = movable();
  if (mode === "regroup") targets = targets.filter((item) => !isFrame(item));
  // Expand only the drag targets. Editing or deleting a title still acts on the frame itself.
  const groupFrames = ["move", "handle", "stretch", "scale", "rotate", "flip"].includes(mode)
    ? targets.filter(hasMembers)
    : [];
  if (groupFrames.length) {
    const ids = new Set(groupFrames.flatMap((f) => f.memberIds));
    targets = items.filter(
      (i) => !i.locked && (selection.has(i.id) || ids.has(i.id)) && !hasMembers(i),
    );
  }
  const frames = ["move", "handle", "stretch", "scale", "rotate", "crop", "flip"].includes(mode)
    ? linkedFrames(new Set(targets.map((i) => i.id)))
    : new Map();
  // A surrounding frame must not shift the pivot or be transformed twice.
  const base = targets.filter((i) => !frames.has(i)),
    b = base.length ? bounds(base) : { x: 0, y: 0 };
  const anchor = (mode === "handle" || mode === "stretch") && hasMembers(i) ? i : b;
  // Non-proportional resize anchors the exact opposite corner: use the drawn
  // handle's center rather than the initial pointer pixel, so the grabbed box
  // follows the pointer delta exactly. The scaled axes are the item's own
  // rotated axes for a single item, the frame axes for a frame block, and
  // world axes for a multi-selection.
  let handleCenter = null;
  if (mode === "stretch") {
    const hr = e.target.getBoundingClientRect();
    handleCenter = toWorld([hr.left + hr.width / 2, hr.top + hr.height / 2]);
  }
  const pivot =
    mode === "stretch" && handleCenter
      ? [2 * anchor.x - handleCenter[0], 2 * anchor.y - handleCenter[1]]
      : mode === "handle" || mode === "stretch"
        ? [2 * anchor.x - x, 2 * anchor.y - y]
        : [b.x, b.y];
  const axisAngle =
    mode === "stretch"
      ? hasMembers(i)
        ? i.angle
        : base.length === 1
          ? base[0].angle
          : 0
      : 0;
  gesture = {
    mode,
    start,
    x,
    y,
    startWorld: [x, y],
    handleCenter,
    axisAngle,
    sx: e.screenX,
    sy: e.screenY,
    cam: [...cam],
    before,
    base: structuredClone(base),
    frames,
    dropZones: mode === "regroup" ? frameDropZones() : null,
    moveAnchor: mode === "move" && groupFrames.length ? [i.x, i.y] : null,
    pivot,
    i,
    shift: e.shiftKey,
    points: [start],
    moved: false,
  };
  if (mode === "box" && !e.shiftKey) setSelection([]);
  if (mode === "ink") {
    $("ink").width = innerWidth;
    $("ink").height = innerHeight;
  }
};
function localPoint(i, x, y) {
  const c = Math.cos(i.angle),
    s = Math.sin(i.angle);
  return [
    clamp((((x - i.x) * c + (y - i.y) * s) / i.w) * (i.flipX ? -1 : 1) + 0.5, 0, 1),
    clamp((((y - i.y) * c - (x - i.x) * s) / i.h) * (i.flipY ? -1 : 1) + 0.5, 0, 1),
  ];
}
// Intersect the marquee and the cropped image on both rectangles' axes.
// Equality counts as contact, including a corner or a zero-width drag.
function touchesMarquee(i, cx, cy, rx, ry) {
  // Inside a frame the marquee should select the contents, just like a pointer click.
  if (hasMembers(i)) {
    const h = frameTitleHeight(i);
    const w = nodes.get(i.id).frameTitle.getBoundingClientRect().width / cam[2];
    i = {
      x: i.x - (i.w - w) / 2,
      y: i.y - (i.h + h) / 2 - frameTitleOffset(i),
      w,
      h,
      angle: 0,
    };
  } else if (isFrame(i)) {
    const h = frameTitleHeight(i),
      dy = -Math.abs(i.h - h) / 2;
    i = { ...i, h, x: i.x - dy * Math.sin(i.angle), y: i.y + dy * Math.cos(i.angle) };
  }
  i = visibleRect(i);
  const c = Math.cos(i.angle),
    s = Math.sin(i.angle);
  const ac = Math.abs(c),
    as = Math.abs(s);
  const w = i.w / 2,
    h = i.h / 2,
    dx = cx - i.x,
    dy = cy - i.y;
  return (
    Math.abs(dx) <= rx + ac * w + as * h &&
    Math.abs(dy) <= ry + as * w + ac * h &&
    Math.abs(dx * c + dy * s) <= w + ac * rx + as * ry &&
    Math.abs(dy * c - dx * s) <= h + as * rx + ac * ry
  );
}
function updateMarquee(g, end) {
  const [sx, sy] = g.start;
  const dx = Math.abs(end[0] - sx),
    dy = Math.abs(end[1] - sy);
  if (!g.moved && !dx && !dy) return;
  g.moved = true;
  const m = $("marquee");
  m.hidden = false;
  Object.assign(m.style, {
    left: Math.min(end[0], sx) + "px",
    top: Math.min(end[1], sy) + "px",
    width: dx + "px",
    height: dy + "px",
  });
  const [cx, cy] = toWorld([(end[0] + sx) / 2, (end[1] + sy) / 2]);
  // Include the pointer pixel even when the image edge is subpixel-aligned.
  const rx = (dx + 1) / (2 * cam[2]),
    ry = (dy + 1) / (2 * cam[2]);
  const hits = items.filter((i) => touchesMarquee(i, cx, cy, rx, ry));
  setSelection(g.shift ? [...g.before.ids.map(byId), ...hits] : hits);
}
document.onpointermove = (e) => {
  mouse = point(e);
  const g = gesture;
  if (!g) {
    if (previewNodes.size) previewHover(e);
    titlebar.classList.toggle(
      "visible",
      (mouse[1] <= 32 && !$("menus").children.length && !modal.open) ||
        opacitySlider.matches(":active"),
    );
    const dir = edge(...mouse);
    document.body.style.cursor = dir
      ? dir + "-resize"
      : draw
        ? "crosshair"
        : locked
          ? "grab"
          : "default";
    return;
  }
  if (g.mode === "box") return updateMarquee(g, mouse);
  if (g.mode === "regroup") return dragBetweenFrames(g, mouse);
  let dx = mouse[0] - g.start[0],
    dy = mouse[1] - g.start[1];
  if (!g.moved && Math.hypot(dx, dy) < 3) return;
  g.moved = true;
  const z = g.cam[2];
  if (g.mode === "titleMove" || (g.mode === "right" && !maximized)) {
    if (!windowLock && !maximized)
      send("shiftWindow", { x: e.screenX - g.sx, y: e.screenY - g.sy });
    return;
  }
  if (g.mode === "pan" || g.mode === "right") {
    cam[0] = g.cam[0] - dx / z;
    cam[1] = g.cam[1] - dy / z;
    focusMode = null;
    view();
    return;
  }
  if (g.mode === "zoom") {
    cam = [...g.cam];
    zoom(g.start, Math.exp((dx - dy) * 0.009));
    return;
  }
  if (g.mode === "ink") {
    const ctx = $("ink").getContext("2d");
    ctx.strokeStyle = $("tools").children[0].value;
    ctx.lineWidth = Number($("tools").children[1].value);
    ctx.lineCap = "round";
    ctx.beginPath();
    ctx.moveTo(...g.points.at(-1));
    ctx.lineTo(...mouse);
    ctx.stroke();
    g.points.push(mouse);
    return;
  }
  const [x, y] = toWorld(mouse);
  if (e.shiftKey && g.mode === "move") {
    if (Math.abs(dx) > Math.abs(dy)) dy = 0;
    else dx = 0;
  }
  // Snap once for a frame drag so that relative member positions stay intact.
  if (prefs.snap && g.moveAnchor) {
    const [ax, ay] = g.moveAnchor;
    if (dx) dx = (Math.round((ax + dx / z) / 50) * 50 - ax) * z;
    if (dy) dy = (Math.round((ay + dy / z) / 50) * 50 - ay) * z;
  }
  const [cx, cy] = g.pivot;
  for (const old of g.base) {
    const i = byId(old.id);
    if (!i) continue;
    switch (g.mode) {
      case "move":
        i.x = old.x + dx / z;
        i.y = old.y + dy / z;
        if (prefs.snap && !g.moveAnchor) {
          i.x = Math.round(i.x / 50) * 50;
          i.y = Math.round(i.y / 50) * 50;
        }
        break;
      case "rotate": {
        if (i.embedMode === "direct") break;
        let a = Math.atan2(y - cy, x - cx) - Math.atan2(g.y - cy, g.x - cx);
        if (e.shiftKey) a = (Math.round((a * 12) / Math.PI) * Math.PI) / 12;
        i.angle = old.angle + a;
        i.x = cx + (old.x - cx) * Math.cos(a) - (old.y - cy) * Math.sin(a);
        i.y = cy + (old.x - cx) * Math.sin(a) + (old.y - cy) * Math.cos(a);
        break;
      }
      case "stretch": {
        const ax = Math.cos(g.axisAngle),
          ay = Math.sin(g.axisAngle);
        const dxw = x - g.startWorld[0],
          dyw = y - g.startWorld[1];
        const hx = (g.handleCenter || g.startWorld)[0] - cx,
          hy = (g.handleCenter || g.startWorld)[1] - cy;
        const u0 = hx * ax + hy * ay,
          v0 = -hx * ay + hy * ax;
        const u = u0 + dxw * ax + dyw * ay,
          v = v0 - dxw * ay + dyw * ax;
        const sx = clamp(u / (Math.abs(u0) < 0.01 ? (u0 < 0 ? -0.01 : 0.01) : u0), 0.01, 100),
          sy = clamp(v / (Math.abs(v0) < 0.01 ? (v0 < 0 ? -0.01 : 0.01) : v0), 0.01, 100);
        const rx = old.x - cx,
          ry = old.y - cy;
        const lu = rx * ax + ry * ay,
          lv = -rx * ay + ry * ax;
        i.x = cx + lu * sx * ax - lv * sy * ay;
        i.y = cy + lu * sx * ay + lv * sy * ax;
        i.w = old.w * sx;
        i.h = old.h * sy;
        break;
      }
      case "handle":
      case "scale": {
        const k = clamp(
          g.mode === "handle"
            ? Math.hypot(x - cx, y - cy) / Math.max(0.01, Math.hypot(g.x - cx, g.y - cy))
            : Math.exp((dx - dy) * 0.008),
          0.01,
          100,
        );
        i.x = cx + (old.x - cx) * k;
        i.y = cy + (old.y - cy) * k;
        i.w = old.w * k;
        i.h = old.h * k;
        break;
      }
      case "opacity":
        i.opacity = clamp((old.opacity ?? 1) + dx / 250, 0.05, 1);
        break;
      case "flip":
        if (i.embedMode === "direct") break;
        i.flipX = !!old.flipX !== Math.abs(dx) > Math.abs(dy);
        i.flipY = !!old.flipY !== Math.abs(dy) >= Math.abs(dx);
        break;
      case "crop": {
        if (isFrame(i) || i.embedMode === "direct") break;
        const [x0, y0] = localPoint(old, g.x, g.y),
          [x1, y1] = localPoint(old, x, y);
        if (Math.abs(x0 - x1) > 0.01 && Math.abs(y0 - y1) > 0.01)
          i.crop = [Math.min(y0, y1), 1 - Math.max(x0, x1), 1 - Math.max(y0, y1), Math.min(x0, x1)];
        break;
      }
    }
    place(i, nodes.get(i.id));
  }
  for (const [frame, members] of g.frames) {
    fitFrame(frame, members);
    place(frame, nodes.get(frame.id));
  }
  if (g.frames.size) positionFrameTitles();
  positionPlayer();
  syncDirectRects();
};
function endGesture(cancel = false) {
  const g = gesture;
  if (!g) return;
  gesture = null;
  if (g.mode === "regroup") {
    g.drop?.node.classList.remove("drop-target");
    if (!cancel && g.moved) commitRegroup(g);
  }
  $("marquee").hidden = true;
  $("ink").width = 1;
  if (g.mode === "titleMove") {
    send("endMove");
    return;
  }
  if (g.mode === "right") {
    send("endMove");
    if (!g.moved && !cancel) {
      if ((g.i?.asset || isCard(g.i) || g.i?.type === "embed") && !selection.has(g.i.id))
        setSelection([g.i]);
      // A grouped or multi-selected item still has its own original file.
      menu(g.start, g.i?.asset);
    }
    return;
  }
  if (cancel) {
    items = g.before.items;
    selection = new Set(g.before.ids);
    stackOrder = Array.isArray(g.before.stack) ? [...g.before.stack] : [];
    cam = g.cam;
    render();
    return;
  }
  if (g.mode === "ink" && g.moved) {
    const weight = Number($("tools").children[1].value),
      color = $("tools").children[0].value;
    const xs = g.points.map((p) => p[0]),
      ys = g.points.map((p) => p[1]);
    const l = Math.min(...xs) - weight,
      t = Math.min(...ys) - weight,
      baseW = Math.max(...xs) - l + weight,
      baseH = Math.max(...ys) - t + weight;
    const [x, y] = toWorld([l + baseW / 2, t + baseH / 2]);
    items.push({
      id: ++uid,
      asset: 0,
      type: "ink",
      x,
      y,
      w: baseW / cam[2],
      h: baseH / cam[2],
      baseW,
      baseH,
      weight,
      color,
      angle: 0,
      points: g.points.map(([u, v]) => [u - l, v - t]),
    });
    selection = new Set([uid]);
  }
  if (!g.moved && g.i && g.shift && g.before.ids.includes(g.i.id))
    setSelection(chosen().filter((i) => i !== g.i && (!i.group || i.group !== g.i.group)));
  // A click isolates a clip after a batch import. A drag still moves the whole selection.
  if (!g.moved && g.mode === "move" && !g.shift && selection.size > 1 && (gif(g.i) || video(g.i)))
    setSelection([g.i]);
  // Undoing a drag/transform should not also undo the layer raise that
  // happened when the card was clicked at the start of the gesture.
  g.before.stack = [...stackOrder];
  record(g.before);
  render();
}
document.onpointerup = (e) => {
  // A quick release can land past the last pointermove delivered by WebView2.
  if (gesture?.mode === "box") updateMarquee(gesture, point(e));
  if (gesture?.mode === "regroup") dragBetweenFrames(gesture, point(e));
  endGesture();
};
document.onpointercancel = () => endGesture(true);
window.onblur = () => {
  titlebar.classList.remove("visible");
  keys.clear();
  endGesture(gesture?.mode === "regroup");
  closeMenus();
};
document.addEventListener("visibilitychange", () => {
  if (document.hidden) {
    // rAF is suspended in hidden pages, so release media decoders right away.
    cancelAnimationFrame(visibilityFrame);
    visibilityFrame = 0;
    settlePlayback();
  } else schedulePlaybackSettle();
});
document.ondblclick = (e) => {
  if (e.target === titlebar || e.target.closest(ui) || draw) return;
  const i = itemAt(e.target);
  if (i?.type === "note") editNote(i);
  else if (isCard(i)) activateCard(i);
  else if (i) focus([i]);
  else if (items.length) fit();
  else send("open");
};
window.onresize = view;
function copy(cut = false) {
  clipboard = structuredClone(chosen());
  if (!clipboard.length) return;
  clipboard.token = "RefBoard:" + Date.now() + ":" + ++clipboardSerial;
  clipboardPending = true;
  clipboardSystem = false;
  clipboardSeq = 0;
  if (clipboardJob) clipboardQueued = true;
  else startClipboardCopy();
  if (cut) action("delete");
}
function startClipboardCopy() {
  if (!clipboard.length) {
    clipboardJob = false;
    clipboardQueued = false;
    clipboardPending = false;
    clipboardSystem = false;
    clipboardSeq = 0;
    return;
  }
  const snapshot = clipboard;
  const assets = [...new Set(snapshot.filter((i) => i.asset > 0).map((i) => i.asset))];
  const text = assets.length
    ? ""
    : snapshot
        .map((i) => i.text)
        .filter((t) => typeof t === "string" && t.trim())
        .join("\n\n");
  clipboardJob = true;
  clipboardQueued = false;
  send("copyMedia", { token: snapshot.token, assets, text });
}
function finishClipboardCopy(token, ok, seq, error) {
  clipboardJob = false;
  if (token === clipboard.token) {
    if (ok) {
      clipboardPending = false;
      clipboardSystem = true;
      clipboardSeq = seq >>> 0;
    } else {
      clipboardPending = false;
      clipboardSystem = false;
      clipboardSeq = 0;
      clipboardQueued = false;
      toast(error ? "已复制到参考板内部剪贴板：" + error : "已复制到参考板内部剪贴板");
    }
  }
  if (clipboardQueued && clipboard.length) startClipboardCopy();
}
function duplicate(list) {
  if (!list.length) return;
  edit(() => {
    const groupIds = new Map(),
      ids = new Map(list.map((i) => [i.id, ++uid]));
    function copyGroup(id) {
      if (!groupIds.has(id)) groupIds.set(id, ++uid);
      return groupIds.get(id);
    }
    const placed = structuredClone(list).map((i) => {
      i.id = ids.get(i.id);
      if (isFrame(i))
        i.memberIds = i.memberIds.filter((id) => ids.has(id)).map((id) => ids.get(id));
      i.x += 24 / cam[2];
      i.y += 24 / cam[2];
      if (i.group) i.group = copyGroup(i.group);
      if (i.innerGroups) i.innerGroups = i.innerGroups.map(copyGroup);
      return i;
    });
    items = framesFirst([...items, ...placed]);
    for (const [frame, members] of linkedFrames(new Set(ids.values()))) fitFrame(frame, members);
    selection = new Set(placed.map((i) => i.id));
  });
}
async function pasteImage(file) {
  const img = await createImageBitmap(file),
    c = el("canvas");
  c.width = img.width;
  c.height = img.height;
  c.getContext("2d").drawImage(img, 0, 0);
  img.close();
  send("paste", { data: c.toDataURL().split(",")[1] });
}
let pastePosition, pasteFallback;
function pasteFiles(position, fallback, expectSeq = 0) {
  pastePosition = position;
  pasteFallback = fallback;
  send("pasteFiles", { position, expectSeq });
}
async function paste(position) {
  // Only reached for external content (Rust already handled our own copies
  // and CF_HDROP file lists).
  try {
    const entries = await navigator.clipboard.read();
    // Read every text representation first: a ClipboardItem may report the
    // image before its text/plain content.
    const texts = [];
    for (const entry of entries) {
      if (entry.types.includes("text/plain")) {
        try {
          texts.push(await (await entry.getType("text/plain")).text());
        } catch {}
      }
    }
    for (const entry of entries) {
      const image = entry.types.find((t) => t.startsWith("image/"));
      if (image) {
        await pasteImage(await entry.getType(image));
        return;
      }
    }
    for (const text of texts) if (pasteText(text, position)) return;
  } catch {
    try {
      const text = await navigator.clipboard.readText();
      if (pasteText(text, position)) return;
    } catch {}
  }
  toast("请复制文件、网页链接或文字后粘贴");
}
document.onpaste = (e) => {
  if (modal.open || pending || !$("busy").hidden) return;
  if (internalClipboardOnly()) {
    e.preventDefault();
    duplicate(clipboard);
    return;
  }
  const text = e.clipboardData.getData("text/plain") || e.clipboardData.getData("text/uri-list");
  // A media copy puts only CF_HDROP on the system clipboard, so text here is
  // always external. A text-only internal copy is verified through the
  // clipboard sequence number below instead.
  if (text && !(clipboard.length && clipboard.every((i) => !(i.asset > 0)))) {
    if (pasteText(text, mouse)) {
      e.preventDefault();
      return;
    }
  }
  e.preventDefault();
  pasteFiles(
    mouse,
    e.clipboardData.files[0],
    clipboard.length && clipboardSystem ? clipboardSeq : 0,
  );
};
function flatten(list, limit, preview = false) {
  return drawLayers(list, limit, preview, false).next().value;
}
// Overview GIFs may be showing a 360px proxy. Export and clipboard images must
// stay at source resolution, so decode the current logical frame from the
// original GIF for those players only.
async function gifExportFrames(list) {
  const frames = new Map();
  for (const i of list) {
    const p = nodes.get(i.id)?.playback;
    if (!(p instanceof GifPlayer) || !p.proxyInUse || typeof ImageDecoder !== "function") continue;
    try {
      const response = await fetch(src(i));
      if (!response.ok) continue;
      const data = await response.arrayBuffer();
      const decoder = new ImageDecoder({
        data,
        type: "image/gif",
        preferAnimation: true,
        transfer: [data],
      });
      await decoder.tracks.ready;
      const count = decoder.tracks.selectedTrack?.frameCount || 1;
      const frame = await decoder.decode({ frameIndex: clamp(p.index ?? 0, 0, count - 1) });
      frames.set(i.id, frame.image);
      decoder.close();
    } catch {}
  }
  return frames;
}
// Videos playing small / off-screen run the 480-wide proxy. Exports and
// clipboard images must stay at source resolution, so fetch the matching
// original frame for those proxy players (selected / large players already
// show the original video element and need no override).
async function videoExportFrames(list, into) {
  if (typeof createImageBitmap !== "function") return into;
  for (const i of list) {
    const node = nodes.get(i.id),
      p = node?.playback;
    if (!(p instanceof HTMLVideoElement) || !node.videoProxyActive) continue;
    try {
      const now = Number.isFinite(p.currentTime) ? Math.max(0, p.currentTime) : 0;
      const duration = Number.isFinite(p.duration) ? p.duration : 0;
      const at = duration > 0 ? Math.min(now, Math.max(0, duration - 0.05)) : now;
      const response = await fetch(src(i) + "?frame=" + at.toFixed(3));
      if (!response.ok) continue;
      const bitmap = await createImageBitmap(await response.blob());
      into.set(i.id, bitmap);
    } catch {}
  }
  return into;
}
// Decode export layers one at a time at the output resolution, even for a
// cropped image that was off screen when the export started.
async function pngData(list, limit) {
  const frames = await gifExportFrames(list);
  await videoExportFrames(list, frames);
  try {
    const layers = drawLayers(list, limit, false, true, frames);
    let step = layers.next();
    while (!step.done) {
      const image = new Image();
      image.src = step.value;
      await image.decode();
      step = layers.next(image);
    }
    return step.value.split(",")[1];
  } finally {
    for (const frame of frames.values()) {
      try {
        frame.close();
      } catch {}
    }
  }
}
function* drawLayers(list, limit, preview, full, overrides) {
  if (!list.length) return "";
  const b = bounds(list.map(displayRect)),
    scale = Math.min(limit / Math.max(b.w, b.h), preview ? 1 : 2);
  const sources = new Map(list.map((i) => [i.id, nodes.get(i.id)]));
  const titles = new Map(
    list.filter(isFrame).map((i) => {
      const node = sources.get(i.id),
        style = getComputedStyle(node.frameTitle);
      return [
        i.id,
        { color: style.color, backgroundColor: style.backgroundColor, offset: frameTitleOffset(i) },
      ];
    }),
  );
  const canvas = el("canvas");
  canvas.width = Math.max(1, Math.ceil(b.w * scale));
  canvas.height = Math.max(1, Math.ceil(b.h * scale));
  const g = canvas.getContext("2d");
  if (preview) {
    g.fillStyle = "#181818";
    g.fillRect(0, 0, canvas.width, canvas.height);
  }
  g.scale(scale, scale);
  g.translate(-b.l, -b.t);
  for (const i of list) {
    const node = sources.get(i.id);
    let c = overrides?.get(i.id) || node.preview?.image || node.firstElementChild;
    let dest = [0, 0, i.w, i.h];
    if (full && node.preview) {
      const [t, r, bottom, l] = i.crop || [0, 0, 0, 0];
      const x = Math.floor(l * i.baseW),
        y = Math.floor(t * i.baseH);
      const w = Math.ceil((1 - r) * i.baseW) - x,
        h = Math.ceil((1 - bottom) * i.baseH) - y;
      const target = Math.min(
        Math.max(w, h),
        Math.max((i.w * w) / i.baseW, (i.h * h) / i.baseH) * scale,
      );
      const level = target > 4096 ? 8192 : target > 2048 ? 4096 : previewSize(target);
      if (i.crop || node.preview.level < level) {
        const spec = i.crop ? [level, x, y, w, h].join(",") : level;
        c = yield src(i) + "?preview=" + spec;
        dest = [(x * i.w) / i.baseW, (y * i.h) / i.baseH, (w * i.w) / i.baseW, (h * i.h) / i.baseH];
      }
    }
    g.save();
    g.translate(i.x, i.y);
    g.rotate(i.angle);
    g.scale(i.flipX ? -1 : 1, i.flipY ? -1 : 1);
    g.translate(-i.w / 2, -i.h / 2);
    if (i.crop) {
      const [t, r, b, l] = i.crop;
      g.beginPath();
      g.rect(l * i.w, t * i.h, (1 - l - r) * i.w, (1 - t - b) * i.h);
      g.clip();
    }
    g.globalAlpha = i.opacity ?? 1;
    if (i.gray || gray) g.filter = "grayscale(1)";
    if (isFrame(i)) {
      const style = getComputedStyle(c);
      g.fillStyle = style.backgroundColor;
      g.fillRect(0, 0, i.w, i.h);
      g.strokeStyle = style.color;
      g.lineWidth = 1 / scale;
      g.strokeRect(0, 0, i.w, i.h);
    } else if (i.type === "note") {
      const fs = (22 * i.w) / i.baseW;
      g.fillStyle = i.color || "#dedede";
      g.font = fs + "px Microsoft YaHei";
      i.text.split("\n").forEach((s, n) => g.fillText(s, fs * 0.25, fs * (1 + n * 1.3), i.w));
    } else if (i.type === "embed") {
      g.fillStyle = "#111";
      g.fillRect(0, 0, i.w, i.h);
      const image = node?.embedUI?.img;
      let drawn = false;
      if (image && node?.embedUI?.ready && image.width > 1) {
        try {
          g.drawImage(image, 0, 0, i.w, i.h);
          drawn = true;
        } catch {}
      }
      if (!drawn) {
        g.fillStyle = "#888";
        g.font = `${Math.max(12, Math.min(24, i.w / 24))}px "Microsoft YaHei UI"`;
        g.fillText(
          (i.embedMode === "direct" ? "[直接嵌入窗口] " : "") + (i.embedTitle || "嵌入窗口"),
          12,
          i.h / 2,
        );
      }
    } else {
      try {
        g.drawImage(c, ...dest);
      } catch {}
    }
    g.restore();
  }
  // Titles float over the content without moving it, as on the canvas.
  for (const i of list) {
    if (!isFrame(i)) continue;
    g.save();
    g.globalAlpha = i.opacity ?? 1;
    if (i.gray || gray) g.filter = "grayscale(1)";
    const title = titles.get(i.id);
    g.translate(i.x, i.y);
    g.rotate(i.angle);
    g.translate(-i.w / 2, -i.h / 2 - (hasMembers(i) ? frameTitleHeight(i) + title.offset : 0));
    drawFrameTitle(g, i, title);
    g.restore();
  }
  return preview ? canvas.toDataURL("image/jpeg", 0.8) : canvas.toDataURL("image/png");
}
function save(as = false) {
  if (pending) {
    toast("正在读取媒体尺寸，请稍后保存");
    afterSave = null;
    return;
  }
  const data = items.map((i) => {
    const c = nodes.get(i.id).playback;
    if (!c) return i;
    const savedItem = { ...i, time: c.currentTime, loop: c.loop, rate: c.playbackRate };
    if (gif(i)) savedItem.animate = !c.paused;
    else savedItem.muted = c.muted;
    return savedItem;
  });
  send("save", {
    as,
    scene: { items: data, camera: cam, preview: flatten(items, 224, true), layerOrder: stackSequence() },
  });
}
function reset() {
  stopAllEmbeds();
  stopAllDirectEmbeds();
  embedAnchor = null;
  items = [];
  selection.clear();
  stackOrder = [];
  media.clear();
  clipboardSerial++;
  clipboardPending = false;
  clipboardSystem = false;
  clipboardSeq = 0;
  clipboardQueued = false;
  clipboard = [];
  undo = [];
  redo = [];
  cam = [0, 0, 1];
  uid = 0;
  focusMode = null;
  dirty = false;
  saved = "[]";
  draw = false;
  $("tools").hidden = true;
  render();
}
function request(cmd) {
  if (pending) {
    toast("正在读取媒体，请稍候");
    return;
  }
  function proceed() {
    if (cmd === "new") reset();
    send(cmd);
  }
  if (!dirty) {
    proceed();
    return;
  }
  dialog("保存更改？", "当前场景有未保存的更改。", [
    ["取消"],
    ["不保存", proceed],
    [
      "保存",
      () => {
        afterSave = proceed;
        save();
      },
    ],
  ]);
}
window.receive = (msg) => {
  switch (msg.event) {
    case "hover":
      document.body.classList.toggle("dragging-files", msg.active);
      if (msg.active) closeMenus();
      break;
    case "home":
      home(msg.recent);
      break;
    case "add":
      pasteFallback = null;
      addAssets(msg.assets, msg.position);
      break;
    case "pasteContent":
      if (pasteFallback) {
        const file = pasteFallback;
        pasteFallback = null;
        if (file.type.startsWith("image/")) pasteImage(file).catch(() => toast("无法粘贴图像"));
        else toast("请将文件拖到画布，或用 Ctrl + O 添加");
      } else paste(pastePosition || mouse);
      break;
    case "pasteInternal":
      pasteFallback = null;
      if (clipboard.length) duplicate(clipboard);
      break;
    case "clipboardCopied":
      finishClipboardCopy(msg.token, true, msg.seq);
      break;
    case "clipboardCopyFailed":
      finishClipboardCopy(msg.token, false, 0, msg.error);
      break;
    case "embedWindows":
      embedDialog(msg.windows);
      break;
    case "embedStarted": {
      const st = embedStreams.get(msg.id);
      if (st && !st.closed) startEmbedStream(st, msg.url);
      break;
    }
    case "embedSize":
      setEmbedSize(msg.id, msg.w, msg.h);
      break;
    case "embedDirectFailed": {
      directItems.delete(msg.id);
      directRects.delete(msg.id);
      directClosed.delete(msg.id);
      const i = byId(msg.id);
      if (i && i.embedMode === "direct") {
        i.embedMode = "capture";
        updateDirty();
        toast("该窗口不能直接放入，已切换为实时画面" + (msg.reason ? "：" + msg.reason : ""));
        render();
      }
      break;
    }
    case "embedClosed":
      if (directItems.has(msg.id)) {
        directItems.delete(msg.id);
        directRects.delete(msg.id);
        const reason = msg.reason || "窗口已关闭";
        directClosed.set(msg.id, reason);
        const node = nodes.get(msg.id);
        if (node?.embedUI?.status) {
          node.embedUI.status.hidden = false;
          node.embedUI.status.textContent = reason;
        }
      } else closeEmbedStream(msg.id, msg.reason);
      break;
    case "embedMinimized": {
      const st = embedStreams.get(msg.id);
      if (st && !st.closed) {
        st.minimized = !!msg.minimized;
        st.node?.classList.toggle("embed-minimized", st.minimized);
        if (st.minimized) {
          st.statusEl.hidden = false;
          st.statusEl.textContent = "窗口已最小化";
        } else if (st.frames) {
          st.statusEl.hidden = true;
        }
      }
      break;
    }
    case "request":
      request(msg.action);
      break;
    case "busy":
      $("busy").textContent = msg.text;
      $("busy").hidden = !msg.text;
      break;
    case "error":
      afterSave = null;
      toast(msg.text);
      break;
    case "cancel":
      afterSave = null;
      break;
    case "toast":
      toast(msg.text);
      break;
    case "opacity":
      if (!opacitySlider.matches(":active")) opacitySlider.value = msg.level;
      opacitySlider.title = "窗口不透明度 " + msg.level + "%";
      if (msg.shortcut) toast(opacitySlider.title);
      break;
    case "max":
      maximized = msg.value;
      $("maximize").classList.toggle("restore", maximized);
      $("maximize").title = maximized ? "还原 (Ctrl+F)" : "最大化 (Ctrl+F)";
      $("maximize").setAttribute("aria-label", maximized ? "还原" : "最大化");
      break;
    case "converted":
      media.set(msg.info.id, msg.info);
      edit(() => {
        for (const i of items)
          if (i.asset === msg.old) {
            i.asset = msg.info.id;
            i.name = msg.info.name;
          }
      });
      break;
    case "convertFormats":
      if (single()?.asset === msg.asset) convertFormatDialog(msg);
      break;
    case "layout": {
      if (!msg.fit) {
        edit(() => (items = msg.items));
        break;
      }
      const arranged = new Set(msg.arranged);
      if (!arranged.size) break;
      const positions = new Map(msg.items.map((i) => [i.id, i]));
      const targets = items.filter((i) => arranged.has(i.id));
      edit(() => {
        for (const item of targets) {
          if (isFrame(item)) continue;
          const position = positions.get(item.id);
          item.x = position.x;
          item.y = position.y;
        }
      }, arranged);
      // Include the titles of complete groups in the view only, never in packing.
      fit([
        ...targets,
        ...items.filter(
          (f) =>
            hasMembers(f) && !arranged.has(f.id) && f.memberIds.every((id) => arranged.has(id)),
        ),
      ]);
      break;
    }
    case "loaded":
      reset();
      msg.assets.forEach((a) => media.set(a.id, a));
      items = framesFirst(msg.items);
      stackOrder = Array.isArray(msg.layerOrder) ? msg.layerOrder : [];
      if (msg.pur) preparePurNotes(items);
      restoreFrameMembers();
      // Recompute saved frames created with older padding rules before the first render.
      for (const [frame, members] of linkedFrames(new Set(items.map((i) => i.id)))) {
        fitFrame(frame, members);
      }
      uid = items.reduce(
        (max, i) => Math.max(max, i.id, i.group || 0, ...(i.innerGroups || [])),
        0,
      );
      cam = msg.camera;
      saved = msg.pur ? "" : JSON.stringify(items);
      dirty = msg.pur;
      if (msg.pur) fit();
      render();
      if (msg.pur) {
        toast(
          "已导入 " +
            items.length +
            " 项" +
            (msg.skipped ? "，跳过 " + msg.skipped + " 个其他对象" : "") +
            " · 请另存为新场景",
        );
      }
      break;
    case "saved":
      saved = JSON.stringify(items);
      updateDirty();
      toast("场景已保存");
      {
        const next = afterSave;
        afterSave = null;
        next?.();
      }
      break;
  }
};

function settings() {
  const box = el("div");
  for (const [key, title] of [
    ["mute", "导入视频时静音"],
    ["loop", "循环播放新视频和 GIF"],
    ["light", "浅色主题"],
    ["snap", "吸附到网格"],
  ]) {
    const label = el("label"),
      toggle = el("input");
    label.textContent = title;
    toggle.type = "checkbox";
    toggle.checked = prefs[key];
    toggle.onchange = () => {
      prefs[key] = toggle.checked;
      preferences();
    };
    label.append(toggle);
    box.append(label);
  }
  dialog("设置", box, [["完成"]]);
}
function layers() {
  const box = el("div");
  for (const i of [...stackSequence()].reverse().map(byId).filter(Boolean)) {
    const b = button(i.text || i.name || media.get(i.asset)?.name || "绘制", () => {
      modal.close();
      setSelection([i]);
      fit([i]);
    });
    box.append(b);
  }
  dialog("图层", box, [["关闭"]]);
}
const commands = {
  help: ["帮助", "Ctrl+H"],
  layers: ["图层", "Ctrl+J"],
  settings: ["设置", "Ctrl+U"],
  undo: ["撤销", "Ctrl+Z"],
  redo: ["恢复", "Ctrl+Shift+Z"],
  copy: ["复制", "Ctrl+C"],
  paste: ["粘贴", "Ctrl+V"],
  cut: ["剪切", "Ctrl+X"],
  duplicate: ["创建副本", "Ctrl+D"],
  note: ["注释", "Ctrl+N"],
  files: ["添加文件…", "Ctrl+O"],
  embed: ["嵌入应用窗口…", "Ctrl+Shift+W"],
  link: ["网页链接…", "Ctrl+Shift+K"],
  text: ["文字说明…", "Ctrl+Shift+N"],
  extract: ["另存附件…"],
  editCard: ["编辑内容…"],
  openWeb: ["打开网页"],
  embedCapture: ["改用实时画面", "Ctrl+Alt+C"],
  embedDirect: ["改为直接放入窗口", "Ctrl+Alt+D"],
  draw: ["绘制", "Ctrl+Shift+D"],
  delete: ["删除", "Delete"],
  onTop: ["总在最前", "Ctrl+Shift+A"],
  pass: ["鼠标穿透", "Ctrl+T"],
  moreOpacity: ["增加不透明度", "Ctrl+Shift++"],
  lessOpacity: ["降低不透明度", "Ctrl+Shift+-"],
  fitWindow: ["调整窗口至所选项", "Ctrl+Shift+R"],
  onBottom: ["总在最后", "Ctrl+Shift+B"],
  maximize: ["最大化", "Ctrl+F"],
  minimize: ["最小化", "Ctrl+M"],
  lockWindow: ["锁定窗口", "Ctrl+W"],
  newWindow: ["新窗口", "Ctrl+Alt+Shift+N"],
  fit: ["聚焦画布", "Ctrl+Space"],
  focus: ["聚焦图像", "Space"],
  zoomReset: ["重置相机缩放", "Ctrl+0"],
  resetCam: ["重置相机"],
  lockCanvas: ["锁定画布", "Ctrl+R"],
  grayAll: ["灰度", "Ctrl+Alt+G"],
  grid: ["切换网格", "G"],
  gridOff: ["无"],
  gridLines: ["线条"],
  gridDots: ["点"],
  snap: ["吸附到网格"],
  all: ["全选", "Ctrl+A"],
  group: ["编组", "Ctrl+G"],
  ungroup: ["取消编组", "Ctrl+Shift+G"],
  flipX: ["水平翻转", "Alt+Shift+H"],
  flipY: ["垂直翻转", "Alt+Shift+V"],
  gray: ["灰度", "Alt+G"],
  pixel: ["切换双线性采样", "Alt+T"],
  lock: ["切换锁定", "Alt+L"],
  front: ["置于顶层", "↑"],
  back: ["置于底层", "↓"],
  reset: ["重置变换", "Ctrl+Shift+T"],
  uncrop: ["重置裁剪", "Ctrl+Shift+C"],
  pack: ["最优排列", "Ctrl+P"],
  byName: ["按名称排列", "Ctrl+Alt+N"],
  byOrder: ["按顺序排列", "Ctrl+Alt+O"],
  left: ["左对齐", "Ctrl+←"],
  right: ["右对齐", "Ctrl+→"],
  top: ["顶部对齐", "Ctrl+↑"],
  bottom: ["底部对齐", "Ctrl+↓"],
  stack: ["堆叠", "Ctrl+Alt+S"],
  width: ["统一宽度", "Ctrl+Alt+→"],
  height: ["统一高度", "Ctrl+Alt+←"],
  size: ["统一尺寸", "Ctrl+Alt+↑"],
  area: ["统一面积"],
  resetAspect: ["重置图像比例"],
  save: ["保存", "Ctrl+S"],
  as: ["另存为…", "Ctrl+Shift+S"],
  export: ["导出场景…", "Ctrl+E"],
  exportSelected: ["导出所选项…", "Ctrl+Shift+E"],
  open: ["打开…", "Ctrl+L"],
  images: ["打开图像…", "Ctrl+I"],
  last: ["打开最近场景", "Ctrl+Shift+L"],
  new: ["新场景", "Ctrl+K"],
  exit: ["关闭", "Ctrl+Q"],
  previous: ["聚焦上一张", "←"],
  next: ["聚焦下一张", "→"],
  play: ["播放 / 暂停", "K"],
  prevFrame: ["上一帧", ","],
  nextFrame: ["下一帧", "."],
  mute: ["静音", "M"],
  loop: ["循环播放"],
  backward: ["后退 5 秒", "J"],
  forward: ["前进 5 秒", "L"],
  convert: ["用 FFmpeg 转换格式…"],
  animate: ["播放 / 暂停 GIF"],
  palette: ["命令面板", "Ctrl+Shift+P"],
};
function palette() {
  const box = el("div"),
    search = el("input"),
    results = el("div");
  search.type = "text";
  search.placeholder = "搜索命令";
  search.oninput = () => {
    results.replaceChildren();
    for (const [key, [title, shortcut]] of Object.entries(commands)) {
      if (!title.includes(search.value) || disabled(key)) continue;
      const b = button(title, () => {
          modal.close();
          action(key);
        }),
        hint = el("span");
      hint.textContent = shortcut || "";
      b.append(hint);
      results.append(b);
    }
  };
  search.onkeydown = (e) => {
    if (e.key === "Enter") results.firstElementChild?.click();
  };
  search.oninput();
  box.append(search, results);
  dialog("命令面板", box, [["关闭"]]);
  search.focus();
}
function disabled(k, extractAsset = single()?.asset) {
  if (["undo", "redo", "last"].includes(k))
    return !(k === "undo" ? undo : k === "redo" ? redo : recent).length;
  if (["layers", "all", "fit", "export", "new", "pack", "byName", "byOrder"].includes(k))
    return !items.length;
  if (
    [
      "copy",
      "cut",
      "delete",
      "duplicate",
      "group",
      "ungroup",
      "flipX",
      "flipY",
      "gray",
      "pixel",
      "lock",
      "front",
      "back",
      "reset",
      "uncrop",
      "exportSelected",
    ].includes(k)
  )
    return !selection.size;
  if (k === "mute") return !video(single());
  if (["play", "prevFrame", "nextFrame", "loop", "forward", "backward"].includes(k)) return !player;
  if (k === "animate") return !gif(single());
  if (k === "convert") return !single()?.asset || media.get(single().asset)?.attachment;
  if (k === "extract") return !extractAsset;
  if (k === "editCard") return !["text", "link"].includes(single()?.type);
  if (k === "openWeb") return single()?.type !== "link";
  if (k === "embedCapture" || k === "embedDirect") return single()?.type !== "embed";
  if (k === "resetAspect") return !movable().some(canResetAspect);
  return false;
}
function action(k, position = mouse, extractAsset = single()?.asset) {
  closeMenus();
  if (pending) {
    toast("正在读取媒体，请稍候");
    return;
  }
  if (disabled(k, extractAsset) || !$("busy").hidden) return;
  const one = single(),
    list = movable();
  switch (k) {
    case "files":
      send(k, { position });
      break;
    case "extract":
      send(k, { asset: extractAsset });
      break;
    case "link":
    case "text":
      editCard(k, position);
      break;
    case "editCard":
      activateCard(one);
      break;
    case "openWeb":
      send(k, { url: one.url });
      break;
    case "embedCapture":
    case "embedDirect": {
      if (!one || one.type !== "embed") break;
      const next = k === "embedDirect" ? "direct" : "capture";
      if (next === "direct") {
        if (one.embedMode === "direct") break;
        stopEmbedStream(one.id);
        directClosed.delete(one.id);
      } else {
        if (one.embedMode !== "direct") break;
        directItems.delete(one.id);
        directRects.delete(one.id);
        directClosed.delete(one.id);
        send("embedDirectStop", { id: one.id });
      }
      one.embedMode = next;
      updateDirty();
      render();
      break;
    }
    case "embed":
      embedAnchor = position;
      send("embedList");
      break;
    case "open":
    case "images":
    case "newWindow":
    case "pass":
    case "minimize":
      send(k);
      break;
    case "maximize":
      if (!windowLock) send(k);
      break;
    case "moreOpacity":
    case "lessOpacity":
      send("opacity", { increase: k === "moreOpacity" });
      break;
    case "fitWindow": {
      if (windowLock || !selection.size) break;
      const b = bounds(chosen().map(displayRect));
      cam = [b.x, b.y, cam[2]];
      view();
      send("fitWindow", { width: b.w * cam[2] + 16, height: b.h * cam[2] + 16 });
      break;
    }
    case "exit":
    case "new":
      request(k);
      break;
    case "save":
    case "as":
      save(k === "as");
      break;
    case "export":
    case "exportSelected":
      pngData(structuredClone(k === "export" ? items : chosen()), 8192)
        .then((data) => send("export", { data }))
        .catch(() => toast("导出时无法读取高清图像"));
      break;
    case "last":
      send("recent", { index: 0 });
      break;
    case "layers":
      layers();
      break;
    case "settings":
      settings();
      break;
    case "palette":
      palette();
      break;
    case "help":
      dialog(
        "帮助",
        "Ctrl + O 添加任意文件，保存场景时一并打包。\n右键图片、视频、GIF 或文件卡片，选择「另存附件」保存原文件。\n双击附件卡片也可另存。单独拖入场景文件会打开场景。\nCtrl + V 粘贴网址或文字，双击卡片可编辑。\nCtrl + Shift + K 添加网页链接，右键链接可打开网页。\nCtrl + Shift + N 添加文字说明。\nCtrl + Shift + W 打开「嵌入应用窗口…」；选中嵌入卡片后，Ctrl + Alt + D 改为直接放入窗口，Ctrl + Alt + C 改用实时画面。\n直接嵌入的原生窗口与卡片边界完全贴合；打开菜单时嵌入应用保持可见，仅在菜单覆盖处裁切。\n\n" +
          "鼠标移到窗口顶部，可调透明度、置顶、最小化、最大化或关闭。\n右键打开菜单，按住右键拖动窗口。\n中键或 Alt + 左键平移，滚轮缩放。\n左键框选，双击图像或按空格聚焦，Ctrl + 空格查看全图。\nCtrl + N 添加底层注释框，自动框住所选内容。\n拖动标题可整组移动，双击标题或选中后按 Enter 改名。\nCtrl + 中键拖入注释框可加入分组，拖到框外可移出。按 Esc 取消。\n排列时先排组内素材，再按组排列，注释框自动调整大小。\nCtrl + 拖动旋转，Ctrl + Alt + 拖动缩放。\n按住 Ctrl 拖动四角手柄可非等比缩放（鼠标需在手柄上；卡片内部仍是旋转）。\n图像 → 尺寸 → 重置图像比例可多选恢复源图宽高比（保持中心与面积）。\n按住 C 拖动裁剪，Ctrl + Shift + C 还原。\n\n拖入 GIF 或视频，单击素材显示下方播放条。\n点击播放条右端的倍速，选择视频或 GIF 的播放速度。\nK 播放或暂停，逗号键上一帧，句号键下一帧。\nJ / L 快退或快进 5 秒，M 切换视频静音。\n放大停下后，画面内可见的 GIF（最多同时 4 个；超出时优先选中的、鼠标下的和靠近中心的）都切回原图，其余保持低清代理。\n小图或画面外的视频使用 480 宽低清代理，放大后可见的视频和选中的视频切回原文件高清（视频代理需要 FFmpeg，不可用时自动用原文件）。\n右键图像或视频选择「用 FFmpeg 转换格式…」，选择目标格式并确认后开始转换。\nCtrl + Shift + P 搜索命令。",
        [["关闭"]],
      );
      break;
    case "undo":
      history(undo, redo);
      break;
    case "redo":
      history(redo, undo);
      break;
    case "copy":
    case "cut":
      copy(k === "cut");
      break;
    case "paste":
      if (internalClipboardOnly()) duplicate(clipboard);
      else
        pasteFiles(
          position,
          undefined,
          clipboard.length && clipboardSystem ? clipboardSeq : 0,
        );
      break;
    case "duplicate":
      duplicate(chosen());
      break;
    case "note":
      addNote(position);
      break;
    case "draw":
      draw = !draw;
      $("tools").hidden = !draw;
      if (draw) setSelection([]);
      break;
    case "all":
      setSelection(items, false);
      break;
    case "delete":
      edit(() => {
        items = items.filter((i) => !selection.has(i.id) || i.locked);
        selection.clear();
      });
      break;
    case "focus":
      focus(chosen().length ? chosen() : items);
      break;
    case "fit":
      focusMode = null;
      fit();
      break;
    case "previous":
    case "next": {
      if (!items.length) return;
      const order = stackSequence().map(byId).filter(Boolean);
      if (!order.length) return;
      const index = order.indexOf(one),
        i = order[(index + (k === "next" ? 1 : -1) + order.length) % order.length];
      setSelection([i]);
      fit([i]);
      break;
    }
    case "onTop":
    case "onBottom": {
      const target = k === "onTop" ? "top" : "bottom";
      layer = layer === target ? "" : target;
      $("pin").setAttribute("aria-pressed", String(layer === "top"));
      send("layer", { mode: layer });
      toast(layer ? commands[k][0] : "已恢复普通窗口");
      break;
    }
    case "lockWindow":
      windowLock = !windowLock;
      $("maximize").disabled = windowLock;
      toast(windowLock ? "窗口已锁定" : "已解锁窗口");
      break;
    case "lockCanvas":
      locked = !locked;
      toast(locked ? "画布已锁定" : "已解锁画布");
      break;
    case "grayAll":
      gray = !gray;
      view();
      break;
    case "zoomReset":
      cam[2] = 1;
      view();
      break;
    case "resetCam":
      cam = [0, 0, 1];
      view();
      break;
    case "grid":
    case "gridOff":
    case "gridDots":
    case "gridLines":
      grid = k === "grid" ? (grid ? 0 : 1) : ["gridOff", "gridLines", "gridDots"].indexOf(k);
      view();
      break;
    case "snap":
      prefs.snap = !prefs.snap;
      preferences();
      break;
    case "front":
    case "back":
      edit(() => {
        const others = items.filter((i) => !selection.has(i.id));
        stackOrder = [];
        items = framesFirst(k === "front" ? [...others, ...chosen()] : [...chosen(), ...others]);
      });
      break;
    case "group":
    case "ungroup":
      edit(() => {
        if (k === "group" && list[0]?.group && list.every((i) => i.group === list[0].group)) return;
        const id = k === "group" ? ++uid : 0;
        for (const i of list) {
          if (id) {
            if (i.group) (i.innerGroups ??= []).push(i.group);
            i.group = id;
          } else {
            i.group = i.innerGroups?.pop() || 0;
            if (!i.innerGroups?.length) delete i.innerGroups;
          }
        }
      });
      break;
    case "lock":
      edit(() => chosen().forEach((i) => (i.locked = !i.locked)));
      break;
    case "reset":
      edit(() =>
        list.forEach((i) =>
          Object.assign(i, {
            angle: 0,
            flipX: false,
            flipY: false,
            opacity: 1,
            w: i.baseW || i.w,
            h: i.baseH || i.h,
          }),
        ),
      );
      break;
    case "uncrop":
      edit(() => list.forEach((i) => delete i.crop));
      break;
    case "gray":
    case "pixel":
      edit(() => list.forEach((i) => (i[k] = !i[k])));
      break;
    case "flipX":
    case "flipY":
      edit(() => list.filter((i) => !hasMembers(i)).forEach((i) => (i[k] = !i[k])));
      break;
    case "pack":
    case "byName":
    case "byOrder":
    case "top":
    case "bottom":
    case "left":
    case "right":
    case "stack":
    case "width":
    case "height":
    case "size":
    case "area": {
      const targets = chosen();
      const arrange = ["pack", "byName", "byOrder"].includes(k);
      let selected = [...selection];
      if (!arrange && targets.length && targets.every(isFrame)) {
        selected = targets.flatMap((frame) => frame.memberIds);
        if (!selected.length) break; // An empty selection tells Rust to lay out the entire board.
      }
      send("layout", {
        items,
        selected,
        action: k,
        fit: arrange,
      });
      break;
    }
    case "resetAspect": {
      let count = 0;
      edit(() => {
        for (const item of list) {
          if (!canResetAspect(item)) continue;
          // Keep the card's area and center; only restore the source aspect.
          const ratio = sourceAspect(item);
          if (!(ratio > 0)) continue;
          const area = item.w * item.h;
          const w = Math.sqrt(area * ratio);
          const h = area / w;
          if (Math.abs(w - item.w) < 0.01 && Math.abs(h - item.h) < 0.01) continue;
          item.w = w;
          item.h = h;
          count++;
        }
      });
      toast(count ? `已重置 ${count} 项图像比例` : "所选图像已是源图比例");
      break;
    }
    case "prevFrame":
    case "nextFrame":
      frameStep(k === "prevFrame" ? -1 : 1);
      break;
    case "animate":
    case "play":
      togglePlay();
      break;
    case "mute":
      $("sound").click();
      break;
    case "loop":
      changePlayback("loop", !player.loop);
      break;
    case "backward":
      step(-5);
      break;
    case "forward":
      step(5);
      break;
    case "convert":
      send("convertFormats", { asset: one.asset });
      break;
  }
}
$("tools").lastElementChild.onclick = () => action("draw");
function closeMenus() {
  closeRates();
  $("menus").replaceChildren();
  syncDirectRects();
}
function menu(pos, extractAsset = single()?.asset) {
  const root = [
    "help",
    "layers",
    "settings",
    null,
    "undo",
    "redo",
    null,
    "copy",
    "paste",
    ["添加", ["files", "embed", "link", "text"]],
    "note",
    "draw",
    null,
    ["模式", ["pass", "onTop", "onBottom", "moreOpacity", "lessOpacity"]],
    ["窗口", ["maximize", "minimize", "fitWindow", "lockWindow", "newWindow"]],
    [
      "画布",
      [
        ["网格", ["gridOff", "gridLines", "gridDots", null, "snap"]],
        "fit",
        "resetCam",
        "zoomReset",
        "lockCanvas",
        "grayAll",
      ],
    ],
    [
      "图像",
      [
        "all",
        [
          "选择",
          [
            "uncrop",
            "reset",
            "pixel",
            "gray",
            "lock",
            "group",
            "ungroup",
            "flipX",
            "flipY",
            "front",
            "back",
            "duplicate",
            "cut",
            "delete",
          ],
        ],
        ["排列", ["pack", "byName", "byOrder"]],
        ["对齐", ["left", "right", "top", "bottom", "stack"]],
        ["尺寸", ["height", "width", "size", "area", null, "resetAspect"]],
        "animate",
        "convert",
      ],
    ],
    null,
    ["保存", ["save", "as", null, "export", "exportSelected", "extract"]],
    ["打开", ["open", "last", null, "images"]],
    "new",
    null,
    "exit",
  ];
  if (single()?.type === "embed")
    root.splice(9, 0, single().embedMode === "direct" ? "embedCapture" : "embedDirect");
  if (extractAsset) {
    root.splice(9, 0, "extract");
    const file = media.get(extractAsset);
    if (single()?.asset === extractAsset && (file?.failed || (file?.movie && file.still)))
      root.splice(10, 0, "convert");
  }
  if (single()?.type === "text") root.splice(9, 0, "editCard");
  if (single()?.type === "link") root.splice(9, 0, "openWeb", "editCard");
  if (player) {
    const playback = ["play", "prevFrame", "nextFrame", "loop", "backward", "forward"];
    if (video(single())) playback.push("mute", "convert");
    root.splice(10, 0, [gif(single()) ? "GIF" : "视频", playback]);
  }
  const menus = $("menus");
  closeMenus();
  const checked = {
    onTop: layer === "top",
    onBottom: layer === "bottom",
    gridOff: !grid,
    gridLines: grid === 1,
    gridDots: grid === 2,
    snap: prefs.snap,
    lockCanvas: locked,
    lockWindow: windowLock,
    draw,
    grayAll: gray,
    loop: player?.loop,
    mute: player?.muted,
  };
  function show(entries, [x, y], level, parent) {
    while (menus.children.length > level) menus.lastChild.remove();
    const m = el("div");
    m.className = "menu";
    for (const key of entries) {
      if (!key) {
        m.append(el("hr"));
        continue;
      }
      const sub = Array.isArray(key),
        [label, hint] = sub ? [key[0], "›"] : commands[key];
      const b = button(label, () => (sub ? expand() : action(key, pos, extractAsset))),
        s = el("span");
      s.textContent = (checked[key] ? "✓  " : "") + (hint || "");
      b.append(s);
      b.disabled = !sub && disabled(key, extractAsset);
      function expand() {
        while (menus.children.length > level + 1) menus.lastChild.remove();
        for (const child of m.children) child.classList.remove("active");
        if (!sub) return;
        b.classList.add("active");
        const rect = b.getBoundingClientRect();
        show(key[1], [rect.right + 3, rect.top - 6], level + 1, m);
      }
      b.onmouseenter = expand;
      m.append(b);
    }
    menus.append(m);
    if (parent && x + m.offsetWidth > innerWidth) x = parent.offsetLeft - m.offsetWidth;
    m.style.left = clamp(x, 2, innerWidth - m.offsetWidth - 2) + "px";
    m.style.top = clamp(y, 2, innerHeight - m.offsetHeight - 2) + "px";
    syncDirectRects();
  }
  show(root, pos, 0);
  syncDirectRects();
}
const keymap = new Map(
  Object.entries(commands)
    .filter(([k, v]) => v[1])
    .map(([k, v]) => [v[1].toLowerCase(), k]),
);
document.onkeydown = (e) => {
  if (modal.open || !$("busy").hidden) return;
  const key = e.key.toLowerCase();
  if (e.key === "Escape") {
    if (ratesOpen()) {
      closeRates();
      $("speed").focus({ preventScroll: true });
    } else if (gesture) endGesture(true);
    else if ($("menus").children.length) closeMenus();
    else if (draw) action("draw");
    else setSelection([]);
    return;
  }
  if (gesture) return;
  if (e.target.closest?.("#speedControl") && (key === "enter" || key === " ")) return;
  keys.add(key);
  if (e.ctrlKey && e.shiftKey && ["+", "=", "-", "_"].includes(key)) {
    e.preventDefault();
    action(["+", "="].includes(key) ? "moreOpacity" : "lessOpacity");
    return;
  }
  if (e.ctrlKey && ["+", "=", "-"].includes(key)) {
    e.preventDefault();
    zoom([innerWidth / 2, innerHeight / 2], key === "-" ? 1 / 1.2 : 1.2);
    return;
  }
  if (e.altKey && ["1", "2"].includes(key)) {
    prefs.light = key === "2";
    preferences();
    return;
  }
  if (key === "enter" && single()?.type === "note") {
    editNote(single());
    return;
  }
  if (key === "enter" && isCard(single())) {
    e.preventDefault();
    activateCard(single());
    return;
  }
  const name =
    { arrowleft: "←", arrowright: "→", arrowup: "↑", arrowdown: "↓", " ": "space" }[key] || key;
  const combo =
    (e.ctrlKey ? "ctrl+" : "") + (e.altKey ? "alt+" : "") + (e.shiftKey ? "shift+" : "") + name;
  if (combo === "ctrl+v") return;
  const k =
    !e.ctrlKey && !e.altKey && !e.shiftKey && e.code === "Comma"
      ? "prevFrame"
      : !e.ctrlKey && !e.altKey && !e.shiftKey && e.code === "Period"
        ? "nextFrame"
        : keymap.get(combo);
  if (k) {
    e.preventDefault();
    if (
      !e.repeat ||
      ["next", "previous", "backward", "forward", "prevFrame", "nextFrame"].includes(k)
    )
      action(k);
  }
};
document.onkeyup = (e) => keys.delete(e.key.toLowerCase());
render();
send("ready");
