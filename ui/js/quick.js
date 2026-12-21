// Quick translate: the hotkey opens this window, the user types or pastes, Enter translates.
// With Live translation on (Settings) it also translates while the user types, after the chosen
// pause. Shift+Enter is a new line, Esc or a click elsewhere closes it. Source and target languages are
// pickers like the translator's; the choice is remembered in this window's storage.

import { translationHistory } from "./quick-history.js";
import { quickLayout } from "./quick-layout.js";
import { invoke, listen, isMock } from "./ipc.js";
import { t, setLanguage, errorText } from "./i18n.js";
import { labelHandles } from "./translator-window.js";
import { h, icon, iconButton, segmented } from "./dom.js";
import { noticeHotkeys } from "./hotkey-notice.js";
import { picker } from "./picker.js";
import { TONES, translationTone, translationControls, DEFAULT_TRANSLATE_MODEL, speechUrl, builtInVoice } from "./translate-models.js";
import { liveDelay, sameDraft } from "./typing.js";
import { dictionaryPanel, ipaLine, englishSide, isTerm, isSingleWord, wordRangeAt, lookupRequest } from "./quick-dict.js";
import { glossaryPanel } from "./quick-glossary.js";

const input = document.getElementById("input");
const result = document.getElementById("result");
const output = document.getElementById("output");
// A textarea value alone does not update the live region's text nodes.
function showOutput(text) {
  output.value = text;
  output.scrollTop = 0;
  document.getElementById("announcement").textContent = text;
}

const detected = document.getElementById("detected");
const sourceTools = document.getElementById("source-tools");
const utilities = document.getElementById("utilities");
const tools = document.getElementById("tools");
const langsBox = document.getElementById("langs");
const PREFS_KEY = "aerra.quick.langs";

let settings = null;
let languages = [];
let last = null; // { translation, detected, target, text }
// The language auto-detect found, shown in the source picker until the text or languages change.
let shownDetected = null;
let liveTimer = 0;
let liveDraft = null; // { key, text, id }: live translations of one draft share a history entry
let request = 0;
let pending = false;
let audio = null;
let speaking = 0;
let playing = null;
const prefs = { source: "auto", target: null };
try {
  Object.assign(prefs, JSON.parse(localStorage.getItem(PREFS_KEY) || "{}"));
} catch {}
const savePrefs = () => { if (!manualDraft) localStorage.setItem(PREFS_KEY, JSON.stringify(prefs)); };

const closeBtn = iconButton("x", "", close);
document.getElementById("close").replaceWith(closeBtn);
closeBtn.classList.add("quick-close");
const speechStorage = "aerra.bubble.speech";
const rates = [0.5, 0.75, 1, 1.25, 1.5, 2];
const rateBtn = h("button.icon-btn.quick-rate", { type:"button", onclick: () => {
  if (!audio) return;
  const rate = rates[(rates.indexOf(audio.playbackRate) + 1) % rates.length];
  audio.playbackRate = rate;
  try { localStorage.setItem(speechStorage, JSON.stringify({ ...speechPrefs(), rate })); } catch {}
  syncPlayback();
}});
const stopBtn = iconButton("stop", "", stopAudio);
const speechKey = button => button !== playing ? null : !audio ? "bubble_stop"
  : audio.paused ? "bubble_resume" : "bubble_pause";
const speakBtn = iconButton("speaker", "", speak);
const copyBtn = iconButton("copy", "", () => copyText(last?.translation, copyBtn, last));
tools.append(speakBtn, copyBtn);
const submit = document.getElementById("submit");
const clear = iconButton("x", "", () => {
  input.value = "";
  edited();
  input.focus();
});
const copySourceBtn = iconButton("copy", "", () => copyText(input.value, copySourceBtn));
function readText(field) {
  return field.value.slice(field.selectionStart, field.selectionEnd).trim() || field.value.trim();
}

const speakSourceBtn = iconButton("speaker", "", () => {
  const text = readText(input);
  if (!text) return;
  const language = prefs.source === "auto" ? last?.detected : prefs.source;
  play(text, language, speakSourceBtn);
});
clear.classList.add("quick-clear");
input.after(clear);
sourceTools.append(speakSourceBtn, copySourceBtn);
submit.addEventListener("click", () => submitDraft());

// Microphone: speak instead of typing. The text lands at the cursor in the field, never pasted.
const micBtn = iconButton("mic", "", toggleMic);
micBtn.classList.add("quick-mic");
submit.before(micBtn);
let dictating = false;
let manualDraft = null;
function snapshot() {
  return { id:null, source_text:input.value, text:last?.translation,
    source:prefs.source, target:prefs.target, displayedTarget:last?.target, detected:last?.detected };
}
const navigation = translationHistory({
  snapshot,
  restore(item) { restoreTranslation(item); input.focus(); },
  beforeOpen() { clearTimeout(liveTimer); stopAudio(); clearOptions(); },
});
utilities.before(navigation.el);

// Dictionary: its button looks up the selected word or phrase (input or translation). The panel takes
// the translation's place until it is closed; selecting text alone never opens it.
const quickEl = document.querySelector(".quick");
const dictBtn = iconButton("book", "", openDictionary);
utilities.append(dictBtn);
const dict = dictionaryPanel({ invoke, onClose: closeDictionary, speakButton: (text, language) => {
  const b = iconButton("speaker", t("quick_listen"), () => play(text, language, b), ".quick-dict-speak");
  return b;
} });
result.after(dict.el);
let selectionSide = "input"; // the field the user selected in last

