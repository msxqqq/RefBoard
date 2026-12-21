"use strict";

// GifPlayer: hybrid native / exact GIF playback.
//
// Two visual elements are owned by every player and share one presentation
// style (class + inline styles):
//
//   native   <img class="animation" src=url> runs Chromium's own GIF animation.
//            Used for ordinary 1x, looped playback starting at frame 0. It has
//            no ImageDecoder and no per-frame canvas cache. gifTimeline's frame
//            start times drive a virtual clock. Only the selected player needs
//            per-frame UI updates; other native players sample on demand.
//   precise  <canvas class="animation"> painted from ImageDecoder.VideoFrames.
//            Used for pause, step, seek, rate != 1, loop == false and non-zero
//            starts. Pausing freezes the current <img> frame onto the canvas
//            immediately, then asynchronously decodes the exact playhead frame.
//            The decoder (full-frame cache) is closed whenever the player is
//            paused or inactive and unselected; times/duration are kept so it
//            can be recreated on demand.
//
// `element` is always the current visual element, so the board can use
// `player.element` (or node.firstElementChild) for prepend/place()/export. The
// player swaps the attached element itself when the path changes and copies the
// inline presentation style from place(), so a switch does not drop transform,
// filter, opacity, clip-path or z-index. `refresh()` re-mounts the active
// element if an external caller prepended the old placeholder after a switch.
//
// Active (screen culling / window hidden):
//   setActive(false) freezes at the current logical position, stops all ticks,
//   drops the animated <img> for the frozen canvas frame and closes the decoder
//   when the player is unselected. paused state is never changed by setActive.
//   setActive(true) while paused only restores the frozen frame (no decoder).
//   setActive(true) while playing resumes an unselected, native-capable loop
//   from 0 with a fresh <img> (no decoder); the selected player resumes exactly
//   from the saved position and returns to native at a loop boundary once it is
//   no longer selected. Non-native-capable unselected players (rate != 1,
//   loop == false, finite GIF loop count) keep their position and resume
//   precisely.
//
// Saved scenes: when item.animate === true and rate === 1 and loop === true,
// a non-zero item.time is ignored on open and playback starts at 0 natively;
// only a paused item restores its exact timestamp.
//
// Dense boards use a 240px long-edge preview for small looping GIFs.
// Only that tier samples time. It never uses source frame numbers for decoding.
// Metadata, cache hits and cold transcodes have independent queues so a slow
// FFmpeg job cannot block a warm preview. No queue owns a playback slot.
function gifWorkQueue(limit) {
  let running = 0;
  const waiting = [];
  function pump() {
    while (running < limit && waiting.length) {
      const { run, resolve, reject } = waiting.shift();
      running++;
      Promise.resolve().then(run).then(resolve, reject).finally(() => {
        running--;
        pump();
      });
    }
  }
  return (run, urgent = false) => new Promise((resolve, reject) => {
    const entry = { run, resolve, reject };
    if (urgent) waiting.unshift(entry);
    else waiting.push(entry);
    pump();
  });
}
const readGifMetadata = gifWorkQueue(4);
const readGifCache = gifWorkQueue(6);
const buildGifCache = gifWorkQueue(3);
// A full-timeline palette pass can buffer hundreds of scaled frames. Serialize
// these cold HD jobs, leaving cache hits and live playback independent.
const buildGifDetail = gifWorkQueue(1);
const freezeGifFrame = gifWorkQueue(3);
// Independent first-frame queues keep the pointer target out of a backlog of
// neighbouring cards. Slots are released immediately after the first paint.
const focusGifDetail = gifWorkQueue(1);
const prepareGifDetail = gifWorkQueue(1);
const readBackgroundGifPart = gifWorkQueue(3);
const GIF_PART_BYTES = 4 * 1024 * 1024;
const largeGif = size => size > GIF_PART_BYTES && typeof ReadableStream === "function";

// The custom WebView protocol materializes each response in Rust and again in
// Chromium. Bound that cost per dispatch and start decoding before EOF. Keep
// compressed parts as blobs so the next native loop needs no second disk read.
// Keep just the leading range of one hovered original. A fast sweep over
// many cards must not issue a request per pointermove or start a decoder.
let hoverGif = null, hoverGifTimer = 0, hoverGifRead = null;
function warmGif(player) {
  if (hoverGif === player) return;
  clearTimeout(hoverGifTimer);
  hoverGifRead?.controller.abort();
  hoverGifRead = null;
  hoverGif = player;
  if (!player) return;
  hoverGifTimer = setTimeout(() => {
    if (player.disposed || !player.active || player.paused || !player.proxyInUse ||
        player.detailJob || player.originalUrl || !largeGif(player.sourceBytes)) return;
    const controller = new AbortController();
    const promise = fetch(player.url, {
      headers: {Range: "bytes=0-" + (GIF_PART_BYTES - 1)}, priority: "low", signal: controller.signal,
    }).then(async response => {
      if (response.status !== 206) {
        response.body?.cancel?.();
        return null;
      }
      return {response, data: await response.arrayBuffer()};
    }).catch(() => null);
    hoverGifRead = {controller, promise};
  }, 100);
}
function gifParts(url, size, signal, complete, priority = false) {
  let offset = 0;
  const parts = [];
  return new ReadableStream({
    async pull(controller) {
      const last = Math.min(size, offset + GIF_PART_BYTES) - 1;
      const read = async () => {
        if (signal.aborted) throw signal.reason;
        const response = await fetch(url, {
          signal, headers: {Range: "bytes=" + offset + "-" + last},
        });
        if (!response.ok) throw Error("GIF 分段读取失败");
        return {response, data: await response.arrayBuffer()};
      };
      let first;
      if (!offset && hoverGifRead && hoverGif?.url === url) {
        const cached = hoverGifRead;
        hoverGifRead = null;
        first = await cached.promise;
      }
      const {response, data} = first || await (priority ? read() : readBackgroundGifPart(read));
      if (signal.aborted) throw signal.reason;
      const full = response.status === 200 && offset === 0 && data.byteLength === size;
      if (!full && (response.status !== 206 || data.byteLength !== last - offset + 1 ||
          response.headers.get("content-range") !== "bytes " + offset + "-" + last + "/" + size))
        throw Error("GIF 分段范围不匹配");
      if (complete) parts.push(new Blob([data]));
      offset += data.byteLength;
      controller.enqueue(new Uint8Array(data));
      if (offset === size) {
        controller.close();
        if (complete) complete(new Blob(parts, {type: "image/gif"}));
        parts.length = 0;
      }
    },
    cancel() { parts.length = 0; },
  });
}
async function gifFileBlob(url, size, signal) {
  const stream = gifParts(url, size, signal, null);
  return new Response(stream, {headers: {"Content-Type": "image/gif"}}).blob();
}

// Find the presentation interval containing the playhead. Both GIF delays
// and video time stamps may be irregular.
function frameAt(times, seconds) {
  let low = 0,
    high = times.length;
  while (low < high) {
    const mid = (low + high) >>> 1;
    if (times[mid] <= seconds + 0.000001) low = mid + 1;
    else high = mid;
  }
  return Math.max(0, low - 1);
}

// Read the graphic control delays without decoding the entire animation.
// GIF stores them in centiseconds. Match Chromium for 0 / 1 tick delays.
// `loops` is the raw NETSCAPE2.0/ANIMEXTS1.0 repeat count (0 = loop forever).
function gifTimeline(buffer) {
  const bytes = new Uint8Array(buffer);
  const palette = (flags) => (flags & 128 ? 6 << (flags & 7) : 0);
  let pos = 13 + palette(bytes[10]);
  const width = bytes[6] | (bytes[7] << 8);
  const height = bytes[8] | (bytes[9] << 8);
  const times = [];
  let ticks = 0,
    delay = 10,
    loops = 0;
  while (pos < bytes.length && bytes[pos] !== 0x3b) {
    if (bytes[pos] === 0x21) {
      if (bytes[pos + 1] === 0xf9) {
        delay = bytes[pos + 4] | (bytes[pos + 5] << 8);
        if (delay < 2) delay = 10;
      } else if (bytes[pos + 1] === 0xff && bytes[pos + 2] === 0x0b && pos + 18 < bytes.length) {
        // Application extension: an 11 byte identifier followed by sub-blocks.
        let name = "";
        for (let i = 0; i < 11; i++) name += String.fromCharCode(bytes[pos + 3 + i]);
        if ((name === "NETSCAPE2.0" || name === "ANIMEXTS1.0") && bytes[pos + 14] === 3)
          loops = bytes[pos + 16] | (bytes[pos + 17] << 8);
      }
      pos += 2;
    } else if (bytes[pos] === 0x2c) {
      times.push(ticks / 100);
      ticks += delay;
      delay = 10;
      pos += 11 + palette(bytes[pos + 9]);
    } else {
      throw Error("GIF 图像块无效");
    }
    while (pos < bytes.length) {
      const length = bytes[pos++];
      if (!length) break;
      pos += length;
    }
  }
  if (!times.length || pos > bytes.length) throw Error("无法读取 GIF 帧");
  return { times, duration: ticks / 100, loops, width, height };
}

