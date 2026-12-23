// The TV set on the Subtitles page: channels pick the source, knobs change the look, and the captions are
// moved and resized on the screen itself. It draws what the page tells it and never talks to the backend.

import { t } from "../i18n.js";
import { h } from "../dom.js";
import { sound } from "../sound.js";
import { glyph, blocks, paint, readStyle, saveStyle } from "./controls.js";
import { roll } from "./roll.js";
import { langCode } from "../translator/speak.js";
import { scenes, sample } from "./scenes.js";
import { wordAt } from "./study.js";

export const CHANNELS = [["apps", "cc_apps"], ["tab", "cc_tab"], ["mic", "s_mic"], ["monitor", "cc_monitor"]];
const KINDS = ["original", "translation"];
const clamp = (n, min, max) => Math.max(min, Math.min(max, n));
export const clock = (seconds) => {
  const s = Math.floor(seconds);
  const parts = [Math.floor(s / 60) % 60, s % 60].map((n) => String(n).padStart(2, "0"));
  return (s >= 3600 ? Math.floor(s / 3600) + ":" : "") + parts.join(":");
};

/**
 * @param {{ onChannel: (id: string) => void, onPower: () => void, onPause: () => void, onStyle: () => void,
 *           onWord: (kind: string, el: HTMLElement, word: object) => void }} on
 */
