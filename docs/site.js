"use strict";
const $ = (id) => document.getElementById(id);
const calm = matchMedia("(prefers-reduced-motion: reduce)").matches;
const win = $("win"), page = $("page"), text = $("text"), shell = $("shell");
const bar = $("bar"), cmdBtn = $("cmd"), noteEl = $("note"), toastEl = $("toast");
const wait = (ms) => new Promise((r) => setTimeout(r, calm ? 0 : ms));
BOOK.push({ ...BOOK[0], theme: 0, duo: true });

/* Single quiet line below the window: scene 0 shows the install command; later scenes reveal a tip or tagline. */
const FOOTNOTES = [
  null,
  { html: '<button type="button" class="inline-act" data-act="settings"><kbd>,</kbd><span>打开设置，切换主题与字体</span></button>' },
  { html: '<button type="button" class="inline-act" data-act="paged"><kbd>m</kbd><span>切换左右翻页，拖动边缘调页宽</span></button>' },
  { html: '<span>笔记留在本地，<code>epv --export</code> 随时导出</span>' },
  { html: '<span class="en" lang="en">Reading with your agent.</span>' },
];

/* The app's own themes and fonts, in the order its keys step through them. */
const THEMES = [
  { name: "白色", bg: "#ffffff", fg: "#0d141e", frame: "#eef0f3", mark: "#e08a2e" },
  { name: "羊皮纸", bg: "#f5eedc", fg: "#3d3427", frame: "#e8ddc2", mark: "#d08a2c" },
  { name: "护眼绿", bg: "#cee9cf", fg: "#1f2d22", frame: "#bcdcc0", mark: "#c98a1e" },
  { name: "深色", bg: "#1c1c1d", fg: "#d0d3d8", frame: "#101113", mark: "#f5b43c" },
];
const THEME_SKY = [1, 2, 3, 0];
const FONTS = ["雪", "秋夜", "题辞", "风筝"].map((n) => BOOK.find((c) => c.name === n).font);
const FONT_NAMES = ["苹方", "思源宋体", "朱雀仿宋", "霞鹜文楷"];

/* Each scene brings its own look; per-session overrides reset cleanly when turning to another scene. */
const set = { theme: null, font: null, size: 0, lead: 18, paged: false };
const themeAt = () => set.theme ?? BOOK[at].theme ?? THEMES.findIndex((t) => t.bg === BOOK[at].bg);
const fontAt = () => set.font ?? FONTS.indexOf(BOOK[at].font);
const sizeAt = () => set.size || (page.clientWidth < 560 ? 17 : 20);
const skyAt = () => (BOOK[at].duo ? 4 : set.theme !== null ? THEME_SKY[set.theme] : at);

let at = 0, prevScene = 0, glyphs = [], wide = 0, raw = true, run = 0;
/* Where the reader is: a character, so resizing or changing the type never loses the place. */
let anchor = 0, placed = 0, laid = null, leaf = 0;
const view = $("view");

/* ---- transient in-reader toast ---- */
let toastTimer = 0;
function notify(msg) {
  toastEl.textContent = msg;
  toastEl.classList.add("show");
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => toastEl.classList.remove("show"), 1500);
}

/* ---- typesetting: whole characters per line, both edges flush, no line starts with a comma ---- */
const NO_START = "，。、；：？！”’）》…—", NO_END = "“‘（《";
const pen = document.createElement("canvas").getContext("2d");

