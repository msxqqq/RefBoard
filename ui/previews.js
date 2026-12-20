"use strict";

// Request the next resolution before the current one runs out of pixels.
const previewNodes = new Set();
let previewQueue = [],
  previewTimer,
  runningPreviews = 0,
  decodingPixels = 0;
let previewFrame = 0,
  nextUpdate = 0,
  zoomAnchor = null,
  zoomUntil = 0,
  hoverTimer;
const previewLimit = Math.min(12, Math.max(3, Math.floor(navigator.hardwareConcurrency / 2)));
const decodeBudget = (navigator.deviceMemory || 4) >= 8 ? 760000000 : 240000000;
const recentImages = new Map();
const recentLimit = (navigator.deviceMemory || 4) >= 8 ? 160 * 1024 * 1024 : 64 * 1024 * 1024;
let recentBytes = 0;
function remember(p, key, image) {
  if (!image || !key || key === p.floor || !p.box.isConnected) return;
  const bytes = 4 * image.naturalWidth * image.naturalHeight;
  if (!bytes || bytes > recentLimit / 2) return;
  const id = p.id + ":" + key;
  takeRecent(p, key);
  recentImages.set(id, { image, bytes, p, key });
  recentBytes += bytes;
  while (recentBytes > recentLimit) {
    const oldest = recentImages.keys().next().value;
    recentBytes -= recentImages.get(oldest).bytes;
    recentImages.delete(oldest);
  }
}
function takeRecent(p, key) {
  const id = p.id + ":" + key,
    entry = recentImages.get(id);
  if (!entry) return null;
  recentImages.delete(id);
  recentBytes -= entry.bytes;
  return entry.image;
}
function forgetPreview(node) {
  const p = node.preview;
  previewNodes.delete(node);
  focusedNodes.delete(node);
  if (hoverNode === node) {
    clearTimeout(hoverTimer);
    hoverNode = hoverPoint = null;
  }
  for (const [key, entry] of recentImages) {
    if (entry.p !== p) continue;
    recentBytes -= entry.bytes;
    recentImages.delete(key);
  }
  if (!previewNodes.size) {
    previewQueue = [];
    clearTimeout(previewTimer);
    cancelAnimationFrame(previewFrame);
    previewFrame = 0;
    zoomAnchor = null;
    clearTimeout(tileTimer);
    prepared.clear();
    pendingTiles = [];
  }
}
function bridgeSize(i) {
  const area = i.baseW * i.baseH;
  return area >= 64000000 ? 2048 : area >= 4000000 ? 1024 : 0;
}
function needsPreview(i) {
  const a = media.get(i.asset);
  return (
    i.baseW &&
    i.baseH &&
    a &&
    !a.noPreview &&
    ["png", "jpg", "jpeg", "jfif", "bmp", "psd"].includes(a.ext) &&
    (i.baseW * i.baseH > 12000000 ||
      Math.max(i.baseW, i.baseH) > 6000 ||
      (items.length >= 32 && Math.max(i.baseW, i.baseH) > 256))
  );
}

function makePreview(node) {
  const box = el("div");
  box.className = "pyramid";
  node.preview = { box, id: node.dataset.id, level: 0, wanted: 512 };
  previewNodes.add(node);
  return box;
}
// Only assets the user points at or zooms into need new native tile packs.
// Jobs are bounded so that a large board stays usable during the first pass.
const prepared = new Map();
const focusedNodes = new Set();
let pendingTiles = [],
  preparing = 0,
  tileRequests = 0,
  tileTimer;
