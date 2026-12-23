// Floating indicator: recording waveform with Lock and Stop, transcribing dots, a short error flash.
// The window never takes focus: the backend keeps it non-focusable, and mousedown is cancelled
// here so a click on a button does not move focus away from the app that gets the text.

import { invoke, bufferedEvents, isMock, keyLabel } from "./ipc.js";
import { keyHint } from "./dom.js";
import { t, setLanguage } from "./i18n.js";
import { isLong, startCountdown } from "./eta.js";
import { createLevelShaper } from "./level.js";

const BAR_COUNT = 28;
const MARK_COUNT = 46;
// Cyan to violet, left to right: the backlight of the keyboard on the Hotkeys page.
const hue = (part) => `--hue:${Math.round(188 + 70 * part)}`;
const pill = document.getElementById("pill");
const label = document.getElementById("label");
const longText = document.getElementById("long-text");
// The wait is drawn as the recorded phrase filling up like in a player.
const longTrack = document.getElementById("long-track");
const marks = Array.from({ length: MARK_COUNT }, (_, i) => {
  const mark = longTrack.appendChild(document.createElement("i"));
  mark.style.cssText = `--tall:${Math.round(24 + 76 * Math.abs(Math.sin(i * .83) * Math.cos(i * .31 + .5)))}%;--at:${i};${hue(i / MARK_COUNT)}`;
  return mark;
});
const longTime = document.getElementById("long-time");
let stopCountdown = () => {};
const barsEl = document.getElementById("bars");
const bars = Array.from({ length: BAR_COUNT }, (_, i) => {
  const bar = barsEl.appendChild(document.createElement("i"));
  bar.style.cssText = hue(i / BAR_COUNT);
  return bar;
});
const levels = new Array(BAR_COUNT).fill(0);

const lockHint = document.getElementById("lock-hint");
const lockBtn = document.getElementById("lock");
const stopBtn = document.getElementById("stop");
const shaper = createLevelShaper();
let locked = false;
let hotkeyMode = "ptt";
let pillMode = "on_demand";
let state = "idle";
let lastPayload = {};
let errorTimer = 0;
const loadingText = document.createElement("span");
loadingText.className = "loading-text";
let stage = null;
let translateKey = null;
let noticeTimer = 0;
const noticeTarget = document.getElementById("notice-target");
const noticeTone = document.getElementById("notice-tone");
const errMark = document.getElementById("err-mark");
const errText = document.getElementById("err-text");
const doneText = document.getElementById("done-text");
/** Translate errors the user can act on; shown as text, not just the red icon. */
const INFO_ERRORS = new Set(["select_text_first", "translate_same_language",
  "editor_missing", "local_edit_failed", "cloud_edit_failed", "no_speech", "microphone_silent"]);

/** The translate target or tone changed: show the new label (e.g. "RU · Chat") for 1.2 s. */
async function onTranslate(s) {
  const tr = s.translate;
  const tone = tr?.style === "raw" && tr.model === "@preset/gpt-luna" ? "chat" : tr?.style;
  const key = tr ? tr.target + "|" + tone : null;
  const changed = translateKey !== null && key !== translateKey;
  translateKey = key;
  if (!changed || state !== "idle") return;
  const status = await invoke("get_status").catch(() => null);
  if (!status?.translate_label) return;
  const [target, ...style] = status.translate_label.split(" · ");
  noticeTarget.textContent = target;
  noticeTone.textContent = style.join(" · ");
  label.textContent = status.translate_label;
  pill.dataset.state = "notice";
  clearTimeout(noticeTimer);
  noticeTimer = setTimeout(() => { if (state === "idle") show("idle"); }, 1200);
}

function showLoading(next) {
  stage = next;
  pill.toggleAttribute("data-loading", !!stage);
  if (!stage) { loadingText.remove(); return; }
  loadingText.textContent = t("loading_" + stage);
  (state === "recording" ? barsEl.parentElement : pill).append(loadingText);
}

/** What is being done, in the user's words: "Translating · EN", the name of a text action, "Cleaning up". */
function workName({ activity, translate_label, action_label }) {
  if (activity === "translate") return [t("pill_translating"), (translate_label || "").split(" · ")[0]].filter(Boolean).join(" · ");
  if (activity === "action") return action_label || t("pill_working");
  return t(activity === "cleanup" ? "pill_cleaning" : "state_transcribing");
}

/** The end of an action with a text: the change happens in another window and is easy to miss. */
function showDone({ key, hold_ms }) {
  if (state !== "idle") return;
  doneText.textContent = label.textContent = t("pill_" + key);
  pill.dataset.state = "done";
  clearTimeout(noticeTimer);
  noticeTimer = setTimeout(() => { if (state === "idle") show("idle"); }, hold_ms);
}