const widths = new Map();
function measure(c) {
  const k = pen.font + c;
  let w = widths.get(k);
  if (w === undefined) widths.set(k, (w = pen.measureText(c).width));
  return w;
}
function flow(ch, W, H, font) {
  const small = W < 560, fs = sizeAt(), lh = Math.round(fs * set.lead / 10);
  const top = small ? 40 : 50, bottom = 40, pad = small ? 24 : 56, gap = fs * 3;
  const cols = set.paged && W >= 1080 ? 2 : 1;
  const n = Math.floor(Math.min(fs * 40, (W - pad * 2 - gap * (cols - 1)) / cols) / fs), cw = n * fs;
  const x0 = (W - cw * cols - gap * (cols - 1)) / 2;
  const out = [], marks = [], lines = [], paras = [];
  let col = 0, y = top;
  const line = (h) => {
    if (set.paged && y + h > H - bottom) { col++; y = top; }
    const p = { x: x0 + (col % cols) * (cw + gap), y, pg: Math.floor(col / cols) };
    lines.push({ y, h });
    y += h;
    return p;
  };
  const put = (chars, font, size, step, indent, mark, head) => {
    pen.font = `${head ? 600 : 400} ${size}px ${font}`;
    let i = 0, first = true;
    while (i < chars.length) {
      const room = cw - (first ? indent : 0), ws = [];
      let w = 0, j = i;
      while (j < chars.length) {
        const c = measure(chars[j]);
        if (w + c > room + .5) break;
        ws.push(c); w += c; j++;
      }
      const end = j >= chars.length;
      if (!end) while (j > i + 2 && (NO_START.includes(chars[j]) || NO_END.includes(chars[j - 1]))) { j--; w -= ws.pop(); }
      const p = line(step);
      const stretch = end || head ? 0 : (room - w) / Math.max(1, j - i - 1);
      let x = p.x + (first ? indent : 0);
      const lx = x, ty = p.y + (step - size) / 2;
      for (let k = i; k < j; k++) { out.push({ c: chars[k], x, y: ty, s: size, head, pg: p.pg }); x += ws[k - i] + stretch; }
      if (mark) marks.push({ x: lx, y: ty + size + 3, w: x - lx, pg: p.pg });
      i = j; first = false;
    }
  };
  put([...ch.name], font, Math.round(fs * 1.5), lh * 1.25, 0, false, true);
  y += fs * .7;
  for (const p of ch.text) {
    paras.push(out.length);
    put([...p], font, fs, lh, fs * 2, p === ch.mark, false);
    y += Math.round(fs * .5);
  }
  return { out, marks, lines, paras, top, x0, right: W - x0, tall: set.paged ? H : Math.max(H, y + 64), pages: Math.floor(col / cols) + 1 };
}

/* The same characters the way a terminal prints them: one cell or two, no leading, no margins. */
function grid(list, W) {
  const cw = 8.4, ch = 20, cols = Math.floor((W - 36) / cw);
  let c = 0, r = 3, prev = null;
  return list.map((g) => {
    if (prev && ((prev.head && !g.head) || g.para)) { r += 1; c = 0; }
    if (c + 2 > cols) { r++; c = 0; }
    const p = { x: 18 + c * cw, y: 10 + r * ch, k: 14 / g.s };
    c += 2; prev = g;
    return p;
  });
}

function render(how) {
  const ch = BOOK[at], W = page.clientWidth, H = page.clientHeight, font = FONTS[fontAt()];
  if (W < 40 || H < 40) return;
  laid = flow(ch, W, H, font);
  const { out, marks, x0, right } = laid;
  if (how === "swap") { text.classList.remove("swap"); void text.offsetWidth; text.classList.add("swap"); }
  text.style.fontFamily = font;
  text.style.height = (raw ? H : laid.tall) + "px";
  while (glyphs.length < out.length) glyphs.push(text.appendChild(document.createElement("b")));
  while (glyphs.length > out.length) glyphs.pop().remove();
  anchor = Math.min(anchor, out.length - 1);
  leaf = set.paged ? out[anchor].pg : 0;
  const cells = raw ? grid(out, W) : null;
  out.forEach((g, i) => {
    const b = glyphs[i], p = cells ? cells[i] : { x: g.x, y: g.y, k: 1 };
    if (b.textContent !== g.c) b.textContent = g.c;
    b.className = g.head ? "h" : "";
    b.style.fontSize = g.s + "px";
    b.style.display = g.pg === leaf || raw ? "" : "none";
    // Line by line, the way an eye goes down a page.
    b.style.transitionDelay = how === "glide" ? Math.round(Math.min(H, g.y) * .7) + "ms" : "";
    b.style.transform = `translate(${p.x.toFixed(2)}px, ${p.y.toFixed(2)}px) scale(${p.k})`;
  });
  text.querySelectorAll("u").forEach((u) => u.remove());
  const wave = `url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='12' height='6'%3E%3Cpath d='M0 3q3-4 6 0t6 0' fill='none' stroke='${encodeURIComponent(THEMES[themeAt()].mark)}' stroke-width='1.6'/%3E%3C/svg%3E")`;
  for (const m of marks) if (m.pg === leaf) {
    const u = document.createElement("u");
    Object.assign(u.style, { left: m.x + "px", top: m.y + "px", width: m.w + "px", backgroundImage: wave });
    text.append(u);
  }
  view.scrollTop = set.paged || raw || !anchor ? 0 : out[anchor].y - laid.top - 8;
  placed = view.scrollTop;
  $("head").textContent = ch.name;
  Object.assign($("head").style, { left: x0 + "px", top: "16px" });
  Object.assign($("pct").style, { right: W - right + "px", bottom: "16px" });
  tell();
}
function tell() {
  const H = page.clientHeight, part = set.paged ? (leaf + 1) / laid.pages : Math.min(1, (view.scrollTop + H) / laid.tall);
  $("pct").textContent = Math.round(part * 100) + "%";
}
view.onscroll = () => {
  if (raw || set.paged || Math.abs(view.scrollTop - placed) < 1) return;
  placed = -1;
  anchor = view.scrollTop < 1 ? 0 : Math.max(0, laid.out.findIndex((g) => g.y >= view.scrollTop + laid.top));
  tell(); follow();
};

