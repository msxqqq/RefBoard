"use strict";
const $ = (id) => document.getElementById(id),
  el = (tag) => document.createElement(tag);
const send = (kind, data = {}) => window.ipc.postMessage(JSON.stringify({ kind, ...data }));
const clamp = (v, min, max) => Math.max(min, Math.min(max, v));
const movies = new Set("mp4 m4v webm mov mkv avi wmv flv ogv".split(" "));
const media = new Map(),
  nodes = new Map();
const world = $("world"),
  panel = $("player"),
  modal = $("modal");
let items = [],
  selection = new Set(),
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
  player = null;
let mouse = [innerWidth / 2, innerHeight / 2],
  keys = new Set(),
  clipboard = [],
  toastTimer,
  recent = [],
  pending = 0;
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
  $("modal").querySelector("h3").textContent = title;
  $("content").replaceChildren(body);
  $("modal")
    .querySelector("footer")
    .replaceChildren(
      ...buttons.map(([label, action], index) => {
        const b = button(label, () => {
          modal.close();
          action?.();
        });
        if (index === buttons.length - 1) b.className = "primary";
        return b;
      }),
    );
  modal.showModal();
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
const video = (i) => movies.has(media.get(i?.asset)?.ext);
const gif = (i) => media.get(i?.asset)?.ext === "gif";
const src = (i) => "/media/" + i.asset;
const toWorld = ([x, y]) => [
  (x - innerWidth / 2) / cam[2] + cam[0],
  (y - innerHeight / 2) / cam[2] + cam[1],
];
const screen = ([x, y]) => [
  (x - cam[0]) * cam[2] + innerWidth / 2,
  (y - cam[1]) * cam[2] + innerHeight / 2,
];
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
function fit(list = items) {
  if (!list.length) return;
  const b = bounds(list);
  const controls = list.length === 1 && (video(list[0]) || gif(list[0]));
  cam = [
    b.x,
    b.y,
    clamp(Math.min((innerWidth - 44) / b.w, (innerHeight - (controls ? 108 : 52)) / b.h), 0.001, 500),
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
  const [x, y] = toWorld(pos);
  cam[2] = clamp(cam[2] * factor, 0.001, 500);
  const [u, v] = toWorld(pos);
  cam[0] += x - u;
  cam[1] += y - v;
  focusMode = null;
  view();
}
function view() {
  const z = cam[2],
    [x, y] = screen([0, 0]);
  world.style.transform = "translate(" + x + "px," + y + "px) scale(" + z + ")";
  world.style.setProperty("--inv", 1 / z);
  world.style.filter = gray ? "grayscale(1)" : "";
  document.body.style.backgroundImage = [
    "none",
    "linear-gradient(var(--grid) 1px,transparent 1px),linear-gradient(90deg,var(--grid) 1px,transparent 1px)",
    "radial-gradient(var(--line) 1px,transparent 1px)",
  ][grid];
  let step = 50 * z;
  while (step < 12) step *= 5;
  while (step > 160) step /= 5;
  document.body.style.backgroundSize = step + "px " + step + "px";
  document.body.style.backgroundPosition = x + "px " + y + "px";
  positionPlayer();
}
function updateDirty() {
  const value = JSON.stringify(items) !== saved;
  if (dirty !== value) {
    dirty = value;
    send("dirty", { value });
  }
}
function snapshot() {
  return { items: structuredClone(items), ids: [...selection] };
}
function record(before) {
  if (JSON.stringify(before.items) === JSON.stringify(items)) return;
  undo.push(before);
  if (undo.length > 80) undo.shift();
  redo = [];
  updateDirty();
}
function edit(fn) {
  const before = snapshot();
  fn();
  record(before);
  render();
}
function history(from, to) {
  if (!from.length) return;
  to.push(snapshot());
  const old = from.pop();
  items = old.items;
  selection = new Set(old.ids);
  render();
  updateDirty();
}
function setSelection(list) {
  const groups = new Set(list.map((i) => i.group).filter(Boolean));
  selection = new Set(list.map((i) => i.id));
  for (const i of items) if (groups.has(i.group)) selection.add(i.id);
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
function makeNode(i) {
  const node = el("div");
  node.className = "item";
  node.dataset.id = i.id;
  node.dataset.asset = i.asset;
  let content;
  if (i.type === "note") {
    content = el("div");
    content.className = "note";
  } else if (i.type === "ink") {
    content = el("canvas");
    content.className = "drawing";
    drawStroke(content, i);
  } else {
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
        mark.hidden = !node.playback.paused;
        if (player === node.playback) syncPlayer();
      };
      if (isGif) {
        content.className = "animation";
        const autoplay = i.animate ?? media.get(i.asset).size <= 8000000;
        node.playback = new GifPlayer(content, src(i), i, autoplay, prefs.loop, changed);
        mark.hidden = autoplay;
      } else {
        node.playback = content;
        content.onplay = content.onpause = content.onended = changed;
      }
    }
    if (isVideo) {
      content.playsInline = true;
      content.preload = "metadata";
      content.muted = i.muted ?? prefs.mute;
      content.loop = i.loop ?? prefs.loop;
      content.playbackRate = i.rate || 1;
      content.onloadedmetadata = () => {
        if (i.time > 0) content.currentTime = Math.min(i.time, content.duration);
        if (player === content) syncPlayer();
      };
      content.ontimeupdate = content.onseeked = () => {
        if (player === content) syncPlayer();
      };
      if (content.requestVideoFrameCallback) {
        const onFrame = (_now, metadata) => {
          if (!node.isConnected) return;
          if (player === content && !content.paused) syncPlayer(metadata.mediaTime);
          content.requestVideoFrameCallback(onFrame);
        };
        content.requestVideoFrameCallback(onFrame);
      }
    }
    content.onerror = () => {
      if (!node.isConnected || node.querySelector(".failure")) return;
      const fix = button("无法解码 · 用 FFmpeg 转换", () => send("convert", { asset: i.asset }));
      fix.className = "failure";
      node.append(fix);
    };
    if (!isGif) content.src = src(i);
  }
  node.prepend(content);
  for (const dir of ["nw", "ne", "se", "sw"]) {
    const handle = el("i");
    handle.className = "handle " + dir;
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
    transform: "rotate(" + i.angle + "rad)",
  });
  const c = node.firstElementChild;
  c.style.transform = "scale(" + (i.flipX ? -1 : 1) + "," + (i.flipY ? -1 : 1) + ")";
  c.style.filter = i.gray ? "grayscale(1)" : "";
  c.style.opacity = i.opacity ?? 1;
  c.style.imageRendering = i.pixel ? "pixelated" : "auto";
  c.style.clipPath = i.crop ? "inset(" + i.crop.map((x) => x * 100 + "%").join(" ") + ")" : "";
  if (i.type === "note") {
    c.textContent = i.text;
    c.style.color = i.color || "var(--text)";
    c.style.fontSize = (i.w / i.baseW) * 22 + "px";
  }
}
function render() {
  $("home").hidden = !!items.length;
  const current = new Map(items.map((i) => [i.id, i]));
  for (const [id, node] of nodes) {
    const i = current.get(id);
    if (!i || Number(node.dataset.asset) !== i.asset) {
      if (node.playback instanceof GifPlayer) node.playback.dispose();
      else node.playback?.pause();
      node.remove();
      nodes.delete(id);
    }
  }
  items.forEach((i, index) => {
    const node = nodes.get(i.id) || makeNode(i);
    node.style.zIndex = index + 1;
    node.classList.toggle("selected", selection.has(i.id));
    node.classList.toggle("locked", !!i.locked);
    place(i, node);
  });
  const nextPlayer = nodes.get(single()?.id)?.playback || null;
  if (player !== nextPlayer) {
    if (player instanceof GifPlayer) {
      player.selected = false;
      player.releaseIfIdle();
    }
    player = nextPlayer;
    if (player) {
      const selected = player;
      if (player instanceof GifPlayer) player.selected = true;
      prepareFrames(selected, media.get(single().asset))
        .then(() => {
          if (selected === player) syncPlayer();
        })
        .catch((error) => {
          if (selected === player) toast(error.message);
        });
    }
  }
  syncPlayer();
  view();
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
      w: movies.has(a.ext) ? 640 : 400,
      h: 360,
      angle: 0,
      name: a.name,
    };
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
        const c = nodes.get(i.id).firstElementChild;
        let done = false;
        const finish = () => {
          if (done) return;
          done = true;
          clearTimeout(timer);
          const w = c.videoWidth || c.naturalWidth || (gif(i) && c.width),
            h = c.videoHeight || c.naturalHeight || (gif(i) && c.height);
          if (w && h) {
            i.w = w;
            i.h = h;
          }
          i.baseW = i.w;
          i.baseH = i.h;
          resolve();
        };
        const timer = setTimeout(finish, 6000);
        c.addEventListener(video(i) ? "loadedmetadata" : "load", finish, { once: true });
        c.addEventListener("error", finish, { once: true });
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
  $("loop").classList.toggle("active", player.loop);
  $("speed").textContent = player.playbackRate + "×";
}
function positionPlayer() {
  if (!player || !single()) return;
  const b = bounds([single()]),
    [x, y] = screen([b.x, b.b]);
  panel.style.left = clamp(x - panel.offsetWidth / 2, 5, innerWidth - panel.offsetWidth - 5) + "px";
  panel.style.top = clamp(y + 8, 5, innerHeight - 43) + "px";
}
function togglePlay(v = player) {
  if (!v) return;
  if (v.paused) v.play().catch(() => toast("媒体无法播放，可右键选择转换格式"));
  else v.pause();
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
$("loop").onclick = () => changePlayback("loop", !player.loop);
$("speed").onclick = () => {
  const rates = [0.25, 0.5, 0.75, 1, 1.25, 1.5, 2];
  changePlayback("playbackRate", rates[(rates.indexOf(player.playbackRate) + 1) % rates.length]);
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
  return (y < d ? "n" : y > innerHeight - d ? "s" : "") + (x < d ? "w" : x > innerWidth - d ? "e" : "");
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
  zoom(point(e), Math.exp(-clamp(e.deltaY, -300, 300) * 0.0017));
};
document.onpointerdown = (e) => {
  if (modal.open || !$("busy").hidden || e.target.closest(ui)) return;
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
  e.target.setPointerCapture(e.pointerId);
  const before = snapshot();
  let i = byId(Number(e.target.closest(".item")?.dataset.id)),
    mode;
  if (e.target === titlebar && e.button === 0) mode = "titleMove";
  else if (e.button === 2) mode = "right";
  else if (e.button === 1 || locked || (e.altKey && !e.ctrlKey && !e.shiftKey)) mode = "pan";
  else if (draw) mode = "ink";
  else if (keys.has("z")) mode = "zoom";
  else if (!i) mode = "box";
  else {
    if (!selection.has(i.id)) setSelection(e.shiftKey ? [...chosen(), i] : [i]);
    mode = e.target.classList.contains("handle")
      ? "handle"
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
  const base = movable(),
    b = base.length ? bounds(base) : { x: 0, y: 0 };
  const pivot = mode === "handle" ? [2 * b.x - x, 2 * b.y - y] : [b.x, b.y];
  gesture = {
    mode,
    start,
    x,
    y,
    sx: e.screenX,
    sy: e.screenY,
    cam: [...cam],
    before,
    base: structuredClone(base),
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
  const c = Math.cos(i.angle),
    s = Math.sin(i.angle);
  const ac = Math.abs(c),
    as = Math.abs(s);
  let w = i.w / 2,
    h = i.h / 2,
    dx = cx - i.x,
    dy = cy - i.y;
  if (i.crop) {
    const [top, right, bottom, left] = i.crop;
    const ox = (left - right) * w * (i.flipX ? -1 : 1);
    const oy = (top - bottom) * h * (i.flipY ? -1 : 1);
    dx -= c * ox - s * oy;
    dy -= s * ox + c * oy;
    w *= 1 - left - right;
    h *= 1 - top - bottom;
  }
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
    titlebar.classList.toggle(
      "visible",
      (mouse[1] <= 32 && !$("menus").children.length && !modal.open) || opacitySlider.matches(":active"),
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
  let dx = mouse[0] - g.start[0],
    dy = mouse[1] - g.start[1];
  if (!g.moved && Math.hypot(dx, dy) < 3) return;
  g.moved = true;
  const z = g.cam[2];
  if (g.mode === "titleMove" || (g.mode === "right" && !maximized)) {
    if (!windowLock && !maximized) send("shiftWindow", { x: e.screenX - g.sx, y: e.screenY - g.sy });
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
  const [cx, cy] = g.pivot;
  for (const old of g.base) {
    const i = byId(old.id);
    if (!i) continue;
    switch (g.mode) {
      case "move":
        i.x = old.x + dx / z;
        i.y = old.y + dy / z;
        if (prefs.snap) {
          i.x = Math.round(i.x / 50) * 50;
          i.y = Math.round(i.y / 50) * 50;
        }
        break;
      case "rotate": {
        let a = Math.atan2(y - cy, x - cx) - Math.atan2(g.y - cy, g.x - cx);
        if (e.shiftKey) a = (Math.round((a * 12) / Math.PI) * Math.PI) / 12;
        i.angle = old.angle + a;
        i.x = cx + (old.x - cx) * Math.cos(a) - (old.y - cy) * Math.sin(a);
        i.y = cy + (old.x - cx) * Math.sin(a) + (old.y - cy) * Math.cos(a);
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
        i.flipX = !!old.flipX !== Math.abs(dx) > Math.abs(dy);
        i.flipY = !!old.flipY !== Math.abs(dy) >= Math.abs(dx);
        break;
      case "crop": {
        const [x0, y0] = localPoint(old, g.x, g.y),
          [x1, y1] = localPoint(old, x, y);
        if (Math.abs(x0 - x1) > 0.01 && Math.abs(y0 - y1) > 0.01)
          i.crop = [Math.min(y0, y1), 1 - Math.max(x0, x1), 1 - Math.max(y0, y1), Math.min(x0, x1)];
        break;
      }
    }
    place(i, nodes.get(i.id));
  }
  positionPlayer();
};
function endGesture(cancel = false) {
  const g = gesture;
  if (!g) return;
  gesture = null;
  $("marquee").hidden = true;
  $("ink").width = 1;
  if (g.mode === "titleMove") {
    send("endMove");
    return;
  }
  if (g.mode === "right") {
    send("endMove");
    if (!g.moved && !cancel) menu(g.start);
    return;
  }
  if (cancel) {
    items = g.before.items;
    selection = new Set(g.before.ids);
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
  record(g.before);
  render();
}
document.onpointerup = (e) => {
  // A quick release can land past the last pointermove delivered by WebView2.
  if (gesture?.mode === "box") updateMarquee(gesture, point(e));
  endGesture();
};
document.onpointercancel = () => endGesture(true);
window.onblur = () => {
  titlebar.classList.remove("visible");
  keys.clear();
  endGesture();
  closeMenus();
};
document.ondblclick = (e) => {
  if (e.target === titlebar || e.target.closest(ui) || draw) return;
  const i = byId(Number(e.target.closest(".item")?.dataset.id));
  if (i?.type === "note") note(i);
  else if (i) focus([i]);
  else if (items.length) fit();
  else send("open");
};
window.onresize = view;
function note(item) {
  const area = el("textarea");
  area.value = item?.text || "";
  area.placeholder = "输入注释";
  function apply() {
    if (!area.value.trim()) return;
    edit(() => {
      const [x, y] = toWorld(mouse),
        text = area.value,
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
      const rows = lines.reduce((n, s) => n + Math.max(1, Math.ceil((s.length * 22) / (baseW - 12))), 0);
      const i = item || { id: ++uid, asset: 0, x, y, type: "note", angle: 0 };
      const scale = item ? item.w / item.baseW : 1 / cam[2];
      Object.assign(i, { text, baseW, w: baseW * scale, h: (rows * 29 + 14) * scale });
      if (!item) items.push(i);
      selection = new Set([i.id]);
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
function copy(cut = false) {
  clipboard = structuredClone(chosen());
  if (!clipboard.length) return;
  const text = "RefBoard:" + Date.now();
  clipboard.token = text;
  const png = flatten(clipboard, 4096).split(",")[1];
  if (png && navigator.clipboard) {
    const image = new Blob([Uint8Array.fromBase64(png)], { type: "image/png" });
    navigator.clipboard
      .write([
        new ClipboardItem({
          "image/png": image,
          "text/plain": new Blob([text], { type: "text/plain" }),
        }),
      ])
      .catch(() => toast("已复制到参考板内部剪贴板"));
  }
  if (cut) action("delete");
}
function duplicate(list) {
  if (!list.length) return;
  edit(() => {
    const groupIds = new Map();
    const placed = structuredClone(list).map((i) => {
      i.id = ++uid;
      i.x += 24 / cam[2];
      i.y += 24 / cam[2];
      if (i.group) {
        if (!groupIds.has(i.group)) groupIds.set(i.group, ++uid);
        i.group = groupIds.get(i.group);
      }
      return i;
    });
    items.push(...placed);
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
async function paste() {
  try {
    for (const entry of await navigator.clipboard.read()) {
      if (
        entry.types.includes("text/plain") &&
        (await (await entry.getType("text/plain")).text()) === clipboard.token
      ) {
        duplicate(clipboard);
        return;
      }
      const image = entry.types.find((t) => t.startsWith("image/"));
      if (image) {
        await pasteImage(await entry.getType(image));
        return;
      }
    }
  } catch {}
  if (clipboard.length) duplicate(clipboard);
  else toast("请复制图像，或将文件拖到画布");
}
document.onpaste = (e) => {
  if (modal.open || pending || !$("busy").hidden) return;
  if (clipboard.length && e.clipboardData.getData("text/plain") === clipboard.token) {
    duplicate(clipboard);
    return;
  }
  const file = e.clipboardData.files[0];
  if (file?.type.startsWith("image/")) pasteImage(file);
  else if (clipboard.length) duplicate(clipboard);
};
function flatten(list, limit, preview = false) {
  if (!list.length) return "";
  const b = bounds(list),
    scale = Math.min(limit / Math.max(b.w, b.h), preview ? 1 : 2);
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
    const c = nodes.get(i.id).firstElementChild;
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
    if (i.type === "note") {
      const fs = (22 * i.w) / i.baseW;
      g.fillStyle = i.color || "#dedede";
      g.font = fs + "px Microsoft YaHei";
      i.text.split("\n").forEach((s, n) => g.fillText(s, fs * 0.25, fs * (1 + n * 1.3), i.w));
    } else {
      try {
        g.drawImage(c, 0, 0, i.w, i.h);
      } catch {}
    }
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
  send("save", { as, scene: { items: data, camera: cam, preview: flatten(items, 224, true) } });
}
function reset() {
  items = [];
  selection.clear();
  media.clear();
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
      addAssets(msg.assets, msg.position);
      break;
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
    case "layout":
      edit(() => (items = msg.items));
      if (msg.fit) fit(chosen().length ? chosen() : items);
      break;
    case "loaded":
      reset();
      msg.assets.forEach((a) => media.set(a.id, a));
      items = msg.items;
      uid = Math.max(0, ...items.map((i) => Math.max(i.id, i.group || 0)));
      cam = msg.camera;
      saved = msg.pur ? "" : JSON.stringify(items);
      dirty = msg.pur;
      render();
      if (msg.pur) {
        fit();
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
  for (const i of [...items].reverse()) {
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
  save: ["保存", "Ctrl+S"],
  as: ["另存为…", "Ctrl+Shift+S"],
  export: ["导出场景…", "Ctrl+E"],
  exportSelected: ["导出所选项…", "Ctrl+Shift+E"],
  open: ["打开…", "Ctrl+L"],
  images: ["打开图像…", "Ctrl+I"],
  video: ["添加视频…", "Ctrl+Shift+V"],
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
  convert: ["用 FFmpeg 转换格式"],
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
function disabled(k) {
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
  if (k === "animate") return media.get(single()?.asset)?.ext !== "gif";
  if (k === "convert") return !single()?.asset;
  return false;
}
function action(k) {
  closeMenus();
  if (pending) {
    toast("正在读取媒体，请稍候");
    return;
  }
  if (disabled(k) || !$("busy").hidden) return;
  const one = single(),
    list = movable();
  switch (k) {
    case "open":
    case "images":
    case "video":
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
      const b = bounds(chosen());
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
      send("export", { data: flatten(k === "export" ? items : chosen(), 8192).split(",")[1] });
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
        "鼠标移到窗口顶部，可调透明度、置顶、最小化、最大化或关闭。\n右键打开菜单，按住右键拖动窗口。\n中键或 Alt + 左键平移，滚轮缩放。\n左键框选，双击或空格聚焦，Ctrl + 空格查看全图。\nCtrl + 拖动旋转，Ctrl + Alt + 拖动缩放。\n按住 C 拖动裁剪，Ctrl + Shift + C 还原。\n\n拖入 GIF 或视频，单击素材显示下方播放条。\nK 播放或暂停，逗号键上一帧，句号键下一帧。\nJ / L 快退或快进 5 秒，M 切换视频静音。\nCtrl + Shift + P 搜索命令。",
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
      paste();
      break;
    case "duplicate":
      duplicate(chosen());
      break;
    case "note":
      note();
      break;
    case "draw":
      draw = !draw;
      $("tools").hidden = !draw;
      if (draw) setSelection([]);
      break;
    case "all":
      setSelection(items);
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
      const index = items.indexOf(one),
        i = items[(index + (k === "next" ? 1 : -1) + items.length) % items.length];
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
        items = k === "front" ? [...others, ...chosen()] : [...chosen(), ...others];
      });
      break;
    case "group":
    case "ungroup":
      edit(() => {
        const id = k === "group" ? ++uid : 0;
        for (const i of list) i.group = id;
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
    case "flipX":
    case "flipY":
      edit(() => list.forEach((i) => (i[k] = !i[k])));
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
    case "area":
      send("layout", {
        items,
        selected: [...selection],
        action: k,
        fit: ["pack", "byName", "byOrder"].includes(k),
      });
      break;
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
      $("loop").click();
      break;
    case "backward":
      step(-5);
      break;
    case "forward":
      step(5);
      break;
    case "convert":
      send("convert", { asset: one.asset });
      break;
  }
}
$("tools").lastElementChild.onclick = () => action("draw");
function closeMenus() {
  $("menus").replaceChildren();
}
function menu(pos) {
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
        ["统一", ["height", "width", "size", "area"]],
        "animate",
        "convert",
      ],
    ],
    null,
    ["保存", ["save", "as", null, "export", "exportSelected"]],
    ["打开", ["open", "last", null, "images", "video"]],
    "new",
    null,
    "exit",
  ];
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
      const b = button(label, () => (sub ? expand() : action(key))),
        s = el("span");
      s.textContent = (checked[key] ? "✓  " : "") + (hint || "");
      b.append(s);
      b.disabled = !sub && disabled(key);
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
  }
  show(root, pos, 0);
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
    if (gesture) endGesture(true);
    else if ($("menus").children.length) closeMenus();
    else if (draw) action("draw");
    else setSelection([]);
    return;
  }
  if (gesture) return;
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
    note(single());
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
    if (!e.repeat || ["next", "previous", "backward", "forward", "prevFrame", "nextFrame"].includes(k))
      action(k);
  }
};
document.onkeyup = (e) => keys.delete(e.key.toLowerCase());
render();
send("ready");
