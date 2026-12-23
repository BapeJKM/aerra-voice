// Settings routes mount only the selected category or model page.

import { invoke, listen, bufferedEvents, keyLabel } from "../ipc.js";
import { t, getLanguage, errorText, modelName, modelNote } from "../i18n.js";
import { h, icon, iconButton, switchInput, segmented, formatBytes } from "../dom.js";
import { look } from "../look.js";
import { season } from "../winter.js";
import { recommendedModel, editorModel } from "./setup.js";
import { strain } from "../model-fit.js";
import { picker } from "../picker.js";
import { openGlossary } from "../glossary.js";
import { TONES, translationTone, routerId, TRANSLATE_MODELS, DEFAULT_TRANSLATE_MODEL, modelPicker, translationPicker, translatorId, builtInVoice } from "../translate-models.js";

const WHISPER_LANGS = "en ru uk af am ar as az ba be bg bn bo br bs ca cs cy da de el es et eu fa fi fo fr gl gu ha haw he hi hr ht hu hy id is it ja jw ka kk km kn ko la lb ln lo lt lv mg mi mk ml mn mr ms mt my ne nl nn no oc pa pl ps pt ro sa sd si sk sl sn so sq sr su sv sw ta te tg th tk tl tr tt ur uz vi yi yo yue zh".split(" ");
const PRIORITY_LANGS = 3;


const CATEGORIES = {
  engine: "s_models", language: "s_language", microphone: "s_mic", cleanup: "s_cleanup",
  text: "s_text", translate: "s_translate", behavior: "s_behavior", privacy: "s_privacy", about: "s_about",
};
const MODEL_PAGES = {
  engine: "s_engine", editor: "s_cleanup", translation: "s_translate", speech: "s_speech", keys: "s_api_key",
};

const CATEGORY_ICONS = { engine: "chip", language: "globe", microphone: "mic", cleanup: "edit",
  text: "keyboard", translate: "swap", behavior: "settings", privacy: "shield", about: "info" };

/** A labelled settings row. */
function row(title, hint, ...controls) {
  return h("div.row", null,
    h("div.row-label", null, h("div.row-title", null, title), hint ? h("div.row-hint", null, hint) : null),
    h("div.row-control", null, controls));
}

export function settingsPage(app, sub) {
  aboutResult = null;
  const active = Object.hasOwn(CATEGORIES, sub) || Object.hasOwn(MODEL_PAGES, sub) ? sub : "engine";
  const models = Object.hasOwn(MODEL_PAGES, active);
  const category = models ? "engine" : active;
  const box = h("div.box");
  const cleanups = [];
  let previous = app.settings;
  const render = () => {
    for (const dispose of cleanups.splice(0)) dispose();
    switch (active) {
      case "engine": return renderEngine(app, box, cleanups);
      case "editor": return renderEditor(app, box, cleanups);
      case "translation": return renderTranslationModels(app, box, cleanups);
      case "speech": return box.replaceChildren(...readAloudRows(app.settings.translate,
        translate => app.update({ translate }), app));
      case "keys": return box.replaceChildren(keyRow(app, "openrouter"));
      case "language": return renderLanguage(app, box);
      case "microphone": return renderMic(app, box, cleanups);
      case "translate": return renderTranslate(app, box);
      case "cleanup": return renderCleanup(app, box);
      case "text": return renderText(app, box);
      case "behavior": return renderBehavior(app, box);
      case "privacy": return renderPrivacy(app, box, cleanups);
      case "about": return renderAbout(app, box);
    }
  };
  render();

  const links = (items, selected, icons) => Object.entries(items).map(([id, label]) => h("a", {
    href: "#settings/" + id, "data-section": id, title: t(label),
    ...(id === selected ? { class: "current", "aria-current": "page" } : {}),
  }, ...(icons ? [icon(icons[id]), h("span", null, t(label))] : [t(label)])));
  // The shell shows these in the sidebar while Settings are open.
  const nav = h("nav.toc", { "aria-label": t("nav_settings") }, links(CATEGORIES, category, CATEGORY_ICONS));
  const section = h("section.section", { id: active, "aria-label": t(CATEGORIES[category]) },
    models ? h("nav.model-pages", { "aria-label": t("s_models") }, links(MODEL_PAGES, active)) : null,
    box);
  const el = h("div.page.settings-page", null,
    h("div.page-head", null, h("h1", null, t("nav_settings"), h("span.crumb", null, t(CATEGORIES[category])))),
    h("div.settings", null, h("div.sections", null, section)));

  const off = app.on((kind) => {
    if (kind === "updateChecked") { aboutResult = null; return; }
    if (kind === "update" && active === "about") return render();
    if (kind === "status" && active === "engine") return box.querySelector(".device-row")?.syncDevice();
    if (kind !== "settings") return;
    const before = previous;
    const next = app.settings;
    previous = next;
    const changed = (...keys) => keys.some(key => JSON.stringify(before[key]) !== JSON.stringify(next[key]));
    const translated = (...keys) => keys.some(key =>
      JSON.stringify(before.translate[key]) !== JSON.stringify(next.translate[key]));
    // Keep controls mounted during device changes, downloads and unrelated updates.
    switch (active) {
      case "engine":
        if (changed("engine", "local_model", "cloud_model")) render();
        else box.querySelector(".device-row")?.syncDevice();
        break;
      case "translation":
        if (translated("model", "reasoning", "offline_model", "quick_engine", "local_model") || changed("local_model")) render();
        else box.querySelector(".device-row")?.syncDevice();
        break;
      case "editor": if (changed("ai_cleanup", "editor_device")) render(); break;
      case "cleanup": if (changed("ai_cleanup", "basic_cleanup")) render(); break;
      case "privacy":
        if (changed("save_history", "use_dictionary", "cloud_dictionary") ||
            translated("cloud_glossary", "cache_parts", "glossary")) render();
        break;
      case "language": if (changed("language", "ui_language")) render(); break;
      case "microphone": if (changed("microphone")) render(); break;
      case "translate": if (changed("translate")) render(); break;
      case "speech": if (translated("speech_model", "speech_voice", "speech_format", "default_voice")) render(); break;
      case "text":
        if (changed("engine", "ai_cleanup", "output_mode") || translated("layout_fix", "layout_exclusions")) render();
        break;
    }
  });
  return { el, nav, dispose() {
    off();
    for (const dispose of cleanups.splice(0)) dispose();
  } };
}