function prepareTiles(node, i, interactive = false) {
  if (i.baseW * i.baseH < 16000000 || media.get(i.asset)?.ext === "psd") return;
  const existing = prepared.get(i.asset);
  if (existing) {
    if (interactive && existing.node) existing.score = performance.now();
    return;
  }
  if (media.get(i.asset)?.tileReady) {
    prepared.set(i.asset, { ready: true });
    return;
  }
  if (!interactive) return;
  const job = { node, i, score: performance.now() };
  prepared.set(i.asset, job);
  pendingTiles.push(job);
  // A fast sweep across the board should not enqueue minutes of disk writes.
  if (pendingTiles.length > 3) {
    pendingTiles.sort((a, b) => b.score - a.score);
    prepared.delete(pendingTiles.pop().i.asset);
  }
}
// Never start expensive tile generation while opening the board. Wait for
// visible previews to drain and give input precedence over idle preparation.
function scheduleTiles() {
  clearTimeout(tileTimer);
  if (!pendingTiles.length || preparing || runningPreviews || previewQueue.length) return;
  tileTimer = setTimeout(pumpTiles, 750);
}
function pumpTiles() {
  if (preparing || runningPreviews || previewQueue.length || !pendingTiles.length) return;
  pendingTiles.sort((a, b) => b.score - a.score);
  while (!preparing && pendingTiles.length) {
    const job = pendingTiles.shift();
    if (!previewNodes.has(job.node)) {
      prepared.delete(job.i.asset);
      continue;
    }
    job.node = null;
    preparing++;
    const marker = new Image();
    marker.fetchPriority = "low";
    marker.src = src(job.i) + "?preview=tiles";
    marker
      .decode()
      .then(() => {
        job.ready = true;
      })
      .catch(() => {})
      .finally(() => {
        preparing--;
        scheduleTiles();
      });
  }
}
function anticipateZoom(pos) {
  clearTimeout(hoverTimer);
  zoomAnchor = pos;
  zoomUntil = pos ? performance.now() + 95 : 0;
  if (!pos) focusedNodes.clear();
}
function advanceZoom(pos) {
  // The wheel handler updates the transform before the next paint. Upgrade
  // decoded layers in the same turn instead of one animation frame later.
  for (const node of focusedNodes) {
    const p = node.preview,
      i = byId(Number(p.id));
    if (!i) continue;
    const [u, v] = localPoint(i, ...toWorld(pos));
    if (p.focus && Math.abs(p.focus.u - u) * i.baseW < 48 && Math.abs(p.focus.v - v) * i.baseH < 48)
      useFocusedTile(p, i);
  }
}
// A pointer resting on an image is often the first sign of a wheel zoom.
// Warm the next level, then a single native region if the pointer stays put.
let hoverNode = null,
  hoverPoint = null,
  hoverBusy = false;
function previewHover(event) {
  const node = event.target.closest(".item");
  const pos = point(event);
  if (
    node === hoverNode &&
    hoverPoint &&
    Math.hypot(pos[0] - hoverPoint[0], pos[1] - hoverPoint[1]) < 12
  )
    return;
  hoverNode = node;
  hoverPoint = pos;
  clearTimeout(hoverTimer);
  if (!node?.preview) return;
  const start = cam.slice();
  async function warm(detail) {
    if (
      hoverBusy ||
      hoverPoint !== pos ||
      !previewNodes.has(node) ||
      gesture ||
      modal.open ||
      runningPreviews >= previewLimit ||
      start.some((v, j) => v !== cam[j])
    )
      return;
    const p = node.preview,
      i = byId(Number(p.id));
    if (!i || p.loading || !p.small) return;
    const tier = bridgeSize(i);
    prepareTiles(node, i, true);
    scheduleTiles();
    if (prepared.get(i.asset)?.ready) primeTiles(node, i, pos);
    if (!detail && tier && Math.max(i.baseW, i.baseH) > 4096 && !p.region)
      hoverTimer = setTimeout(() => warm(true), 180);
    if (!detail && p.level !== p.floor) return;
    if (detail && prepared.get(i.asset)?.ready) return;
    if (detail) {
      if (!p.region && !p.noRegion && !runningPreviews && !p.prefetch) {
        p.predicted = regionUnderPointer(i, pos, p);
        enqueuePreview(node, i);
        pumpPreviews();
        p.predicted = null;
      }
      return;
    }
    const key = tier || Math.min(1024, previewSize(Math.max(i.baseW, i.baseH)));
    if (key <= p.level || recentImages.has(p.id + ":" + key)) return;
    const image = new Image();
    hoverBusy = true;
    p.loading = true;
    try {
      image.src = src(i) + "?preview=" + key;
      await image.decode();
      if (previewNodes.has(node)) {
        if (p.wanted > p.level) showLevel(p, image, key);
        else remember(p, key, image);
      }
    } catch {
    } finally {
      hoverBusy = false;
      p.loading = false;
      enqueuePreview(node, i);
      pumpPreviews();
    }
  }
  hoverTimer = setTimeout(() => warm(false), 48);
}
let previewsHeld = false,
  lastPreviewZoom = NaN,
  previewZoomActiveUntil = 0;
