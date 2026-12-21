// Main window shell: shared state, navigation, theme, toasts.

import { invoke, bufferedEvents, isMock } from "./ipc.js";
import { t, setLanguage, getLanguage, errorText } from "./i18n.js";
import { h, icon } from "./dom.js";
import { isLong, startCountdown } from "./eta.js";
import { noticeHotkeys } from "./hotkey-notice.js";
import { setupCaptions } from "./captions/dialog.js";
import { homePage } from "./pages/home.js";
import { historyPage } from "./pages/history.js";
import { dictionaryPage } from "./pages/dictionary.js";
import { hotkeysPage } from "./pages/hotkeys.js";
import { settingsPage } from "./pages/settings.js";

import { usagePage } from "./pages/usage.js";
import { setupModels } from "./pages/setup.js";

const pages = {
  home: { render: homePage, icon: "home", label: "nav_home" },
  usage: { render: usagePage, icon: "usage", label: "nav_usage" },
  history: { render: historyPage, icon: "history", label: "nav_history" },
  dictionary: { render: dictionaryPage, icon: "book", label: "nav_dictionary" },
  hotkeys: { render: hotkeysPage, icon: "keyboard", label: "nav_hotkeys" },
  settings: { render: settingsPage, icon: "settings", label: "nav_settings" },
};

/** Shared app context handed to every page. */
export const app = {
  settings: /** @type {any} */ (null),
  status: /** @type {any} */ (null),
  /** Long-transcription countdown { text, progress } or null. */
  long: /** @type {{ text: string, progress: number|null } | null} */ (null),
  listeners: new Set(),
  /** Newer version found by the background check, e.g. "0.1.26", or null. */
  newVersion: /** @type {string|null} */ (null),
  /** True while the update downloads and the installer starts. */
  updating: false,
  checkUpdate,
  /**
   * Save a settings patch. Updates run one after another; pass a function to build the patch from
   * the latest settings (lists such as the dictionary). Returns the new settings, or null on
   * failure, after which the current page is rebuilt so no control shows an unsaved value.
   */
  update(patch) {
    const run = async () => {
      try {
        const body = typeof patch === "function" ? patch(app.settings) : patch;
        app.settings = await invoke("update_settings", { patch: body });
        return app.settings;
      } catch (e) {
        toastError(e);
        route(true);
        return null;
      }
    };
    const result = queue.then(run);
    queue = result.catch(() => {});
    return result;
  },
  /** Subscribe to app changes ("settings" | "status" | "state" | "dictation"); returns unsubscribe. */
  on(fn) { app.listeners.add(fn); return () => app.listeners.delete(fn); },
  emit(kind, data) { for (const fn of app.listeners) fn(kind, data); },
  go(route) { location.hash = "#" + route; },
  /** Download and install the found update; the app restarts when it succeeds. */
  async installUpdate() {
    if (app.updating) return;
    app.updating = true;
    app.emit("update");
    try { await invoke("install_update"); }
    catch (e) { toastError(e); }
    finally { app.updating = false; app.emit("update"); }
  },
  toast,
  toastError,
};

let current = { name: "", dispose: () => {} };
let queue = Promise.resolve();

async function start() {
  const events = bufferedEvents();
  events.on("settings_changed", ({ settings }) => {
    const prevLang = getLanguage();
    app.settings = settings;
    applyLook();
    if (getLanguage() !== prevLang) route(true);
    app.emit("settings", settings);
  });
  events.on("status_changed", ({ status }) => { app.status = status; renderState(); app.emit("status", status); });
  let stopCountdown = () => {};
  events.on("model_loading", ({ stage }) => {
    app.loading = stage;
    renderState();
    app.emit("state", app.status.state);
  });
  events.on("state_changed", (payload) => {
    const { state, error_key } = payload;
    if (state === "idle" || state === "error") app.loading = null;
    app.status = { ...app.status, state, locked: state === "recording" && Boolean(payload.locked) };
    stopCountdown();
    app.long = null;
    if (state === "transcribing" && isLong(payload)) {
      stopCountdown = startCountdown(payload, (tick) => {
        app.long = tick;
        renderState();
        app.emit("long", tick);
      });
    }
    renderState();
    if (error_key) toast(t(error_key), "error");
    app.emit("state", state);
  });
  // Downloads continue across routes. The setup dialog reports its own failures.
  events.on("model_failed", ({ error_key }) => {
    if (error_key !== "cancelled" && !document.querySelector(".model-setup[open]")) toast(t(error_key), "error");
  });
  events.on("history_expired", () => app.emit("history_expired"));
  events.on("dictation_done", ({ item }) => app.emit("dictation", item));
  events.on("notify", ({ level, key, params }) => toast(t(key, params), level));

  try {
    await events.ready();
    [app.settings, app.status] = await Promise.all([invoke("get_settings"), invoke("get_status")]);
  } catch (e) {
    events.dispose();
    document.getElementById("main").replaceChildren(
      h("p.empty", { role: "alert" }, t("boot_failed", { code: e?.code || String(e) })));
    return;
  }
  applyLook();
  events.flush();
  if (isMock) {
    const banner = document.getElementById("mock-banner");
    banner.textContent = t("mock_banner");
    banner.hidden = false;
  }

  window.addEventListener("hashchange", () => route());
  window.addEventListener("unhandledrejection", (e) => { e.preventDefault(); toastError(e.reason); });
  route();
  if (document.querySelector("[data-native-captions]") && (isMock || navigator.userAgent.includes("Windows"))) {
    setupCaptions(app).catch(toastError);
  }
  if (app.settings.setup_complete === false) setupModels(app).catch(app.toastError);
  setTimeout(backgroundCheck, UPDATE_FIRST_CHECK_MS);
  setInterval(backgroundCheck, UPDATE_CHECK_EVERY_MS);
}

