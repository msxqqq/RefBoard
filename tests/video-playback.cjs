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
  muted = false;
  volume = 1;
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
    zoomBusyUntil: 0, visibilityFrame: 0, focusMode: null, player: null, syncPlayer() {},
    updateDirty() {},
    clamp: (v, a, b) => Math.max(a, Math.min(b, v)),
    requestAnimationFrame: () => 1, setTimeout: () => 1, clearTimeout() {},
    fetch(url) { return new Promise(resolve => requests.push({url, resolve})); },
  });
  vm.runInContext([
    part("const byId =", "const itemAt ="),
    part("const src =", "function visibleRect("),
    part("function itemOnScreen(", "// Adaptive video ladder."),
    part("const VIDEO_TIER_WIDTHS =", "function updateDirty("),
    part("function toggleSelectedPlayback(", "async function frameStep("),
    part("function step(", "function edge("),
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
test("M toggles every selected video and leaves unselected clips alone", () => {
  const c = fixture(3);
  c.nodes.get(1).playback.muted = false;
  c.nodes.get(2).playback.muted = true;
  c.nodes.get(3).playback.muted = false;
  c.selection = new Set([1, 2]);
  c.toggleSelectedMuted();
  assert.equal(c.nodes.get(1).playback.muted, true);
  assert.equal(c.nodes.get(2).playback.muted, true);
  assert.equal(c.nodes.get(3).playback.muted, false);
  assert.equal(c.items[0].muted, true);
  assert.equal(c.items[1].muted, true);
  c.toggleSelectedMuted();
  assert.equal(c.nodes.get(1).playback.muted, false);
  assert.equal(c.nodes.get(2).playback.muted, false);
  assert.equal(c.nodes.get(3).playback.muted, false);
});
test("a zero volume slider position is muted and restores the last audible level", () => {
  const c = fixture(1), video = c.nodes.get(1).playback;
  c.setVideoVolume(video, 0.4);
  assert.equal(video.volume, 0.4);
  assert.equal(video.muted, false);
  c.setVideoVolume(video, 0);
  assert.equal(video.muted, true);
  c.toggleSelectedMuted();
  assert.equal(video.muted, false);
  assert.equal(video.volume, 0.4);
});
test("J/L seek keeps a paused clip paused and a playing clip playing", () => {
  const c = fixture(2);
  const paused = c.nodes.get(1).playback;
  paused.time = 8;
  c.player = paused;
  c.step(5);
  assert.equal(paused.time, 13);
  assert.equal(paused.paused, true);

  const playing = c.nodes.get(2).playback;
  playing.paused = false;
  playing.time = 8;
  c.player = playing;
  c.step(-5);
  assert.equal(playing.time, 3);
  assert.equal(playing.paused, false);
  c.step(100);
  assert.equal(playing.time, 20);
  assert.equal(playing.paused, false);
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

test("the wheel target can start HD video before idle without transcoding every step", () => {
  const c = fixture(20);
  const upgrades = [];
  c.startVideoHandoff = (i, node, tier) => {
    upgrades.push([i.id, tier]);
    node.videoHandoff = {tier};
    return true;
  };
  for (const node of c.nodes.values()) node.videoTierWidth = 640;
  c.items[0].w = c.items[1].w = 750;
  c.zoomBusyUntil = performance.now() + 1000;
  vm.runInContext("zoomMediaId = 1", c);
  c.settlePlayback();
  c.settlePlayback();
  assert.deepEqual(upgrades, [[1, null]]);
  assert.equal(c.requests.length, 0);
  assert.ok(c.nodes.get(1).videoHandoff.fallbackOriginal);
});

function panFixture(count) {
  const c = fixture(count);
  const frames = new Map();
  let now = 500, next = 1, paints = 0;
  c.performance = {now: () => now};
  c.world = {style: {}};
  c.previewNodes = new Set();
  c.focusMode = null;
  c.cancelAnimationFrame = id => frames.delete(id);
  c.requestAnimationFrame = cb => { frames.set(++next,cb); return next; };
  c.view = () => { paints++; };
  c.wheelFrame = c.wheelDirection = 0;
  c.clamp = (v,a,b) => Math.max(a, Math.min(b,v));
  vm.runInContext(part("function zoom(", "function view("),c);
  const start = [0,0,1], gesture = {cam:start};
  return {c, frames, start, paints: () => paints,
    drag(x,y) { c.panCamera(gesture,x,y); },
    frame(dt=16) {
      now+=dt;
      for (const [k,cb] of [...frames]) { frames.delete(k); cb(now); }
    }};
}
test("100 selected videos keep playing during a burst of 500 pan inputs", () => {
  const f = panFixture(100), c = f.c;
  c.toggleSelectedPlayback();
  for (const node of c.nodes.values()) {
    node.videoTierWidth = "overview";
    node.mediaActive = true;
    node.playback.time = 3.25;
  }
  for(let n=1;n<=500;n++) {
    f.drag(n,-n);
    if (!(n%10)) f.frame();
  }
  assert.equal(f.paints(),50);
  assert.equal(c.requests.length,0);
  assert.ok([...c.nodes.values()].every(n=>!n.playback.paused &&
    n.playback.currentTime === 3.25 && !n.videoHandoff && !n.videoTiers.size));
  assert.deepEqual(Array.from(c.cam),[-500,500,1]);
  f.drag(1600,1700);
  c.finishPan(f.start,false);
  assert.deepEqual(Array.from(c.cam),[-1600,-1700,1]);
  assert.equal(c.world.style.willChange,"");
  assert.equal(f.paints(),51);
});
test("wheel and pan share a paint and keep the dragged point under the pointer", () => {
  const f=panFixture(100), c=f.c;
  const xy=(dx,dy)=>[c.innerWidth/2+dx,c.innerHeight/2+dy];
  const under=(dx,dy)=>Array.from(vm.runInContext("toWorld",c)(xy(dx,dy)));
  const anchor=under(0,0);
  f.drag(50,20);
  c.zoom(xy(50,20),2,true);
  f.drag(70,60);
  f.frame();
  assert.deepEqual(under(70,60),anchor);
  assert.equal(f.paints(),1);
  c.zoom(xy(70,60),0.5,true);
  f.drag(130,80);
  f.frame();
  assert.deepEqual(under(130,80),anchor);
  assert.equal(f.paints(),2);
  c.finishPan(f.start,true);
  assert.deepEqual(Array.from(c.cam),[0,0,1]);
});
test("pan culling resumes only automatically paused video and cancel restores the camera", () => {
  const f=panFixture(100), c=f.c;
  c.selection.clear();
  const node=c.nodes.get(1);
  node.mediaActive=true;
  node.playback.play();
  f.drag(2000,0);
  f.frame();
  f.frame();
  assert.ok(node.autoPaused && node.playback.paused);
  f.drag(0,0);
  f.frame(100);
  f.frame();
  assert.ok(!node.playback.paused && !node.autoPaused);
  assert.ok(c.nodes.get(2).playback.paused);
  f.drag(-100,-100);
  c.finishPan(f.start,true);
  f.frame();
  assert.deepEqual(Array.from(c.cam), f.start);
  assert.equal(c.world.style.willChange,"");
});

// Cover the Space -> fit -> view -> playback path with an actual camera
// transform and simulated media. Only the selected clip uses the original.
function focusFixture(count = 100) {
  const f = panFixture(count), c = f.c;
  c.selection = new Set([1]);
  c.cam = [540, 360, .7];
  for (const [index,i] of c.items.entries()) {
    i.x = (index % 10) * 120;
    i.y = Math.floor(index / 10) * 80;
    const node = c.nodes.get(i.id);
    node.mediaActive = node.videoSeen = true;
    node.videoTierWidth = index ? "overview" : null;
    node.playback.paused = false;
  }
  c.player = c.nodes.get(1).playback;
  c.isFrame = c.gif = c.ratesOpen = () => false;
  c.video = () => true;
  c.schedulePreviews = c.syncDirectRects = c.anticipateZoom =
    c.holdPreviews = c.releasePreviews = () => {};
  c.shownGray = c.gray = false;
  c.shownGrid = c.grid = 0;
  c.world.style.setProperty = () => {};
  c.panelWidth = 220;
  c.panel = { style: {}, reads:0, get offsetWidth() { this.reads++; return 220; } };
  vm.runInContext([
    part("function visibleRect(", "function zoom("),
    part("function view(", "function itemOnScreen("),
    part("function positionPlayer(", "function togglePlay(")
  ].join("\n"),c);
  const playing = () => [...c.nodes.values()].filter(n=>!n.playback.paused).length;
  const space = () => c.focus([c.items[0]]);
  const drain = () => {
    for (let n=0; n<50 && f.frames.size; n++) f.frame();
    assert.equal(f.frames.size,0);
  };
  return {...f,space,playing,drain};
}
test("Space restores the camera first, then resumes only automatically paused peers", () => {
  const f=focusFixture(), c=f.c, start=[...c.cam];
  c.nodes.get(100).playback.pause();
  f.space();
  f.frame();
  const focused=f.playing();
  assert.ok(focused > 0 && focused < 10);
  assert.equal(c.requests.length,0);
  const before=c.world.style.transform;
  f.space();
  assert.notEqual(c.world.style.transform,before);
  assert.deepEqual(Array.from(c.cam),start);
  f.frame();
  assert.equal(f.playing(),focused);
  for (let n=0;n<30 && f.frames.size;n++) {
    const previous=f.playing();
    f.frame();
    assert.ok(f.playing()-previous <= 8);
    assert.equal(c.player.paused,false);
    assert.equal(c.player.currentTime,4);
    assert.equal(c.nodes.get(100).playback.paused,true);
  }
  assert.equal(f.playing(),99);
  assert.equal(c.panel.reads,0);
  assert.equal(c.requests.length,0);
  assert.equal(f.frames.size,0);
});
test("repeated Space, panning and hiding the window do not restart stale videos", () => {
  const f=focusFixture(), c=f.c;
  f.space(); f.frame();
  const focused=f.playing();
  f.space(); f.frame(); f.frame();
  assert.ok(f.playing()>focused);
  f.space();
  f.drain();
  assert.equal(f.playing(),focused);
  f.space(); f.frame();
  f.drag(5000,0);
  f.drain();
  assert.equal(f.playing(),1);
  c.finishPan([540,360,.7],true);
  f.drain();
  f.space(); f.frame();
  f.space(); f.frame();
  c.document.hidden=true;
  f.drain();
  assert.equal(f.playing(),0);
});
test("manual group pause during restore cancels outstanding automatic starts", () => {
  const f=focusFixture(), c=f.c;
  f.space(); f.frame();
  f.space(); f.frame(); f.frame();
  c.selection=new Set(c.items.map(i=>i.id));
  c.toggleSelectedPlayback();
  f.drain();
  assert.equal(f.playing(),0);
  c.toggleSelectedPlayback();
  assert.equal(f.playing(),100);
});
function openingFixture(count) {
  const c=fixture(count);
  c.nodes.clear();
  c.selection.clear();
  class Element extends EventTarget {
    dataset={};
    style={};
    children=[];
    classList = { names:new Set(), add(k){this.names.add(k);},
      remove(k){this.names.delete(k);},toggle(k,v){if(v)this.add(k);else this.remove(k);} };
    setAttribute(k,v) {this[k]=v;}
    prepend(child){ this.children.unshift(child); child.node=this; }
    append(child){ this.children.push(child); child.node=this; child.isConnected=true; }
    get firstElementChild(){return this.children[0];}
    remove(){this.node.children=this.node.children.filter(child=>child!==this);}
    querySelector(){return null;}
  }
  c.Event=Event;
  c.queueMicrotask=queueMicrotask;
  c.world=new Element();
  c.prefs={mute:true,loop:true};
  c.el=tag => {
    if(tag!=="video") return new Element();
    const v = new Video();
    v.readyState=0;
    v.src="";
    return v;
  };
  c.button=()=>new Element();
  c.video=()=>true;
  c.gif=c.isCard=c.isFrame=c.needsPreview=()=>false;
  c.render=()=>{for(const i of c.items) if(!c.nodes.has(i.id)) c.makeNode(i);};
  vm.runInContext([
    part("function addVideoPlaceholder(","function render()"),
    part("let deferVideoSources =", "function addAssets(")
  ].join("\n"),c);
  return c;
}
test("a grey card has no text and stays through metadata, saved seeks and stale frames", () => {
  const c=openingFixture(1);
  c.items[0].time=7;
  c.items[0].crop=[.1,.2,.3,.1];
  c.renderOpenedBoard();
  const n=c.nodes.get(1), v=n.playback, surface=n.videoPlaceholder;
  c.place(c.items[0],n);
  assert.equal(n.firstElementChild,v);
  assert.equal(surface.className,"video-placeholder");
  assert.ok(!surface.textContent && !surface.children.length);
  assert.equal(surface.style.clipPath,v.style.clipPath);
  assert.ok(n.classList.names.has("video-loading"));
  v.readyState=1;
  v.onloadedmetadata();
  assert.equal(v.currentTime,7);
  v.readyState=2;
  v.onloadeddata();
  assert.equal(n.videoPlaceholder,surface);
  c.revealVideoPicture(n,new Video());
  assert.equal(n.videoPlaceholder,surface);
  v.seeking=false;
  v.onseeked();
  assert.equal(n.videoPlaceholder,null);
  assert.ok(!n.classList.names.has("video-loading"));
  assert.equal(v.onloadeddata,null);
  assert.equal(v.ontimeupdate,undefined);
});
test("opening a board prioritizes visible sources, then K starts even queued clips", async () => {
  const c=openingFixture(100);
  c.items.reverse();
  c.renderOpenedBoard();
  const list=[...c.nodes.values()];
  assert.equal(list.filter(n=>n.videoPlaceholder).length,100);
  assert.equal(list.filter(n=>n.playback.src).length,4);
  assert.ok(list.filter(n=>n.playback.src).every(n=>Number(n.dataset.id)<7));
  const first=list.find(n=>n.playback.src);
  first.playback.readyState=1;
  first.playback.onloadedmetadata();
  await new Promise(setImmediate);
  assert.equal(list.filter(n=>n.playback.src).length,5);
  assert.ok(first.videoPlaceholder);
  c.selection=new Set(c.items.map(i=>i.id));
  c.toggleSelectedPlayback();
  assert.ok(list.every(n=>n.playback.src && !n.playback.paused));
  c.toggleSelectedPlayback();
  assert.ok(list.every(n=>n.playback.paused));
});
test("adopting a ready proxy clears a pending card without waiting for a second load", () => {
  const c=openingFixture(1);
  c.renderOpenedBoard();
  const node=c.nodes.get(1);
  node.playback=new Video();
  node.adoptVideo(node.playback);
  assert.equal(node.videoPlaceholder,null);
});
