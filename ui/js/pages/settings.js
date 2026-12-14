// Settings: one scrolling page of sections with a table of contents on the left.

import { invoke, listen, bufferedEvents, keyLabel } from "../ipc.js";
import { t, getLanguage, errorText, modelName, modelNote } from "../i18n.js";
import { h, icon, iconButton, switchInput, segmented, formatBytes } from "../dom.js";
import { recommendedModel } from "./setup.js";
import { picker } from "../picker.js";
import { TRANSLATE_MODELS, DEFAULT_TRANSLATE_MODEL, modelPicker, translationPicker, translatorId, builtInVoice } from "../translate-models.js";

const WHISPER_LANGS = "en ru uk af am ar as az ba be bg bn bo br bs ca cs cy da de el es et eu fa fi fo fr gl gu ha haw he hi hr ht hu hy id is it ja jw ka kk km kn ko la lb ln lo lt lv mg mi mk ml mn mr ms mt my ne nl nn no oc pa pl ps pt ro sa sd si sk sl sn so sq sr su sv sw ta te tg th tk tl tr tt ur uz vi yi yo yue zh".split(" ");
const PRIORITY_LANGS = 3;


const SECTIONS = ["engine", "cleanup", "text", "language", "microphone", "translate", "behavior", "about"];
const SECTION_TITLE = {
  engine: "s_engine", cleanup: "s_cleanup", language: "s_language", microphone: "s_mic", translate: "s_translate",
  text: "s_text", behavior: "s_behavior", about: "s_about",
};

/** A labelled settings row. */
function row(title, hint, ...controls) {
  return h("div.row", null,
    h("div.row-label", null, h("div.row-title", null, title), hint ? h("div.row-hint", null, hint) : null),
    h("div.row-control", null, controls));
}

export function settingsPage(app) {
  aboutResult = null; // a check result belongs to this visit only
  const engineCleanups = [];
  const editorCleanups = [];
  // Tray changes arrive through the same settings event as local edits.
  const engineKey = () => [app.settings.engine, app.settings.local_model, app.settings.cloud_model, app.settings.device, app.status.gpu.backend, app.status.hardware?.gpu].join("|");
  let previous = app.settings;
  const micCleanups = [];
  let lastEngineKey = "";
  const boxes = Object.fromEntries(SECTIONS.map((s) => [s, h("div.box")]));
  const renderers = {
    engine: () => {
      for (const c of engineCleanups.splice(0)) c();
      lastEngineKey = engineKey();
      renderEngine(app, boxes.engine, engineCleanups, renderers.engine);
    },
    language: () => renderLanguage(app, boxes.language),
    microphone: () => {
      for (const dispose of micCleanups.splice(0)) dispose();
      renderMic(app, boxes.microphone, micCleanups);
    },
    translate: () => renderTranslate(app, boxes.translate),
    cleanup: () => {
      for(const dispose of editorCleanups.splice(0)) dispose();
      renderCleanup(app, boxes.cleanup, editorCleanups);
    },
    text: () => renderText(app, boxes.text),
    behavior: () => renderBehavior(app, boxes.behavior),
    about: () => renderAbout(app, boxes.about),
  };
  for (const render of Object.values(renderers)) render();

  const toc = h("nav.toc", { "aria-label": t("nav_settings") },
    SECTIONS.map((s) => h("a", {
      href: "#settings/" + s,
      "data-section": s,
      onclick: (e) => { e.preventDefault(); document.getElementById(s)?.scrollIntoView({ behavior: "smooth" }); },
    }, t(SECTION_TITLE[s]))));

  const sections = SECTIONS.map((s) => h("section.section", { id: s },
    h("h2", null, t(SECTION_TITLE[s])),
    s === "engine" || s === "cleanup" ? h("p.hint", null, t(s === "engine" ? "s_engine_hint" : "s_cleanup_hint")) : null,
    boxes[s]));

  // Highlight the section in view: the last one whose top passed the sticky bar, or the last
  // section once the page is scrolled to the bottom (short sections never reach the top).
  const markCurrent = () => {
    const atBottom = window.innerHeight + window.scrollY >= document.documentElement.scrollHeight - 4;
    let current = sections[0].id;
    for (const s of sections) if (s.getBoundingClientRect().top <= 120) current = s.id;
    if (atBottom) current = sections[sections.length - 1].id;
    for (const a of toc.children) a.classList.toggle("current", a.dataset.section === current);
  };
  window.addEventListener("scroll", markCurrent, { passive: true });
  requestAnimationFrame(markCurrent);

  const off = app.on((kind) => {
    if (kind === "update") { renderers.about(); return; }
    if (kind !== "status" && kind !== "settings") return;
    if (engineKey() !== lastEngineKey) renderers.engine();
    if (kind !== "settings") return;
    const next = app.settings;
    if (previous.language !== next.language) renderers.language();
    if (previous.microphone !== next.microphone) renderers.microphone();
    if (JSON.stringify(previous.translate) !== JSON.stringify(next.translate) ||
        previous.engine !== next.engine || previous.ai_cleanup.local_model !== next.ai_cleanup.local_model) renderers.translate();
    if (previous.engine !== next.engine || previous.basic_cleanup !== next.basic_cleanup ||
        previous.ai_cleanup.prompt !== next.ai_cleanup.prompt || previous.ai_cleanup.model !== next.ai_cleanup.model || previous.ai_cleanup.local_model !== next.ai_cleanup.local_model || previous.ai_cleanup.enabled !== next.ai_cleanup.enabled || previous.output_mode !== next.output_mode) {
      renderers.cleanup();
      renderers.text();
    }
    previous = next;
  });

  const el = h("div.page", null,
    h("div.page-head", null, h("h1", null, t("nav_settings"))),
    h("div.settings", null, toc, h("div.sections", null, sections)));

  return {
    el,
    dispose() {
      off();
      window.removeEventListener("scroll", markCurrent);
      for (const c of [...micCleanups.splice(0), ...engineCleanups.splice(0), ...editorCleanups.splice(0)]) c();
    },
  };
}