// Glossary of the pair on screen, in place of the text fields: add (a selection is filled in), edit and
// delete. The header pickers choose the pair while it is open; nothing is translated until it closes,
// then a translation on screen is redone if the list or the pair changed.
const glossBtn = iconButton("glossary", "", openGlossary);
utilities.append(glossBtn);
let glossRetranslate = false; // closing redoes the translation: a picker changed, or the list did under one
let glossPairEdited = false;  // the target picker moved off the target of the last translation
const gloss = glossaryPanel({
  onClose: closeGlossary,
  enabled: () => !!settings?.translate?.cloud_glossary,
  current: () => settings?.translate?.glossary ?? [],
  save: async (glossary) => {
    try {
      applySettings(await invoke("update_settings", { patch: { translate: { glossary } } }));
    } catch { return false; }
    if (last && settings.translate.cloud_glossary) glossRetranslate = true;
    return true;
  },
});
dict.el.after(gloss.el);

/** Source and target the glossary works on: the pickers, or what the last translation found. */
function glossPair() {
  const source = prefs.source !== "auto" ? prefs.source : last?.detected ?? null;
  return { source, target: last && !glossPairEdited ? last.target : target() };
}

function openGlossary() {
  clearOptions();
  if (gloss.isOpen) return closeGlossary();
  if (dict.open) closeDictionary(false);
  const selected = selectedTerm();
  const text = selected?.term.trim();
  const usable = text && text.length <= 100 && !/[\r\n]/.test(text) ? text : "";
  glossRetranslate = false;
  glossPairEdited = false;
  clearTimeout(liveTimer);
  stopAudio();
  quickEl.classList.add("gloss-open");
  gloss.open({ ...glossPair(),
    term: selected?.side === "input" ? usable : "", preferred: selected?.side === "output" ? usable : "" });
  glossBtn.dataset.on = "1";
}

function closeGlossary(translateAfter = true) {
  if (!gloss.isOpen) return;
  gloss.close();
  quickEl.classList.remove("gloss-open");
  delete glossBtn.dataset.on;
  input.focus();
  if (translateAfter && glossRetranslate && input.value.trim()) retranslate();
}

function selectedTerm() {
  // Clicking a tool moves focus to the button. Use the last active field only.
  const field = selectionSide === "output" ? output : input;
  if (field === output && (!last || output.classList.contains("muted"))) return null;
  const text = field.value.slice(field.selectionStart, field.selectionEnd);
  const term = text.trim();
  if (!term) return null;
  const start = field.selectionStart + text.length - text.trimStart().length;
  return { term, side: selectionSide, context: selectionContext(field.value, start, start + term.length, 48) };
}

function unchangedWord() {
  const word = input.value.trim();
  return last && last.translation.trim() === word && /^\p{L}+$/u.test(word) && isTerm(word);
}

function dictionaryRequest(selected) {
  return lookupRequest({
    ...selected, source: prefs.source, detected: last?.detected ?? null,
    target: last?.target ?? target(), favorites: favorites(), languages,
  });
}

let previewTimer;
async function previewWord(owner) {
  if (settings?.translate?.local_model || !owner || owner !== last || dict.open || gloss.isOpen || !isSingleWord(owner.text)) return;
  const req = dictionaryRequest({ term:owner.text, side:"input" });
  try {
    const entry = await dict.entryFor(req);
    if (owner !== last) return;
    const meanings = entry.entries?.flatMap(part => part.senses?.flatMap(s => s.translations ?? []) ?? []);
    owner.meanings = [...new Set(meanings)].slice(0, 3).join(", ");
    refreshHint();
  } catch { /* The full dictionary can retry without blocking the translation. */ }
}

function openDictionary(event, requested = null) {
  if (gloss.isOpen) closeGlossary(false);
  const side = selectionSide === "output" && last ? "output" : "input";
  const field = side === "output" ? output : input;
  let selected = requested ?? selectedTerm();
  if (!selected && isTerm(field.value)) selected = { term:field.value.trim(), side };
  if (!selected && field.selectionStart === field.selectionEnd) {
    const word = wordRangeAt(field.value, field.selectionStart);
    if (word) selected = { term:word.term, side, context:selectionContext(field.value, word.start, word.end, 48) };
  }
  if (!selected || !isTerm(selected.term)) return showHintError({ code: "quick_dict_hint" });
  clearOptions();
  quickEl.classList.add("dict-open");
  if (playing !== speakSourceBtn) stopAudio();
  // Only the language found for the text on screen counts: after an edit it is unknown again.
  dict.lookup(dictionaryRequest(selected), selected.context);
  refreshHint();
}

function closeDictionary(restore = true) {
  if (playing?.classList.contains("quick-dict-speak")) stopAudio();
  dict.close();
  quickEl.classList.remove("dict-open");
  refreshHint();
  if (restore) {
    const field = selectionSide === "output" && last ? output : input;
    field.focus({ preventScroll: true });
    if (field === output) updateOptions();
  }
}

// Pronunciation: IPA of the English side, on or off with the [ ] button (Settings remembers it).
const ipaToggle = h("button.icon-btn.quick-ipa-toggle", { type: "button", onclick: toggleIpa }, "[ ]");
utilities.append(ipaToggle);
ipaToggle.hidden = true;
const ipaEl = h("p.quick-ipa", { hidden: true });
const ipa = ipaLine(invoke, (text) => { ipaEl.textContent = text ?? ""; ipaEl.hidden = !text; });

function ipaOn() {
  return !settings?.translate?.local_model && settings?.translate?.ipa !== false;
}

