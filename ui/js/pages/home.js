// Home: the shortcut as real keys, readiness, spoken-word totals, recent activity with a filter by action.

import { invoke, listen, keyLabel } from "../ipc.js";
import { t, getLanguage } from "../i18n.js";
import { h, icon, iconButton, segmented } from "../dom.js";
import { keyId } from "../hotkey-notice.js";
import { drawKeys } from "../keys3d.js";
import { sound, warm } from "../sound.js";
import { createLevelShaper } from "../level.js";
import { dictationList, FILTERS } from "./list.js";

const FILTER_KEY = "av.recent.filter";
const BARS = 82;

// An engraving at rest. While the microphone is open every bar follows the voice.
function signal() {
  const bars = Array.from({ length: BARS }, (_, i) => {
    const x = i / (BARS - 1);
    const peak = (center) => Math.exp(-(((x - center) / .064) ** 2));
    const trace = .09 + .5 * peak(.22) + .36 * peak(.35) + .64 * peak(.88);
    return h("i", { style: `--height:${(5 + 90 * trace * (.7 + .28 * Math.sin(i * 1.3))).toFixed(1)}%` });
  });
  const el = h("div.signal", { "aria-hidden": "true" }, bars);
  const shaper = createLevelShaper();
  let levels = new Array(BARS).fill(0);
  return {
    el,
    rest() { shaper.reset(); levels = levels.fill(0); for (const bar of bars) bar.style.transform = ""; },
    level(value) {
      levels.pop();
      levels.unshift(shaper.next(value));
      // The voice starts under the keys and runs to the left.
      bars.forEach((bar, i) => { bar.style.transform = `scaleY(${(.5 + 1.5 * levels[Math.min(BARS - 1, Math.floor(Math.abs(i - BARS * .72) * .7))]).toFixed(2)})`; });
    },
  };
}