// --- Engine -----------------------------------------------------------------------------------

function routerModel(app, editing) {
  const title = t(editing ? "ai_quality" : "s_cloud_model");
  const hint = editing ? (app.settings.engine === "openrouter" ? t("ai_same_key") : null) : t("cloud_model_hint");
  const current = () => editing ? app.settings.ai_cleanup.model : app.settings.cloud_model;
  const update = id => app.update(editing ? {ai_cleanup:{model:id}} : {cloud_model:id});
  const part = s => /^[a-z0-9][a-z0-9_.-]{0,95}$/i.test(s);
  function valid(id) {
    const [author, model, ...extra] = id.split("/");
    return !extra.length && model && (author === "@preset" ? part(model) :
      part(author.replace(/^~/, "")) && model.length <= 150 && model.split(":").every(part));
  }
  const select = modelPicker({
    label:title, value:current(), valid, onChange:update,
    command:editing ? "list_cleanup_models" : "list_cloud_models",
    map:m => ({
      value:m.id, label:m.name,
      hint:[m.latency_ms ? t("latency",{s:(m.latency_ms/1000).toLocaleString(getLanguage(),{maximumFractionDigits:1})}) : null, m.price_label].filter(Boolean).join(" · ") || null,
    }),
  });
  select.load();
  return row(title, hint, h("div.router-model", null, select.el));
}

function renderEngine(app, box, cleanups, rerender) {
  const cfg = app.settings;
  const engines = ["local", "openrouter"];
  const content = [
    row(t("engine_runs"), null, segmented(
      engines.map((e) => ({ value: e, label: t("engine_" + e) })),
      cfg.engine,
      async (engine) => { if (await app.update({ engine })) rerender(); },
      t("s_engine"))),
  ];

  if (cfg.engine === "local") {
    const models = h("ul.models");
    content.push(models);
    loadModels(app, models, cleanups);
  } else {
    content.push(keyRow(app, "openrouter"));
    content.push(routerModel(app, false));
  }
  const enabled = cfg.device !== "cpu";
  const adapter = app.status.hardware?.gpu;
  const backend = app.status.gpu.backend;
  const deviceInfo = [
    adapter && t("gpu_detected", {name:adapter}),
    t("gpu_scope"),
    cfg.engine === "local" && enabled && (backend === "cpu"
      ? t("gpu_fixed", {name:modelName(cfg.local_model)})
      : modelName(cfg.local_model) + " · " + (backend === "cuda" ? "CUDA" : "Vulkan")),
  ].filter(Boolean).join(". ");
  content.push(row(t("s_device"), deviceInfo, switchInput(enabled,
    on => app.update({device:on ? "auto" : "cpu"}), t("s_device"))));
  if (cfg.engine === "local") {
    // How long the local model stays in memory after the last dictation (0 = never unload).
    content.push(row(t("s_model_idle"), t("s_model_idle_hint"), segmented(
      [30, 120, 480, 0].map((m) => ({ value: m, label: t("model_idle_" + m) })),
      cfg.model_idle_minutes ?? 30, (v) => app.update({ model_idle_minutes: v }), t("s_model_idle"))));
  }
  box.replaceChildren(...content);
}

