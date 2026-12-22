"use strict";
const $ = (s, r = document) => r.querySelector(s);
const $$ = (s, r = document) => [...r.querySelectorAll(s)];
const body = document.body, root = document.documentElement;
const INSTALL = $("#cmd").textContent;
const calm = matchMedia("(prefers-reduced-motion: reduce)").matches;
const t0 = performance.now();

let toastTimer;
function toast(text) {
  const t = $("#toast");
  t.textContent = text;
  t.classList.add("on");
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => t.classList.remove("on"), 1200);
}

/* ---- the install in the other pane: names and versions from a real run ---- */
const CRATES = "proc-macro2 v1.0.107|unicode-ident v1.0.27|quote v1.0.47|libc v0.2.192|cfg-if v1.0.5|siphasher v1.0.5|rustversion v1.0.23|fastrand v2.5.0|parking_lot_core v0.9.12|scopeguard v1.2.0|simd-adler32 v0.3.10|smallvec v1.16.7|autocfg v1.5.2|bitflags v2.13.2|crc32fast v1.5.6|lock_api v0.4.14|phf_shared v0.14.0|adler2 v2.0.1|log v0.4.35|new_debug_unreachable v1.0.6|signal-hook v0.3.18|precomputed-hash v0.1.1|miniz_oxide v0.9.1|memchr v2.8.4|unicode-segmentation v1.14.0|num-traits v0.2.19|cfg_aliases v0.2.2|zlib-rs v0.6.10|phf_generator v0.14.0|serde_core v1.0.230|nix v0.32.0|phf_codegen v0.14.0|convert_case v0.10.0|phf v0.14.0|getrandom v0.4.4|thiserror v2.0.21|rustix v1.1.7|litrs v1.1.0|zmij v1.0.23|tendril v0.5.1|document-features v0.2.12|miniz_oxide v0.8.9|fdeflate v0.3.7|color_quant v1.1.0|weezl v0.1.12|quick-error v2.0.1|zune-core v0.5.5|pxfm v0.2.2|serde_json v1.0.157|constant_time_eq v0.6.2|encoding_rs v0.8.44|equivalent v1.0.3|byteorder-lite v0.1.0|syn v2.0.119|syn v3.0.10|string_cache_codegen v0.11.2|serde v1.0.230|hashbrown v0.17.2|image-webp v0.2.5|gif v0.14.2|web_atoms v0.3.0|zune-jpeg v0.5.17|errno v0.3.15|signal-hook-registry v1.4.9|mio v1.2.6|parking_lot v0.12.5|string_cache v0.11.0|indexmap v2.15.0|signal-hook-mio v0.2.5|simdutf8 v0.1.5|bytemuck v1.25.2|multiversion_no_op v1.0.0|flate2 v1.1.11|typed-path v0.13.0|moxcms v0.8.2|tinyvec v1.13.3|png v0.18.1|itoa v1.0.19|roxmltree v0.21.3|unicode-normalization v0.1.26|thiserror-impl v2.0.21|markup5ever v0.40.0|serde_derive v1.0.230|base64 v0.23.1|html5ever v0.40.1|unicode-linebreak v0.1.5|unicode-width v0.2.3|fast_image_resize v6.2.0|zeroize_derive v1.5.0|derive_more-impl v2.1.1|zeroize v1.9.2|derive_more v2.1.1|zip v9.10.0|crossterm v0.29.0|image v0.25.10|epubview v0.1.0".split("|");
const log = $("#log");
const esc = (s) => s.replace(/[&<>]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;" })[c]);
const tag = (verb, rest) => `<b>${verb.padStart(12)}</b> ${esc(rest)}`;
const HEAD = [
  `<span class="p">~ $</span> <em>cargo install --git \\</em>`,
  `<em>      https://github.com/Umupa/epubview</em>`,
  tag("Updating", "crates.io index"),
  tag("Installing", "epubview v0.1.0"),
];
let built = 0, target = 0, finished = "", lastLog = "";

function spent() {
  const s = Math.max(1, Math.round((performance.now() - t0) / 1000)), m = Math.floor(s / 60);
  return { s: s % 60, m, zh: m ? `${m} 分 ${s % 60} 秒` : `${s} 秒`, en: m ? `${m}m ${String(s % 60).padStart(2, "0")}s` : `${s}.00s` };
}

function drawLog() {
  const lines = [...HEAD, ...CRATES.slice(0, built).map((c) => tag("Compiling", c))];
  if (finished) {
    lines.push(tag("Finished", "`release` profile [optimized]"), " ".repeat(13) + `target(s) in ${finished}`,
      tag("Installing", "~/.cargo/bin/epubview"), tag("Installing", "~/.cargo/bin/epv"),
      tag("Installed", "package `epubview v0.1.0`"), "",
      `<span class="p">~ $</span> <em>epv 野草.epub</em><span class="cur"></span>`);
  } else {
    const n = CRATES.length, w = 14, k = Math.round((built / n) * w);
    lines.push(`<b>${"Building".padStart(12)}</b> [${"=".repeat(Math.max(0, k - 1))}${k ? ">" : ""}${" ".repeat(w - Math.max(k, 0))}] ${built}/${n}`);
  }
  const html = lines.join("\n");
  if (html === lastLog) return;
  lastLog = html;
  log.innerHTML = html;
  log.classList.toggle("full", log.scrollHeight > $("#term").clientHeight);
}

setInterval(() => {
  if (finished) return;
  if (built < target) {
    built += Math.max(1, Math.ceil((target - built) / 6));
    built = Math.min(built, target);
  } else if (built === CRATES.length) {
    finished = spent().en;
  }
  drawLog();
}, 130);

/* ---- header, footer, progress ---- */
const sections = $$("section");
function progress() {
  const max = root.scrollHeight - innerHeight;
  return max > 0 ? Math.min(1, scrollY / max) : 1;
}
function onScroll() {
  const p = progress(), pct = Math.round(p * 100);
  $("#pct").textContent = pct + "%";
  const now = sections.findLast((s) => s.getBoundingClientRect().top < innerHeight * 0.4) || sections[0];
  $("#where").textContent = now.dataset.title;
  target = Math.max(target, 6 + Math.round(Math.min(1, p / 0.93) * (CRATES.length - 6)));
  if (p > 0.8 && !finished) $("#spent").textContent = ` ${spent().zh}`;
}
addEventListener("scroll", onScroll, { passive: true });
addEventListener("resize", () => { fitMeasure(); onScroll(); hidePill(); drawLog(); });

/* Whole characters per line, as the reader does it. */
function fitMeasure() {
  const book = $("#book");
  book.style.width = "";
  const em = parseFloat(getComputedStyle(book).fontSize);
  const w = Math.floor(book.getBoundingClientRect().width / em + 0.01) * em + "px";
  book.style.width = w;
  root.style.setProperty("--w", w);
}

/* ---- page color ---- */
const THEMES = [["white", "白色"], ["sepia", "羊皮纸"], ["green", "护眼绿"], ["dark", "深色"]];
let theme = matchMedia("(prefers-color-scheme: dark)").matches ? 3 : 0;
function setTheme(i, say) {
  theme = i;
  root.dataset.theme = THEMES[i][0];
  if (say) toast(THEMES[i][1]);
}
setTheme(theme);

/* ---- typeface ---- */
const FACES = [
  ["苹方", "var(--sans)"],
  ["思源宋体", '"epv song", "Source Han Serif SC", "Songti SC", serif'],
  ["霞鹜文楷", '"epv kai", "LXGW WenKai", "Kaiti SC", serif'],
  ["朱雀仿宋", '"epv fang", STFangsong, serif'],
];
let face = 0;
const mac = /Mac|iPhone|iPad/.test(navigator.userAgent);
if (!mac) FACES[0][0] = "系统黑体";
for (const [i, [name, stack]] of FACES.entries()) {
  const b = document.createElement("button");
  b.textContent = name;
  b.style.fontFamily = stack;
  b.onclick = () => setFace(i);
  $("#faces").append(b);
}
async function setFace(i, say) {
  face = i;
  const stack = FACES[i][1];
  if (stack.startsWith('"')) await document.fonts.load(`20px ${stack.split(",")[0]}`, "枣树").catch(() => {});
  if (face !== i) return;
  // Keep the line being read in place while everything reflows.
  const mid = sections.find((s) => s.getBoundingClientRect().bottom > 80), before = mid.getBoundingClientRect().top;
  root.style.setProperty("--face", stack);
  scrollBy({ top: mid.getBoundingClientRect().top - before, behavior: "instant" });
  $$("#faces button").forEach((b, k) => b.setAttribute("aria-pressed", k === i));
  if (say) toast(FACES[i][0]);
}
setFace(0);

/* ---- sentences ---- */
const sentences = [];
for (const p of $$("#passage p")) {
  const parts = p.textContent.match(/[^。]+。/g);
  p.textContent = "";
  for (const text of parts) {
    const s = document.createElement("span");
    s.className = "s";
    s.textContent = text;
    s.onclick = (e) => { e.stopPropagation(); select(sentences.indexOf(s)); };
    p.append(s);
    sentences.push(s);
  }
}
let cur = -1, color = "1", style = "0", undo = null;
sentences[2].dataset.c = "1"; sentences[2].dataset.s = "0";
sentences[4].dataset.c = "2"; sentences[4].dataset.s = "1";

const pill = $("#pill");
function select(i) {
  cur = Math.max(0, Math.min(sentences.length - 1, i));
  sentences.forEach((s, k) => s.classList.toggle("sel", k === cur && !s.dataset.c));
  reveal(sentences[cur]);
  drawPill();
}
function reveal(el) {
  const r = el.getBoundingClientRect();
  if (r.top < 110 || r.bottom > innerHeight - 80) scrollBy({ top: r.top - innerHeight * 0.35, behavior: "instant" });
}
function drawPill() {
  const s = sentences[cur];
  pill.innerHTML = [1, 2, 3, 4].map((c) => `<button class="dot s-dot" data-c="${c}" style="--c:${["#f5b43c", "#35b979", "#2493ee", "#a972f0"][c - 1]}" aria-label="颜色 ${c}" aria-pressed="${s.dataset.c == c}"></button>`).join("") +
    "<hr>" + ["background:color-mix(in srgb,var(--c) 45%,transparent);border-radius:3px", "text-decoration-line:underline;text-decoration-style:wavy", "text-decoration-line:underline"]
      .map((css, k) => `<button class="st" data-s="${k}" style="--c:${["#f5b43c", "#35b979", "#2493ee", "#a972f0"][(s.dataset.c || color) - 1]}" aria-label="${["马克笔", "波浪线", "直线"][k]}"><span style="${css}">A</span></button>`).join("") +
    (s.dataset.c ? '<hr><button data-x aria-label="删除">✕</button>' : "");
  pill.hidden = false;
  place(pill, s);
}
function place(el, at) {
  const r = at.getClientRects()[0], w = el.offsetWidth, h = el.offsetHeight;
  const paneW = body.clientWidth - parseFloat(getComputedStyle(body).paddingRight);
  el.style.left = Math.max(12, Math.min(r.left + r.width / 2 - w / 2, paneW - w - 12)) + "px";
  el.style.top = scrollY + (r.top - h - 8 > 56 ? r.top - h - 8 : r.bottom + 8) + "px";
}
function hidePill() {
  if (cur < 0) return;
  sentences[cur].classList.remove("sel");
  cur = -1;
  pill.hidden = true;
}
function paint(c, st) {
  if (cur < 0) return;
  color = c || color; style = st ?? style;
  Object.assign(sentences[cur].dataset, { c: color, s: style });
  sentences[cur].classList.remove("sel");
  drawPill();
}
function erase() {
  const s = sentences[cur];
  if (!s?.dataset.c) return;
  undo = [s, s.dataset.c, s.dataset.s];
  delete s.dataset.c; delete s.dataset.s;
  hidePill();
  toast("已删除，按 u 撤销");
}
pill.onclick = (e) => {
  e.stopPropagation();
  const b = e.target.closest("button");
  if (!b) return;
  if (b.dataset.c) paint(b.dataset.c, sentences[cur].dataset.s);
  else if (b.dataset.s) paint(sentences[cur].dataset.c, b.dataset.s);
  else erase();
};

/* ---- footnote ---- */
const note = $("#note");
for (const r of $$(".ref")) r.onclick = (e) => {
  e.stopPropagation();
  note.textContent = r.dataset.note;
  note.hidden = false;
  place(note, r);
};
document.addEventListener("click", () => { hidePill(); note.hidden = true; });

/* ---- search ---- */
const find = $("#find"), q = $("#q");
let hits = [], pick = 0, active = null, back = [], ahead = [];
const blocks = $$("#book h1, #book h2, #book p").filter((b) => b.id !== "faces" && b.offsetParent);

function rangeOf(block, start, len) {
  const walk = document.createTreeWalker(block, NodeFilter.SHOW_TEXT), r = document.createRange();
  let at = 0, n, begun = false;
  while ((n = walk.nextNode())) {
    const end = at + n.length;
    if (!begun && start < end) { r.setStart(n, start - at); begun = true; }
    if (begun && start + len <= end) { r.setEnd(n, start + len - at); return r; }
    at = end;
  }
  return null;
}
function search() {
  const needle = q.value.trim().toLowerCase();
  hits = [];
  if (needle) for (const b of blocks) {
    const text = b.textContent.toLowerCase();
    for (let i = text.indexOf(needle); i >= 0; i = text.indexOf(needle, i + needle.length)) hits.push({ b, i, n: needle.length });
  }
  pick = Math.max(0, hits.findIndex((h) => h.b.getBoundingClientRect().bottom > 60));
  drawHits();
}
function drawHits() {
  let last = null;
  $("#count").textContent = q.value.trim() ? (hits.length ? `${pick + 1}/${hits.length}` : "0") : "";
  $("#hits").innerHTML = hits.map((h, k) => {
    const t = h.b.textContent, title = h.b.closest("section").dataset.title, a = Math.max(0, h.i - 12);
    const head = title !== last ? `<small>${esc(title)}</small>` : "";
    last = title;
    return `${head}<button data-i="${k}" aria-selected="${k === pick}">${a ? "…" : ""}${esc(t.slice(a, h.i))}<mark>${esc(t.slice(h.i, h.i + h.n))}</mark>${esc(t.slice(h.i + h.n, h.i + 70))}</button>`;
  }).join("");
  $('#hits [aria-selected="true"]')?.scrollIntoView({ block: "nearest" });
}
function openFind() { hidePill(); note.hidden = true; find.showModal(); q.select(); search(); }
function goHit(i) {
  const n = active.hits.length;
  active.i = (i + n) % n;
  const all = active.hits.map((h) => rangeOf(h.b, h.i, h.n)).filter(Boolean), here = rangeOf(...Object.values(active.hits[active.i]));
  if (window.Highlight) {
    CSS.highlights.set("found", new Highlight(...all));
    CSS.highlights.set("here", new Highlight(here));
  }
  reveal(here);
  $("#found").textContent = `${active.q}  ${active.i + 1}/${n}`;
}
function acceptFind() {
  if (!hits.length) return;
  remember();
  active = { hits, q: q.value.trim(), i: pick };
  find.close();
  goHit(pick);
}
function endFind() {
  active = null;
  window.Highlight && CSS.highlights.clear();
  $("#found").textContent = "";
}
q.oninput = search;
q.onkeydown = (e) => {
  if (e.isComposing) return;
  const d = { ArrowDown: 1, ArrowUp: -1 }[e.key];
  if (d) { e.preventDefault(); pick = Math.max(0, Math.min(hits.length - 1, pick + d)); drawHits(); }
  if (e.key === "Enter") { e.preventDefault(); acceptFind(); }
};
$("#hits").onclick = (e) => { const b = e.target.closest("button"); if (b) { pick = +b.dataset.i; acceptFind(); } };

const remember = () => { back.push(scrollY); ahead = []; };
const jump = (y) => scrollTo({ top: y, behavior: "instant" });
const chapter = (d) => {
  const tops = sections.map((s) => s.getBoundingClientRect().top + scrollY), y = scrollY + 90;
  const i = d > 0 ? tops.findIndex((t) => t > y + 10) : tops.findLastIndex((t) => t < y - 10);
  if (i >= 0) jump(tops[i]);
};

/* ---- help ---- */
const KEYS = [["空格", "下一页"], ["b", "上一页"], ["{ }", "上一章、下一章"], ["g G", "开头、末尾"], ["/", "搜索"], ["n N", "下一处、上一处"], ["o O", "回到刚才、再前进"],
  ["v j k", "逐句选择"], ["1 – 4", "划线"], ["s", "换划线样式"], ["d u", "删除、撤销"], ["+ −", "字号"], ["T", "字体"], ["c", "主题"], ["q", "合上"]];
function openHelp() {
  const h = new Date().getHours();
  const hi = h < 5 || h > 22 ? "夜深了，慢慢读" : h < 11 ? "早上好" : h < 13 ? "中午好" : h < 18 ? "下午好" : "晚上好";
  $("#help").innerHTML = `<strong>epubview</strong><p>在终端里，安静地读一本书。</p><p>${hi}。这一页读到 ${$("#pct").textContent}。</p><dl>${KEYS.map(([k, d]) => `<div><dt>${k}</dt><dd>${d}</dd></div>`).join("")}</dl>`;
  $("#help").showModal();
}
for (const d of $$("dialog")) d.addEventListener("click", (e) => { e.stopPropagation(); if (e.target === d) d.close(); });

/* ---- closing the book ---- */
const shell = $("#shell");
function quit() {
  shell.innerHTML = `<div><span class="p">~ $</span> epv epubview.epub</div><span>《epubview》${$("#pct").textContent === "100%" ? "读完了。" : `读到 ${$("#pct").textContent}，下次接着读。`}</span><div><span class="p">~ $</span> </div><br><span>按任意键接着读</span>`;
  shell.hidden = false;
}
const reopen = () => { shell.hidden = true; };
shell.onclick = (e) => { e.stopPropagation(); reopen(); };

/* ---- keys ---- */
const FULL = { "，": ",", "。": ".", "、": "/", "《": "<", "》": ">", "？": "?", "：": ":", "「": "{", "」": "}", "｛": "{", "｝": "}", "＋": "+", "－": "-", "＝": "=" };
let size = 0;
function resize(d) {
  const base = parseFloat(getComputedStyle(root).getPropertyValue("--size"));
  size = Math.max(14, Math.min(30, base + d));
  root.style.setProperty("--size", size + "px");
  fitMeasure();
  toast(size);
}
const page = (d) => scrollBy({ top: d * (innerHeight - 140), behavior: calm ? "instant" : "smooth" });
const ACT = {
  c: () => setTheme((theme + 1) % 4, true),
  T: () => setFace((face + 1) % FACES.length, true),
  "?": openHelp, "/": openFind,
  v: () => (cur < 0 ? select(sentences.findIndex((s) => s.getBoundingClientRect().top > 60 && s.getBoundingClientRect().bottom < innerHeight) || 0) : hidePill()),
  j: () => (cur < 0 ? scrollBy(0, 40) : select(cur + 1)),
  k: () => (cur < 0 ? scrollBy(0, -40) : select(cur - 1)),
  s: () => cur < 0 ? select(0) : paint(null, String(((sentences[cur].dataset.c ? +sentences[cur].dataset.s : -1) + 1) % 3)),
  d: () => (cur < 0 ? select(2) : erase()),
  u: () => { if (undo) { Object.assign(undo[0].dataset, { c: undo[1], s: undo[2] }); reveal(undo[0]); undo = null; } },
  o: () => { if (back.length) { ahead.push(scrollY); jump(back.pop()); } else toast("还没有去过别处"); },
  O: () => { if (ahead.length) { back.push(scrollY); jump(ahead.pop()); } },
  n: () => active && goHit(active.i + 1), N: () => active && goHit(active.i - 1),
  "{": () => chapter(-1), "}": () => chapter(1),
  g: () => { remember(); jump(0); }, G: () => { remember(); jump(root.scrollHeight); },
  b: () => page(-1), l: () => page(1), h: () => page(-1), " ": () => page(1),
  "+": () => resize(1), "=": () => resize(1), "-": () => resize(-1),
  q: () => (cur >= 0 || active ? (hidePill(), endFind()) : quit()),
};
for (const c of "1234") ACT[c] = () => { if (cur < 0) select(0); paint(c); };

addEventListener("keydown", (e) => {
  if (e.metaKey || e.ctrlKey || e.altKey || e.isComposing) return;
  if (!shell.hidden) { e.preventDefault(); return reopen(); }
  if (e.target === q || e.target.type === "range") return;
  if ($("#help").open) { e.preventDefault(); return $("#help").close(); }
  if (e.key === "Escape") { hidePill(); note.hidden = true; return endFind(); }
  const key = FULL[e.key] || e.key;
  if (key === " " && (e.shiftKey || e.target.closest("button, a, video"))) return;
  if (!ACT[key]) return;
  e.preventDefault();
  for (const b of $$(`.k[data-key="${CSS.escape(key)}"]`)) { b.classList.add("down"); setTimeout(() => b.classList.remove("down"), 120); }
  ACT[key]();
});
for (const b of $$(".k[data-key]")) b.onclick = (e) => { e.stopPropagation(); ACT[b.dataset.key](); };

/* ---- copy, wipe, film ---- */
for (const b of $$("[data-copy]")) b.onclick = async () => {
  try { await navigator.clipboard.writeText(INSTALL); toast("已复制"); }
  catch { getSelection().selectAllChildren($("#cmd")); toast("请按复制快捷键"); }
};
$("#wipe input").oninput = (e) => $("#wipe").style.setProperty("--x", e.target.value + "%");
const film = $("#film"), play = $("#play");
if (calm) {
  play.hidden = false;
  play.onclick = () => { film.paused ? film.play() : film.pause(); play.textContent = film.paused ? "播放" : "暂停"; };
} else {
  new IntersectionObserver(([e]) => (e.isIntersecting ? film.play().catch(() => { film.controls = true; }) : film.pause()), { threshold: 0.4 }).observe(film);
}

fitMeasure();
onScroll();
drawLog();