// Validate the lightweight `?meta` timeline (same shape as gifTimeline's
// result). Anything malformed returns null so fetchTimeline falls back to
// downloading and parsing the full GIF, keeping older servers compatible.
function timelineFromMeta(meta) {
  if (!meta || typeof meta !== "object") return null;
  const { times, duration, loops, width, height } = meta;
  if (!Array.isArray(times) || !times.length) return null;
  if (typeof duration !== "number" || !Number.isFinite(duration) || duration <= 0) return null;
  if (typeof width !== "number" || !Number.isFinite(width) || width <= 0) return null;
  if (typeof height !== "number" || !Number.isFinite(height) || height <= 0) return null;
  if (typeof loops !== "number" || !Number.isFinite(loops) || loops < 0) return null;
  const out = new Array(times.length);
  let last = -Infinity;
  for (let i = 0; i < times.length; i++) {
    const t = times[i];
    if (typeof t !== "number" || !Number.isFinite(t) || t < 0 || t < last - 0.000001) return null;
    out[i] = t;
    last = t;
  }
  if (last > duration + 0.000001) return null;
  return { times: out, duration, loops, width, height };
}

// How close to 0 a playhead must be to start a fresh native animation.
const START_EPSILON = 0.001;
const GIF_OVERVIEW = 240;
const PROXY_RACE_MS = 120;
// Adaptive GIF ladder: same widths as the video ladder, each tier keeps the
// original frame count and delays so adjacent tiers stay frame-synchronized.
const GIF_TIER_WIDTHS = [480, 640, 800, 960, 1200, 1440, 1920, 2560];
const GIF_TIER_DOWNGRADE = 1.15;
const GIF_TIER_FADE_MS = 140;
function chooseGifTierWidth(needWidth, currentWidth, widths) {
  const candidate = widths.find((width) => width >= needWidth) ?? null;
  if (currentWidth === null || currentWidth === undefined || currentWidth === 0) {
    if (candidate === null) return 0;
    return needWidth <= candidate / GIF_TIER_DOWNGRADE ? candidate : 0;
  }
  if (candidate === currentWidth) return currentWidth;
  if (candidate === null) return 0;
  if (candidate > currentWidth) return candidate;
  return needWidth <= candidate / GIF_TIER_DOWNGRADE ? candidate : currentWidth;
}

class GifPlayer {
  // Tests may shorten the proxy startup race.
  static PROXY_RACE_MS = PROXY_RACE_MS;

  constructor(canvas, url, item, autoplay, loop, changed) {
    this.canvas = canvas;
    this.url = url;
    this.changed = changed;
    this._loop = item.loop ?? loop;
    this._playbackRate = item.rate || 1;
    this.paused = true;
    this.index = 0;
    this.displayed = -1;
    this.controller = new AbortController();
    this.context = canvas.getContext("2d");
    this.element = canvas; // current visual element: <canvas> or <img>
    this.image = null; // native <img> currently driving the animation, if any
    this.mode = "precise"; // "native" | "precise"
    this.exact = false; // true once pause/seek/step/rate/loop entered exact rendering
    this._selected = false;
    this.dense = false;
    this.nativeTimer = 0;
    this.detailJob = null;
    this.zoomMoving = false;
    this.zoomTarget = false;
    this.cachedTiers = new Set();
    this.sourceBytes = 0;
    this.originalUrl = null;
    this.nativeRead = null;
    this.decoderRead = null;
    this.active = true;
    this.error = false;
    this.disposed = false;
    this.sized = false; // the canvas has a frame-sized backing store
    this.announced = false;
    this.timeline = null;
    this.times = undefined;
    this.duration = undefined;
    this.timelinePromise = null;
    this.decoder = null;
    this.decoderPromise = null;
    this.decoderToken = 0;
    this.decoderUrl = this.url;
    this.decoderTier = 0;
    this.resumeTimes = null;
    this.preparing = null;
    this.drawing = false;
    this.tickId = 0;
    this.startedAt = 0;
    this.nativeOrigin = null;
    this.nativeToken = 0;
    this.nativePending = false;
    this.loadingTier = 0;
    this.nativeHandoff = null;
    this.poster = null;
    // Adaptive GIF ladder state: per-width blob URLs and the wanted/active tier
    // (0 = the original GIF).
    this.proxyTiers = new Map();
    this.nativeTier = 0;
    this.wantedTier = 0;
    this.recentTiers = [];
    this.proxyFrozenWidth = 0;
    this.sourceWidth = item.baseW || item.w || 0;
    this.sourceHeight = item.baseH || item.h || 0;
    this.proxyObjectUrl = null;
    this.proxyInUse = false; // current native <img> is playing a proxy tier
    this.proxyFrozen = false; // canvas currently holds a proxy-resolution freeze
    this.proxyFailed = false;
    this.proxyWanted = null;
    this.proxyEdge = null; // last display long edge in device px
    this.proxyExplicit = false; // retarget() supplied the authoritative size
    this.allowOriginal = true;
    // Original GIF logical screen size (from gifTimeline/?meta). The proxy img
    // can be much smaller, so the board uses these for item dimensions.
    this.width = undefined;
    this.height = undefined;

    // A saved playing GIF can reopen with a mid-cycle timestamp. Restarting at
    // 0 keeps ordinary 1x/loop playback on the native path; a paused item (or a
    // non-1x/non-looping one) restores its exact timestamp instead.
    const restartNative =
      autoplay && item.animate === true && this._playbackRate === 1 && this._loop === true;
    this.position = restartNative ? 0 : item.time || 0;

    if (autoplay) {
      this.play().catch(() => this.failed());
    } else if (this.position > 0) {
      // A non-zero start is an exact seek/restore from the first frame.
      this.exact = true;
      this.prepare().catch(() => this.failed());
    } else {
      // Large boards only need a single still for unselected GIFs.
      this.showPoster();
    }
  }

  get selected() {
    return this._selected;
  }
  set selected(value) {
    if (this._selected === value) return;
    this._selected = value;
    if (value && (this.paused || !this.canPlayNative())) this.restoreOriginalDecoder();
    this.resolveWantedTier();
    this.scheduleNative();
  }
  get loop() {
    return this._loop;
  }
  set loop(value) {
    value = !!value;
    if (this._loop === value) return;
    this._loop = value;
    this.retune();
  }
  get playbackRate() {
    return this._playbackRate;
  }
  set playbackRate(value) {
    const rate = Number(value);
    if (!Number.isFinite(rate) || rate < 0 || this._playbackRate === rate) return;
    this._playbackRate = rate;
    this.retune();
  }
  get currentTime() {
    if (
      this.mode === "native" &&
      !this.paused &&
      this.nativeOrigin != null &&
      this.times &&
      this.duration
    )
      return this.nativeTime(performance.now());
    return this.position;
  }
  set currentTime(time) {
    if (this.disposed || this.error) return;
    let next = Number(time);
    if (!Number.isFinite(next)) return;
    if (this.duration != null) next = Math.min(next, this.duration);
    next = Math.max(0, next);
    this.cancelNativeStart();
    this.restoreOriginalDecoder();
    cancelAnimationFrame(this.tickId);
    this.tickId = 0;
    // Any seek leaves native playback for the exact renderer. Freeze the
    // current <img> frame first so the canvas never flashes blank while the
    // decoder for the target frame is being prepared.
    if (this.mode === "native") this.snapshotNative();
    this.exact = true;
    this.position = next;
    this.startedAt = performance.now();
    this.index = this.times ? frameAt(this.times, next) : 0;
    this.changed?.();
    if (!this.active) return;
    if (this.paused) {
      this.prepare().catch(() => this.failed());
    } else {
      this.paint();
      this.scheduleTick();
      this.prepare().catch(() => this.failed());
    }
  }

  // -------------------------------------------------------------------------
  // Native <img> path
  // -------------------------------------------------------------------------
  canPlayNative() {
    if (this.disposed || this.error) return false;
    if (this._playbackRate !== 1 || !this._loop) return false;
    // A finite GIF loop count would make <img> stop while our virtual clock
    // kept looping, so those rare files stay on the exact renderer.
    return !this.timeline || this.timeline.loops === 0;
  }
  atStart() {
    return this.position <= START_EPSILON;
  }
  canSwitchToNative() {
    return !this.selected && this.canPlayNative() && !this.nativePending;
  }
  nativeTime(now) {
    if (!this.duration || this.nativeOrigin == null) return 0;
    const time = Math.max(0, now - this.nativeOrigin) / 1000 % this.duration;
    return time < 0 ? time + this.duration : time;
  }
  cancelNativeStart() {
    this.cancelDetail();
    this.nativeRead?.abort();
    this.nativeRead = null;
    clearTimeout(this.nativeTimer);
    this.nativeTimer = 0;
    this.nativeToken++;
    this.loadingTier = 0;
    this.nativePending = false;
  }