/* ---- the window ---- */
const base = () => Math.min(BOOK[at].duo ? 1120 : 840, innerWidth - (innerWidth < 700 ? 24 : 120));
const limit = () => Math.min(1360, innerWidth - (innerWidth < 700 ? 24 : 120));
function fit() {
  const small = innerWidth < 700;
  const top = Math.round(small ? 64 : Math.max(76, innerHeight * .095));
  const h = Math.round(Math.max(300, Math.min(720, innerHeight - top - (small ? 136 : 148))));
  const root = document.documentElement.style;
  root.setProperty("--top", top + "px");
  root.setProperty("--h", h + "px");
  root.setProperty("--w", Math.max(small ? 280 : 420, Math.min(limit(), wide || base())) + "px");
  render();
  Scene.window(win.getBoundingClientRect());
}
addEventListener("resize", () => { Scene.size(); fit(); });

for (const edge of document.querySelectorAll(".edge")) edge.onpointerdown = (e) => {
  e.preventDefault();
  edge.setPointerCapture(e.pointerId);
  const sign = edge.classList.contains("r") ? 1 : -1, x = e.clientX, w = win.offsetWidth;
  edge.onpointermove = (m) => { wide = w + (m.clientX - x) * sign * 2; fit(); };
  edge.onpointerup = edge.onpointercancel = () => { edge.onpointermove = null; wide = win.offsetWidth; };
};
function ease() {
  win.classList.add("easing");
  void win.offsetWidth;
  const t0 = performance.now();
  return function followFrame() {
    render(); Scene.window(win.getBoundingClientRect());
    performance.now() - t0 < 540 ? requestAnimationFrame(followFrame) : win.classList.remove("easing");
  };
}

/* ---- syncing the single bottom line, window theme, and sky tokens ---- */
function updateBar(animate = true) {
  const f = FOOTNOTES[at];
  cmdBtn.hidden = !!f;
  noteEl.hidden = !f;
  if (f) noteEl.innerHTML = f.html;
  $("split").setAttribute("aria-pressed", String(!!BOOK[at].duo));
  if (animate) {
    bar.classList.remove("swap");
    void bar.offsetWidth;
    bar.classList.add("swap");
  }
}
noteEl.onclick = (e) => {
  const btn = e.target.closest(".inline-act");
  if (!btn) return;
  if (btn.dataset.act === "settings") settings();
  else if (btn.dataset.act === "paged") applyPaged(!set.paged, true);
  btn.blur();
};

function dress() {
  const t = THEMES[themeAt()], dark = t.bg === "#1c1c1d", sky = Scene.look(skyAt());
  const st = document.documentElement.style;
  st.setProperty("--bg", t.bg);
  st.setProperty("--fg", t.fg);
  st.setProperty("--frame", t.frame);
  st.setProperty("--line", dark ? "rgba(255, 255, 255, .1)" : "rgba(0, 0, 0, .08)");
  st.setProperty("--ink", sky.ink);
  st.setProperty("--kbd-bg", sky.dark ? "rgba(230, 235, 247, .14)" : `color-mix(in srgb, ${sky.ink} 10%, transparent)`);
  document.documentElement.style.background = sky.topHex;
  const meta = document.querySelector('meta[name="theme-color"]');
  if (meta) meta.content = sky.topHex;
  win.classList.toggle("pale", !dark);
}

/* ---- turning scenes & pages ---- */
function finishOpening() {
  if (!raw) return;
  ++run;
  raw = false;
  shell.className = "done";
  $("title").innerHTML = "epv <s>野草.epub</s>";
  text.style.visibility = "";
  text.classList.remove("glide");
  page.classList.remove("raw");
}

