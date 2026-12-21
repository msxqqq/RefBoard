"use strict";
// Exercise the shipped player and board with deterministic native media events.
const { test } = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const board = fs.readFileSync(path.join(__dirname, "../ui/board.js"), "utf8");
const playback = fs.readFileSync(path.join(__dirname, "../ui/playback.js"), "utf8");
function part(start, end) {
  const a = board.indexOf(start), b = board.indexOf(end, a);
  assert.ok(a >= 0 && b > a, start);
  return board.slice(a, b);
}
const flush = () => new Promise(setImmediate);
// Ten 100ms frame headers, with empty pixel blocks for the timeline parser.
function preview() {
  const data = new Array(13).fill(0);
  for (let i = 0; i < 10; i++)
    data.push(33, 249, 4, 0, 10, 0, 0, 0, 44, 0, 0, 0, 0, 1, 0, 1, 0, 0, 2, 0);
  data.push(59);
  return new Uint8Array(data).buffer;
}
function fixture(count, cold = false, options = {}) {
  const items = Array.from({length: count}, (_, i) => ({
    id: i + 1, asset: i + 1, w: 180, h: 100, baseW: 960, baseH: 540,
    angle: 0, x: i * 190, y: 0,
  }));
  const nodes = new Map(), selection = new Set(items.map(i => i.id));
  const raf = new Map(), timers = new Map(), urls = new Set();
  const loads = [], requests = [], pending = [], decoded = [];
  const duration = options.duration || 1;
  const held = [], opened = [];
  let seq = 0, now = 1000, active = 0, peak = 0;
  class Element extends EventTarget {
    style = {};
    classList = { contains: () => true };
    getContext() { return { clearRect() {}, drawImage() {} }; }
    set src(value) {
      loads.push(value);
      this.complete = true;
      this.naturalWidth = value.startsWith("blob:") ? 240 : 960;
      this.naturalHeight = this.naturalWidth * 9 / 16;
      queueMicrotask(() => this.onload?.());
    }
  }
  class Decoder {
    tracks = { ready: Promise.resolve(), selectedTrack: { frameCount: duration * 25 } };
    constructor({data}) {
      this.small = data.byteLength > 1 && data.byteLength < 1024;
      if (data instanceof ReadableStream) {
        if (options.bufferOnly) throw Error("buffer only");
        const reader = data.getReader();
        this.complete = false;
        this.tracks.selectedTrack.frameCount = 1;
        this.tracks.ready = reader.read().then(first => {
          assert.ok(first.value.byteLength);
        });
        this.completed = this.tracks.ready.then(async () => {
          while (!(await reader.read()).done) {}
          this.complete = true;
          this.tracks.selectedTrack.frameCount = duration * 25;
        });
      }
      if (this.small && options.mismatch) this.tracks.selectedTrack.frameCount = 10;
      opened.push(this);
      peak = Math.max(peak, ++active);
    }
    async decode({frameIndex}) {
      decoded.push([this.small, frameIndex]);
      if (options.hold) await new Promise(resolve => held.push(resolve));
      if (this.closed) throw Error("closed");
      if (this.small && frameIndex >= 10) throw Error("preview index out of bounds");
      return {image: {displayWidth: this.small ? 240 : 960, displayHeight: 135, close() {}}};
    }
    close() { if (!this.closed) active--; this.closed = true; }
  }
  const ctx = vm.createContext({
    ...(options.stream ? {ReadableStream, Blob, Response} : {}),
    nodes, items, selection, performance: {now: () => now}, window: {}, document: {hidden:false},
    cam:[0,0,1], innerWidth: 1280, innerHeight: 800, zoomBusyUntil: 0, visibilityFrame: 0,
    devicePixelRatio: 1, Event, AbortController, HTMLVideoElement: class {}, Image: Element,
    ImageDecoder: Decoder, syncPlayer() {}, pumpVideoProxies() {}, screen: p => p,
    src: i => "/media/" + i.asset, clamp: (n, a, b) => Math.max(a, Math.min(b, n)),
    URL: {
      createObjectURL() { const url = "blob:" + ++seq; urls.add(url); return url; },
      revokeObjectURL(url) { urls.delete(url); },
    },
    requestAnimationFrame(cb) { raf.set(++seq, cb); return seq; },
    cancelAnimationFrame(id) { raf.delete(id); },
    setTimeout(cb, delay) { timers.set(++seq, {cb, delay}); return seq; },
    clearTimeout(id) { timers.delete(id); },
    async fetch(url, init = {}) {
      requests.push(url);
      if (url.endsWith("?meta")) return { ok:true, json: async () => ({
        times: Array.from({length:25 * duration}, (_, n) => n / 25), duration, width:960, height:540,
        loops:0, bytes: options.bytes || 0, cached: cold === "legacy" ? [480] : cold ? [] : [240, 480],
      })};
      if (options.stream && init.method === "HEAD") {
        return {ok:true, headers:new Headers({"content-length":String(options.bytes)})};
      }
      if (options.stream && init.headers?.Range) {
        const [,a,b] = /bytes=(\d+)-(\d+)/.exec(init.headers.Range).map(Number);
        options.ranges.push([a,b]);
        if (a && options.block) await new Promise(resolve => held.push(resolve));
        return {ok:true, status:206, arrayBuffer:async () => new ArrayBuffer(b-a+1),
          headers:new Headers({"content-range":"bytes "+a+"-"+b+"/"+options.bytes})};
      }
      if (url.includes("?proxy=")) {
        if (cold && !(cold === "legacy" && url.endsWith("=480"))) await new Promise(resolve => pending.push(resolve));
        return {ok:true, blob: async () => ({size:100})};
      }
      return {ok:true, arrayBuffer: async () => url.startsWith("blob:") ? preview() : new ArrayBuffer(1)};
    },
  });
  vm.runInContext([playback, "this.GifPlayer = GifPlayer;",
    part("const byId =", "const itemAt ="),
    part("function itemOnScreen(", "// Adaptive video ladder."),
    part("function schedulePlaybackSettle(", "function updateDirty("),
    part("function toggleSelectedPlayback(", "async function frameStep("),
    part("async function gifExportFrames(", "// Videos playing small"),
  ].join("\n"), ctx);
  const players = items.map(i => {
    const p = new ctx.GifPlayer(new Element(), ctx.src(i), i, false, true, () => {});
    nodes.set(i.id, {playback:p});
    return p;
  });
  ctx.settlePlayback();
  return { ctx, players, raf, timers, urls, loads, requests, pending, decoded, held, opened,
    peak: () => peak, time(ms) { now = ms; },
    frame(ms) { now = ms; for (const [id, cb] of [...raf]) { raf.delete(id); cb(ms); } },
    fire() { for (const [id, t] of [...timers]) { timers.delete(id); t.cb(); } },
  };
}
test("100 selected GIFs play natively without per-card animation callbacks", async () => {
  const f = fixture(100);
  const {ctx, players, raf, timers, urls} = f;
  ctx.toggleSelectedPlayback();
  await flush();
  assert.ok(players.every(p => p.active && !p.paused && p.mode === "native" && p.nativeTier === 240));
  assert.equal(raf.size, 0);
  assert.equal(timers.size, 0);
  assert.equal(urls.size, 100);
  f.time(1640);
  assert.equal(players[99].currentTime, 0.64);
  await players[0].play();
  assert.equal(f.loads.filter(s => s.startsWith("blob:")).length, 100);
  await ctx.gifExportFrames(ctx.items.slice(0, 2));
  assert.deepEqual(f.decoded, [[false,16], [false,16]]);
  ctx.toggleSelectedPlayback();
  await flush();
  assert.ok(players.every(p => p.paused && p.index === 16 && !p.decoder));
  assert.ok(f.peak() <= 3);
  ctx.toggleSelectedPlayback();
  await flush();
  assert.ok(players.every(p => !p.paused && p.decoderTier === 240 && !p.error));
  assert.deepEqual(f.decoded.at(-1), [true,6]);
  f.frame(2010);
  await flush();
  assert.ok(players.every(p => !p.paused && p.mode === "native" && !p.decoder));
  for (const p of players) p.dispose();
  assert.equal(urls.size + timers.size + raf.size, 0);
});
test("cold queue bounds transcodes, starts each original once and swaps at wrap", async () => {
  const f = fixture(20, true);
  f.ctx.toggleSelectedPlayback();
  await flush();
  assert.equal(f.pending.length, 3);
  f.fire();
  await flush();
  assert.equal(f.loads.filter(url => !url.includes("?")).length, 20);
  assert.ok(f.players.every(p => p.mode === "native" && !p.paused && p.nativeTier === 0));
  f.pending.shift()();
  await flush();
  assert.equal(f.timers.size, 1);
  f.time(2000);
  f.fire();
  await flush();
  assert.equal(f.players[0].nativeTier, 240);
  for (const p of f.players) p.dispose();
  for (const done of f.pending) done();
  await flush();
  assert.equal(f.requests.filter(url => url.includes("?proxy")).length, 4);
  assert.equal(f.urls.size + f.timers.size + f.raf.size, 0);
});
test("hysteresis, selection, seek and rate changes use the original timeline", async () => {
  const f = fixture(12);
  f.ctx.toggleSelectedPlayback();
  await flush();
  const [p, q] = f.players;
  p.retarget(320, 1, 1, true, true);
  assert.equal(p.wantedTier, 240);
  p.retarget(380, 1, 1, true, true);
  await flush();
  assert.equal(p.wantedTier, 480);
  f.fire();
  await flush();
  assert.equal(p.nativeTier, 480);
  f.time(1640);
  q.selected = true;
  await flush();
  assert.equal(q.decoderUrl, q.url);
  assert.equal(q.index, 16);
  q.pause();
  q.currentTime = 0.84;
  await flush();
  assert.deepEqual(f.decoded.at(-1), [false,21]);
  q.playbackRate = 0.5;
  await q.play();
  f.frame(1740);
  assert.equal(q.index, 22);
  for (const item of f.players) item.dispose();
  assert.equal(f.urls.size + f.timers.size + f.raf.size, 0);
});
test("a single native playback bar is the only continuous native callback", async () => {
  const f = fixture(4);
  f.players[0].selected = true;
  f.ctx.toggleSelectedPlayback();
  await flush();
  assert.equal(f.raf.size, 1);
  assert.equal(f.players[0].nativeTier, 0);
  assert.equal(f.players[1].nativeTier, 480);
  f.frame(1520);
  assert.equal(f.players[0].index, 13);
  f.players[0].selected = false;
  assert.equal(f.raf.size, 0);
  for (const p of f.players) p.dispose();
});

