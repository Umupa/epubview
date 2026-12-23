"use strict";
/* What is outside the window: two date trees, some grass, and the weather of the page being read. */
const Scene = (() => {
  const back = document.getElementById("back"), front = document.getElementById("front");
  const B = back.getContext("2d"), F = front.getContext("2d");
  const still = matchMedia("(prefers-reduced-motion: reduce)").matches;
  const rgb = (h) => [1, 3, 5].map((i) => parseInt(h.slice(i, i + 2), 16));
  const mix = (a, b, t) => a.map((v, i) => v + (b[i] - v) * t);
  const css = (c, a = 1) => `rgba(${c[0] | 0},${c[1] | 0},${c[2] | 0},${a})`;
  const clamp = (v, a, b) => Math.min(b, Math.max(a, v));

  const look = (top, low, tree, near, far, ink, o) => ({
    topHex: top, top: rgb(top), low: rgb(low), tree: rgb(tree), near: rgb(near), far: rgb(far),
    ink, tall: 1, night: 0, snow: 0, kite: 0, dark: false, ...o,
  });
  const LOOKS = [
    look("#0c1c42", "#23427c", "#060b1a", "#050a16", "#0d1b3a", "#e6ebf7", { night: 1, dark: true }),
    look("#d3d9e0", "#eceef0", "#363b44", "#8d8a80", "#c0beb6", "#2a2f38", { snow: 1, tall: .55 }),
    look("#dfcda6", "#f3e6c8", "#57442f", "#8a6c3c", "#bfa36c", "#41331f", { kite: 1, tall: .8 }),
    look("#b9dcc6", "#eaf4df", "#1f3d2b", "#1d5230", "#5a9a63", "#173222", { tall: 2.1 }),
    look("#a9bbd6", "#f7dcc6", "#39364a", "#5d5560", "#b9a3a0", "#2b2a38", { tall: .9 }),
  ];
  let W = 0, H = 0, D = 1, win = { l: 0, r: 0, t: 0, b: 0 };
  let from = LOOKS[0], to = LOOKS[0], blend = 1, now = LOOKS[0];
  let seed = 1;
  const rnd = () => {
    let t = (seed = (seed + 0x6d2b79f5) | 0);
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
  const R = (a, b) => a + (b - a) * rnd();

  let trees = null, blades = [], stars = [], flakes = [], drift = [], puffs = [];
  const gust = { x: -9e3, dir: 1, power: 0 };
  const hand = { x: -9e3, y: -9e3, v: 0 };

  /* Straight, bare and thorny: "默默地铁似的直刺着奇怪而高的天空". */
  function branch(g, x, y, a, len, w, depth) {
    const n = Math.max(3, Math.round(len / 16));
    let px = x, py = y, pa = a;
    for (let i = 0; i < n; i++) {
      const t = i / n, w0 = w * (1 - t * .9), w1 = w * (1 - (i + 1) / n * .9);
      pa += R(-.17, .17) + (a - pa) * .35 + Math.sin(-Math.PI / 2 - pa) * (depth ? .07 : .02);
      const nx = px + Math.cos(pa) * len / n, ny = py + Math.sin(pa) * len / n;
      const ox = Math.sin(pa), oy = -Math.cos(pa);
      g.beginPath();
      g.moveTo(px + ox * w0 / 2, py + oy * w0 / 2);
      g.lineTo(nx + ox * w1 / 2, ny + oy * w1 / 2);
      g.lineTo(nx - ox * w1 / 2, ny - oy * w1 / 2);
      g.lineTo(px - ox * w0 / 2, py - oy * w0 / 2);
      g.fill();
      g.beginPath(); g.arc(nx, ny, w1 / 2, 0, 7); g.fill();
      if (depth < 4 && i >= (depth ? 1 : n * .36) && i < n - 1 && rnd() < [.62, .4, .3, .22][depth]) {
        const side = rnd() < .5 ? -1 : 1;
        branch(g, nx, ny, pa + side * R(.34, .8), len * R(.4, .66) * (1 - t * .4), Math.max(1, w1 * R(.5, .72)), depth + 1);
      }
      if (depth > 0 && rnd() < .3) {
        const s = pa + (rnd() < .5 ? 1 : -1) * R(.8, 1.3);
        g.lineWidth = .7; g.beginPath(); g.moveTo(nx, ny); g.lineTo(nx + Math.cos(s) * 5, ny + Math.sin(s) * 5); g.stroke();
      }
      px = nx; py = ny;
    }
  }
  function growTrees() {
    trees = new OffscreenCanvas(W * D, H * D);
    const g = trees.getContext("2d");
    g.scale(D, D); g.fillStyle = g.strokeStyle = "#000";
    const small = W < 700, s = small ? H * .52 : Math.min(H * .72, W * .46);
    seed = 90210; branch(g, small ? W * -.045 : Math.max(W * .1, (W / 2 - 400) * .52), H + 10, -Math.PI / 2 + .05, s, small ? 17 : 26, 0);
    seed = 7431; branch(g, small ? W * 1.045 : Math.min(W * .9, W - (W / 2 - 400) * .5), H + 10, -Math.PI / 2 - .07, s * .93, small ? 15 : 23, 0);
  }

  function plant() {
    seed = 42; blades = [];
    const n = Math.round(clamp(W * .62, 240, 1150));
    for (let i = 0; i < n; i++) {
      const x = R(-.02, 1.02) * W, side = Math.abs(x / W - .5) * 2, z = rnd();
      // A quiet clearing in the middle where the single bottom line sits.
      const k = clamp((side - .26) / .64, 0, 1), smooth = k * k * (3 - 2 * k), room = .22 + .78 * smooth;
      blades.push({ x, z, smooth, h: R(26, 102) * room * (.72 + z * .58), w: R(1.1, 2.6) * (.7 + z), lean: R(-.42, .5), p: R(0, 7), tint: rnd() });
    }
    blades.sort((a, b) => a.z - b.z);
    seed = 5; stars = Array.from({ length: 60 }, () => ({ x: rnd(), y: Math.pow(rnd(), 1.25) * .78, r: R(.7, 1.7), p: R(0, 60), every: R(5, 16) }));
    flakes = Array.from({ length: Math.round(clamp(W / 9, 60, 170)) }, () => ({ x: rnd() * W, y: rnd() * H, r: R(.9, 2.7), v: R(14, 38), p: R(0, 7) }));
  }

  function size() {
    W = innerWidth; H = innerHeight; D = Math.min(2, devicePixelRatio || 1);
    for (const c of [back, front]) { c.width = W * D; c.height = H * D; }
    growTrees(); plant(); drift = [];
    if (still) draw(0, 0);
  }

  function wind(x, t) {
    const breeze = Math.sin(t * .7 + x * .0045) * .05 + Math.sin(t * 1.9 + x * .011) * .025;
    const d = (x - gust.x) / 210;
    return breeze + gust.dir * gust.power * Math.exp(-d * d);
  }
  function blade(g, b, t, tall) {
    // Keep tall wild grass lush along the flanks while leaving the center line legible.
    const scale = tall > 1 ? 1 + (tall - 1) * (.22 + .78 * b.smooth) : tall;
    const h = b.h * scale, near = Math.exp(-(((b.x - hand.x) / 90) ** 2)) * clamp(1 - (H - h - hand.y) / 160, 0, 1);
    const a = b.lean * .55 + (wind(b.x, t + b.p * .12) + hand.v * near) * (1 + h / 160) * (.7 + b.z * .5);
    const s = Math.sin(a), c = Math.cos(a), base = H + 6;
    const tx = b.x + s * h, ty = base - c * h, mx = b.x + s * h * .28, my = base - h * .56;
    g.beginPath(); g.moveTo(b.x - b.w, base);
    g.quadraticCurveTo(mx - b.w * .6, my, tx, ty);
    g.quadraticCurveTo(mx + b.w * .6, my, b.x + b.w, base);
    g.fill();
  }

  function kite(g, x, y, s, tilt, c) {
    g.save(); g.translate(x, y); g.rotate(tilt); g.fillStyle = c;
    g.beginPath(); g.moveTo(0, -s); g.lineTo(s * .72, -s * .1); g.lineTo(0, s * 1.1); g.lineTo(-s * .72, -s * .1); g.fill();
    g.strokeStyle = c; g.lineWidth = 1; g.beginPath(); g.moveTo(0, s * 1.1);
    for (let i = 1; i <= 8; i++) g.lineTo(Math.sin(i * .9 + x * .05) * s * .22, s * (1.1 + i * .34));
    g.stroke(); g.restore();
  }

  function draw(t, dt) {
    if (blend < 1) blend = Math.min(1, blend + (still ? 1 : dt / 1.1));
    const e = blend * blend * (3 - 2 * blend);
    now = {}; for (const k of ["top", "low", "tree", "near", "far"]) now[k] = mix(from[k], to[k], e);
    for (const k of ["tall", "night", "snow", "kite"]) now[k] = from[k] + (to[k] - from[k]) * e;
    gust.x += gust.dir * dt * 1500; gust.power *= Math.exp(-dt * .55); hand.v *= Math.exp(-dt * 3);

    B.setTransform(D, 0, 0, D, 0, 0);
    const sky = B.createLinearGradient(0, 0, 0, H);
    sky.addColorStop(0, css(now.top)); sky.addColorStop(1, css(now.low));
    B.fillStyle = sky; B.fillRect(0, 0, W, H);

    if (now.night > .01) {
      const mr = clamp(W * .026, 17, 36), mx = W < 700 ? W * .74 : W * .865, my = H * .19;
      for (const s of stars) {
        const x = s.x * W, y = s.y * H;
        if (Math.hypot(x - mx, y - my) < mr * 1.8 || (x < 190 && y < 70) || (x > W - 80 && y < 70)) continue;
        // Each star shuts its eye now and then.
        const k = ((t + s.p) % s.every) / .36, open = still || k > 1 ? 1 : Math.abs(k * 2 - 1);
        B.fillStyle = css([226, 234, 252], (.5 + s.r * .3) * now.night);
        B.beginPath(); B.ellipse(x, y, s.r, Math.max(.12, s.r * open), 0, 0, 7); B.fill();
      }
      B.fillStyle = css([240, 240, 230], now.night); B.beginPath(); B.arc(mx, my, mr, 0, 7); B.fill();
    }
    if (now.kite > .01) {
      const c = css([120, 58, 40], now.kite), sway = (p) => Math.sin(t * .5 + p) * 10 + gust.power * gust.dir * 26;
      for (const [fx, fy, s, p] of W < 700 ? [[.6, .065, 9, 0]] : [[.9, .15, 15, 0], [.1, .11, 9, 2]]) {
        const x = fx * W + sway(p), y = fy * H + Math.cos(t * .63 + p) * 7;
        B.strokeStyle = css([87, 68, 47], .4 * now.kite); B.lineWidth = .7;
        B.beginPath(); B.moveTo(x, y); B.quadraticCurveTo(x - 70, H * .62, fx * W - 190, H + 10); B.stroke();
        kite(B, x, y, s, Math.sin(t * .8 + p) * .14 + .12, c);
      }
    }
    const tint = growTint(now.tree);
    B.setTransform(1, 0, 0, 1, 0, 0); B.drawImage(tint, 0, 0); B.setTransform(D, 0, 0, D, 0, 0);

    F.setTransform(D, 0, 0, D, 0, 0); F.clearRect(0, 0, W, H);
    for (const b of blades) {
      const g = b.z > .72 ? F : B;
      g.fillStyle = css(mix(now.far, now.near, clamp(b.z * .85 + b.tint * .25, 0, 1)));
      blade(g, b, t, now.tall);
    }
    if (now.snow > .01) snow(t, dt); else drift.length = 0;
    for (const p of puffs) { p.vy += 60 * dt; p.x += p.vx * dt; p.y += p.vy * dt; p.a -= dt * .75; F.fillStyle = `rgba(255,255,255,${Math.max(0, p.a)})`; F.beginPath(); F.arc(p.x, p.y, p.r, 0, 7); F.fill(); }
    puffs = puffs.filter((p) => p.a > 0);
  }

  let tinted = null, tintKey = "";
  function growTint(c) {
    const key = css(c) + W + "x" + H;
    if (key === tintKey) return tinted;
    tinted ??= new OffscreenCanvas(1, 1);
    tinted.width = W * D; tinted.height = H * D;
    const g = tinted.getContext("2d");
    g.drawImage(trees, 0, 0); g.globalCompositeOperation = "source-in"; g.fillStyle = css(c); g.fillRect(0, 0, W * D, H * D);
    tintKey = key;
    return tinted;
  }

  /* Snow settles on the top of the window, and a turned page blows it off. */
  const BIN = 5;
  function snow(t, dt) {
    const w = win.r - win.l, n = Math.max(1, Math.round((w - 20) / BIN));
    if (drift.length !== n) drift = Array.from({ length: n }, () => 0);
    for (const f of flakes) {
      const was = f.y;
      f.y += f.v * dt; f.x += (Math.sin(t * .8 + f.p) * 9 + gust.dir * gust.power * 260) * dt;
      const i = Math.floor((f.x - win.l - 10) / BIN);
      if (win.on && was <= win.t && f.y > win.t - (drift[i] || 0) && i >= 0 && i < n) {
        for (let k = -4; k <= 4; k++) if (drift[i + k] !== undefined) drift[i + k] = Math.min(9, drift[i + k] + f.r * .4 * (1 - Math.abs(k) / 5));
        f.y = -5; f.x = rnd() * W;
      }
      if (f.y > H + 4) { f.y = -4; f.x = rnd() * W; }
      if (f.x > W + 5) f.x -= W + 8; else if (f.x < -5) f.x += W + 8;
      const behind = win.on && f.x > win.l && f.x < win.r && f.y > win.t && f.y < win.b;
      if (behind) continue;
      F.fillStyle = `rgba(255,255,255,${(.6 + f.r * .14) * now.snow})`; F.beginPath(); F.arc(f.x, f.y, f.r, 0, 7); F.fill();
    }
    if (!win.on) return;
    F.fillStyle = `rgba(255,255,255,${now.snow})`; F.strokeStyle = `rgba(130,142,158,${.4 * now.snow})`; F.lineWidth = .75;
    F.beginPath(); F.moveTo(win.l + 8, win.t + .5);
    for (let i = 0; i < n; i++) {
      const a = (drift[i - 1] ?? 0) + drift[i] * 2 + (drift[i + 1] ?? 0);
      F.lineTo(win.l + 10 + (i + .5) * BIN, win.t + .5 - a / 4);
    }
    F.lineTo(win.r - 8, win.t + .5); F.fill(); F.stroke();
  }

  let last = 0;
  function loop(ms) {
    const t = ms / 1000, dt = Math.min(.05, t - last || .016);
    last = t;
    if (!document.hidden) draw(t, dt);
    requestAnimationFrame(loop);
  }
  addEventListener("pointermove", (e) => {
    if (e.pointerType === "touch") return;
    hand.v = clamp(hand.v + (e.clientX - hand.x > 200 ? 0 : (e.clientX - hand.x)) * .008, -.8, .8);
    hand.x = e.clientX; hand.y = e.clientY;
  });
  size();
  if (!still) requestAnimationFrame(loop);

  return {
    size,
    ink: (i) => LOOKS[i].ink,
    look: (i) => LOOKS[i],
    window(r, on = true) { win = { l: r.left, r: r.right, t: r.top, b: r.bottom, on }; if (still) draw(0, 0); },
    turn(i, dir) {
      from = { ...now }; to = LOOKS[i]; blend = 0;
      if (dir) { gust.dir = dir; gust.x = dir > 0 ? -250 : W + 250; gust.power = .85; }
      if (from.snow > .5) for (let k = 0; k < drift.length; k++) if (drift[k] > .6) puffs.push({ x: win.l + 10 + k * BIN, y: win.t - drift[k] / 2, vx: (dir || 1) * R(60, 300), vy: R(-90, -10), r: R(1, 2.6), a: R(.6, 1) });
      drift.length = 0;
      if (still) draw(0, 0);
    },
  };
})();