async function toggleIpa() {
  if (last) last.restored = false;
  try { applySettings(await invoke("update_settings", { patch: { translate: { ipa: !ipaOn() } } })); }
  catch (e) { showHintError(e); }
}

function ipaSide() {
  return last && englishSide({ source: prefs.source, detected: last.detected, target: last.target });
}

function updateIpa() {
  const pick = ipaSide();
  if (!pick || !ipaOn()) return ipa.clear();
  // The line sits under the side it reads: the translation, or the English original.
  (pick.side === "output" ? tools : sourceTools).prepend(ipaEl);
  ipa.show(pick.side === "output" ? last.translation : last.text, pick.variant);
}

async function toggleMic() {
  if (dictating) {
    if (micBtn.dataset.state === "recording") invoke("stop_dictation").catch(showHintError);
    return;
  }
  stopAudio();
  dictating = true;
  setMic("recording");
  try { await invoke("quick_dictation"); }
  catch (e) { dictating = false; setMic(null); showHintError(e); }
}

function setMic(state) {
  if (state) micBtn.dataset.state = state;
  else delete micBtn.dataset.state;
  micBtn.disabled = state === "transcribing";
  speakBtn.disabled = speakSourceBtn.disabled = dictating;
  label();
}

/** Put recognized text at the cursor, with a space between it and the words around it. */
function insertDictation(text) {
  const { selectionStart: start, selectionEnd: end, value } = input;
  const before = value.slice(0, start);
  const after = value.slice(end);
  const lead = before && !/\s$/.test(before) ? " " : "";
  const tail = after && !/^\s/.test(after) ? " " : "";
  input.setRangeText(lead + text + tail, start, end, "end");
  edited();
  scheduleLive(0);
  input.focus();
}

let hintTimer;
function showHintError(e) {
  const hint = document.getElementById("hint");
  hint.classList.add("error");
  hint.textContent = errorText(e);
  clearTimeout(hintTimer);
  hintTimer = setTimeout(() => { hint.classList.remove("error"); label(); }, 4000);
}
const pauseMs = () => settings?.translate?.live_delay_ms ?? 800;
const layout = quickLayout(input, submit,
  () => settings?.translate?.layout_fix && !dictating, invoke);
input.addEventListener("input", (e) => {
  if (layout.applying) return;
  edited();
  // An input method still composing has not produced the text yet: compositionend schedules it.
  if (!e.isComposing) scheduleLive(liveDelay(e.inputType, e.data, pauseMs()));
});
input.addEventListener("compositionend", () => scheduleLive(pauseMs()));
const copyTimers = new Map();

function liveOn() {
  return Boolean(settings?.translate?.live);
}

/** Translates the current text after `ms`, when Live translation is on; a newer edit restarts it. */
function scheduleLive(ms) {
  clearTimeout(liveTimer);
  // The glossary panel covers the text: it is translated when the panel closes.
  if (!liveOn() || !input.value.trim() || gloss.isOpen || input.value.trim().length > 5000) return;
  liveTimer = setTimeout(() => { if (liveOn()) submitDraft(true); }, ms);
}

let submission = 0;
async function submitDraft(live = false) {
  const attempt = ++submission;
  clearTimeout(liveTimer);
  const mine = request;
  const source = input.value;
  const checked = await layout.flush(!live);
  if (attempt !== submission || mine !== request || (!checked && source !== input.value) || (live && !liveOn())) return;
  translate({ live });
}

function edited() {
  navigation.edit();
  if (dict.open) closeDictionary(false);
  clearOptions();
  pending = false;
  request++;
  translateAfterSave = false;
  clearTimeout(liveTimer);
  ipa.clear();
  if (audio || playing) stopAudio();
  if (copySourceBtn.dataset.copied) resetCopy(copySourceBtn);
  // Live keeps the previous translation in view, dimmed, with its languages, until the new one arrives.
  const keep = liveOn() && input.value.trim() && !result.hidden && output.value;
  last = null;
  if (keep) {
    output.classList.add("muted");
    tools.hidden = true;
  } else {
    result.hidden = true;
  }
  if (!input.value.trim()) liveDraft = null;
  if (!keep) setDetected(null);
  controls();
  if (!keep && targetPicker) targetPicker.setOptions(targetOptions(), target());
}

function setDetected(language) {
  if (shownDetected === language) return;
  shownDetected = language;
  // An open list is not rebuilt under the pointer; only the button label changes.
  sourcePicker?.syncLabel();
}

function refreshHint() {
  const hint = document.getElementById("hint");
  if (hint.classList.contains("error")) return;
  const base = s => s.split(" (")[0].toLowerCase();
  const mismatch = last?.detected && prefs.source !== "auto" && base(last.detected) !== base(prefs.source);
  hint.removeAttribute("data-default");
  if (!settings?.translate?.local_model && last?.meanings && !mismatch && !dict.open) {
    const preview = h("button.quick-meaning", { type:"button", title:last.meanings,
      onclick:event => openDictionary(event, { term:input.value.trim(), side:"input" }) }, last.meanings.split(", ")[0]);
    hint.replaceChildren(preview);
    return;
  }
  hint.textContent = mismatch ? t("quick_mismatch", { v: last.detected })
    : unchangedWord()
      ? t("quick_check_dict")
    : input.value.trim().length > 5000 ? t("quick_long") : t("quick_hint");
  hint.toggleAttribute("data-default", hint.textContent === t("quick_hint"));
}

function controls() {
  navigation.label(dictating || savingTranslationSetting);
  refreshHint();
  clear.hidden = !input.value;
  sourceTools.hidden = !input.value.trim();
  ipaToggle.hidden = !!settings?.translate?.local_model || !ipaSide();
  submit.disabled = !input.value.trim() || savingTranslationSetting || pending;
  swapBtn.disabled = prefs.source === "auto" && !last?.detected;
}