test("legacy 480 cache stays playable while the overview is cold", async () => {
  const f = fixture(12, "legacy");
  f.ctx.toggleSelectedPlayback();
  await flush();
  assert.ok(f.players.every(p => p.mode === "native" && p.nativeTier === 480));
  assert.equal(f.loads.filter(url => !url.includes("?") && !url.startsWith("blob:")).length, 0);
  f.pending.shift()();
  await flush();
  f.fire();
  await flush();
  assert.equal(f.players[0].nativeTier, 240);
  assert.equal(f.players[0].proxyTiers.get(480).objectUrl, null);
  for (const p of f.players) p.dispose();
  for (const done of f.pending) done();
  await flush();
  assert.equal(f.urls.size, 0);
});

test("seeking during a bulk resume drops the sampled decoder and restores original pixels", async () => {
  const f = fixture(12);
  f.ctx.toggleSelectedPlayback();
  await flush();
  f.time(1460);
  f.ctx.toggleSelectedPlayback();
  await flush();
  f.ctx.toggleSelectedPlayback();
  await flush();
  const p = f.players[0];
  assert.equal(p.decoderTier, 240);
  p.currentTime = 0.88;
  await flush();
  assert.equal(p.decoderUrl, p.url);
  assert.equal(p.index, 22);
  assert.equal(p.canvas.width, 960);
  assert.ok(!p.error);
  for (const item of f.players) item.dispose();
});
test("non-looping playback and speed overrides bypass the overview", async () => {
  const f = fixture(12);
  const [a, b] = f.players;
  a.loop = false;
  b.playbackRate = 2;
  f.ctx.toggleSelectedPlayback();
  await flush();
  assert.equal(a.mode, "precise");
  assert.equal(b.mode, "precise");
  assert.equal(a.decoderUrl, a.url);
  assert.equal(b.decoderUrl, b.url);
  f.frame(2250);
  assert.equal(a.paused, true);
  assert.equal(b.currentTime, 0.5);
  for (const item of f.players) item.dispose();
});

