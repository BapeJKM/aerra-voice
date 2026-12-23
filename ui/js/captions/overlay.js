import { studyPanel, selectionIn, wordAt } from "./study.js";
import { langCode } from "../translator/speak.js";
import { captionSpeech, playAudio } from "./speech.js";
import { speechUrl } from "../translate-models.js";
import { maxLines, roll } from "./roll.js";
import { h } from "../dom.js";
import { invoke, isMock, listen } from "../ipc.js";
import { errorText, t, setLanguage } from "../i18n.js";
import { blocks, saveStyle, button, editor, glyph, looksRow, newer, paint, readStyle } from "./controls.js";

const clamp = (n, min, max) => Math.max(min, Math.min(n, max));

export async function attach(host) {
  let state, view;
  function change(next) {
    if (!newer(state, next)) return;
    state = next;
    if (state.phase === "off") {
      view?.dispose();
      view = null;
      host.replaceChildren();
      return;
    }
    if (!view) {
      if (!isMock) {
        setLanguage(state.ui_language);
        document.documentElement.dataset.theme = state.theme;
      }
      view = overlay(host, state.source);
    }
    view.update(state);
  }
  await Promise.all([
    listen("caption_state", change),
    listen("caption_activity", e => view?.activity(e)),
    listen("caption_cue", cue => view?.cue(cue)),
    listen("caption_translation", e => view?.translation(e)),
    listen("caption_controls", e => {
      if (e.session === state?.session) view?.show(e.action);
    }),
  ]);
  change(await invoke("caption_status"));
}