let sourcePicker = null;
let targetPicker = null;
let modelPicker = null;
let tonePicker = null;
let address = null;

function buildToneMenu() {
  tonePicker?.el.remove();
  address = segmented(["auto", "informal", "formal"].map(value => ({
    value, label: t("address_" + value),
  })), "auto", formality => {
    if (savingTranslationSetting) return false;
    return saveTranslationSetting({ formality });
  }, t("tr_address"));
  const footer = h("div.quick-address", null, h("span", null, t("tr_address")), address);
  tonePicker = picker({
    label: t("tr_tone"), value: null, options: [], width: 304, footer,
    onChange: style => saveTranslationSetting({ style }), onReselect: syncTone,
  });
  const button = tonePicker.el.querySelector(".picker-btn");
  button.classList.add("icon-btn");
  button.replaceChildren(icon("chat"));
  tonePicker.el.classList.add("quick-tone");
  address.addEventListener("keydown", event => {
    const keys = ["ArrowLeft", "ArrowRight"];
    if (!keys.includes(event.key)) return;
    event.preventDefault();
    if (savingTranslationSetting) return;
    const buttons = Array.from(address.children);
    const step = event.key === "ArrowRight" ? 1 : -1;
    const next = buttons[(buttons.indexOf(event.target) + step + buttons.length) % buttons.length];
    next.focus();
    next.click();
  });
  micBtn.before(tonePicker.el);
}

function syncTone() {
  const { style, available } = translationTone(currentModel(), settings?.translate?.style);
  const raw = style === "raw";
  const formality = raw ? "informal" : settings?.translate?.formality ?? "auto";
  tonePicker.setOptions(TONES.map(value => ({
    value, label: t("tone_" + value), disabled: !available.includes(value),
    hint: available.includes(value) ? t("tone_hint_" + value) : t("tone_limited"),
  })), style);
  const button = tonePicker.el.querySelector(".picker-btn");
  button.dataset.style = style;
  button.title = [t("tr_tone"), t("tone_" + style), t("address_" + formality)].join(" · ");
  button.setAttribute("aria-label", button.title);
  address.syncValue(formality);
  address.title = t(raw ? "tr_address_raw" : "tr_address_hint");
  for (const b of address.children) b.disabled = raw;
}
window.addEventListener("resize", () => tonePicker?.close());
let savingTranslationSetting = false;
let translateAfterSave = false;

// The translation model, switchable here: a translation you do not like is redone with another
// model at once. The choice is the app setting, so it also applies to the hotkeys and dictation.
function currentModel() {
  return settings?.translate?.local_model ?? settings?.translate?.model ?? DEFAULT_TRANSLATE_MODEL;
}

// The same menu switches between local TranslateGemma and OpenRouter. Leaving local keeps the
// cloud model last chosen unless another one is picked.
function chooseModel(id, level) {
  if (!id || savingTranslationSetting || (!level && id === currentModel())) return;
  if (level) return saveTranslationSetting({reasoning:{[id]:level}});
  if (id.startsWith("translategemma-")) return saveTranslationSetting({local_model:id});
  return saveTranslationSetting(settings?.translate?.local_model ? {local_model:null, model:id} : {model:id});
}

async function saveTranslationSetting(patch) {
  if (savingTranslationSetting) return;
  tonePicker.el.querySelector("button").setAttribute("aria-disabled", "true");
  tonePicker.el.querySelector(".picker-list").inert = true;
  modelPicker.effort.querySelector("button").disabled = true;
  const button = modelPicker.el.querySelector("button");
  // Switching between local and cloud rebuilds the controls: focus moves to the new button.
  const focused = document.activeElement === button;
  // The picker blocks reopening while aria-disabled and keeps keyboard focus.
  button.setAttribute("aria-disabled", "true");
  savingTranslationSetting = true;
  controls();
  pending = false;
  translateAfterSave = true;
  request++;
  stopAudio();
  try {
    const saved = await invoke("update_settings", { patch: { translate: patch } });
    applySettings(saved);
    savingTranslationSetting = false;
    if (translateAfterSave) retranslate();
  } catch (e) {
    modelPicker.sync(currentModel(), settings?.translate?.reasoning);
    syncTone();
    if (!translateAfterSave) return;
    if (last) return showHintError(e);
    tools.hidden = true;
    showOutput("");
    result.hidden = false;
    detected.hidden = false;
    detected.textContent = errorText(e);
  } finally {
    savingTranslationSetting = false;
    button.removeAttribute("aria-disabled");
    tonePicker.el.querySelector(".picker-list").inert = false;
    tonePicker.el.querySelector("button").removeAttribute("aria-disabled");
    modelPicker.effort.querySelector("button").disabled = false;
    controls();
    if (focused && !button.isConnected) modelPicker.el.querySelector("button").focus({ preventScroll:true });
  }
}
const swapBtn = iconButton("swap", "", swap);

function target() {
  return prefs.target || settings?.translate?.target || "English (US)";
}

function favorites() {
  return settings?.translate?.favorites ?? [];
}

/** Pinned languages (My languages) first, in their order, then the rest as the service lists them. */
function pinnedFirst(all) {
  const pinned = favorites();
  const rest = [...new Set(all.filter(Boolean))].filter((l) => !pinned.includes(l));
  return [...pinned.map((l) => ({ value: l, label: l })), ...(rest.length ? [{ separator: true }] : []), ...rest.map((l) => ({ value: l, label: l }))];
}

