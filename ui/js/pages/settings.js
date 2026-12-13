// Settings: one scrolling page of sections with a table of contents on the left.

import { invoke, listen, bufferedEvents, keyLabel } from "../ipc.js";
import { t, getLanguage, errorText, modelName, modelNote } from "../i18n.js";
import { h, icon, iconButton, switchInput, segmented, keycaps, formatBytes } from "../dom.js";
import { recommendedModel } from "./setup.js";
import { picker } from "../picker.js";

const WHISPER_LANGS = "en ru uk af am ar as az ba be bg bn bo br bs ca cs cy da de el es et eu fa fi fo fr gl gu ha haw he hi hr ht hu hy id is it ja jw ka kk km kn ko la lb ln lo lt lv mg mi mk ml mn mr ms mt my ne nl nn no oc pa pl ps pt ro sa sd si sk sl sn so sq sr su sv sw ta te tg th tk tl tr tt ur uz vi yi yo yue zh".split(" ");
const PRIORITY_LANGS = 3;


const SECTIONS = ["engine", "language", "microphone", "hotkey", "text", "behavior", "about"];
const SECTION_TITLE = {
  engine: "s_engine", language: "s_language", microphone: "s_mic", hotkey: "s_hotkey",
  text: "s_text", behavior: "s_behavior", about: "s_about",
};

/** A labelled settings row. */
function row(title, hint, ...controls) {
  return h("div.row", null,
    h("div.row-label", null, h("div.row-title", null, title), hint ? h("div.row-hint", null, hint) : null),
    h("div.row-control", null, controls));
}

export function settingsPage(app) {
  const cleanups = [];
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
    hotkey: () => renderHotkey(app, boxes.hotkey, cleanups),
    text: () => {
      for(const dispose of editorCleanups.splice(0)) dispose();
      renderText(app, boxes.text, editorCleanups);
    },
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
    s === "engine" ? h("p.hint", null, t("s_engine_hint")) : null,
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
    if (kind !== "status" && kind !== "settings") return;
    if (engineKey() !== lastEngineKey) renderers.engine();
    if (kind !== "settings") return;
    const next = app.settings;
    if (previous.language !== next.language) renderers.language();
    if (previous.microphone !== next.microphone) renderers.microphone();
    if (previous.engine !== next.engine || previous.basic_cleanup !== next.basic_cleanup ||
        previous.ai_cleanup.prompt !== next.ai_cleanup.prompt || previous.ai_cleanup.model !== next.ai_cleanup.model || previous.ai_cleanup.local_model !== next.ai_cleanup.local_model || previous.ai_cleanup.enabled !== next.ai_cleanup.enabled || previous.output_mode !== next.output_mode) {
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
      for (const c of [...cleanups.splice(0), ...micCleanups.splice(0), ...engineCleanups.splice(0), ...editorCleanups.splice(0)]) c();
    },
  };
}

// --- Engine -----------------------------------------------------------------------------------

function routerModel(app, editing) {
  const title = t(editing ? "ai_quality" : "s_cloud_model");
  const hint = editing ? (app.settings.engine === "openrouter" ? t("ai_same_key") : null) : t("cloud_model_hint");
  const current = () => editing ? app.settings.ai_cleanup.model : app.settings.cloud_model;
  const update = id => app.update(editing ? {ai_cleanup:{model:id}} : {cloud_model:id});
  const container = h("div.router-model");
  const manual = h("button.link-btn", {type:"button", onclick:enter}, t("custom_id"));
  let options = [];
  const select = picker({
    label:title, value:current(), search:true, width:360, options:[],
    onChange:async id => { await update(id); sync(); },
  });
  function sync() {
    const id = current();
    const available = options.some(o => o.value === id) ? options : [{value:id,label:id}, ...options];
    select.setOptions(available, id);
  }
  function showList() {
    sync();
    container.replaceChildren(select.el, manual);
  }
  function enter() {
    const input = h("input.input", {value:current(), placeholder:"@preset/...", "aria-label":t("custom_id"), spellcheck:"false", autocomplete:"off"});
    const save = h("button.btn.small", {type:"button", onclick:async () => {
      if (save.disabled) return;
      const id = input.value.trim();
      const part = s => /^[a-z0-9][a-z0-9_.-]{0,95}$/i.test(s);
      const [author, model, ...extra] = id.split("/");
      if (extra.length || !model || !(author === "@preset" ? part(model) :
          part(author.replace(/^~/, "")) && model.length <= 150 && model.split(":").every(part))) {
        input.focus();
        app.toast(t("id_format"), "error");
        return;
      }
      input.disabled = cancel.disabled = save.disabled = true;
      if (await update(id)) showList();
      else { input.disabled = cancel.disabled = save.disabled = false; input.focus(); }
    }}, t("save"));
    const cancel = h("button.link-btn", {type:"button", onclick:showList}, t("cancel"));
    input.onkeydown = e => {
      if (e.key === "Enter") save.click();
      if (e.key === "Escape") { e.stopPropagation(); cancel.click(); }
    };
    container.replaceChildren(input, h("div.router-actions", null, cancel, save));
    input.focus();
    input.select();
  }
  showList();
  invoke(editing ? "list_cleanup_models" : "list_cloud_models").then(list => {
    options = list.map(m => ({
      value:m.id, label:m.name,
      hint:[m.latency_ms ? t("latency",{s:(m.latency_ms/1000).toLocaleString(getLanguage(),{maximumFractionDigits:1})}) : null, m.price_label].filter(Boolean).join(" · ") || null,
    }));
    sync();
  }).catch(e => { if (container.isConnected) app.toastError(e); });
  return row(title, hint, container);
}