function overlay(host, source) {
  let state, last = 0, lastTranslation = 0, drag, pending, disposed = false, drawing = false, revoked;
  let slots = [], anchor = .82, fitting = "";
  // The window still covers the whole work area here.
  const style = readStyle({ w: innerWidth, h: innerHeight });
  const box = h("div.cc-text", { role: "status", dir: "auto", tabindex: 0 });
  const spoken = kind => kind === "translation" ? langCode(state?.target) : state?.language;
  const captions = roll(box, place, () => spoken(box.dataset.block));
  // Show "both": each text rolls independently.
  const sub = h("div.cc-text.cc-sub", { dir: "auto", tabindex: 0, "aria-live": "polite" });
  const translations = roll(sub, place, () => spoken("translation"));
  const panel = h("section.cc-pop", { hidden: true });
  const grab = button("cc-grab", "grip", t("cc_move"), null, true);
  const pause = button("cc-tool.cc-pause", "pause", t("cc_pause"), () =>
    control(state.phase === "paused" ? "resume" : "pause"), true);
  const name = h("span", { title: source }, source);
  let muted = false;
  const speech = captionSpeech(args => invoke("speak_caption", args),
    bytes => playAudio(speechUrl(bytes)), error => {
      muted = true;
      name.textContent = t("cc_speech_error");
      name.title = errorText(error);
      syncMute();
      clean(false);
    });
  const mute = button("cc-tool", "speaker", t("cc_mute"), () => {
    muted = !muted;
    speech.stop();
    name.textContent = name.title = source;
    syncMute();
    place();
  }, true);
  function syncMute() {
    mute.hidden = !state.read_aloud || state.phase === "error";
    mute.title = t(muted ? "cc_unmute" : "cc_mute");
    mute.setAttribute("aria-label", mute.title);
    mute.replaceChildren(glyph(muted ? "muted" : "speaker"));
  }
  function speak(segment) {
    if (!study && state.read_aloud && !muted) speech.enqueue(state.session, segment);
  }
  let study;
  const book = button("cc-tool.cc-book", "book", t("study_open"), () => {
    if (study) return clean(false);
    if (!openStudy()) control("review");
  }, true);
  // Freeze what is on screen. False when no caption has been shown yet.
  function openStudy() {
    const original = captions.hold();
    const translated = translations.hold();
    if (!original && !translated) {
      captions.release();
      translations.release();
      return false;
    }
    speech.stop();
    study = studyPanel(() => clean(false), state.target, {session:state.session,overlay:true});
    stage.classList.add("cc-studying");
    panel.replaceChildren(study.el);
    panel.hidden = false;
    place();
    return true;
  }
  function exitStudy() {
    if (!study) return;
    study.dispose();
    study = clicked = null;
    panel.hidden = true;
    panel.replaceChildren();
    stage.classList.remove("cc-studying");
    captions.release();
    translations.release();
  }
  function select(e) {
    if (!study) return;
    const el = e.currentTarget;
    const picked = selectionIn(el, window.getSelection(), (el === sub ? translations : captions).context());
    if (!picked || same(picked, clicked)) return;
    clicked = null;
    study.select(picked, sourceOf(el));
  }
  const same = (a, b) => a?.term === b?.term && a?.before === b?.before;
  const sourceOf = el => el.dataset.block === "translation" ? state.target : state.language;
  // One click on a word translates it. The text is read when the button goes down, because a new
  // line can scroll in before it comes up.
  let pressed, clicked, dragged = false;
  function press(e) {
    dragged = false;
    pressed = e.button === 0 && !bar.inert ? wordAt(e.currentTarget, e.clientX, e.clientY) : null;
  }
  function translateWord(el) {
    const word = pressed;
    pressed = null;
    // With the style panel open a click on the text closes that panel.
    if (!study && !panel.hidden) return false;
    if (!word || dragged || !["listening", "paused"].includes(state.phase)) return false;
    const selection = window.getSelection();
    // Selecting several words by dragging keeps its own button.
    if (study && !selection.isCollapsed && selection.toString().trim() !== word.text.slice(word.start, word.end)) return false;
    if (!study && !openStudy()) return false;
    const node = el.firstChild;
    if (node?.data !== word.text) return true;
    const range = document.createRange();
    range.setStart(node, word.start);
    range.setEnd(node, word.end);
    selection.removeAllRanges();
    selection.addRange(range);
    const picked = selectionIn(el, selection, (el === sub ? translations : captions).context());
    // A double click must not ask twice.
    if (picked && !same(picked, clicked)) {
      clicked = picked;
      study.select(picked, sourceOf(el), true);
    }
    return true;
  }
  for (const el of [box,sub]) {
    el.addEventListener("mouseup",select);
    el.addEventListener("keyup",select);
  }
  const bar = h("div.cc-bar", null, grab, name, mute, pause, book,
    button("cc-tool", "center", t("cc_center"), () => show("center"), true),
    button("cc-tool.cc-dress", "settings", t("cc_style"), customize, true),
    button("cc-tool.cc-review", "history", t("cc_review"), () => { clean(true); control("review"); }, true),
    button("cc-tool", "hide", t("cc_hide"), () => clean(true), true),
    button("cc-tool.cc-stop", "stop", t("cc_stop"), () => control("stop"), true));
  const guides = h("div.cc-guides", { hidden: true, "aria-hidden": true });
  const group = h("div.cc-overlay", null, bar, box, sub);
  const stage = h("div.cc-stage", null, guides, group, panel);
  host.replaceChildren(stage);

  // The window starts as the whole work area. Keep laying out in that space after the window
  // shrinks to a frame around the parts, and shift the content by the frame origin.
  const area = { w: innerWidth, h: innerHeight };
  // Screen position of the work area, read while the window still covers it. Pointer positions
  // come from screen coordinates so they stay right while the window moves.
  const origin = { x: screenX, y: screenY };
  // frame: physical pixels the window got; frameCss: the same frame in layout pixels.
  let frame = null, frameCss = null;
  if (!isMock) {
    stage.style.width = area.w + "px";
    stage.style.height = area.h + "px";
  }
  const offset = () => frame ? { x: frame[0] / devicePixelRatio, y: frame[1] / devicePixelRatio } : { x: 0, y: 0 };
  const point = e => ({ x: e.screenX - origin.x, y: e.screenY - origin.y });

  function control(action) {
    const session = state.session;
    if (action === "pause" || action === "stop") {
      revoked = session;
      speech.stop();
    }
    invoke("control_captions", { session, action }).catch(async () => {
      if (disposed || session !== state.session) return;
      const snapshot = await invoke("caption_status");
      if (snapshot.session === session) {
        revoked = undefined;
        clean(false);
        captions.reset();
        box.textContent = t("state_error");
        place();
      }
    });
  }
  // A frame with room to spare changes rarely, so new text does not move the window.
  function frameFor(parts) {
    if (drag && !guides.hidden) return [0, 0, area.w, area.h];
    const union = parts.reduce((u, [l, t, r, b]) =>
      [Math.min(u[0], l), Math.min(u[1], t), Math.max(u[2], r), Math.max(u[3], b)]);
    const pad = 48;
    const fits = frameCss && frameCss[0] > 0 && union[0] >= frameCss[0] && union[1] >= frameCss[1]
      && union[2] <= frameCss[2] && union[3] <= frameCss[3]
      && frameCss[2] - frameCss[0] <= union[2] - union[0] + 4 * pad
      && frameCss[3] - frameCss[1] <= union[3] - union[1] + 4 * pad;
    if (fits) return frameCss;
    // Even opposite corner placements must release the fullscreen video surface after drag.
    return [Math.max(3, union[0] - pad), Math.max(3, union[1] - pad),
      Math.min(area.w - 3, union[2] + pad), Math.min(area.h - 3, union[3] + pad)];
  }
  // Serialize layout calls so a slow frame cannot put a previous clipping region back.
  async function sendLayout() {
    if (disposed || !state || isMock) return;
    const { x, y } = offset();
    const rect = el => {
      const r = el.getBoundingClientRect();
      return [r.left + x, r.top + y, r.right + x, r.bottom + y];
    };
    // Keep the native frame fixed while words roll. Only the painted pieces take clicks.
    const visible = [box, sub].filter(el => el.textContent);
    const parts = visible.map(rect);
    // Keep individual drag handles available while editing positions.
    const ink = panel.hidden && !drag ? visible.map(el => ({
      text: el.textContent,
      style: ["size","stroke","weight","color","bg"].map(k => el.style.getPropertyValue("--cap-" + k)),
    })) : [];
    if (!bar.inert) parts.push(rect(bar));
    if (!panel.hidden) parts.push(rect(panel));
    if (drag && !guides.hidden) {
      const cx = area.w / 2, cy = area.h / 2;
      parts.push([cx - 2, 0, cx + 2, area.h], [0, cy - 2, area.w, cy + 2]);
    }
    const next = frameFor([rect(group), rect(bar), ...(!panel.hidden ? [rect(panel)] : [])]);
    const dpr = devicePixelRatio;
    const limit = [Math.floor(area.w * dpr), Math.floor(area.h * dpr)];
    const physical = ([l, t, r, b]) => [Math.max(0, Math.floor(l * dpr)), Math.max(0, Math.floor(t * dpr)),
      Math.min(limit[0], Math.ceil(r * dpr)), Math.min(limit[1], Math.ceil(b * dpr))];
    pending = { session: state.session, frame: physical(next), rects: parts.map(physical), ink, hidden:bar.inert, next };
    if (drawing) return;
    drawing = true;
    while (pending && !disposed) {
      const { next: target, ...layout } = pending;
      pending = null;
      try {
        await invoke("caption_layout", layout);
        // Shift by the physical origin the window really got, so content and clip agree.
        frame = layout.frame;
        frameCss = target;
        stage.style.transform = `translate(${-frame[0] / devicePixelRatio}px, ${-frame[1] / devicePixelRatio}px)`;
      } catch (e) {
        if (e?.code !== "cancelled" && layout.session === state.session && !disposed) control("stop");
      }
    }
    drawing = false;
  }
  function place() {
    if (!state || disposed) return;
    const w = stage.clientWidth, h = stage.clientHeight;
    if (!w || !h) return;
    stage.classList.toggle("cc-compact", w >= 660 && h <= 650);
    stage.classList.toggle("cc-dressing", !panel.hidden && !study);
    const order = blocks(style, state.show || "original");
    const both = order.length === 2;
    const toolbar = bar.offsetHeight + 7;
    const factor = maxLines * 1.32 + .84;
    const gap = both ? 7 : 0;
    const available = h - 24 - toolbar - gap - (panel.hidden ? 0 : 112);
    const scale = Math.min(1, (available - 2) / (factor * order.reduce((sum,k) => sum + style[k].size, 0)));
    slots = order.map(kind => {
      const el = both && kind === "translation" ? sub : box;
      const size = Math.max(12, Math.floor(style[kind].size * scale));
      const height = Math.ceil(size * factor);
      const width = Math.min(w - 24, style[kind].width);
      el.dataset.block = kind;
      paint(el, style[kind]);
      el.style.setProperty("--cap-size", size + "px");

      el.style.maxHeight = height + "px";
      return { kind, el, width, height };
    });
    const [a, b] = slots;
    if (b && bar.nextElementSibling !== a.el) bar.after(a.el);
    const reserve = a.height + gap + (b?.height || 0);
    const panelSpace = h - 24 - toolbar - reserve - 12;
    if (!panel.hidden) panel.style.maxHeight = Math.max(90, panelSpace) + "px";
    const bottom = h - 12;
    const top = 12 + toolbar + (panel.hidden ? 0 : panel.offsetHeight + 12);
    const start = clamp(h * anchor - reserve / 2, top, bottom - reserve);
    // Slots always reserve two lines, even in silence. Moving one never shifts its neighbour.
    for (const slot of slots) {
      const p = style.positions[slot.kind];
      // Near a screen edge wrap future phrases instead of moving a short caption back to centre.
      const margin = 12 + Math.min(slot.width, 180) / 2;
      slot.x = clamp((p?.x ?? .5) * w, margin, w - margin);
      slot.width = Math.min(slot.width, 2 * (Math.min(slot.x, w - slot.x) - 12));
      slot.el.style.maxWidth = slot.width + "px";
      const fallback = start + (slot === a ? 0 : a.height + gap);
      slot.y = clamp(p ? p.y * h : fallback + slot.height / 2, top + slot.height / 2, bottom - slot.height / 2);
    }
    if (b) {
      const space = (a.height + b.height) / 2 + gap;
      a.y = Math.min(a.y, bottom - b.height / 2 - space);
      b.y = Math.max(b.y, top + a.height / 2 + space);
      if (drag?.kind === a.kind) a.y = Math.min(a.y, b.y - space);
      else b.y = Math.max(b.y, a.y + space);
    }
    const left = Math.min(...slots.map(s => s.x - s.width / 2));
    const right = Math.max(...slots.map(s => s.x + s.width / 2));
    const y = a.y - a.height / 2 - toolbar;
    const lastSlot = b || a;
    Object.assign(group.style, { left:left + "px", top:y + "px", width:(right-left) + "px",
      height:(lastSlot.y + lastSlot.height / 2 - y) + "px" });
    bar.style.maxWidth = Math.min(w - 24, 520) + "px";
    const edge = 12 + bar.offsetWidth / 2;
    bar.style.left = (clamp(a.x, edge, w - edge) - left) + "px";
    for (const slot of slots) {
      slot.el.style.left = (slot.x - left) + "px";
      slot.el.style.top = (slot.y - y) + "px";
    }
    if (!panel.hidden) {
      panel.style.top = (y - panel.offsetHeight - 12) + "px";
      panel.style.left = clamp(a.x - panel.offsetWidth / 2, 12, w - panel.offsetWidth - 12) + "px";
    }
    sendLayout();
    // Lines are closed for one size and width. Choose them again when either changes.
    const fit = slots.map(s => s.kind + s.el.style.getPropertyValue("--cap-size") + s.el.style.maxWidth).join();
    if (drag || fit === fitting) return;
    if (fitting) queueMicrotask(() => { captions.reflow(); translations.reflow(); });
    fitting = fit;
  }
  function clean(on) {
    exitStudy();
    panel.hidden = true;
    bar.inert = on;
    stage.classList.toggle("cc-clean", on);
    box.title = sub.title = t(on ? "cc_restore" : "cc_word");
    place();
  }
  function show(action) {
    if (action === "center") {
      anchor = .5;
      for (const slot of slots) style.positions[slot.kind] = null;
      panel.hidden = true;
      place();
      remember();
    }
    clean(false);
  }
  function dress() {
    const edit = (tab) => editor(style, state.show || "original", () => { looks.sync(); place(); }, area, tab);
    const looks = looksRow(() => style, () => {
      saveStyle(style);
      looks.sync();
      const old = panel.querySelector(".cc-style");
      old.replaceWith(edit(old.querySelector(".segmented [aria-checked=true]")?.dataset.value));
      place();
    });
    panel.replaceChildren(h("div.cc-pophead", null, h("strong", null, t("cc_style")),
      button("icon-btn", "x", t("cc_close"), () => clean(false), true)), looks, edit());
  }
  function customize() {
    exitStudy();
    panel.hidden = !panel.hidden;
    if (!panel.hidden) dress();
    place();
  }
  for (const el of [box, sub]) {
    el.addEventListener("pointerdown", press);
    el.addEventListener("click", () => {
      if (translateWord(el)) return;
      if (!study && (bar.inert || !panel.hidden)) clean(false);
    });
  }
  stage.addEventListener("keydown", e => {
    if (e.key === "Escape" || ((e.target === box || e.target === sub) && e.key === "Enter")) clean(false);
  });
  function remember() {
    for (const s of slots) style.positions[s.kind] = { x:s.x / stage.clientWidth, y:s.y / stage.clientHeight };
    saveStyle(style);
  }
  // In the browser demo the document plays the role of the native observer.
  function reveal(e) {
    if (!bar.inert || e.button !== 0 || document.querySelector("#captions[open]")) return;
    if ([box, sub].some(el => {
      const r = el.getBoundingClientRect();
      return el.textContent && e.clientX >= r.left && e.clientX < r.right &&
        e.clientY >= r.top && e.clientY < r.bottom;
    })) clean(false);
  }
  if (isMock) document.addEventListener("pointerdown", reveal, true);
  function beginDrag(el) {
    if (study) return;
    if (el === grab) panel.hidden = true;
    place();
    const part = slots.find(s => s.el === el);
    if (!part && el !== grab) return;
    const moving = part ? [part] : slots;
    for (const s of moving) s.dragWidth = Math.min(s.width, Math.max(180, s.el.offsetWidth));
    const x = part?.x ?? group.offsetLeft + group.offsetWidth / 2;
    const y = part?.y ?? (slots[0].y + slots.at(-1).y) / 2;
    drag = { el, kind:part?.kind, moving, x, y, all:slots };
  }
  function move(dx, dy) {
    const w = stage.clientWidth, h = stage.clientHeight;
    const { x, y, moving, all } = drag;
    const snapX = Math.abs(x + dx - w / 2) <= 10, snapY = Math.abs(y + dy - h / 2) <= 10;
    if (snapX && dx) dx = w / 2 - x;
    if (snapY && dy) dy = h / 2 - y;
    const minY = 12 + bar.offsetHeight + 7;
    dx = clamp(dx, Math.max(...moving.map(s => 12 + s.dragWidth/2 - s.x)),
      Math.min(...moving.map(s => w - 12 - s.dragWidth/2 - s.x)));
    dy = clamp(dy, minY + moving[0].height/2 - moving[0].y,
      h - 12 - moving.at(-1).height/2 - moving.at(-1).y);
    for (const s of all) style.positions[s.kind] = {
      x:(s.x + (moving.includes(s) ? dx : 0)) / w,
      y:(s.y + (moving.includes(s) ? dy : 0)) / h,
    };
    place();
    const moved = slots.find(s => s.kind === drag.kind);
    guides.classList.toggle("snap-x", Math.abs((moved?.x ?? x + dx) - w / 2) < 1);
    guides.classList.toggle("snap-y", Math.abs((moved?.y ?? y + dy) - h / 2) < 1);
  }
  function finish() {
    if (!guides.hidden || !drag.start) remember();
    drag = null;
    guides.hidden = true;
    place();
  }
  for (const el of [grab, box, sub]) {
    el.addEventListener("pointerdown", e => {
      if (e.button !== 0 || drag || bar.inert) return;
      beginDrag(el);
      if (!drag) return;
      drag.start = point(e);
      drag.id = e.pointerId;
      el.setPointerCapture(e.pointerId);
    });
    el.addEventListener("pointermove", e => {
      if (drag?.el !== el || drag.id !== e.pointerId) return;
      const p = point(e);
      const dx = p.x - drag.start.x, dy = p.y - drag.start.y;
      if (guides.hidden && Math.hypot(dx,dy) < 3) return;
      guides.hidden = false;
      dragged = true;
      move(dx,dy);
    });
    el.addEventListener("lostpointercapture", () => { if (drag?.el === el) finish(); });
    el.addEventListener("keydown", e => {
      const d = { ArrowLeft:[-16,0], ArrowRight:[16,0], ArrowUp:[0,-16], ArrowDown:[0,16] }[e.key];
      if (!d || drag || bar.inert) return;
      e.preventDefault();
      beginDrag(el);
      if (drag) { move(...d); finish(); }
    });
  }
  // The Subtitles page edits the same style. Take it over at once, unless the user is moving the blocks here.
  function restyle(e) {
    if (e.key !== "av.subtitleStyle.v2" || drag || !panel.hidden) return;
    Object.assign(style, readStyle({ w: area.w, h: area.h }));
    place();
  }
  window.addEventListener("storage", restyle);
  const observer = new ResizeObserver(place);
  for (const element of [group, panel, stage]) observer.observe(element);
  const heartbeat = isMock ? null : setInterval(sendLayout, 3000);
  return {
    show,
    update(next) {
      if (state?.session === next.session && state.phase === next.phase) {
        // Only the notice changed. An open dictionary keeps its frozen text.
        state = next;
        if (study) return;
        captions.reset();
        translations.reset();
        sub.textContent = "";
        box.textContent = state.notice_key ? t(state.notice_key) : "";
        place();
        return;
      }
      exitStudy();
      if (state?.session !== next.session) last = lastTranslation = 0;
      speech.stop();
      state = next;
      syncMute();
      const paused = state.phase === "paused";
      pause.hidden = state.phase === "error";
      pause.title = t(paused ? "cc_resume" : "cc_pause");
      pause.setAttribute("aria-label", pause.title);
      pause.replaceChildren(glyph(paused ? "play" : "pause"));
      captions.reset();
      translations.reset();
      sub.textContent = "";
      box.textContent = t(state.error_key || (state.kind === "tab" && state.phase === "starting" ? "cc_tab_wait" : "cc_" + state.phase));
      if (paused || state.error_key) clean(false);
      else place();
    },
    activity({ session, group }) {
      if (session !== revoked && session === state.session && state.phase === "listening") {
        captions.activity(group);
        translations.activity(group);
      }
    },
    translation({ session, segment, group, text }) {
      if (session === revoked || session !== state.session || state.phase !== "listening") return;
      if (state.show !== "both" || !Number.isSafeInteger(segment) || segment <= lastTranslation) return;
      lastTranslation = segment;
      translations.append(text, group);
      speak(segment);
    },
    cue({ session, segment, revision, group, text, fallback = false }) {
      if (session === revoked || session !== state.session || state.phase !== "listening") return;
      if (!Number.isSafeInteger(segment) || segment <= last || revision !== 1) return;
      last = segment;
      captions.append(text, group);
      if (state.show !== "both" && !fallback) speak(segment);
    },
    dispose() {
      disposed = true;
      exitStudy();
      speech.stop();
      captions.reset();
      translations.reset();
      document.removeEventListener('pointerdown', reveal, true);
      window.removeEventListener("storage", restyle);
      observer.disconnect();
      clearInterval(heartbeat);
    },
  };
}
