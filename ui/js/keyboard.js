// The keyboard on the Hotkeys page. It shows a shortcut, answers to the mouse and to the real keys,
// and never sends a keystroke anywhere.

import { keyLabel } from "./ipc.js";
import { t } from "./i18n.js";
import { h } from "./dom.js";
import { keyId } from "./hotkey-notice.js";
import { sound } from "./sound.js";

// Kept while the app runs, like the lamp of a real board.
let backlight = true;

const CODES = { Esc: "Escape", Del: "Delete", "~": "Backquote", "-": "Minus", "=": "Equal", "[": "BracketLeft",
  "]": "BracketRight", "\\": "Backslash", ";": "Semicolon", "'": "Quote", ",": "Comma", ".": "Period",
  "/": "Slash", PgUp: "PageUp", PgDn: "PageDown" };
const letters = (text) => [...text].map((key) => [key, key.toLowerCase()]);
// [legend, key id, width in quarters of a key]. The last column and the arrows sit in wells of their own.
const ROWS = [
  [["Esc"], ["Light", "lamp"], ...Array.from({ length: 12 }, (_, i) => ["F" + (i + 1), "f" + (i + 1)]), ["Ins", "insert"], null, ["Del"]],
  [["~"], ...letters("1234567890"), ["-"], ["="], ["Backspace", "", 8], null, ["Home", "pause"]],
  [["Tab", "", 6], ...letters("QWERTYUIOP"), ["["], ["]"], ["\\", "", 6], null, ["End"]],
  [["Caps", "caps_lock", 7], ...letters("ASDFGHJKL"), [";"], ["'"], ["Enter", "", 9], null, ["PgUp"]],
  [["Shift", "shift_l", 9], ...letters("ZXCVBNM"), [","], ["."], ["/"], ["Shift", "shift_r", 7], null, ["↑", "up"], ["PgDn"]],
  [["Ctrl", "ctrl_l", 5], ["Win", "win_l", 5], ["Alt", "alt_l", 5], ["", "space", 25],
    ["Alt", "alt_r"], ["Win", "win_r"], ["Ctrl", "ctrl_r"], null, ["←", "left"], ["↓", "down"], ["→", "right"]],
];
const ENGRAVINGS = {
  F1: "M2 3h16v11H2zM10 14v3m-4 0h8", F2: "M2 4h16v12H2zM2 5l8 6 8-6", F3: "M13 13l5 5M14 8a6 6 0 1 1-12 0 6 6 0 1 1 12 0",
  F4: "M4 10a6 6 0 0 1 10-5l2 2m0-4v4h-4M16 10a6 6 0 0 1-10 5l-2-2m0 4v-4h4",
  F5: "M7 15V5l10-2v10M7 15a2.5 2 0 1 1-5 0 2.5 2 0 1 1 5 0m10-2a2.5 2 0 1 1-5 0 2.5 2 0 1 1 5 0",
  F6: "M3 4v12m14-12L6 10l11 6z", F7: "M3 4v12l9-6zM16 4v12", F8: "M17 4v12M3 4l11 6-11 6z",
  F9: "M2 7h3l5-4v14l-5-4H2zM14 8l4 4m0-4-4 4", F10: "M2 7h3l5-4v14l-5-4H2zM13 10h6",
  F11: "M2 7h3l5-4v14l-5-4H2zM13 10h6m-3-3v6", F12: "M4 9h12v8H4zM6 9V6a4 4 0 0 1 8 0v3m-4 3v2",
  lamp: "M10 1v2m0 14v2M1 10h2m14 0h2M3.6 3.6 5 5m10 10 1.4 1.4M3.6 16.4 5 15M15 5l1.4-1.4M6 10a4 4 0 1 0 8 0 4 4 0 1 0-8 0",
  space: "M1 13l4-7q1-2 2 0l5 8q1 2 2 0l5-8",
};
function engraving(path) {
  const ns = "http://www.w3.org/2000/svg";
  const svg = document.createElementNS(ns, "svg");
  svg.setAttribute("viewBox", "0 0 20 20");
  const line = document.createElementNS(ns, "path");
  line.setAttribute("d", path);
  svg.append(line);
  return svg;
}
// The function row also stands for F13 to F24.
function setLegend(key, label) {
  key.querySelector(".face").firstChild.nodeValue = label;
  key.setAttribute("aria-label", label);
}

