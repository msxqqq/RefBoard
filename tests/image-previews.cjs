"use strict";
// Run with node --test tests/image-previews.cjs. The media and DOM doubles
// let tests finish requests out of order and step frames without real timers.
const { test } = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const read = (name) => fs.readFileSync(path.join(__dirname, "../ui", name), "utf8");
const board = read("board.js");
const geometry = board.slice(board.indexOf("const toWorld ="), board.indexOf("function visibleRect(")) +
  board.slice(board.indexOf("function localPoint("), board.indexOf("function touchesMarquee("));

function fixture(ext = "png") {
  const frames = new Map(), timers = new Map(), pending = [];
  let serial = 0, now = 0;
  const item = { id: 1, asset: 1, baseW: 6145, baseH: 4097, w: 6145, h: 4097, x: 0, y: 0, angle: 0 };
  const node = {dataset: {id: "1"}};
  class Picture {
    style = {};
    naturalWidth = 480;
    naturalHeight = 320;
    decode() {
      return new Promise((finish, fail) => pending.push({img: this, finish, fail}));
    }
  }
  const app = vm.createContext({
    items: [item], media: new Map([[1,{ext}]]), cam: [0,0,0.08],
    devicePixelRatio: 1, innerWidth: 1159, innerHeight: 708,
    navigator: {hardwareConcurrency: 8, deviceMemory: 8},
    performance: {now: () => now}, Image: Picture,
    src: () => "/media/1", clamp: (x,lo,hi) => Math.max(lo,Math.min(hi,x)),
    el: () => ({isConnected: true, replaceChildren(...images) { this.images = images; }}),
    setTimeout(cb) { timers.set(++serial,cb); return serial; },
    clearTimeout(id) { timers.delete(id); },
    requestAnimationFrame(cb) { frames.set(++serial,cb); return serial; },
    cancelAnimationFrame(id) { frames.delete(id); },
  });
  vm.runInContext(geometry + "\n" + read("previews.js"),app);
  app.makePreview(node);
  const p = node.preview;
  p.floor = 512;
  app.showLevel(p, new Picture(), 512);
  const move = (zoom, x = 0, y = 0) => {
    app.cam = [x,y,zoom];
    app.anticipateZoom([500,300]);
    app.schedulePreviews();
  };
  const paint = () => {
    now += 35;
    const list = [...frames.values()];
    frames.clear();
    for (const cb of list) cb(now);
  };
  return {app, item, node, p, pending, move, paint};
}
const settle = () => new Promise(setImmediate);

test("a wheel burst requests the final viewport before any idle timer or bridge completes", async () => {
  const {p,pending,move,paint} = fixture();
  for (const z of [0.12,0.28,0.53,1.2]) move(z);
  paint();
  assert.equal(pending.length, 2);
  assert.match(pending[0].img.src, /preview=window,1,/);
  assert.match(pending[1].img.src, /preview=1024$/);
  pending[0].finish();
  await settle();
  assert.equal(p.region,pending[0].img);
  pending[1].finish();
  await settle();
  assert.deepEqual(p.box.images, [p.region]);
  assert.equal(p.image,pending[1].img);
  assert.equal(p.image.style.clipPath, undefined);
});
test("a partial window is removed before the next paint, and reusable on return", async () => {
  const {p,pending,move,paint} = fixture();
  move(1);
  paint();
  pending[0].finish();
  await settle();
  const region = p.region;
  assert.ok(region);
  move(1,25);
  assert.equal(p.region,region);
  move(1,1750);
  assert.deepEqual(p.box.images,[p.image]);
  assert.equal(p.region,null);
  move(1);
  paint();
  assert.equal(p.region,region);
  assert.equal(pending.length,2);
  move(0.1);
  assert.deepEqual(p.box.images,[p.image]);
});
test("a late decode cannot expose an old border or overwrite a newer viewport", async () => {
  const {p,pending,move,paint} = fixture();
  move(1,-1700);
  paint();
  move(1,1800);
  paint();
  pending[0].finish();
  await settle();
  assert.deepEqual(p.box.images,[p.image]);
  assert.equal(pending.length,3);
  pending[2].finish();
  await settle();
  assert.deepEqual(p.box.images,[pending[2].img]);
});
test("coverage includes fractional, rotated, flipped, resized and odd-sized edge windows", () => {
  for (const ext of ["png","jpg","psd"]) {
    const {app,item,p} = fixture(ext);
    item.w = 1755.75;
    item.h = 980.25;
    for (const angle of [0,0.33,1.4]) for (const flip of [false,true]) {
      item.angle = angle;
      item.flipX = flip;
      item.flipY = !flip;
      for (const zoom of [1.25,2.1,5.7,65]) for (const x of [-720,0,690]) {
        app.cam = [x,0,zoom];
        const rect = app.sourceBounds(item);
        if (rect[0] === rect[2] || rect[1] === rect[3]) continue;
        const key = app.detailRegion(item,p,rect,true);
        const r = app.regionInfo(key);
        assert.ok(app.containsViewport(key,item,rect));
        assert.ok(r.x>=0 && r.y>=0 && r.x+r.w<=item.baseW && r.y+r.h<=item.baseH);
        assert.ok(r.side<=4096 && r.side>0);
        if (r.step) {
          assert.equal(r.x % r.step,0);
          assert.equal(r.y % r.step,0);
          assert.notEqual(ext,"psd");
        }
      }
    }
  }
});
test("PSD requests stay on the regular crop path and stale results are checked against live camera", async () => {
  const {p,pending,move,paint} = fixture("psd");
  move(1);
  paint();
  assert.match(pending[0].img.src,/preview=(1024|2048|4096),/);
  move(1,1900);
  pending[0].finish();
  await settle();
  assert.equal(p.region,undefined);
  assert.deepEqual(p.box.images,[p.image]);
});

test("a fast zoom can finish the final crop first without a late downgrade", async () => {
  const {p,pending,move,paint} = fixture();
  move(0.35);
  paint();
  assert.match(pending[0].img.src,/window,2,/);
  move(1.7);
  paint();
  assert.match(pending[2].img.src,/window,1,/);
  pending[2].finish();
  await settle();
  assert.deepEqual(p.box.images,[pending[2].img]);
  pending[0].finish();
  await settle();
  assert.deepEqual(p.box.images,[pending[2].img]);
  assert.equal(p.flights.size,0);
});
test("4K view keeps native pixels when only the margin would overflow", () => {
  const {app,item,p} = fixture();
  app.innerWidth = 3840;
  app.innerHeight = 2160;
  app.cam = [0,0,1];
  const rect = app.sourceBounds(item);
  const key = app.detailRegion(item,p,rect,true);
  const r = app.regionInfo(key);
  assert.equal(r.step,1);
  assert.equal(r.w,4096);
  assert.ok(app.containsViewport(key,item,rect));
});

test("a focused 2048 preview bypasses a slow 1024 read without a late downgrade", async () => {
  const {p,pending,move,paint} = fixture();
  move(0.07);
  paint();
  assert.match(pending[0].img.src, /preview=1024$/);
  move(0.14);
  paint();
  assert.match(pending[1].img.src, /preview=2048$/);
  move(0.14);
  paint();
  assert.equal(pending.length, 2);
  pending[1].finish();
  await settle();
  assert.equal(p.level,2048);
  pending[0].finish();
  await settle();
  assert.deepEqual(p.box.images,[pending[1].img]);
  assert.equal(p.levels.size,0);
});