test("a 30s GIF switches to the original under the wheel, with the preview playing until ready", async () => {
  const options = {duration: 30, hold: true};
  const f = fixture(12, false, options);
  f.ctx.toggleSelectedPlayback();
  await flush();
  f.time(6080);
  const p = f.players[0], oldImage = p.element;
  f.ctx.zoomBusyUntil = 7100;
  vm.runInContext("zoomMediaId = 1", f.ctx);
  f.ctx.items[0].w = f.ctx.items[1].w = 600;
  f.ctx.settlePlayback();
  await flush();
  assert.equal(p.wantedTier, 640);
  assert.equal(f.requests.filter(url => url === "/media/1").length, 1);
  assert.ok(!f.requests.some(url => url.endsWith("?proxy=640")));
  assert.equal(f.players[1].wantedTier, 240);
  assert.equal(p.element, oldImage);
  assert.equal(p.mode, "native");
  assert.equal(f.held.length, 1);
  f.time(6320);
  f.ctx.items[0].w = 1100;
  f.ctx.settlePlayback();
  assert.equal(p.currentTime, 5.32);
  options.hold = false;
  f.held.shift()();
  await flush();
  assert.deepEqual(f.decoded.at(-1), [false, 133]);
  assert.equal(p.canvas.width, 960);
  assert.equal(p.index, 133);
  assert.equal(p.decoderTier, 0);
  assert.equal(p.mode, "precise");
  assert.equal(f.requests.filter(url => url === "/media/1").length, 1);
  assert.equal(f.timers.size, 0);
  for (const item of f.players) item.dispose();
});
test("a second zoom upgrades an already running intermediate decoder mid-loop", async () => {
  const f = fixture(12);
  f.ctx.toggleSelectedPlayback();
  await flush();
  const p = f.players[0];
  f.time(1240);
  p.retarget(390, 1, 1, true, true, true);
  await flush();
  assert.equal(p.decoderTier, 480);
  const previous = p.decoder;
  f.time(1480);
  p.retarget(1150, 1, 1, true, true, true);
  await flush();
  assert.equal(p.canvas.width, 960);
  assert.equal(p.decoderTier, 0);
  assert.equal(previous.closed, true);
  assert.equal(p.index, 12);
  assert.equal(p.currentTime, 0.48);
  for (const item of f.players) item.dispose();
});
test("a reverse zoom cancels a late HD decode and keeps the overview alive", async () => {
  const options = {hold:true};
  const f = fixture(12, false, options);
  f.ctx.toggleSelectedPlayback();
  await flush();
  const p = f.players[0], previous = p.element;
  p.retarget(1400, 1, 1, true, true, true);
  await flush();
  p.retarget(170, 1, 1, true, true);
  assert.ok(f.opened[0].closed);
  f.held.shift()();
  await flush();
  assert.equal(p.element, previous);
  assert.equal(p.nativeTier, 240);
  assert.equal(p.error, false);
  assert.equal(p.detailJob, null);
  assert.equal(f.raf.size + f.timers.size, 0);
  for (const item of f.players) item.dispose();
});
test("a failed standby leaves the live native animation usable", async () => {
  const f = fixture(12);
  f.ctx.toggleSelectedPlayback();
  await flush();
  const p = f.players[0], previous = p.element;
  f.ctx.fetch = async () => ({ok: false});
  p.retarget(1200, 1, 1, true, true, true);
  await flush();
  assert.equal(p.element, previous);
  assert.equal(p.error, false);
  assert.equal(p.paused, false);
  assert.equal(p.detailJob, null);
  assert.equal(f.timers.size, 1);
  for (const item of f.players) item.dispose();
  assert.equal(f.timers.size, 0);
});