function jump(target, dir, last = false) {
  finishOpening();
  const next = (target + BOOK.length) % BOOK.length;
  if (next === at && !last && set.theme === null && set.font === null) return;
  const wasDuo = !!BOOK[at].duo;
  if (!wasDuo && BOOK[next].duo) prevScene = at;
  const direction = dir ?? (next > at ? 1 : -1);
  if (wasDuo && !BOOK[next].duo) stopTalk();
  at = next;
  set.theme = null;
  set.font = null;
  anchor = last ? 1e6 : 0;
  aimed = 0;
  settings(false);
  updateBar(true);
  dress();
  Scene.turn(skyAt(), Math.sign(direction));
  if (wasDuo === !!BOOK[at].duo) {
    fit();
    return render("swap");
  }
  const goFrame = ease();
  win.classList.toggle("duo", !!BOOK[at].duo);
  fit();
  render("swap");
  goFrame();
  follow(800);
}
const turn = (d, last) => jump(at + d, d, last);

/* One screen on, and into the next piece when this one is finished. */
let aim = 0, aimed = 0;
const here = () => (performance.now() - aimed < 450 ? aim : view.scrollTop);
function go(y) {
  aim = Math.max(0, Math.min(y, laid.tall - page.clientHeight)); aimed = performance.now();
  view.scrollTo({ top: aim, behavior: calm ? "auto" : "smooth" });
}
function step(d) {
  if (raw) return;
  if (set.paged) {
    const next = leaf + d;
    if (next < 0 || next >= laid.pages) return turn(d, d < 0);
    anchor = laid.out.findIndex((g) => g.pg === next);
    follow();
    return render("swap");
  }
  const H = page.clientHeight, y = here(), skip = laid.top + 8;
  if (d > 0) {
    if (y + H >= laid.tall - 2) return turn(1);
    const cut = laid.lines.find((l) => l.y + l.h > y + H - 40);
    go(cut ? cut.y - skip : laid.tall);
  } else {
    if (y < 1) return turn(-1, true);
    const first = laid.lines.find((l) => l.y >= y + skip - (H - skip - 40));
    go(first === laid.lines[0] ? 0 : first.y - skip);
  }
}
function nudge(d) {
  if (raw) return;
  if (set.paged) return step(d);
  const y = here();
  if (d > 0 ? y + page.clientHeight >= laid.tall - 2 : y < 1) return turn(d, d < 0);
  go(y + d * sizeAt() * set.lead / 10);
}

/* ---- settings panel & live reader adjustments ---- */
const panel = $("set"), scrim = $("scrim");
const wrap = (v, n) => (v + n) % n, clamp = (v, a, b) => Math.min(b, Math.max(a, v));

function applyTheme(idx, announce = false) {
  set.theme = wrap(idx, THEMES.length);
  dress();
  if (!BOOK[at].duo) Scene.turn(skyAt(), 0);
  render();
  refreshSettings();
  if (announce) notify(`主题 · ${THEMES[themeAt()].name}`);
}
function applyFont(idx, announce = false) {
  set.font = wrap(idx, FONTS.length);
  render();
  refreshSettings();
  document.fonts.load(`20px ${FONTS[fontAt()]}`, "草，").then(() => { widths.clear(); render(); });
  if (announce) notify(`字体 · ${FONT_NAMES[fontAt()]}`);
}
function applySize(val, announce = false) {
  set.size = clamp(val, 14, 32);
  render();
  refreshSettings();
  if (announce) notify(`字号 · ${sizeAt()}`);
}
function applyLead(val, announce = false) {
  set.lead = clamp(val, 12, 24);
  render();
  refreshSettings();
  if (announce) notify(`行高 · ${(set.lead / 10).toFixed(1)}`);
}
function applyPaged(paged, announce = false) {
  set.paged = paged;
  render();
  refreshSettings();
  if (announce) notify(set.paged ? "左右翻页" : "上下滚动");
}

