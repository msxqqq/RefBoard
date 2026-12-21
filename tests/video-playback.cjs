"use strict";
// Run with node --test tests/video-playback.cjs. Exercise the shipped scheduler
// against deterministic media events, without a WebView or real user files.
const { test } = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const vm = require("node:vm");
const path = require("node:path");
const board = fs.readFileSync(path.join(__dirname, "../ui/board.js"), "utf8");
function part(start, end) {
  const a = board.indexOf(start), b = board.indexOf(end, a + 1);
  assert.ok(a >= 0 && b > a, start);
  return board.slice(a, b);
}

class Video extends EventTarget {
  paused = true;
  readyState = 2;
  seeking = false;
  duration = 20;
  videoWidth = 960;
  videoHeight = 540;
  style = {};
  time = 4;
  get currentTime() { return this.time; }
  set currentTime(t) { this.time = t; this.seeking = true; this.readyState = 1; }
  async play() { this.paused = false; }
  pause() { this.paused = true; }
  closest() { return this.node; }
  removeAttribute() {}
  load() {}
  remove() {}
  replaceWith() { this.replaced = true; }
  requestVideoFrameCallback(cb) { this.cb = cb; return 1; }
  cancelVideoFrameCallback() { this.cb = null; }
}
function fixture(count) {
  const items = Array.from({ length: count }, (_, j) => ({
    id: j + 1, asset: j + 1, x: j * 120, y: 0, angle: 0, w: 100, h: 56,
  }));
  const nodes = new Map(), media = new Map(), selection = new Set(), requests = [];
  for (const i of items) {
    const playback = new Video();
    const node = {
      playback, isConnected: true, videoTiers: new Map(), videoRetry: {},
      videoTierWidth: null, videoOriginalAspect: 16 / 9, videoOriginalWidth: 960,
    };
    playback.node = node;
    nodes.set(i.id, node);
    media.set(i.id, { size: (count - i.id + 1) * 1000 });
    selection.add(i.id);
  }
  const ctx = vm.createContext({
    items, media, nodes, selection, requests, document: { hidden: false, elementFromPoint: () => null },
    mouse: [0, 0], cam: [0, 0, 1], innerWidth: 1159, innerHeight: 708, devicePixelRatio: 1,
    performance, AbortController, HTMLVideoElement: Video, GifPlayer: class {},
    zoomBusyUntil: 0, visibilityFrame: 0, player: null, syncPlayer() {},
    requestAnimationFrame: () => 1, setTimeout: () => 1, clearTimeout() {},
    fetch(url) { return new Promise(resolve => requests.push({url, resolve})); },
  });
  vm.runInContext([
    part("const byId =", "const itemAt ="),
    part("const src =", "function visibleRect("),
    part("function itemOnScreen(", "const MAX_DETAIL_GIFS"),
    part("const VIDEO_TIER_WIDTHS =", "function updateDirty("),
    part("function toggleSelectedPlayback(", "async function frameStep("),
  ].join("\n"), ctx);
  return ctx;
}
test("100 selected videos play even off screen, only background work queues", async () => {
  const c = fixture(100);
  c.toggleSelectedPlayback();
  c.settlePlayback();
  assert.equal([...c.nodes.values()].filter(n => !n.playback.paused).length, 100);
  assert.equal(c.requests.length, 3);
  for (const req of c.requests) {
    assert.match(req.url, /vcheck=overview$/);
    req.resolve({ ok: true, text: async () => "missing" });
  }
  await new Promise(setImmediate);
  c.settlePlayback();
  assert.equal(c.requests.filter(r => r.url.includes("vprepare=")).length, 1);
  c.toggleSelectedPlayback();
  assert.ok([...c.nodes.values()].every(n => n.playback.paused));
});
test("single selection uses original and large cards retain normal fps", () => {
  const c = fixture(20);
  c.items[1].w = 420;
  c.selection = new Set([1]);
  c.settlePlayback();
  assert.equal(c.nodes.get(1).videoTiers.size, 0);
  assert.ok(c.nodes.get(2).videoTiers.has(640));
  assert.ok(c.nodes.get(3).videoTiers.has("overview"));
});
function handoff(c, tier) {
  const node = c.nodes.get(1), active = node.playback, standby = new Video();
  const controller = new AbortController();
  node.videoTierWidth = 640;
  c.videoTierState(node, 640);
  standby.currentTime = 0;
  const h = { active, standby, controller, signal: controller.signal, tier,
    started: performance.now() - 500, fastUpgrade: tier === null, attempts: 1 };
  node.videoHandoff = h;
  return h;
}
test("metadata or seek completion alone cannot replace a playing video", async () => {
  const c = fixture(1), node = c.nodes.get(1), h = handoff(c, null);
  await h.active.play();
  const result = c.prepareVideoHandoff(c.items[0], node, h);
  await new Promise(setImmediate);
  assert.equal(h.standby.currentTime, 4);
  assert.equal(node.playback, h.active);
  h.standby.seeking = false;
  h.standby.readyState = 2;
  h.standby.dispatchEvent(new Event("seeked"));
  await new Promise(setImmediate);
  assert.equal(node.playback, h.active);
  h.standby.cb(0, {mediaTime: 4});
  await result;
  assert.equal(node.playback, h.standby);
  assert.equal(h.standby.paused, false);
});
test("timeout with no picture keeps the old picture and schedules a retry", () => {
  const c = fixture(1), node = c.nodes.get(1), h = handoff(c, 800);
  c.failVideoHandoff(c.items[0], node, h, new Error("视频切换等待超时"));
  assert.equal(node.playback, h.active);
  assert.ok(!h.active.replaced);
  assert.equal(node.videoHandoff, null);
  assert.ok(node.videoRetry[800] > 0);
});
