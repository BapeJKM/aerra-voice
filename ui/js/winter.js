// The winter look. Snow and frost settle on things nobody touches and come off the ones in use.
// It lives from 1 December to the end of February by the computer's date. For the rest of the year this file
// leaves a few event listeners and two observers: no class, no canvas, no timer, no row in Settings.

import { isMock } from "./ipc.js";
import { look } from "./look.js";
import { VIEW, layKeys } from "./keys3d.js";

const winter = (() => {
  // ---- Calendar
  // The browser preview can be sent to another day with ?date=2027-01-05.
  const asked = isMock && /^(\d{4})-(\d\d)-(\d\d)(?:T(\d\d):(\d\d)(?::(\d\d))?)?$/.exec(new URLSearchParams(location.search).get("date") || "");
  // A review date keeps running from the moment the page opened. A day without a time starts at noon.
  const shift = asked ? new Date(+asked[1], asked[2] - 1, +asked[3], +(asked[4] ?? 12), +(asked[5] ?? 0), +(asked[6] ?? 0)) - Date.now() : 0;
  const today = () => new Date(Date.now() + shift);
  function season(date) {
    const month = date.getMonth(), day = date.getDate();
    if (month > 1 && month < 11) return null;
    return month === 11 && day >= 15 || month === 0 && day <= 14 ? "lights" : "snow";
  }
  // The snow builds up during the first three weeks and thaws during the last two.
  function depth(date) {
    const spring = date.getFullYear() + (date.getMonth() === 11 ? 1 : 0);
    const since = (date - new Date(spring - 1, 11, 1)) / 864e5, left = (new Date(spring, 2, 1) - date) / 864e5;
    return Math.min(1, .55 + since / 45, .45 + left / 25);
  }

  // ---- Small tools
  const root = document.documentElement;
  const still = matchMedia("(prefers-reduced-motion: reduce)");
  const night = matchMedia("(prefers-color-scheme: dark)");
  const dark = () => ({dark:true, light:false})[document.documentElement.dataset.theme] ?? night.matches;
  const clamp = (n, min, max) => Math.max(min, Math.min(max, n));
  const some = (min, max) => min + Math.random() * (max - min);
  const seconds = () => performance.now() / 1000;
  // Seeded, so the same key always grows the same crystals.
  const random = seed => () => {
    seed = seed + 0x6D2B79F5 | 0;
    let t = Math.imul(seed ^ seed >>> 15, 1 | seed);
    t = t + Math.imul(t ^ t >>> 7, 61 | t) ^ t;
    return ((t ^ t >>> 14) >>> 0) / 4294967296;
  };
  function sheet(w, h) {
    const el = document.createElement("canvas");
    el.width = Math.ceil(w);
    el.height = Math.ceil(h);
    return {el, g:el.getContext("2d")};
  }
  function dot(size, stops) {
    const {el, g} = sheet(size, size);
    const fill = g.createRadialGradient(size / 2, size / 2, 0, size / 2, size / 2, size / 2);
    stops.forEach(([at, color]) => fill.addColorStop(at, color));
    g.fillStyle = fill;
    g.fillRect(0, 0, size, size);
    return el;
  }
  const once = make => { let made; return () => made ??= make(); };
  const flake = once(() => dot(32, [[0,"#fff"], [.45,"#fffffff0"], [1,"#fff0"]]));
  const grain = once(() => dot(32, [[0,"#fff"], [.5,"#f1f6fff2"], [.75,"#bcd0ee6b"], [1,"#a5c0e900"]]));
  const thaw = once(() => dot(64, [[0,"#000"], [.62,"#000000eb"], [1,"#0000"]]));
  const halo = once(() => dot(96, [[0,"#ffdc9cf2"], [.22,"#ffbe6399"], [.55,"#ff9d3b33"], [1,"#ff8a1f00"]]));

  // A canvas pinned to an object. `out` lets snow stand above the edge and powder fall past it.
  function layer(host, out, place) {
    const el = document.createElement("canvas");
    el.className = "winter";
    el.setAttribute("aria-hidden", "true");
    Object.assign(el.style, {left:-out.x + "px", top:-out.top + "px"});
    if (place) place(el); else host.append(el);
    const g = el.getContext("2d");
    return {
      el, g, w:0, h:0,
      fit() {
        const ratio = Math.min(2, devicePixelRatio || 1);
        this.w = host.clientWidth;
        this.h = host.clientHeight;
        const w = this.w + out.x * 2, h = this.h + out.top + out.bottom;
        el.style.width = w + "px";
        el.style.height = h + "px";
        el.width = Math.round(w * ratio);
        el.height = Math.round(h * ratio);
        this.ratio = ratio;
      },
      clear() {
        g.setTransform(1, 0, 0, 1, 0, 0);
        g.clearRect(0, 0, el.width, el.height);
        g.setTransform(this.ratio, 0, 0, this.ratio, out.x * this.ratio, out.top * this.ratio);
        return g;
      }
    };
  }

  // ---- Frost. Fern crystals start at an edge and branch at the angle ice does.
  function fern(g, rnd, x, y, angle, length, width, deep) {
    const steps = Math.max(3, Math.round(length / 4.5)), step = length / steps;
    for (let i = 0; i < steps; i++) {
      const nx = x + Math.cos(angle) * step, ny = y + Math.sin(angle) * step;
      g.lineWidth = width * (1 - .55 * i / steps);
      g.beginPath();
      g.moveTo(x, y);
      g.lineTo(nx, ny);
      g.stroke();
      if (deep) for (const side of [-1, 1]) if (rnd() < .88) {
        fern(g, rnd, nx, ny, angle + side * (.96 + rnd() * .16), length * (1 - i / steps) * (.28 + rnd() * .3), width * .72, deep - 1);
      }
      angle += (rnd() - .5) * .16;
      x = nx;
      y = ny;
    }
  }
  // A blue underside keeps the crystals visible on cream keys, the white line on blue ones.
  function emboss(w, h, draw, blue = .7) {
    const line = sheet(w, h), tint = sheet(w, h), out = sheet(w, h);
    line.g.strokeStyle = line.g.fillStyle = "#fff";
    line.g.lineCap = "round";
    draw(line.g);
    tint.g.drawImage(line.el, 0, 0);
    tint.g.globalCompositeOperation = "source-in";
    tint.g.fillStyle = "#3f6fb5";
    tint.g.fillRect(0, 0, w, h);
    out.g.globalAlpha = blue;
    out.g.drawImage(tint.el, 1.2, 1.6);
    out.g.globalAlpha = 1;
    out.g.drawImage(line.el, 0, 0);
    return out.el;
  }
  // Three layers, from the corners inwards. Growing means adding them one after another.
  // Each key freezes from one corner, a little from another, and stays clear in the middle, where the letter is.
  const caps = new Map();
  function capFrost(units, variant) {
    const id = units + ":" + variant;
    if (caps.has(id)) return caps.get(id);
    const w = units * 18, h = 74, rnd = random(units * 97 + variant * 131);
    const corners = [[1, 1, .7, 1, 1], [w - 1, 1, 2.44, -1, 1], [1, h - 9, -.7, 1, -1], [w - 1, h - 9, -2.44, -1, -1]]
      .map((c, i) => [...c, i === variant % 4 ? 1 : i === (variant * 3 + 2) % 4 ? variant % 3 ? .55 : .8 : rnd() < .2 ? .45 : 0]).filter(c => c[5]);
    const inside = (draw, blue) => emboss(w, h, g => {
      g.beginPath();
      g.roundRect(0, 0, w, h - 1, 9);
      g.clip();
      draw(g);
    }, blue);
    const rime = inside(g => {
      for (const [x, y, , , , big] of corners) {
        const r = 40 * big;
        g.globalAlpha = .78;
        g.drawImage(dot(80, [[0,"#fff"], [.4,"#ffffff9c"], [.75,"#ffffff26"], [1,"#fff0"]]), x - r, y - r, r * 2, r * 2);
        for (let i = 0; i < 75 * big; i++) {
          const turn = rnd() * 7, far = rnd() ** 1.5 * 34 * big;
          g.globalAlpha = .35 + rnd() * .55;
          g.beginPath();
          g.arc(x + Math.cos(turn) * far, y + Math.sin(turn) * far, .5 + rnd() * .7, 0, 7);
          g.fill();
        }
      }
    }, .35);
    // Along both edges away from the corner, shorter and shorter.
    const short = inside(g => {
      for (const [x, y, a, sx, sy, big] of corners) for (let i = 0; i < 8 * big; i++) {
        const along = (i + rnd()) / 8, side = i % 2;
        g.globalAlpha = .9;
        fern(g, rnd, side ? x : x + sx * along * 34, side ? y + sy * along * 34 : y, (side ? sx > 0 ? 0 : Math.PI : sy * Math.PI / 2) * .6 + a * .4, (15 - along * 9) * (.7 + rnd() * .5), 1.3, 1);
      }
    }, .5);
    const long = inside(g => {
      for (const [x, y, a, , , big] of corners) if (big > .7) for (const turn of [-.42, .06, .5]) {
        g.globalAlpha = .95;
        fern(g, rnd, x, y, a + turn + (rnd() - .5) * .2, turn > 0 && turn < .1 ? 27 : 23 + rnd() * 7, 1.7, 2);
      }
    }, .5);
    const all = sheet(w, h);
    for (const part of [rime, short, long]) all.g.drawImage(part, 0, 0);
    const made = {parts:[rime, short, long], all:all.el};
    caps.set(id, made);
    return made;
  }
  // The glass of the TV set freezes from the corners. Each layer is drawn when the frost reaches it, not all in one frame.
  const glassFrost = (() => {
    const w = 960, h = 540, corners = [[0, 0, .6], [w, 0, 2.54], [0, h, -.6], [w, h, -2.54]];
    const rime = () => emboss(w, h, g => {
      const rnd = random(41), mist = dot(420, [[0,"#fff"], [.35,"#ffffff8c"], [.7,"#ffffff24"], [1,"#fff0"]]);
      g.globalAlpha = .5;
      for (const [x, y] of corners) g.drawImage(mist, x - 325, y - 210, 650, 420);
      for (let i = 0; i < 2600; i++) {
        const [x, y] = corners[i % 4], turn = rnd() * 7, far = rnd() ** 2.2 * 180;
        g.globalAlpha = .2 + rnd() * .5;
        g.beginPath();
        g.arc(x + Math.cos(turn) * far * 1.5, y + Math.sin(turn) * far, .7 + rnd() * 1.1, 0, 7);
        g.fill();
      }
    });
    const ferns = (count, length, spread) => () => emboss(w, h, g => {
      const rnd = random(count);
      for (const [x, y, a] of corners) for (let i = 0; i < count; i++) {
        const along = (i + rnd() * .8) / count, side = i % 2;
        const sx = side ? x : Math.abs(x - along * spread * 1.5), sy = side ? Math.abs(y - along * spread) : y;
        const inward = side ? (x ? Math.PI : 0) : y ? -Math.PI / 2 : Math.PI / 2;
        g.globalAlpha = .55 + rnd() * .4;
        fern(g, rnd, sx, sy, a * .55 + inward * .45 + (rnd() - .5) * .5, length * (1.1 - along) * (.6 + rnd() * .6), 1.9, 2);
      }
    });
    return [rime, ferns(16, 78, 190), ferns(9, 170, 120)].map(once);
  })();

  // ---- Powder and ice chips
  function debris() {
    const bits = [], chips = [];
    return {
      powder(x, y, vx, vy, size = .55 + Math.random() ** 2.4 * 1.9) {
        if (!still.matches && bits.length < 420) bits.push({x, y, vx, vy, size, life:1, fade:some(.85, 1.7), sway:some(0, 6)});
      },
      chip(x, y, vx, vy, size) {
        if (!still.matches && chips.length < 160) chips.push({x, y, vx, vy, size, life:1, turn:some(0, 6), spin:some(-9, 9), cut:some(.4, 1)});
      },
      step(dt) {
        for (const p of bits) {
          // Fine powder hangs in the air, heavy grains drop.
          p.vy += (26 + p.size * 34 - p.vy) * Math.min(1, dt * 3.4);
          p.vx *= 1 - Math.min(1, dt * 2.2);
          p.x += (p.vx + Math.sin(p.sway + p.life * 7) * 7) * dt;
          p.y += p.vy * dt;
          p.life -= dt * p.fade;
        }
        for (const p of chips) {
          p.vy += 520 * dt;
          p.x += p.vx * dt;
          p.y += p.vy * dt;
          p.turn += p.spin * dt;
          p.life -= dt * 1.9;
        }
        for (const list of [bits, chips]) for (let i = list.length; i--;) if (list[i].life <= 0) list.splice(i, 1);
        return bits.length + chips.length > 0;
      },
      draw(g) {
        const art = dark() ? flake() : grain();
        for (const p of bits) {
          g.globalAlpha = Math.min(1, p.life * 1.7) * .92;
          const r = p.size * 1.5;
          g.drawImage(art, p.x - r, p.y - r, r * 2, r * 2);
        }
        for (const p of chips) {
          g.globalAlpha = Math.min(1, p.life * 1.6);
          const c = Math.cos(p.turn) * p.size, s = Math.sin(p.turn) * p.size;
          g.beginPath();
          g.moveTo(p.x + c, p.y + s);
          g.lineTo(p.x - s * p.cut, p.y + c * p.cut);
          g.lineTo(p.x - c * .8, p.y - s * .7);
          g.closePath();
          g.fillStyle = "#eaf4ff";
          g.fill();
          g.strokeStyle = "#5c8fd6b0";
          g.lineWidth = .5;
          g.stroke();
        }
        g.globalAlpha = 1;
      }
    };
  }

  // ---- Snow on an upper edge: a row of heights that falls where it is knocked and slowly fills up again
  const PITCH = 3, REFILL = 46;
  function ledge(seed, air) {
    const rnd = random(seed);
    const waves = Array.from({length:6}, (_, i) => [rnd() * 6.3, .021 * (i + 1) * (.7 + rnd() * .6), 1 / (i + 1.6)]);
    const noise = (x, k = 0) => waves.reduce((sum, [p, f, a]) => sum + Math.sin(x * f * (1 + k) + p * (1 + k)) * a, 0) / 1.9;
    let left = 0, full = [], edge = [], lip = [], h = [], loose = false, first = true;
    const at = x => clamp(Math.round((x - left) / PITCH), 0, h.length - 1);
    return {
      fit(x0, x1, radius, top, tall) {
        const n = Math.max(2, Math.floor((x1 - x0) / PITCH) + 1), before = h;
        left = x0;
        full = Array.from({length:n}, (_, i) => {
          const x = i * PITCH, side = Math.min(x, x1 - x0 - x), t = clamp((side - radius * .3) / (radius * 1.1 + 2), 0, 1);
          return tall * t * t * (3 - 2 * t) * clamp(.74 + .5 * noise(x + seed * 7), .3, 1.15);
        });
        edge = full.map((_, i) => {
          const side = Math.min(i * PITCH, x1 - x0 - i * PITCH);
          return top + (side < radius ? radius - Math.sqrt(Math.max(0, radius ** 2 - (radius - side) ** 2)) : 0);
        });
        lip = full.map((_, i) => clamp(.4 + .75 * noise(i * PITCH * 2.1, 1.7), 0, 1.25) ** 1.4);
        // Keep the shape of the snow when the window is resized.
        const share = before.length ? before.map((v, i) => v / (before.full[i] || 1)) : null;
        h = full.map((v, i) => share ? v * Math.min(1, share[Math.round(i * (share.length - 1) / (n - 1))]) : 0);
        h.full = full;
      },
      settle() { h.forEach((_, i) => { h[i] = full[i]; }); first = false; },
      knock(x, radius, force, push = 0) {
        if (!h.length || still.matches) return;
        const reach = radius * 2.2;
        for (let i = at(x - reach); i <= at(x + reach); i++) {
          const px = left + i * PITCH, lost = h[i] * Math.min(1, force * Math.exp(-(((px - x) / radius) ** 2)));
          h[i] -= lost;
          for (let n = lost * 1.15; n > Math.random(); n--) {
            air.powder(px + some(-2, 2), edge[i] - h[i] * Math.random(), push * some(.4, 1) + some(-22, 22), some(-34, 12));
          }
        }
        loose = true;
      },
      step(dt) {
        let filling = false;
        // The very first snow of a visit takes seconds, what was knocked off comes back within a minute.
        const share = still.matches ? 1 : dt / (first ? 2.2 : REFILL);
        for (let i = 0; i < h.length; i++) if (h[i] < full[i]) {
          h[i] = Math.min(full[i], h[i] + full[i] * share);
          filling ||= h[i] < full[i];
        }
        if (!filling) first = false;
        // Steep walls slide until they are gentle enough to stay.
        if (loose) {
          loose = false;
          for (let pass = 0; pass < 2; pass++) for (let i = 1; i < h.length; i++) {
            const slope = h[i] - h[i - 1], extra = Math.abs(slope) - 2.1;
            if (extra <= .05) continue;
            h[i] -= Math.sign(slope) * extra * .22;
            h[i - 1] += Math.sign(slope) * extra * .22;
            loose = true;
          }
        }
        return loose || first ? 0 : filling ? .15 : Infinity;
      },
      // `tinted`: the surface behind is blue or gray, so the snow can be really white by day too.
      draw(g, bulbs, tinted = false) {
        const n = h.length, x = i => left + i * PITCH;
        if (!n) return;
        const under = i => edge[i] + Math.min(4.6, h[i] * .55) * (.22 + lip[i]);
        const top = (dx = 0, dy = 0) => {
          g.moveTo(x(0) + dx, edge[0] + dy);
          for (let i = 1; i < n - 1; i++) g.quadraticCurveTo(x(i) + dx, edge[i] - h[i] + dy, (x(i) + x(i + 1)) / 2 + dx, (edge[i] - h[i] + edge[i + 1] - h[i + 1]) / 2 + dy);
          g.lineTo(x(n - 1) + dx, edge[n - 1] + dy);
        };
        // `lift` raises the lower outline by a share of the local thickness and moves the shape towards the light.
        const outline = (lift, drop = 0) => {
          const low = i => under(i) + drop - lift * (h[i] + under(i) - edge[i]);
          g.beginPath();
          top(-lift * 2.4, lift * .7);
          for (let i = n - 1; i > 0; i--) g.quadraticCurveTo(x(i), low(i), (x(i) + x(i - 1)) / 2, (low(i) + low(i - 1)) / 2);
          g.closePath();
        };
        const night = dark();
        outline(0, 1.8);
        g.fillStyle = night ? "#0a1a3d59" : "#2b4c803d";
        g.fill();
        g.save();
        outline(0);
        g.fillStyle = night ? "#93afd9" : tinted ? "#a6c1ea" : "#8aaadb";
        g.fill();
        g.clip();
        // On a white page the snow needs a body of its own, so it stays a shade darker than the paper.
        (night ? ["#aac2e6", "#c1d4f0", "#d6e4f7", "#e7f0fc", "#f4f8fe", "#fff"] : tinted ? ["#bcd1f0", "#d0e0f6", "#e2ecfa", "#f0f6fd", "#fafcff", "#fff"] : ["#9fbbe5", "#b3caed", "#c5d8f3", "#d4e2f7", "#dfeafa", "#e8f0fc"]).forEach((color, i) => {
          outline(.07 + i * .1);
          g.fillStyle = color;
          g.fill();
        });
        bulbs?.warm(g);
        g.restore();
        if (!night) {
          g.beginPath();
          top();
          g.strokeStyle = "#86a6d680";
          g.lineWidth = .8;
          g.stroke();
        }
      }
    };
  }

  // ---- A string of warm bulbs. A knock lights the nearest one and runs along the wire.
  const glass = once(() => [0, 1].map(lit => {
    const {el, g} = sheet(48, 72);
    g.fillStyle = "#22304d";
    g.beginPath();
    g.roundRect(16, 2, 16, 18, 4);
    g.fill();
    g.fillStyle = "#6d86b3";
    g.fillRect(18, 6, 3, 11);
    const body = g.createRadialGradient(21, 40, 2, 24, 42, 28);
    (lit ? [[0,"#fffdf2"], [.35,"#ffe9b4"], [.75,"#ffbd55"], [1,"#e98a22"]] : [[0,"#e9c795"], [.45,"#b98548"], [1,"#6d4722"]])
      .forEach(([at, color]) => body.addColorStop(at, color));
    g.fillStyle = body;
    g.beginPath();
    g.moveTo(17, 19);
    g.bezierCurveTo(6, 30, 8, 50, 24, 69);
    g.bezierCurveTo(40, 50, 42, 30, 31, 19);
    g.closePath();
    g.fill();
    g.fillStyle = lit ? "#ffffffd9" : "#ffffff66";
    g.beginPath();
    g.ellipse(18, 34, 2.6, 7, .3, 0, 7);
    g.fill();
    return el;
  }));
  function garland(level) {
    let bulbs = [], pins = [], sag = 3, size = 9, rest = level;
    const calls = [];
    const nearest = x => bulbs.reduce((best, b, i) => Math.abs(b.x - x) < Math.abs(bulbs[best].x - x) ? i : best, 0);
    return {
      fit(x0, x1, y, swag, drop, height) {
        const count = Math.max(1, Math.round((x1 - x0) / swag)), width = (x1 - x0) / count, before = bulbs;
        sag = drop;
        size = height;
        pins = Array.from({length:count + 1}, (_, i) => ({x:x0 + i * width, y}));
        bulbs = Array.from({length:count * 3}, (_, i) => {
          const u = (i % 3 + .5) / 3;
          return {x:x0 + (Math.floor(i / 3) + u) * width, y:y + 4 * sag * u * (1 - u), v:before[i]?.v ?? rest, turn:0, spin:0, rest};
        });
      },
      hit(x, power = 1) {
        if (!bulbs.length || !rest) return;
        const from = nearest(x), now = seconds();
        bulbs.forEach((b, i) => {
          const far = Math.abs(i - from), force = power * Math.exp(-far / 2.2);
          if (force > .05) calls.push({b, at:now + far * .034, v:.4 + force * 1.3, spin:(i < from ? -1 : i > from ? 1 : some(-1, 1)) * force * 5});
        });
      },
      // A new resting level spreads from the switch that caused it.
      level(value, x) {
        if (value === rest) return;
        rest = value;
        if (!bulbs.length) return;
        const from = nearest(x), now = seconds();
        bulbs.forEach((b, i) => calls.push({b, at:now + Math.abs(i - from) * .026, rest:value, v:value && 1.15, spin:some(-2, 2)}));
      },
      step(dt) {
        const now = seconds();
        let busy = calls.length > 0;
        for (let i = calls.length; i--;) if (calls[i].at <= now || still.matches) {
          const {b, v, spin, rest} = calls.splice(i, 1)[0];
          if (rest !== undefined) b.rest = rest;
          if (still.matches) { b.v = b.rest; continue; }
          b.v = Math.max(b.v, v);
          b.spin += spin;
        }
        for (const b of bulbs) {
          b.v += (b.rest - b.v) * Math.min(1, dt * 2.3);
          b.spin += (-150 * b.turn - 3.4 * b.spin) * dt;
          b.turn += b.spin * dt;
          if (Math.abs(b.v - b.rest) > .012 || Math.abs(b.turn) + Math.abs(b.spin) * .08 > .012) busy = true;
          else { b.v = b.rest; b.turn = b.spin = 0; }
        }
        return busy ? 0 : Infinity;
      },
      draw(g) {
        const [off, on] = glass(), wide = size * 48 / 72;
        g.beginPath();
        g.moveTo(pins[0].x, pins[0].y);
        for (let i = 1; i < pins.length; i++) g.quadraticCurveTo((pins[i - 1].x + pins[i].x) / 2, pins[i].y + sag * 2, pins[i].x, pins[i].y);
        g.strokeStyle = "#1a2742d9";
        g.lineWidth = Math.max(.7, size * .1);
        g.stroke();
        for (const b of bulbs) {
          g.save();
          g.translate(b.x, b.y - size * .06);
          const r = size * (1 + b.v * 1.1);
          g.globalAlpha = Math.min(1, b.v * .72);
          g.drawImage(halo(), -r, size * .56 - r, r * 2, r * 2);
          g.rotate(b.turn);
          g.globalAlpha = 1;
          g.drawImage(off, -wide / 2, 0, wide, size);
          g.globalAlpha = Math.min(1, b.v * 1.6);
          g.drawImage(on, -wide / 2, 0, wide, size);
          g.restore();
        }
      },
      // Called while the snow is the clip: the bulbs shine through it.
      warm(g) {
        const r = size * 1.25;
        for (const b of bulbs) {
          g.globalAlpha = Math.min(1, b.v);
          g.drawImage(halo(), b.x - r, b.y - r * .8, r * 2, r * 2);
        }
        g.globalAlpha = 1;
      }
    };
  }

  // ---- Falling snow inside a picture. Flakes leave through the bottom, new ones come only while it is fed.
  function snowfall() {
    const flakes = [];
    let feed = 0, owed = 0;
    const add = (x, y, near) => flakes.push({x, y, near, size:.7 + near * near * 2.3, fall:22 + near * 46, sway:some(0, 6.3), wind:some(3, 9), show:0});
    return {
      get feeding() { return feed > 0; },
      feed(perSecond) { feed = still.matches ? 0 : perSecond; },
      burst(w, h, count) { if (!still.matches) while (count-- > 0) add(some(0, w), some(-h * .15, h), Math.random()); },
      step(dt, w, h) {
        owed = Math.min(6, owed + feed * dt);
        while (owed >= 1) { owed--; add(some(-20, w), -5, Math.random()); }
        for (const f of flakes) {
          f.sway += dt * 1.3;
          f.x += (Math.sin(f.sway) * f.wind + 7 * f.near) * dt;
          f.y += f.fall * dt;
          f.show = Math.min(1, f.show + dt * 5);
        }
        for (let i = flakes.length; i--;) if (flakes[i].y > h + 5) flakes.splice(i, 1);
        return feed || flakes.length ? 0 : Infinity;
      },
      draw(g, shade = () => 1) {
        for (const f of flakes) {
          g.globalAlpha = f.show * (.42 + f.near * .5) * shade(f);
          g.drawImage(flake(), f.x - f.size * 1.4, f.y - f.size * 1.4, f.size * 2.8, f.size * 2.8);
        }
        g.globalAlpha = 1;
      }
    };
  }

  // ---- One loop for every object on the page. It sleeps as soon as each of them asks for no more frames.
  let scenes = [], frame = 0, nap = 0, last = 0;
  function wake() {
    if (season(today()) !== mounted) return refresh();
    if (frame || document.hidden || !scenes.length) return;
    if (!nap) last = seconds();
    clearTimeout(nap);
    nap = 0;
    frame = requestAnimationFrame(run);
  }
  function rest() {
    cancelAnimationFrame(frame);
    clearTimeout(nap);
    // A growing key keeps its own clock, so the time spent hidden still counts.
    nap = nap || frame ? -1 : 0;
    frame = 0;
  }
  function run() {
    frame = nap = 0;
    const now = seconds(), dt = now - last;
    last = now;
    let pause = Infinity;
    for (const scene of scenes) if (scene.ready && scene.seen) {
      pause = Math.min(pause, scene.step(dt, Math.min(dt, .034), now));
      scene.draw();
    }
    if (!pause) frame = requestAnimationFrame(run);
    else if (pause < Infinity) nap = setTimeout(() => { nap = 0; frame = requestAnimationFrame(run); }, pause * 1000);
  }
  const watch = (el, options, fn) => {
    const observer = new MutationObserver(fn);
    observer.observe(el, options);
    return observer;
  };

  // What was cleared stays cleared when the user leaves the page and returns.
  const memory = {keys:new Map(), ledges:{}, home:[0, 0]};
  const snowOn = (name, seed, air) => {
    const kept = memory.ledges[name];
    if (kept) { kept.air.to = air; return kept.row; }
    // The powder goes to the canvas that is on the page now.
    const link = {to:air, powder:(...a) => link.to.powder(...a)};
    memory.ledges[name] = {row:ledge(seed, link), air:link};
    return memory.ledges[name].row;
  };

  // ---- Hotkeys: every key wears frost, the case carries snow
  function keyboardScene(lights) {
    const board = document.querySelector(".keybed");
    const view = layer(board, {x:12, top:30, bottom:26});
    const air = debris(), snow = snowOn("board", 5, air), string = lights ? garland(board.classList.contains("backlit") ? .45 : 0) : null;
    const keys = new Map(), cracks = [], down = new Set();
    // All frost lies on one sheet. A frame repaints only the keys that melt or grow.
    const coat = sheet(1, 1), changed = new Set();
    const HOLD = 7, GROW = 24;
    let unit = 1;
    const warm = cap => cap.classList.contains("lit") || cap.classList.contains("pressed");
    board.querySelectorAll(".cap").forEach((cap, i) => {
      const id = cap.dataset.id;
      const units = parseInt(cap.style.gridColumnStart.slice(5)) || 4;
      const known = memory.keys.get(id);
      const key = known || {g:0, from:0, speed:1 / 1.3};
      Object.assign(key, {cap, units, variant:i * 5 % 11, hot:warm(cap)});
      memory.keys.set(id, key);
      keys.set(cap, key);
    });
    function press(cap) {
      const key = keys.get(cap);
      if (key.g > .15 && !still.matches) {
        cracks.push({key, age:0, seed:Math.random() * 1e6, power:key.g});
        const cx = key.x + key.w / 2, cy = key.y + key.h / 2;
        for (let n = 5 + key.units * .8; n > 0; n--) {
          const x = key.x + Math.random() * key.w, y = key.y + Math.random() * key.h;
          air.chip(x, y, (x - cx) * 3.2 + some(-36, 36), (y - cy) * 2.4 - some(30, 120), some(1.1, 3.1) * unit);
        }
      }
      key.g = 0;
      changed.add(key);
      const x = key.x + key.w / 2, row = key.y / view.h;
      snow.knock(x, (15 + key.units * 1.6) * unit, .82 - row * .62);
      string?.hit(x);
    }
    const observer = watch(board, {attributes:true, attributeFilter:["class"], subtree:true}, records => {
      for (const {target} of records) {
        if (target === board) string?.level(board.classList.contains("backlit") ? .45 : 0, view.w * .13);
        const key = keys.get(target);
        if (!key) continue;
        const pressed = target.classList.contains("pressed");
        if (pressed && !down.has(target)) { down.add(target); press(target); }
        if (!pressed) down.delete(target);
        const hot = warm(target);
        if (key.hot && !hot) Object.assign(key, {from:seconds() + HOLD, speed:1 / GROW});
        key.hot = hot;
      }
      wake();
    });
    return {
      host:board, snow,
      fit() {
        view.fit();
        unit = clamp(view.w / 669, .5, 1.4);
        const now = seconds();
        for (const [cap, key] of keys) {
          key.x = cap.parentNode.offsetLeft + cap.offsetLeft;
          key.y = cap.parentNode.offsetTop + cap.offsetTop;
          key.w = cap.offsetWidth;
          key.h = cap.offsetHeight;
          // The legend keeps a clear patch around it at every size of the board.
          const range = document.createRange(), box = cap.getBoundingClientRect(), zoom = key.w / box.width;
          range.selectNodeContents(cap.querySelector(".face"));
          const text = range.getBoundingClientRect(), wide = text.width * zoom * 1.3 + 5 * unit, tall = text.height * zoom * 1.12 + 3 * unit;
          key.clear = [key.x + (text.left + text.width / 2 - box.left) * zoom - wide / 2, key.y + (text.top + text.height / 2 - box.top) * zoom - tall / 2, wide, tall];
          changed.add(key);
          // On the first visit the frost runs across the board from the left.
          if (!key.from) key.from = now + .15 + key.x / view.w * .7 + key.y / view.h * .2;
        }
        coat.el.width = Math.round(view.w * view.ratio);
        coat.el.height = Math.round(view.h * view.ratio);
        const radius = parseFloat(getComputedStyle(board).borderTopLeftRadius);
        snow.fit(0, view.w, radius, 0, 10.5 * unit * depth(today()));
        string?.fit(radius * .8, view.w - radius * .8, 1.5 * unit, 82 * unit, 3 * unit, 12.5 * unit);
      },
      step(dt, tick, now) {
        let pause = Math.min(air.step(tick) ? 0 : Infinity, snow.step(dt), string ? string.step(tick) : Infinity);
        for (const key of keys.values()) {
          if (key.hot) {
            if (key.g > 0) { key.g = still.matches ? 0 : Math.max(0, key.g - dt * 3.2); changed.add(key); pause = 0; }
          } else if (key.g < 1) {
            if (now < key.from) { pause = Math.min(pause, key.from - now + .01); continue; }
            key.g = still.matches ? 1 : Math.min(1, key.g + Math.min(dt, now - key.from + .001) * key.speed);
            changed.add(key);
            if (key.g < 1) pause = Math.min(pause, key.speed > .5 ? 0 : .15);
            else key.speed = 1 / GROW;
          }
        }
        for (let i = cracks.length; i--;) if ((cracks[i].age += tick) > .17) cracks.splice(i, 1);
        return cracks.length ? 0 : pause;
      },
      draw() {
        const g = view.clear();
        string?.draw(g);
        snow.draw(g, string);
        const c = coat.g;
        c.setTransform(view.ratio, 0, 0, view.ratio, 0, 0);
        for (const key of changed) {
          c.clearRect(key.x, key.y, key.w, key.h);
          if (!key.g) continue;
          const art = capFrost(key.units, key.variant);
          if (key.g === 1) c.drawImage(art.all, key.x, key.y, key.w, key.h);
          else art.parts.forEach((part, i) => {
            c.globalAlpha = clamp(key.g * 2.4 - i * .7, 0, 1);
            if (c.globalAlpha) c.drawImage(part, key.x, key.y, key.w, key.h);
          });
          c.globalAlpha = 1;
          c.globalCompositeOperation = "destination-out";
          c.drawImage(thaw(), ...key.clear);
          c.globalCompositeOperation = "source-over";
        }
        changed.clear();
        // On a narrow window the keys are tiny, so their frost is fainter.
        g.globalAlpha = unit < .6 ? .75 : 1;
        g.drawImage(coat.el, 0, 0, view.w, view.h);
        g.globalAlpha = 1;
        for (const {key, age, seed, power} of cracks) {
          const rnd = random(seed), cx = key.x + key.w / 2, cy = key.y + key.h / 2;
          g.globalAlpha = (1 - age / .17) * power;
          g.drawImage(capFrost(key.units, key.variant).all, key.x, key.y, key.w, key.h);
          g.save();
          g.beginPath();
          g.roundRect(key.x, key.y, key.w, key.h, 4 * unit);
          g.clip();
          g.beginPath();
          for (let i = 0; i < 7; i++) {
            let a = i / 7 * 6.28 + rnd(), x = cx, y = cy;
            g.moveTo(x, y);
            for (let s = 0; s < 4; s++) {
              a += (rnd() - .5) * 1.1;
              x += Math.cos(a) * key.w * .19;
              y += Math.sin(a) * key.h * .19;
              g.lineTo(x, y);
            }
          }
          g.strokeStyle = "#fff";
          g.lineWidth = 1.5 * unit;
          g.stroke();
          g.strokeStyle = "#1d4c97";
          g.lineWidth = .6 * unit;
          g.stroke();
          g.restore();
        }
        g.globalAlpha = 1;
        air.draw(g);
      },
      off() { observer.disconnect(); view.el.remove(); }
    };
  }

  // ---- Subtitles: snow on the case, frost on the cold glass, and the static between channels turns into real snow
  function tvScene(lights) {
    const set = document.querySelector(".tv"), screen = set.querySelector(".tv-screen"), noise = set.querySelector(".tv-noise");
    const picture = set.querySelector(".tv-picture");
    const view = layer(set, {x:12, top:30, bottom:0});
    const pane = layer(screen, {x:0, top:0, bottom:0}, el => { el.classList.add("winter-glass"); picture.after(el); });
    const air = debris(), snow = snowOn("tv", 11, air), fall = snowfall();
    const live = () => set.dataset.phase === "live";
    const string = lights ? garland(live() ? .75 : .5) : null;
    // Coarse map of the frost that was wiped away: 1 is untouched glass.
    const W = 96, H = 54, clear = new Float32Array(W * H).fill(1), pace = new Float32Array(W * H);
    for (let i = 0; i < clear.length; i++) {
      const x = Math.abs(i % W / W - .5) * 2, y = Math.abs(Math.floor(i / W) / H - .5) * 2;
      pace[i] = .35 + 1.5 * Math.min(1, (x * y) ** 2 * 1.6);
    }
    const map = sheet(W, H), pixels = map.g.createImageData(W, H), frozen = sheet(960, 540);
    let frost = set.dataset.phase === "off" ? memory.glass ?? 0 : 0, wiped = false, stale = true, snowy = false, held = 0;
    const cold = () => set.dataset.phase === "off";
    const middle = el => {
      const box = el.getBoundingClientRect();
      return box.left + box.width / 2 - set.getBoundingClientRect().left;
    };
    let phase = set.dataset.phase;
    const observer = watch(set, {attributes:true, attributeFilter:["class", "data-phase", "aria-valuenow"], subtree:true}, records => {
      for (const {target} of records) if (target.matches(".knob")) {
        snow.knock(middle(target), 13, .22);
        string?.hit(middle(target), .8);
      }
      if (phase !== set.dataset.phase) {
        const x = middle(set.querySelector(".power")), before = phase;
        phase = set.dataset.phase;
        if (before === "off" || phase === "off") for (let i = 0; i < 9; i++) snow.knock(view.w * (i + .5) / 9, view.w / 15, some(.18, .55));
        string?.level(live() ? .75 : .5, x);
        if (before === "off") string?.hit(x, 1.1);
      }
      const on = noise.classList.contains("on");
      if (on && !snowy) fall.burst(pane.w, pane.h, 210);
      snowy = on;
      weather();
    });
    // The film is one more window: it snows there while the user is looking at the page, also before the start.
    function weather() {
      fall.feed(picture.dataset.scene === "film" && document.hasFocus() ? pane.w / 26 : 0);
      wake();
    }
    const events = new AbortController();
    set.addEventListener("pointerdown", e => {
      const key = e.target.closest(".tv-channels .tv-key:enabled");
      if (!key) return;
      snow.knock(middle(key), 34, .7);
      string?.hit(middle(key));
      wake();
    }, {signal:events.signal});
    let from;
    screen.addEventListener("pointermove", e => {
      if (!frost || still.matches) return;
      const box = screen.getBoundingClientRect();
      const x = (e.clientX - box.left) / box.width * W, y = (e.clientY - box.top) / box.height * H;
      const start = from || {x, y}, steps = Math.ceil(Math.hypot(x - start.x, y - start.y) / 2) || 1, r = 1900 / box.width;
      for (let s = 1; s <= steps; s++) {
        const px = start.x + (x - start.x) * s / steps, py = start.y + (y - start.y) * s / steps;
        for (let j = Math.max(0, Math.floor(py - r)); j < Math.min(H, py + r); j++) for (let i = Math.max(0, Math.floor(px - r)); i < Math.min(W, px + r); i++) {
          const far = Math.hypot(i + .5 - px, j + .5 - py) / r;
          clear[j * W + i] = Math.min(clear[j * W + i], clamp((far - .55) * 2.4, 0, 1));
        }
      }
      from = {x, y};
      wiped = stale = true;
      held = seconds() + 2.5;
      wake();
    }, {signal:events.signal, passive:true});
    screen.addEventListener("pointerleave", () => { from = null; }, {signal:events.signal});
    for (const type of ["focus", "blur"]) window.addEventListener(type, weather, {signal:events.signal});
    return {
      host:set, snow,
      fit() {
        view.fit();
        pane.fit();
        const unit = clamp(view.w / 669, .62, 1.3), radius = parseFloat(getComputedStyle(set).borderTopLeftRadius);
        snow.fit(0, view.w, radius, 0, 11 * unit * depth(today()));
        string?.fit(radius * .9, view.w - radius * .9, 1.5, 84 * unit, 2.6 * unit, 12.5 * unit);
        weather();
      },
      step(dt, tick, now) {
        let pause = Math.min(air.step(tick) ? 0 : Infinity, snow.step(dt), string ? string.step(tick) : Infinity, fall.step(tick, pane.w, pane.h));
        // A working set is warm. Its glass clears within a second and freezes again after it is switched off.
        const goal = cold() ? 1 : 0;
        if (frost !== goal) {
          frost = still.matches ? goal : goal ? Math.min(1, frost + dt / 5) : Math.max(0, frost - dt / 1.1);
          stale = true;
          if (frost !== goal) pause = Math.min(pause, goal ? .04 : 0);
        }
        memory.glass = frost;
        if (wiped) {
          if (now < held) pause = Math.min(pause, held - now + .01);
          else {
            wiped = false;
            for (let i = 0; i < clear.length; i++) if (clear[i] < 1) {
              clear[i] = Math.min(1, clear[i] + dt / 14 * pace[i]);
              wiped ||= clear[i] < 1;
            }
            stale = true;
            if (wiped) pause = Math.min(pause, .1);
          }
        }
        return pause;
      },
      draw() {
        const g = view.clear();
        string?.draw(g);
        snow.draw(g, string);
        air.draw(g);
        if (stale) {
          stale = false;
          const f = frozen.g;
          f.globalCompositeOperation = "source-over";
          f.clearRect(0, 0, 960, 540);
          if (frost) {
            glassFrost.forEach((part, i) => {
              f.globalAlpha = clamp(frost * 2.6 - i * .8, 0, 1);
              if (f.globalAlpha) f.drawImage(part(), 0, 0);
            });
            f.globalAlpha = 1;
            for (let i = 0; i < clear.length; i++) pixels.data[i * 4 + 3] = clear[i] * 255;
            map.g.putImageData(pixels, 0, 0);
            f.globalCompositeOperation = "destination-in";
            f.drawImage(map.el, 0, 0, 960, 540);
          }
        }
        const p = pane.clear();
        fall.draw(p);
        if (frost) {
          p.globalAlpha = .9;
          p.drawImage(frozen.el, 0, 0, pane.w, pane.h);
          p.globalAlpha = 1;
        }
      },
      off() { observer.disconnect(); events.abort(); view.el.remove(); pane.el.remove(); }
    };
  }

  // ---- Saved captions: the tapes on the shelf gather snow until one is taken
  function shelfScene() {
    const shelf = document.querySelector(".tv-shelf"), room = shelf.parentNode;
    const view = layer(room, {x:0, top:0, bottom:14});
    const air = debris(), events = new AbortController();
    let rows = [];
    // The page lifts a tape that is pointed at, focused or open. The frame loop compares and drops its snow.
    for (const type of ["pointerover", "pointerout", "focusin", "focusout"]) shelf.addEventListener(type, () => wake(), {signal:events.signal});
    function fit() {
      view.fit();
      rows = [...shelf.querySelectorAll(".tape")].map((tape, i) => {
        const name = "tape:" + tape.querySelector(".tape-body").getAttribute("aria-label");
        const fresh = tape.classList.contains("fresh") && !memory.ledges[name];
        const snow = snowOn(name, 23 + i * 9, air), x = tape.offsetLeft, y = tape.offsetTop;
        snow.fit(x, x + tape.offsetWidth, 9, y, 7 * depth(today()));
        // A tape that was just recorded comes from a warm set.
        if (!fresh && !memory.ledges[name].old) snow.settle();
        memory.ledges[name].old = true;
        return {tape, snow, x, w:tape.offsetWidth, up:false};
      });
      wake();
    }
    const observer = watch(shelf, {childList:true}, fit);
    return {
      host:room, fit,
      step(dt, tick) {
        let pause = Infinity;
        for (const row of rows) {
          const up = row.tape.matches(":hover,:focus-within,.open");
          if (up && !row.up) row.snow.knock(row.x + row.w / 2, row.w * 4, 1.2);
          row.up = up;
          if (!up) pause = Math.min(pause, row.snow.step(dt));
        }
        return air.step(tick) ? 0 : pause;
      },
      draw() {
        const g = view.clear();
        for (const row of rows) if (!row.up) row.snow.draw(g);
        air.draw(g);
      },
      off() { observer.disconnect(); events.abort(); view.el.remove(); }
    };
  }

  // ---- Home: snow lies on the two big keys. Holding them throws it off, lights the bulbs and starts a snowfall.
  const SHAPES = [
    [[[1,32], [-1,16], [5,3], [24,-2], [46,1], [70,-3], [92,-1], [99,9], [93,19], [80,15], [66,21], [50,17], [37,22], [22,19], [12,27]],
      [[76,79], [84,72], [95,70], [99,77], [90,82]]],
    [[[2,13], [8,-1], [30,-3], [55,0], [80,-4], [98,3], [101,24], [98,44], [90,47], [86,33], [80,20], [64,15], [48,19], [30,13], [14,20]],
      [[2,79], [4,66], [13,68], [20,76], [12,82]]],
  ];
  function homeScene(lights) {
    const panel = document.querySelector(".dictate"), button = panel.querySelector(".keyboard");
    const back = layer(panel, {x:0, top:0, bottom:0}, el => { el.classList.add("winter-back"); panel.prepend(el); });
    const bleed = 46, front = layer(button, {x:bleed, top:bleed, bottom:bleed}, el => { el.classList.add("winter-keys"); button.append(el); });
    const air = debris(), fall = snowfall(), string = lights ? garland(.6) : null;
    // One heap for every key of the shortcut, stretched to the width of the key.
    let heaps = [];
    const build = () => {
      const ids = Array.from(button.querySelectorAll(".key3"), key => key.dataset.key);
      heaps = layKeys(ids).map(({id, plane, width}, i) => ({id, plane, shapes:SHAPES[i % 2].map(points => points.map(([x, y]) => [x * width / 100, y]))}));
      while (memory.home.length < heaps.length) memory.home.push(0);
    };
    build();
    const amount = memory.home;
    let from = 0, busy = false, narrow = false, k = 1;
    const active = () => panel.dataset.state !== "idle";
    const trace = (g, points, shrink) => {
      const cx = points.reduce((s, p) => s + p[0], 0) / points.length, cy = points.reduce((s, p) => s + p[1], 0) / points.length;
      const at = i => { const p = points[(i + points.length) % points.length]; return [cx + (p[0] - cx) * shrink, cy + (p[1] - cy) * shrink]; };
      g.beginPath();
      points.forEach((_, i) => {
        const [x, y] = at(i), [nx, ny] = at(i + 1);
        if (!i) { const [px, py] = at(-1); g.moveTo((px + x) / 2, (py + y) / 2); }
        g.quadraticCurveTo(x, y, (x + nx) / 2, (y + ny) / 2);
      });
      g.closePath();
    };
    function shed(i) {
      const {plane:[a, b, c, d, e, f], shapes} = heaps[i];
      for (let n = 74 * amount[i]; n > 0; n--) {
        const [u, v] = shapes[0][Math.floor(Math.random() * shapes[0].length)];
        const x = (a * u + c * v + e - VIEW.x) * k, y = (b * u + d * v + f - VIEW.y) * k;
        air.powder(x + some(-5, 5), y - some(0, 8), some(-70, 70), some(-120, -20), some(.9, 3));
      }
      amount[i] = 0;
    }
    // A new shortcut draws new keys. A single key that is pressed drops only its own snow.
    const pressed = watch(button, {childList:true, subtree:true, attributes:true, attributeFilter:["class"]}, records => {
      if (records.some(({type, target}) => type === "childList" && target === button) && !button.contains(front.el)) {
        button.append(front.el);
        build();
      }
      if (!busy) for (const {target} of records) if (target.matches(".key3.down")) {
        const i = heaps.findIndex(heap => heap.id === target.dataset.key);
        if (i < 0) continue;
        shed(i);
        from = seconds() + 2.5;
        string?.hit(back.w * .72, .8);
      }
      wake();
    });
    const observer = watch(panel, {attributes:true, attributeFilter:["data-state"]}, () => {
      if (active() && !busy) {
        busy = true;
        heaps.forEach((_, i) => shed(i));
        string?.level(.95, back.w * .72);
        string?.hit(back.w * .72, 1.2);
      } else if (!active() && busy) {
        busy = false;
        from = seconds() + 2.5;
        string?.level(.6, back.w * .72);
      }
      fall.feed(active() && !document.hidden ? back.w / 24 : 0);
      wake();
    });
    return {
      host:panel,
      fit() {
        back.fit();
        front.fit();
        k = front.w / VIEW.w;
        narrow = getComputedStyle(panel).flexDirection === "column-reverse" && getComputedStyle(panel).display === "flex";
        string?.fit(narrow ? 16 : back.w * .47, back.w - 16, 0, narrow ? 92 : 112, narrow ? 7 : 10, 17);
      },
      step(dt, tick, now) {
        let pause = Math.min(air.step(tick) ? 0 : Infinity, string ? string.step(tick) : Infinity, fall.step(tick, back.w, back.h));
        if (!busy) for (let i = 0; i < heaps.length; i++) if (amount[i] < 1) {
          if (now < from) { pause = Math.min(pause, from - now + .01); continue; }
          amount[i] = still.matches ? 1 : Math.min(1, amount[i] + dt / (from ? 22 : 1.6 + i * .5));
          if (amount[i] < 1) pause = Math.min(pause, from ? .1 : 0);
        }
        return pause;
      },
      draw() {
        const g = back.clear();
        string?.draw(g);
        // The instructions are on the left. Snow fades out before it reaches them.
        fall.draw(g, f => narrow ? clamp((back.h * .5 - f.y) / 26, 0, 1) : clamp((f.x - back.w * .5) / (back.w * .12), 0, 1));
        const p = front.clear();
        const {ratio} = front, tall = 11 * depth(today());
        const slices = ["#7fa3d8", "#93b3e1", "#a9c4ea", "#bfd5f2", "#d2e3f8", "#e1edfb", "#ecf4fd", "#f5f9ff", "#fbfdff", "#fff"];
        heaps.forEach(({plane, shapes}, i) => {
          const s = amount[i];
          if (!s) return;
          p.save();
          shapes.forEach((points, part) => {
            const size = part ? .5 : 1, spread = .55 + .45 * Math.min(1, s * 1.6);
            const seat = (dx, dy) => {
              p.setTransform(k * ratio, 0, 0, k * ratio, (bleed + (dx - VIEW.x) * k) * ratio, (bleed + (dy - VIEW.y) * k) * ratio);
              p.transform(...plane);
            };
            p.globalAlpha = Math.min(1, s * 3);
            seat(2.2, 3.4);
            trace(p, points, spread * 1.03);
            p.fillStyle = "#0b2f7a4d";
            p.fill();
            slices.forEach((color, n) => {
              const t = n / (slices.length - 1);
              seat(-t * .8, -t * tall * size * s);
              trace(p, points, spread * (1 - .2 * t ** 2.4));
              p.fillStyle = color;
              p.fill();
            });
          });
          p.restore();
        });
        air.draw(front.g);
      },
      off() { observer.disconnect(); pressed.disconnect(); back.el.remove(); front.el.remove(); }
    };
  }

  // ---- Snowfall in the air, only in chosen places. Over the menu it settles on the open page and on the line above
  // the device. It also falls inside the blue panels, as if they were windows, with snow on the sill.
  // It has a clock of its own at 30 frames a second, so the other scenes stay asleep while it snows.
  // It stops when the window is hidden, and a minute after the window lost focus and the pointer left it alone.
  const sky = (() => {
    const LINGER = 60;
    const PANELS = ".dictate, .history-tools, .term-book, .device-row, .settings .section:is(#microphone,#privacy,#language,#about) > .box > .row:first-child";
    const tint = {dark:once(() => dot(24, [[0,"#fff"], [.4,"#ffffffe0"], [1,"#fff0"]])), light:once(() => dot(24, [[0,"#7ea4de"], [.45,"#8bafe4d9"], [1,"#a9c5ee00"]]))};
    let fields = [], timer = 0, last = 0, busy = 0, pointer = null, started = false;

    // One area with its own flakes. `kind` says how dense it is, where it is paler and where snow settles.
    function field(host, kind) {
      const canvas = document.createElement("canvas"), g = canvas.getContext("2d"), flakes = [], air = debris();
      canvas.className = "winter winter-sky";
      canvas.setAttribute("aria-hidden", "true");
      host.append(canvas);
      let w = 0, h = 0, ratio = 1, beds = [];
      const born = (y = some(-30, -4)) => {
        const near = Math.random() ** 1.6;
        return {x:some(-20, w + 20), y, near, size:1 + near * kind.size, fall:13 + near * 29, sway:some(0, 6.3), pace:some(.5, 1.1), push:0, show:y < 0 ? 1 : 0};
      };
      return {
        canvas,
        fit() {
          const before = w * h;
          ratio = Math.min(2, devicePixelRatio || 1);
          w = host.clientWidth;
          h = host.clientHeight;
          canvas.width = Math.round(w * ratio);
          canvas.height = Math.round(h * ratio);
          const wanted = w && h ? Math.round(clamp(w * h / kind.area, kind.least, 190) * (.5 + .5 * depth(today()))) : 0;
          while (flakes.length < wanted) flakes.push(born(some(0, h)));
          flakes.length = wanted;
          if (before && before !== w * h) for (const f of flakes) if (f.x > w + 20 || f.y > h) Object.assign(f, born(some(0, h)));
          beds = (kind.beds?.(host, w, h) || []).map(({name, seed, x0, x1, radius, y, tall}) => {
            const old = memory.ledges[name], snow = snowOn(name, seed, air);
            snow.fit(x0, x1, radius, y, tall * depth(today()));
            if (!old) snow.settle();
            return {snow, x0, x1, y, tall};
          });
          this.draw();
        },
        // The pointer sweeps the snow it touches.
        sweep(e, speed) {
          if (!beds.length) return;
          const box = canvas.getBoundingClientRect(), x = e.clientX - box.left, y = e.clientY - box.top;
          for (const b of beds) if (x > b.x0 - 6 && x < b.x1 + 6 && y > b.y - b.tall - 7 && y < b.y + 7) b.snow.knock(x, 11, .5, clamp(speed, -140, 140));
        },
        step(dt) {
          const box = pointer && canvas.getBoundingClientRect();
          for (const f of flakes) {
            const y = f.y;
            f.sway += dt * f.pace;
            f.show = Math.min(1, f.show + dt * 2);
            if (pointer) {
              const near = 1 - Math.hypot(f.x + box.left - pointer.x, f.y + box.top - pointer.y) / 110;
              if (near > 0) f.push = clamp(f.push + pointer.speed * near * dt * 3, -150, 150);
            }
            f.push *= .5 ** (dt * 1.6);
            f.x += (Math.sin(f.sway) * (4 + f.near * 7) + 3 + f.push) * dt;
            f.y += f.fall * dt;
            // Near flakes land, far ones pass behind.
            const landed = beds.some(b => f.near > .22 && f.x > b.x0 + 4 && f.x < b.x1 - 4 && y < b.y - b.tall * .5 && f.y >= b.y - b.tall * .5);
            if (landed || f.y > h + 5 || f.x > w + 40 || f.x < -40) Object.assign(f, born());
          }
          for (const b of beds) b.snow.step(dt);
          air.step(Math.min(dt, .034));
        },
        draw() {
          const night = dark(), sprite = tint[night ? "dark" : "light"](), pale = kind.pale?.(host, w, h);
          g.setTransform(ratio, 0, 0, ratio, 0, 0);
          g.clearRect(0, 0, w, h);
          for (const f of flakes) {
            g.globalAlpha = f.show * (night ? .2 + f.near * .5 : .34 + f.near * .5) * (kind.strong || 1) * (pale ? pale(f) : 1);
            g.drawImage(sprite, f.x - f.size * 1.5, f.y - f.size * 1.5, f.size * 3, f.size * 3);
          }
          g.globalAlpha = 1;
          for (const b of beds) b.snow.draw(g, null, true);
          air.draw(g);
        },
        off() { canvas.remove(); }
      };
    }
    const kinds = {
      // Words are on the left of a panel, the picture is on the right or at the bottom.
      window: {area:2300, least:12, size:2.1, strong:1.3,
        pale:(host, w, h) => host.matches(".term-book") ? f => .3 + .7 * clamp(f.y / h * 1.7 - .6, 0, 1) : f => .3 + .7 * clamp(f.x / w * 2.2 - .75, 0, 1),
        beds:(host, w, h) => [{name:"sill:" + (host.id || host.className.split(" ")[0] + (host.closest(".section")?.id || "")), seed:41, x0:host.matches(".term-book") ? 19 : 12, x1:w - 12, radius:1, y:h, tall:Math.min(9, h * .07)}]},
      drift: {area:2700, least:20, size:2.3, strong:1.15,
        pale:host => { const nav = host.querySelector(".nav,.toc"); return f => nav && f.y > nav.offsetTop && f.y < nav.offsetTop + nav.offsetHeight ? .75 : 1; },
        beds:(host, w) => {
          const list = [], device = host.querySelector(".hardware"), open = host.querySelector(".nav a[aria-current], .toc a.current");
          const inside = el => { const a = el.getBoundingClientRect(), b = host.getBoundingClientRect(); return {x:a.left - b.left, y:a.top - b.top, w:a.width}; };
          if (innerWidth <= 700) return list;
          if (device?.offsetHeight) { const r = inside(device); list.push({name:"drift", seed:5, x0:r.x, x1:r.x + r.w, radius:2, y:r.y + 1, tall:19}); }
          if (open?.offsetHeight) { const r = inside(open); list.push({name:"open", seed:17, x0:r.x + 1, x1:r.x + r.w - 1, radius:8, y:r.y + .5, tall:6}); }
          return list;
        }}
    };
    function mount() {
      for (const f of fields) f.off();
      fields = [[".sidebar", kinds.drift], [PANELS, kinds.window]].flatMap(([where, kind]) => [...document.querySelectorAll(where)].map(host => field(host, kind)));
      for (const f of fields) f.fit();
    }
    function step() {
      timer = 0;
      const now = seconds(), dt = Math.min(.08, now - last);
      last = now;
      // A page can redraw one of its panels and drop the canvas with it.
      if (fields.some(f => !f.canvas.isConnected)) mount();
      for (const f of fields) { f.step(dt); f.draw(); }
      if (pointer) pointer.speed *= .5 ** (dt * 6);
      plan();
    }
    function plan() {
      if (timer || !started || !fields.length || still.matches || document.hidden) return;
      if (!document.hasFocus() && seconds() - busy > LINGER) return;
      timer = setTimeout(() => requestAnimationFrame(step), 22);
    }
    function nudge() {
      busy = seconds();
      if (!timer) last = busy;
      plan();
    }
    const move = e => {
      const now = seconds();
      if (pointer && now > pointer.at) pointer = {x:e.clientX, y:e.clientY, at:now, speed:clamp((e.clientX - pointer.x) / (now - pointer.at) * .35, -260, 260)};
      else pointer = {x:e.clientX, y:e.clientY, at:now, speed:0};
      if (e.pointerType !== "touch" && Math.abs(pointer.speed) > 4) for (const f of fields) f.sweep(e, pointer.speed);
      nudge();
    };
    const show = () => { if (!document.hidden) nudge(); };
    const fit = () => { for (const f of fields) f.fit(); };
    // The sidebar and the panels take their final size a moment after the page is drawn.
    const sizes = new ResizeObserver(() => { if (started) fit(); });
    return {
      on() {
        if (started) return;
        started = true;
        mount();
        for (const f of fields) sizes.observe(f.canvas.parentNode);
        addEventListener("resize", fit);
        addEventListener("pointermove", move, {passive:true});
        addEventListener("focus", show);
        document.addEventListener("visibilitychange", show);
        document.fonts.ready.then(() => { if (started) fit(); });
        nudge();
      },
      off() {
        started = false;
        clearTimeout(timer);
        timer = 0;
        sizes.disconnect();
        for (const f of fields) f.off();
        fields = [];
        removeEventListener("resize", fit);
        removeEventListener("pointermove", move);
        removeEventListener("focus", show);
        document.removeEventListener("visibilitychange", show);
      },
      repaint() { for (const f of fields) f.draw(); },
      get state() { return {on:started, fields:fields.length, moving:!!timer}; }
    };
  })();

  // ---- Mounting
  let mounted = null, sizes, sight;
  const plans = {home:[homeScene], hotkeys:[keyboardScene], subtitles:[tvScene, shelfScene]};
  function unmount() {
    rest();
    nap = 0;
    sizes?.disconnect();
    sight?.disconnect();
    removeEventListener("pointermove", sweep);
    removeEventListener("resize", refit);
    removeEventListener("scroll", heading, true);
    root.style.removeProperty("--snow-gap");
    document.removeEventListener("submit", sway, true);
    for (const scene of scenes) scene.off();
    scenes = [];
    sky.off();
    root.classList.remove("winter");
  }
  // Puts the page in the state the date and the switch ask for. Safe to call at any time.
  function refresh() {
    unmount();
    mounted = season(today());
    if (!mounted) return;
    const page = document.body.dataset.page;
    if (!look.get("winter")) return;
    root.classList.add("winter");
    sky.on();
    document.addEventListener("submit", sway, true);
    if (!plans[page]) return;
    scenes = plans[page].map(plan => Object.assign(plan(mounted === "lights"), {seen:true, ready:false}));
    sizes = new ResizeObserver(entries => {
      for (const {target} of entries) for (const scene of scenes) if (scene.host === target) { scene.ready = true; scene.fit(); }
      wake();
    });
    sight = new IntersectionObserver(entries => {
      for (const {target, isIntersecting} of entries) for (const scene of scenes) if (scene.host === target) scene.seen = isIntersecting;
      wake();
    });
    for (const {host} of scenes) { sizes.observe(host); sight.observe(host); }
    addEventListener("pointermove", sweep, {passive:true});
    addEventListener("resize", refit);
    addEventListener("scroll", heading, {passive:true, capture:true});
    heading();
  }
  // The pinned heading hides what scrolls under it. At the top of the page it ends higher, so the snow on the case shows.
  function heading() { root.style.setProperty("--snow-gap", clamp(13 - (scrollY || document.body.scrollTop), 0, 13) + "px"); }
  function refit() {
    for (const scene of scenes) if (scene.ready) scene.fit();
    wake();
  }
  // The pointer brushes snow off an edge it passes over.
  let swept = null;
  function sweep(e) {
    for (const scene of scenes) if (scene.snow && scene.ready && e.pointerType !== "touch") {
      const box = scene.host.getBoundingClientRect(), y = e.clientY - box.top;
      if (y < -13 || y > 6) { swept = null; continue; }
      const x = e.clientX - box.left, before = swept ?? x;
      if (Math.abs(x - before) > 1) {
        for (let s = Math.min(before, x); s <= Math.max(before, x); s += 7) scene.snow.knock(s, 8, .55, clamp((x - before) * 9, -150, 150));
        wake();
      }
      swept = x;
    }
  }
  // A new word in the dictionary tugs the knitted bookmark.
  function sway(e) {
    const book = e.target.closest?.(".term-book");
    if (!book) return;
    book.classList.remove("winter-tug");
    void book.offsetWidth;
    book.classList.add("winter-tug");
  }
  const check = () => { if (season(today()) !== mounted) refresh(); };
  let running = false;
  return {
    season: () => season(today()),
    start() {
      if (running) return;
      running = true;
      addEventListener("focus", check);
      document.addEventListener("visibilitychange", () => {
        if (document.hidden) return rest();
        check();
        wake();
      });
      look.on(name => { if (name === "winter") refresh(); });
      // The router marks each page on <body>, the theme sits on <html>.
      watch(document.body, {attributes:true, attributeFilter:["data-page"]}, refresh);
      watch(root, {attributes:true, attributeFilter:["data-theme"]}, () => { sky.repaint(); wake(); });
      refresh();
    },
    get state() { return {season:mounted, scenes:scenes.length, moving:!!frame, waiting:nap > 0, sky:sky.state}; }
  };
})();

/** "lights" around New Year, "snow" for the rest of winter, null outside it. */
export const season = winter.season;
export const startWinter = winter.start;
export const winterState = () => winter.state;