  // -------------------------------------------------------------------------
  // Missing tiers fall back to the source, whose timeline stays authoritative.
  // -------------------------------------------------------------------------
  get proxyReady() {
    const state = this.wantedTier ? this.proxyTiers.get(this.wantedTier) : null;
    return !!state?.objectUrl;
  }
  get proxyStatus() {
    const state = this.wantedTier ? this.proxyTiers.get(this.wantedTier) : null;
    if (state) return state.status;
    return this.proxyFailed ? "failed" : "idle";
  }
  measureDisplayEdge() {
    const el = this.element;
    if (!el || typeof el.getBoundingClientRect !== "function") return null;
    try {
      const rect = el.getBoundingClientRect();
      const width = rect.width || 0;
      const height = rect.height || 0;
      if (width > 0 && height > 0) {
        const ratio =
          typeof devicePixelRatio === "number" && devicePixelRatio > 0 ? devicePixelRatio : 1;
        return Math.max(width, height) * ratio;
      }
    } catch {}
    return null;
  }
  tierState(width) {
    let state = this.proxyTiers.get(width);
    if (!state) {
      state = {
        status: "idle",
        controller: null,
        promise: null,
        objectUrl: null,
        aborted: false,
        error: null,
      };
      this.proxyTiers.set(width, state);
    }
    return state;
  }
  wantedTierForEdge(edge, sourceWidth, sourceHeight) {
    const widths = GIF_TIER_WIDTHS.filter((width) => width < sourceWidth - 1);
    if (!widths.length) return 0;
    const aspect = sourceWidth > 0 && sourceHeight > 0 ? sourceWidth / sourceHeight : 1;
    const need = Math.max(0, edge) * Math.min(1, aspect);
    return chooseGifTierWidth(need, this.wantedTier || null, widths);
  }
  // Measure the element when the board has not supplied an authoritative size
  // (for example a player used outside the board). A hot tier can start on the
  // first play; a cold tier falls back to the original until its loop boundary.
  resolveWantedTier() {
    if (this.disposed) return this.wantedTier || 0;
    let edge = this.proxyExplicit ? this.proxyEdge : null;
    if (edge == null) {
      edge = this.measureDisplayEdge();
      if (edge != null) this.proxyEdge = edge;
    }
    if (edge != null) {
      const sourceWidth = this.width || this.sourceWidth || 0;
      const sourceHeight = this.height || this.sourceHeight || 0;
      const small = !this.allowOriginal || edge <= (this.wantedTier === GIF_OVERVIEW ? 340 : 290);
      const benefit = Math.max(sourceWidth, sourceHeight) > GIF_OVERVIEW ||
        (this.times && this.times.length > this.duration * 15);
      if (this.selected) {
        this.wantedTier = 0;
      } else if (this.dense && small && benefit && this.canPlayNative() &&
          this.times?.length > 1 && this.times[this.times.length - 1] >= 0.07) {
        this.wantedTier = GIF_OVERVIEW;
      } else if (sourceWidth > GIF_TIER_WIDTHS[0]) {
        this.wantedTier =
          this.allowOriginal === false
            ? GIF_TIER_WIDTHS.find((width) => width < sourceWidth - 1) || 0
            : this.wantedTierForEdge(edge, sourceWidth, sourceHeight);
      } else if (sourceWidth > 0) {
        this.wantedTier = 0;
      }
    }
    if (this.proxyFailed) return 0;
    const wanted = this.wantedTier || 0;
    if (this.proxyTiers.get(wanted)?.status === "failed") return 0;
    // During a wheel burst read hits immediately, but do not launch an
    // FFmpeg process for each transient width on the way to the final one.
    if (wanted && this.active && !this.paused && this.timeline && this.canPlayNative() &&
        (!this.zoomMoving || this.cachedTiers.has(wanted)))
      this.requestProxyTier(wanted);
    return wanted;
  }
  // Board-facing hint (safe to call on every settle/view):
  //   retarget(cssLongEdge)       css long edge; current devicePixelRatio is applied
  //   retarget(item, zoom, dpr)   Math.max(item.w, item.h) * zoom * dpr
  //   retarget(..., allowOriginal) when false, stay on the smallest proxy tier
  //                                (used for culled / off-screen GIFs)
  //   retarget()                  measure the element itself
  // A ready full-timeline tier can take over at the current position.
  // The overview is adopted only at the next loop boundary.
  retarget(itemOrEdge, zoom = 1, dpr, allowOriginal = true, dense = false,
      targeted = false, moving = false) {
    if (this.disposed) return (this.wantedTier || 0) > 0;
    const ratio =
      typeof dpr === "number" && dpr > 0
        ? dpr
        : typeof devicePixelRatio === "number" && devicePixelRatio > 0
          ? devicePixelRatio
          : 1;
    let edge = null;
    if (typeof itemOrEdge === "number" && Number.isFinite(itemOrEdge)) {
      edge = Math.max(0, itemOrEdge) * ratio;
    } else if (
      itemOrEdge &&
      typeof itemOrEdge === "object" &&
      Number.isFinite(itemOrEdge.w) &&
      Number.isFinite(itemOrEdge.h)
    ) {
      edge = Math.max(itemOrEdge.w, itemOrEdge.h) * (zoom > 0 ? zoom : 1) * ratio;
    } else {
      edge = this.measureDisplayEdge();
    }
    if (edge == null) return this.resolveWantedTier() > 0;
    this.proxyEdge = edge;
    this.proxyExplicit = true;
    const sourceWidth =
      this.width ||
      (itemOrEdge && Number.isFinite(itemOrEdge.baseW) ? itemOrEdge.baseW : 0) ||
      (itemOrEdge && Number.isFinite(itemOrEdge.w) ? itemOrEdge.w : 0) ||
      this.sourceWidth ||
      0;
    const sourceHeight =
      this.height ||
      (itemOrEdge && Number.isFinite(itemOrEdge.baseH) ? itemOrEdge.baseH : 0) ||
      (itemOrEdge && Number.isFinite(itemOrEdge.h) ? itemOrEdge.h : 0) ||
      this.sourceHeight ||
      0;
    if (sourceWidth > 0) {
      this.sourceWidth = sourceWidth;
      this.sourceHeight = sourceHeight;
    }
    const hintChanged = this.zoomTarget !== targeted || this.zoomMoving !== moving ||
      this.allowOriginal !== allowOriginal;
    this.zoomTarget = targeted;
    this.zoomMoving = moving;
    this.allowOriginal = allowOriginal !== false;
    const previous = this.wantedTier;
    const densityChanged = this.dense !== dense;
    this.dense = dense;
    const wanted = this.resolveWantedTier();
    this.proxyWanted = wanted > 0;
    if (previous !== this.wantedTier || densityChanged || hintChanged) {
      this.pruneProxyTiers();
      this.scheduleNative();
    }
    if ((!wanted || wanted > this.proxyFrozenWidth) && this.mode === "precise" &&
        this.paused && this.active && this.proxyFrozen && (this.zoomTarget || !this.dense || !wanted)) {
      // Let a zoomed paused card bypass the background pause corrections.
      this.exact = true;
      this.prepare().catch(() => this.failed());
    }
    return wanted > 0;
  }
  warmFallback() {
    const width = GIF_TIER_WIDTHS[0];
    return this.wantedTier === GIF_OVERVIEW && !this.cachedTiers.has(GIF_OVERVIEW) &&
      this.cachedTiers.has(width) && this.proxyTiers.get(width)?.status !== "failed" ? width : 0;
  }
  requestProxyTier(width) {
    if (!width || this.disposed || this.proxyFailed) return null;
    if (
      typeof fetch !== "function" ||
      typeof URL === "undefined" ||
      typeof URL.createObjectURL !== "function"
    ) {
      this.proxyFailed = true;
      return null;
    }
    const state = this.tierState(width);
    if (state.objectUrl) return Promise.resolve(state.objectUrl);
    if (state.promise) return state.promise;
    const controller = new AbortController();
    state.status = "loading";
    state.controller = controller;
    state.aborted = false;
    state.error = null;
    const enqueue = this.cachedTiers.has(width) ? readGifCache :
      width === GIF_OVERVIEW ? buildGifCache : buildGifDetail;
    state.promise = enqueue(async () => {
      try {
        // A wheel gesture or a closed board can make a queued request obsolete.
        if (state.aborted || this.disposed || !this.active || this.paused ||
            (width !== this.wantedTier && width !== this.warmFallback())) {
          this.proxyTiers.delete(width);
          return null;
        }
        const file = this.url + "?proxy=" + width;
        const signal = controller.signal;
        // Know the size before pulling a large tier across the WebView bridge.
        // Cold encodes complete on HEAD, without transferring their output.
        const probe = width >= GIF_TIER_WIDTHS[0] && typeof ReadableStream === "function";
        let response = await fetch(file, {signal, method: probe ? "HEAD" : "GET"});
        if (!response.ok) throw Error("GIF 代理不可用");
        const bytes = Number(response.headers?.get("content-length")) || 0;
        if (state.aborted || this.disposed || this.proxyTiers.get(width) !== state) return null;
        let objectUrl;
        if (largeGif(bytes) && probe) {
          state.fileBytes = bytes;
          objectUrl = file;
        } else {
          state.fileBytes = 0;
          if (probe) response = await fetch(file, {signal});
          if (!response.ok) throw Error("GIF 代理不可用");
          const blob = await response.blob();
          if (!blob?.size) throw Error("GIF 代理为空");
          objectUrl = URL.createObjectURL(blob);
        }
        if (state.aborted || this.disposed || this.proxyTiers.get(width) !== state) {
          try {
            URL.revokeObjectURL(objectUrl);
          } catch {}
          return null;
        }
        state.objectUrl = objectUrl;
        state.status = "ready";
        this.cachedTiers.add(width);
        this.pruneProxyTiers();
        if (this.wantedTier === width) this.scheduleNative();
        return state.objectUrl;
      } catch (error) {
        if (state.aborted || this.disposed || this.proxyTiers.get(width) !== state) return null;
        state.status = "failed";
        state.error = error;
        // One damaged tier must not disable every other resolution.
        if (this.wantedTier === width) this.scheduleNative();
        return null;
      } finally {
        if (this.proxyTiers.get(width) === state) state.controller = null;
      }
    }, this.zoomTarget);
    state.promise.catch(() => {});
    return state.promise;
  }
  failProxy(width, error) {
    const state = this.tierState(width);
    if (state.objectUrl) URL.revokeObjectURL(state.objectUrl);
    state.objectUrl = null;
    state.status = "failed";
    state.error = error;
    this.cachedTiers.delete(width);
  }
  dropOriginal() {
    if (this.originalUrl) URL.revokeObjectURL(this.originalUrl);
    this.originalUrl = null;
  }
  saveGifBlob(tier, blob) {
    if (this.disposed || !blob.size) return;
    if (!tier) {
      this.originalUrl ??= URL.createObjectURL(blob);
      return;
    }
    const state = this.proxyTiers.get(tier);
    if (state?.fileBytes && state.status === "ready") {
      state.objectUrl = URL.createObjectURL(blob);
      state.fileBytes = 0;
    }
  }
  abortProxy() {
    this.dropOriginal();
    for (const state of this.proxyTiers.values()) {
      state.aborted = true;
      try {
        state.controller?.abort();
      } catch {}
      if (state.objectUrl) {
        try {
          URL.revokeObjectURL(state.objectUrl);
        } catch {}
        state.objectUrl = null;
      }
    }
    this.proxyTiers.clear();
    this.proxyObjectUrl = null;
    this.proxyInUse = false;
  }
  async pickNativeSource(token) {
    if (this.proxyFailed) return 0;
    let wanted = this.resolveWantedTier();
    if (!wanted) return 0;
    const state = this.tierState(wanted);
    if (state.objectUrl) return wanted;
    // An older board may already have hundreds of 480px tiers. Use these
    // during the first overview build instead of opening full-size sources.
    const fallback = this.warmFallback();
    if (state.promise) {
      // Hot tier: use it right away. Cold tier (FFmpeg generation may take
      // seconds): start the original now and adopt the tier at a loop boundary.
      let timer;
      const timeout = new Promise((resolve) => {
        timer = setTimeout(resolve, GifPlayer.PROXY_RACE_MS ?? PROXY_RACE_MS);
      });
      const candidates = [state.promise, timeout];
      if (fallback) candidates.push(this.requestProxyTier(fallback));
      await Promise.race(candidates);
      clearTimeout(timer);
    }
    if (this.disposed || token !== this.nativeToken || this.paused) return null;
    wanted = this.resolveWantedTier();
    if (wanted && this.proxyTiers.get(wanted)?.objectUrl) return wanted;
    if (wanted === GIF_OVERVIEW && fallback && this.proxyTiers.get(fallback)?.objectUrl)
      return fallback;
    return 0;
  }
  shouldRetargetNative() {
    const wanted = this.resolveWantedTier();
    if (this.proxyFailed) return this.nativeTier !== 0;
    if (!wanted) return this.nativeTier !== 0;
    const state = this.proxyTiers.get(wanted);
    if (!state || !state.objectUrl) {
      // A large cold tier may still be generating. Rather than showing an
      // upscaled smaller image indefinitely, fall back to the original at the
      // loop boundary. Once the tier arrives, a resolution change
      // adopts it immediately from the original.
      return this.allowOriginal !== false && this.nativeTier > 0 && wanted >= 800 && wanted > this.nativeTier;
    }
    return wanted !== this.nativeTier;
  }
  // Called at a loop boundary: reload the native <img> from
  // the preferred tier and restart position at 0.
  restartNativeForSource() {
    if (
      this.disposed ||
      this.error ||
      this.paused ||
      this.mode !== "native" ||
      !this.active ||
      !this.image ||
      this.nativePending
    )
      return;
    this.position = 0;
    this.index = 0;
    const token = ++this.nativeToken;
    const resume = () => {
      if (token !== this.nativeToken) return;
      if (this.disposed || this.paused || this.mode !== "native" || !this.active || !this.image)
        return;
      this.resumeNativeOld();
    };
    this.startNative(token, this.image).then((ok) => {
      if (!ok) resume();
    }, resume);
  }
  // The source reload failed: keep the already-loaded <img> and restart its
  // virtual clock at 0. A later loop boundary retries if still mismatched.
  resumeNativeOld() {
    this.nativeOrigin = performance.now();
    this.position = 0;
    this.index = 0;
    this.displayed = 0;
    this.startedAt = this.nativeOrigin;
    this.scheduleNative();
  }
  // Fade the incoming tier <img> in over the outgoing one. Both images start
  // at the loop boundary and are driven by Chromium's own GIF decoder; the
  // old layer is removed only once the new one is fully opaque.
  beginNativeHandoff(oldImg, img) {
    const baseStyle = oldImg.style.cssText;
    const baseClass = oldImg.className;
    img.className = baseClass;
    img.style.cssText = baseStyle;
    img.style.position = "absolute";
    img.style.left = "0";
    img.style.top = "0";
    img.style.width = "100%";
    img.style.height = "100%";
    img.style.opacity = "0";
    if (!img.classList.contains("animation")) img.classList.add("animation");
    oldImg.after(img);
    const h = { old: oldImg, img, baseStyle, baseClass, anim: null, timer: 0 };
    this.nativeHandoff = h;
    this.element = img;
    const opacity = oldImg.style.opacity || "1";
    if (typeof img.animate === "function") {
      try {
        h.anim = img.animate([{ opacity: 0 }, { opacity }], {
          duration: GIF_TIER_FADE_MS,
          easing: "linear",
        });
        h.anim.finished.then(
          () => {
            if (this.nativeHandoff === h) this.completeNativeHandoff();
          },
          () => {},
        );
        return;
      } catch {}
    }
    h.timer = setTimeout(() => {
      if (this.nativeHandoff === h) this.completeNativeHandoff();
    }, GIF_TIER_FADE_MS);
  }
  completeNativeHandoff() {
    const h = this.nativeHandoff;
    if (!h) return;
    this.nativeHandoff = null;
    if (h.timer) clearTimeout(h.timer);
    if (h.anim) {
      try {
        h.anim.cancel();
      } catch {}
    }
    const old = h.old;
    const latestStyle = old && old.isConnected ? old.style.cssText : h.baseStyle;
    const latestClass = old && old.isConnected ? old.className : h.baseClass;
    if (old) {
      old.onload = old.onerror = null;
      old.remove();
    }
    if (h.img && h.img.isConnected) {
      h.img.style.cssText = latestStyle;
      h.img.className = latestClass;
      if (!h.img.classList.contains("animation")) h.img.classList.add("animation");
    }
    this.pruneProxyTiers();
  }
  rememberTier(tier) {
    if (!tier) return;
    this.recentTiers = [tier, ...(this.recentTiers || []).filter((width) => width !== tier)].slice(
      0,
      3,
    );
  }
  pruneProxyTiers() {
    const keep = new Set();
    if (this.nativeTier) keep.add(this.nativeTier);
    if (this.loadingTier) keep.add(this.loadingTier);
    if (this.wantedTier) keep.add(this.wantedTier);
    if (this.decoderTier) keep.add(this.decoderTier);
    if (this.nativePending) keep.add(this.warmFallback());
    if (!this.dense) for (const width of this.recentTiers) keep.add(width);
    for (const [width, state] of this.proxyTiers) {
      if (keep.has(width) || state.status !== "ready") continue;
      if (state.objectUrl) {
        try {
          URL.revokeObjectURL(state.objectUrl);
        } catch {}
        state.objectUrl = null;
      }
      state.status = "idle";
      state.promise = null;
      state.controller = null;
      state.error = null;
    }
  }

