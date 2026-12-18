"use strict";

// Draw the same thumbnail for the board, the clipboard and PNG exports.
const cardWidth = 320,
  cardHeight = 192;
const isAttachment = (i) => {
  const a = media.get(i?.asset);
  return !!(a?.attachment || a?.failed);
};
const isCard = (i) => i?.type === "link" || i?.type === "text" || isAttachment(i);
function webAddress(value, allowBare = false) {
  let text = value.trim();
  if (!text || /[\s\\]/.test(text)) return null;
  if (/^www\./i.test(text) || (allowBare && !text.includes("://"))) text = "https://" + text;
  if (!/^https?:\/\//i.test(text)) return null;
  try {
    const url = new URL(text);
    if (url.hostname && !url.username && !url.password) return url;
  } catch {}
  return null;
}
function byteSize(n) {
  let unit = 0;
  while (n >= 1024 && unit < 4) {
    n /= 1024;
    unit++;
  }
  return Number(n.toFixed(unit ? 1 : 0)) + " " + ["B", "KB", "MB", "GB", "TB"][unit];
}
function drawCard(canvas, i) {
  const file = media.get(i.asset),
    link = i.type === "link",
    text = i.type === "text";
  const label = link ? "网页链接" : text ? "文字说明" : file.ext.toUpperCase() || "无扩展名";
  const title = text ? i.text : link ? i.name : file.name;
  const detail = link ? i.url : text ? "" : byteSize(file.size);
  const key = JSON.stringify([label, title, detail]);
  if (canvas.cardKey === key) return;
  canvas.cardKey = key;
  canvas.parentNode.title = text ? title : title + "\n" + (link ? detail : label + " · " + detail);
  canvas.setAttribute("aria-label", label + " · " + title);
  const scale = items.length > 100 ? 1 : 2;
  canvas.width = cardWidth * scale;
  canvas.height = cardHeight * scale;
  const g = canvas.getContext("2d");
  g.scale(scale, scale);
  g.fillStyle = "#161b22";
  g.fillRect(0, 0, cardWidth, cardHeight);
  g.strokeStyle = "#30363d";
  g.strokeRect(0.5, 0.5, cardWidth - 1, cardHeight - 1);
  const accent = link ? "#58a6ff" : text ? "#7ee787" : "#bc8cff";
  g.fillStyle = accent + "18";
  g.beginPath();
  g.roundRect(20, 18, 40, 40, 9);
  g.fill();
  g.save();
  g.translate(28, 26);
  g.strokeStyle = accent;
  g.lineCap = g.lineJoin = "round";
  g.lineWidth = 1.8;
  g.stroke(
    new Path2D(
      link
        ? "M10 13a5 5 0 0 0 7.5.5l3-3a5 5 0 0 0-7-7L12 5 M14 11a5 5 0 0 0-7.5-.5l-3 3a5 5 0 0 0 7 7L12 19"
        : text
          ? "M3 5H21M3 12H21M3 19H15"
          : "M5 2H14L20 8V22H5ZM14 2V8H20",
    ),
  );
  g.restore();
  // Wrap long names, URLs and CJK text without splitting surrogate pairs.
  function lines(value, x, y, count, height, size, color, weight = 400) {
    g.font = weight + " " + size + 'px "Segoe UI", "Microsoft YaHei UI", sans-serif';
    g.fillStyle = color;
    const width = cardWidth - 20 - x;
    let row = "",
      index = 0;
    for (const ch of value) {
      if (ch === "\r") continue;
      if (ch === "\n" || g.measureText(row + ch).width > width) {
        if (++index === count) {
          while (row && g.measureText(row + "…").width > width)
            row = Array.from(row).slice(0, -1).join("");
          row += "…";
          break;
        }
        g.fillText(row, x, y);
        y += height;
        row = "";
      }
      if (ch !== "\n") row += ch;
    }
    g.fillText(row, x, y);
  }
  lines(label, 74, 45, 1, 0, 20, accent, 600);
  if (text) lines(title, 20, 91, 4, 26, 17, "#e6edf3");
  else {
    lines(title, 20, 96, 2, 26, 20, "#e6edf3", 600);
    g.fillStyle = "#30363d";
    g.fillRect(20, 141, 280, 1);
    lines(detail, 20, 172, 1, 0, 15, "#a4afbc");
  }
}
function putCard(props, position, item) {
  edit(() => {
    if (item) Object.assign(item, props);
    else {
      const z = cam[2],
        w = Math.min(cardWidth, innerWidth - 32, ((innerHeight - 32) * cardWidth) / cardHeight);
      const h = (w * cardHeight) / cardWidth;
      const [x, y] = toWorld([
        clamp(position[0], w / 2 + 12, innerWidth - w / 2 - 12),
        clamp(position[1], h / 2 + 12, innerHeight - h / 2 - 12),
      ]);
      item = {
        id: ++uid,
        asset: 0,
        angle: 0,
        x,
        y,
        w: w / z,
        h: h / z,
        baseW: cardWidth,
        baseH: cardHeight,
        ...props,
      };
      items.push(item);
    }
    selection = new Set([item.id]);
  });
}
function textCard(text) {
  const name = Array.from(text.trim().split("\n", 1)[0]).slice(0, 80).join("");
  return { type: "text", text, name };
}
function editCard(type, position, item) {
  const link = type === "link",
    box = el("div"),
    field = el(link ? "input" : "textarea");
  const title = el("input");
  if (link) {
    field.type = title.type = "text";
    field.placeholder = "https://example.com";
    field.value = item?.url || "";
    title.placeholder = "网页标题（选填）";
    title.value = item?.name || "";
    title.style.marginTop = "10px";
    box.append(field, title);
  } else {
    field.placeholder = "输入文字说明，Ctrl + Enter 确定";
    field.value = item?.text || "";
    box.append(field);
  }
  function submit(open) {
    const url = link && webAddress(field.value, true);
    if (link ? !url : !field.value.trim()) {
      field.setCustomValidity(link ? "请输入有效的 HTTP 或 HTTPS 网页地址" : "请输入文字说明");
      field.reportValidity();
      return;
    }
    modal.close();
    const props = link
      ? { type, url: url.href, name: title.value.trim() || url.hostname }
      : textCard(field.value);
    putCard(props, position, item);
    if (open) send("openWeb", { url: url.href });
  }
  field.oninput = () => field.setCustomValidity("");
  const buttons = [["取消"]];
  if (link && item) buttons.push(["保存并打开网页", () => submit(true), true]);
  buttons.push([item ? "保存" : "添加", () => submit(false), true]);
  dialog((item ? "编辑" : "添加") + (link ? "网页链接" : "文字说明"), box, buttons);
  box.onkeydown = (e) => {
    if (e.key === "Enter" && !e.isComposing && (link || e.ctrlKey)) {
      e.preventDefault();
      e.stopPropagation();
      submit(false);
    }
  };
  field.focus();
}
function activateCard(i) {
  if (isAttachment(i)) send("extract", { asset: i.asset });
  else editCard(i.type, null, i);
}
function pasteText(value, position) {
  if (!value?.trim()) return false;
  const url = webAddress(value);
  if (url) putCard({ type: "link", url: url.href, name: url.hostname }, position);
  else putCard(textCard(value), position);
  return true;
}