function sourceOptions() {
  return [{ value: "auto", label: t("quick_auto"), pinnable: false }, { separator: true },
    ...pinnedFirst([...languages, prefs.source === "auto" ? null : prefs.source])];
}

function targetOptions() {
  return pinnedFirst([...languages, last?.target, target()]);
}

// The pin in both lists edits My languages, the same list as in Settings. It is saved at once and
// the lists are redrawn before the reply, so the row stays under the pointer.
const pin = {
  isPinned: (l) => favorites().includes(l),
  locked: (l) => favorites().length === 1 && favorites()[0] === l,
  toggle(l) {
    const tr = settings?.translate;
    if (!tr) return;
    const next = tr.favorites.includes(l) ? tr.favorites.filter((f) => f !== l) : [...tr.favorites, l];
    if (!next.length) return;
    const patch = { favorites: next, ...(next.includes(tr.target) ? {} : { target: next[0] }) };
    const before = settings;
    settings = { ...settings, translate: { ...tr, ...patch } };
    renderPickers();
    invoke("update_settings", { patch: { translate: patch } })
      .then((saved) => applySettings(saved))
      .catch(() => { settings = before; renderPickers(); });
  },
};

function renderPickers() {
  if (!sourcePicker) {
    sourcePicker = picker({
      buttonLabel: (o) => o.value !== "auto" ? o.label
        : shownDetected ? t("quick_auto_detected", { v: shownDetected.replace(/ \((US|UK)\)$/, "") }) : t("lang_short_auto"),
      label: t("quick_from"), value: prefs.source, options: sourceOptions(), search: true, width: 240, pin,
      onChange: (v) => { stopAudio(); prefs.source = v || "auto"; savePrefs(); setDetected(null); retranslate(); },
    });
    targetPicker = picker({
      label: t("quick_to"), value: last?.target || target(), options: targetOptions(), search: true, width: 240, pin,
      onChange: (v) => { prefs.target = v; savePrefs(); glossPairEdited = true; retranslate(); },
      // Confirm the automatically reversed target without another paid translation.
      onReselect: (v) => {
        if (v !== target()) { prefs.target = v; savePrefs(); }
      },
    });
    modelPicker?.el.remove();
    modelPicker = translationControls(currentModel(), settings?.translate?.reasoning, chooseModel, true, true);
    modelPicker.el.classList.add("quick-model");
    buildToneMenu();
    tonePicker.el.before(modelPicker.el);
    langsBox.replaceChildren(sourcePicker.el, swapBtn, targetPicker.el, modelPicker.effort);
  } else {
    sourcePicker.setOptions(sourceOptions(), prefs.source);
    targetPicker.setOptions(targetOptions(), last?.target || target());
    modelPicker.sync(currentModel(), settings?.translate?.reasoning);
  }
  syncTone();
  const local = !!settings?.translate?.local_model;
  tonePicker.el.hidden = local;
  dictBtn.hidden = glossBtn.hidden = local;
  if (local) ipaToggle.hidden = true;
}

function swap() {
  stopAudio();
  if (prefs.source === "auto") {
    // From auto-detect: the detected language of the last translation becomes the target.
    if (!last?.detected) return;
    prefs.source = last.target;
    const english = target() === "English (UK)" ? target() : "English (US)";
    prefs.target = last.detected === "English" ? english : last.detected;
  } else {
    [prefs.source, prefs.target] = [target(), prefs.source];
  }
  savePrefs();
  if (last) input.value = last.translation;
  if (copySourceBtn.dataset.copied) resetCopy(copySourceBtn);
  last = null;
  shownDetected = null;
  renderPickers();
  retranslate();
}

function label() {
  labelHandles();
  controls();
  submit.textContent = t("tr_key_text");
  submit.title = submit.textContent + " (Enter)";
  output.setAttribute("aria-label", t("s_translate"));
  input.placeholder = t("quick_placeholder");
  input.setAttribute("aria-label", input.placeholder);
  clear.title = t("quick_clear");
  clear.setAttribute("aria-label", clear.title);
  refreshHint();
  micBtn.title = t({ recording: "quick_mic_stop", transcribing: "quick_mic_busy" }[micBtn.dataset.state] ?? "quick_mic");
  micBtn.setAttribute("aria-label", micBtn.title);
  for (const [b, key] of [[closeBtn, "bubble_close"], [swapBtn, "quick_swap"],
    [copyBtn, copyBtn.dataset.copied ? "bubble_copied" : "quick_copy_translation"],
    [speakSourceBtn, speechKey(speakSourceBtn) || "quick_listen_original"],
    [copySourceBtn, copySourceBtn.dataset.copied ? "bubble_copied" : "copy_original"]]) {
    b.title = t(key);
    b.setAttribute("aria-label", t(key));
  }
  closeBtn.title += " (Esc)";
  stopBtn.title = t("bubble_stop");
  stopBtn.setAttribute("aria-label", stopBtn.title);
  speakBtn.title = t(speechKey(speakBtn) || "quick_listen_translation");
  speakBtn.setAttribute("aria-label", speakBtn.title);
  dictBtn.title = t("quick_dict");
  dictBtn.setAttribute("aria-label", dictBtn.title);
  glossBtn.title = t("quick_gloss");
  glossBtn.setAttribute("aria-label", glossBtn.title);
  ipaToggle.setAttribute("aria-pressed", String(ipaOn()));
  ipaToggle.toggleAttribute("data-on", ipaOn());
  ipaToggle.title = t(ipaOn() ? "quick_ipa_off" : "quick_ipa_on");
  ipaToggle.setAttribute("aria-label", ipaToggle.title);
}