export function tvSet(on) {
  const reduced = matchMedia("(prefers-reduced-motion: reduce)");
  let style = readStyle();
  let show = "original", phase = "off", scene = "film", speech = "auto", target = null;
  let slots = [], fitting = "", busy = false, synced = false;

  // ---- Screen
  const picture = h("div.tv-picture");
  const noise = h("canvas.tv-noise", { width: 120, height: 68, "aria-hidden": "true" });
  const osd = h("div.tv-osd", { "aria-hidden": "true" });
  const caption = (kind) => h("div.cc-text.tv-cap", { dir: "auto", tabindex: 0, "data-block": kind, ...(kind === "original" ? { role: "status" } : { "aria-live": "polite" }) });
  const boxes = { original: caption("original"), translation: caption("translation") };
  const guides = h("div.tv-guides", { "aria-hidden": "true" });
  const frames = Object.fromEntries(KINDS.map((kind) => [kind, h("div.tv-frame", { "data-kind": kind, "aria-hidden": "true" },
    h("output"), h("i.left"), h("i.right"), h("i.corner"))]));
  const card = h("div.tv-word", { hidden: true, role: "dialog", "aria-label": t("study_translate") });
  const screen = h("div.tv-screen", null, picture, noise, guides, Object.values(boxes), Object.values(frames), osd, card, h("div.tv-glass", { "aria-hidden": "true" }));
  const rolls = {
    original: roll(boxes.original, place, () => speech),
    translation: roll(boxes.translation, place, () => langCode(target) || "auto"),
  };

  // Sizes belong to the real screen. The picture shows them a little larger, or small text would be a blur.
  const scale = () => screen.clientWidth / (screen.clientWidth < 380 ? 860 : 1240);
  function place() {
    const w = screen.clientWidth, height = screen.clientHeight;
    if (!w) return;
    const k = scale();
    const order = blocks(style, show);
    slots = order.map((kind) => {
      const el = boxes[kind], face = style[kind];
      paint(el, face);
      const size = Math.max(8, face.size * k);
      el.style.setProperty("--cap-size", size.toFixed(2) + "px");
      el.style.setProperty("--cap-stroke", (2 * face.outline * Math.max(.6, k)).toFixed(2) + "px " + face.stroke);
      return { kind, el, width: Math.min(w - 14, face.width * k), height: size * (2 * 1.32 + .84) };
    });
    let bottom = height - 14;
    for (const slot of [...slots].reverse()) {
      const p = style.positions[slot.kind];
      // As in the real overlay: near an edge the text wraps earlier instead of moving back to the centre.
      const margin = 7 + Math.min(slot.width, 90) / 2;
      slot.x = clamp((p?.x ?? .5) * w, margin, w - margin);
      slot.width = Math.min(slot.width, 2 * (Math.min(slot.x, w - slot.x) - 7));
      slot.y = clamp(p ? p.y * height : bottom - slot.height / 2, slot.height / 2 + 6, height - slot.height / 2 - 6);
      if (!p) bottom -= slot.height + 5;
      Object.assign(slot.el.style, { maxWidth: slot.width.toFixed(1) + "px", left: slot.x + "px", top: slot.y + "px" });
      Object.assign(frames[slot.kind].style, { left: slot.x + "px", top: slot.y + "px", width: slot.width + "px", height: slot.height + "px" });
    }
    for (const kind of KINDS) boxes[kind].hidden = frames[kind].hidden = !order.includes(kind);
    if (!card.hidden) placeCard();
    const fit = slots.map((s) => s.kind + s.el.style.getPropertyValue("--cap-size") + s.el.style.maxWidth).join();
    if (fit === fitting) return;
    if (fitting && phase !== "off") queueMicrotask(() => { rolls.original.reflow(); rolls.translation.reflow(); });
    fitting = fit;
  }
  /** The preview: one sample phrase in the chosen look. */
  function still() {
    if (phase !== "off") return;
    const line = sample(scene, speech, target);
    for (const kind of KINDS) {
      rolls[kind].reset();
      boxes[kind].textContent = line[kind];
    }
    place();
  }
  /** One line instead of captions, such as "Listening" or an error. */
  function message(text) {
    for (const kind of KINDS) {
      rolls[kind].reset();
      boxes[kind].textContent = "";
    }
    boxes[show === "translation" ? "translation" : "original"].textContent = text;
    place();
  }

  // A short message in the corner. Without one the corner shows the running time.
  let notice = 0, running = "";
  function hud(text, ms) {
    osd.textContent = text;
    clearTimeout(notice);
    notice = setTimeout(() => { notice = 0; osd.textContent = running; }, ms);
  }
  function time(text) {
    running = text;
    if (!notice) osd.textContent = text;
  }
  function flicker() {
    if (reduced.matches) return;
    const g = noise.getContext("2d");
    const data = g.createImageData(noise.width, noise.height);
    let left = 9;
    noise.classList.add("on");
    (function frame() {
      for (let i = 0; i < data.data.length; i += 4) {
        const v = Math.random() * 235;
        data.data[i] = v * .86; data.data[i + 1] = v * .94; data.data[i + 2] = v; data.data[i + 3] = 255;
      }
      g.putImageData(data, 0, 0);
      if (--left) setTimeout(frame, 30);
      else noise.classList.remove("on");
    })();
  }

  // ---- Editing on the screen
  function readout(kind, text) {
    frames[kind].querySelector("output").textContent = text;
    frames[kind].classList.toggle("editing", !!text);
  }
  // Only what the user sets by hand is fixed. The rest keeps following the size of the screen.
  function fix(kind, key, value, min, max) {
    style[kind][key] = clamp(Math.round(value), min, max);
    if (!style[kind].fixed.includes(key)) style[kind].fixed.push(key);
  }
  function commit() { saveStyle(style); place(); syncKnobs(); on.onStyle(); }
  function follow(el, e, move, done) {
    el.setPointerCapture(e.pointerId);
    const abort = new AbortController();
    const from = { x: e.clientX, y: e.clientY };
    let moved = false;
    busy = true;
    el.addEventListener("pointermove", (ev) => {
      const dx = ev.clientX - from.x, dy = ev.clientY - from.y;
      if (!moved && Math.hypot(dx, dy) < 3) return;
      moved = true;
      move(dx, dy);
    }, { signal: abort.signal });
    for (const type of ["pointerup", "pointercancel", "lostpointercapture"]) el.addEventListener(type, () => {
      if (abort.signal.aborted) return;
      abort.abort();
      busy = false;
      done(moved);
    }, { signal: abort.signal });
  }
  function moveTo(slot, x, y) {
    const w = screen.clientWidth, height = screen.clientHeight;
    const sx = Math.abs(x - w / 2) < 7, sy = Math.abs(y - height / 2) < 7;
    if ((sx && !guides.classList.contains("snap-x")) || (sy && !guides.classList.contains("snap-y"))) sound.knob();
    guides.classList.toggle("snap-x", sx);
    guides.classList.toggle("snap-y", sy);
    // Freeze both blocks at first contact. Otherwise the untouched one would slide into the free place.
    for (const s of slots) style.positions[s.kind] ??= { x: s.x / w, y: s.y / height };
    style.positions[slot.kind] = { x: (sx ? w / 2 : x) / w, y: (sy ? height / 2 : y) / height };
    place();
    // Keep what is shown, not where the pointer went beyond the edge.
    const shown = slots.find((s) => s.kind === slot.kind);
    style.positions[slot.kind] = { x: shown.x / w, y: shown.y / height };
  }
  for (const [kind, el] of Object.entries(boxes)) {
    el.addEventListener("pointerdown", (e) => {
      if (e.button !== 0) return;
      e.preventDefault();
      const slot = slots.find((s) => s.kind === kind), { x, y } = slot;
      // Read the word now: a new line can scroll in before the button comes up.
      const word = phase !== "off" && wordAt(el, e.clientX, e.clientY);
      screen.classList.add("moving");
      follow(el, e, (dx, dy) => { guides.classList.add("on"); moveTo(slot, x + dx, y + dy); }, (moved) => {
        guides.className = "tv-guides";
        screen.classList.remove("moving");
        el.focus({ preventScroll: true });
        if (moved) { sound.play("switch", { volume: .6 }); commit(); }
        else if (word) on.onWord(kind, el, word);
      });
    });
    el.addEventListener("keydown", (e) => {
      const d = { ArrowLeft: [-8, 0], ArrowRight: [8, 0], ArrowUp: [0, -8], ArrowDown: [0, 8] }[e.key];
      if (!d) return;
      e.preventDefault();
      const slot = slots.find((s) => s.kind === kind);
      moveTo(slot, slot.x + d[0], slot.y + d[1]);
      guides.className = "tv-guides";
      commit();
    });
    for (const handle of frames[kind].querySelectorAll("i")) handle.addEventListener("pointerdown", (e) => {
      if (e.button !== 0) return;
      e.preventDefault();
      const side = handle.className, { width, size } = style[kind], k = scale();
      let last = 0;
      follow(handle, e, (dx, dy) => {
        if (side === "corner") fix(kind, "size", size + (dx + dy) / 4, 16, 50);
        else fix(kind, "width", Math.round((width + (side === "right" ? 2 : -2) * dx / k) / 20) * 20, 360, 1400);
        const value = style[kind][side === "corner" ? "size" : "width"];
        if (value !== last) { if (last) sound.knob(); last = value; }
        readout(kind, value + " px");
        place();
        syncKnobs();
      }, () => { readout(kind, ""); commit(); });
    });
  }

  // ---- The card of a clicked word
  function placeCard() {
    const slot = slots.find((s) => s.kind === card.dataset.kind) || slots[0];
    card.style.left = clamp(slot.x - card.offsetWidth / 2, 8, Math.max(8, screen.clientWidth - card.offsetWidth - 8)) + "px";
    const above = Math.min(...slots.map((s) => s.y - s.height / 2)) - card.offsetHeight - 6;
    const below = Math.max(...slots.map((s) => s.y + s.height / 2)) + 6;
    card.style.top = clamp(above > 6 ? above : below, 6, Math.max(6, screen.clientHeight - card.offsetHeight - 6)) + "px";
  }
  function openCard(kind, ...content) {
    card.replaceChildren(...content.filter(Boolean));
    card.dataset.kind = kind;
    card.hidden = false;
    placeCard();
  }
  /** Freeze the lines on screen while the user works with a word. */
  const hold = () => { for (const kind of KINDS) rolls[kind].hold(); };
  function closeCard() {
    if (card.hidden) return false;
    card.hidden = true;
    card.replaceChildren();
    for (const kind of KINDS) rolls[kind].release();
    return true;
  }

  // ---- Panel
  const keys = CHANNELS.map(([id, label], i) => h("button.tv-key", { type: "button", "data-channel": id, "aria-pressed": "false",
    title: t({ apps: "cc_apps", tab: "cc_tab_hint", mic: "cc_only", monitor: "cc_system_hint" }[id]), onclick: () => {
      if (keys[i].getAttribute("aria-pressed") === "true") return on.onRefresh();
      sound.play("channel");
      flicker();
      on.onChannel(id);
      hud((i + 1) + "  " + t(label), 1600);
    } }, h("span.face", null, glyph(id), h("span", null, t(label)))));
  function knob(label, read, write, min, max, unit) {
    const value = h("output");
    const el = h("div.knob", { role: "slider", tabindex: 0, "aria-label": label, "aria-valuemin": min, "aria-valuemax": max },
      h("div.dial", null, h("i")), h("span", null, label), value);
    const step = (max - min) / 34 > 2 ? 5 : 1;
    let settle;
    function set(next) {
      next = clamp(Math.round(next / step) * step, min, max);
      if (next === read()) return;
      write(next);
      sound.knob((next - min) / (max - min));
      sync();
      el.classList.add("turning");
      clearTimeout(settle);
      // Saving on every step would write the storage dozens of times in one turn.
      settle = setTimeout(() => { el.classList.remove("turning"); commit(); }, 400);
      place();
    }
    function sync() {
      const v = read();
      el.style.setProperty("--turn", (v - min) / (max - min));
      el.setAttribute("aria-valuenow", v);
      el.setAttribute("aria-valuetext", v + unit);
      value.textContent = v + unit;
    }
    el.addEventListener("pointerdown", (e) => {
      if (e.button !== 0) return;
      e.preventDefault();
      el.focus({ preventScroll: true });
      const from = read();
      follow(el, e, (dx, dy) => set(from + (dx - dy) * (max - min) / 150), () => {});
    });
    el.addEventListener("wheel", (e) => { e.preventDefault(); set(read() - Math.sign(e.deltaY) * step); }, { passive: false });
    el.addEventListener("keydown", (e) => {
      const next = { ArrowUp: read() + step, ArrowRight: read() + step, ArrowDown: read() - step, ArrowLeft: read() - step, Home: min, End: max }[e.key];
      if (next === undefined) return;
      e.preventDefault();
      set(next);
    });
    sync();
    return { el, sync, flush() { if (el.classList.contains("turning")) { clearTimeout(settle); saveStyle(style); } } };
  }
  const main = () => (show === "translation" ? "translation" : "original");
  const sizeKnob = knob(t("cc_size"), () => style[main()].size, (v) => {
    const ratio = v / style[main()].size;
    const other = main() === "original" ? "translation" : "original";
    if (show === "both") fix(other, "size", style[other].size * ratio, 16, 50);
    fix(main(), "size", v, 16, 50);
  }, 16, 50, " px");
  const backKnob = knob(t("tv_backdrop"), () => Math.round(style[main()].opacity / 5) * 5,
    (v) => { style.original.opacity = style.translation.opacity = v; }, 0, 100, "%");
  function syncKnobs() { sizeKnob.sync(); backKnob.sync(); }

  const power = h("button.tv-key.power", { type: "button", onclick: () => on.onPower() });
  const pause = h("button.tv-key.hold", { type: "button", hidden: true, onclick: () => { sound.play("switch"); on.onPause(); } });
  const el = h("section.tv", { "aria-label": t("cc_title"), "data-phase": "off" }, screen,
    h("div.tv-panel", null, h("div.tv-channels", { role: "group", "aria-label": t("cc_source") }, keys),
      h("div.tv-knobs", null, sizeKnob.el, backKnob.el), h("div.tv-power", null, pause, power)));

  function setScene(name) {
    scene = name;
    if (picture.dataset.scene === name) return;
    picture.dataset.scene = name;
    picture.innerHTML = scenes[name];
  }
  setScene(scene);

  // The overlay on the real screen saves the same style when the user moves the captions there.
  const elsewhere = (e) => {
    if (e.key !== "av.subtitleStyle.v2" || busy) return;
    style = readStyle();
    place();
    syncKnobs();
    on.onStyle();
  };
  window.addEventListener("storage", elsewhere);
  const watcher = new ResizeObserver(place);
  watcher.observe(screen);
  document.fonts.ready.then(() => { fitting = ""; still(); });
  // Show the handles once, so the user learns that the text can be moved.
  screen.classList.add("introduce");
  setTimeout(() => screen.classList.remove("introduce"), 2200);

  return {
    el, still, message, hud, time, hold, openCard, closeCard, setScene, flicker, commit, place, syncKnobs,
    get style() { return style; },
    get card() { return card; },
    context: (kind) => rolls[kind].context(),
    append(kind, text, group) { rolls[kind].append(text, group); },
    /** Forget the lines of the last broadcast. */
    clear() { for (const kind of KINDS) { rolls[kind].reset(); boxes[kind].textContent = ""; } },
    languages(from, into) { speech = from; target = into; still(); },
    setShow(value) { show = value; fitting = ""; if (phase === "off") still(); else place(); syncKnobs(); },
    /** @param {{ phase: string, channel: string, ready: boolean, starting?: boolean }} state */
    sync(state) {
      const was = phase;
      const next = state.phase === "off" ? "off" : ["listening", "starting"].includes(state.phase) ? "live" : "paused";
      // A broadcast that was already running when the page opened does not switch on again.
      if (synced && (was === "off") !== (next === "off")) {
        el.classList.remove("booting", "closing");
        void el.offsetWidth;
        sound.play(next === "off" ? "power-off" : "power-on");
        el.classList.add(next === "off" ? "closing" : "booting");
        if (next === "off") setTimeout(() => { el.classList.remove("closing"); el.classList.add("booting"); still(); }, reduced.matches ? 0 : 360);
      }
      synced = true;
      phase = next;
      el.dataset.phase = next;
      for (const key of keys) {
        key.setAttribute("aria-pressed", String(key.dataset.channel === state.channel));
        key.disabled = next !== "off" && key.dataset.channel !== state.channel;
      }
      const off = next === "off";
      power.replaceChildren(h("span.face", null, glyph(off ? "play" : "stop"), h("span", null, t(off ? "cc_start" : "cc_stop"))));
      power.disabled = off && !state.ready;
      pause.hidden = off || state.phase === "error" || state.phase === "starting";
      const label = t(state.phase === "paused" ? "cc_resume" : "cc_pause");
      pause.title = label;
      pause.setAttribute("aria-label", label);
      pause.setAttribute("aria-pressed", String(state.phase === "paused"));
      pause.replaceChildren(h("span.face", null, glyph(state.phase === "paused" ? "play" : "pause")));
      for (const kind of KINDS) boxes[kind].title = off ? t("cc_move") : t("cc_word") + ". " + t("study_cloud");
      if (off && was !== "off") { clearTimeout(notice); notice = 0; time(""); }
    },
    dispose() {
      watcher.disconnect();
      window.removeEventListener("storage", elsewhere);
      clearTimeout(notice);
      sizeKnob.flush();
      backKnob.flush();
      for (const kind of KINDS) rolls[kind].reset();
    },
  };
}