function beginPreviewZoom() {
  // Keep applying the world transform during a wheel burst, but let preview
  // decode/layer work wait until the input pauses.
  previewZoomActiveUntil = performance.now() + 24;
}
function holdPreviews() {
  previewsHeld = true;
  clearTimeout(previewTimer);
  previewTimer = 0;
  if (previewFrame) {
    cancelAnimationFrame(previewFrame);
    previewFrame = 0;
  }
}
function releasePreviews() {
  if (!previewsHeld) return;
  previewsHeld = false;
  // Let the maximized/restored camera frame be painted first, then load HD.
  requestAnimationFrame(() =>
    requestAnimationFrame(() => {
      if (previewNodes.size) schedulePreviews();
    }),
  );
}
function schedulePreviews() {
  if (previewsHeld) return;
  clearTimeout(tileTimer);
  clearTimeout(previewTimer);
  if (!previewNodes.size) return;
  const now = performance.now();
  const zoomChanged = cam[2] !== lastPreviewZoom;
  lastPreviewZoom = cam[2];
  if (now < previewZoomActiveUntil) {
    previewTimer = setTimeout(
      () => refreshPreviews(false),
      Math.max(2, previewZoomActiveUntil - now + 2),
    );
    return;
  }
  // Panning keeps the same resolution; the timer below refreshes after it
  // stops. Only zoom changes need the faster pre-paint refresh.
  if (!zoomChanged) {
    previewTimer = setTimeout(() => refreshPreviews(false), 42);
    return;
  }
  // Throttle work during movement, but never wait for the wheel to stop.
  if (!previewFrame)
    previewFrame = requestAnimationFrame((now) => {
      previewFrame = 0;
      if (!zoomAnchor && now < nextUpdate) return;
      nextUpdate = now + 32;
      refreshPreviews(true);
    });
  previewTimer = setTimeout(() => refreshPreviews(false), 42);
}
function previewSize(px) {
  return px <= 160 ? 160 : px <= 512 ? 512 : px <= 1024 ? 1024 : 2048;
}
function regionUnderPointer(i, anchor, p, step = 0) {
  // Reserve a source-resolution window around the zoom anchor. At 1:1 the
  // anchor stays at the same screen position, even if it is near an edge.
  const [u, v] = localPoint(i, ...toWorld(anchor));
  const ratio = devicePixelRatio * (step || 1);
  const s = Math.sin(i.angle),
    c = Math.cos(i.angle);
  const dx = (innerWidth / 2 - anchor[0]) * ratio,
    dy = (innerHeight / 2 - anchor[1]) * ratio;
  const cx = u * i.baseW + (dx * c + dy * s) * (i.flipX ? -1 : 1);
  const cy = v * i.baseH + (dy * c - dx * s) * (i.flipY ? -1 : 1);
  const width = (Math.abs(c) * innerWidth + Math.abs(s) * innerHeight) * ratio;
  const height = (Math.abs(c) * innerHeight + Math.abs(s) * innerWidth) * ratio;
  if (step) {
    // Fetch the same source window throughout a wheel burst. Align the
    // origin with the pyramid grid so no level shifts by a fraction of a texel.
    const span = (dim, limit) =>
      Math.min(limit, step * clamp(Math.ceil((dim / step) * (step === 1 ? 1.32 : 1.6)), 512, 2048));
    const w = span(width, i.baseW),
      h = span(height, i.baseH);
    const start = (center, n, limit) =>
      Math.floor(clamp(center - n / 2, 0, limit - n) / step) * step;
    const x = start(cx, w, i.baseW),
      y = start(cy, h, i.baseH);
    return [Math.max(w, h) / step, x, y, w, h].join(",");
  }
  // A fractional pointer coordinate on the overview can move the native
  // anchor by hundreds of pixels. Reuse the margin around a previous crop.
  for (const entry of recentImages.values()) {
    if (
      entry.p === p &&
      typeof entry.key === "string" &&
      coversRegion(
        entry.key,
        i,
        Math.max(0, cx - width / 2),
        Math.max(0, cy - height / 2),
        Math.min(i.baseW, cx + width / 2),
        Math.min(i.baseH, cy + height / 2),
        1,
      )
    )
      return entry.key;
  }
  const side = Math.max(width, height) * 1.45 <= 2048 ? 2048 : 4096;
  const w = Math.min(i.baseW, side, Math.ceil(width * 1.45));
  const h = Math.min(i.baseH, side, Math.ceil(height * 1.45));
  const x = clamp(Math.round(cx - w / 2), 0, i.baseW - w);
  const y = clamp(Math.round(cy - h / 2), 0, i.baseH - h);
  return [side, x, y, w, h].join(",");
}
// Load an intermediate and a native window in parallel with the whole-image
// preview. Keep them decoded until the requested scale reaches each window.
function primeTiles(node, i, anchor) {
  const p = node.preview,
    job = prepared.get(i.asset);
  if (!job?.ready || !p.small || p.noRegion) return;
  const base = Math.max(i.baseW, i.baseH);
  const steps = base > 10000 ? [4, 2, 1] : base > 5200 ? [2, 1] : [1];
  const [u, v] = localPoint(i, ...toWorld(anchor));
  if (p.focus && Math.abs(p.focus.u - u) * i.baseW < 48 && Math.abs(p.focus.v - v) * i.baseH < 48)
    return;
  if (tileRequests >= 4) return;
  const focus = (p.focus = { u, v, keys: [] });
  for (const step of steps) {
    const key = regionUnderPointer(i, anchor, p, step);
    const [, x, y, w, h] = key.split(",").map(Number);
    focus.keys.push(key);
    if (
      p.regionKey === key ||
      p.outer?.some((layer) => layer.key === key) ||
      recentImages.has(p.id + ":" + key)
    )
      continue;
    const load = () => {
      if (!previewNodes.has(node) || p.focus !== focus || !job.ready || tileRequests >= 4) return;
      const image = new Image();
      image.fetchPriority = "high";
      tileRequests++;
      image.src = src(i) + "?preview=tile," + [step, x, y, w, h].join(",");
      image
        .decode()
        .then(() => {
          if (!previewNodes.has(node)) return;
          remember(p, key, image);
          if (p.focus === focus && focusedNodes.has(node)) useFocusedTile(p, i);
        })
        .catch(() => {
          job.ready = false;
        })
        .finally(() => {
          tileRequests--;
        });
    };
    const delay = steps.indexOf(step) * 26;
    if (delay) setTimeout(load, delay);
    else load();
  }
}
function useFocusedTile(p, i) {
  if (!p.focus || !p.image) return;
  const scale = Math.max(i.w / i.baseW, i.h / i.baseH) * cam[2] * devicePixelRatio;
  // Keep the wider crops under the narrower ones. Moving the lens must
  // never throw away the sharper pixels already visible around its edges.
  const keys = p.focus.keys
    .filter((key) => {
      const [side, , , w, h] = key.split(",").map(Number);
      const d = side / Math.max(w, h);
      return scale >= d * 0.32 && scale * Math.max(i.baseW, i.baseH) > p.level * 0.85;
    })
    .sort((a, b) => density(a) - density(b));
  for (const key of keys) {
    if (key === p.regionKey || p.outer?.some((layer) => layer.key === key)) continue;
    const image = takeRecent(p, key);
    if (!image) continue;
    const layers = currentLayers(p);
    layers.push({ key, image });
    layers.sort((a, b) => density(a.key) - density(b.key));
    if (!layers.every((layer, j) => !j || containsCrop(layers[j - 1].key, layer.key))) {
      if (p.regionKey && density(key) < density(p.regionKey)) {
        remember(p, key, image);
        continue;
      }
      showRegion(p, i, image, key);
    } else compose(p, i, layers);
  }
}
function density(key) {
  const [side, , , w, h] = key.split(",").map(Number);
  return side / Math.max(w, h);
}
function containsCrop(parent, child) {
  const [, x, y, w, h] = parent.split(",").map(Number);
  const [, a, b, c, d] = child.split(",").map(Number);
  return x <= a && y <= b && x + w >= a + c && y + h >= b + d;
}
function coversRegion(key, i, left, top, right, bottom, scale) {
  if (!key) return false;
  const [side, x, y, w, h] = key.split(",").map(Number);
  if (x > left || y > top || x + w < right || y + h < bottom) return false;
  const resolution = side / Math.max(w, h);
  const needed = scale ?? Math.max(i.w / i.baseW, i.h / i.baseH) * cam[2] * devicePixelRatio;
  return resolution >= Math.min(1, needed) * 0.97;
}
function detailRegion(i, px, p, cachedOnly = false) {
  if (px <= 2048 || Math.max(i.baseW, i.baseH) <= 2048) return null;
  const corners = [
    [0, 0],
    [innerWidth, 0],
    [0, innerHeight],
    [innerWidth, innerHeight],
  ].map((point) => localPoint(i, ...toWorld(point)));
  const xs = corners.map((point) => point[0] * i.baseW),
    ys = corners.map((point) => point[1] * i.baseH);
  const rect = [Math.min(...xs), Math.min(...ys), Math.max(...xs), Math.max(...ys)];
  // A wider layer can already cover the screen while a finer one covers
  // the focus point. Keep both at rest, including on fractional zooms.
  for (const k of [
    p.regionKey,
    ...(p.outer || []).map((layer) => layer.key),
    p.inFlight,
    p.prefetch,
    p.detail,
  ]) {
    if (typeof k === "string" && coversRegion(k, i, ...rect)) return k;
  }
  for (const entry of recentImages.values()) {
    if (entry.p === p && typeof entry.key === "string" && coversRegion(entry.key, i, ...rect))
      return entry.key;
  }
  if (cachedOnly) return null;
  function interval(axis, size) {
    const values = corners.map((p) => p[axis]);
    const lo = Math.min(...values),
      hi = Math.max(...values);
    const margin = (hi - lo) * 0.25;
    const left = Math.max(0, Math.floor((lo - margin) * size));
    const right = Math.min(size, Math.ceil((hi + margin) * size));
    return [left, right - left];
  }
  const [x, w] = interval(0, i.baseW),
    [y, h] = interval(1, i.baseH);
  if (!w || !h) return null;
  if (prepared.get(i.asset)?.ready) {
    const scale = Math.max(i.w / i.baseW, i.h / i.baseH) * cam[2] * devicePixelRatio;
    const step = [8, 4, 2, 1].find((d) => scale * d <= 1) || 1;
    const l = x - (x % step),
      t = y - (y % step);
    const cw = x + w - l,
      ch = y + h - t;
    if (Math.max(cw, ch) <= 4096 * step) return [Math.max(cw, ch) / step, l, t, cw, ch].join(",");
  }
  const side = Math.max((i.w * w) / i.baseW, (i.h * h) / i.baseH) * cam[2] * devicePixelRatio;
  return [side > 2048 ? 4096 : previewSize(side), x, y, w, h].join(",");
}
function currentLayers(p) {
  return p.region ? [...p.outer, { key: p.regionKey, image: p.region }] : [];
}
function removeRegion(p) {
  for (const { key, image } of currentLayers(p)) {
    image.style.clipPath = "";
    image.remove();
    remember(p, key, image);
  }
  p.outer = [];
  p.region = p.regionKey = null;
  if (p.image) p.image.style.clipPath = "";
}
// Clip a hole in each coarser layer. Overlapping translucent PNG pixels
// must never be drawn twice. All geometry is relative to the original.
function compose(p, i, layers) {
  let previous = p.image,
    px = 0,
    py = 0,
    pw = i.baseW,
    ph = i.baseH;
  for (const { key, image } of layers) {
    const [, x, y, w, h] = key.split(",").map(Number);
    const l = ((x - px) * 100) / pw + "%",
      t = ((y - py) * 100) / ph + "%";
    const r = ((x + w - px) * 100) / pw + "%",
      b = ((y + h - py) * 100) / ph + "%";
    previous.style.clipPath =
      "polygon(evenodd,0 0,100% 0,100% 100%,0 100%,0 0," +
      [l + " " + t, r + " " + t, r + " " + b, l + " " + b, l + " " + t].join(",") +
      ")";
    Object.assign(image.style, {
      left: (x * 100) / i.baseW + "%",
      top: (y * 100) / i.baseH + "%",
      width: (w * 100) / i.baseW + "%",
      height: (h * 100) / i.baseH + "%",
      clipPath: "",
    });
    previous = image;
    [px, py, pw, ph] = [x, y, w, h];
  }
  p.outer = layers.slice(0, -1);
  p.region = previous;
  p.regionKey = layers.at(-1).key;
  p.box.replaceChildren(p.image, ...layers.map((layer) => layer.image));
}
function showRegion(p, i, image, key) {
  removeRegion(p);
  compose(p, i, [{ key, image }]);
}
function showLevel(p, image, level) {
  if (level < p.level) removeRegion(p);
  if (p.region) image.style.clipPath = p.image.style.clipPath;
  if (p.image) p.image.style.clipPath = "";
  remember(p, p.level, p.image);
  p.image = image;
  p.level = level;
  if (level === p.floor) p.small = image;
  if (p.region) p.box.replaceChildren(image, ...currentLayers(p).map((layer) => layer.image));
  else p.box.replaceChildren(image);
}
function refreshPreviews(moving = false) {
  if (!moving) clearTimeout(previewTimer);
  previewQueue = [];
  const anchor = zoomAnchor && performance.now() < zoomUntil ? zoomAnchor : null;
  const z = cam[2],
    ratio = z * devicePixelRatio;
  const current = new Map(items.map((i) => [i.id, i]));
  focusedNodes.clear();
  for (const node of previewNodes) {
    const i = current.get(Number(node.dataset.id)),
      p = node.preview;
    if (!i) continue;
    if (media.get(i.asset)?.ext === "psd") p.noRegion = true;
    const [x, y] = screen([i.x, i.y]);
    const sin = Math.abs(Math.sin(i.angle)),
      cos = Math.abs(Math.cos(i.angle));
    const rx = ((cos * i.w + sin * i.h) * z) / 2,
      ry = ((cos * i.h + sin * i.w) * z) / 2;
    const visible = x + rx >= 0 && x - rx <= innerWidth && y + ry >= 0 && y - ry <= innerHeight;
    const px = Math.max(i.w, i.h) * ratio;
    const targeted =
      anchor && Math.abs(x - anchor[0]) <= rx + 1 && Math.abs(y - anchor[1]) <= ry + 1;
    prepareTiles(node, i, !!targeted);
    const baseSide = Math.max(i.baseW, i.baseH),
      tier = bridgeSize(i);
    // The overview should cost the same for a gigapixel image as for a
    // small photo. Large boards open at screen resolution, not source size.
    p.floor ??= Math.min(
      previewNodes.size >= 32 ? 160 : 512,
      previewSize(Math.max(160, px * 2)),
    );
    const predicted = targeted ? Math.max(1024, px * 2.1) : px * (moving ? 0.74 : 1.05);
    p.wanted = visible ? Math.max(p.floor, previewSize(Math.min(predicted, baseSide))) : p.floor;
    // PSD composites have no tile pyramid; ask for the full 4096 still only
    // when the screen actually needs more than a 2048 preview.
    if (
      visible &&
      media.get(i.asset)?.ext === "psd" &&
      Math.min(predicted, baseSide) > 2048
    )
      p.wanted = Math.max(p.wanted, 4096);
    if (targeted && tier) p.wanted = Math.max(p.wanted, tier);
    if (targeted && moving) {
      focusedNodes.add(node);
      primeTiles(node, i, anchor);
      useFocusedTile(p, i);
    }
    if (!visible || (!moving && !targeted)) p.focus = null;
    p.detail = visible && !p.noRegion ? detailRegion(i, px, p, moving) : null;
    // Avoid decoding intermediate viewports that fly by during a wheel burst.
    p.predicted =
      !prepared.get(i.asset)?.ready &&
      targeted &&
      moving &&
      px > baseSide * 0.25 &&
      baseSide > 4096 &&
      !p.noRegion &&
      !p.detail &&
      !p.prefetch
        ? regionUnderPointer(i, anchor, p)
        : null;
    if (visible && px > 2048 && baseSide > 2048 && !p.noRegion)
      p.wanted = Math.max(p.level, tier || 1024);
    if (!moving && p.region) {
      if (!p.detail) removeRegion(p);
      else if (p.regionKey === p.detail && p.outer.length) {
        const { region, regionKey } = p;
        removeRegion(p);
        compose(p, i, [{ image: takeRecent(p, regionKey) || region, key: regionKey }]);
      }
      p.focus = null;
    }
    if (p.small && p.level > p.floor && (p.wanted === p.floor || p.level > p.wanted * 2))
      showLevel(p, p.small, p.floor);
    // Long reads are already running in the native pool. Leave the WebView
    // request slots free for the short jobs while those reads finish.
    const area = i.baseW * i.baseH;
    const weight = area <= 4000000 ? 500 : Math.max(0, 300 - area / 1000000);
    p.priority = targeted ? 10000 : visible ? Math.min(px, 2000) + weight : -1;
    enqueuePreview(node, i);
  }
  previewQueue.sort((a, b) => b.priority - a.priority);
  pumpPreviews();
}
function enqueuePreview(node, i) {
  const p = node.preview;
  if (p.loading || !previewNodes.has(node)) return;
  const level = !p.small ? p.floor : p.level < p.wanted && p.broken !== p.wanted ? p.wanted : 0;
  const region = p.detail || p.predicted;
  const key =
    level || (region !== p.regionKey && !p.outer?.some((layer) => layer.key === region) && region);
  if (!key || p.broken === key || p.prefetch === key) return;
  const speculative = !level && !p.detail;
  if (speculative && (p.prefetch || recentImages.has(p.id + ":" + key))) return;
  const cached = takeRecent(p, key);
  if (cached) {
    if (level) showLevel(p, cached, level);
    else showRegion(p, i, cached, key);
    enqueuePreview(node, i);
    return;
  }
  // PNG is streamed by WIC. Progressive JPEG can allocate source-sized buffers.
  const pixels =
    media.get(i.asset)?.ext === "png" ? Math.min(i.baseW * i.baseH, 32000000) : i.baseW * i.baseH;
  previewQueue.push({
    node,
    i,
    key,
    level,
    pixels,
    speculative,
    priority: p.priority + (level === p.floor ? 0 : 3000),
  });
}
let predicting = false;
function pumpPreviews() {
  while (runningPreviews < previewLimit && previewQueue.length) {
    // Some progressive JPEG and PNG decoders keep source-sized buffers.
    // Avoid decoding several hundred-megapixel sources simultaneously.
    const idx = previewQueue.findIndex(
      (job) =>
        !(job.speculative && predicting) &&
        (!runningPreviews || decodingPixels + job.pixels <= decodeBudget || job.pixels <= 4000000),
    );
    if (idx < 0) break;
    const [{ node, i, key, level, pixels, speculative }] = previewQueue.splice(idx, 1);
    const p = node.preview;
    if (!previewNodes.has(node) || p.loading) continue;
    if (speculative) {
      predicting = true;
      p.predicted = null;
      p.prefetch = key;
    } else {
      p.loading = true;
      p.inFlight = key;
    }
    runningPreviews++;
    decodingPixels += pixels;
    const image = new Image();
    image.decoding = "async";
    if (p.priority >= 10000) image.fetchPriority = "high";
    let spec = key;
    if (!level && prepared.get(i.asset)?.ready) {
      const [side, x, y, w, h] = key.split(",").map(Number);
      const step = Math.max(w, h) / side;
      if ([1, 2, 4, 8].includes(step)) spec = "tile," + [step, x, y, w, h].join(",");
    }
    image.src = src(i) + "?preview=" + spec;
    image
      .decode()
      .then(() => {
        if (!previewNodes.has(node)) return;
        if (level === p.floor || (level && p.wanted > p.level && level > p.level))
          showLevel(p, image, level);
        else if (!level && p.detail === key) showRegion(p, i, image, key);
        else remember(p, key, image);
      })
      .catch(() => {
        if (!previewNodes.has(node)) return;
        if (spec !== key) {
          prepared.get(i.asset).ready = false;
          p.detail = null;
          schedulePreviews();
          return;
        }
        p.broken = key;
        if (speculative && p.detail !== key) return;
        if (level === p.floor) {
          // A browser-supported image can still lack a WIC decoder.
          media.get(i.asset).noPreview = true;
          node.dataset.asset = "-1";
          render();
        } else if (!level) {
          p.noRegion = true;
          p.detail = null;
          p.wanted = 2048;
        }
      })
      .finally(() => {
        runningPreviews--;
        decodingPixels -= pixels;
        if (speculative) {
          predicting = false;
          p.prefetch = null;
        } else {
          p.loading = false;
          p.inFlight = null;
        }
        enqueuePreview(node, i);
        if (previewQueue.length && previewQueue.at(-1).node === node)
          previewQueue.sort((a, b) => b.priority - a.priority);
        pumpPreviews();
      });
  }
  scheduleTiles();
}