function setSpeaking(button, on) {
  if (on) button.dataset.on = "1";
  else delete button.dataset.on;
  button.replaceChildren(iconButton(on ? "stop" : "speaker", "").firstChild);
  if (button === speakBtn || button === speakSourceBtn) return label();
  button.title = t(on ? "bubble_stop" : "quick_listen");
  button.setAttribute("aria-label", button.title);
}

function stopAudio() {
  speaking++;
  stopBtn.remove();
  rateBtn.remove();
  if (audio) { audio.onended = audio.onerror = null; audio.pause(); URL.revokeObjectURL(audio.src); }
  audio = null;
  if (playing) {
    const button = playing;
    playing = null;
    setSpeaking(button, false);
  }
}

function retranslate() {
  // While the glossary is open the pickers choose its pair; the text is translated when it closes.
  if (gloss.isOpen) {
    glossRetranslate = true;
    gloss.setPair(glossPair());
    return controls();
  }
  controls();
  if (input.value.trim().length > 5000) {
    edited();
    result.hidden = true;
    return;
  }
  if (input.value.trim()) translate();
}

/** History group of the draft being typed: live translations of one draft replace each other. */
function draftGroup(text) {
  if (!liveOn()) return null;
  const { style } = translationTone(currentModel(), settings?.translate?.style);
  const formality = style === "raw" ? "informal" : settings.translate.formality;
  const key = JSON.stringify([prefs.source, target(), currentModel(), style, formality]);
  if (liveDraft?.key !== key || !sameDraft(liveDraft.text, text)) liveDraft = { key, id: crypto.randomUUID() };
  liveDraft.text = text;
  return liveDraft.id;
}

async function translate({ live = false } = {}) {
  layout.reset();
  clearOptions();
  clearTimeout(liveTimer);
  // A live timer must not dismiss a dictionary the user has just opened.
  if (dict.open && !live) closeDictionary(false);
  closeGlossary(false);
  ipa.clear();
  // The pending save will translate the latest input and languages once.
  if (savingTranslationSetting) { translateAfterSave = true; return; }
  const text = input.value.trim();
  if (!text || !targetPicker) return;
  resetCopy(copyBtn);
  last = null;
  targetPicker.setOptions(targetOptions(), target());
  pending = true;
  const mine = ++request;
  if (playing !== speakSourceBtn) stopAudio();
  // A live retranslation keeps the previous text in view; a first one shows the progress line.
  const keep = liveOn() && !result.hidden && output.value && detected.hidden;
  result.hidden = false;
  tools.hidden = true;
  detected.hidden = true;
  detected.textContent = "";
  output.classList.add("muted");
  if (!keep) showOutput(t("quick_translating"));
  controls();
  try {
    const r = await invoke("quick_translate", { text, source: prefs.source, target: target(), group: draftGroup(text) });
    if (mine !== request) return;
    last = { ...r, text };
    navigation.refresh(settings?.save_history === false ? null : r.id);
    // Auto reversal changes the displayed direction for this result only.
    targetPicker.setOptions(targetOptions(), r.target);
    // Auto-detect shows the language it found in the source picker, not in a line below.
    setDetected(prefs.source === "auto" ? r.detected ?? null : null);
    output.classList.remove("muted");
    showOutput(r.translation);
    tools.hidden = false;
    updateIpa();
    clearTimeout(previewTimer);
    const owner = last;
    if (live) previewTimer = setTimeout(() => previewWord(owner), 1000);
    else previewWord(owner);
  } catch (e) {
    if (mine !== request) return;
    last = null;
    setDetected(null);
    output.classList.remove("muted");
    showOutput("");
    detected.hidden = false;
    detected.textContent = errorText(e);
  } finally {
    if (mine === request) { pending = false; controls(); }
  }
}

function resetCopy(button) {
  clearTimeout(copyTimers.get(button));
  delete button.dataset.copied;
  button.replaceChildren(iconButton("copy", "").firstChild);
  label();
}

/** Copies text and shows a check on the button; `owner` is the result the text belongs to, if any. */
async function copyText(text, button, owner = null) {
  if (!text) return;
  try {
    await invoke("copy_text", { text });
    if (owner ? owner !== last : text !== input.value) return;
    button.dataset.copied = "1";
    button.replaceChildren(iconButton("check", "").firstChild);
    label();
    clearTimeout(copyTimers.get(button));
    copyTimers.set(button, setTimeout(() => resetCopy(button), 1400));
  } catch (e) {
    if (owner && owner !== last) return;
    showHintError(e);
  }
}

function speechPrefs() {
  let prefs;
  try { prefs = JSON.parse(localStorage.getItem(speechStorage)); } catch {}
  return { ...prefs, auto: prefs?.auto === true, rate: rates.includes(prefs?.rate) ? prefs.rate : 1 };
}

function speak() {
  if (last) play(readText(output), last.target, speakBtn);
}

function syncPlayback() {
  if (!audio || (playing !== speakBtn && playing !== speakSourceBtn)) return;
  if (!stopBtn.isConnected) playing.before(rateBtn, stopBtn);
  rateBtn.textContent = audio.playbackRate + "×";
  rateBtn.title = t("bubble_rate");
  rateBtn.setAttribute("aria-label", rateBtn.title + " " + rateBtn.textContent);
  playing.replaceChildren(icon(audio.paused ? "play" : "pause"));
  label();
}

