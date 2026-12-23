// Main window shell: shared state, navigation, theme, toasts.

import { invoke, bufferedEvents, isMock } from "./ipc.js";
import { t, setLanguage, getLanguage, errorText } from "./i18n.js";
import { h, icon } from "./dom.js";
import { isLongRecording, startCountdown } from "./eta.js";
import { noticeHotkeys } from "./hotkey-notice.js";
import { homePage } from "./pages/home.js";
import { historyPage } from "./pages/history.js";
import { dictionaryPage } from "./pages/dictionary.js";
import { hotkeysPage } from "./pages/hotkeys.js";
import { settingsPage } from "./pages/settings.js";

import { subtitlesPage, watchCaptions } from "./pages/subtitles.js";
import { usagePage } from "./pages/usage.js";
import { renderHardware } from "./hardware.js";
import { sound, warm } from "./sound.js";
import { labelTitlebar } from "./titlebar.js";
import { startWinter } from "./winter.js";
import { setupModels } from "./pages/setup.js";

// Capture needs Windows. The browser preview shows the page everywhere.
const captionsSupported = isMock || navigator.userAgent.includes("Windows");
const pages = {
  home: { render: homePage, icon: "home", label: "nav_home" },
  usage: { render: usagePage, icon: "usage", label: "nav_usage" },
  ...(captionsSupported ? { subtitles: { render: subtitlesPage, icon: "captions", label: "cc_title" } } : {}),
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
  /** Subscribe to app changes ("settings" | "status" | "state" | "dictation" | "menu"); returns unsubscribe. */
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
let lastPage = "home"; // where Back in Settings returns to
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
    if (state === "transcribing" && isLongRecording(payload)) {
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
  document.addEventListener("change", (e) => { if (e.target.closest(".switch")) sound.play("switch"); });
  // Subscribe before the page is drawn: a capture can already be running when the window opens.
  if (captionsSupported) await watchCaptions(app).catch(toastError);
  route();
  startWinter();
  warm("ui");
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
  labelTitlebar();
  renderNav();
  renderState();
}

const nav = document.getElementById("nav");
function renderNav() {
  nav.setAttribute("aria-label", t("main_navigation"));
  // The tray opens the captions by clicking #open-captions.
  nav.replaceChildren(...Object.entries(pages).map(([name, p]) =>
    h("a", { href: "#" + name, "data-page": name, id: name === "subtitles" ? "open-captions" : null, "aria-label":t(p.label),title:t(p.label) }, icon(p.icon), h("span", null, t(p.label)))));
  markNav();
}
nav.addEventListener("click", (e) => {
  const link = e.target.closest("a");
  if (link) app.emit("menu", link.dataset.page);
});

function markNav() {
  // Home shows the state in its own headline; the sidebar repeats it only on other pages.
  document.getElementById("state-chip").classList.toggle("on-home", current.name === "home");
  for (const a of nav.querySelectorAll("a")) {
    if (a.dataset.page === current.name) a.setAttribute("aria-current", "page");
    else a.removeAttribute("aria-current");
  }
}

function renderState() {
  const s = app.status;
  renderHardware(document.getElementById("hardware"), app);
  const key = s.state === "idle" && !s.engine_ready ? "not_ready" : s.state;
  // Idle and ready says nothing: the sidebar only speaks while something is happening.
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
  const result = pages[page].render(app, sub);
  document.getElementById("heading").replaceChildren(result.el.querySelector(".page-head"));
  // Settings put their categories in the place of the main menu.
  if (page !== "settings") lastPage = page;
  // The menu itself stays in the document: the tray looks for #open-captions in it.
  nav.hidden = !!result.nav;
  document.getElementById("nav-slot").replaceChildren(nav, ...(result.nav
    ? [h("a.back", { href: "#" + lastPage }, icon("arrow"), t("cc_back")), result.nav] : []));
  document.body.dataset.page = page;
  document.getElementById("view").replaceChildren(result.el);
  current = { name: page, dispose: result.dispose || (() => {}) };
  markNav();
  if (sub && page !== "settings") requestAnimationFrame(() => document.getElementById(sub)?.scrollIntoView());
  // With the frame drawn by the page the body scrolls, otherwise the document does.
  else { window.scrollTo(0, 0); document.body.scrollTop = 0; }
}

function toast(message, level = "info") {
  const el = h("div.toast", { class: level, role: level === "error" ? "alert" : "status" }, message);
  document.getElementById("toasts").append(el);
  setTimeout(() => el.remove(), level === "error" ? 6000 : 2600);
}

function toastError(e) {
  toast(errorText(e), "error");
}

// On Hotkeys the keys are there to be tried, and the page shows what they do.
noticeHotkeys(() => app.settings, () => { if (current.name !== "hotkeys") toast(t("hotkey_in_app")); });
start();
