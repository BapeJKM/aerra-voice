// Subtitles: choose a source and a look on the TV set, run the captions, read, export and keep their text.

import { invoke, isMock, listen } from "../ipc.js";
import { errorText, getLanguage, modelName, t } from "../i18n.js";
import { h, icon, iconButton, segmented, switchInput } from "../dom.js";
import { picker } from "../picker.js";
import { speechLanguages } from "./settings.js";
import { translationControls, modelPicker, routerId } from "../translate-models.js";
import { editor, glyph, looksRow, newer } from "../captions/controls.js";
import { selectionIn, studySpeaker } from "../captions/study.js";
import { CHANNELS, clock, tvSet } from "../captions/tv.js";
import { log, transcript, dateLabel } from "../captions/transcript.js";
import { langCode } from "../translator/speak.js";
import { sound, warm } from "../sound.js";

// ---- The snapshot outlives the page: captions keep running while the user is elsewhere.
let status = { session: 0, phase: "off" };
const watchers = new Set();
const tell = (kind, data) => { for (const fn of [...watchers]) fn(kind, data); };

/** Subscribe once at start. Resolves when the current state is known. */
export async function watchCaptions(app) {
  await listen("caption_log_changed", ({ session }) => tell("log", session));
  await listen("caption_review", ({ session }) => {
    if (session !== status.session || status.phase === "off") return;
    if (document.body.dataset.page === "subtitles") tell("review");
    else app.go("subtitles");
  });
  await listen("caption_state", (next) => {
    if (!newer(status, next)) return;
    status = next;
    tell("state");
  });
  const now = await invoke("caption_status");
  if (newer(status, now)) status = now;
  // The browser preview can show the real overlay on top of the page with ?overlay.
  if (isMock && new URLSearchParams(location.search).has("overlay")) {
    const { attach } = await import("../captions/overlay.js");
    const host = h("div.cc-window.cc-mock");
    document.body.append(host);
    await attach(host);
  }
}
const command = (action) => invoke("control_captions", { session: status.session, action });

// The choices live in settings.captions. One of several running copies of a program is known only by its process.
let instance;
const GROUPS = { app: "apps", tab: "tab", microphone: "mic", system: "monitor" };
// These models detect the language themselves and accept no language.
const detects = (id) => /^(parakeet-|ribbon-1$|nemotron-35$|gigaam-ml-2$)/.test(id);

const TONES = ["#4f86ee", "#7a6be0", "#3b9ad0", "#4aa587", "#d08a43", "#c96a86", "#5f7fa8", "#8c74c9"];

/** Fewest invented captions and nearly all the words of the seven models measured (docs/caption-noise.md). */
const RECOMMENDED = "parakeet-ultra";
const RECOMMENDED_LANGUAGES = new Set("auto bg hr cs da nl en et fi fr de el hu it lv lt mt pl pt ro ru sk sl es sv uk".split(" "));