// --- Engine -----------------------------------------------------------------------------------

function routerModel(app, editing) {
  const title = t(editing ? "ai_quality" : "s_cloud_model");
  const hint = h("a.settings-link", { href: "#settings/keys" }, t("s_api_key"));
  const current = () => editing ? app.settings.ai_cleanup.model : app.settings.cloud_model;
  const update = id => app.update(editing ? {ai_cleanup:{model:id}} : {cloud_model:id});
  const select = modelPicker({
    label:title, value:current(), valid:routerId, onChange:update,
    command:editing ? "list_cleanup_models" : "list_cloud_models",
    map:m => ({
      value:m.id, label:m.name,
      hint:[m.latency_ms ? t("latency",{s:(m.latency_ms/1000).toLocaleString(getLanguage(),{maximumFractionDigits:1})}) : null, m.price_label].filter(Boolean).join(" · ") || null,
    }),
  });
  select.load();
  return row(title, hint, h("div.router-model", null, select.el));
}

// Keep the list, open controls and scroll anchor mounted when the device changes.
// The grid measures the longest localized description at the actual window width.
function deviceRow(app, offline) {
  const title = t(offline ? (app.settings.translate.local_model ? "tr_device" : "voice_device") : "s_device");
  const values = ["auto", "cpu", "gpu"];
  const selected = () => (offline ? app.settings.translate.offline_device : app.settings.device) ?? "auto";
  let pending = 0;
  const choices = segmented(values.map(value => ({
    value, label:value === "auto" ? t("device_auto") : value.toUpperCase(),
  })), selected(), async value => {
    pending++;
    try {
      return await app.update(offline ? {translate:{offline_device:value}} : {device:value});
    } finally {
      pending--;
      if (!pending) choices.syncValue(selected());
    }
  }, title);
  const hints = h("div.device-hints");
  const element = row(title, hints, choices);
  element.classList.add("device-row");
  let previous;
  element.syncDevice = () => {
    const device = selected();
    const backend = app.status.gpu.backend;
    const gpu = app.status.hardware?.gpu;
    const key = [device, backend, gpu].join("|");
    if (key === previous) return;
    previous = key;
    if (!pending) choices.syncValue(device);
    let active = t("device_hint_" + device);
    let sizing = values.map(value => t("device_hint_" + value));
    if (!offline) {
      const model = modelName(app.settings.local_model);
      const cpu = model + " · " + t("device_cpu");
      const card = name => [model, gpu, name].filter(Boolean).join(" · ");
      const fallback = t(gpu ? "gpu_unavailable" : "gpu_none") + " " + cpu;
      const actual = backend === "cpu" ? (device === "gpu" ? fallback : cpu)
        : card(backend === "cuda" ? "CUDA" : backend === "metal" ? "Metal" : "Vulkan");
      active = actual;
      // The API reports CPU before the graphics backend becomes active.
      // Keep the sizing texts independent of that transition.
      sizing = [cpu, fallback, card("Vulkan")];
    }
    hints.replaceChildren(h("span", null, active),
      ...sizing.map(text => h("span", { "aria-hidden":"true" }, text)));
  };
  element.syncDevice();
  return element;
}

function renderEngine(app, box, cleanups) {
  const cfg = app.settings;
  const engines = ["local", "openrouter"];
  const content = [
    row(t("engine_runs"), null, segmented(
      engines.map((e) => ({ value: e, label: t("engine_" + e) })),
      cfg.engine,
      (engine) => app.update({ engine }),
      t("s_engine"))),
  ];

  if (cfg.engine === "local") {
    content.push(deviceRow(app, false));
    // How long the local model stays ready after the last dictation (0 = always).
    content.push(row(t("s_model_idle"), null, segmented(
      [5, 30, 120, 480, 0].map((m) => ({ value: m, label: t("model_idle_" + m) })),
      cfg.model_idle_minutes ?? 30, (v) => app.update({ model_idle_minutes: v }), t("s_model_idle"))));
    const models = h("ul.models");
    content.push(models);
    loadModels(app, models, cleanups);
  } else {
    content.push(routerModel(app, false));
  }
  box.replaceChildren(...content);
}