panel.innerHTML = `
  <div class="set-head">
    <span id="set-title">阅读设置</span>
    <button type="button" class="set-close" aria-label="关闭设置">×</button>
  </div>
  <div class="set-row" data-row="0">
    <span class="set-label">主题</span>
    <div class="swatches">
      <span class="swatch-name" id="set-theme-name"></span>
      ${THEMES.map((t, i) => `<button type="button" class="swatch" data-theme="${i}" style="--sw:${t.bg}" aria-label="${t.name}主题" aria-pressed="false" title="${t.name}"></button>`).join("")}
    </div>
  </div>
  <div class="set-row" data-row="1">
    <span class="set-label">字体</span>
    <div class="stepper">
      <button type="button" class="step-btn" data-act="font" data-d="-1" aria-label="上一个字体">‹</button>
      <span class="step-val" id="set-font-val"></span>
      <button type="button" class="step-btn" data-act="font" data-d="1" aria-label="下一个字体">›</button>
    </div>
  </div>
  <div class="set-row" data-row="2">
    <span class="set-label">字号</span>
    <div class="stepper">
      <button type="button" class="step-btn" data-act="size" data-d="-1" aria-label="减小字号">−</button>
      <span class="step-val" id="set-size-val"></span>
      <button type="button" class="step-btn" data-act="size" data-d="1" aria-label="增大字号">+</button>
    </div>
  </div>
  <div class="set-row" data-row="3">
    <span class="set-label">行高</span>
    <div class="stepper">
      <button type="button" class="step-btn" data-act="lead" data-d="-1" aria-label="减小行高">−</button>
      <span class="step-val" id="set-lead-val"></span>
      <button type="button" class="step-btn" data-act="lead" data-d="1" aria-label="增大行高">+</button>
    </div>
  </div>
  <div class="set-row" data-row="4">
    <span class="set-label">翻页</span>
    <div class="seg">
      <button type="button" data-paged="false" aria-pressed="true">上下滚动</button>
      <button type="button" data-paged="true" aria-pressed="false">左右翻页</button>
    </div>
  </div>
  <p class="set-hint">快捷键 <kbd>c</kbd> 主题 · <kbd>T</kbd> 字体 · <kbd>m</kbd> 翻页 · <kbd>{</kbd> <kbd>}</kbd> 切篇</p>
`;

const rowEls = [...panel.querySelectorAll(".set-row")];
const swatchEls = [...panel.querySelectorAll(".swatch")];
const pagedEls = [...panel.querySelectorAll("[data-paged]")];
let row = 0, lastFocus = null, shut = 0;

function refreshSettings() {
  rowEls.forEach((el, i) => el.classList.toggle("on", i === row));
  const curTheme = themeAt();
  $("set-theme-name").textContent = THEMES[curTheme].name;
  swatchEls.forEach((b, i) => b.setAttribute("aria-pressed", String(i === curTheme)));
  $("set-font-val").textContent = FONT_NAMES[fontAt()];
  const sz = sizeAt();
  $("set-size-val").textContent = String(sz);
  panel.querySelector('[data-act="size"][data-d="-1"]').disabled = sz <= 14;
  panel.querySelector('[data-act="size"][data-d="1"]').disabled = sz >= 32;
  $("set-lead-val").textContent = (set.lead / 10).toFixed(1);
  panel.querySelector('[data-act="lead"][data-d="-1"]').disabled = set.lead <= 12;
  panel.querySelector('[data-act="lead"][data-d="1"]').disabled = set.lead >= 24;
  pagedEls.forEach((b) => b.setAttribute("aria-pressed", String((b.dataset.paged === "true") === set.paged)));
}

function stepRow(d) {
  if (row === 0) applyTheme(themeAt() + d);
  else if (row === 1) applyFont(fontAt() + d);
  else if (row === 2) applySize(sizeAt() + d);
  else if (row === 3) applyLead(set.lead + d);
  else if (row === 4) applyPaged(!set.paged);
}

rowEls.forEach((el, i) => {
  el.onpointerenter = () => { row = i; refreshSettings(); };
});
panel.onclick = (e) => {
  e.stopPropagation();
  const closeBtn = e.target.closest(".set-close");
  if (closeBtn) return settings(false);
  const sw = e.target.closest(".swatch");
  if (sw) { row = 0; return applyTheme(Number(sw.dataset.theme)); }
  const st = e.target.closest(".step-btn");
  if (st) {
    const d = Number(st.dataset.d);
    if (st.dataset.act === "font") { row = 1; applyFont(fontAt() + d); }
    else if (st.dataset.act === "size") { row = 2; applySize(sizeAt() + d); }
    else if (st.dataset.act === "lead") { row = 3; applyLead(set.lead + d); }
    return;
  }
  const pg = e.target.closest("[data-paged]");
  if (pg) { row = 4; applyPaged(pg.dataset.paged === "true"); }
};

