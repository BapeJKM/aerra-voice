// Quick translate: the hotkey opens this window, the user types or pastes, Enter translates.
// Shift+Enter is a new line, Esc or a click elsewhere closes it. Source and target languages are
// pickers like the translator's; the choice is remembered in this window's storage.

import { invoke, listen, isMock } from "./ipc.js";
import { t, setLanguage, errorText } from "./i18n.js";
import { labelHandles } from "./translator-window.js";
import { iconButton } from "./dom.js";
import { picker } from "./picker.js";
import { translationPicker, DEFAULT_TRANSLATE_MODEL, speechUrl, builtInVoice } from "./translate-models.js";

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
const tools = document.getElementById("tools");
const langsBox = document.getElementById("langs");
const PREFS_KEY = "aerra.quick.langs";

let settings = null;
let languages = [];
let last = null; // { translation, detected, target }
let request = 0;
let pending = false;
let audio = null;
let speaking = 0;
const prefs = { source: "auto", target: null };
try {
  Object.assign(prefs, JSON.parse(localStorage.getItem(PREFS_KEY) || "{}"));
} catch {}
const savePrefs = () => localStorage.setItem(PREFS_KEY, JSON.stringify(prefs));

const closeBtn = iconButton("x", "", close);
document.getElementById("close").replaceWith(closeBtn);
closeBtn.classList.add("quick-close");
const speakBtn = iconButton("speaker", "", speak);
const copyBtn = iconButton("copy", "", copy);
tools.append(speakBtn, copyBtn);
const submit = document.getElementById("submit");
const clear = iconButton("x", "", () => {
  input.value = "";
  edited();
  input.focus();
});
input.after(clear);
submit.addEventListener("click", translate);
input.addEventListener("input", edited);
let copyTimer;

function edited() {
  pending = false;
  request++;
  translateAfterSave = false;
  const reversed = last && last.target !== target();
  last = null;
  result.hidden = true;
  if (audio || speakBtn.dataset.on) stopAudio();
  controls();
  if (reversed && targetPicker) targetPicker.setOptions(targetOptions(), target());
}

function controls() {
  clear.hidden = !input.value;
  submit.disabled = !input.value.trim() || savingModel || pending;
  swapBtn.disabled = prefs.source === "auto" && !last?.detected;
}

let sourcePicker = null;
let targetPicker = null;
let modelPicker = null;
let savingModel = false;
let translateAfterSave = false;

// The translation model, switchable here: a translation you do not like is redone with another
// model at once. The choice is the app setting, so it also applies to the hotkeys and dictation.
function currentModel() {
  return settings?.translate?.model ?? DEFAULT_TRANSLATE_MODEL;
}

async function chooseModel(id) {
  if (!id || id === currentModel()) return;
  const button = modelPicker.el.querySelector("button");
  button.disabled = true;
  savingModel = true;
  pending = false;
  translateAfterSave = true;
  request++;
  stopAudio();
  try {
    const saved = await invoke("update_settings", { patch: { translate: { model: id } } });
    applySettings(saved);
    savingModel = false;
    if (translateAfterSave) retranslate();
  } catch (e) {
    modelPicker.sync(currentModel());
    if (!translateAfterSave) return;
    if (output.classList.contains("muted")) showOutput("");
    result.hidden = false;
    detected.classList.add("error");
    detected.textContent = errorText(e);
  } finally {
    savingModel = false;
    button.disabled = false;
    controls();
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
      buttonLabel:o => o.value === "auto" ? t("lang_short_auto") : o.label,
      label: t("quick_from"), value: prefs.source, options: sourceOptions(), search: true, width: 240, pin,
      onChange: (v) => { prefs.source = v || "auto"; savePrefs(); retranslate(); },
    });
    targetPicker = picker({
      label: t("quick_to"), value: last?.target || target(), options: targetOptions(), search: true, width: 240, pin,
      onChange: (v) => { prefs.target = v; savePrefs(); retranslate(); },
      // Confirm the automatically reversed target without another paid translation.
      onReselect: (v) => {
        if (v !== target()) { prefs.target = v; savePrefs(); }
      },
    });
    modelPicker = translationPicker(currentModel(), chooseModel, true);
    modelPicker.el.classList.add("quick-model");
    langsBox.replaceChildren(sourcePicker.el, swapBtn, targetPicker.el, modelPicker.el);
  } else {
    sourcePicker.setOptions(sourceOptions(), prefs.source);
    targetPicker.setOptions(targetOptions(), last?.target || target());
    modelPicker.sync(currentModel());
  }
}

function swap() {
  if (prefs.source === "auto") {
    // From auto-detect: the detected language of the last translation becomes the target.
    if (!last?.detected) return;
    prefs.source = last.target;
    prefs.target = last.detected;
  } else {
    [prefs.source, prefs.target] = [target(), prefs.source];
  }
  savePrefs();
  if (last) input.value = last.translation;
  last = null;
  renderPickers();
  retranslate();
}

function label() {
  labelHandles();
  controls();
  submit.textContent = t("tr_key_text");
  output.setAttribute("aria-label", t("s_translate"));
  input.placeholder = t("quick_placeholder");
  input.setAttribute("aria-label", input.placeholder);
  clear.title = t("quick_clear");
  clear.setAttribute("aria-label", clear.title);
  document.getElementById("hint").textContent = t("quick_hint");
  for (const [b, key] of [[closeBtn, "bubble_close"], [copyBtn, "bubble_copy"], [swapBtn, "quick_swap"]]) {
    b.title = t(key);
    b.setAttribute("aria-label", t(key));
  }
  speakBtn.title = t(audio || speakBtn.dataset.on ? "bubble_stop" : "quick_listen");
  speakBtn.setAttribute("aria-label", speakBtn.title);
}