test("a cached tier with a different frame count falls back to the original mid-loop", async () => {
  const f = fixture(12, false, {mismatch:true});
  f.ctx.toggleSelectedPlayback();
  await flush();
  f.time(1840);
  const p = f.players[0];
  p.retarget(390, 1, 1, true, true, true);
  await flush();
  assert.equal(p.decoderUrl, p.url);
  assert.equal(p.canvas.width, 960);
  assert.deepEqual(f.decoded, [[false,21]]);
  assert.equal(f.opened[0].closed, true);
  for (const item of f.players) item.dispose();
});

test("original and cached HD decode while the final range is still pending", async () => {
  const cap = 4 * 1024 * 1024;
  for (const edge of [1200,390]) {
    const options = {stream:true, bytes:cap*2+17, ranges:[], block:true};
    const f = fixture(12, false, options);
    f.ctx.toggleSelectedPlayback();
    await flush();
    const p = f.players[0];
    p.retarget(edge,1,1,true,true,true);
    await flush();
    assert.equal(p.mode,"precise");
    assert.equal(p.decoder.complete,false);
    assert.equal(p.decoderTier,edge === 1200 ? 0 : 480);
    assert.deepEqual(options.ranges,[[0,cap-1],[cap,2*cap-1]]);
    options.block = false;
    f.held.shift()();
    await p.decoder.completed;
    assert.deepEqual(options.ranges.at(-1), [2*cap,2*cap+16]);
    const url = edge === 1200 ? p.originalUrl : p.proxyTiers.get(480).objectUrl;
    assert.match(url, /^blob:/);
    f.frame(2080);
    await flush();
    assert.equal(p.mode,"native");
    assert.equal(options.ranges.length,3);
    assert.equal(f.loads.at(-1),url);
    for (const item of f.players) item.dispose();
    assert.equal(f.urls.size,0);
  }
});
test("a wheel burst keeps off-screen GIF captures out of the input frame", async () => {
  const f = fixture(100);
  f.ctx.toggleSelectedPlayback();
  await flush();
  f.ctx.selection.clear();
  f.ctx.zoomBusyUntil = 1200;
  f.ctx.settlePlayback();
  assert.equal(f.players.filter(p=>p.mode === "native").length,100);
  f.ctx.zoomBusyUntil = 0;
  f.ctx.settlePlayback();
  assert.equal(f.players.filter(p=>!p.active).length,3);
  f.frame(1300);
  assert.equal(f.players.filter(p=>!p.active).length,6);
  f.ctx.selection.add(100);
  for (let j = 0; j < 40; j++) f.frame(1316+16*j);
  assert.ok(f.players[99].active && !f.players[99].paused);
  assert.ok(f.players.filter(p=>!p.active).length>80);
  for (const item of f.players) item.dispose();
});
test("multiple wheel events update camera math immediately but write one transform per frame", () => {
  let updates=0, turns=0;
  const frames=[];
  const c=vm.createContext({
    cam:[0,0,1], previewNodes:new Set(), wheelFrame:0, wheelDirection:-1, focusMode:null,
    toWorld: ([x,y]) => [x/c.cam[2]+c.cam[0], y/c.cam[2]+c.cam[1]],
    clamp:(v,a,b)=>Math.max(a,Math.min(b,v)),
    requestAnimationFrame:fn=>frames.push(fn), schedulePlaybackSettle(){},
    cancelOppositeVideoHandoffs(){ turns++; }, view(){updates++;},
  });
  vm.runInContext(part("function zoom(", "function view("),c);
  for(let n=0;n<8;n++) c.zoom([120,60],1.1,true);
  assert.equal(frames.length,1);
  assert.ok(Math.abs(c.cam[2]-1.1**8)<1e-9);
  assert.ok(Math.abs(c.toWorld([120,60])[0]-120)<1e-9);
  frames.shift()();
  assert.equal(updates,1);
  assert.equal(turns,1);
});