function settings(open = panel.hidden) {
  if (open) finishOpening();
  const wasOpen = !panel.hidden;
  if (open === wasOpen) return;
  panel.hidden = !open;
  scrim.hidden = !open;
  $("comma").setAttribute("aria-expanded", String(open));
  if (open) {
    lastFocus = document.activeElement;
    row = 0;
    refreshSettings();
    panel.querySelector(".swatch[aria-pressed='true']")?.focus({ preventScroll: true });
  } else {
    shut = performance.now();
    if (lastFocus && lastFocus.isConnected && lastFocus !== document.body) lastFocus.focus({ preventScroll: true });
  }
}
scrim.onclick = (e) => { e.stopPropagation(); settings(false); };
$("comma").onclick = (e) => { e.stopPropagation(); settings(); };
addEventListener("pointerdown", (e) => {
  if (!panel.hidden && !e.target.closest("#set, #comma, #note")) settings(false);
});

/* ---- the other pane: pi, reading the same file ---- */
$("split").onclick = () => jump(BOOK[at].duo ? prevScene : BOOK.length - 1);

/* Real reader questions and pi's grounded replies, triggered as the corresponding paragraph comes into view. */
const NOTES = [
  [
    0,
    "开头为什么要把两株枣树分开写？",
    "把“两株”拆成两遍，视线被强行拉慢——先看一株，再看一株，院子里只剩单调和孤寂。后面紧接“**奇怪而高**”的夜空，1924 年北京秋夜那种冷硬的压迫感一下子就立住了。",
  ],
  [
    3,
    "这里的枣树和前面的小粉红花是对照着写的吗？",
    "是。小粉红花在冷夜里“**瑟缩地做梦**”，盼着春天；枣树既知春后还是秋，索性落尽叶子、“**单剩干子**”，默默直刺天空。一个是柔弱的希冀，一个是清醒的硬扛。",
  ],
  [
    6,
    "“这声音就在我嘴里”是什么感觉？",
    "夜半听见吃吃的冷笑，以为是旁人在嘲讽，回神才发觉笑的是自己。被这声清醒的**自嘲**赶回屋里、旋高灯火，视角也从院外正式收进了内心。",
  ],
  [
    9,
    "为什么把扑灯的小青虫叫“英雄”？",
    "前面写“**我以为这火是真的**”——小青虫明知扑上去会死，仍一头撞向光亮，和窗外单剩干子也要刺向天空的枣树是同一种人。敬奠它们，也是敬奠明知徒劳仍向光而去的人。",
  ],
];
const talkEl = $("talk"), busy = $("busy"), told = new Set();
const CJK = /[\u2e80-\uffef“”]+|[^\u2e80-\uffef“”]+/g, isWide = /[\u2e80-\uffef“”]/;
const end = () => { talkEl.scrollTop = 1e6; };
/* Every run of Chinese gets its own span, so it can sit on the cell grid. */
function cells(el, str) {
  el.textContent = "";
  for (const t of str.match(CJK) ?? []) {
    const e = el.appendChild(document.createElement("span"));
    if (isWide.test(t)) e.className = "z";
    e.textContent = t;
  }
  return el;
}
const block = (tag, cls) => { const e = document.createElement(tag); e.className = cls; busy.before(e); return e; };

/* The words on the left right now, the way another pane reads them. */
function capture() {
  const H = page.clientHeight, y = view.scrollTop;
  const seen = laid.out.map((g, i) => ({ g, i })).filter(({ g }) => (set.paged ? g.pg === leaf : g.y > y + 36 && g.y + g.s < y + H - 40));
  const paras = [[...BOOK[at].name]];
  let last = -1;
  for (const { g, i } of seen) {
    if (g.head) continue;
    const p = laid.paras.findLastIndex((s) => s <= i);
    if (p !== last) paras.push([]);
    last = p;
    paras.at(-1).push(g.c);
  }
  const n = Math.max(10, Math.floor((talkEl.clientWidth - 16) / 15.66)), rows = [];
  for (const p of paras) for (let i = 0; i < p.length; i += n) rows.push(p.slice(i, i + n).join(""));
  return rows;
}
function due() {
  const H = page.clientHeight, y = view.scrollTop, bottom = y + H >= laid.tall - 2;
  return NOTES.findIndex(([p], i) => {
    const g = laid.out[laid.paras[p]];
    return !told.has(i) && (set.paged ? g.pg === leaf : g.y > y + 30 && g.y < y + H * (bottom ? 1 : .72));
  });
}