async function loadModels(app, list, cleanups, editing=false, translating=false) {
  const lang = getLanguage();
  let models = [];
  const rows = new Map();
  let alive = true;
  cleanups.push(() => { alive = false; });

  const events = bufferedEvents();
  cleanups.push(events.dispose);
  const sub = events.on;
  sub("model_progress", ({ id, downloaded_bytes, total_bytes }) => {
    const bar = rows.get(id)?.querySelector(".progress i");
    if (bar) bar.style.transform = `scaleX(${total_bytes ? downloaded_bytes / total_bytes : 0})`;
  });
  sub("model_done", ({ id }) => {
    const m = models.find((x) => x.id === id);
    if (m) { m.installed = true; m.checking = false; m.downloading = false; swap(m); }
  });
  sub("model_failed", ({ id }) => {
    const m = models.find((x) => x.id === id);
    if (m && m.downloading) { m.downloading = false; swap(m); }
  });

  try {
    await events.ready();
    if (!alive) return;
    models = await invoke("list_models", { editing, translating, preview: true });
    for (const m of models) m.recommended = !translating && recommendedModel(m, app.status.hardware);
  } catch (e) {
    events.dispose();
    if (alive) app.toastError(e);
    return;
  }
  if (!alive) return;

  const render = (m) => {
    const active = (translating ? app.settings.translate.local_model : editing ? app.settings.ai_cleanup.local_model : app.settings.local_model) === m.id;
    const name = modelName(m.id), hard = strain(m, app.status.hardware);
    const side = h("div.model-side");
    if (m.downloading) {
      side.append(h("div.progress", { role: "progressbar", "aria-label": name }, h("i", { style: "transform: scaleX(0)" })),
        iconButton("x", t("cancel"), async () => {
          try { await invoke("cancel_download", { id: m.id }); } catch (e) { app.toastError(e); }
          m.downloading = false;
          swap(m);
        }));
    } else if (m.checking) {
      side.append(h("span.tag.plain", { "aria-busy":"true" }, t("model_verifying")));
    } else if (!m.installed) {
      side.append(h("button.btn.small", { type: "button", onclick: () => {
        m.downloading = true;
        swap(m);
        invoke("download_model", { id: m.id }).catch((e) => {
          app.toastError(e);
          m.downloading = false;
          swap(m);
        });
      } }, icon("download"), t("download")));
    } else if (active) {
      side.append(h("span.tag.plain", null, t(editing && !app.settings.ai_cleanup.enabled ? "selected" : "active")));
    } else {
      side.append(
        h("button.btn.small", { type: "button", onclick: async () => {
          if (await app.update(translating ? {translate:{local_model:m.id}} : editing ? {ai_cleanup:{enabled:true,local_model:m.id}} : { local_model: m.id })) for (const x of models) swap(x);
        } }, t("use")),
        iconButton("trash", t("delete"), async () => {
          try {
            await invoke("delete_model", { id: m.id });
            m.installed = false;
            swap(m);
          } catch (e) { app.toastError(e); }
        }, ".danger"));
    }
    return h("li.model", { "data-id": m.id },
      h("div", null,
        h("div.model-name", null, name, m.recommended ? h("span.tag", null, t("recommended")) : null),
        h("div.model-note", null, [modelNote(m.id), formatBytes(m.size_bytes, lang).replace(" ", "\u00a0"), hard && t("fit_" + hard)].filter(Boolean).join(" · "))),
      side);
  };
  const swap = (m) => {
    if (!rows.has(m.id)) return;
    const next = render(m);
    rows.get(m.id).replaceWith(next);
    rows.set(m.id, next);
  };

  list.replaceChildren(...models.map((m) => { const r = render(m); rows.set(m.id, r); return r; }));
  events.flush();
  if (!models.some(m => m.checking)) return;
  await verifyPending();

  async function verifyPending() {
    try {
      const checked = await invoke("list_models", { editing, translating });
      if (!alive) return;
      for (const result of checked) {
        const row = models.find(m => m.id === result.id);
        if (!row?.checking) continue;
        row.checking = false;
        row.installed = result.installed;
        swap(row);
      }
    } catch (e) {
      if (!alive) return;
      app.toastError(e);
      const retry = h("button.btn.small", { type:"button", onclick: () => {
        retry.replaceWith(h("span.tag.plain", { "aria-busy":"true" }, t("model_verifying")));
        verifyPending();
      } }, t("cc_refresh"));
      list.querySelector('[aria-busy="true"]')?.replaceWith(retry);
    }
  }
}

/** API key row: saved state, replace, delete, check. Keys never come back from the backend. */
function keyRow(app, provider) {
  const wrap = h("div.row.key-row");
  const status = h("p.status-line", { role: "status" });
  const usage = h("p.status-line");
  let lastUsage = null;
  let guideOpen = false;
  let editingNow = false;

  const open = (link) => invoke("open_link", { link }).catch(app.toastError);
  const linkBtn = (label, link, extra = {}) =>
    h("button.link-btn", { type: "button", onclick: () => open(link), ...extra }, label);

  /** Steps from account to saved key, each with the OpenRouter page it needs. */
  function guide() {
    const step = (key, label, link) => h("li", null, t(key), label ? " " : null, label ? linkBtn(label, link) : null);
    return h("div.key-guide", { id: "key-guide-" + provider },
      h("p", null, t("key_guide_intro")),
      h("ol", null,
        step("key_guide_1", "OpenRouter", "openrouter"),
        step("key_guide_2", t("key_add_credits"), "openrouter_credits"),
        step("key_guide_3", "API keys", "openrouter_keys"),
        step("key_guide_4")));
  }

  async function render(editing = false) {
    editingNow = editing;
    let has = false;
    try { has = await invoke("has_api_key", { provider }); } catch (e) { app.toastError(e); }
    const guideBtn = h("button.link-btn", {
      type: "button", "aria-expanded": String(guideOpen), "aria-controls": "key-guide-" + provider,
      onclick: () => { guideOpen = !guideOpen; render(editing); },
    }, t("key_guide"));
    // Help sits under the key: the pages someone needs next, without leaving Settings.
    const links = h("div.key-links", null, ...(has
      ? [linkBtn(t(lastUsage?.limit != null ? "key_change_limit" : "key_set_limit"), "openrouter_keys"),
        linkBtn(t("key_add_credits"), "openrouter_credits"), guideBtn]
      : [linkBtn(t("key_get"), "openrouter_keys"), guideBtn]));
    const title = h("div.row-label", null,
      h("div.row-title", null, t("s_api_key") + " · " + t("engine_" + provider)),
      has && !editing ? h("div.row-hint", null, t("key_saved")) : null,
      status, has ? usage : null, links);

    let controls;
    if (has && !editing) {
      controls = [
        h("button.btn.small", { type: "button", onclick: check }, t("check")),
        h("button.btn.small", { type: "button", onclick: () => render(true) }, t("replace")),
        h("button.btn.small.danger", { type: "button", onclick: async () => {
          try { await invoke("delete_api_key", { provider }); } catch (e) { app.toastError(e); }
          status.textContent = "";
          usage.textContent = "";
          lastUsage = null;
          render();
        } }, t("delete")),
      ];
    } else {
      const input = h("input.input", { type: "password", placeholder: t("key_placeholder"), "aria-label": t("s_api_key"), autocomplete: "off", spellcheck: "false" });
      controls = [h("form.add-row", {
        onsubmit: async (e) => {
          e.preventDefault();
          try {
            await invoke("set_api_key", { provider, key: input.value.trim() });
            render();
            check();
          } catch (err) {
            status.className = "status-line bad";
            status.textContent = errorText(err);
          }
        },
      }, input, h("button.btn.primary.small", { type: "submit" }, t("save")),
        editing ? h("button.btn.small", { type: "button", onclick: () => render(false) }, t("cancel")) : null)];
    }
    wrap.replaceChildren(...[title, h("div.row-control", null, controls), guideOpen ? guide() : null].filter(Boolean));
  }

  async function check() {
    status.className = "status-line";
    status.textContent = "…";
    try {
      const r = await invoke("check_api_key", { provider });
      status.className = "status-line " + (r.ok ? "ok" : "bad");
      status.textContent = t(r.message_key);
      const hadLimit = lastUsage?.limit != null;
      lastUsage = r.usage || null;
      usage.textContent = lastUsage ? usageText(lastUsage) : "";
      // The link says Change limit once the key turns out to have one.
      if ((lastUsage?.limit != null) !== hadLimit) render(editingNow);
    } catch (e) {
      status.className = "status-line bad";
      status.textContent = errorText(e);
    }
  }

  render();
  // A saved key shows its limit at once, like the web translator does.
  invoke("has_api_key", { provider }).then((has) => { if (has) check(); }).catch(() => {});
  return wrap;
}

