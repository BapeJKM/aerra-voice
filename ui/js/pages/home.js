// Home: how to dictate, readiness, spoken-word stats, recent activity with a filter by action.

import { invoke, keyLabel } from "../ipc.js";
import { t, getLanguage, modelName } from "../i18n.js";
import { h, icon, keyHint, segmented } from "../dom.js";
import { dictationList, FILTERS } from "./list.js";

const FILTER_KEY = "av.recent.filter";

export function homePage(app) {
  const hero = h("section.box.hero");
  const longBar = h("i");
  const longTime = h("span.long-time");
  const longLabel = h("p", null, t("long_wait_text"));
  const longLine = h("div.long", { role: "status" },
    h("div.long-text", null, longLabel, longTime),
    h("div.progress.wide", null, longBar));
  const stats = h("section.box.stats");
  const recentList = h("div");

  function renderHero() {
    const s = app.status;
    const cfg = app.settings;
    const ptt = cfg.hotkey.mode === "ptt";
    const locked = s.state === "recording" && s.locked;
    const prompt = locked ? "home_locked" : ptt ? "home_ptt" : "home_toggle";
    const hint = ptt && !locked
      ? keyHint(t("home_lock_hint"), keyLabel(cfg.hotkey.lock_key))
      : locked ? keyHint(t("unlock_hint"), keyLabel(cfg.hotkey.lock_key)) : t("home_cancel");
    const stateKey = s.state === "idle" && !s.engine_ready ? "not_ready" : s.state;

    longLabel.textContent = t(app.loading ? "loading_" + app.loading : "long_wait_text");
    hero.dataset.state = stateKey;
    // Ready needs no badge: the instruction itself is the headline. Other states lead with a
    // voice level (listening, transcribing, loading) or the alert icon, never a colored dot.
    const ready = stateKey === "idle" && !app.loading;
    const alert = stateKey === "error" || stateKey === "not_ready";
    hero.replaceChildren(...[
      h("div", null,
        ready
          ? h("p.hero-title.cta", null, keyHint(t(prompt), s.hotkey_label))
          : h("p.hero-title", null, alert ? icon("alert") : wave(),
            t(app.loading && !app.long ? "loading_" + app.loading : "state_" + stateKey)),
        ready ? null : h("p.hero-text", null, keyHint(t(prompt), s.hotkey_label)),
        h("p.hero-sub", null, hint, " ",
          h("button.link-btn", { type: "button", onclick: () => app.go("hotkeys") }, t("home_change_key")))),
      h("div.hero-meta", null,
        h("span.meta-tag", null, icon(s.engine === "local" ? "chip" : "cloud"),
          h("span", null, t("engine_" + s.engine) + " · " + (s.engine === "local" ? modelName(cfg.local_model) : cfg.cloud_model.split("/").pop()))),
        s.engine === "local" && s.gpu.name
          ? h("span.meta-tag", { title: s.gpu.name }, h("span", null, s.gpu.name.replace(/^NVIDIA GeForce /, ""))) : null),
      app.long && s.state === "transcribing" ? longLine : null,
      app.newVersion ? h("div.notice.info", { role: "status" },
        icon("download"),
        h("p", null, t("update_ready", { v: app.newVersion })),
        h("button.btn.small.primary", { type: "button", disabled: app.updating, onclick: () => app.installUpdate() },
          t(app.updating ? "update_downloading" : "install_update"))) : null,
      s.engine_ready ? null : h("div.notice", { role: "alert" },
        icon("alert"),
        h("p", null, t(s.not_ready_key)),
        s.not_ready_key === "model_checking" ? null :
          h("button.btn.small.primary", { type: "button", onclick: () => app.go("settings/engine") },
            t(s.engine === "local" ? "fix_model" : "fix_key"))),
    ].filter(Boolean));
  }

  function wave() {
    return h("span.wave", { "aria-hidden": "true" }, h("i"), h("i"), h("i"), h("i"));
  }

  async function renderStats() {
    const st = await invoke("get_stats");
    const lang = getLanguage();
    const stat = (value, label) => h("div.stat", null,
      h("div.stat-value", null, value.toLocaleString(lang)), h("div.stat-label", null, label));
    stats.replaceChildren(
      stat(st.words_today, t("stat_today")),
      stat(st.words_week, t("stat_week")),
      stat(st.words_total, t("stat_total")));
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

  function refresh() { renderStats(); renderRecent(); }

  function renderLong(tick) {
    longTime.textContent = tick.text;
    longBar.style.transform = `scaleX(${tick.progress ?? 0})`;
    longBar.parentElement.classList.toggle("indeterminate", tick.progress === null);
    if (!longLine.isConnected) renderHero();
  }

  renderHero();
  if (app.long) renderLong(app.long);
  refresh();

  const off = app.on((kind) => {
    if (kind === "status" || kind === "state" || kind === "settings" || kind === "update") renderHero();
    if (kind === "dictation") refresh();
    if (kind === "long") renderLong(app.long);
  });

  const el = h("div.page", null,
    hero,
    stats,
    h("section.box", null,
      h("div.box-head", null,
        h("h2", null, t("recent_title")),
        h("button.link-btn", { type: "button", onclick: () => app.go("history") }, t("recent_all"))),
      h("div.filter-row", null, tabs),
      recentList));

  return { el, dispose: off };
}