test("pointer dwell primes just one range and zoom consumes it without a second read", async () => {
  const cap = 4 * 1024 * 1024;
  const options = {stream:true, bytes:cap+43, ranges:[]};
  const f = fixture(12,false,options);
  f.ctx.toggleSelectedPlayback();
  await flush();
  for (const p of f.players) f.ctx.warmGif(p);
  f.fire();
  await flush();
  assert.deepEqual(options.ranges,[[0,cap-1]]);
  const p = f.players.at(-1);
  p.retarget(1150,1,1,true,true,true);
  await flush();
  await p.decoder.completed;
  assert.deepEqual(options.ranges,[[0,cap-1],[cap,cap+42]]);
  for (const item of f.players) item.dispose();
});
test("background HD loads wait for display frames and the pointer has its own queue", async () => {
  const f = fixture(12);
  f.ctx.toggleSelectedPlayback();
  await flush();
  for (const p of f.players) p.retarget(1200,1,1,true,true);
  f.players[11].retarget(1200,1,1,true,true,true);
  await flush();
  assert.equal(f.players[11].decoderUrl,f.players[11].url);
  assert.equal(f.players[11].mode,"precise");
  assert.equal(f.players.filter(p=>p.mode === "native").length,11);
  f.frame(1100);
  await flush();
  assert.equal(f.players.filter(p=>p.mode === "native").length,10);
  for (const item of f.players) item.dispose();
  f.frame(1200);
  await flush();
  assert.equal(f.urls.size,0);
});
test("a WebView without incremental decoding falls back to a complete buffered frame",async () => {
  const options = {stream:true, bytes:4*1024*1024+19, ranges:[], bufferOnly:true};
  const f = fixture(12,false,options);
  f.ctx.toggleSelectedPlayback();
  await flush();
  const p = f.players[0];
  p.retarget(1200,1,1,true,true,true);
  for (let n=0;n<15 && p.mode !== "precise";n++) await flush();
  assert.equal(p.mode,"precise");
  assert.equal(p.error,false);
  assert.equal(p.canvas.width,960);
  assert.equal(p.disableStream,true);
  for (const item of f.players) item.dispose();
});