/** One line about the key's spend and limit, from check_api_key's usage. */
function usageText(u) {
  const lang = getLanguage();
  const money = (n) => new Intl.NumberFormat(lang, { style: "currency", currency: "USD" }).format(n);
  const period = t("key_period_" + (["daily", "weekly", "monthly"].includes(u.reset) ? u.reset : "total"));
  if (u.limit != null) {
    return u.remaining != null
      ? t("key_usage_limit", { left: money(u.remaining), limit: money(u.limit), period })
      : t("key_usage_limit_only", { limit: money(u.limit), period });
  }
  return t("key_usage_none") + (u.monthly != null ? " " + t("key_usage_month", { spent: money(u.monthly) }) : "");
}

// --- Language ---------------------------------------------------------------------------------

export function speechLanguages() {
  const lang = getLanguage();
  const names = new Intl.DisplayNames([lang], { type: "language" });
  const nameOf = (code) => {
    const name = names.of(code === "jw" ? "jv" : code) || code;
    return name.charAt(0).toLocaleUpperCase(lang) + name.slice(1);
  };
  const head = WHISPER_LANGS.slice(0, PRIORITY_LANGS);
  const rest = WHISPER_LANGS.slice(PRIORITY_LANGS).sort((a, b) => nameOf(a).localeCompare(nameOf(b), lang));
  const opt = (code) => ({ value: code, label: nameOf(code) });
  return [{ value: "auto", label: t("lang_auto") }, ...head.map(opt), { separator: true }, ...rest.map(opt)];
}

function renderLanguage(app, box) {
  const speech = picker({
    label: t("s_rec_language"), value: app.settings.language, search: true,
    options: speechLanguages(),
    onChange: (language) => app.update({ language }),
  });

  box.replaceChildren(
    row(t("s_rec_language"), null, speech.el),
    row(t("s_ui_language"), null,
      segmented([{ value: "system", label: t("theme_system") }, { value: "ru", label: "Русский" }, { value: "en", label: "English" }, { value: "uk", label: "Українська" }],
        app.settings.ui_language, (ui_language) => app.update({ ui_language }), t("s_ui_language"))),
  );
}

// --- Microphone -------------------------------------------------------------------------------

function renderMic(app, box, cleanups) {
  const cfg = app.settings;
  const base = [{ value: "", label: t("mic_default") }];
  const mic = picker({
    label: t("s_mic"), value: cfg.microphone || "", options: base,
    onChange: (v) => app.update({ microphone: v || null }),
  });
  const select = mic.el;
  invoke("list_microphones").then((mics) => {
    mic.setOptions([...base, { separator: true }, ...mics.map((m) => ({ value: m.id, label: m.name }))], app.settings.microphone || "");
  }).catch(app.toastError);

  const meterFill = h("i");
  let testing = false;
  let requested = false;
  let disposed = false;
  const source = h("span", { "aria-live": "polite" });
  // One level listener for the page's life; levels only arrive while a test or recording runs.
  const levelSub = listen("mic_level", ({ level, fallback }) => {
    if (!testing) return;
    meterFill.style.transform = `scaleX(${level})`;
    const hint = fallback ? t("mic_fallback") : "";
    if (source.textContent !== hint) source.textContent = hint;
  });
  const testBtn = h("button.btn.small", { type: "button", onclick: toggleTest }, t("mic_test"));
  const setTesting = (on) => {
    testing = on;
    testBtn.textContent = t(on ? "mic_test_stop" : "mic_test");
    if (!on) { meterFill.style.transform = "scaleX(0)"; source.textContent = ""; }
  };
  async function toggleTest() {
    if (disposed || testBtn.disabled) return;
    testBtn.disabled = true;
    requested = !testing;
    try {
      if (requested) {
        await invoke("start_mic_test");
        if (requested && !disposed) setTesting(true);
      } else {
        setTesting(false);
        await invoke("stop_mic_test");
      }
    } catch (e) {
      requested = false;
      if (!disposed) { setTesting(false); app.toastError(e); }
    } finally {
      if (!disposed) testBtn.disabled = false;
    }
  }
  const stopIfTesting = () => {
    if (!requested) return;
    requested = false;
    setTesting(false);
    invoke("stop_mic_test").catch(app.toastError);
  };
  // The main window hides to the tray instead of closing: stop the test when it is hidden.
  const onVisibility = () => { if (document.hidden) stopIfTesting(); };
  document.addEventListener("visibilitychange", onVisibility);
  window.addEventListener("pagehide", stopIfTesting);
  cleanups.push(() => {
    disposed = true;
    stopIfTesting();
    window.removeEventListener("pagehide", stopIfTesting);
    document.removeEventListener("visibilitychange", onVisibility);
    levelSub.then((off) => off());
  });

  const gainValue = h("span.value", null, cfg.gain.manual_db + " dB");
  const gainSlider = h("input", {
    type: "range", min: 0, max: 40, step: 1, value: cfg.gain.manual_db, "aria-label": t("s_gain"),
    oninput: (e) => { gainValue.textContent = e.target.value + " dB"; },
    onchange: (e) => app.update({ gain: { manual_db: Number(e.target.value) } }),
  });
  const manual = h("span", { style: "display: contents" }, gainSlider, gainValue);
  manual.hidden = cfg.gain.mode !== "manual";

  const prerollValue = h("span.value", null, cfg.preroll_ms + " ms");

  box.replaceChildren(
    row(t("s_mic"), null, select),
    row(t("mic_level"), source, h("div.meter", { "aria-hidden": "true" }, meterFill), testBtn),
    row(t("s_gain"), null, manual,
      segmented([{ value: "auto", label: t("gain_auto") }, { value: "manual", label: t("gain_manual") }], cfg.gain.mode,
        (mode) => { manual.hidden = mode !== "manual"; app.update({ gain: { mode } }); }, t("s_gain"))),
    row(t("s_preroll"), t("preroll_hint"),
      h("input", {
        type: "range", min: 0, max: 1000, step: 50, value: cfg.preroll_ms, "aria-label": t("s_preroll"),
        oninput: (e) => { prerollValue.textContent = e.target.value + " ms"; },
        onchange: (e) => app.update({ preroll_ms: Number(e.target.value) }),
      }), prerollValue),
  );
}