function renderEngine(app, box, cleanups, rerender) {
  const cfg = app.settings;
  const engines = ["local", "openrouter"];
  const content = [
    row(t("s_engine"), null, segmented(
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
      side.append(h("span.tag.plain", null, t("active")));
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
  const wrap = h("div.row");
  const status = h("p.status-line", { role: "status" });

  async function render(editing = false) {
    let has = false;
    try { has = await invoke("has_api_key", { provider }); } catch (e) { app.toastError(e); }
    const title = h("div.row-label", null,
      h("div.row-title", null, t("s_api_key") + " · " + t("engine_" + provider)),
      has && !editing ? h("div.row-hint", null, t("key_saved")) : null,
      status);

    let controls;
    if (has && !editing) {
      controls = [
        h("button.btn.small", { type: "button", onclick: check }, t("check")),
        h("button.btn.small", { type: "button", onclick: () => render(true) }, t("replace")),
        h("button.btn.small.danger", { type: "button", onclick: async () => {
          try { await invoke("delete_api_key", { provider }); } catch (e) { app.toastError(e); }
          status.textContent = "";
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
    wrap.replaceChildren(title, h("div.row-control", null, controls));
  }

  async function check() {
    status.className = "status-line";
    status.textContent = "…";
    try {
      const r = await invoke("check_api_key", { provider });
      status.className = "status-line " + (r.ok ? "ok" : "bad");
      status.textContent = t(r.message_key);
    } catch (e) {
      status.className = "status-line bad";
      status.textContent = errorText(e);
    }
  }

  render();
  return wrap;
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

// --- Hotkey -----------------------------------------------------------------------------------

function keyId(code) {
  if (/^Key[A-Z]$/.test(code)) return code.slice(3).toLowerCase();
  if (/^Digit[0-9]$/.test(code)) return code.slice(5);
  if (/^F([1-9]|1[0-9]|2[0-4])$/.test(code)) return code.toLowerCase();
  return ({
    ControlLeft: "ctrl_l", ControlRight: "ctrl_r", AltLeft: "alt_l", AltRight: "alt_r",
    ShiftLeft: "shift_l", ShiftRight: "shift_r", MetaLeft: "win_l", MetaRight: "win_r",
    ArrowUp: "up", ArrowDown: "down", ArrowLeft: "left", ArrowRight: "right",
    Space: "space", CapsLock: "caps_lock", Insert: "insert", Pause: "pause",
  })[code];
}

function prefixWarning(keys) {
  const printable = keys.filter((id) => id === "space" || /^[a-z0-9]$/.test(id));
  if (keys.length < 2 || !printable.length) return "";
  return t(printable.length > 1 ? "hotkey_printable" : "hotkey_order");
}

let lastTicket = 0;
function nextTicket() {
  // Keep the ordering across main-window reloads as well as picker reopens.
  let previous = lastTicket;
  try { previous = Math.max(previous, Number(sessionStorage.getItem("pickerTicket")) || 0); } catch {}
  lastTicket = Math.max(previous + 1, Date.now() * 1000);
  try { sessionStorage.setItem("pickerTicket", String(lastTicket)); } catch {}
  return lastTicket;
}

function renderHotkey(app, box, cleanups) {
  const cfg = app.settings;
  const hint = h("span");
  function describe(keys) {
    hint.textContent = [t("home_cancel"), prefixWarning(keys)].filter(Boolean).join(" ");
  }
  describe(cfg.hotkey.keys);
  const caps = h("span", null, keycaps(app.status.hotkey_label));
  const lockCaps = h("span", null, keycaps(keyLabel(cfg.hotkey.lock_key)));
  const change = h("button.btn.small", { type: "button", onclick: () => capture(false) }, t("hotkey_change"));
  const changeLock = h("button.btn.small", { type: "button", onclick: () => capture(true) }, t("hotkey_change"));

  let closePicker;
  cleanups.push(() => closePicker?.());

  function capture(forLock) {
    if (closePicker) return;
    const ticket = nextTicket();
    const title = t(forLock ? "lock_key" : "s_hotkey");
    const preview = h("div.capture", { "aria-live": "polite" }, t("hotkey_press"));
    const cancel = h("button.btn", { type: "button", onclick: close }, t("cancel"));
    const save = h("button.btn.primary", { type: "button", disabled: true, onclick: commit }, t("save"));
    const guidance = h("p", { "aria-live": "polite" }, t(forLock ? "lock_key_hint" : "hotkey_hint"));
    const dialog = h("dialog.hotkey-picker", { "aria-label": title },
      h("h2", null, title), guidance, preview,
      h("div.picker-actions", null, cancel, save));
    let pending = true;
    let candidate;
    let off;
    let armed = false;
    let ready = false;
    const queued = [];
    const timeout = setTimeout(close, 30000);

    function stop() {
      if (!pending) return;
      pending = false;
      clearTimeout(timeout);
      off?.();
      window.removeEventListener("keydown", keyboard, true);
      window.removeEventListener("keyup", keyboard, true);
      window.removeEventListener("blur", close);
      if (armed) invoke("cancel_capture", { ticket }).catch(app.toastError);
    }

    function close() {
      stop();
      dialog.close();
      dialog.remove();
      closePicker = null;
    }

    function finish(keys) {
      if (!pending) return;
      stop();
      const hotkey = app.settings.hotkey;
      if (forLock && keys.length !== 1) {
        preview.textContent = t("lock_single");
        return;
      }
      if (forLock ? hotkey.keys.includes(keys[0]) : keys.includes(hotkey.lock_key)) {
        preview.textContent = t("lock_conflict");
        return;
      }
      candidate = keys;
      const warning = !forLock && prefixWarning(keys);
      if (warning) guidance.textContent = warning;
      preview.replaceChildren(keycaps(keys.map(keyLabel).join(" + ")));
      save.disabled = false;
      save.focus();
    }

    async function commit() {
      if (!candidate || save.disabled) return;
      save.disabled = true;
      change.disabled = changeLock.disabled = true;
      close();
      try {
        const hotkey = forLock ? { lock_key: candidate[0] } : { keys: candidate };
        const saved = await app.update({ hotkey });
        if (saved) {
          describe(saved.hotkey.keys);
          caps.replaceChildren(keycaps(saved.hotkey.keys.map(keyLabel).join(" + ")));
          lockCaps.replaceChildren(keycaps(keyLabel(saved.hotkey.lock_key)));
        }
      } finally {
        change.disabled = changeLock.disabled = false;
      }
    }

    // Some input routes reach the focused WebView without passing the global hook.
    function keyboard(e) {
      e.preventDefault();
      e.stopImmediatePropagation();
      if (e.code === "Escape") return close();
      const id = keyId(e.code);
      if (!id) return;
      if (e.repeat) return;
      const input = { id, down: e.type === "keydown" };
      if (ready) forward(input);
      else queued.push(input);
    }

    function forward(input) {
      invoke("capture_key", { ...input, ticket }).catch((e) => {
        if (pending) { close(); app.toastError(e); }
      });
    }

    async function start() {
      try {
        off = await listen("hotkey_preview", ({ ticket: source, label }) => {
          if (!pending || source !== ticket) return;
          if (!label) {
            ready = true;
            queued.splice(0).forEach(forward);
          } else {
            preview.replaceChildren(keycaps(label));
          }
        });
        if (!pending) return off();
        armed = true;
        const keys = await invoke("capture_hotkey", { ticket });
        armed = false;
        finish(keys);
      } catch (e) {
        if (!pending) return;
        armed = false;
        close();
        if (e?.code !== "cancelled") app.toastError(e);
      }
    }

    closePicker = close;
    dialog.addEventListener("cancel", (e) => { e.preventDefault(); close(); });
    box.append(dialog);
    dialog.showModal();
    window.addEventListener("keydown", keyboard, true);
    window.addEventListener("keyup", keyboard, true);
    window.addEventListener("blur", close);
    start();
  }

  box.replaceChildren(
    row(t("hotkey_key"), hint, caps, change),
    row(t("lock_key"), t("lock_key_help"), lockCaps, changeLock),
    row(t("hotkey_mode"), null,
      segmented([{ value: "ptt", label: t("hotkey_ptt") }, { value: "toggle", label: t("hotkey_toggle") }], cfg.hotkey.mode,
        (mode) => app.update({ hotkey: { mode } }), t("s_hotkey"))),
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

function renderText(app, box, cleanups) {
  const cfg = app.settings;
  const ai = cfg.ai_cleanup;
  const basic = switchInput(cfg.basic_cleanup && !ai.enabled,
    (v) => app.update({ basic_cleanup: v }), t("basic_cleanup"));
  basic.querySelector("input").disabled = ai.enabled;
  const rows = [
    row(t("basic_cleanup"), ai.enabled ? t("basic_inactive") : null, basic),
    row(t("ai_cleanup"), t("local_edit_hint"), switchInput(ai.enabled,
      (v) => app.update({ai_cleanup:{enabled:v}}), t("ai_cleanup"))),
  ];
  {
    rows.push(row(t("editor_source"),null,segmented(
      [{value:"local",label:t("engine_local")},{value:"openrouter",label:"OpenRouter"}],
      ai.local_model ? "local":"openrouter",
      (v)=>app.update({ai_cleanup:{local_model:v==="local"?app.status.hardware.editor:null}}),t("editor_source"))));
  }
  if(ai.enabled && ai.local_model){
    const list=h("ul.models");
    rows.push(list);
    loadModels(app,list,cleanups,true);
  }
  if (ai.enabled && !ai.local_model) {
    rows.push(routerModel(app, true));
    // With cloud recognition the OpenRouter key row already sits in the Recognition section.
    if (cfg.engine !== "openrouter") rows.push(keyRow(app, "openrouter"));
  }
  if (ai.enabled) {
    const button = h("button.btn.small", { type: "button", onclick: () => editPrompt(app, button) }, t("prompt_edit"));
    rows.push(row(t("prompt_title"), t(ai.prompt ? "prompt_custom" : "prompt_builtin"), button));
  }
  const remote = cfg.engine === "openrouter" || (ai.enabled && !ai.local_model);
  const hint = cfg.output_mode === "type" && (remote || ai.enabled)
    ? t(remote ? "editor_cloud_live" : "editor_live") : null;
  rows.push(
    row(t("output_mode"), hint,
      segmented([{ value: "paste", label: t("output_paste") }, { value: "type", label: t("output_type") }], cfg.output_mode,
        (output_mode) => app.update({ output_mode }), t("output_mode"))),
    row(t("keep_clipboard"), null, switchInput(cfg.keep_in_clipboard, (v) => app.update({ keep_in_clipboard: v }), t("keep_clipboard"))),
  );
  box.replaceChildren(...rows);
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
    row(t("duck"), null, duckSlider, duckValue,
      switchInput(cfg.duck_audio.enabled, (v) => { duckSlider.disabled = !v; app.update({ duck_audio: { enabled: v } }); }, t("duck"))),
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

function renderAbout(app, box) {
  const status = h("p.status-line", { role: "status" });
  const btn = h("button.btn.small", { type: "button", onclick: async () => {
    btn.disabled = true;
    status.className = "status-line";
    status.textContent = "…";
    try {
      const r = await invoke("check_update");
      if (!r.available) { status.textContent = t("up_to_date"); return; }
      status.replaceChildren(t("update_found", { v: r.version }), " ",
        h("button.link-btn", { type: "button", onclick: async (event) => {
        const install = event.currentTarget;
        if (install.disabled) return;
        install.disabled = btn.disabled = true;
        try { await invoke("install_update"); }
        catch (error) { app.toastError(error); }
        finally { install.disabled = btn.disabled = false; }
      } }, t("install_update")));
    } catch (e) {
      status.className = "status-line bad";
      status.textContent = errorText(e);
    } finally {
      btn.disabled = false;
    }
  } }, t("check_update"));

  box.replaceChildren(h("div.row", null,
    h("div.row-label", null, h("div.row-title", null, "Aerra Voice"), h("div.row-hint", null, t("version", { v: app.status.version }))),
    h("div.row-control", null, status, btn)));
}