async function loadModels(app, list, cleanups, editing=false) {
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
    if (m) { m.installed = true; m.downloading = false; swap(m); }
  });
  sub("model_failed", ({ id, error_key }) => {
    const m = models.find((x) => x.id === id);
    if (m && m.downloading) { m.downloading = false; swap(m); }
    if (m && error_key !== "cancelled") app.toast(t(error_key), "error");
  });

  try {
    await events.ready();
    if (!alive) return;
    models = (await invoke("list_models")).filter(m=>m.id.startsWith("edit-")===editing);
    for (const m of models) m.recommended = recommendedModel(m, app.status.hardware);
  } catch (e) {
    events.dispose();
    if (alive) app.toastError(e);
    return;
  }
  if (!alive) return;

  const render = (m) => {
    const active = (editing ? app.settings.ai_cleanup.local_model : app.settings.local_model) === m.id;
    const name = modelName(m.id);
    const side = h("div.model-side");
    if (m.downloading) {
      side.append(h("div.progress", { role: "progressbar", "aria-label": name }, h("i", { style: "transform: scaleX(0)" })),
        iconButton("x", t("cancel"), async () => {
          try { await invoke("cancel_download", { id: m.id }); } catch (e) { app.toastError(e); }
          m.downloading = false;
          swap(m);
        }));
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
          if (await app.update(editing ? {ai_cleanup:{enabled:true,local_model:m.id}} : { local_model: m.id })) for (const x of models) swap(x);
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
        h("div.model-note", null, [modelNote(m.id), formatBytes(m.size_bytes, lang)].filter(Boolean).join(" · "))),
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

function renderLanguage(app, box) {
  const lang = getLanguage();
  const names = new Intl.DisplayNames([lang], { type: "language" });
  const nameOf = (code) => {
    const name = names.of(code === "jw" ? "jv" : code) || code;
    return name.charAt(0).toLocaleUpperCase(lang) + name.slice(1);
  };
  const head = WHISPER_LANGS.slice(0, PRIORITY_LANGS);
  const rest = WHISPER_LANGS.slice(PRIORITY_LANGS).sort((a, b) => nameOf(a).localeCompare(nameOf(b), lang));
  const opt = (code) => ({ value: code, label: nameOf(code) });
  const speech = picker({
    label: t("s_rec_language"), value: app.settings.language, search: true,
    options: [{ value: "auto", label: t("lang_auto") }, ...head.map(opt), { separator: true }, ...rest.map(opt)],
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

const TONES = ["normal", "chat", "raw"];

const MAX_FAVORITES = 100; // same bound as the backend: in practice no cap
let translateLanguages = null;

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
    row(t("speech_model"), t("speech_hint"), h("div.router-model", null, speech.el)),
    row(t("speech_voice"), id ? t("voice_hint") : null, h("div.router-model", null, voice.el)),
  ];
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
    options: [{ value: "", label: t("tr_add_language") }],
    onChange: (name) => { if (name) save({ favorites: [...tr.favorites, name] }); },
  });
  add.el.classList.toggle("disabled", tr.favorites.length >= MAX_FAVORITES);
  add.el.querySelector("button").disabled = tr.favorites.length >= MAX_FAVORITES;
  const fill = (list) => add.setOptions(
    [{ value: "", label: t("tr_add_language") }, ...list.filter((l) => !tr.favorites.includes(l)).map((l) => ({ value: l, label: l }))], "");
  if (translateLanguages) fill(translateLanguages);
  else invoke("list_translate_languages").then((list) => { translateLanguages = list; fill(list); }).catch(() => {});

  const target = picker({
    label: t("tr_target"), value: tr.target,
    options: tr.favorites.map((f) => ({ value: f, label: f })),
    onChange: (value) => save({ target: value }),
  });

  const modelId = tr.model ?? DEFAULT_TRANSLATE_MODEL;
  const model = translationPicker(modelId, id => save({model:id}));
  const preset = TRANSLATE_MODELS.find(m => m.id === modelId);
  if (!preset) model.load();
  const nextKey = tr.next_keys ? tr.next_keys.map(keyLabel).join("+") : null;

  const luna = modelId === "@preset/gpt-luna";
  const style = luna && tr.style === "raw" ? "chat" : tr.style;
  const tone = segmented(TONES.map((v) => ({ value: v, label: t("tone_" + v) })), style,
    (style) => save({ style }), t("tr_tone"));
  if (luna) tone.querySelector('[data-value="raw"]').disabled = true;
  const raw = style === "raw";
  const address = segmented(["auto", "formal", "informal"].map((v) => ({ value: v, label: t("address_" + v) })),
    raw ? "informal" : tr.formality, (formality) => save({ formality }), t("tr_address"));
  for (const b of address.children) b.disabled = raw;

  box.replaceChildren(
    row(t("tr_favorites"), t("tr_favorites_hint"), chips, add.el),
    row(t("tr_target"), nextKey ? t("tr_target_hint_key", { key: nextKey }) : t("tr_target_hint"), target.el),
    ...(app.settings.engine === "local" && app.settings.ai_cleanup.local_model ? [keyRow(app, "openrouter")] : []),
    row(t("tr_model"), preset ? t(preset.hint) : "OpenRouter", h("div.router-model", null, model.el)),
    row(t("tr_tone"), t("tone_hint_" + style), tone),
    row(t("tr_address"), t(raw ? "tr_address_raw" : "tr_address_hint"), address),
    ...readAloudRows(tr, save, app),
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

function renderCleanup(app, box, cleanups) {
  const cfg = app.settings;
  const ai = cfg.ai_cleanup;
  const basic = switchInput(cfg.basic_cleanup && !ai.enabled,
    (v) => app.update({ basic_cleanup: v }), t("basic_cleanup"));
  basic.querySelector("input").disabled = ai.enabled;
  // The service and the model stay visible while AI editing is off, so the choice is never hidden.
  const rows = [
    row(t("ai_cleanup"), t(ai.enabled ? "ai_on_hint" : "ai_off_hint"), switchInput(ai.enabled,
      (v) => app.update({ai_cleanup:{enabled:v}}), t("ai_cleanup"))),
    row(t("editor_source"), t("local_edit_hint"), segmented(
      [{value:"local",label:t("engine_local")},{value:"openrouter",label:"OpenRouter"}],
      ai.local_model ? "local" : "openrouter",
      (v) => app.update({ai_cleanup:{local_model:v==="local"?(ai.local_model ?? app.status.hardware.editor):null}}),
      t("editor_source"))),
  ];
  if (ai.local_model) {
    const list = h("ul.models");
    rows.push(list);
    loadModels(app, list, cleanups, true);
  } else {
    rows.push(routerModel(app, true));
    // With cloud recognition the OpenRouter key row already sits in the Recognition section.
    if (cfg.engine !== "openrouter") rows.push(keyRow(app, "openrouter"));
  }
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
  box.replaceChildren(
    row(t("output_mode"), hint,
      segmented([{ value: "paste", label: t("output_paste") }, { value: "type", label: t("output_type") }], cfg.output_mode,
        (output_mode) => app.update({ output_mode }), t("output_mode"))),
    row(t("keep_clipboard"), null, switchInput(cfg.keep_in_clipboard, (v) => app.update({ keep_in_clipboard: v }), t("keep_clipboard"))),
  );
}

// --- Behavior ---------------------------------------------------------------------------------

function renderBehavior(app, box) {
  const cfg = app.settings;
  const duckValue = h("span.value", null, Math.round(cfg.duck_audio.level * 100) + "%");
  const duckSlider = h("input", {
    type: "range", min: 0, max: 50, step: 5, value: Math.round(cfg.duck_audio.level * 100), "aria-label": t("duck"),
    disabled: !cfg.duck_audio.enabled,
    oninput: (e) => { duckValue.textContent = e.target.value + "%"; },
    onchange: (e) => app.update({ duck_audio: { level: Number(e.target.value) / 100 } }),
  });

  box.replaceChildren(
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
  );
}

// --- About ------------------------------------------------------------------------------------

/** Result of the last manual check while no update is pending: { text, bad } or null. */
let aboutResult = null;

function renderAbout(app, box) {
  const status = h("p.status-line", { role: "status" });
  // A version found by the background check shows at once; the button checks again.
  if (aboutResult?.bad) {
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
      const r = await invoke("check_update");
      app.newVersion = r.available ? r.version : null;
      aboutResult = { text: t("up_to_date"), bad: false };
    } catch (e) {
      // A build without update signing is not an error the user can fix: say it plainly.
      aboutResult = { text: errorText(e), bad: e?.code !== "update_unavailable" };
    }
    app.emit("update");
  } }, t("check_update"));

  box.replaceChildren(h("div.row", null,
    h("div.row-label", null, h("div.row-title", null, "Aerra Voice"), h("div.row-hint", null, t("version", { v: app.status.version }))),
    h("div.row-control", null, status, btn)));
}