// --- Translation ------------------------------------------------------------------------------

const MAX_FAVORITES = 100; // same bound as the backend: in practice no cap
const translateLanguages = new Map();

function readAloudRows(tr, save, app) {
  const id = tr.speech_model || "";
  const builtIn = ["female", "male"].map(value => ({value, label:t("bubble_voice_" + value)}));
  const selected = id ? tr.speech_voice || "" : builtInVoice(tr);
  let entries = [];
  function voiceOptions() {
    const voices = entries.find(m => m.id === id)?.voices || [];
    if (!id) return builtIn;
    const choices = voices.map(value => ({value, label:value}));
    if (selected && !choices.some(o => o.value === selected)) choices.unshift({value:selected, label:selected});
    return [{value:"", label:t("voice_default")}, ...choices];
  }
  const voice = picker({
    label:t("speech_voice"), value:selected, options:voiceOptions(), search:!!id, width:320,
    onOpen:() => { if (id && !entries.length) speech.load(); },
    onChange:value => save(id ? {speech_voice:value || null} : {default_voice:value || null}),
  });
  const speech = modelPicker({
    label:t("speech_model"), value:id, valid:translatorId, command:"list_speech_models",
    pinned:[{value:"", label:t("speech_builtin")}],
    map:m => ({value:m.id, label:m.name}),
    onLoaded:list => {
      entries = list;
      voice.setOptions(voiceOptions(), selected);
      const format = entries.find(m => m.id === id)?.format;
      if (format && format !== tr.speech_format && speech.el.isConnected) {
        app.update(cur => cur.translate.speech_model === id ? {translate:{speech_format:format}} : {});
      }
    },
    onChange:value => {
      voice.close();
      voice.el.querySelector("button").disabled = true;
      return save({
        speech_model:value || null, speech_voice:null,
        speech_format:entries.find(m => m.id === value)?.format || "mp3",
      });
    },
  });
  if (id) speech.load();
  return [
    row(t("speech_model"), null, h("div.router-model", null, speech.el)),
    row(t("speech_voice"), null, h("div.router-model", null, voice.el)),
  ];
}

function renderTranslationModels(app, box, cleanups) {
  const tr = app.settings.translate;
  const save = translate => app.update({ translate });
  const models = h("ul.models");
  loadModels(app, models, cleanups, false, true);
  const local = tr.local_model;
  const section = row(t("tr_local"), t("tr_local_hint"),
    local ? h("button.btn.small", { type:"button", onclick: () => save({local_model:null, offline_model:null}) },
      t("tr_use_cloud")) : null);
  if (local) {
    box.replaceChildren(section, models, deviceRow(app, true),
      row(t("s_engine"), t("tr_local_voice"), h("a.settings-link", {href:"#settings/engine"}, modelName(app.settings.local_model))));
    return;
  }
  const modelId = tr.model ?? DEFAULT_TRANSLATE_MODEL;
  // A custom model offers the reasoning levels OpenRouter lists for it, after its own setting.
  const ownLevel = { value: "default", label: t("reasoning_default") };
  const reasoning = picker({
    label: t("tr_reasoning"), value: tr.reasoning?.[modelId] ?? "default", options: [ownLevel],
    onChange: (level) => save({ reasoning: { [modelId]: level } }),
  });
  const reasoningRow = row(t("tr_reasoning"), t("tr_reasoning_hint"), reasoning.el);
  reasoningRow.hidden = true;
  const model = translationPicker(modelId, id => save({model:id}), false, (entries) => {
    if (preset) return;
    const levels = entries.find((m) => m.id === modelId)?.efforts ?? [];
    const chosen = tr.reasoning?.[modelId];
    reasoning.setOptions([ownLevel, ...levels.map((l) => ({ value: l, label: t("reasoning_" + l) }))],
      levels.includes(chosen) ? chosen : "default");
    reasoningRow.hidden = levels.length === 0;
  });
  const preset = TRANSLATE_MODELS.find(m => m.id === modelId);
  if (!preset) model.load();
  const offline = ["small", "medium", "large-v3", "base", "tiny"];
  const online = { value: null, label: "OpenRouter" };
  const voiceOptions = ids => [online, ...offline.filter(id => ids.has(id)).map(id => ({
    value: id, label: "Whisper " + modelName(id),
  }))];
  const voiceHint = h("span", null, t("voice_provider_hint"));
  let voiceLoad = 0;
  async function loadVoiceModels() {
    const mine = ++voiceLoad;
    try {
      const models = await invoke("list_models", { editing: false });
      if (mine !== voiceLoad || !voice.el.isConnected) return;
      const ids = new Set(models.filter(m => m.installed).map(m => m.id));
      voiceHint.textContent = tr.offline_model && !ids.has(tr.offline_model)
        ? "Whisper " + tr.offline_model + " · " + t("offline_model_missing") : t("voice_provider_hint");
      voice.setOptions(voiceOptions(ids));
    } catch (e) { app.toastError(e); }
  }
  const voice = picker({
    label: t("voice_provider"), value: tr.offline_model ?? null,
    options: [online], emptyLabel: tr.offline_model ? "Whisper " + tr.offline_model : "OpenRouter",
    onOpen: loadVoiceModels,
    onChange: offline_model => save({ offline_model }),
  });
  loadVoiceModels();

  box.replaceChildren(
    row(t("voice_provider"), voiceHint, voice.el),
    ...(tr.offline_model ? [deviceRow(app, true)] : []),
    row(t("tr_model"), preset?.id === "@preset/gpt-luna" ? t(preset.hint) : null, h("div.router-model", null, model.el)),
    reasoningRow,
    row(t("quick_engine"), null, segmented([
      { value: null, label: t("quick_engine_default") },
      { value: "local", label: t("engine_local") },
      { value: "openrouter", label: "OpenRouter" },
    ], tr.quick_engine ?? null, quick_engine => save({ quick_engine }), t("quick_engine"))),
    section, models,
  );
}