  // Create a fresh animated <img>, wait for it (and the timeline) and swap it
  // in as the visual element. The virtual clock starts when the image loads.
  async startNative(token = ++this.nativeToken, fadeFrom = null) {
    if (this.disposed || this.error || this.paused || !this.active) return false;
    this.completeNativeHandoff();
    this.cancelDetail();
    this.nativeRead?.abort();
    this.nativeRead = null;
    this.nativeToken = token;
    clearTimeout(this.nativeTimer);
    this.nativeTimer = 0;
    this.nativePending = true;
    cancelAnimationFrame(this.tickId);
    this.tickId = 0;
    // The caller only reaches here at the start of a loop. While the image is
    // loading the playhead waits at 0; the canvas keeps showing the last frame.
    this.position = 0;
    this.index = 0;
    this.startedAt = performance.now();
    // Metadata includes cache availability. Wait for it before racing a
    // transcode against the original, avoiding two simultaneous full reads.
    try {
      await this.loadTimeline();
    } catch (error) {
      if (this.nativeToken === token) this.nativePending = false;
      throw error;
    }
    if (!this.canPlayNative()) {
      if (this.nativeToken === token) this.nativePending = false;
      return false;
    }
    let img = null;
    let chosenTier = 0;
    let loadedAt = 0;
    for (let attempt = 0; attempt < 3 && !img; attempt++) {
      // A pending start is allowed to finish after setActive(false): the board
      // needs its load/mediaready event (addAssets dimensions); startNative
      // freezes the arrived frame instead of ticking.
      if (this.disposed || token !== this.nativeToken || this.paused || this.error) {
        if (this.nativeToken === token) this.nativePending = false;
        return false;
      }
      const chosen = await this.pickNativeSource(token);
      if (chosen == null || this.disposed || token !== this.nativeToken || this.paused) {
        if (this.nativeToken === token) this.nativePending = false;
        return false;
      }
      const state = chosen ? this.proxyTiers.get(chosen) : null;
      const bytes = chosen ? state?.fileBytes : this.originalUrl ? 0 : this.sourceBytes;
      let src = chosen ? state?.objectUrl : this.originalUrl || this.url;
      if (!src) continue;
      if (largeGif(bytes)) {
        const read = new AbortController();
        this.nativeRead = read;
        this.loadingTier = chosen;
        try {
          const blob = await gifFileBlob(src, bytes, read.signal);
          if (this.disposed || token !== this.nativeToken || this.paused) return false;
          this.saveGifBlob(chosen, blob);
          src = chosen ? state.objectUrl : this.originalUrl;
        } catch {
          if (read.signal.aborted || token !== this.nativeToken) return false;
          // Keep the standard image request as a fallback on older engines.
        } finally {
          if (this.nativeRead === read) this.nativeRead = null;
        }
      }
      const next = new Image();
      next.alt = "";
      next.draggable = false;
      let at = 0;
      const loaded = new Promise((resolve, reject) => {
        next.onload = () => {
          at = performance.now();
          resolve();
        };
        next.onerror = () => reject(Error("GIF 读取失败"));
      });
      this.loadingTier = chosen;
      next.src = src;
      try {
        await loaded;
      } catch (error) {
        next.onload = next.onerror = null;
        if (chosen !== 0 && !this.disposed) {
          // Fetching the proxy worked but Chromium could not decode it. Treat
          // it as permanently unavailable and fall back to the original.
          this.failProxy(chosen, error);
          continue;
        }
        if (this.nativeToken === token) this.nativePending = false;
        throw error;
      } finally {
        if (token === this.nativeToken) this.loadingTier = 0;
      }
      next.onload = next.onerror = null;
      if (
        this.disposed ||
        token !== this.nativeToken ||
        this.paused ||
        this.error ||
        !this.canPlayNative() ||
        !this.atStart() ||
        !this.times
      ) {
        if (this.nativeToken === token) this.nativePending = false;
        return false;
      }
      // The display (or the proxy's readiness) may have changed while loading.
      const wantNow = this.resolveWantedTier();
      if (wantNow !== chosen && attempt < 2 &&
          (!wantNow || this.proxyTiers.get(wantNow)?.objectUrl)) continue;
      img = next;
      chosenTier = chosen;
      loadedAt = at;
    }
    if (!img) {
      if (this.nativeToken === token) this.nativePending = false;
      throw Error("GIF 读取失败");
    }
    this.nativePending = false;
    this.image = img;
    this.rememberTier(this.nativeTier);
    this.nativeTier = chosenTier;
    if (chosenTier) this.dropOriginal();
    this.rememberTier(chosenTier);
    this.proxyInUse = chosenTier !== 0;
    this.proxyObjectUrl = chosenTier
      ? this.proxyTiers.get(chosenTier)?.objectUrl || null
      : null;
    this.nativeOrigin = loadedAt || performance.now();
    this.mode = "native";
    this.exact = false;
    this.decoderUrl = this.url;
    this.decoderTier = 0;
    this.resumeTimes = null;
    // Drop the frame cache; the native image owns playback from here on.
    this.decoderToken++;
    this.closeDecoder();
    const fade =
      fadeFrom && fadeFrom !== img && fadeFrom.isConnected && this.element === fadeFrom
        ? fadeFrom
        : null;
    if (fade) this.beginNativeHandoff(fade, img);
    else this.showElement(img);
    this.releaseCanvas();
    this.pruneProxyTiers();
    const now = performance.now();
    this.position = this.nativeTime(now);
    this.index = frameAt(this.times, this.position);
    this.displayed = this.index;
    this.announceLoad();
    this.changed?.();
    if (!this.active) {
      // The board culled the clip while its <img> was loading. Finish the load
      // so readiness (load -> mediaready and naturalWidth) is still reported,
      // then keep only a frozen canvas frame: no animation tick, no decoder.
      this.snapshotNative();
      this.changed?.();
      return true;
    }
    this.scheduleNative();
    return true;
  }