/* pi reads along: reader asks a question about the page on the left, pi captures the pane and responds. */
let reading = false, later = 0, talkRun = 0, spinTimer = 0;
function stopTalk() {
  ++talkRun;
  clearTimeout(later);
  clearInterval(spinTimer);
  busy.classList.remove("on");
  $("ask").firstChild.textContent = "";
  reading = false;
}
function follow(ms = 500) {
  clearTimeout(later);
  if (BOOK[at].duo) later = setTimeout(talk, calm ? 0 : ms);
}
async function talk() {
  if (reading || !BOOK[at].duo || raw) return;
  const n = due();
  if (n < 0) return;
  const [, question, answer] = NOTES[n];
  const myRun = ++talkRun;
  const created = [];
  const abort = () => {
    $("ask").firstChild.textContent = "";
    created.forEach((el) => el.remove());
  };
  reading = true;
  const input = $("ask").firstChild;
  input.className = "z";
  input.textContent = "";
  for (const c of question) {
    if (myRun !== talkRun || !BOOK[at].duo) return abort();
    input.textContent += c; await wait(48);
  }
  await wait(320);
  if (myRun !== talkRun || !BOOK[at].duo) return abort();
  input.textContent = "";
  created.push(cells(block("p", "ask"), question));
  busy.classList.add("on");
  let f = 0;
  clearInterval(spinTimer);
  spinTimer = setInterval(() => { busy.dataset.f = "⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏"[f++ % 10]; }, 80);
  end(); await wait(460);
  if (myRun !== talkRun || !BOOK[at].duo) return abort();
  const tool = block("div", "tool run");
  created.push(tool);
  tool.innerHTML = "<b>$ rex capture -b epv --trim</b>";
  end(); await wait(380);
  if (myRun !== talkRun || !BOOK[at].duo) return abort();
  const rows = capture(), more = rows.length - 5;
  if (more > 0) cells(tool.appendChild(document.createElement("p")), `... (${more} earlier lines, ctrl+o to expand)`);
  cells(tool.appendChild(document.createElement("p")), rows.slice(-5).join("\n")).className = more > 0 ? "tail" : "";
  tool.classList.remove("run");
  end(); await wait(640);
  if (myRun !== talkRun || !BOOK[at].duo) return abort();
  const sayBox = block("div", "say");
  created.push(sayBox);
  const say = sayBox.appendChild(document.createElement("p"));
  for (const [k, part] of answer.split("**").entries()) {
    const span = say.appendChild(document.createElement(k % 2 ? "b" : "span"));
    for (let i = 0; i < part.length;) {
      if (myRun !== talkRun || !BOOK[at].duo) return abort();
      i += 2; cells(span, part.slice(0, i)); end(); await wait(30);
    }
  }
  told.add(n);
  clearInterval(spinTimer); busy.classList.remove("on");
  end();
  reading = false;
  follow(1400);
}

/* ---- pointer, wheel & keyboard controls ---- */
page.onclick = (e) => {
  if (!panel.hidden || !getSelection().isCollapsed || performance.now() - shut < 250) return;
  step(e.clientX - page.getBoundingClientRect().left < page.offsetWidth * .3 ? -1 : 1);
};
page.onpointermove = (e) => {
  if (!panel.hidden) { page.classList.remove("prev", "next"); return; }
  const left = e.clientX - page.getBoundingClientRect().left < page.offsetWidth * .3;
  page.classList.toggle("prev", left); page.classList.toggle("next", !left);
};
let swipe = null;
page.ontouchstart = (e) => { swipe = [e.touches[0].clientX, e.touches[0].clientY]; };
page.ontouchend = (e) => {
  if (!swipe || !panel.hidden) return;
  const dx = e.changedTouches[0].clientX - swipe[0], dy = e.changedTouches[0].clientY - swipe[1];
  if (Math.abs(dx) > 40 && Math.abs(dx) > Math.abs(dy) * 1.5) { e.preventDefault(); set.paged ? step(dx < 0 ? 1 : -1) : turn(dx < 0 ? 1 : -1); }
};
/* The wheel scrolls. A fresh push at either end goes on to the next piece; leftover momentum does not. */
let rolled = 0, edge = 0, turned = 0;
addEventListener("wheel", (e) => {
  if (e.target.closest("#agent") || e.ctrlKey || raw || !panel.hidden) return;
  const t = performance.now(), fresh = t - rolled > 160, d = Math.sign(e.deltaY);
  rolled = t;
  if (set.paged) {
    if (Math.abs(e.deltaY) > 8 && (fresh || t - turned > 700)) { turned = t; step(d); }
    return;
  }
  const y = view.scrollTop, atEnd = d > 0 ? y + page.clientHeight >= laid.tall - 2 : y < 1;
  if (fresh) edge = atEnd ? d : 0;
  if (atEnd && edge === d && t - turned > 700) { turned = t; edge = 0; return turn(d, d < 0); }
  if (!e.target.closest("#view")) view.scrollTop += e.deltaMode ? e.deltaY * 36 : e.deltaY;
}, { passive: true });