function renderTranslate(app, box) {
  const tr = app.settings.translate;
  const save = (patch) => app.update({ translate: patch });

  // Favorites: ordered chips with move-up and remove, plus a searchable "Add language".
  const chips = h("div.fav-list", { role: "list" }, tr.favorites.map((name, i) =>
    h("div.fav-chip", { role: "listitem" },
      h("span.fav-name", null, name),
      i > 0 ? iconButton("up", t("tr_move_up"), () => {
        const next = [...tr.favorites];
        [next[i - 1], next[i]] = [next[i], next[i - 1]];
        save({ favorites: next });
      }, ".fav-btn") : null,
      tr.favorites.length > 1 ? iconButton("x", t("tr_remove"), () => {
        const next = tr.favorites.filter((f) => f !== name);
        save({ favorites: next, target: tr.target === name ? next[0] : tr.target });
      }, ".fav-btn") : null)));
  const add = picker({
    label: t("tr_add_language"), value: null, search: true,
    options: [], emptyLabel: t("tr_add_language"), wholeRows: true,
    onChange: (name) => { if (name) save({ favorites: [...tr.favorites, name] }); },
  });
  add.el.classList.toggle("disabled", tr.favorites.length >= MAX_FAVORITES);
  add.el.querySelector("button").disabled = tr.favorites.length >= MAX_FAVORITES;
  const fill = (list) => add.setOptions(
    list.filter(l => !tr.favorites.includes(l)).map(l => ({ value: l, label: l })), null);
  const local = !!tr.local_model;
  if (translateLanguages.has(local)) fill(translateLanguages.get(local));
  else invoke("list_translate_languages").then((list) => {
    if (local !== !!app.settings.translate.local_model) return;
    translateLanguages.set(local, list);
    fill(list);
  }).catch(() => {});

  const target = picker({
    label: t("tr_target"), value: tr.target,
    options: tr.favorites.map((f) => ({ value: f, label: f })),
    onChange: (value) => save({ target: value }),
  });

  const modelId = tr.model ?? DEFAULT_TRANSLATE_MODEL;
  const nextKey = tr.next_keys ? tr.next_keys.map(keyLabel).join("+") : null;

  const { style, available } = translationTone(modelId, tr.style);
  const tone = segmented(TONES.map((v) => ({ value: v, label: t("tone_" + v) })), style,
    (style) => save({ style }), t("tr_tone"));
  if (!available.includes("raw")) tone.querySelector('[data-value="raw"]').disabled = true;
  const raw = style === "raw";
  const address = segmented(["auto", "formal", "informal"].map((v) => ({ value: v, label: t("address_" + v) })),
    raw ? "informal" : tr.formality, (formality) => save({ formality }), t("tr_address"));
  for (const b of address.children) b.disabled = raw;

  // Live translation in the Translate window: switch first, then the pause, like Lower other apps.
  const seconds = (ms) => t("eta_sec", { s: (ms / 1000).toLocaleString(getLanguage(), { minimumFractionDigits: 1, maximumFractionDigits: 1 }) });
  const delayValue = h("span.value", null, seconds(tr.live_delay_ms));
  const delay = h("input", {
    type: "range", min: 200, max: 4000, step: 100, value: tr.live_delay_ms, disabled: !tr.live, "aria-label": t("tr_live"),
    oninput: (e) => { delayValue.textContent = seconds(Number(e.target.value)); },
    onchange: (e) => save({ live_delay_ms: Number(e.target.value) }),
  });

  box.replaceChildren(
    row(t("tr_favorites"), t("tr_favorites_hint"), chips, add.el),
    row(t("tr_target"), nextKey ? t("tr_target_hint_key", { key: nextKey }) : null, target.el),
    ...(tr.local_model ? [] : [row(t("tr_tone"), style === "raw" ? t("tone_hint_raw") : null, tone),
    row(t("tr_address"), raw ? t("tr_address_raw") : null, address),
    row(t("gl_title") + " · " + tr.glossary.length, null,
      h("button.btn", { type: "button", onclick: () => openGlossary(app) }, t("prompt_edit")))]),
    row(t("tr_live"), t("tr_live_hint"),
      switchInput(tr.live, (v) => { delay.disabled = !v; save({ live: v }); }, t("tr_live")), delay, delayValue),
  );
}

// --- Text -------------------------------------------------------------------------------------