function setSpeaking(on) {
  if (on) speakBtn.dataset.on = "1";
  else delete speakBtn.dataset.on;
  speakBtn.replaceChildren(iconButton(on ? "stop" : "speaker", "").firstChild);
  label();
}

function stopAudio() {
  speaking++;
  if (audio) { audio.pause(); URL.revokeObjectURL(audio.src); }
  audio = null;
  setSpeaking(false);
}

function retranslate() {
  controls();
  if (input.value.trim()) translate();
}

async function translate() {
  // The pending save will translate the latest input and languages once.
  if (savingModel) { translateAfterSave = true; return; }
  const text = input.value.trim();
  if (!text || !targetPicker) return;
  clearTimeout(copyTimer);
  resetCopy();
  last = null;
  targetPicker.setOptions(targetOptions(), target());
  pending = true;
  const mine = ++request;
  stopAudio();
  result.hidden = false;
  tools.hidden = true;
  detected.classList.remove("error");
  detected.textContent = "";
  output.classList.add("muted");
  showOutput(t("quick_translating"));
  controls();
  try {
    const r = await invoke("quick_translate", { text, source: prefs.source, target: target() });
    if (mine !== request) return;
    last = r;
    // Auto reversal changes the displayed direction for this result only.
    targetPicker.setOptions(targetOptions(), r.target);
    output.classList.remove("muted");
    showOutput(r.translation);
    detected.textContent = (r.detected ? r.detected + " → " : "→ ") + r.target;
    tools.hidden = false;
  } catch (e) {
    if (mine !== request) return;
    last = null;
    showOutput("");
    detected.classList.add("error");
    detected.textContent = errorText(e);
  } finally {
    if (mine === request) { pending = false; controls(); }
  }
}

function resetCopy() {
  delete copyBtn.dataset.copied;
  copyBtn.title = t("bubble_copy");
  copyBtn.replaceChildren(iconButton("copy", "").firstChild);
}

async function copy() {
  if (!last) return;
  const item = last;
  try {
    await invoke("copy_text", { text: item.translation });
    if (item !== last) return;
    copyBtn.title = t("bubble_copied");
    copyBtn.dataset.copied = "1";
    copyBtn.replaceChildren(iconButton("check", "").firstChild);
    clearTimeout(copyTimer);
    copyTimer = setTimeout(resetCopy, 1400);
  } catch (e) {
    if (item !== last) return;
    detected.classList.add("error");
    detected.textContent = errorText(e);
  }
}

async function speak() {
  if (speakBtn.dataset.on) return stopAudio();
  if (!last) return;
  const mine = ++speaking;
  setSpeaking(true);
  try {
    const bytes = await invoke("speak_text", { text: last.translation, language: last.target, voice: builtInVoice(settings?.translate) });
    if (mine !== speaking) return;
    audio = new Audio(speechUrl(bytes));
    audio.onended = () => { if (mine === speaking) stopAudio(); };
    await audio.play();
  } catch (e) {
    if (mine !== speaking) return;
    stopAudio();
    if (e?.code) {
      detected.classList.add("error");
      detected.textContent = errorText(e);
    }
  }
}

function resetWindow() {
  pending = false;
  request++;
  translateAfterSave = false;
  if (output.classList.contains("muted")) result.hidden = true;
  for (const control of [sourcePicker, targetPicker, modelPicker]) control?.close();
  stopAudio();
}

function close() {
  resetWindow();
  invoke("close_quick").catch(() => {});
}

input.addEventListener("keydown", (e) => {
  if (e.key === "Enter" && !e.shiftKey && !e.isComposing) {
    e.preventDefault();
    if (!e.repeat && (!submit.disabled || savingModel)) translate();
  }
});
document.addEventListener("keydown", (e) => {
  // Esc inside an open picker closes the picker only.
  if (e.key === "Escape" && !document.querySelector(".picker-panel:not([hidden])")) close();
});
// A click into another app closes the window, like a launcher.
window.addEventListener("blur", () => {
  if (!isMock) close();
});

function applySettings(s) {
  if (settings?.ui_language !== s?.ui_language) {
    for (const control of [sourcePicker, targetPicker, modelPicker]) control?.close();
    sourcePicker = null;
  }
  if (settings && ["speech_model","speech_voice","speech_format","default_voice"].some(k => settings.translate[k] !== s?.translate?.[k])) stopAudio();
  settings = s;
  document.documentElement.dataset.theme = s?.theme || "system";
  setLanguage(s?.ui_language ?? "system");
  label();
  renderPickers();
}

async function start() {
  listen("quick_open", async () => {
    input.focus();
    input.select();
    applySettings((await invoke("get_settings").catch(() => null)) ?? settings);
  });
  listen("quick_hidden", resetWindow);
  listen("settings_changed", ({ settings: s }) => applySettings(s));
  // A slow language service must not block typing or the pinned model choices.
  const list = invoke("list_translate_languages").catch(() => []);
  const s = await invoke("get_settings").catch(() => null);
  languages = s?.translate?.favorites ?? [];
  applySettings(settings ?? s);
  list.then(items => {
    if (items.length) languages = items;
    renderPickers();
  });
  if (isMock) {
    document.body.classList.add("preview");
    input.value = "Привет, го завтра созвонимся?";
  }
  controls();
  input.focus();
}

start();