function show(next, payload = {}) {
  if (next !== "recording" || state !== "recording") shaper.reset();
  state = next;
  showLoading(next === "idle" || next === "error" ? null : stage);
  lastPayload = payload;
  setLocked(next === "recording" && Boolean(payload.locked));
  clearTimeout(errorTimer);
  stopCountdown();
  if (next === "transcribing" && isLong(payload)) {
    pill.dataset.state = "long";
    longText.textContent = workName(payload);
    // Read out once: a reader must not repeat every second.
    label.textContent = workName(payload);
    stopCountdown = startCountdown(payload, ({ short, progress, late }) => {
      longText.textContent = late ? t("long_wait") : workName(payload);
      longTime.textContent = short.replace(/^≈\s*/, "");
      marks.forEach((mark, i) => mark.classList.toggle("on", progress !== null && i / MARK_COUNT < progress));
      longTrack.classList.toggle("indeterminate", progress === null);
    });
    return;
  }
  let view = next;
  let spoken = t("state_" + next);
  if (next === "idle") view = pillMode === "always" ? "idle" : "hidden";
  pill.style.removeProperty("--w");
  pill.removeAttribute("data-msg");
  pill.removeAttribute("data-info");
  if (next === "error") {
    const key = "pill_err_" + payload.error_key;
    const msg = payload.error_key && t(key) !== key ? t(key) : "";
    errText.textContent = msg;
    pill.toggleAttribute("data-msg", !!msg);
    const info = INFO_ERRORS.has(payload.error_key);
    pill.toggleAttribute("data-info", info);
    errMark.textContent = info ? "i" : "!";
    if (msg) spoken = msg;
    // The backend returns to idle after hold_ms; this is only a fallback.
    errorTimer = setTimeout(() => show("idle"), (payload.hold_ms || 1800) + 400);
  }
  if (next !== "recording") levels.fill(0);
  pill.dataset.state = view;
  // An error is as wide as its message, up to the width of the window.
  if (view === "error" && errText.textContent) pill.style.setProperty("--w", Math.min(212, Math.ceil(errText.scrollWidth) + 58) + "px");
  label.textContent = view === "hidden" ? "" : spoken + (locked ? ", " + t("pill_locked") : "");
}

function setLocked(on) {
  locked = on;
  pill.toggleAttribute("data-locked", on);
  lockBtn.setAttribute("aria-pressed", String(on));
  const lockLabel = on ? t("pill_locked") : lockHint.textContent;
  lockBtn.setAttribute("aria-label", lockLabel);
  lockBtn.title = lockLabel;
}

function labelButtons(hotkey) {
  hotkeyMode = hotkey.mode;
  lockHint.replaceChildren(...keyHint(t("pill_lock_hint"), keyLabel(hotkey.lock_key)));
  pill.dataset.mode = hotkeyMode;
  stopBtn.setAttribute("aria-label", t("pill_stop"));
  stopBtn.title = t("pill_stop");
  setLocked(locked);
}

// Never let a click move focus into the pill.
for (const btn of [lockBtn, stopBtn]) btn.addEventListener("mousedown", (e) => e.preventDefault());
lockBtn.addEventListener("click", () => {
  if (locked || state !== "recording") return;
  setLocked(true); // optimistic; the backend confirms with state_changed { locked: true }
  invoke("lock_dictation").catch(() => setLocked(false));
});
stopBtn.addEventListener("click", () => { if (state === "recording") invoke("stop_dictation").catch(() => {}); });

function onLevel(level) {
  if (state !== "recording") return;
  levels.shift();
  levels.push(shaper.next(level));
  // Newest sample in the middle, older ones spread to both sides: a symmetric, calm waveform.
  const half = BAR_COUNT / 2;
  bars.forEach((bar, i) => {
    const age = Math.abs(i - half + 0.5);
    const v = levels[BAR_COUNT - 1 - Math.floor(age * 1.6)] ?? 0;
    const falloff = 1 - (age / (half + 2)) ** 2 * 0.72;
    bar.style.transform = `scaleY(${Math.max(0.09, v * falloff)})`;
  });
}

async function start() {
  const events = bufferedEvents();
  events.on("model_loading", ({ stage }) => showLoading(stage));
  events.on("state_changed", (payload) => show(payload.state, payload));
  events.on("pill_done", showDone);
  events.on("mic_level", ({ level }) => onLevel(level));
  events.on("settings_changed", ({ settings: s }) => {
    onTranslate(s);
    setLanguage(s.ui_language);
    pillMode = s.pill_mode;
    labelButtons(s.hotkey);
    if (state === "transcribing" && isLong(lastPayload)) {
      // The running timer reads the new language on its next tick.
      longText.textContent = workName(lastPayload);
      showLoading(stage);
    } else {
      show(state, lastPayload);
    }
  });

  await events.ready();
  const [settings, status] = await Promise.all([invoke("get_settings"), invoke("get_status")]);
  setLanguage(settings.ui_language);
  pillMode = settings.pill_mode;
  labelButtons(settings.hotkey);
  onTranslate(settings);
  show(status.state, { locked: status.locked });
  events.flush();

  if (isMock) {
    document.body.classList.add("preview");
    if (new URLSearchParams(location.search).has("demo")) demo();
  }
}

/** Mock only: cycle through the states so the pill can be checked without a backend. */
function demo() {
  if (new URLSearchParams(location.search).get("demo") === "translate") {
    // Show each view directly: translating, a too-long error, translating, a hint.
    const views = [
      ["transcribing", { activity: "translate", translate_label: "EN · Chat", eta_ms: 2000 }, 2200],
      ["error", { error_key: "translate_too_long", hold_ms: 3500 }, 3500],
      ["transcribing", { activity: "action", action_label: "Prompt", eta_ms: 9000 }, 2200],
      ["transcribing", { activity: "cleanup", eta_ms: null }, 2200],
      ["error", { error_key: "select_text_first", hold_ms: 3500 }, 3500],
      ["error", { error_key: "request_rejected", hold_ms: 1800 }, 1800],
    ];
    let i = 0;
    const next = () => { const [st, p, wait] = views[i++ % views.length]; show(st, p); setTimeout(next, wait); };
    next();
    return;
  }
  const long = new URLSearchParams(location.search).get("demo") === "long";
  const steps = long
    ? [["start_dictation", 9000], ["stop_dictation", 6500], [null, 900]]
    : new URLSearchParams(location.search).get("demo") === "rec"
      ? [["start_dictation", 600000]]
      : [["start_dictation", 2600], ["stop_dictation", 1400], [null, 900]];
  let i = 0;
  const next = () => {
    const [cmd, wait] = steps[i++ % steps.length];
    if (cmd) invoke(cmd);
    setTimeout(next, wait);
  };
  next();
}

start();
