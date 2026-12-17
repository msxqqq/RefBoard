"use strict";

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
function gifTimeline(buffer) {
  const bytes = new Uint8Array(buffer);
  const palette = (flags) => (flags & 128 ? 6 << (flags & 7) : 0);
  let pos = 13 + palette(bytes[10]);
  const times = [];
  let ticks = 0,
    delay = 10;
  while (pos < bytes.length && bytes[pos] !== 0x3b) {
    if (bytes[pos] === 0x21) {
      if (bytes[pos + 1] === 0xf9) {
        delay = bytes[pos + 4] | (bytes[pos + 5] << 8);
        if (delay < 2) delay = 10;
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
  return { times, duration: ticks / 100 };
}

class GifPlayer {
  constructor(canvas, url, item, autoplay, loop, changed) {
    this.canvas = canvas;
    this.url = url;
    this.changed = changed;
    this.loop = item.loop ?? loop;
    this.playbackRate = item.rate || 1;
    this.paused = true;
    this.position = item.time || 0;
    this.index = 0;
    this.displayed = -1;
    this.controller = new AbortController();
    this.context = canvas.getContext("2d");
    if (autoplay) {
      this.play().catch(() => this.failed());
    } else if (this.position > 0) {
      this.prepare().catch(() => this.failed());
    } else {
      // Large boards only need a single still for unselected GIFs.
      const poster = new Image();
      poster.onload = () => {
        if (this.displayed < 0 && !this.controller.signal.aborted) this.draw(poster, 0);
      };
      poster.onerror = () => {
        if (!this.loading) this.failed();
      };
      poster.src = url + "?poster";
    }
  }
  failed() {
    if (this.controller.signal.aborted) return;
    this.pause();
    this.canvas.dispatchEvent(new Event("error"));
  }
  draw(image, index) {
    const c = this.canvas;
    const first = this.displayed < 0;
    if (first) {
      c.width = image.displayWidth || image.naturalWidth;
      c.height = image.displayHeight || image.naturalHeight;
    }
    this.context.clearRect(0, 0, c.width, c.height);
    this.context.drawImage(image, 0, 0, c.width, c.height);
    this.displayed = index;
    if (first) c.dispatchEvent(new Event("load"));
  }
  prepare() {
    return (this.loading ??= this.load());
  }
  async load() {
    const response = await fetch(this.url, { signal: this.controller.signal });
    if (!response.ok) throw Error("GIF 读取失败");
    const data = await response.arrayBuffer();
    if (this.controller.signal.aborted) return;
    const timeline = gifTimeline(data);
    this.decoder = new ImageDecoder({
      data,
      type: "image/gif",
      preferAnimation: true,
      transfer: [data],
    });
    await this.decoder.tracks.ready;
    if (this.controller.signal.aborted) return;
    this.times = timeline.times;
    this.duration = timeline.duration;
    this.currentTime = this.position;
    this.releaseIfIdle();
  }
  get currentTime() {
    return this.position;
  }
  set currentTime(time) {
    this.position = Math.max(0, Math.min(time, this.duration ?? time));
    if (!this.times) return;
    this.index = frameAt(this.times, this.position);
    this.startedAt = performance.now();
    this.paint();
    this.changed();
  }
  async paint() {
    if (this.drawing || this.displayed === this.index || !this.decoder) return;
    this.drawing = true;
    try {
      // Only keep the most recent seek when the slider outruns the decoder.
      while (this.displayed !== this.index && !this.controller.signal.aborted) {
        const target = this.index;
        const { image } = await this.decoder.decode({ frameIndex: target });
        try {
          if (!this.controller.signal.aborted && (target === this.index || !this.paused))
            this.draw(image, target);
        } finally {
          image.close();
        }
      }
    } catch {
      this.failed();
    } finally {
      this.drawing = false;
      this.releaseIfIdle();
    }
  }
  async play() {
    this.paused = false;
    await this.prepare();
    if (this.paused || this.controller.signal.aborted) return;
    if (this.position >= this.duration) this.currentTime = 0;
    this.startedAt = performance.now();
    this.changed();
    cancelAnimationFrame(this.tickId);
    this.tickId = requestAnimationFrame(this.tick);
  }
  tick = (now) => {
    if (this.paused) return;
    const next = this.position + (Math.max(0, now - this.startedAt) * this.playbackRate) / 1000;
    this.startedAt = now;
    if (next >= this.duration && !this.loop) {
      this.currentTime = this.duration;
      this.pause();
      return;
    }
    this.position = next % this.duration;
    const index = frameAt(this.times, this.position);
    if (this.index !== index) {
      this.index = index;
      this.paint();
      this.changed();
    }
    this.tickId = requestAnimationFrame(this.tick);
  };
  pause() {
    this.paused = true;
    cancelAnimationFrame(this.tickId);
    this.changed();
    this.releaseIfIdle();
  }
  releaseIfIdle() {
    // The canvas retains the last frame when the user moves to another clip.
    if (this.selected || !this.paused || this.drawing || !this.times || !this.decoder) return;
    this.decoder.close();
    this.decoder = this.times = this.loading = null;
  }
  dispose() {
    this.controller.abort();
    cancelAnimationFrame(this.tickId);
    this.decoder?.close();
    this.decoder = null;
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