async function editPrompt(app, button) {
  button.disabled = true;
  let defaults;
  try { defaults = await invoke("get_cleanup_prompts"); }
  catch (error) { app.toastError(error); return; }
  finally { button.disabled = false; }
  if (!button.isConnected) return;
  const ai = app.settings.ai_cleanup;
  const builtin = ai.local_model?.startsWith("edit-ow-") ? defaults.tuned : defaults.standard;
  const dialog = h("dialog.model-setup.prompt-editor", { "aria-labelledby": "prompt-title" });
  const field = h("textarea.input", { value: ai.prompt ?? builtin, spellcheck: "false",
    "aria-labelledby": "prompt-title", "aria-describedby": "prompt-help" });
  const error = h("p.prompt-error", { role: "alert" });
  const reset = h("button.btn", { type: "button" }, t("prompt_reset"));
  const cancel = h("button.btn", { type: "button", onclick: () => dialog.close() }, t("cancel"));
  const save = h("button.btn.primary", { type: "button" }, t("save"));
  const validate = () => {
    save.disabled = !field.value.trim() || new TextEncoder().encode(field.value).length > 4096;
    error.textContent = save.disabled ? t("prompt_invalid") : "";
  };
  field.oninput = validate;
  const normalize = s => s.replaceAll("\r\n", "\n");
  reset.onclick = () => { field.value = builtin; validate(); field.focus(); };
  save.onclick = async () => {
    const prompt = field.value === normalize(builtin) ? null : field.value;
    save.disabled = reset.disabled = cancel.disabled = field.disabled = true;
    if (await app.update({ ai_cleanup: { prompt } })) dialog.close();
    else {
      save.disabled = reset.disabled = cancel.disabled = field.disabled = false;
      field.focus();
    }
  };
  dialog.addEventListener("close", () => dialog.remove(), { once: true });
  dialog.append(h("h1", { id: "prompt-title" }, t("prompt_title")),
    h("p", { id: "prompt-help" }, t("prompt_help")), field, error,
    h("div.setup-actions", null, reset, cancel, save));
  document.body.append(dialog);
  dialog.showModal();
  validate();
}

function renderEditor(app, box, cleanups) {
  const cfg = app.settings;
  const ai = cfg.ai_cleanup;
  const models = ai.local_model ? null : invoke("list_models", {editing:true, preview:true}).catch(() => []);
  const rows = [
    row(t("editor_source"), null, segmented(
      [{value:"local",label:t("engine_local")},{value:"openrouter",label:"OpenRouter"}],
      ai.local_model ? "local" : "openrouter",
      async (v) => {
        // Both choices wait for the list, so a quick second click cannot overtake the first.
        const list = await models ?? [];
        return app.update({ai_cleanup:{local_model:v==="local" ? editorModel(ai.local_model, list, app.status.hardware) : null}});
      },
      t("editor_source"))),
  ];
  if (ai.local_model) {
    const list = h("ul.models");
    rows.push(list);
    loadModels(app, list, cleanups, true);
    rows.push(row(t("editor_device"), null, switchInput(cfg.editor_device !== "cpu",
      on => app.update({editor_device:on ? "auto" : "cpu"}), t("editor_device"))));
  } else {
    rows.push(routerModel(app, true));
  }
  box.replaceChildren(...rows);
}

function renderCleanup(app, box) {
  const cfg = app.settings;
  const ai = cfg.ai_cleanup;
  const basic = switchInput(cfg.basic_cleanup && !ai.enabled,
    (v) => app.update({ basic_cleanup: v }), t("basic_cleanup"));
  basic.querySelector("input").disabled = ai.enabled;
  const rows = [
    row(t("ai_cleanup"), h("a.settings-link", {href:"#settings/editor"}, t("s_models")), switchInput(ai.enabled,
      (v) => app.update({ai_cleanup:{enabled:v}}), t("ai_cleanup"))),
  ];
  if (ai.enabled) {
    const button = h("button.btn.small", { type: "button", onclick: () => editPrompt(app, button) }, t("prompt_edit"));
    rows.push(row(t("prompt_title"), t(ai.prompt ? "prompt_custom" : "prompt_builtin"), button));
  }
  rows.push(row(t("basic_cleanup"), ai.enabled ? t("basic_inactive") : null, basic));
  box.replaceChildren(...rows);
}

function renderText(app, box) {
  const cfg = app.settings;
  const ai = cfg.ai_cleanup;
  // Typing: a cloud editor cleans each phrase as it is spoken; a local one edits the whole
  // draft after the stop. Both swap in one edit of the whole text at the end.
  const liveHint = !ai.enabled ? (cfg.engine === "openrouter" ? "editor_cloud_live" : null)
    : ai.local_model ? "editor_live" : "editor_cloud_edit_live";
  const hint = cfg.output_mode === "type" && liveHint ? t(liveHint) : null;
  const layout = cfg.translate.layout_fix;
  const exclusions = h("input.input", {value:(cfg.translate.layout_exclusions ?? []).join(", "),
    placeholder:"Code.exe, Slack.exe", "aria-label":t("layout_exclusions")});
  const apply = h("button.btn.small", {onclick:() => {
    const names = exclusions.value.split(",").map(s => s.trim().toLowerCase()).filter(Boolean)
      .map(s => s.endsWith(".exe") ? s : s + ".exe");
    app.update({translate:{layout_exclusions:[...new Set(names)]}});
  }}, t("save"));
  box.replaceChildren(
    row(t("output_mode"), hint,
      segmented([{ value: "paste", label: t("output_paste") }, { value: "type", label: t("output_type") }], cfg.output_mode,
        (output_mode) => app.update({ output_mode }), t("output_mode"))),
    row(t("keep_clipboard"), null, switchInput(cfg.keep_in_clipboard, (v) => app.update({ keep_in_clipboard: v }), t("keep_clipboard"))),
    ...(!navigator.userAgent.includes("Windows") ? [] : [
      row(t("layout_fix"), t("layout_hint"), switchInput(layout, layout_fix => app.update({translate:{layout_fix}}), t("layout_fix"))),
      ...(layout ? [row(t("layout_exclusions"), t("layout_exclusions_hint"), exclusions, apply)] : []),
    ]),
  );
}

// --- Behavior ---------------------------------------------------------------------------------