export function homePage(app) {
  warm("keyboard");
  const title = h("span", { role: "status" });
  const change = iconButton("edit", t("home_change_key"), () => app.go("hotkeys"), ".edit");
  const sub = h("p");
  const tips = h("div.tips");
  const wave = signal();
  const keys = h("div.keyboard", { "aria-hidden": "true" });
  const panel = h("section.dictate", { "aria-label": t("dictation_group"), "data-state": "idle" },
    h("div.guide", null, h("h2", null, title, change), sub, tips), wave.el, keys);

  const longBar = h("i");
  const longTime = h("span.long-time");
  const longLabel = h("p", null, t("long_wait_text"));
  const longLine = h("div.long", { role: "status" },
    h("div.long-text", null, longLabel, longTime),
    h("div.progress.wide", null, longBar));
  const updateText = h("p");
  const install = h("button.btn.small.primary", { type: "button", onclick: () => app.installUpdate() });
  const update = h("div.notice.info", { role: "status" }, icon("download"), updateText, install);
  const problem = h("p");
  const fix = h("button.btn.small.primary", { type: "button", onclick: () => app.go("settings/engine") });
  const warning = h("div.notice", { role: "alert" }, icon("alert"), problem, fix);
  const totals = h("section.totals", { "aria-label": t("stat_total") });
  const recentList = h("div");

  let drawn = "";
  const down = new Set(); // keys held on the real keyboard or with the mouse
  function press() {
    // A recording holds the whole shortcut down, wherever it was started.
    const all = app.status.state === "recording";
    for (const key of keys.querySelectorAll(".key3")) key.classList.toggle("down", all || down.has(key.dataset.key));
  }
  function renderPanel() {
    const s = app.status;
    const { hotkey } = app.settings;
    const ptt = hotkey.mode === "ptt";
    const locked = s.state === "recording" && s.locked;
    const combo = hotkey.keys.join();
    if (combo !== drawn) {
      drawn = combo;
      down.clear();
      keys.replaceChildren(drawKeys(hotkey.keys));
    }
    const busy = s.state === "recording" ? (locked ? "locked" : "recording") : s.state === "transcribing" ? "transcribing" : "idle";
    if (busy !== panel.dataset.state) {
      panel.dataset.state = busy;
      if (!["recording", "locked"].includes(busy)) wave.rest();
    }
    const loading = app.loading && !app.long;
    title.textContent = busy !== "idle" ? (locked ? t("pill_locked") : loading ? t("loading_" + app.loading) : t("state_" + s.state))
      : loading ? t("loading_" + app.loading) : s.state === "error" ? t("state_error") : t(ptt ? "home_title_hold" : "home_title_toggle", { key: s.hotkey_label });
    sub.textContent = t(locked ? "home_sub_locked" : ptt ? "home_sub_hold" : "home_sub_toggle");
    tips.replaceChildren(...[
      ptt && h("span.lock", null, h("kbd", null, keyLabel(hotkey.lock_key)), " ", t("home_lock_short")),
      h("span", null, h("kbd", null, "Esc"), " ", t("cancel")),
    ].filter(Boolean));
    press();
  }

  function renderNotices() {
    const s = app.status;
    longLabel.textContent = t(app.loading ? "loading_" + app.loading : "long_wait_text");
    longLine.hidden = !app.long || s.state !== "transcribing";
    update.hidden = !app.newVersion;
    if (app.newVersion) {
      updateText.textContent = t("update_ready", { v: app.newVersion });
      install.disabled = app.updating;
      install.textContent = t(app.updating ? "update_downloading" : "install_update");
    }
    warning.hidden = s.engine_ready;
    if (!s.engine_ready) {
      problem.textContent = t(s.not_ready_key);
      fix.hidden = s.not_ready_key === "model_checking";
      fix.textContent = t(s.engine === "local" ? "fix_model" : "fix_key");
    }
  }
  function render() { renderPanel(); renderNotices(); }

  async function renderTotals() {
    const st = await invoke("get_stats");
    const lang = getLanguage();
    totals.replaceChildren(...[[st.words_today, "stat_today"], [st.words_week, "stat_week"], [st.words_total, "stat_total"]]
      .map(([value, label]) => h("div", null, h("strong", null, value.toLocaleString(lang)), h("span", null, t(label)))));
  }

  let filter = localStorage.getItem(FILTER_KEY) in FILTERS ? localStorage.getItem(FILTER_KEY) : "all";
  let recentRequest = 0;
  async function renderRecent() {
    const request = ++recentRequest;
    // Home displays five rows. Only action filters need to search the wider history.
    const all = await invoke("get_history", { limit: filter === "all" ? 5 : 500 });
    if (request !== recentRequest) return;
    const items = all.filter(FILTERS[filter]).slice(0, 5);
    recentList.replaceChildren(items.length
      ? dictationList(app, items, { onDelete: refresh })
      : h("p.empty", null, t(all.length ? "filter_empty" : "recent_empty")));
  }
  const tabs = segmented(Object.keys(FILTERS).map((value) => ({ value, label: t("filter_" + value) })), filter,
    (value) => { filter = value; localStorage.setItem(FILTER_KEY, value); renderRecent(); }, t("filter_label"));

  function refresh() { renderTotals(); renderRecent(); }

  function renderLong(tick) {
    longTime.textContent = tick.text;
    longBar.style.transform = `scaleX(${tick.progress ?? 0})`;
    longBar.parentElement.classList.toggle("indeterminate", tick.progress === null);
    if (longLine.hidden) render();
  }

  // The drawn keys answer to the mouse and to the real ones. They only play: recording starts from another program.
  const events = new AbortController();
  const options = { signal: events.signal, capture: true };
  keys.addEventListener("pointerdown", (e) => {
    const key = e.target.closest(".key3");
    if (!key || e.button !== 0) return;
    e.preventDefault();
    keys.setPointerCapture(e.pointerId);
    down.add(key.dataset.key);
    sound.key(key.dataset.key);
    press();
    const release = () => {
      if (!down.delete(key.dataset.key)) return;
      sound.keyUp(key.dataset.key);
      press();
    };
    for (const type of ["pointerup", "pointercancel", "lostpointercapture"]) keys.addEventListener(type, release, { once: true, signal: events.signal });
  }, { signal: events.signal });
  window.addEventListener("keydown", (e) => {
    const id = keyId(e.code);
    if (e.repeat || down.has(id) || !app.settings.hotkey.keys.includes(id) || e.target.closest?.("input,textarea,dialog")) return;
    down.add(id);
    sound.key(id);
    press();
  }, options);
  window.addEventListener("keyup", (e) => {
    const id = keyId(e.code);
    if (!down.delete(id)) return;
    sound.keyUp(id);
    press();
  }, options);
  window.addEventListener("blur", () => { down.clear(); press(); }, { signal: events.signal });

  render();
  if (app.long) renderLong(app.long);
  refresh();

  const off = app.on((kind) => {
    if (["status", "state", "settings", "update"].includes(kind)) render();
    if (kind === "dictation") refresh();
    if (kind === "long") renderLong(app.long);
  });
  const level = listen("mic_level", ({ level: value }) => { if (app.status.state === "recording") wave.level(value); });

  const el = h("div.page.home", null,
    h("div.page-head", null, h("h1", null, t("nav_home"))),
    panel, longLine, update, warning, totals,
    h("section.recent", null,
      h("div.box-head", null,
        h("h2", null, t("recent_title")),
        h("button.link-btn", { type: "button", onclick: () => app.go("history") }, t("recent_all"))),
      h("div.filter-row", null, tabs),
      recentList));

  return { el, dispose() { off(); events.abort(); level.then((stop) => stop()); } };
}