  // Chromium advances every native image independently. Only the playback
  // bar needs a frame callback. A pending source change gets one wakeup at
  // the next loop boundary; stable unselected players have no JS clock.
  scheduleNative() {
    this.updateDetail();
    if (this.mode !== "native" || this.disposed || this.paused || !this.active || this.nativePending)
      return;
    cancelAnimationFrame(this.tickId);
    this.tickId = 0;
    clearTimeout(this.nativeTimer);
    this.nativeTimer = 0;
    if (this.selected) this.tickId = requestAnimationFrame(this.nativeTick);
    if (!this.duration || !this.shouldRetargetNative()) return;
    const remaining = this.duration - this.nativeTime(performance.now());
    this.nativeTimer = setTimeout(() => {
      this.nativeTimer = 0;
      if (this.mode === "native" && !this.disposed && !this.paused && this.active &&
          this.shouldRetargetNative()) this.restartNativeForSource();
    }, Math.ceil(remaining * 1000));
  }

  nativeTick = (now) => {
    this.tickId = 0;
    if (!this.selected || this.disposed || this.paused || this.mode !== "native" || !this.active) return;
    this.position = this.nativeTime(now);
    const index = frameAt(this.times, this.position);
    if (index !== this.index) {
      this.index = index;
      this.displayed = index;
      this.changed?.();
    }
    if (this.mode === "native" && this.selected && !this.paused && this.active && !this.disposed)
      this.tickId = requestAnimationFrame(this.nativeTick);
  };

  // Stop the native image at the live virtual time, freeze its current frame
  // onto the canvas and make the canvas the visual element. The caller decides
  // whether to prepare the decoder, start the precise tick or stay frozen.
  snapshotNative() {
    const now = performance.now();
    this.cancelNativeStart();
    cancelAnimationFrame(this.tickId);
    this.tickId = 0;
    if (this.times && this.nativeOrigin != null) {
      const time = this.nativeTime(now);
      this.position = time;
      this.index = frameAt(this.times, time);
    }
    this.exact = true;
    this.freezeNative();
    return now;
  }
  // Draw the current <img> frame onto the canvas. `displayed` becomes -1 so a
  // later precise paint always decodes the exact playhead frame (the browser's
  // presented frame can be one frame away from the virtual clock).
  freezeNative() {
    const img = this.image;
    const wasProxy = this.proxyInUse;
    this.mode = "precise";
    this.nativeOrigin = null;
    this.showElement(this.canvas);
    let frozen = false;
    if (img && img.complete && img.naturalWidth) {
      try {
        this.draw(img, -1);
        frozen = true;
      } catch {}
    }
    this.image = null;
    this.proxyFrozenWidth = wasProxy ? this.nativeTier : 0;
    this.proxyInUse = false;
    this.proxyFrozen = wasProxy && frozen;
    this.displayed = -1;
  }
  // Leave native playback at the live position because rate or loop changed.
  leaveNativeForPrecise() {
    if (this.mode !== "native") return;
    const now = this.snapshotNative();
    this.decoderUrl = this.url;
    this.decoderTier = 0;
    this.changed?.();
    if (this.paused || !this.active) return;
    this.startedAt = now;
    this.paint();
    this.scheduleTick();
    this.prepare().catch(() => this.failed());
  }
  // null = keep playing, 0 = original, positive = full-timeline proxy.
  // Only upgrades need a mid-loop switch. Downgrades can wait until wrap.
  detailTier() {
    if (!this.active || this.paused || this.nativePending || !this.times || !this.duration ||
        !this.canPlayNative() || typeof ImageDecoder !== "function") return null;
    const current = this.mode === "native" ? this.nativeTier : this.decoderTier;
    if (!current) return null;
    if (this.selected) return 0;
    if (!this.allowOriginal || (this.zoomMoving && !this.zoomTarget)) return null;
    const wanted = this.wantedTier;
    if (!wanted) return 0;
    if (wanted === GIF_OVERVIEW || wanted <= current) return null;
    if (this.detailJob?.tier === 0 && this.zoomMoving) return 0;
    const state = this.proxyTiers.get(wanted);
    if (state?.objectUrl) return state.nativeOnly ? 0 : wanted;
    // Wait for a local cache hit, never for a cold transcode. Keep an
    // already-running original read across intermediate wheel widths.
    if (this.detailJob?.tier === 0) return 0;
    if (this.cachedTiers.has(wanted) && state?.status === "loading") return null;
    // A cold tier on a neighbouring card should not start a full-size
    // decoder alongside the pointer target. Keep animating its current layer.
    if (this.dense && !this.zoomTarget && this.proxyEdge < 800) return null;
    return 0;
  }
  cancelDetail() {
    const job = this.detailJob;
    if (!job) return;
    this.detailJob = null;
    job.controller.abort();
    try { job.decoder?.close(); } catch {}
  }
  updateDetail() {
    const tier = this.detailTier();
    const focused = this.selected || this.zoomTarget;
    if (this.detailJob?.tier === tier && (!focused || this.detailJob.focused || this.detailJob.started))
      return;
    this.cancelDetail();
    if (tier == null) return;
    const job = {tier, focused, controller: new AbortController(), decoder: null, started: false};
    this.detailJob = job;
    const enqueue = focused ? focusGifDetail : prepareGifDetail;
    enqueue(() => this.prepareDetail(job)).catch(() => {
      // A failed standby must never turn a playing GIF into an error card.
      // The native timer can still retry the source at the next wrap.
    });
  }
  detailTime(now = performance.now()) {
    // Wheel input and decoding can finish between two rAF callbacks. Both
    // renderers must use the same live clock when committing a 1x upgrade.
    if (this.mode === "native") return this.nativeTime(now);
    return (this.position + Math.max(0, now - this.startedAt) / 1000) % this.duration;
  }
  async prepareDetail(job) {
    const live = () => this.detailJob === job && this.detailTier() === job.tier;
    let image;
    try {
      if (!live()) return;
      if (!job.focused && this.dense) {
        // Keep one background handoff per refresh even with memory cache hits.
        await new Promise(resolve => requestAnimationFrame(resolve));
        if (!live()) return;
      }
      job.started = true;
      const tier = job.tier;
      const state = tier ? this.proxyTiers.get(tier) : null;
      const url = tier ? state?.objectUrl : this.originalUrl || this.url;
      if (!url) return;
      const bytes = tier ? state?.fileBytes : this.originalUrl ? 0 : this.sourceBytes;
      const signal = job.controller.signal;
      const streaming = largeGif(bytes) && !this.disableStream;
      let decoder;
      job.streaming = streaming;
      if (streaming) {
        const stream = gifParts(url, bytes, signal, blob => {
          if (!signal.aborted) this.saveGifBlob(tier, blob);
        }, job.focused);
        decoder = new ImageDecoder({data: stream, type: "image/gif", preferAnimation: true});
        decoder.completed?.catch(() => {});
      } else {
        let data;
        if (largeGif(bytes)) {
          const blob = await gifFileBlob(url, bytes, signal);
          if (!live()) return;
          this.saveGifBlob(tier, blob);
          data = await blob.arrayBuffer();
        } else {
          const response = await fetch(url, {signal, priority: "high"});
          if (!response.ok || !live()) return;
          data = await response.arrayBuffer();
        }
        if (!live()) return;
        decoder = new ImageDecoder({
          data, type: "image/gif", preferAnimation: true, transfer: [data],
        });
      }
      job.decoder = decoder;
      await decoder.tracks.ready;
      if (!live()) return;
      const track = decoder.tracks.selectedTrack;
      if ((!streaming || decoder.complete) && track?.frameCount && track.frameCount !== this.times.length) {
        // A legacy proxy with a different timeline is safe for native loops
        // only. Never pass source indices into it, even during a fast zoom.
        if (tier) {
          this.tierState(tier).nativeOnly = true;
          this.updateDetail();
        }
        return;
      }
      // Request the live frame after reading the source. Decoding a late
      // frame may have to replay many GIF deltas, so catch up once before
      // committing. The existing layer keeps animating throughout.
      let target = frameAt(this.times, this.detailTime());
      for (let attempt = 0; attempt < 2; attempt++) {
        ({image} = await decoder.decode({frameIndex: target}));
        if (!live()) return;
        const latest = frameAt(this.times, this.detailTime());
        if (latest === target || attempt === 1) break;
        image.close();
        image = null;
        target = latest;
      }
      const now = performance.now();
      const position = this.detailTime(now);
      this.draw(image, target);
      job.decoder = null;
      this.detailJob = null;
      this.cancelNativeStart();
      cancelAnimationFrame(this.tickId);
      this.completeNativeHandoff();
      this.showElement(this.canvas);
      this.image = null;
      this.nativeOrigin = null;
      this.mode = "precise";
      this.exact = true;
      this.decoderToken++;
      this.closeDecoder();
      this.decoder = decoder;
      this.decoderRead = streaming ? job.controller : null;
      this.decoderPromise = null;
      this.preparing = null;
      this.resumeTimes = null;
      this.decoderUrl = tier ? state.objectUrl : this.url;
      this.decoderTier = this.nativeTier = tier;
      if (tier) this.dropOriginal();
      this.rememberTier(tier);
      this.proxyInUse = tier !== 0;
      this.proxyObjectUrl = tier ? url : null;
      this.proxyFrozenWidth = 0;
      this.position = position;
      this.index = frameAt(this.times, position);
      this.startedAt = now;
      this.scheduleTick();
      if (this.index !== target) this.paint();
      this.changed?.();
      this.pruneProxyTiers();
    } catch (error) {
      // Some WebView builds only support complete buffers in ImageDecoder.
      if (live() && !this.disableStream && job.streaming) {
        this.disableStream = true;
        this.cancelDetail();
        this.updateDetail();
      }
    } finally {
      image?.close();
      if (this.detailJob === job) this.cancelDetail();
    }
  }