function renderPrivacy(app, box, cleanups) {
  const cfg = app.settings;
  const toggle = (label, key, nested = false) => switchInput(
    (nested ? cfg.translate : cfg)[key],
    value => app.update(nested ? { translate: { [key]: value } } : { [key]: value }), t(label));
  const link = key => h("button.btn.small", { type: "button", onclick: () => { location.hash = key; } }, t("nav_" + key));
  const hints = toggle("p_hints", "cloud_dictionary");
  if (!cfg.use_dictionary) {
    const input = hints.querySelector("input");
    input.disabled = true;
    input.checked = false;
  }
  const clear = h("button.btn.small", { type: "button", disabled: true, onclick: async () => {
    try {
      await invoke("clear_translation_cache");
      await refresh();
    } catch (e) { app.toastError(e); }
  } }, t("p_clear"));
  const blocks = row(t("p_cache"), t("p_cache_note", { n: "…" }), clear, toggle("p_cache", "cache_parts", true));
  async function refresh() {
    const n = await invoke("translation_cache_size");
    blocks.querySelector(".row-hint").textContent = t("p_cache_note", { n });
    clear.disabled = !n;
  }
  refresh().catch(app.toastError);
  const onFocus = () => refresh().catch(app.toastError);
  window.addEventListener("focus", onFocus);
  cleanups.push(() => window.removeEventListener("focus", onFocus));
  box.replaceChildren(
    row(t("p_history"), t("p_history_note"), link("history"), toggle("p_history", "save_history")),
    row(t("p_words"), t("p_words_note"), link("dictionary"), toggle("p_words", "use_dictionary")),
    row(t("p_hints"), t("p_hints_note"), hints),
    row(t("p_glossary"), t("p_glossary_note"),
      h("button.btn.small", { type: "button", onclick: () => openGlossary(app) }, t("prompt_edit")),
      toggle("p_glossary", "cloud_glossary", true)),
    blocks,
    row(t("p_examples"), t("p_examples_note")),
  );
}

function renderBehavior(app, box) {
  const cfg = app.settings;
  const duckValue = h("span.value", null, Math.round(cfg.duck_audio.level * 100) + "%");
  const duckSlider = h("input", {
    type: "range", min: 0, max: 50, step: 5, value: Math.round(cfg.duck_audio.level * 100), "aria-label": t("duck"),
    disabled: !cfg.duck_audio.enabled,
    oninput: (e) => { duckValue.textContent = e.target.value + "%"; },
    onchange: (e) => app.update({ duck_audio: { level: Number(e.target.value) / 100 } }),
  });

  // One switch silences the whole interface. The recording cue is the backend's and has its own.
  const quiet = switchInput(look.get("sounds"), (v) => look.set("sounds", v), t("app_sounds"));
  const winter = season();
  box.replaceChildren(
    row(t("app_sounds"), t("app_sounds_hint"), quiet),
    row(t("sounds"), null, switchInput(cfg.sounds, (v) => app.update({ sounds: v }), t("sounds"))),
    // Switch first, so the slider and its value line up with the sliders in Microphone.
    row(t("duck"), null,
      switchInput(cfg.duck_audio.enabled, (v) => { duckSlider.disabled = !v; app.update({ duck_audio: { enabled: v } }); }, t("duck")),
      duckSlider, duckValue),
    row(t("pill_mode"), null,
      segmented([{ value: "on_demand", label: t("pill_on_demand") }, { value: "always", label: t("pill_always") }], cfg.pill_mode,
        (pill_mode) => app.update({ pill_mode }), t("pill_mode"))),
    row(t("autostart"), null, switchInput(cfg.autostart, (v) => app.update({ autostart: v }), t("autostart"))),
    row(t("theme"), null,
      segmented(["system", "light", "dark"].map((v) => ({ value: v, label: t("theme_" + v) })), cfg.theme,
        (theme) => app.update({ theme }), t("theme"))),
    ...(winter ? [row(t("winter_look"), null, switchInput(look.get("winter"), (v) => look.set("winter", v), t("winter_look")))] : []),
  );
}

// --- About ------------------------------------------------------------------------------------

/** Result of the last manual check while no update is pending: { text, bad } or null. */
let aboutResult = null;

function renderAbout(app, box) {
  const email = "contact.aerra.ai@gmail.com";
  const status = h("p.status-line", { role: "status" });
  // A version found by the background check shows at once; the button checks again.
  if (!app.newVersion && aboutResult?.bad) {
    status.className = "status-line bad";
    status.textContent = aboutResult.text;
  } else if (app.newVersion) {
    status.replaceChildren(t("update_found", { v: app.newVersion }), " ",
      h("button.link-btn", { type: "button", disabled: app.updating, onclick: () => app.installUpdate() },
        t(app.updating ? "update_downloading" : "install_update")));
  } else if (aboutResult) {
    status.textContent = aboutResult.text;
  }
  const btn = h("button.btn.small", { type: "button", disabled: app.updating, onclick: async () => {
    btn.disabled = true;
    status.className = "status-line";
    status.textContent = "…";
    try {
      await app.checkUpdate();
      aboutResult = { text: t("up_to_date"), bad: false };
    } catch (e) {
      // A build without update signing is not an error the user can fix: say it plainly.
      if (app.newVersion) app.toastError(e);
      aboutResult = { text: errorText(e), bad: !["update_unavailable", "update_store"].includes(e?.code) };
    }
    app.emit("update");
  } }, t("check_update"));

  box.replaceChildren(h("div.row", null,
    h("div.row-label", null, h("div.row-title", null, "Aerra Voice"), h("div.row-hint", null, t("version", { v: app.status.version }))),
    h("div.row-control", null, status, btn)),
  linkRow("report_ai", "report_ai_open", "report_ai", { email }),
  linkRow("privacy_policy", "privacy_policy_open", "privacy"));

  function linkRow(title, action, link, vars) {
    return row(t(title), t(title + "_note", vars), h("button.btn.small", { type: "button", onclick: async () => {
      try {
        // Many computers have no mail program, and Windows reports no error then.
        if (vars) await invoke("copy_text", { text: vars.email });
        await invoke("open_link", { link });
        if (vars) app.toast(t("report_ai_copied", vars), "success");
      } catch (e) { app.toastError(e); }
    } }, t(action)));
  }
}