export function subtitlesPage(app) {
  warm("ui");
  let disposed = false;
  const chosen = app.settings.captions;
  let { show, engine, read_aloud: readAloud, program, microphone, translate_model: translateModel } = chosen;
  let model = chosen.local_model ?? app.settings.local_model;
  let cloudModel = chosen.cloud_model ?? app.settings.cloud_model;
  let target = chosen.target ?? app.settings.translate.target;
  // The dictation language says nothing about a video. Inherit it only for models that need one.
  let language = chosen.language ?? (detects(model) ? "auto" : app.settings.language);
  let group = GROUPS[chosen.source];
  const efforts = { ...app.settings.translate.reasoning, ...chosen.reasoning };
  const keep = (captions) => app.update({ captions });
  const lists = { apps: null, mic: null, tab: [{ id: "tab", name: "Aerra Translator" }], monitor: [{ id: "system", name: t("cc_system") }] };
  let speechModels = [], modelsReady = false, modelError = "", starting = false, startError = "";
  let offline = app.settings.translate.local_model;
  const running = () => status.phase !== "off";
  const channel = () => (running() ? GROUPS[status.kind] : group);
  function current() {
    const list = lists[group];
    if (!list || group === "tab" || group === "monitor") return list?.[0];
    if (group === "mic") return microphone ? list.find((m) => m.id === microphone.id)
      : list.find((m) => m.id === app.settings.microphone) || list.find((m) => m.is_default) || list[0];
    if (!program) return list.find((a) => a.id === instance) || list[0];
    return list.find((a) => a.id === instance && a.exe === program.exe) || list.find((a) => a.exe === program.exe);
  }

  // ---- The set
  const tv = tvSet({
    onChannel(id) {
      if (running()) return;
      group = id;
      keep({ source: Object.keys(GROUPS).find((kind) => GROUPS[kind] === id) });
      startError = "";
      fetchSource();
      draw();
    },
    // Choosing the open channel again looks for new devices and programs.
    onRefresh() {
      if (running() || !["apps", "mic"].includes(group)) return;
      lists[group] = null;
      startError = "";
      fetchSource();
      draw();
    },
    onPower: () => (running() ? act("stop") : start()),
    onPause: () => act(status.phase === "paused" ? "resume" : "pause"),
    onStyle() { syncLook(); if (!details.hidden) expand(); },
    onWord: translateWord,
  });
  async function act(action) {
    closeWord();
    try { await command(action); } catch (e) { app.toastError(e); }
  }
  function sceneOf() {
    const id = channel();
    if (id !== "apps") return { tab: "tab", mic: "mic", monitor: "desktop" }[id];
    const item = running() ? { name: status.source, browser: /chrome|edge|firefox|opera|brave|vivaldi|browser/i.test(status.source) } : current();
    return item && !item.browser && /zoom|teams|discord|telegram|whatsapp|skype|slack|meet|viber|signal|remote/i.test(item.name) ? "call" : "film";
  }

  // ---- Source
  const cards = h("div.tv-sources", { role: "group", "aria-label": t("cc_source") });
  const hint = h("p.hint", { role: "status" });
  let pressing = false;
  const events = new AbortController();
  cards.addEventListener("pointerdown", () => { pressing = true; });
  for (const type of ["pointerup", "pointercancel"]) window.addEventListener(type, () => { pressing = false; }, { signal: events.signal });
  function choose(item) {
    const before = sceneOf(), same = current()?.id === item.id;
    if (same && (group === "mic" ? microphone : program)) return;
    if (group === "mic") keep({ microphone: microphone = { id: item.id, name: item.name } });
    else {
      instance = item.id;
      keep({ program: program = { exe: item.exe, name: item.name } });
    }
    if (same) return;
    startError = "";
    sound.play("switch");
    draw();
    if (before !== "film" || sceneOf() !== "film") tv.flicker();
    tv.hud(item.name, 1400);
  }
  function renderSources() {
    const focused = cards.contains(document.activeElement) ? document.activeElement.dataset.id : null;
    cards.dataset.group = group;
    cards.setAttribute("aria-busy", String(!lists[group]));
    const list = lists[group], item = current();
    if (group === "tab" || group === "monitor") {
      cards.replaceChildren(h("div.tv-note", null, glyph(group === "tab" ? "tab" : "phones"), h("p", null, t(group === "tab" ? "cc_tab_hint" : "cc_system_only"))));
    } else {
      cards.replaceChildren(...(list || []).map((source, i) => h("button.tv-source", { type: "button", "data-id": source.id, "aria-pressed": String(source === item),
        title: [source.name, group === "mic" ? source.is_default && t("mic_default") : t(source.browser ? "cc_all_tabs" : source.audible ? "cc_app_sound" : "cc_app_quiet")].filter(Boolean).join(" · "),
        onclick: () => choose(source) },
      group === "mic" ? glyph("mic") : source.icon ? h("img", { src: source.icon, alt: "" }) : h("b", { style: "--tone:" + TONES[i % TONES.length], "aria-hidden": "true" }, source.name.trim().charAt(0).toUpperCase()),
      h("span", null, source.name), source.audible && h("em", { role: "img", "aria-label": t("cc_app_sound") }, h("i"), h("i"), h("i")))));
      if (focused) cards.querySelector(`[data-id="${CSS.escape(focused)}"]`)?.focus({ preventScroll: true });
    }
    const again = () => h("button.link-btn", { type: "button", onclick: () => { lists.apps = lists.mic = null; startError = ""; fetchSource(); loadModels(); } }, t("cc_refresh"));
    hint.classList.toggle("bad", !!startError);
    if (startError) hint.replaceChildren(startError);
    else if (!list) hint.replaceChildren(t("alt_loading"));
    else if (group === "tab") hint.replaceChildren(t("cc_tab_only"));
    else if (group === "monitor") hint.replaceChildren();
    else if (!item) {
      const gone = group === "mic" ? microphone : program;
      hint.replaceChildren(gone ? t(group === "mic" ? "cc_mic_gone" : "cc_app_gone", { name: gone.name }) : t(group === "mic" ? "no_microphone" : "cc_no_apps"), " ", again());
    }
    else hint.replaceChildren(t(group === "mic" ? "cc_only" : item.browser ? "cc_all_tabs" : item.audible ? "cc_app_only" : "cc_app_wait"));
  }
  // Fetch only the open channel. A late reply cannot replace another one.
  const fetching = new Set();
  async function fetchSource() {
    const key = group;
    if (lists[key] || fetching.has(key)) return draw();
    fetching.add(key);
    try {
      const items = await invoke(key === "apps" ? "list_caption_apps" : "list_microphones");
      if (disposed) return;
      lists[key] = items;
      if (key === "apps" && !program) instance ??= items[0]?.id;
    } catch { if (!disposed) lists[key] = []; }
    finally { fetching.delete(key); }
    if (!disposed && group === key) draw();
  }
  // Programs start and stop playing while the page is open. Keep the list current without moving the choice or the focus.
  let polling = false;
  const refresher = setInterval(async () => {
    if (running() || group !== "apps" || !lists.apps || polling || pressing || document.hidden) return;
    polling = true;
    const items = await invoke("list_caption_apps").catch(() => null);
    polling = false;
    if (!items || disposed || running() || group !== "apps" || pressing) return;
    const print = (list) => list.map((a) => a.id + a.audible).join();
    if (print(items) === print(lists.apps)) return;
    lists.apps = items;
    if (!program) instance ??= items[0]?.id;
    draw();
  }, 2000);

  // ---- Speech and translation
  const row = (label, control, extra = "") => h("div.tv-row" + extra, null, h("span", null, label), control);
  const change = (apply) => (value) => { keep(apply(value)); syncOptions(); };
  const speechMenu = picker({ label: t("s_rec_language"), value: language, search: true, options: speechLanguages(),
    onChange: change((value) => { tv.languages(value, target); return { language: language = value }; }) });
  const modelMenu = picker({ label: t("cc_model"), value: model, options: [{ value: model, label: modelName(model) }],
    // The language shown stays the language used, also where it was only inherited until now.
    onChange: change((value) => ({ local_model: model = value, language })) });
  const cloudMenu = modelPicker({ label: t("s_cloud_model"), value: cloudModel, valid: routerId, command: "list_cloud_models",
    onChange: (id) => keep({ cloud_model: cloudModel = id }), map: (m) => ({ value: m.id, label: m.name, hint: m.price_label }) });
  const modelSlot = h("div.tv-model", null, modelMenu.el);
  const engines = segmented(["local", "openrouter"].map((value) => ({ value, label: t("engine_" + value) })), engine, change((value) => ({ engine: engine = value })), t("s_engine"));
  const aloud = switchInput(readAloud, change((value) => ({ read_aloud: readAloud = value })), t("cc_speech"));
  aloud.title = app.settings.translate.speech_model || t("speech_builtin");
  const modes = segmented(["original", "translation", "both"].map((value) => ({ value, label: t("cc_" + value) })), show,
    (value) => { keep({ show: show = value }); tv.setShow(value); syncOptions(); syncLook(); if (!details.hidden) expand(); }, t("cc_show"));
  const targets = () => [...new Set([...app.settings.translate.favorites, app.settings.translate.target, target].filter(Boolean))].map((name) => ({ value: name, label: name }));
  const targetMenu = picker({ label: t("cc_target"), value: target, search: true, wholeRows: true, options: targets(),
    onOpen: async () => {
      const languages = await invoke("list_translate_languages").catch(() => []);
      if (disposed) return;
      targetMenu.setOptions([...new Set([...app.settings.translate.favorites, ...languages, target])].map((name) => ({ value: name, label: name })), target);
    },
    onChange: change((value) => { tv.languages(language, value); return { target: target = value }; }) });
  const makeTranslator = () => translationControls(offline || translateModel, efforts, (id, level) => {
    if (level) {
      efforts[id] = level;
      keep({ reasoning: { [id]: level } });
    } else if (id !== translateModel) {
      // The consent was given for the other translator. The backend withdraws it too.
      consent.checked = false;
      keep({ translate_model: translateModel = id });
    }
  }, true);
  let translator = makeTranslator();
  const translatorSlot = h("div.tv-model", null, translator.el, translator.effort);
  const contextSwitch = switchInput(chosen.share_context, (value) => keep({ share_context: value }), t("cc_context"));
  const consent = contextSwitch.querySelector("input");
  const contextRow = row(t("tv_context"), contextSwitch);
  contextRow.title = t("cc_context");
  const translated = [row(t("tv_target"), targetMenu.el), row(t("tv_translator"), translatorSlot), contextRow];
  const cost = h("p.hint", { role: "status" });
  const options = h("div.tv-options", null,
    h("section", null, h("h2", null, t("tv_listen")), row(t("s_rec_language"), speechMenu.el), row(t("tv_engine"), engines), row(t("tv_model"), modelSlot), row(t("tv_aloud"), aloud)),
    h("section", null, h("h2", null, t("tv_display")), row("", modes, ".wide"), translated));
  /** Another window can switch between the local and the cloud translator while this page is open. */
  function onSettings() {
    if (offline === app.settings.translate.local_model) return;
    offline = app.settings.translate.local_model;
    translator.close?.();
    translator = makeTranslator();
    translatorSlot.replaceChildren(translator.el, translator.effort);
    consent.checked = false;
    syncOptions();
  }
  function syncOptions() {
    const local = engine === "local";
    const menu = local ? modelMenu.el : cloudMenu.el;
    if (modelSlot.firstChild !== menu) modelSlot.replaceChildren(menu);
    if (!local) cloudMenu.load();
    modelMenu.el.querySelector("button").disabled = !modelsReady || !speechModels.length;
    for (const el of translated) el.inert = show === "original";
    // Nothing leaves the computer with a local translator, so there is nothing to agree to.
    contextRow.hidden = !!offline;
    const problem = local && (modelError || (modelsReady && !speechModels.includes(model) && t("cc_model_gone", { name: modelName(model) })));
    cost.classList.toggle("bad", !!problem);
    cost.textContent = problem || [
      local && detects(model) && t(language !== "auto" && show !== "original" ? "cc_auto_source" : "cc_auto_only"),
      !local && t("cc_cloud_cost"), show !== "original" && !offline && t("cc_translation_cost"),
      readAloud && t(show === "original" ? "cc_read_original" : "cc_read_translation"), readAloud && group === "mic" && t("cc_headphones"),
    ].filter(Boolean).join(" ");
    if (modelError) cost.append(" ", h("button.link-btn", { type: "button", onclick: loadModels }, t("cc_refresh")));
    sync();
  }
  // Start only with a model whose files are known to be complete. The status already vouches for the one dictation uses.
  function loadModels() {
    modelError = "";
    invoke("list_models", { editing: false }).then((models) => {
      if (disposed) return;
      speechModels = models.filter((m) => m.installed).map((m) => m.id);
      // Only a model nobody chose here may be replaced. A chosen one stays, and the page says that it is missing.
      if (!app.settings.captions.local_model) {
        if (speechModels.includes(RECOMMENDED) && RECOMMENDED_LANGUAGES.has(chosen.language ?? app.settings.language)) model = RECOMMENDED;
        else if (!speechModels.includes(model)) model = speechModels[0] ?? model;
        // The language was only inherited for the model shown before.
        if (!app.settings.captions.language) {
          language = detects(model) ? "auto" : app.settings.language;
          speechMenu.setOptions(speechLanguages(), language);
        }
      }
      modelsReady = true;
      modelMenu.setOptions([...new Set([...(speechModels.includes(RECOMMENDED) ? [RECOMMENDED] : []), model, ...speechModels])]
        .map((id) => ({ value: id, label: modelName(id), hint: id === RECOMMENDED ? t("recommended") : "" })), model);
      syncOptions();
    }).catch((e) => {
      if (disposed) return;
      modelError = errorText(e);
      syncOptions();
    });
  }
  const vouched = () => app.settings.engine === "local" && model === app.settings.local_model && app.status.engine === "local" && app.status.engine_ready;
  const ready = () => !starting && !!current() && (engine !== "local" || (modelsReady ? speechModels.includes(model) : vouched()));

  async function start() {
    const source = current();
    if (!source || !ready()) return;
    starting = true;
    startError = "";
    sync();
    // What was only suggested becomes the choice once it is used.
    const used = {};
    if (group === "apps" && !program) used.program = program = { exe: source.exe, name: source.name };
    if (engine === "local" && !app.settings.captions.local_model && model !== app.settings.local_model) used.local_model = model;
    if (Object.keys(used).length) keep(used);
    try {
      await invoke("start_captions", { kind: { apps: "app", tab: "tab", mic: "microphone", monitor: "system" }[group],
        share_context: show !== "original" && !offline && consent.checked, read_aloud: readAloud,
        device: source.id, source: source.name, language, engine,
        model: engine === "local" ? model : null, cloud_model: engine === "openrouter" ? cloudModel : null,
        effort: show === "original" ? null : translator.level(),
        show, target: show === "original" ? null : target,
        translate_model: show === "original" || offline ? null : translateModel });
    } catch (e) {
      if (disposed) return;
      startError = errorText(e);
      if (e?.code === "app_closed") { lists.apps = null; fetchSource(); }
      if (e?.code === "model_checking") loadModels();
    } finally {
      starting = false;
      if (!disposed) draw();
    }
  }

  // ---- Broadcast. The page hears of new lines and reads them from the log, the overlay gets them directly.
  let text = null; // the open transcript, live or saved
  let shown = { original: 0, translation: 0 }, elapsed = 0, since = 0;
  function feed(rows) {
    const last = rows.at(-1);
    if (!last || !running()) return;
    elapsed = Math.max(elapsed, last.end_ms / 1000);
    if (["listening", "paused"].includes(status.phase)) {
      if (!shown.original && !shown.translation) {
        // Joined in the middle: begin with the newest line instead of replaying the whole log.
        shown = { original: last.index - 1, translation: last.index - 1 };
        tv.clear();
      }
      for (const line of rows) {
        if (status.show !== "translation" && line.index > shown.original) { shown.original = line.index; tv.append("original", line.original, line.index); }
        if (status.show !== "original" && line.translation && line.index > shown.translation) { shown.translation = line.index; tv.append("translation", line.translation, line.index); }
      }
    }
  }
  const ticker = setInterval(() => {
    if (status.phase !== "listening" || document.hidden) return;
    const now = performance.now();
    elapsed += (now - since) / 1000;
    since = now;
    tv.time("▶ " + clock(elapsed));
  }, 500);
  let session = 0, phase = "off", notice = null;
  function onState() {
    closeWord();
    const was = phase;
    phase = status.phase;
    if (running() && was === "off") {
      shown = { original: 0, translation: 0 };
      elapsed = 0;
      opened = null;
      openText();
    } else if (running() && session !== status.session) text?.update(status);
    if (!running() && was !== "off") {
      text?.dispose();
      text = null;
      if (!details.hidden) expand();
      loadShelf(true);
    }
    session = status.session;
    since = performance.now();
    tv.setShow(running() ? status.show : show);
    draw();
    if (running() && status.error_key) tv.message(t(status.error_key));
    else if (phase === "starting") tv.message(t(status.kind === "tab" ? "cc_tab_wait" : "cc_starting"));
    else if (phase === "listening" && status.notice_key) tv.message(t(status.notice_key));
    else if (phase === "listening" && !shown.original && !shown.translation) tv.message(t("cc_listening"));
    // Sound came back: the line about the muted program goes away.
    else if (notice && !status.notice_key) tv.clear();
    notice = running() ? status.notice_key : null;
    if (phase === "paused") tv.time("❚❚ " + clock(elapsed));
    else if (phase !== "listening") tv.time("");
  }

  // ---- A click on a word opens its translation
  const speaker = studySpeaker();
  let word = 0;
  function closeWord() {
    word++;
    speaker.stop();
    return tv.closeCard();
  }
  async function translateWord(kind, el, found) {
    if (!["listening", "paused"].includes(status.phase)) return;
    closeWord();
    tv.hold();
    const node = el.firstChild;
    if (node?.data !== found.text) return tv.closeCard();
    const selection = window.getSelection(), range = document.createRange();
    range.setStart(node, found.start);
    range.setEnd(node, found.end);
    selection.removeAllRanges();
    selection.addRange(range);
    const picked = selectionIn(el, selection, tv.context(kind));
    selection.removeAllRanges();
    if (!picked) return;
    const id = ++word;
    const answer = h("span", { dir: "auto", role: "status" }, t("alt_loading"));
    const listenBtn = iconButton("speaker", t("quick_listen"), () => speaker.play(listenBtn, picked.term, from));
    const save = h("button.btn.small.primary", { type: "button", disabled: true }, icon("book"), t("study_save"));
    tv.openCard(kind, h("div", null, h("strong", { dir: "auto" }, picked.term), answer), listenBtn, save,
      iconButton("x", t("cc_close"), () => { closeWord(); el.focus({ preventScroll: true }); }));
    let from = null;
    try {
      const languages = await invoke("study_languages");
      const code = (kind === "translation" ? langCode(status.target) : status.language)?.split("-")[0];
      from = languages.find((name) => langCode(name)?.split("-")[0] === code) ?? null;
      const into = kind === "original" && languages.includes(status.target) && status.target !== from ? status.target : languages.find((name) => name !== from);
      if (!into) return closeWord();
      const result = await invoke("study_translate", { ...picked, target: into });
      if (id !== word || disposed) return;
      answer.textContent = result.translation;
      from = result.detected || from;
      save.disabled = false;
      save.onclick = async () => {
        save.disabled = true;
        try {
          await invoke("study_words", { action: "save", session: status.session, entry: { term: picked.term, target: into, translation: result.translation,
            example: picked.before + picked.term + picked.after, source: "", dated: false, detected: result.detected ?? from } });
          sound.pen();
          save.replaceChildren(icon("check"), t("tv_in_dictionary"));
        } catch (e) { save.disabled = false; answer.textContent = errorText(e); }
        tv.place();
      };
      save.focus({ preventScroll: true });
    } catch (e) { if (id === word) answer.textContent = errorText(e); }
    if (id === word) tv.place();
  }
  document.addEventListener("keydown", (e) => { if (e.key === "Escape") closeWord(); }, { signal: events.signal });

  // ---- Look
  const looks = looksRow(() => tv.style, () => {
    sound.play("switch");
    tv.commit();
  });
  const details = h("div.tv-details", { hidden: true });
  const expand = () => details.replaceChildren(editor(tv.style, running() ? status.show : show, () => { tv.place(); tv.syncKnobs(); syncLook(); },
    undefined, details.querySelector(".segmented [aria-checked=true]")?.dataset.value));
  const more = h("button.link-btn", { type: "button", "aria-expanded": "false", onclick: () => {
    details.hidden = !details.hidden;
    more.setAttribute("aria-expanded", String(!details.hidden));
    more.textContent = t(details.hidden ? "tv_details" : "tv_less");
    if (!details.hidden) expand();
  } }, t("tv_details"));
  const home = h("button.link-btn", { type: "button", onclick: () => {
    tv.style.positions.original = tv.style.positions.translation = null;
    sound.play("switch");
    tv.commit();
  } }, t("tv_home"));
  function syncLook() {
    looks.sync();
    home.hidden = !tv.style.positions.original && !tv.style.positions.translation;
  }
  const appearance = h("section.tv-look", null, h("div.box-head", null, h("h2", null, t("cc_style")), h("div", null, home, more)), looks, details);

  // ---- Saved broadcasts on a shelf
  const shelf = h("div.tv-shelf");
  const reader = h("div.tv-reader");
  let tapes = null, opened = null;
  async function loadShelf(stopped = false) {
    try {
      const before = new Set((tapes || []).map((tape) => tape.id));
      const list = await log({ action: "list" });
      if (disposed) return;
      tapes = list.map((tape) => ({ ...tape, fresh: stopped && !before.has(tape.id) }));
      if (opened && !tapes.some((tape) => tape.id === opened)) { opened = null; openText(); }
      renderShelf();
    } catch (e) { if (!disposed) shelf.replaceChildren(h("p.hint", { role: "alert" }, errorText(e))); }
  }
  function renderShelf() {
    if (!tapes) return;
    if (!tapes.length) return shelf.replaceChildren(h("p.hint", null, t("tv_empty")));
    const lang = getLanguage();
    shelf.replaceChildren(...tapes.map((tape, i) => {
      const when = new Date(tape.started_ms);
      const label = dateLabel(tape.started_ms);
      let asked = 0;
      const restore = () => { remove.classList.remove("sure"); remove.replaceChildren(icon("trash")); name(t("cc_remove") + " " + label); };
      const name = (value) => { remove.title = value; remove.setAttribute("aria-label", value); };
      const remove = iconButton("trash", t("cc_remove") + " " + label, async () => {
        if (!remove.classList.contains("sure")) {
          // The first press asks, the second one deletes. Leaving the button cancels.
          remove.classList.add("sure");
          remove.replaceChildren(t("cc_remove") + "?");
          name(t("cc_remove") + " " + label + "?");
          asked = performance.now();
          return;
        }
        if (performance.now() - asked < 350) return; // A double click is not an answer.
        try {
          await log({ action: "delete", id: tape.id });
          sound.play("discard");
        } catch (e) { app.toastError(e); }
        loadShelf();
      });
      remove.addEventListener("blur", restore);
      const card = h("div.tape", { style: "--tone:" + TONES[i % 5], class: [tape.fresh && "fresh", opened === tape.id && "open"].filter(Boolean).join(" ") },
        h("button.tape-body", { type: "button", "aria-label": t("tv_open") + " " + label, "aria-pressed": String(opened === tape.id), onclick: () => {
          opened = opened === tape.id ? null : tape.id;
          sound.play("channel");
          openText();
          renderShelf();
          if (opened) text.el.scrollIntoView({ block: "nearest", behavior: matchMedia("(prefers-reduced-motion: reduce)").matches ? "auto" : "smooth" });
        } }, h("span.sticker", null, h("strong", null, when.toLocaleDateString(lang, { day: "numeric", month: "long" })),
          h("small", null, when.toLocaleDateString(lang, { weekday: "long" }) + " · " + when.toLocaleTimeString(lang, { hour: "2-digit", minute: "2-digit" }))),
        h("span.window", { "aria-hidden": "true" }, h("i"), h("i"))), remove);
      tape.fresh = false;
      return card;
    }));
  }
  const saved = h("section.tv-saved", null, h("div.box-head", null, h("h2", null, t("tv_saved"))), shelf);
  /** The live text while captions run, otherwise the tape that is open. */
  function openText() {
    text?.dispose();
    text = null;
    if (running()) {
      text = transcript({ state: status, onRows: feed, actions: [
        iconButton("captions", t("tv_restore"), () => act("restore")),
        h("button.icon-btn", { type: "button", "aria-label": t("cc_center"), title: t("cc_center"), onclick: () => act("center") }, glyph("center")),
      ] });
    } else if (opened) {
      const tape = tapes?.find((item) => item.id === opened);
      if (tape) text = transcript({ saved: tape, onClose: () => { opened = null; sound.play("switch"); openText(); renderShelf(); } });
    }
    reader.replaceChildren(...(text ? [text.el] : []));
  }

  // ---- Together
  const setup = h("div.tv-setup", null, h("section", null, cards, hint), options, cost);
  const el = h("div.page.subtitles", null, h("div.page-head", null, h("h1", null, t("cc_title"))), tv.el, setup, reader, appearance, saved);
  function sync() {
    tv.sync({ phase: status.phase, channel: channel(), ready: ready() });
    setup.hidden = running();
    saved.hidden = running();
  }
  function draw() {
    tv.setScene(sceneOf());
    sync();
    if (!running()) { renderSources(); syncOptions(); tv.still(); }
  }
  const watcher = (kind, data) => {
    if (kind === "state") onState();
    if (kind === "log") text?.changed(data);
    if (kind === "review") text?.el.scrollIntoView({ block: "nearest" });
  };
  watchers.add(watcher);
  const bringBack = () => { if (running()) command("restore").catch(() => {}); };
  const off = app.on((kind, data) => {
    if (kind === "settings") onSettings();
    if (kind === "status" || kind === "settings") sync();
    if (kind === "menu" && data === "subtitles") bringBack();
  });
  tv.setShow(show);
  tv.languages(language, target);
  syncLook();
  if (running()) onState();
  else { draw(); fetchSource(); }
  loadModels();
  loadShelf();
  // Opened from the tray or the menu while captions run: bring back their toolbar, it may be hidden.
  bringBack();

  return { el, dispose() {
    disposed = true;
    watchers.delete(watcher);
    off();
    events.abort();
    clearInterval(refresher);
    clearInterval(ticker);
    closeWord();
    text?.dispose();
    for (const menu of [speechMenu, modelMenu, cloudMenu, targetMenu, translator]) menu.close?.();
    tv.dispose();
  } };
}
