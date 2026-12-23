// The big keys on Home: one drawing of a key, repeated for the real shortcut, one to three keys wide.

import { keyLabel } from "./ipc.js";

const WINDOW = "M35 24H49V39H35ZM51.5 24H66V39H51.5ZM35 41.5H49V56.5H35ZM51.5 41.5H66V56.5H51.5Z";
const SIDES = { ctrl: "Ctrl", alt: "Alt", shift: "Shift" };
const SHORT = { caps_lock: "Caps", insert: "Ins" };
/** The view box of the drawing. Winter lays its snow over the same numbers. */
export const VIEW = { x: 10, y: -18, w: 320, h: 198 };

function legend(id) {
  const side = /^(ctrl|alt|shift)_[lr]$/.exec(id);
  if (side && !(side[1] === "alt" && navigator.platform.startsWith("Mac"))) return SIDES[side[1]];
  return SHORT[id] || (/^(alt|win)_/.test(id) ? keyLabel(id).split(" ")[1] : keyLabel(id));
}

/**
 * Where each key lies: { id, text, width, plane } with plane = [a b c d e f] from key units to the view box.
 * Later keys are turned a little further away, so they get narrower.
 */
export function layKeys(ids) {
  const keys = ids.map((id) => {
    const text = /^win_/.test(id) && !navigator.platform.startsWith("Mac") ? "" : legend(id);
    return { id, text, width: id === "space" ? 190 : text.length > 5 ? 146 : text.length === 5 ? 122 : 100 };
  });
  let x = 0, y = 0, left = 1e9, right = -1e9, top = 1e9, bottom = -1e9;
  for (const [i, key] of keys.entries()) {
    const turn = i ? .844 : 1;
    key.plane = [1.09 * turn, -.284 * turn, .425, .82, x, y];
    for (const [u, v] of [[0, 0], [key.width, 0], [key.width, 98], [-21, 38], [-21, 111], [key.width - 5, 99], [key.width - 22, 111]]) {
      const [a, b, c, d, e, f] = key.plane, px = a * u + c * v + e, py = b * u + d * v + f;
      left = Math.min(left, px); right = Math.max(right, px); top = Math.min(top, py); bottom = Math.max(bottom, py);
    }
    x += 1.09 * turn * key.width + 29;
    y -= .284 * turn * key.width + 7.6;
  }
  const size = Math.min(300 / (right - left), 176 / (bottom - top), 1.2);
  const dx = VIEW.x + (VIEW.w - (right - left) * size) / 2 - left * size;
  const dy = VIEW.y + 4 + (VIEW.h - (bottom - top) * size) / 2 - top * size;
  for (const key of keys) key.plane = key.plane.map((n, i) => (i < 4 ? n * size : n * size + (i === 4 ? dx : dy)));
  return keys;
}

const NS = "http://www.w3.org/2000/svg";
function el(tag, attributes, ...children) {
  const node = document.createElementNS(NS, tag);
  for (const [name, value] of Object.entries(attributes)) node.setAttribute(name, value);
  node.append(...children);
  return node;
}
const gradient = (id, box, stops, tag = "linearGradient") => el(tag, { id, ...box },
  ...stops.map(([offset, color, opacity]) => el("stop", { offset, "stop-color": color, ...(opacity === undefined ? {} : { "stop-opacity": opacity }) })));