async function play(text, language, button) {
  // Resume the current clip even if the selection changed. Only a fresh play requests speech.
  if (button === playing) {
    if (!audio || button.classList.contains("quick-dict-speak")) return stopAudio();
    const current = audio;
    try {
      if (current.paused) await current.play();
      else current.pause();
      if (current === audio) syncPlayback();
    } catch {
      if (current === audio && current.paused) {
        stopAudio();
        showHintError({ code: "network_error" });
      }
    }
    return;
  }
  if (dictating) return;
  stopAudio();
  const mine = ++speaking;
  playing = button;
  setSpeaking(button, true);
  try {
    const bytes = await invoke("speak_text", { text, language, voice: builtInVoice(settings?.translate) });
    if (mine !== speaking) return;
    audio = new Audio(speechUrl(bytes));
    audio.playbackRate = speechPrefs().rate;
    audio.onerror = () => {
      if (mine !== speaking) return;
      stopAudio();
      showHintError({ code: "network_error" });
    };
    audio.onended = () => { if (mine === speaking) stopAudio(); };
    await audio.play();
    if (mine === speaking) syncPlayback();
  } catch (e) {
    if (mine !== speaking) return;
    stopAudio();
    showHintError(e?.code ? e : { code: "network_error" });
  }
}

let optionsReady = false;
let suggestions = null;
let selection = null;

// Context remains local for dictionary entries. Alternatives use the bounded
// translated context and omit unrelated source text when there is no segment map.
function selectionContext(text, start, end, limit) {
  return {
    before: text.slice(Math.max(0, start - limit), start).replace(/^[\uDC00-\uDFFF]/, ""),
    after: text.slice(end, end + limit).replace(/[\uD800-\uDBFF]$/, ""),
  };
}

const optionCache = new Map();

function clearOptions() {
  suggestions?.close();
  suggestions?.el.remove();
  suggestions = selection = null;
}

function updateOptions() {
  if (settings?.translate?.local_model || !optionsReady || !last || result.hidden || pending || dict.open || gloss.isOpen) return clearOptions();
  if (selectionSide !== "output" && document.activeElement !== output) return clearOptions();
  const raw = output.value.slice(output.selectionStart, output.selectionEnd);
  const term = raw.trim();
  if (!term || term.length > 500 || /[\n\r]/.test(term)) return clearOptions();
  const start = output.selectionStart + raw.length - raw.trimStart().length;
  if (selection?.item === last && selection.start === start && selection.term === term) return;
  clearOptions();
  const end = start + term.length;
  const item = last;
  const current = selection = { item, start, term };
  const title = t("alt_options");
  let loaded = false;
  suggestions = picker({
    label: title, emptyLabel: title, options: [], value: null, width: 300,
    async onOpen() {
      if (loaded) return;
      loaded = true;
      suggestions.setStatus(t("alt_loading"));
      const text = output.value;
      try {
        const args = {
          selection: term, target: item.target, ...selectionContext(text, start, end, 600),
          original: item.text.length <= 1600 ? item.text : "",
        };
        const key = JSON.stringify(args);
        const choices = optionCache.get(key) ?? await invoke("translation_options", args);
        if (selection !== current || item !== last) return;
        optionCache.set(key, choices);
        if (optionCache.size > 32) optionCache.delete(optionCache.keys().next().value);
        suggestions.setOptions(choices.map(value => ({ value, label: value })), null, true);
        if (!choices.length) suggestions.setStatus(t("alt_empty"));
      } catch (e) {
        if (selection !== current || item !== last) return;
        loaded = false;
        suggestions.setStatus(errorText(e));
      }
    },
    onChange(value) {
      if (selection !== current || item !== last || pending) return;
      const text = output.value;
      clearOptions();
      stopAudio();
      ipa.clear();
      resetCopy(copyBtn);
      navigation.edit();
      last = { ...item, id:null, translation: text.slice(0, start) + value + text.slice(end) };
      const scroll = output.scrollTop;
      showOutput(last.translation);
      last.restored = false;
      updateIpa();
      output.setSelectionRange(start + value.length, start + value.length);
      output.scrollTop = scroll;
      output.focus();
    },
  });
  suggestions.el.classList.add("quick-options");
  tools.prepend(suggestions.el);
}

output.addEventListener("selectionchange", updateOptions);
output.addEventListener("select", updateOptions);
input.addEventListener("focus", () => { selectionSide = "input"; clearOptions(); });
output.addEventListener("focus", () => { selectionSide = "output"; });

function resetWindow(hiding = true) {
  layout.reset();
  optionCache.clear();
  dict.forget();
  ipa.forget();
  clearTimeout(blurTimer);
  clearTimeout(previewTimer);
  if (hiding) {
    navigation.hide();
    if (manualDraft) {
      const saved = manualDraft;
      manualDraft = null;
      return restoreTranslation(saved);
    }
  }
  clearOptions();
  clearTimeout(liveTimer);
  liveDraft = null;
  pending = false;
  request++;
  translateAfterSave = false;
  if (output.classList.contains("muted")) result.hidden = true;
  for (const control of [sourcePicker, targetPicker, modelPicker, tonePicker]) control?.close();
  stopAudio();
  closeDictionary(false);
  closeGlossary(false);
  if (dictating) {
    dictating = false;
    setMic(null);
    invoke("cancel_dictation").catch(() => {});
  }
}

function close() {
  resetWindow();
  invoke("close_quick").catch(() => {});
}

