"use strict";

// Request the next resolution before the current one runs out of pixels.
const previewNodes = new Set();
let previewQueue = [],
  previewBatch = 0,
  previewQueueDirty = false,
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
  clearTimeout(p.retryTimer);
  previewNodes.delete(node);
  activeRegions.delete(node);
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
  node.preview = { box, id: node.dataset.id, level: 0, wanted: 512, flights: new Set(), levels: new Set() };
  previewNodes.add(node);
  return box;
}
// Only assets the user points at or zooms into need new native tile packs.
// Jobs are bounded so that a large board stays usable during the first pass.
const prepared = new Map();
const activeRegions = new Set();
let pendingTiles = [],
  preparing = 0,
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
  tileTimer = setTimeout(pumpTiles, 220);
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
  zoomUntil = pos ? performance.now() + 160 : 0;
}
// Warm a whole-image bridge on hover. Region requests are driven by the
// viewport, so the same crop is never decoded by two independent queues.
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
  async function warm() {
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
    if (!i || p.levels.size || !p.small) return;
    const tier = bridgeSize(i);
    prepareTiles(node, i, true);
    scheduleTiles();
    if (p.region || p.detail || p.level !== p.floor) return;
    const key = tier || Math.min(1024, previewSize(Math.max(i.baseW, i.baseH)));
    if (key <= p.level || recentImages.has(p.id + ":" + key)) return;
    const image = new Image();
    hoverBusy = true;
    p.levels.add(key);
    try {
      image.src = src(i) + "?preview=" + key;
      await image.decode();
      if (previewNodes.has(node)) {
        if (p.wanted > p.level && key > p.level) showLevel(p, image, key);
        else remember(p, key, image);
      }
    } catch {
    } finally {
      hoverBusy = false;
      p.levels.delete(key);
      enqueuePreview(node, i);
      pumpPreviews();
    }
  }
  hoverTimer = setTimeout(warm, 48);
}
let previewsHeld = false;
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
function checkRegion(node, i) {
  const p = node.preview;
  p.item = i;
  if (p.region && !containsViewport(p.regionKey, i, sourceBounds(i))) removeRegion(node);
}
function schedulePreviews() {
  // The camera has already moved. Never paint a partial crop, even for one
  // frame while waiting for a debounced request, or during maximize/restore.
  for (const node of activeRegions) checkRegion(node, node.preview.item);
  if (previewsHeld || !previewNodes.size) return;
  clearTimeout(tileTimer);
  clearTimeout(previewTimer);
  // Coalesce wheel/pan events without resetting the first request on every tick.
  if (!previewFrame) {
    previewFrame = requestAnimationFrame((now) => {
      previewFrame = 0;
      if (now < nextUpdate || previewsHeld) return;
      nextUpdate = now + 32;
      refreshPreviews(true);
    });
  }
  previewTimer = setTimeout(() => refreshPreviews(false), 36);
}
function previewSize(px) {
  return px <= 160 ? 160 : px <= 512 ? 512 : px <= 1024 ? 1024 : 2048;
}
function sourceBounds(i) {
  const corners = [
    [0, 0],
    [innerWidth, 0],
    [0, innerHeight],
    [innerWidth, innerHeight],
  ].map((point) => localPoint(i, ...toWorld(point)));
  const xs = corners.map((point) => point[0] * i.baseW),
    ys = corners.map((point) => point[1] * i.baseH);
  return [Math.min(...xs), Math.min(...ys), Math.max(...xs), Math.max(...ys)];
}
function sourceScale(i) {
  return Math.max(i.w / i.baseW, i.h / i.baseH) * cam[2] * devicePixelRatio;
}
// Region keys use source pixels, including when a card is rotated or flipped.
// A tile window carries its exact grid step, even for odd-sized edge tiles.
function regionInfo(key) {
  const [side, x, y, w, h, step] = key.split(",").map(Number);
  return { side, x, y, w, h, step, density: step ? 1 / step : Math.min(1, side / Math.max(w, h)) };
}
function containsViewport(key, i, rect, guard = 0) {
  if (!key) return false;
  const { x, y, w, h } = regionInfo(key);
  const [left, top, right, bottom] = rect;
  return right > left && bottom > top &&
    (x === 0 || x + guard <= left) && (y === 0 || y + guard <= top) &&
    (x + w === i.baseW || x + w - guard >= right) &&
    (y + h === i.baseH || y + h - guard >= bottom);
}
function detailRegion(i, p, rect, targeted) {
  const [left, top, right, bottom] = rect;
  if (right <= left || bottom <= top) return null;
  const scale = sourceScale(i);
  const minDensity = Math.min(1, scale) * 0.97;
  // Request the next window before panning reaches the previous border.
  const guard = Math.min(right - left, bottom - top) * 0.05;
  const reusable = (key) => key && containsViewport(key, i, rect, guard) &&
    regionInfo(key).density >= minDensity;
  for (const key of [p.regionKey, p.detail, ...p.flights]) if (reusable(key)) return key;
  for (const entry of recentImages.values()) {
    if (entry.p === p && typeof entry.key === "string" && reusable(entry.key)) return entry.key;
  }
  // Align both ends to a stable source grid. Moving the viewport slightly
  // reuses the same key, and a wheel burst preloads one sharper step.
  const canTile = media.get(i.asset)?.ext !== "psd";
  const need = scale * (targeted ? 1.3 : 1);
  let step = [8, 4, 2, 1].find((d) => d * need <= 1) || 1;
  function interval(lo, hi, size, step) {
    const pad = (hi - lo) * 0.18;
    const grid = 32 * step;
    const start = Math.max(0, Math.floor((lo - pad) / grid) * grid);
    const end = Math.min(size, Math.ceil((hi + pad) / grid) * grid);
    return [start, end - start];
  }
  let [x, w] = interval(left, right, i.baseW, step);
  let [y, h] = interval(top, bottom, i.baseH, step);
  // At 4K, keep full detail if only the overscan exceeds the output limit.
  function fitWindow(lo, hi, size, start, length) {
    const limit = step * 4096;
    if (length <= limit || Math.ceil(hi) - Math.floor(lo / step) * step > limit)
      return [start, length];
    const center = (lo + hi - limit) / 2;
    const first = Math.max(0, Math.ceil((hi - limit) / step) * step);
    const pos = Math.max(first, Math.floor(center / step) * step);
    return [pos, Math.min(limit, size - pos)];
  }
  [x, w] = fitWindow(left, right, i.baseW, x, w);
  [y, h] = fitWindow(top, bottom, i.baseH, y, h);
  // A very large viewport can exceed the output limit. Prefer coverage
  // over a sharper window that would stop halfway across the screen.
  while (canTile && step < 8 && Math.max(w, h) > 4096 * step) {
    step *= 2;
    [x, w] = interval(left, right, i.baseW, step);
    [y, h] = interval(top, bottom, i.baseH, step);
  }
  const span = Math.max(w, h);
  if (canTile && span <= 4096 * step)
    return [Math.ceil(span / step), x, y, w, h, step].join(",");
  const pixels = span * need;
  return [pixels > 2048 ? 4096 : previewSize(pixels), x, y, w, h].join(",");
}
function removeRegion(node) {
  const p = node.preview;
  if (!p.region) return;
  remember(p, p.regionKey, p.region);
  p.region = p.regionKey = null;
  activeRegions.delete(node);
  p.box.replaceChildren(p.image);
}
function showRegion(node, image, key) {
  const p = node.preview, i = p.item;
  // A decode can finish between the wheel event and the next scheduler pass.
  // Re-check the live camera before swapping an already decoded image.
  if (!p.image || !containsViewport(key, i, sourceBounds(i))) {
    remember(p, key, image);
    if (p.detail === key) p.detail = null;
    return;
  }
  if (p.region) remember(p, p.regionKey, p.region);
  const { x, y, w, h } = regionInfo(key);
  Object.assign(image.style, {
    left: (x * 100) / i.baseW + "%",
    top: (y * 100) / i.baseH + "%",
    width: (w * 100) / i.baseW + "%",
    height: (h * 100) / i.baseH + "%",
  });
  // Exactly one layer: adjacent alpha edges and translucent PNG pixels
  // cannot be double-blended, and no low/high resolution join is visible.
  p.region = image;
  p.regionKey = key;
  p.retryKey = null;
  activeRegions.add(node);
  p.box.replaceChildren(image);
}
function showLevel(p, image, level) {
  if (p.image !== image) remember(p, p.level, p.image);
  p.image = image;
  p.level = level;
  if (level === p.floor) p.small = image;
  if (!p.region) p.box.replaceChildren(image);
}
function refreshPreviews(moving = false) {
  if (!moving) clearTimeout(previewTimer);
  previewQueue = [];
  previewBatch++;
  const anchor = zoomAnchor && performance.now() < zoomUntil ? zoomAnchor : null;
  const z = cam[2],
    ratio = z * devicePixelRatio;
  const current = new Map(items.map((i) => [i.id, i]));
  for (const node of previewNodes) {
    const i = current.get(Number(node.dataset.id)),
      p = node.preview;
    if (!i) continue;
    p.item = i;
    const [x, y] = screen([i.x, i.y]);
    const sin = Math.abs(Math.sin(i.angle)),
      cos = Math.abs(Math.cos(i.angle));
    const rx = ((cos * i.w + sin * i.h) * z) / 2,
      ry = ((cos * i.h + sin * i.w) * z) / 2;
    const visible = x + rx >= 0 && x - rx <= innerWidth && y + ry >= 0 && y - ry <= innerHeight;
    const px = Math.max(i.w, i.h) * ratio;
    const targeted =
      anchor && Math.abs(x - anchor[0]) <= rx + 1 && Math.abs(y - anchor[1]) <= ry + 1;
    prepareTiles(node, i, !!targeted || (visible && px > 2048));
    const baseSide = Math.max(i.baseW, i.baseH),
      tier = bridgeSize(i);
    // The overview should cost the same for a gigapixel image as for a
    // small photo. Large boards open at screen resolution, not source size.
    p.floor ??= Math.min(
      previewNodes.size >= 32 ? 160 : 512,
      previewSize(Math.max(160, px * 2)),
    );
    const predicted = targeted ? Math.max(1024, px * 2.1) : px * (moving ? 0.9 : 1.05);
    p.wanted = visible ? Math.max(p.floor, previewSize(Math.min(predicted, baseSide))) : p.floor;
    if (targeted && tier) p.wanted = Math.max(p.wanted, tier);
    const detail = visible && px > 2048 && baseSide > 2048 && !p.noRegion;
    const rect = detail ? sourceBounds(i) : null;
    if (p.region && (!detail || !containsViewport(p.regionKey, i, rect))) removeRegion(node);
    p.detail = detail ? detailRegion(i, p, rect, !!targeted) : null;
    if (p.detail) {
      // Keep a decent whole-image fallback for pans, but do not block a crop
      // on a 2048 bridge that may itself need a full PNG decode.
      p.wanted = Math.max(p.level, tier || 1024);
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
  pumpPreviews();
}
// Detail work runs independently from whole-image previews. During a burst
// keep only the latest desired crop behind each in-flight decode.
let runningRegions = 0;
function enqueuePreview(node, i) {
  const p = node.preview;
  if (!previewNodes.has(node) || !i) return;
  const key = p.detail;
  const area = i.baseW * i.baseH;
  const pixels = media.get(i.asset)?.ext === "png" ? Math.min(area, 32000000) : area;
  // A fast zoom can overtake a slow source decode. Let the newest focused
  // crop start immediately, within the same global two-window budget.
  if (p.image && key && key !== p.regionKey && !p.flights.has(key) && !p.noRegion) {
    const cached = takeRecent(p, key);
    if (cached) showRegion(node, cached, key);
    else if (p.queuedRegion !== previewBatch && (!p.flights.size || p.priority >= 10000)) {
      previewQueueDirty = true;
      p.queuedRegion = previewBatch;
      const r = regionInfo(key);
      const tiled = r.step && prepared.get(i.asset)?.ready;
      previewQueue.push({
        node, key, level: 0,
        pixels: tiled ? r.side ** 2 : pixels,
        priority: p.priority + 14000,
      });
    }
  }
  if (p.queuedLevel === previewBatch) return;
  const level = !p.small ? p.floor : p.level < p.wanted && p.broken !== p.wanted ? p.wanted : 0;
  if (!level || p.broken === level || p.levels.has(level)) return;
  const cached = takeRecent(p, level);
  if (cached) {
    showLevel(p, cached, level);
    return;
  }
  // A pending hover/bridge decode need not hold up a sharper wheel target.
  // Keep at most one extra request, within the same global pixel budget.
  if (p.levels.size && (p.priority < 10000 || p.levels.size >= 2 ||
      level <= Math.max(...p.levels))) return;
  p.queuedLevel = previewBatch;
  previewQueueDirty = true;
  previewQueue.push({
    node, key: level, level, pixels,
    priority: p.priority + (level === p.floor ? 0 : 3000),
  });
}
function pumpPreviews() {
  if (previewQueueDirty) {
    previewQueue.sort((a, b) => b.priority - a.priority);
    previewQueueDirty = false;
  }
  while (previewQueue.length) {
    // Allow a viewport request to bypass a full thumbnail queue. Bound large
    // decodes and reserve space for a second image when the pointer moves.
    const idx = previewQueue.findIndex((job) =>
      (job.level ? runningPreviews < previewLimit + (job.priority >= 10000 ? 1 : 0)
        : runningRegions < 2) &&
      (!runningPreviews || decodingPixels + job.pixels <= decodeBudget ||
        job.pixels <= 4000000 || (!job.level && !runningRegions && job.pixels <= 32000000)));
    if (idx < 0) break;
    const [{ node, key, level, pixels }] = previewQueue.splice(idx, 1);
    const p = node.preview, i = p.item;
    if (!previewNodes.has(node) || !i) continue;
    let spec = key;
    if (level) {
      p.queuedLevel = null;
      if (p.levels.has(level) || p.levels.size >= 2 || level <= p.level) continue;
      p.levels.add(level);
      // Populate both sizes with one source decode on a cold zoom.
      if (!p.skipWarm && level === p.floor && p.wanted > level && p.wanted >= 1024 &&
          media.get(i.asset)?.ext !== "psd" && p.priority >= 10000)
        spec = level + "&warm=" + p.wanted;
    } else {
      p.queuedRegion = null;
      if (p.flights.has(key) || p.detail !== key || p.regionKey === key) continue;
      p.flights.add(key);
      runningRegions++;
      const { x, y, w, h, step } = regionInfo(key);
      if (step) spec = "window," + [step, x, y, w, h].join(",");
    }
    runningPreviews++;
    decodingPixels += pixels;
    const image = new Image();
    image.decoding = "async";
    if (!level || p.priority >= 10000) image.fetchPriority = "high";
    image.src = src(i) + "?preview=" + spec;
    image.decode()
      .then(() => {
        if (!previewNodes.has(node)) return;
        if (level === p.floor || (level && p.wanted > p.level && level > p.level))
          showLevel(p, image, level);
        else if (!level && p.detail === key) showRegion(node, image, key);
        else if (!level && p.detail && containsViewport(key, p.item, sourceBounds(p.item)) &&
            regionInfo(key).density > (p.regionKey ? regionInfo(p.regionKey).density :
              p.level / Math.max(p.item.baseW, p.item.baseH))) {
          // A wider request from earlier in this zoom can improve the visible
          // picture while its finer replacement is still in flight.
          showRegion(node, image, key);
        } else remember(p, key, image);
      })
      .catch(() => {
        if (!previewNodes.has(node) || (!level && p.detail !== key)) return;
        if (level === p.floor && spec !== level) {
          p.skipWarm = true;
          return;
        }
        p.broken = key;
        if (level === p.floor) {
          media.get(i.asset).noPreview = true;
          node.dataset.asset = "-1";
          render();
        } else if (!level) {
          p.noRegion = true;
          p.detail = null;
          p.wanted = 2048;
          if (p.retryKey !== key) {
            p.retryKey = key;
            p.retryTimer = setTimeout(() => {
              if (!previewNodes.has(node)) return;
              p.noRegion = false;
              schedulePreviews();
            }, 350);
          }
        }
      })
      .finally(() => {
        runningPreviews--;
        decodingPixels -= pixels;
        if (level) p.levels.delete(level);
        else {
          runningRegions--;
          p.flights.delete(key);
        }
        enqueuePreview(node, p.item);
        pumpPreviews();
      });
  }
  scheduleTiles();
}