  // -------------------------------------------------------------------------
  // Exact ImageDecoder + canvas path
  // -------------------------------------------------------------------------
  loadTimeline() {
    if (this.timeline) return Promise.resolve(this.timeline);
    if (this.timelinePromise) return this.timelinePromise;
    const task = readGifMetadata(() => this.disposed ? null : this.fetchTimeline());
    this.timelinePromise = task;
    task.catch(() => {
      if (this.timelinePromise === task) this.timelinePromise = null;
    });
    return task;
  }
  async fetchTimeline() {
    // `?meta` returns the timeline as lightweight JSON so startup never has to
    // download 30 full GIFs just to read frame delays. A missing endpoint
    // (404), non-JSON body or malformed payload falls back to the full GIF.
    let timeline = null;
    try {
      timeline = await this.fetchMetaTimeline();
    } catch (error) {
      if (this.disposed || this.controller.signal.aborted) throw error;
    }
    if (!timeline) {
      if (this.disposed) return null;
      const response = await fetch(this.url, { signal: this.controller.signal });
      if (!response.ok) throw Error("GIF 读取失败");
      const data = await response.arrayBuffer();
      if (this.disposed) return null;
      timeline = gifTimeline(data);
    }
    if (this.disposed) return null;
    this.timeline = timeline;
    this.times = timeline.times;
    this.duration = timeline.duration;
    // Logical screen size of the original GIF.
    this.width = timeline.width;
    this.height = timeline.height;
    this.sourceWidth = timeline.width;
    this.sourceHeight = timeline.height;
    this.resolveWantedTier();
    this.position = Math.max(0, Math.min(this.position, this.duration));
    this.index = frameAt(this.times, this.position);
    this.changed?.();
    return timeline;
  }
  async fetchMetaTimeline() {
    const response = await fetch(this.url + "?meta", { signal: this.controller.signal });
    if (!response.ok) return null;
    // An older server answers unknown queries with the full image/gif body.
    // Do not download that 6MB just to fail JSON.parse; fall back immediately.
    const type =
      response.headers && typeof response.headers.get === "function"
        ? response.headers.get("content-type") || ""
        : "";
    if (type && !/json/i.test(type)) {
      try {
        response.body?.cancel?.();
      } catch {}
      return null;
    }
    let meta;
    try {
      meta = await response.json();
    } catch {
      return null;
    }
    this.sourceBytes = Number(meta?.bytes) || 0;
    if (Array.isArray(meta?.cached)) this.cachedTiers = new Set(meta.cached);
    return timelineFromMeta(meta);
  }
  ensureDecoder() {
    if (this.disposed || this.error || this.mode !== "precise") return Promise.resolve(null);
    if (this.decoder) return Promise.resolve(this.decoder);
    if (this.decoderPromise) return this.decoderPromise;
    const token = ++this.decoderToken;
    const task = this.createDecoder(token);
    this.decoderPromise = task;
    const clear = () => {
      if (this.decoderPromise === task) this.decoderPromise = null;
    };
    task.then(clear, clear);
    return task;
  }
  async createDecoder(token) {
    const timeline = await this.loadTimeline();
    if (
      !timeline ||
      this.disposed ||
      this.error ||
      token !== this.decoderToken ||
      this.mode !== "precise"
    )
      return null;
    const signal = this.controller.signal;
    const state = this.decoderTier ? this.proxyTiers.get(this.decoderTier) : null;
    const url = this.decoderTier ? state?.objectUrl || this.decoderUrl : this.originalUrl || this.url;
    const bytes = this.decoderTier ? state?.fileBytes : this.originalUrl ? 0 : this.sourceBytes;
    let data;
    if (largeGif(bytes)) {
      const blob = await gifFileBlob(url, bytes, signal);
      if (this.disposed || token !== this.decoderToken) return null;
      data = await blob.arrayBuffer();
    } else {
      const response = await fetch(url, {signal});
      if (!response.ok) throw Error("GIF 读取失败");
      data = await response.arrayBuffer();
    }
    if (
      this.disposed ||
      this.error ||
      token !== this.decoderToken ||
      this.mode !== "precise"
    )
      return null;
    // Bulk resume bridges the remainder of a loop on the cached preview.
    // Its frame indices differ from the original, so map by its own timestamps.
    this.resumeTimes = this.decoderTier === GIF_OVERVIEW ? gifTimeline(data).times : null;
    const decoder = new ImageDecoder({
      data,
      type: "image/gif",
      preferAnimation: true,
      transfer: [data],
    });
    try {
      await decoder.tracks.ready;
      if (
        this.disposed ||
        this.error ||
        token !== this.decoderToken ||
        this.mode !== "precise"
      ) {
        decoder.close();
        return null;
      }
      this.decoder = decoder;
      return decoder;
    } catch (error) {
      try {
        decoder.close();
      } catch {}
      throw error;
    }
  }
  restoreOriginalDecoder() {
    if (!this.decoderTier) return;
    this.decoderToken++;
    this.closeDecoder();
    this.decoderPromise = null;
    this.preparing = null;
    this.decoderTier = 0;
    this.decoderUrl = this.url;
    this.resumeTimes = null;
    this.displayed = -1;
    this.proxyInUse = false;
    this.proxyFrozen = true;
  }
  closeDecoder() {
    this.decoderRead?.abort();
    this.decoderRead = null;
    const decoder = this.decoder;
    this.decoder = null;
    if (decoder) {
      try {
        decoder.close();
      } catch {}
    }
  }