input.addEventListener("keydown", (e) => {
  if (e.key === "Enter" && !e.shiftKey && !e.isComposing) {
    e.preventDefault();
    if (!e.repeat && (!submit.disabled || savingTranslationSetting)) submitDraft();
  }
});
document.addEventListener("keydown", (e) => {
  // Esc inside an open picker closes the picker only, and with the dictionary open, the dictionary.
  if (navigation.panel.open) return;
  if (e.key !== "Escape" || document.querySelector(".picker-panel:not([hidden])")) return;
  if (dict.open) closeDictionary();
  else if (gloss.isOpen) closeGlossary();
  else close();
});
noticeHotkeys(() => settings, () => showHintError({ code: "hotkey_in_app" }));

// A Windows language or input surface can briefly blur WebView2. Do not tear
// down the editor or steal focus back during that handoff.
let blurTimer;
window.addEventListener("focus", () => clearTimeout(blurTimer));
window.addEventListener("blur", () => {
  clearTimeout(blurTimer);
  if (!isMock && !dictating) {
    if (!navigator.userAgent.includes("Windows")) return close();
    blurTimer = setTimeout(() => {
      if (!dictating && !document.hasFocus()) close();
    }, 140);
  }
});

let catalogGeneration = 0;
async function refreshTranslationCatalog() {
  const generation = ++catalogGeneration;
  optionsReady = false;
  clearOptions();
  languages = settings?.translate?.favorites ?? [];
  const items = await invoke("list_translate_languages").catch(() => []);
  if (generation !== catalogGeneration) return;
  if (items.length) languages = items;
  renderPickers();
  if (settings?.translate?.local_model) return;
  const ok = await invoke("alternatives_available").catch(() => false);
  if (generation !== catalogGeneration) return;
  optionsReady = ok;
  updateOptions();
}

function applySettings(s) {
  const modelChanged = settings?.translate?.local_model !== s?.translate?.local_model;
  if (!s?.translate?.layout_fix) layout.reset();
  const ipaChanged = settings?.translate?.ipa !== s?.translate?.ipa;
  if (modelChanged && settings) {
    clearTimeout(previewTimer);
    clearTimeout(liveTimer);
    stopAudio();
    closeGlossary(false);
    if (pending) {
      request++;
      pending = false;
      result.hidden = true;
    }
    ipa.clear();
    closeDictionary(false);
  }
  if (settings?.ui_language !== s?.ui_language || modelChanged) {
    for (const control of [sourcePicker, targetPicker, modelPicker, tonePicker]) control?.close();
    sourcePicker = null;
  }
  if (settings && ["speech_model","speech_voice","speech_format","default_voice"].some(k => settings.translate[k] !== s?.translate?.[k])) stopAudio();
  settings = s;
  document.documentElement.dataset.theme = s?.theme || "system";
  setLanguage(s?.ui_language ?? "system");
  label();
  renderPickers();
  if (!catalogGeneration || modelChanged) refreshTranslationCatalog();
  if (last && (ipaChanged || modelChanged) && !last.restored) updateIpa();
}

function restoreTranslation(item) {
  resetWindow(false);
  ipa.clear();
  resetCopy(copyBtn);
  resetCopy(copySourceBtn);
  prefs.source = item.source || "auto";
  prefs.target = item.target;
  input.value = item.source_text;
  last = item.text ? { id:item.id, restored:true, text:item.source_text, translation:item.text,
    detected:item.detected, target:item.displayedTarget || item.target } : null;
  result.hidden = tools.hidden = !last;
  detected.hidden = true;
  output.classList.remove("muted");
  showOutput(item.text ?? "");
  setDetected(item.detected ?? null);
  renderPickers();
  controls();
}

async function start() {
  listen("quick_open", async (item) => {
    clearTimeout(blurTimer);
    if (navigation.panel.open) navigation.panel.close();
    // A rapid manual reopen can arrive before the previous blur timeout.
    if (!item?.from_selection && manualDraft) resetWindow();
    if (item?.from_selection && !manualDraft) {
      navigation.hide();
      manualDraft = { ...snapshot(), id:last?.id };
    }
    if (item) restoreTranslation(item);
    const selected = item?.from_selection && item.text && item.engine === "openrouter" ? last : null;
    navigation.refresh(settings?.save_history === false ? null : last?.id);
    input.focus();
    if (!item) input.select();
    const current = await invoke("get_settings").catch(() => null);
    applySettings(current ?? settings);
    if (selected && last === selected && current && !current.translate.local_model) {
      previewWord(selected);
      if (speechPrefs().auto) play(item.text, item.target, speakBtn);
    }
  });
  listen("history_expired", () => navigation.invalidate());
  listen("quick_hidden", () => resetWindow());
  // Speech that finishes after the window was reset belongs to nobody: drop it.
  listen("quick_dictation", ({ text }) => { if (text && dictating) insertDictation(text); });
  listen("state_changed", ({ state, error_key }) => {
    if (!dictating) return;
    if (state === "recording" || state === "transcribing") return setMic(state);
    dictating = false;
    setMic(null);
    if (error_key) showHintError({ code: error_key });
  });
  listen("settings_changed", ({ settings: s }) => applySettings(s));
  // A slow language service must not block typing or the pinned model choices.
  const s = await invoke("get_settings").catch(() => null);
  languages = s?.translate?.favorites ?? [];
  applySettings(settings ?? s);
  if (isMock) {
    document.body.classList.add("preview");
    const saved = sessionStorage.getItem("av-demo-reopen");
    sessionStorage.removeItem("av-demo-reopen");
    if (saved) restoreTranslation(JSON.parse(saved));
    else input.value = "Привет, го завтра созвонимся?";
  }
  if (isMock) navigation.refresh(last?.id);
  controls();
  input.focus();
}

start();