export function keyboard() {
  const board = h("div.keybed", { role: "group", "aria-label": t("nav_hotkeys") });
  const readout = h("span.key-readout", { "aria-hidden": "true" });
  const physical = new Map();
  for (const row of ROWS) {
    let column = 0;
    board.append(h("div.bank", null, row.map((spec) => {
      if (!spec) { column++; return h("span"); }
      const [text, given, units = 4] = spec;
      const id = given || CODES[text] || text;
      const hue = 179 + Math.round((column + units / 2) * 1.45);
      column += units;
      const arrow = text.length > 0 && "←↑↓→".includes(text);
      const blue = arrow || /^(Esc|Ins|Del|F[5-8])$/.test(text) || (text.length > 1 && !/^F\d/.test(text));
      const mark = ENGRAVINGS[id] || ENGRAVINGS[text];
      const lamp = id === "lamp";
      const name = lamp ? t("key_backlight") : text === "Win" || id.includes("_") || id === "space" ? keyLabel(id) : text;
      const key = h("button.cap", {
        type: "button", tabindex: lamp ? "0" : "-1", "aria-label": name, "aria-pressed": lamp ? String(backlight) : null,
        title: lamp ? name : undefined, style: `grid-column:span ${units};--hue:${hue}`, "data-id": id,
        class: [blue && "blue", arrow && "arrow", text.length > 1 && "small"].filter(Boolean).join(" "),
      }, h("span.face", null, text === "Win" ? h("span.win") : lamp ? null : text, mark && engraving(mark), id === "pause" && h("small", null, "Pause")));
      physical.set(id, key);
      return key;
    })));
  }
  physical.set("Home", physical.get("pause"));
  board.classList.toggle("backlit", backlight);
  board.append(readout);

  /** Light the keys of a shortcut. Pressed keys keep their own look on top of it. */
  function show(ids = []) {
    for (const key of board.querySelectorAll(".lit")) key.classList.remove("lit");
    for (let i = 1; i <= 12; i++) {
      const extended = "f" + (i + 12);
      const key = physical.get("f" + i);
      key.dataset.legend = ids.includes(extended) ? extended.toUpperCase() : "F" + i;
      if (!key.classList.contains("pressed")) setLegend(key, key.dataset.legend);
      if (ids.includes(extended)) key.classList.add("lit");
    }
    for (const id of ids) physical.get(id)?.classList.add("lit");
  }

  // Every pointer and every real key is followed on its own, so several can be down at once.
  const events = new AbortController();
  const options = { capture: true, signal: events.signal };
  const held = new Map();
  const releases = new Map();
  const shown = new Set(); // in the order they went down, so the readout says Ctrl + Shift + T
  function read() {
    readout.textContent = Array.from(shown, (key) => key.getAttribute("aria-label")).join(" + ");
    board.classList.toggle("playing", shown.size > 0);
  }
  function lift(key) {
    releases.delete(key);
    shown.delete(key);
    key.classList.remove("pressed");
    if (key.dataset.legend) setLegend(key, key.dataset.legend);
  }
  function down(source, key) {
    if (!key || held.has(source)) return;
    held.set(source, key);
    if (key.dataset.legend && /^F[0-9]+$/.test(source)) setLegend(key, source);
    clearTimeout(releases.get(key));
    releases.delete(key);
    key.classList.add("pressed");
    shown.add(key);
    sound.key(key.dataset.id);
    read();
  }
  function up(source) {
    const key = held.get(source);
    if (!key) return;
    held.delete(source);
    sound.keyUp(key.dataset.id);
    // A quick tap stays visible for a few frames.
    if (![...held.values()].includes(key)) releases.set(key, setTimeout(() => { lift(key); read(); }, 112));
  }
  function reset() {
    for (const timer of releases.values()) clearTimeout(timer);
    held.clear();
    for (const key of [...shown]) lift(key);
    read();
  }
  const lamp = physical.get("lamp");
  lamp.addEventListener("click", () => {
    backlight = !backlight;
    board.classList.toggle("backlit", backlight);
    lamp.setAttribute("aria-pressed", String(backlight));
  });
  board.addEventListener("pointerdown", (e) => {
    const key = e.target.closest(".cap");
    if (!key || e.button !== 0) return;
    // Focus on a cap would turn the next Space into a second click.
    e.preventDefault();
    key.setPointerCapture(e.pointerId);
    down(e.pointerId, key);
  });
  for (const type of ["pointerup", "pointercancel", "lostpointercapture"]) board.addEventListener(type, (e) => up(e.pointerId));
  // Enter or Space on the lamp, and assistive activation.
  board.addEventListener("click", (e) => {
    if (e.detail !== 0) return;
    down("activation", e.target.closest(".cap"));
    up("activation");
  });
  window.addEventListener("keydown", (e) => {
    if (e.target.closest?.("input,textarea,[contenteditable],dialog") || document.querySelector("dialog[open]") || e.isComposing) return;
    // On the bare page these keys would scroll it away from the keyboard they are pressed on.
    if ((e.target === document.body || (board.contains(e.target) && e.target !== lamp)) && !e.altKey && !e.ctrlKey && !e.metaKey
      && /^(Space|Arrow\w+|PageUp|PageDown|Home|End|Enter)$/.test(e.code)) e.preventDefault();
    if (e.repeat) return;
    const id = keyId(e.code) || e.code;
    down(e.code, physical.get(id) || (/^f(1[3-9]|2[0-4])$/.test(id) && physical.get("f" + (Number(id.slice(1)) - 12))));
  }, options);
  window.addEventListener("keyup", (e) => up(e.code), options);
  window.addEventListener("blur", reset, { signal: events.signal });
  document.addEventListener("visibilitychange", reset, options);
  return { el: board, show, dispose() { events.abort(); reset(); } };
}