  // Public preparation entry point (board calls this when an item is selected
  // and before frame stepping). It only loads the timeline while the player is
  // on the native path or has not entered exact rendering yet; creating an
  // ImageDecoder here would cache every frame of a normally-playing GIF.
  prepare() {
    if (this.disposed || this.error) return Promise.resolve();
    if (this.preparing) return this.preparing;
    const task = this.doPrepare();
    this.preparing = task;
    const done = () => {
      if (this.preparing === task) this.preparing = null;
      this.releaseIfIdle();
    };
    task.then(done, done);
    return task;
  }
  async doPrepare() {
    if (this.disposed || this.error) return;
    await this.loadTimeline();
    if (
      this.disposed ||
      this.error ||
      this.mode !== "precise" ||
      !this.exact ||
      !this.active
    )
      return;
    await this.ensureDecoder();
    if (
      this.disposed ||
      this.error ||
      this.mode !== "precise" ||
      !this.active ||
      !this.decoder
    )
      return;
    if (this.paused) await this.paint();
  }

  // Decode/draw the frame at this.index. Only the newest target is kept when
  // the slider outruns the decoder; stale in-flight frames are skipped.
  async paint() {
    if (this.disposed || this.error || this.mode !== "precise") return;
    if (this.sized && this.displayed === this.index) return;
    if (this.drawing) return;
    this.drawing = true;
    let token = this.decoderToken;
    try {
      if (!this.times) await this.loadTimeline();
      if (this.disposed || this.mode !== "precise" || !this.times) return;
      const pending = this.ensureDecoder();
      token = this.decoderToken;
      const decoder = await pending;
      if (!decoder || decoder !== this.decoder || this.disposed || this.mode !== "precise") return;
      while (
        !this.disposed &&
        this.mode === "precise" &&
        !this.error &&
        decoder === this.decoder &&
        this.displayed !== this.index
      ) {
        const target = this.index;
        const frameIndex = this.resumeTimes ? frameAt(this.resumeTimes, this.position) : target;
        if (this.resumeTimes && this.displayed >= 0 &&
            frameAt(this.resumeTimes, this.times[this.displayed]) === frameIndex) {
          this.displayed = target;
          break;
        }
        const { image } = await decoder.decode({ frameIndex });
        try {
          if (
            !this.disposed &&
            this.mode === "precise" &&
            decoder === this.decoder && (target === this.index || !this.paused)
          ) {
            this.draw(image, target);
          }
        } finally {
          image.close();
        }
        // Do not race a late background decoder through every missed frame.
        // Its next animation tick requests only the newest presentation time.
        if (this.dense && !this.paused && !this.selected && !this.zoomTarget) break;
      }
    } catch (error) {
      if (token !== this.decoderToken) return;
      if (this.decoderRead && !this.disableStream && !this.disposed && this.active) {
        this.disableStream = true;
        this.closeDecoder();
        this.decoderToken++;
        this.decoderPromise = null;
        return;
      }
      // A decoder closed by a switch to native (or dispose) is not a failure.
      if (!this.disposed && !this.error && this.mode === "precise") {
        window.__gifPaintErrors = window.__gifPaintErrors || [];
        window.__gifPaintErrors.push({
          url: this.url,
          tier: this.decoderTier,
          index: this.index,
          mode: this.mode,
          decoderUrl: this.decoderUrl,
          wanted: this.wantedTier,
          native: this.nativeTier,
          recent: [...(this.recentTiers || [])],
          stateUrl: this.proxyTiers.get(this.decoderTier)?.objectUrl,
          stateStatus: this.proxyTiers.get(this.decoderTier)?.status,
          message: String(error?.message || error),
        });
        this.failed();
      }
    } finally {
      this.drawing = false;
      if (token !== this.decoderToken && !this.disposed && this.active && this.mode === "precise" &&
          !this.error && this.displayed !== this.index) this.paint();
      this.releaseIfIdle();
    }
  }

  tick = (now) => {
    this.tickId = 0;
    if (this.disposed || this.paused || this.mode !== "precise" || !this.active) return;
    if (!this.times || !this.duration) {
      this.startedAt = now;
      this.tickId = requestAnimationFrame(this.tick);
      return;
    }
    const next = this.position + (Math.max(0, now - this.startedAt) * this._playbackRate) / 1000;
    this.startedAt = now;
    if (next >= this.duration) {
      if (!this._loop) {
        this.position = this.duration;
        this.index = frameAt(this.times, this.duration);
        this.changed?.();
        this.paint();
        this.pause();
        return;
      }
      if (this.canSwitchToNative()) {
        // Loop boundary: a fresh native <img> can take over from frame 0.
        this.position = 0;
        this.index = 0;
        this.switchToNativeAtLoop();
        return;
      }
      this.position = next % this.duration;
    } else {
      this.position = next;
    }
    const index = frameAt(this.times, this.position);
    const changed = index !== this.index;
    this.index = index;
    if (changed || this.displayed !== index) this.paint();
    if (changed && this.selected) this.changed?.();
    this.tickId = requestAnimationFrame(this.tick);
  };

  async switchToNativeAtLoop() {
    if (this.disposed || this.paused || !this.active || !this.canSwitchToNative()) {
      this.startPreciseTicking();
      return;
    }
    const token = ++this.nativeToken;
    const native = this.startNative(token);
    // Show frame 0 on the canvas while the fresh <img> loads. Without this the
    // last frame would stay frozen for the duration of the image request.
    this.paint();
    try {
      if (await native) return;
    } catch {}
    // Native was unavailable, cancelled or failed: keep playing precisely.
    if (this.disposed || this.paused || !this.active || this.mode !== "precise") return;
    this.startPreciseTicking();
  }
  startPreciseTicking() {
    if (
      this.disposed ||
      this.error ||
      this.paused ||
      !this.active ||
      this.mode !== "precise"
    )
      return;
    this.exact = true;
    this.startedAt = performance.now();
    this.paint();
    this.scheduleTick();
    this.prepare().catch(() => this.failed());
  }

  // Move the precise playhead forward to `now` without painting or ticking.
  // Used when deactivating, so an inactive player keeps an exact time snapshot.
  samplePrecise(now) {
    if (!this.times || !this.duration) return;
    let next = this.position + (Math.max(0, now - this.startedAt) * this._playbackRate) / 1000;
    this.startedAt = now;
    if (next >= this.duration) {
      if (this._loop) next %= this.duration;
      else {
        this.position = this.duration;
        this.index = frameAt(this.times, this.duration);
        this.paused = true;
        return;
      }
    }
    this.position = next;
    this.index = frameAt(this.times, next);
  }

  // -------------------------------------------------------------------------
  // Playback control
  // -------------------------------------------------------------------------
  play() {
    if (this.disposed || this.error) return Promise.resolve();
    if (!this.paused) {
      // A second play() while already running must not restart the animation.
      if (this.nativePending || this.mode === "native") return Promise.resolve();
      if (this.active && !this.tickId) return this.beginPlayback();
      return Promise.resolve();
    }
    this.paused = false;
    if (this.duration != null && this.position >= this.duration - 0.000001) {
      this.position = 0;
      this.index = 0;
    }
    if (!this.active) {
      // Keep the logical playing intent; setActive(true) will start the visual.
      this.changed?.();
      return Promise.resolve();
    }
    return this.beginPlayback();
  }
  async beginPlayback() {
    if (this.disposed || this.error || this.paused || !this.active) return;
    if (this.canPlayNative() && this.atStart()) {
      try {
        if (await this.startNative()) return;
      } catch {}
      if (this.disposed || this.error || this.paused || !this.active) return;
    }
    if (this.dense && !this.selected && this.canPlayNative() && !this.atStart() &&
        this.resolveWantedTier() === GIF_OVERVIEW) {
      const preview = this.proxyTiers.get(GIF_OVERVIEW)?.objectUrl;
      if (preview && !this.decoder && !this.decoderPromise && !this.preparing && !this.drawing) {
        this.decoderTier = GIF_OVERVIEW;
        this.decoderUrl = preview;
        this.proxyInUse = true;
        this.displayed = -1;
      }
    }
    await this.playPrecise();
  }
  async playPrecise() {
    if (this.disposed || this.error || this.paused || !this.active) return;
    if (this.mode === "native") this.leaveNativeForPrecise();
    this.mode = "precise";
    this.exact = true;
    try {
      await this.prepare();
    } catch {
      this.failed();
      return;
    }
    if (
      this.disposed ||
      this.error ||
      this.paused ||
      !this.active ||
      this.mode !== "precise"
    )
      return;
    if (this.duration != null && this.position >= this.duration - 0.000001) {
      this.position = 0;
      this.index = 0;
    }
    this.startedAt = performance.now();
    this.changed?.();
    this.paint();
    this.scheduleTick();
  }
  scheduleTick() {
    cancelAnimationFrame(this.tickId);
    this.tickId = requestAnimationFrame(this.tick);
  }
  pause() {
    if (this.disposed) return;
    if (!this.paused) {
      this.paused = true;
      this.cancelNativeStart();
      cancelAnimationFrame(this.tickId);
      this.tickId = 0;
      if (this.mode === "native") this.snapshotNative();
      this.restoreOriginalDecoder();
      this.exact = true;
      this.changed?.();
      // Snapshot immediately. Stagger full-resolution pause corrections so
      // pressing K on a large group cannot allocate every decoder at once.
      const correct = () => {
        if (this.active && this.paused && !this.disposed) return this.prepare();
      };
      if (this.active && this.dense && !this.selected)
        freezeGifFrame(correct).catch(() => {
          if (this.paused && !this.disposed) this.failed();
        });
      else correct()?.catch(() => this.failed());
    }
    this.releaseIfIdle();
  }