const NEXT = [" ", "ArrowRight", "PageDown", "l"], PREV = ["ArrowLeft", "PageUp", "h", "b"];
addEventListener("keydown", (e) => {
  if (e.metaKey || e.ctrlKey || e.altKey) return;
  if ((e.key === " " || e.key === "Enter") && e.target.closest("button, a")) return;
  const k = e.key;
  if (k === "," || k === "，") { e.preventDefault(); return settings(); }
  if (!panel.hidden) {
    if (k === "Escape" || k === "q") settings(false);
    else if (k === "j" || k === "ArrowDown") { row = wrap(row + 1, rowEls.length); refreshSettings(); }
    else if (k === "k" || k === "ArrowUp") { row = wrap(row - 1, rowEls.length); refreshSettings(); }
    else if (k === "l" || k === "ArrowRight") stepRow(1);
    else if (k === "h" || k === "ArrowLeft") stepRow(-1);
    else return;
    return e.preventDefault();
  }
  if (k === "{" || k === "「") { turn(-1); return e.preventDefault(); }
  if (k === "}" || k === "」") { turn(1); return e.preventDefault(); }
  if (k === "c") { finishOpening(); applyTheme(themeAt() + 1, true); return e.preventDefault(); }
  if (k === "T") { finishOpening(); applyFont(fontAt() + 1, true); return e.preventDefault(); }
  if (k === "m") { finishOpening(); applyPaged(!set.paged, true); return e.preventDefault(); }
  if (k === "+" || k === "=" || k === "＋") { finishOpening(); applySize(sizeAt() + 1, true); return e.preventDefault(); }
  if (k === "-" || k === "－") { finishOpening(); applySize(sizeAt() - 1, true); return e.preventDefault(); }
  if (NEXT.includes(k)) step(e.shiftKey && k === " " ? -1 : 1);
  else if (PREV.includes(k)) step(-1);
  else if (k === "j" || k === "ArrowDown") nudge(1);
  else if (k === "k" || k === "ArrowUp") nudge(-1);
  else return;
  e.preventDefault();
});

/* ---- copy ---- */
let copyTimer = 0;
cmdBtn.onclick = async (e) => {
  e.stopPropagation();
  const code = cmdBtn.querySelector("code");
  try { await navigator.clipboard.writeText(code.textContent); }
  catch { getSelection().selectAllChildren(code); return; }
  cmdBtn.classList.add("ok");
  clearTimeout(copyTimer);
  copyTimer = setTimeout(() => cmdBtn.classList.remove("ok"), 1400);
};

/* ---- opening: a command, a screen of terminal text, and then a page ---- */
async function start() {
  const me = ++run;
  raw = true; anchor = 0;
  text.classList.remove("glide", "swap");
  text.style.visibility = "hidden";
  page.classList.add("raw");
  shell.className = ""; shell.innerHTML = "<s>~ ❯</s> ";
  $("title").innerHTML = "zsh <s>~</s>";
  updateBar(false);
  dress(); fit();
  await Promise.race([Promise.all(["400 20px 'epv song'", "600 30px 'epv song'"].map((f) => document.fonts.load(f, "秋夜枣树"))), wait(2500)]).catch(() => {});
  await wait(420);
  for (const c of "epv 野草.epub") { if (me !== run) return; shell.append(c); await wait(c === " " ? 90 : 46); }
  await wait(260);
  if (me !== run) return;
  render();
  text.style.visibility = "";
  await wait(420);
  if (me !== run) return;
  $("title").innerHTML = "epv <s>野草.epub</s>";
  shell.className = "done";
  text.classList.add("glide");
  void text.offsetWidth;
  raw = false;
  render("glide");
  page.classList.remove("raw");
  await wait(1250);
  text.classList.remove("glide");
  for (const f of ["'epv kai'", "'epv fang'"]) document.fonts.load("20px " + f, "草").catch(() => {});
}
start();