function cap(width) {
  const w = width - 100;
  const walls = `M1 10Q2 3 12 3H${87 + w}Q${97 + w} 3 ${98 + w} 12L${100 + w} 68L${95 + w} 99C${94 + w} 106 ${88 + w} 111 ${78 + w} 111H-10Q-21 111-21 101V38Q-21 30-16 25Z`;
  return [
    el("path", { d: walls, fill: "url(#k3-skirt)" }),
    el("path", { d: "M2 5Q-4 35 3 72Q4 77 9 80L-10 110Q-21 110-21 101V38Q-21 31-15 24Z", fill: "url(#k3-side)" }),
    el("path", { d: walls, fill: "url(#k3-low)" }),
    el("path", { d: `M-19 104Q-19 110-9 110H${78 + w}Q${92 + w} 110 ${94 + w} 102`, fill: "none", stroke: "#709fef", "stroke-opacity": ".46" }),
    el("rect", { width, height: 81, rx: 14, fill: "url(#k3-lip)" }),
    el("rect", { x: 1.6, y: 1.9, width: width - 3.2, height: 77.3, rx: 12.8, fill: "url(#k3-face)" }),
    el("rect", { x: 2.4, y: 2.8, width: width - 5, height: 75.6, rx: 12.5, fill: "url(#k3-well)" }),
    el("rect", { x: 1, y: 1, width: width - 2, height: 79, rx: 13.4, fill: "none", stroke: "url(#k3-glint)", "stroke-width": 1.2 }),
    el("path", { d: `M6 4Q9 1 17 1H${51 + w * .6}`, fill: "none", stroke: "#fff", "stroke-width": 1.2, "stroke-linecap": "round" }),
  ];
}

/** An svg with one group per key. A group gets the class "down" while its key is pressed. */
export function drawKeys(ids) {
  const defs = el("defs", {},
    gradient("k3-skirt", { x1: 0, x2: 1, y1: .5, y2: .5 }, [[0, "#193d8e"], [.052, "#356bca"], [.105, "#6799f7"], [.15, "#4f89ea"], [.32, "#3976de"], [.72, "#295ec1"], [.91, "#1b4eaf"], [.965, "#2a66db"], [1, "#659df7"]]),
    gradient("k3-low", { x2: 0, y2: 1 }, [[0, "#0d2f76", 0], [.7, "#0a2377", 0], [.96, "#0b2261", .46], [1, "#06205a", .74]]),
    gradient("k3-side", { x1: .2, y1: .1, x2: .8, y2: .95 }, [[0, "#c5e7ff"], [.17, "#6daaff"], [.44, "#5a96f5"], [.94, "#3374e3"], [1, "#85b5ff"]]),
    gradient("k3-lip", { x1: .15, x2: .7, y1: 0, y2: 1 }, [[0, "#fff"], [.25, "#d5eeff"], [.62, "#a8d7ff"], [1, "#528bf1"]]),
    gradient("k3-face", { x1: .3, y1: 0, x2: .6, y2: 1 }, [[0, "#a3d0ff"], [.08, "#8ec0ff"], [.32, "#6fa6ff"], [.7, "#568ef9"], [.92, "#528af4"], [1, "#7eb2ff"]]),
    gradient("k3-well", { cx: .62, cy: .45, r: .66 }, [[0, "#1841c4", .34], [.74, "#1944bf", .06], [1, "#c3e3ff", .27]], "radialGradient"),
    gradient("k3-glint", { x1: .12, x2: .9, y1: .14, y2: .96 }, [[0, "#f8ffff", .8], [.5, "#d9e7ff", .22], [1, "#a4d5ff", .8]]));
  const mark = (key, color, y) => {
    if (!key.text) return el("path", { d: WINDOW, fill: color, transform: `translate(${(key.width - 101) / 2} ${y})` });
    const size = key.text.length > 5 ? 23 : key.text.length > 2 ? 29 : 36;
    return el("text", { x: key.width / 2 - 1, y: 41 + size * .345 + y, "text-anchor": "middle", "font-family": "Segoe UI,Arial,sans-serif",
      "font-weight": 600, "font-size": size, "letter-spacing": -.9, fill: color, stroke: "none" }, key.text);
  };
  return el("svg", { viewBox: `${VIEW.x} ${VIEW.y} ${VIEW.w} ${VIEW.h}`, "aria-hidden": "true" }, defs,
    ...layKeys(ids).map((key) => el("g", { class: "key3", "data-key": key.id },
      el("g", { transform: `matrix(${key.plane.map((n) => n.toFixed(4)).join(" ")})` }, ...cap(key.width), mark(key, "#174ebf", 1.5), mark(key, "#fff", 0)))));
}