  // Called by the board when an item is culled off screen or the window hides.
  setActive(active) {
    active = !!active;
    if (this.disposed || this.active === active) return;
    if (!active) {
      this.active = false;
      this.dropOriginal();
      if (!this.paused) {
        if (this.mode === "native") {
          this.snapshotNative();
          this.changed?.();
        } else {
          const pending = this.nativePending;
          // A native <img> that is still loading is allowed to finish so its
          // load/naturalWidth readiness still reaches the board (addAssets
          // waits for the first frame). startNative() freezes it on arrival.
          if (!pending) this.cancelNativeStart();
          cancelAnimationFrame(this.tickId);
          this.tickId = 0;
          if (!pending && this.times && this.duration && this.startedAt) {
            const before = this.index;
            this.samplePrecise(performance.now());
            if (this.index !== before || this.paused) this.changed?.();
          }
        }
      } else {
        this.cancelNativeStart();
        cancelAnimationFrame(this.tickId);
        this.tickId = 0;
      }
      this.releaseIfIdle();
      return;
    }
    this.active = true;
    if (this.disposed || this.error || this.paused) {
      // Paused restore normally keeps the frozen frame and creates no decoder.
      // Only when there is no frame at all (poster failed / could not freeze)
      // fall back to an exact first frame.
      const noFrame = !this.sized && !this.poster && !this.drawing;
      // A frozen proxy frame may be small; when the restored view is
      // larger than the proxy threshold, repaint it from the original decoder.
      const wantedNow = this.resolveWantedTier();
      const lowRes =
        this.proxyFrozen && (wantedNow === 0 || wantedNow > (this.proxyFrozenWidth || 0));
      if (
        !this.error &&
        this.paused &&
        this.mode === "precise" &&
        (noFrame || lowRes) &&
        !this.drawing
      ) {
        this.exact = true;
        this.prepare().catch(() => this.failed());
      }
      return;
    }
    // A native start that was already loading will finish in its own time and
    // start ticking now that it is active again.
    if (this.nativePending) return;
    if (this.mode === "native") {
      this.scheduleNative();
      return;
    }
    if (this.selected) {
      // The one player the user is inspecting keeps exact time semantics.
      this.startPreciseTicking();
      return;
    }
    if (this.canPlayNative()) {
      // Resource-safe bulk resume: off-screen regular loops restart natively
      // from 0 and never allocate ImageDecoder frame caches.
      this.position = 0;
      this.index = 0;
      this.nativeOrigin = null;
      this.exact = false;
      this.beginPlayback();
    } else {
      this.startPreciseTicking();
    }
  }

  // Re-evaluate the rendering path when rate/loop changes.
  retune() {
    this.cancelDetail();
    this.restoreOriginalDecoder();
    if (this.disposed || this.error || this.paused || !this.active) return;
    if (this.mode === "native") {
      if (!this.canPlayNative()) this.leaveNativeForPrecise();
      return;
    }
    // Precise playback can return to native immediately when the playhead is
    // still at the start; otherwise the loop boundary does the switch.
    if (this.canPlayNative() && this.atStart())
      this.beginPlayback().catch(() => this.failed());
  }

  // The decoder caches every decoded frame, so it is closed whenever no exact
  // rendering is needed: paused or inactive, and not selected. times/duration
  // stay available so a later play/seek can recreate it on demand.
  releaseIfIdle() {
    if (this.disposed || this.mode === "native") return;
    if (this.selected || this.drawing || this.preparing || this.decoderPromise) return;
    if (!this.paused && this.active) return;
    this.closeDecoder();
  }

  // -------------------------------------------------------------------------
  // DOM / events
  // -------------------------------------------------------------------------
  showElement(el) {
    if (this.nativeHandoff && el !== this.nativeHandoff.img) this.completeNativeHandoff();
    const prev = this.element;
    if (prev && prev !== el) {
      // place() styles the first child; carry the presentation across a switch.
      el.className = prev.className;
      el.style.cssText = prev.style.cssText;
    }
    if (!el.classList.contains("animation")) el.classList.add("animation");
    this.element = el;
    if (!el.isConnected) {
      let anchor = null;
      if (prev && prev !== el && prev.isConnected) anchor = prev;
      else if (this.canvas !== el && this.canvas.isConnected) anchor = this.canvas;
      else if (this.image && this.image !== el && this.image.isConnected) anchor = this.image;
      if (anchor) anchor.replaceWith(el);
    }
    return el;
  }
  // Re-mount the active element if an external caller prepended the old
  // placeholder (or otherwise replaced it) after a path switch.
  refresh() {
    if (this.disposed) return this.element;
    const el = this.element;
    if (!el.isConnected) {
      let anchor = null;
      if (this.canvas !== el && this.canvas.isConnected) anchor = this.canvas;
      else if (this.image && this.image !== el && this.image.isConnected) anchor = this.image;
      if (anchor) {
        el.className = anchor.className;
        el.style.cssText = anchor.style.cssText;
        if (!el.classList.contains("animation")) el.classList.add("animation");
        anchor.replaceWith(el);
      }
    }
    return el;
  }
  releaseCanvas() {
    // A detached canvas holds no useful pixels in native mode; releasing its
    // backing store keeps the per-GIF footprint at zero while <img> plays.
    if (this.canvas.width) this.canvas.width = 0;
    if (this.canvas.height) this.canvas.height = 0;
    this.sized = false;
  }
  emit(type) {
    // The board historically listened on the canvas; newer integrations listen
    // on the active element. Both receive the synthetic event.
    for (const target of new Set([this.canvas, this.element])) {
      if (target && typeof target.dispatchEvent === "function")
        target.dispatchEvent(new Event(type));
    }
  }
  announceLoad() {
    if (this.announced || this.disposed) return;
    this.announced = true;
    this.emit("load");
  }
  showPoster() {
    if (this.disposed) return;
    const poster = new Image();
    this.poster = poster;
    poster.onload = () => {
      if (this.poster === poster) this.poster = null;
      if (this.disposed || this.error) return;
      // Never overwrite a real frame or a running animation.
      if (this.paused !== true || this.mode !== "precise" || this.sized) return;
      if (this.position > START_EPSILON) return;
      try {
        this.draw(poster, 0);
      } catch {}
    };
    poster.onerror = () => {
      if (this.poster === poster) this.poster = null;
      if (this.disposed || this.error || this.mode !== "precise") return;
      // A real frame or running playback already supplies pixels.
      if (this.sized || !this.paused) return;
      if (!this.active) {
        // The decoder path may already be loading the same GIF.
        if (this.timelinePromise || this.preparing || this.decoder) return;
        this.failed();
        return;
      }
      // No still available: decode frame 0 exactly instead of leaving the
      // canvas blank. This is the only time a resting player uses a decoder.
      this.exact = true;
      this.prepare()
        .then(() => {
          if (!this.disposed && !this.error && !this.sized && this.paused) this.failed();
        })
        .catch(() => this.failed());
    };
    poster.src = this.url + "?poster";
  }
  draw(image, index) {
    if (this.disposed) return;
    const c = this.canvas;
    const width = image.displayWidth || image.naturalWidth || image.width || c.width || 1;
    const height = image.displayHeight || image.naturalHeight || image.height || c.height || 1;
    // A frozen proxy frame is 640x360; the real decoder frame is 1920x1080.
    // Resize when the source resolution changes so exact frames stay sharp.
    if (!this.sized || c.width !== width || c.height !== height) {
      c.width = width;
      c.height = height;
      this.sized = true;
    }
    // Every GIF frame covers the backing store. Copy replaces transparent
    // pixels as well as opaque ones, without a separate full-surface clear.
    if (this.context.globalCompositeOperation !== "copy") this.context.globalCompositeOperation = "copy";
    this.context.drawImage(image, 0, 0, c.width, c.height);
    this.displayed = index;
    if (index >= 0) this.proxyFrozen = false;
    this.announceLoad();
  }
  failed() {
    if (this.disposed || this.controller.signal.aborted || this.error) return;
    this.error = true;
    this.paused = true;
    this.completeNativeHandoff();
    this.cancelNativeStart();
    cancelAnimationFrame(this.tickId);
    this.tickId = 0;
    this.decoderToken++;
    this.closeDecoder();
    this.abortProxy();
    this.changed?.();
    this.emit("error");
  }
  dispose() {
    if (this.disposed) return;
    this.disposed = true;
    if (hoverGif === this) warmGif(null);
    this.completeNativeHandoff();
    this.controller.abort();
    this.cancelNativeStart();
    this.decoderToken++;
    cancelAnimationFrame(this.tickId);
    this.tickId = 0;
    if (this.image) {
      this.image.onload = this.image.onerror = null;
      this.image = null;
    }
    if (this.poster) {
      this.poster.onload = this.poster.onerror = null;
      this.poster = null;
    }
    this.closeDecoder();
    this.abortProxy();
    this.decoderPromise = null;
    this.timelinePromise = null;
    this.preparing = null;
  }
}

function prepareFrames(playback, asset) {
  if (playback instanceof GifPlayer) return playback.prepare();
  // Duplicated video items share the media index, but have independent clocks.
  asset.indexPromise ??= fetch("/media/" + asset.id + "?frames")
    .then((response) => {
      if (!response.ok) throw Error("视频逐帧需要可用的 FFprobe 和视频时间戳");
      return response.json();
    })
    .catch((error) => {
      delete asset.indexPromise;
      throw error;
    });
  return asset.indexPromise.then((times) => {
    playback.times = times;
  });
}