const UPDATE_FIRST_CHECK_MS = 20_000;
const UPDATE_CHECK_EVERY_MS = 6 * 60 * 60 * 1000;

// Manual and scheduled checks share one request so an older reply cannot win.
let checking;
function checkUpdate() {
  if (!checking) {
    checking = invoke("check_update").then(r => {
      app.newVersion = r.available ? r.version : null;
      app.emit("updateChecked");
      app.emit("update");
    }).finally(() => { checking = null; });
  }
  return checking;
}

function backgroundCheck() {
  if (!app.updating) checkUpdate().catch(() => {});
}

function applyLook() {
  setLanguage(app.settings.ui_language);
  document.documentElement.dataset.theme = app.settings.theme || "system";
  renderNav();
  renderState();
}

function renderNav() {
  const nav = document.getElementById("nav");
  nav.setAttribute("aria-label", t("nav_settings"));
  nav.replaceChildren(...Object.entries(pages).map(([name, p]) =>
    h("a", { href: "#" + name, "data-page": name, "aria-label":t(p.label),title:t(p.label) }, icon(p.icon), h("span", null, t(p.label)))));
  markNav();
}

function markNav() {
  // Home shows the state in its own headline; the header repeats it only on other pages.
  document.getElementById("state-chip").classList.toggle("on-home", current.name === "home");
  for (const a of document.querySelectorAll("#nav a")) {
    if (a.dataset.page === current.name) a.setAttribute("aria-current", "page");
    else a.removeAttribute("aria-current");
  }
}

function renderState() {
  const s = app.status;
  const key = s.state === "idle" && !s.engine_ready ? "not_ready" : s.state;
  // Idle and ready says nothing: the header only speaks while something is happening.
  document.getElementById("state-chip").dataset.state = app.loading && key === "idle" ? "loading" : key;
  document.getElementById("state-text").textContent =
    t(app.loading ? "loading_" + app.loading : "state_" + key) + (app.long && (!app.loading || app.long.short) && s.state === "transcribing" ? " · " + (app.loading ? app.long.short : app.long.text) : "")
    + (!app.loading && s.state === "recording" && s.locked ? " · " + t("pill_locked") : "");
}

function route(force = false) {
  const [name, sub] = (location.hash.slice(1) || "home").split("/");
  if (name === "settings" && sub === "hotkey") {
    location.replace("#hotkeys");
    return;
  }
  const page = Object.hasOwn(pages, name) ? name : "home";
  if (page === current.name && !force && page !== "settings") {
    if (sub) document.getElementById(sub)?.scrollIntoView({ behavior: "smooth" });
    return;
  }
  current.dispose();
  const main = document.getElementById("main");
  const result = pages[page].render(app, sub);
  main.replaceChildren(result.el);
  current = { name: page, dispose: result.dispose || (() => {}) };
  markNav();
  if (sub && page !== "settings") requestAnimationFrame(() => document.getElementById(sub)?.scrollIntoView());
  else window.scrollTo(0, 0);
}

function toast(message, level = "info") {
  const el = h("div.toast", { class: level, role: level === "error" ? "alert" : "status" }, message);
  document.getElementById("toasts").append(el);
  setTimeout(() => el.remove(), level === "error" ? 6000 : 2600);
}

function toastError(e) {
  toast(errorText(e), "error");
}

noticeHotkeys(() => app.settings, () => toast(t("hotkey_in_app")));
start();
