// Quick translate: the hotkey opens this window, the user types or pastes, Enter translates.
// With Live translation on (Settings) it also translates while the user types, after the chosen
// pause. Shift+Enter is a new line, Esc or a click elsewhere closes it. Source and target languages are
// pickers like the translator's; the choice is remembered in this window's storage.
// Enter always presses the lit key: first Translate, then Copy. A tone is a tab of the translation, and one that was
// already translated opens at once, without a new request.
// The translation is a text field like the original. What the user writes there belongs to its tone and is kept until
// another original is translated. It never touches the original and never sends a request.

import { translationHistory } from "./quick-history.js";
import { quickLayout } from "./quick-layout.js";
import { invoke, listen, isMock } from "./ipc.js";
import { t, setLanguage, errorText } from "./i18n.js";
import { labelHandles } from "./translator-window.js";
import { h, icon, iconButton, segmented } from "./dom.js";
import { noticeHotkeys } from "./hotkey-notice.js";
import { picker } from "./picker.js";
import { createLevelShaper } from "./level.js";
import { textRect, wordCard } from "./quick-card.js";
import { TONES, translationTone, translationControls, DEFAULT_TRANSLATE_MODEL, speechUrl, builtInVoice } from "./translate-models.js";
import { startCountdown } from "./eta.js";
import { liveDelay, sameDraft } from "./typing.js";
import { sound, warm } from "./sound.js";
import { dictionaryPanel, ipaLine, englishSide, isTerm, isSingleWord, listName, wordEntry, wordRangeAt, lookupRequest } from "./quick-dict.js";
import { glossaryPanel } from "./quick-glossary.js";
import { aboutToEdit, fieldUndo } from "./field-undo.js";
import { textField } from "./text-field.js";
import { textOffset } from "./translator/text-range.js";
import { sideBySide } from "./quick-pairs.js";
import { edit, outdated, sourceParts } from "./translator/pairs.js";
import { planDisplay, splitChunks } from "./translator/chunks.js";
import { createChunkTranslator } from "./translator/chunked.js";
import { createParagraphBuffer, unitOf } from "./translator/paragraphs.js";
import { translatePart, translateWhole, drawParts, joined } from "./quick-parts.js";

const input = textField(document.getElementById("input"));
const result = document.getElementById("result");
const output = textField(document.getElementById("output"));
const partsEl = document.getElementById("parts"); // stands in for the output while the parts of a long text arrive
partsEl.addEventListener("copy", (e) => {
  // Copied from the field or while it still arrives, the text is the same: no blank lines for the blocks it is drawn in.
  const r = document.getSelection().getRangeAt(0);
  if (!partsEl.contains(r.startContainer) || !partsEl.contains(r.endContainer)) return;
  e.preventDefault();
  e.clipboardData.setData("text/plain", partsEl.textContent.slice(textOffset(partsEl, r.startContainer, r.startOffset), textOffset(partsEl, r.endContainer, r.endOffset)));
});
// Setting the value of the field does not update the live region.
function showOutput(text) {
  // Live translation replaces the text on every pause. Only a translation that was asked for is written in.
  if (text && text !== output.value && !output.classList.contains("muted")) {
    result.classList.remove("fresh");
    void result.offsetWidth;
    result.classList.add("fresh");
  }
  output.value = text;
  partsEl.hidden = true;
  wordBox.replaceChildren();
  reading.scrollTop = 0;
  document.getElementById("announcement").textContent = text;
}

const failure = document.getElementById("failure");
/** An error in the place of the translation, or under the part of it that arrived. */
function fail(e, partial = false) {
  old = null;
  if (!partial) showOutput("");
  tools.hidden = !partial;
  result.classList.toggle("partial", partial);
  result.hidden = failure.hidden = false;
  failure.querySelector("p").textContent = errorText(e);
}
const reading = document.getElementById("reading");
const wide = matchMedia("(min-width: 696px)");
const pairs = sideBySide({ input, output, parts:partsEl, sheets:document.querySelector(".sheets"), wide });
const wordBox = document.getElementById("word");
const sourceTools = document.getElementById("source-tools");
const tools = document.getElementById("tools");
const langsBox = document.getElementById("langs");
const PREFS_KEY = "aerra.quick.langs";

let settings = null;
let languages = [];
let last = null; // { translation, detected, target, text }
// Translations of this opening of the window, by everything they depend on. Forgotten when it hides.
const done = new Map();
// What the user made of a translation, by resultKey: { text, translation, detected, target, typed, edited }.
const edits = new Map();
let era = 0; // an answer asked for before a clearing must not be kept after it
function forget() {
  done.clear();
  era++;
  // A long text on its way still needs its parts: finishParts drops them.
  if (!run) chunker.forget();
}
// The language auto-detect found, shown in the source picker until the text or languages change.
let shownDetected = null;
let liveTimer = 0;
let liveDraft = null; // { key, text, id }: live translations of one draft share a history entry
let request = 0;
let pending = false;
let flight = null; // AbortController of a text that goes in one request
let run = null; // a long text on its way, part by part (see translateParts)
// What the sheet shows of the last translation, by parts: { key, segments: [{ src, out }] }.
let shownParts = null;
// The translation on screen belongs to an older original: { last, pairs }, null when it is the current one.
let old = null;
const wholeText = (text) => ({ key: null, segments: [{ src: null, out: text }] });
const chunker = createChunkTranslator(translatePart, onParts);
/** The answer on its way is no longer wanted. An edit keeps the parts the new text may still have. */
function abandon({ edit = false } = {}) {
  pending = false;
  request++;
  flight?.abort();
  flight = null;
  run = null;
  if (edit) chunker.rest();
  else chunker.cancel();
}
/** The translation on screen, also one that is still arriving. */
const onScreen = () => partsEl.hidden ? output.value : partsEl.textContent;
/** The part of `onScreen` that may be copied: an old translation is not handed out as the one of this text. */
const current = () => old || partsEl.querySelector(".stale-part") && !partsEl.hidden ? "" : onScreen();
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
// The whole screen for long texts: the button, F11, or a double click on the header. The size the user had comes back.
const frame = window.__TAURI__?.window?.getCurrentWindow();
const growBtn = iconButton("maximize", "", () => { frame?.toggleMaximize().catch(() => {}); });
growBtn.classList.add("quick-grow");
closeBtn.before(growBtn);
async function syncFrame() {
  const big = Boolean(await frame?.isMaximized?.().catch(() => false));
  document.documentElement.classList.toggle("maximized", big);
  if (growBtn.dataset.big !== String(big)) growBtn.replaceChildren(icon(big ? "restore" : "maximize"));
  growBtn.dataset.big = String(big);
  growBtn.title = t(big ? "win_restore" : "win_maximize") + " (F11)";
  growBtn.setAttribute("aria-label", growBtn.title);
}
window.addEventListener("resize", syncFrame);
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
const copyBtn = h("button.key.quick-copy", { type: "button", onclick: copyTranslation });
const oldNote = h("p.quick-hint.quick-old", { role: "status", hidden: true });
tools.append(speakBtn, oldNote, copyBtn);
const submit = document.getElementById("submit");
const clear = iconButton("erase", "", () => {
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
// With the translation on screen the key is at rest; pressed by hand, it asks for another translation.
submit.addEventListener("click", () => { sound.key("enter"); submitDraft(false, translated()); });

// Microphone: speak instead of typing. The text lands at the cursor in the field, never pasted.
const micBtn = iconButton("mic", "", toggleMic);
micBtn.classList.add("quick-mic");
sourceTools.before(micBtn);
let dictating = false;
let manualDraft = null;
function snapshot() {
  return { id:null, source_text:input.value, text:last?.partial ? undefined : last?.translation, pairs:pairs.list, edited:last?.edited, typed:last?.typed,
    source:prefs.source, target:prefs.target, displayedTarget:last?.target, detected:last?.detected };
}
const navigation = translationHistory({
  snapshot,
  restore(item) { restoreTranslation(item); input.focus(); },
  beforeOpen() { clearTimeout(liveTimer); stopAudio(); clearOptions(); },
});
document.getElementById("window-tools").append(navigation.el);

// Dictionary: the card of a word opens its full entry, the menu looks up the selection or the word at the cursor.
const quickEl = document.querySelector(".quick");
const dict = dictionaryPanel({ invoke, onClose: closeDictionary, speakButton: (text, language) => {
  const b = iconButton("speaker", t("quick_listen"), () => play(text, language, b), ".quick-dict-speak");
  return b;
} });
quickEl.append(dict.el);
let selectionSide = "input"; // the field the user selected in last

// Glossary of the pair on screen, in place of the text fields: add (a selection is filled in), edit and
// delete. The header pickers choose the pair while it is open; nothing is translated until it closes,
// then a translation on screen is redone if the list or the pair changed.
let glossRetranslate = false; // closing redoes the translation: a picker changed, or the list did under one
let glossPairEdited = false;  // the target picker moved off the target of the last translation
const gloss = glossaryPanel({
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
quickEl.append(gloss.el);
const backBtn = document.getElementById("back");
backBtn.append(icon("arrow"));
backBtn.addEventListener("click", () => closeGlossary());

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
  backBtn.hidden = false;
}

function closeGlossary(translateAfter = true) {
  if (!gloss.isOpen) return;
  gloss.close();
  quickEl.classList.remove("gloss-open");
  backBtn.hidden = true;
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
    // The entry is about the original: a translation edited in the meantime still has it.
    if (!last || pending || last.key !== owner.key || !entry.entries?.length) return;
    wordBox.replaceChildren(wordEntry(entry, {
      use: (value) => replaceTranslation(value, 0, output.value.length),
      open: (event) => openDictionary(event, { term:owner.text, side:"input" }),
    }));
    controls();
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
  // The page covers the window: nothing under it takes keys.
  for (const el of covered) el.inert = true;
  dict.focus();
  refreshHint();
}

const covered = document.querySelectorAll(".quick-head,.sheets");
function closeDictionary(restore = true) {
  if (playing?.classList.contains("quick-dict-speak")) stopAudio();
  dict.close();
  quickEl.classList.remove("dict-open");
  for (const el of covered) el.inert = false;
  refreshHint();
  if (restore) {
    const field = selectionSide === "output" && last ? output : input;
    field.focus({ preventScroll: true });
  }
}

// Pronunciation: IPA of the English side, on or off in the menu (Settings remembers it).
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
  // Typing in the translation must not send requests, so its own words have no pronunciation.
  if (!pick || !ipaOn() || (pick.side === "output" && last.typed)) return ipa.clear();
  // The line sits under the side it reads: the translation, or the English original.
  (pick.side === "output" ? speakBtn : speakSourceBtn).after(ipaEl);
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

// The state of the dictation, as on translate.aerra.io: in an empty field it takes the place of the placeholder, else it
// is a line under the text. The open phrase is shown there as a draft until it goes into the field.
const dictation = document.getElementById("dictation");
const heard = document.getElementById("heard");
const wave = document.getElementById("wave");
const shaper = createLevelShaper();
let draft = "";
/** The newest words stay in view: one line under a text, a few in an empty field. */
const DRAFT_CHARS = { line: 70, empty: 180 };
function drawDictation() {
  const state = micBtn.dataset.state, empty = !input.value;
  dictation.hidden = !state;
  dictation.classList.toggle("in-place", empty);
  heard.classList.toggle("draft", Boolean(draft));
  const room = DRAFT_CHARS[empty ? "empty" : "line"];
  const text = draft ? (draft.length > room ? "…" + draft.slice(-room) : draft) : state ? t(state === "recording" ? "quick_listening" : "quick_mic_busy") : "";
  if (heard.textContent !== text) heard.textContent = text;
}
function onDraft(text) {
  if (!dictating) return;
  draft = text;
  drawDictation();
}
function onLevel(level) {
  if (micBtn.dataset.state === "recording") wave.style.setProperty("--voice", Math.max(.5, shaper.next(level)).toFixed(2));
}

function setMic(state) {
  if (state) micBtn.dataset.state = state;
  else delete micBtn.dataset.state;
  micBtn.disabled = state === "transcribing";
  quickEl.classList.toggle("recording", state === "recording");
  if (state !== "recording") { shaper.reset(); wave.style.removeProperty("--voice"); }
  if (!state) draft = "";
  speakSourceBtn.disabled = dictating;
  drawSpeak();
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
  if (layout.applying) return pairs.edited();
  edited();
  // An input method still composing has not produced the text yet: compositionend schedules it.
  if (!e.isComposing) scheduleLive(liveDelay(e.inputType, e.data, pauseMs()));
});
input.addEventListener("compositionend", () => scheduleLive(pauseMs()));
// The blocks of a field stay as they are while an input method writes in it.
for (const field of [input, output]) field.addEventListener("compositionend", () => pairs.edited());
const copyTimers = new Map();

// The wrong keyboard is fixed in the translation as well. Each field has a tracker of its own, and a tracker
// changes its field only while the caret is in it.
const editLayout = quickLayout(output, copyBtn,
  () => settings?.translate?.layout_fix && !dictating && !output.readOnly, invoke);
fieldUndo(input);
fieldUndo(output);
output.addEventListener("input", () => reworded(!choosing));

/** The text on screen is now the user's: Copy, reading aloud, swap and the history steps all take it from here. */
function reworded(typed) {
  if (!last || pending) return;
  clearOptions();
  clearTimeout(copyTimers.get(copyBtn));
  delete copyBtn.dataset.copied;
  if (playing === speakBtn) stopAudio();
  navigation.edit();
  pairs.edited();
  // An edit of the original still finds the parts it did not touch, with what the user wrote in them.
  shownParts &&= { ...shownParts, segments: edit(shownParts.segments, "out", output.value, (items) => ({ src: null, out: joined(items) })) };
  last = { ...last, id:null, restored:false, edited:true, typed:typed || Boolean(last.typed), translation:output.value, parts:shownParts };
  // An emptied field is not an edit worth keeping: its tab goes back to the translation.
  if (output.value.trim()) keepEdit();
  else edits.delete(last.key);
  // The pronunciation of the translation is an old one now. That of an English original stays.
  if (ipaSide()?.side === "output") updateIpa();
  controls();
}

function keepEdit() {
  // What was made of an unfinished translation is not a translation of the text.
  if (last.partial) return;
  const { text, translation, detected, target, typed, parts } = last;
  edits.set(last.key, { text:text.trim(), translation, detected, target, typed, parts, pairs:pairs.list, edited:true });
}

/** The Copy key and Enter: a word on the wrong keyboard is fixed first, as before a translation. */
async function copyTranslation() {
  // What arrived so far can be taken already.
  if (!last) return copyText(current(), copyBtn, request);
  const before = output.value;
  if (!await editLayout.flush(true) && before !== output.value) return;
  copyText(last?.translation, copyBtn, last);
}

function liveOn() {
  return Boolean(settings?.translate?.live);
}

/** One translation takes up to LIMIT characters (selection.rs). Over PART a local model waits for Enter. */
const LIMIT = 50000, PART = 5000;
const count = document.getElementById("count");
const tooLong = () => input.value.trim().length > LIMIT;
/** Whether an edit alone may translate the text. In parts only the changed one is sent, so any length will do. */
const liveFits = () => liveOn() && !tooLong() && (!settings?.translate?.local_model || input.value.trim().length <= PART);

/** Translates the current text after `ms`, when Live translation is on; a newer edit restarts it. */
function scheduleLive(ms) {
  clearTimeout(liveTimer);
  // The glossary panel covers the text: it is translated when the panel closes.
  if (!liveFits() || !input.value.trim() || gloss.isOpen) return;
  liveTimer = setTimeout(() => { if (liveOn()) submitDraft(true); }, ms);
}

let submission = 0;
/** The translation on screen belongs to the text and the choices on screen. */
const translated = () => Boolean(last && !pending && !result.hidden && last.key === resultKey());
async function submitDraft(live = false, again = false) {
  const attempt = ++submission;
  clearTimeout(liveTimer);
  const mine = request;
  const source = input.value;
  const checked = await layout.flush(!live);
  // Nothing changed since the translation on screen: live must not put it back over an edit.
  if (live && translated()) return;
  if (attempt !== submission || mine !== request || (!checked && source !== input.value) || (live && !liveOn())) return;
  translate({ live, again });
}

function edited() {
  navigation.edit();
  if (dict.open) closeDictionary(false);
  clearOptions();
  abandon({ edit:true });
  translateAfterSave = false;
  clearTimeout(liveTimer);
  ipa.clear();
  if (audio || playing) stopAudio();
  if (copySourceBtn.dataset.copied) resetCopy(copySourceBtn);
  // The previous translation stays in view, dimmed, with its languages, until the new one arrives.
  const keep = input.value.trim() && !result.hidden && !reading.classList.contains("waiting") && onScreen();
  const before = old ?? { last: last?.partial ? null : last, pairs: pairs.list };
  last = null;
  old = keep ? before : null;
  failure.hidden = true;
  if (keep) {
    // The edit was taken back: this is the translation of the text again.
    const same = old.last?.key === resultKey() && (edits.has(old.last.key) || done.has(doneKey()));
    if (same) return showCurrent();
    pairs.edited();
    showOld();
  } else {
    result.hidden = true;
    pairs.set([]);
  }
  if (!input.value.trim()) liveDraft = null;
  if (!keep) setDetected(null);
  controls();
  if (!keep && targetPicker) targetPicker.setOptions(targetOptions(), target());
}

/** Dims the old translation. Of a long text only the paragraphs or the parts that the edit changed, whichever is less. */
function showOld() {
  const chunks = splitChunks(input.value.trim()), text = onScreen();
  const byParts = shownParts?.key && chunks.length > 1 && joined(shownParts.segments) === text;
  result.classList.remove("partial", "fresh");
  result.classList.toggle("long", Boolean(byParts));
  output.classList.add("muted");
  if (!pairs.fits(input.value, text)) pairs.link([{ src:input.value, out:text }]);
  if (byParts) {
    const same = (p) => JSON.stringify([p.src.trim(), p.out]), before = new Set(old.pairs.map(same));
    const dimmed = (list) => list.reduce((n, s) => n + (s.stale ? s.out.length : 0), 0);
    const [a, b] = [pairs.list.map((p) => ({ out:p.out, stale:!before.has(same(p)) })), outdated(shownParts.segments, chunks)];
    drawParts(partsEl, dimmed(a) < dimmed(b) ? a : b, pairs.blocks);
    partsEl.hidden = false;
  } else if (!partsEl.hidden) {
    output.value = text;
    partsEl.hidden = true;
  }
  pairs.align();
}

function showCurrent() {
  ({ last } = old);
  const kept = old.pairs;
  old = null;
  output.classList.remove("muted");
  result.classList.remove("long");
  partsEl.hidden = true;
  tools.hidden = false;
  pairs.restore(kept);
  navigation.refresh(settings?.save_history === false ? null : last.id);
  updateIpa();
  controls();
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
  const act = (key, onclick) => h("button.link-btn", { type:"button", onclick }, t(key));
  if (mismatch) hint.replaceChildren(t("quick_mismatch", { v: last.detected }), " ", act("quick_switch", () => {
    stopAudio();
    prefs.source = listName(last.detected, languages) ?? "auto";
    savePrefs();
    setDetected(null);
    renderPickers();
    retranslate();
  }));
  else if (!settings?.translate?.local_model && unchangedWord()) hint.replaceChildren(act("quick_check_dict", (event) => openDictionary(event, { term:last.text, side:"input" })));
  else if (tooLong()) hint.textContent = t("text_too_long");
  else hint.textContent = input.value.trim().length > PART && !liveFits() && !pending && !translated() ? t("quick_long") : "";
}

/** The length of the original against the limit, as on translate.aerra.io. */
function drawCount() {
  const n = input.value.length;
  count.hidden = !n;
  count.classList.toggle("over", tooLong());
  count.replaceChildren(n.toLocaleString("en-US"), h("span", null, " / " + LIMIT.toLocaleString("en-US")));
}

const textSize = (n) => (n <= 60 ? 19 : n <= 160 ? 17 : 15.5) + "px";
/** Which key is lit, how the sheets share the window, and what the menu offers. */
function controls() {
  const text = input.value.trim(), local = !!settings?.translate?.local_model, ready = translated();
  navigation.label(dictating || savingTranslationSetting);
  refreshHint();
  drawDictation();
  drawCount();
  clear.hidden = !input.value;
  sourceTools.hidden = !text;
  submit.disabled = !text || tooLong() || savingTranslationSetting || pending;
  submit.classList.toggle("blue", !submit.disabled && !ready);
  submit.classList.toggle("rest", submit.disabled || ready);
  submit.replaceChildren(t("tr_key_text"), ...(submit.disabled || ready ? [] : [icon("enter")]));
  output.readOnly = !last || pending || result.hidden || !failure.hidden && !last.partial || output.classList.contains("muted");
  if (old) tools.hidden = liveOn(); // live translation replaces it in a moment
  oldNote.hidden = !old;
  oldNote.textContent = old ? t("quick_old") : "";
  wordBox.inert = Boolean(old);
  drawCopy();
  drawSpeak();
  swapBtn.disabled = prefs.source === "auto" && !last?.detected;
  micBtn.replaceChildren(icon(micBtn.dataset.state === "recording" ? "stop" : "mic"),
    ...(micBtn.dataset.state === "recording" ? [h("span", null, t("quick_stop"))] : text ? [] : [h("span", null, t("quick_mic"))]));
  input.style.setProperty("--size", textSize(input.value.length));
  // Paragraphs arrive one by one: the size of the text must not change under the reader.
  const size = pending || output.value.includes("\n") ? Math.max(input.value.length, output.value.length) : output.value.length;
  output.style.setProperty("--size", textSize(size));
  partsEl.style.setProperty("--size", textSize(Infinity));
  // Before a translation nearly all the room belongs to the original. A long translation is given most of it to be read,
  // and gives it back as soon as the original is edited.
  const long = input.value.length > 150, shown = !result.hidden;
  const [from, to] = !shown ? [1.75, 1] : run || last?.partial || long && pending && !tools.hidden || ready && (long || wordBox.childElementCount) ? [1, 2.4] : long && !pending ? [1.6, 1.32] : [1, 1.32];
  quickEl.style.setProperty("--from", from);
  quickEl.style.setProperty("--to", to);
  // While Translate changes a setting, no second change may start.
  quickEl.toggleAttribute("data-saving", savingTranslationSetting);
  for (const tab of toneTabs) {
    tab.setAttribute("aria-disabled", String(savingTranslationSetting || tab.disabled));
    // A dot marks the tones that open at once.
    tab.classList.toggle("ready", !tab.disabled && Boolean(text) && (edits.has(resultKey(tab.dataset.tone)) || done.has(doneKey(tab.dataset.tone))));
  }
  menu?.setOptions([
    ...(local ? [] : [{ value:"dict", label:t("quick_dict_word"), icon:"book", disabled:!text }, { value:"gloss", label:t("gl_title"), icon:"glossary" }]),
    { value:"again", label:t("quick_retry"), icon:"again", disabled:!ready },
    { value:"back", label:t("quick_previous"), icon:"history", hint:"Alt+←", disabled:!navigation.can(1) },
    { value:"forward", label:t("quick_next"), icon:"arrow", hint:"Alt+→", disabled:!navigation.can(-1) },
    { separator:true },
    ...(local ? [] : [{ value:"ipa", label:t("quick_ipa"), icon:"voice", hint:t(ipaOn() ? "quick_on" : "quick_off") }]),
    { value:"live", label:t("tr_live"), icon:"bolt", hint:t(liveOn() ? "quick_on" : "quick_off") },
  ], null);
  if (menu) menu.el.querySelector(".picker-btn").title = t("quick_more");
  pairs.align(); // the letters may have got another size
  requestAnimationFrame(edges);
}

// Side by side the sheets grow with their texts and scroll together, like the page of translate.aerra.io (quick.css).
const sheets = document.querySelector(".sheets");
sheets.addEventListener("scroll", () => closeCard(), { passive: true });
/** A translation of another text is read from its beginning. */
function readFromTop() { reading.scrollTop = sheets.scrollTop = 0; }

// Text that goes on under the edge fades out there instead of being cut through a line.
function edges() {
  for (const el of [input, reading]) el.classList.toggle("cut", el.scrollHeight - el.clientHeight - el.scrollTop > 4);
}
for (const el of [input, reading]) {
  el.addEventListener("scroll", edges);
  new ResizeObserver(edges).observe(el);
}

// While the first words are on their way: how long it still takes. The times come from this user's earlier translations.
const waitEl = document.getElementById("wait");
let stopWait = null;
new MutationObserver(async () => {
  const waiting = reading.classList.contains("waiting");
  if (waiting === Boolean(stopWait)) return;
  if (!waiting) {
    stopWait();
    stopWait = null;
    waitEl.hidden = true;
    return;
  }
  let over = false, stop = () => {};
  stopWait = () => { over = true; stop(); };
  waitEl.textContent = "";
  waitEl.hidden = false;
  const began = performance.now(), chars = run ? run.chunks[0].length : input.value.trim().length;
  const eta = await invoke("quick_estimate", { chars }).catch(() => null);
  if (over) return;
  stop = startCountdown({ eta_ms: eta === null ? null : Math.max(1, eta - (performance.now() - began)) }, ({ text, short, late, progress }) => {
    waitEl.textContent = late ? t("long_wait") + ", " + short : progress === null ? short : text;
  });
}).observe(reading, { attributeFilter: ["class"] });

function drawCopy() {
  const copied = Boolean(copyBtn.dataset.copied), lit = translated() && Boolean(last.translation.trim());
  copyBtn.disabled = !(last ? last.translation : pending || run ? current() : "").trim();
  copyBtn.classList.toggle("blue", lit);
  copyBtn.classList.toggle("rest", copyBtn.disabled);
  copyBtn.classList.toggle("down", copied);
  copyBtn.replaceChildren(icon(copied ? "check" : "copy"), t(copied ? "quick_copied" : "quick_copy"), ...(lit && !copied ? [icon("enter")] : []));
  copyBtn.title = t(copied ? "bubble_copied" : "quick_copy_translation");
}

function drawSpeak() {
  const finished = last && !last.partial;
  speakBtn.disabled = dictating || !finished;
  speakBtn.title = t(speechKey(speakBtn) || (finished ? "quick_listen_translation" : "quick_listen_later"));
  speakBtn.setAttribute("aria-label", speakBtn.title);
}

async function saveSetting(patch) {
  try { applySettings(await invoke("update_settings", { patch: { translate: patch } })); }
  catch (e) { showHintError(e); }
}
const actions = {
  dict: () => openDictionary(),
  gloss: () => openGlossary(),
  again: () => submitDraft(false, true),
  back: () => navigation.move(1),
  forward: () => navigation.move(-1),
  ipa: toggleIpa,
  live: async () => { await saveSetting({ live: !liveOn() }); scheduleLive(0); },
};

let sourcePicker = null;
let targetPicker = null;
let modelPicker = null;
// The three tones are tabs of the translation.
const toneTabs = TONES.map(value => h("button.tab", { type:"button", role:"tab", "data-tone":value, onclick:() => chooseTone(value) }));
const toneList = h("div.tone-tabs", { role:"tablist", onkeydown:(e) => {
  const step = { ArrowRight:1, ArrowLeft:-1 }[e.key];
  if (!step) return;
  e.preventDefault();
  const open = toneTabs.filter(tab => !tab.disabled);
  const next = open[(open.indexOf(e.target) + step + open.length) % open.length];
  next.focus();
  next.click();
} }, toneTabs);
const noTones = h("span.no-tones", { hidden:true });
const tabsEl = document.getElementById("tabs"), tabsHome = tabsEl.nextElementSibling;
tabsEl.append(toneList, noTones);
// In a wide window tone, address and model stand in the header, on the right over the translation, so both sheets are
// equally tall. The same width is in quick.css.
function placeTabs() {
  const focused = tabsEl.contains(document.activeElement) ? document.activeElement : null;
  if (wide.matches) document.getElementById("grip").after(tabsEl); else tabsHome.before(tabsEl);
  focused?.focus({ preventScroll: true });
}
wide.addEventListener("change", placeTabs);
placeTabs();
function chooseTone(style) {
  if (savingTranslationSetting || style === translationTone(currentModel(), settings?.translate?.style).style) return;
  sound.key("tab");
  saveTranslationSetting({ style });
}

// Languages with two ways to say "you" show the choice next to the tones. For the rest it is in the menu.
const YOU = { Russian:["ты","вы"], Ukrainian:["ти","ви"], Bulgarian:["ти","вие"], German:["du","Sie"], French:["tu","vous"], Spanish:["tú","usted"],
  Italian:["tu","Lei"], Polish:["ty","Pan"], Czech:["ty","vy"], Portuguese:["você","o senhor"], Turkish:["sen","siz"], Dutch:["je","u"] };
const you = () => YOU[(last?.target || target()).split(" (")[0]];
let addressPicker = null;
let tonePicker = null; // the same three tones as one button, for the header of a wide window
let address = null;
let menu = null;

function buildMenus() {
  addressPicker?.el.remove();
  tonePicker?.el.remove();
  menu?.el.remove();
  address = segmented(["auto", "informal", "formal"].map(value => ({
    value, label: t("address_" + value),
  })), "auto", formality => {
    if (savingTranslationSetting) return false;
    return saveTranslationSetting({ formality });
  }, t("tr_address"));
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
  const footer = h("div.quick-address", null, h("span", null, t("tr_address")), address);
  menu = picker({ label:t("quick_more"), value:null, options:[], width:318, footer,
    onChange:(value) => { menu.setOptions([], null); controls(); actions[value]?.(); } });
  menu.el.classList.add("quick-more");
  const button = menu.el.querySelector(".picker-btn");
  button.classList.add("icon-btn");
  button.replaceChildren(icon("more"));
  document.getElementById("window-tools").append(menu.el);
  tonePicker = picker({ label:t("tr_tone"), value:"chat", options:[], width:170, onChange:chooseTone });
  tonePicker.el.classList.add("quick-tone");
  addressPicker = picker({ label:t("tr_address"), value:"auto", options:[], width:190,
    buttonLabel:(o) => { const pair = you() ?? []; return o.value === "auto" ? pair.join(" / ") : pair[o.value === "formal" ? 1 : 0] ?? ""; },
    onChange:(formality) => saveTranslationSetting({ formality }) });
  addressPicker.el.classList.add("quick-you");
}

function syncTone() {
  const { style, available } = translationTone(currentModel(), settings?.translate?.style);
  const raw = style === "raw", local = !!settings?.translate?.local_model;
  const formality = raw ? "informal" : settings?.translate?.formality ?? "auto";
  toneList.setAttribute("aria-label", t("tr_tone"));
  for (const tab of toneTabs) {
    const { tone } = tab.dataset, on = tone === style, usable = available.includes(tone);
    tab.textContent = t("tone_" + tone);
    tab.title = t(usable ? "tone_hint_" + tone : "tone_limited");
    tab.disabled = !usable;
    tab.setAttribute("aria-selected", String(on));
    tab.tabIndex = on ? 0 : -1;
  }
  tonePicker.setOptions(TONES.map(value => ({ value, label:t("tone_" + value), disabled:!available.includes(value) })), style);
  tonePicker.el.querySelector("button").title = t("tone_hint_" + style);
  tonePicker.el.hidden = local;
  toneList.hidden = local;
  noTones.hidden = !local;
  noTones.textContent = t("quick_no_tones");
  const pair = you();
  addressPicker.el.hidden = local || !pair;
  addressPicker.setOptions(["auto", "informal", "formal"].map((value, i) => ({ value, label:t("address_" + value), hint:pair?.[i - 1] })), formality);
  addressPicker.el.querySelector("button").disabled = raw;
  addressPicker.el.title = t(raw ? "tr_address_raw" : "tr_address_hint");
  address.parentNode.hidden = local;
  address.syncValue(formality);
  address.title = t(raw ? "tr_address_raw" : "tr_address_hint");
  for (const b of address.children) b.disabled = raw;
}
window.addEventListener("resize", () => { menu?.close(); closeCard(); });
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
  modelPicker.effort.querySelector("button").disabled = true;
  const button = modelPicker.el.querySelector("button");
  // Switching between local and cloud rebuilds the controls: focus moves to the new button.
  const focused = document.activeElement === button;
  // The picker blocks reopening while aria-disabled and keeps keyboard focus.
  button.setAttribute("aria-disabled", "true");
  savingTranslationSetting = true;
  controls();
  abandon();
  translateAfterSave = true;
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
    if (last || old) return showHintError(e);
    fail(e);
  } finally {
    savingTranslationSetting = false;
    button.removeAttribute("aria-disabled");
    modelPicker.effort.querySelector("button").disabled = false;
    controls();
    if (focused && !button.isConnected) modelPicker.el.querySelector("button").focus({ preventScroll:true });
  }
}
const swapBtn = h("button.key.swap", { type:"button", onclick:swap }, icon("swap"));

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
      buttonLabel: (o) => (o.value !== "auto" ? o.label
        : shownDetected ? t("quick_auto_detected", { v: shownDetected.replace(/ \((US|UK)\)$/, "") }) : t("quick_auto")),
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
    modelPicker?.effort.remove();
    modelPicker = translationControls(currentModel(), settings?.translate?.reasoning, chooseModel, true, true);
    modelPicker.el.classList.add("quick-model");
    buildMenus();
    document.getElementById("tabs").append(tonePicker.el, addressPicker.el, modelPicker.effort, modelPicker.el);
    langsBox.replaceChildren(sourcePicker.el, swapBtn, targetPicker.el);
  } else {
    sourcePicker.setOptions(sourceOptions(), prefs.source);
    targetPicker.setOptions(targetOptions(), last?.target || target());
    modelPicker.sync(currentModel(), settings?.translate?.reasoning);
  }
  syncTone();
}

function swap() {
  stopAudio();
  sound.key("x");
  swapBtn.classList.toggle("turned");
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
  if (last?.translation.trim() && !last.partial) input.value = last.translation;
  if (copySourceBtn.dataset.copied) resetCopy(copySourceBtn);
  last = null;
  pairs.set([]);
  shownDetected = null;
  renderPickers();
  retranslate();
}

function label() {
  labelHandles();
  controls();
  submit.title = t("tr_key_text") + " (Enter)";
  document.getElementById("idle").textContent = t("quick_idle");
  backBtn.title = t("cc_back") + " (Esc)";
  backBtn.setAttribute("aria-label", backBtn.title);
  output.setAttribute("aria-label", t("s_translate"));
  for (const field of [input, output]) field.setAttribute("aria-keyshortcuts", "Control+Enter");
  input.placeholder = t("quick_placeholder_long");
  input.setAttribute("aria-label", t("quick_placeholder"));
  clear.title = t("quick_clear");
  clear.setAttribute("aria-label", clear.title);
  refreshHint();
  micBtn.title = t({ recording: "quick_mic_stop", transcribing: "quick_mic_busy" }[micBtn.dataset.state] ?? "quick_mic");
  micBtn.setAttribute("aria-label", micBtn.title);
  micBtn.className = micBtn.dataset.state === "recording" ? "key red quick-mic" : "icon-btn quick-mic";
  for (const [b, key] of [[closeBtn, "bubble_close"], [swapBtn, "quick_swap"],
    [speakSourceBtn, speechKey(speakSourceBtn) || "quick_listen_original"],
    [copySourceBtn, copySourceBtn.dataset.copied ? "bubble_copied" : "copy_original"]]) {
    b.title = t(key);
    b.setAttribute("aria-label", t(key));
  }
  closeBtn.title += " (Esc)";
  syncFrame();
  stopBtn.title = t("bubble_stop");
  stopBtn.setAttribute("aria-label", stopBtn.title);
  drawSpeak();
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
  if (input.value.trim().length > PART && !liveFits()) {
    edited();
    result.hidden = true;
    old = null;
    controls();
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

/** Everything a translation depends on: a second look at it costs no request. */
function resultKey(tone = settings?.translate?.style) {
  const tr = settings?.translate ?? {}, model = currentModel(), local = !!tr.local_model;
  const { style } = translationTone(model, tone);
  return JSON.stringify([input.value.trim(), prefs.source, target(), model, local ? null : style, local || style === "raw" ? null : tr.formality, tr.reasoning?.[model]]);
}

/** What the parts of a text depend on besides the languages. */
function partOptions() {
  const tr = settings?.translate ?? {}, model = currentModel(), { style } = translationTone(model, tr.style);
  return JSON.stringify([model, style, style === "raw" ? null : tr.formality, tr.reasoning?.[model], tr.cloud_glossary && tr.glossary]);
}

// A detected language equal to the target turns the translation around, into the first other pinned language.
const doneKey = (tone) => resultKey(tone) + JSON.stringify(favorites());

async function translate({ live = false, again = false } = {}) {
  layout.reset();
  editLayout.reset();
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
  const byHand = Boolean(old) && !liveOn();
  old = null;
  resetCopy(copyBtn);
  last = null;
  targetPicker.setOptions(targetOptions(), target());
  syncTone();
  abandon({ edit:true }); // the parts still wanted are taken over
  pending = true;
  const mine = request;
  if (playing !== speakSourceBtn) stopAudio();
  // A live retranslation keeps the previous text in view; a first one shows the progress line.
  const keep = liveOn() && !result.hidden && onScreen() && failure.hidden;
  const key = doneKey(), asked = resultKey(), since = era;
  const known = again ? null : edits.get(asked) ?? done.get(key);
  // A local model works through the text on its own and shows it as it goes.
  const chunks = known || settings?.translate?.local_model ? [] : splitChunks(text);
  if (chunks.length > 1) return translateParts({ text, chunks, again, key, asked, since, anew:byHand });
  chunker.cancel();
  result.hidden = false;
  tools.hidden = true;
  failure.hidden = true;
  if (!partsEl.hidden) output.value = partsEl.textContent;
  partsEl.hidden = true;
  result.classList.remove("long", "partial");
  output.classList.add("muted");
  reading.classList.toggle("waiting", !keep && !known);
  if (!keep) showOutput(known ? "" : t("quick_translating"));
  controls();
  // Finished paragraphs, lines or sentences are shown at once, the rest when the answer ends.
  const paragraphs = createParagraphBuffer(unitOf(text));
  let arrived = false, ended = false;
  const show = (finished) => {
    if (mine !== request || !finished) return;
    if (!arrived) {
      arrived = true;
      output.value = "";
      if (keep) reading.scrollTop = 0;
      else readFromTop();
      output.classList.remove("muted");
      result.classList.remove("fresh");
      reading.classList.remove("waiting");
      tools.hidden = false;
    }
    output.value += finished;
    pairs.link([{ src:input.value, out:output.value, partial:true }]);
    controls();
  };
  const owner = flight = known ? null : new AbortController();
  try {
    const r = known ?? await translateWhole({ text, source: prefs.source, target: target(), group: draftGroup(text) },
      owner.signal, (piece) => { if (!ended) show(paragraphs.push(piece)); });
    if (mine !== request) return;
    ended = true;
    if (!known && since === era) done.set(key, r);
    if (again) edits.delete(asked);
    // The first translation of another original ends the edits of the one before.
    for (const [k, edit] of edits) if (edit.text !== text) edits.delete(k);
    if (done.size > 24) done.delete(done.keys().next().value);
    last = { ...r, text, key:asked };
    navigation.refresh(settings?.save_history === false ? null : r.id);
    // Auto reversal changes the displayed direction for this result only.
    targetPicker.setOptions(targetOptions(), r.target);
    // Auto-detect shows the language it found in the source picker, not in a line below.
    setDetected(prefs.source === "auto" ? r.detected ?? null : null);
    output.classList.remove("muted");
    // Paragraphs that are being read stay where they are.
    if (arrived) {
      if (output.value !== r.translation) output.value = r.translation;
      document.getElementById("announcement").textContent = r.translation;
    } else showOutput(r.translation);
    shownParts = r.parts ?? wholeText(r.translation);
    linkResult(r, text);
    tools.hidden = false;
    syncTone();
    updateIpa();
    clearTimeout(previewTimer);
    const shown = last;
    if (live) previewTimer = setTimeout(() => previewWord(shown), 1000);
    else previewWord(shown);
  } catch (e) {
    if (mine !== request) return;
    ended = true;
    // What arrived stays and can be corrected by hand.
    if (arrived) show(paragraphs.end());
    const partial = arrived && Boolean(output.value.trim());
    last = partial ? unfinished(text, output.value) : null;
    setDetected(null);
    output.classList.remove("muted");
    fail(e, partial);
  } finally {
    if (mine === request) { pending = false; flight = null; reading.classList.remove("waiting"); controls(); }
  }
}

/** Pairs of a finished translation. The ones of an edited translation were kept with it. */
function linkResult({ parts, pairs:kept, translation }, text) {
  if (kept) return pairs.restore(kept);
  const chunks = parts?.key ? splitChunks(text) : [];
  const known = chunks.length > 1 && parts.segments.length === chunks.length && parts.segments.every((s, i) => s.src === chunks[i].text);
  pairs.link(known ? sourceParts(input.value, chunks, parts.segments) : [{ src:input.value, out:translation }]);
}

const unfinished = (text, translation, more) => ({ id:null, key:null, partial:true, text, translation, target:target(), detected:null, ...more });

/**
 * A long text goes in parts, a few at once, as on translate.aerra.io (translator/chunks.js). Finished parts are shown
 * in order. After an edit only the changed part is asked for, and its old translation stays dimmed until then.
 */
function translateParts({ text, chunks, again, key, asked, since, anew }) {
  const base = { source:prefs.source, target:target(), options:partOptions() };
  // Asked for by hand after an edit, a new text starts on an empty sheet.
  const visible = !anew && !result.hidden && Boolean(onScreen()) && (failure.hidden || result.classList.contains("partial"));
  const known = shownParts?.segments.some(s => s.src && chunks.some(c => c.text === s.src));
  // The text was in the target language already and went the other way: an edit of it goes there at once.
  const turned = known && shownParts.turned?.from === base.target && base.source === "auto" ? shownParts.turned.to : null;
  if (turned) base.target = turned;
  // An edit has hidden the old translation. It comes back only where the new text still has its parts.
  if (!visible && !(known && shownParts.key === JSON.stringify(base))) shownParts = null;
  run = { mine:request, text, chunks, base, key, asked, since, turned, fresh:again, checked:false, group:draftGroup(text), saved:settings?.save_history !== false };
  result.hidden = false;
  tools.hidden = failure.hidden = true;
  // The writing-in of a short translation would play again when the field takes the place of the parts.
  result.classList.remove("long", "partial", "fresh");
  output.classList.remove("muted");
  wordBox.replaceChildren();
  if (!visible) reading.scrollTop = 0;
  if (!shownParts) readFromTop();
  chunker.start(base, chunks, { fresh:again });
}

function onParts({ chunks, results, error, busy, arrived }) {
  if (!run || run.mine !== request) return;
  const { base } = run, first = results[0];
  // The first part speaks for the text: its language may turn the translation around, once.
  if (first && !run.checked) {
    run.checked = true;
    const to = first.target === base.target ? base.target : run.turned ? target() : first.target;
    if (!to) {
      abandon();
      reading.classList.remove("waiting");
      fail({ code:"translate_same_language" });
      return controls();
    }
    setDetected(prefs.source === "auto" ? first.detected ?? null : null);
    if (to !== base.target) {
      run.turned = to === target() ? null : to;
      run.base = { ...base, target:to };
      targetPicker.setOptions(targetOptions(), to);
      return chunker.start(run.base, chunks, { fresh:run.fresh });
    }
    targetPicker.setOptions(targetOptions(), to);
  }
  const plan = planDisplay(shownParts, JSON.stringify(run.base), chunks, results, arrived);
  if (run.turned) plan.turned = { from:target(), to:run.turned };
  shownParts = plan;
  const has = plan.segments.length > 0;
  // The same text as before keeps its pairs, also those of an old translation that waits for the new one.
  const same = pairs.fits(input.value, joined(plan.segments));
  if (!same && has) pairs.link(sourceParts(input.value, chunks, plan.segments));
  drawParts(partsEl, plan.segments, has ? pairs.blocks : []);
  partsEl.hidden = false;
  pairs.align();
  reading.classList.toggle("waiting", !has && !error);
  tools.hidden = !has;
  if (plan.complete) return finishParts(first, plan);
  if (error) {
    fail(error, has);
    // Translate asks again, and only for the parts that are missing.
    pending = false;
    run.failed = true;
    if (!busy) {
      // The old translation of a changed part stays dimmed: it is not the user's to correct or to copy.
      if (has && !plan.segments.some(s => s.stale)) {
        last = unfinished(run.text, joined(plan.segments), { target:run.base.target, detected:first?.detected ?? null });
        putParts(last.translation);
      }
      run = null;
    }
  }
  controls();
}

/** The parts become the text of the field. It takes their place without moving. */
function putParts(text) {
  const top = reading.scrollTop;
  const gaps = [...partsEl.children].map((el) => el.gap ?? 0);
  output.value = text;
  output.split(pairs.blocks);
  // With the gaps at once: a text that is shorter for a moment would move the scroll.
  output.blocks.forEach((el, i) => { el.gap = gaps[i] ?? 0; el.style.setProperty("--gap", el.gap + "px"); });
  partsEl.hidden = true;
  pairs.align();
  controls();
  reading.scrollTop = top;
}

function finishParts(first, plan) {
  const { text, key, asked, since, base, group, saved } = run;
  const detected = first.detected ?? (base.source === "auto" ? null : base.source);
  const r = { id:null, translation:joined(plan.segments), detected, target:base.target, parts:plan };
  run = null;
  pending = false;
  failure.hidden = true;
  result.classList.remove("partial");
  if (since === era) {
    done.set(key, r);
    if (done.size > 24) done.delete(done.keys().next().value);
  } else chunker.forget();
  edits.delete(asked);
  for (const [k, edit] of edits) if (edit.text !== text) edits.delete(k);
  last = { ...r, text, key:asked };
  putParts(r.translation);
  document.getElementById("announcement").textContent = r.translation;
  targetPicker.setOptions(targetOptions(), r.target);
  syncTone();
  controls();
  if (!saved) return navigation.refresh(null);
  const owner = last;
  invoke("keep_quick_translation", { text, translation:r.translation, target:r.target, detected, group }).then((id) => {
    r.id = id;
    if (last !== owner) return;
    last.id = id;
    navigation.refresh(id);
  }).catch(() => {});
}

function resetCopy(button) {
  clearTimeout(copyTimers.get(button));
  delete button.dataset.copied;
  if (button !== copyBtn) button.replaceChildren(icon("copy"));
  label();
}

/** Copies text and shows a check on the button; `owner` is the result (or its request) the text belongs to, if any. */
async function copyText(text, button, owner = null) {
  if (!text) return;
  try {
    await invoke("copy_text", { text });
    if (owner ? owner !== last && owner !== request : text !== input.value) return; // edited while it was copied
    button.dataset.copied = "1";
    if (button !== copyBtn) button.replaceChildren(icon("check"));
    label();
    clearTimeout(copyTimers.get(button));
    copyTimers.set(button, setTimeout(() => resetCopy(button), 1400));
  } catch (e) {
    if (owner && owner !== last && owner !== request) return;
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
  if (!stopBtn.isConnected) playing.after(rateBtn, stopBtn);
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

// Context remains local for dictionary entries. Alternatives use the bounded
// translated context and omit unrelated source text when there is no segment map.
function selectionContext(text, start, end, limit) {
  return {
    before: text.slice(Math.max(0, start - limit), start).replace(/^[\uDC00-\uDFFF]/, ""),
    after: text.slice(end, end + limit).replace(/[\uD800-\uDBFF]$/, ""),
  };
}

const optionCache = new Map();
let card = null; // the open card of a word or a phrase
function closeCard() { card?.close(); }
const clearOptions = closeCard;

let choosing = false;
/** Puts another wording into the translation, as one step that Ctrl+Z takes back. */
function replaceTranslation(value, start, end) {
  if (!last || pending || output.readOnly) return;
  const text = output.value;
  clearOptions();
  output.focus({ preventScroll:true });
  aboutToEdit(output);
  output.setSelectionRange(start, end);
  choosing = true;
  try {
    if (!document.execCommand("insertText", false, value) && output.value === text) {
      output.setRangeText(value, start, end, "end");
      reworded(false);
    }
  } finally { choosing = false; }
}

/** Opens the card for the selection of a field, or for the word at the caret when asked for from the keyboard. */
function openCard(field) {
  if (settings?.translate?.local_model || pending || dict.open || gloss.isOpen || dictating) return;
  const translation = field === output;
  if (translation && (!last || result.hidden || output.classList.contains("muted"))) return;
  if (field.selectionStart === field.selectionEnd) {
    const word = wordRangeAt(field.value, field.selectionStart);
    if (word) field.setSelectionRange(word.start, word.end);
  }
  closeCard();
  const raw = field.value.slice(field.selectionStart, field.selectionEnd);
  const term = raw.trim();
  if (!term || term.length > 500 || /[\n\r]/.test(term)) return;
  const start = field.selectionStart + raw.length - raw.trimStart().length, end = start + term.length;
  const side = translation ? "output" : "input", item = last, context = selectionContext(field.value, start, end, 48);
  const language = translation ? item.target : prefs.source === "auto" ? item?.detected : prefs.source;
  const opened = card = wordCard({
    host: quickEl, term, rect: textRect(field, start, end),
    // Only a single word of the translation is looked up by itself. Selecting in the original is often just editing.
    meaning: translation && isSingleWord(term) ? dict.entryFor(dictionaryRequest({ term, side })).then(entry =>
      [...new Set(entry.entries?.flatMap(part => part.senses?.flatMap(sense => sense.translations ?? []) ?? []))].slice(0, 2).join(", ")) : null,
    listen: (button) => play(term, language, button),
    options: translation && optionsReady ? async () => {
      const args = { selection: term, target: item.target, ...selectionContext(field.value, start, end, 600),
        original: item.text.length <= 1600 ? item.text : "" };
      const key = JSON.stringify(args);
      const choices = optionCache.get(key) ?? await invoke("translation_options", args);
      optionCache.set(key, choices);
      if (optionCache.size > 32) optionCache.delete(optionCache.keys().next().value);
      return choices;
    } : null,
    choose: (value) => { if (item === last) replaceTranslation(value, start, end); },
    dictionary: isTerm(term) ? (event) => openDictionary(event, { term, side, context }) : null,
    glossary: term.length <= 100 ? openGlossary : null,
    onClose: (focused) => { if (card === opened) card = null; if (focused) field.focus({ preventScroll:true }); if (playing && opened.el.contains(playing)) stopAudio(); },
  });
}

// A click puts the caret, in both fields. A double click on a word or a selection opens the card, typing closes it.
let selecting = null; // the field in which the left button went down
window.addEventListener("mouseup", (e) => {
  // The button often comes up past the edge of the field or of the window.
  const field = selecting;
  if (e.button !== 0 || !field) return;
  selecting = null;
  // The selection is final a moment after the button comes up.
  setTimeout(() => { if (field.selectionStart !== field.selectionEnd) openCard(field); });
}, true);
for (const field of [input, output]) {
  field.addEventListener("mousedown", (e) => {
    if (e.button !== 0) return;
    selecting = field;
    // On a marked word the browser would drag that word instead of selecting anew.
    if (e.detail === 1 && !e.shiftKey && field.selectionStart !== field.selectionEnd) field.setSelectionRange(field.selectionEnd, field.selectionEnd);
  });
  field.addEventListener("keydown", (e) => {
    if (e.key !== "Enter" || !e.ctrlKey || e.shiftKey || e.altKey || e.isComposing) return;
    e.preventDefault();
    e.stopImmediatePropagation();
    openCard(field);
    card?.el.querySelector(".quick-card-actions button")?.focus();
  });
  field.addEventListener("keydown", pressLit);
}
document.addEventListener("pointerdown", (e) => { if (card && !card.el.contains(e.target)) closeCard(); }, true);
input.addEventListener("focus", () => { selectionSide = "input"; });
output.addEventListener("focus", () => { selectionSide = "output"; });

function resetWindow(hiding = true) {
  layout.reset();
  editLayout.reset();
  optionCache.clear();
  // A long translation on its way goes on behind the hidden window and is there when it opens again.
  const goesOn = hiding && run && !manualDraft;
  if (!goesOn) reading.classList.remove("waiting");
  dict.forget();
  ipa.forget();
  clearTimeout(blurTimer);
  clearTimeout(previewTimer);
  if (hiding) {
    // A short translation on its way is only not shown: it is paid already and goes to the history.
    flight = null;
    forget();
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
  if (!goesOn) {
    abandon();
    chunker.forget();
  }
  translateAfterSave = false;
  // Nothing is on its way to replace it, except in live translation.
  if (old ? liveOn() : output.classList.contains("muted")) {
    result.hidden = true;
    old = null;
  }
  for (const control of [sourcePicker, targetPicker, modelPicker, tonePicker, addressPicker, menu]) control?.close();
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

/** Enter presses the lit key from either field: Translate, or Copy for a translation on screen. */
function pressLit(e) {
  if (e.key !== "Enter" || e.shiftKey || e.isComposing) return;
  e.preventDefault();
  if (e.repeat || (submit.disabled && !savingTranslationSetting)) return;
  const key = translated() && !savingTranslationSetting ? copyBtn : submit;
  if (key === copyBtn && copyBtn.disabled) return;
  sound.key("enter");
  key.classList.add("pressed");
  setTimeout(() => key.classList.remove("pressed"), 130);
  if (key === copyBtn) copyTranslation();
  else submitDraft();
}
document.addEventListener("keydown", (e) => {
  if (e.key === "F11") {
    e.preventDefault();
    if (!e.repeat) growBtn.click();
    return;
  }
  // Esc inside an open picker closes the picker only, and with the dictionary open, the dictionary.
  if (navigation.panel.open) return;
  const step = e.altKey && !e.ctrlKey && !e.shiftKey && { ArrowLeft:1, ArrowRight:-1 }[e.key];
  if (step) {
    e.preventDefault();
    if (!dict.open && !gloss.isOpen) navigation.move(step);
    return;
  }
  if (e.key !== "Escape" || document.querySelector(".picker-panel:not([hidden])")) return;
  if (card) closeCard();
  else if (dict.open) closeDictionary();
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
}

function applySettings(s) {
  const modelChanged = settings?.translate?.local_model !== s?.translate?.local_model;
  if (!s?.translate?.layout_fix) { layout.reset(); editLayout.reset(); }
  const ipaChanged = settings?.translate?.ipa !== s?.translate?.ipa;
  if (modelChanged && settings) {
    clearTimeout(previewTimer);
    clearTimeout(liveTimer);
    stopAudio();
    closeGlossary(false);
    if (pending) {
      abandon();
      result.hidden = true;
    }
    ipa.clear();
    closeDictionary(false);
  }
  if (settings?.ui_language !== s?.ui_language || modelChanged) {
    for (const control of [sourcePicker, targetPicker, modelPicker, tonePicker, addressPicker, menu]) control?.close();
    sourcePicker = null;
  }
  if (settings && ["speech_model","speech_voice","speech_format","default_voice"].some(k => settings.translate[k] !== s?.translate?.[k])) stopAudio();
  // A changed glossary changes every translation.
  const words = (x) => JSON.stringify([x?.translate?.cloud_glossary, x?.translate?.glossary]);
  if (settings && words(settings) !== words(s)) forget();
  settings = s;
  document.documentElement.dataset.theme = s?.theme || "system";
  setLanguage(s?.ui_language ?? "system");
  renderPickers();
  label();
  if (!catalogGeneration || modelChanged) refreshTranslationCatalog();
  if (last && (ipaChanged || modelChanged) && !last.restored) updateIpa();
  // Changed in another window: the parts of one text must not come in two tones.
  if (run && !run.failed && run.base.options !== partOptions()) {
    // The glossary panel covers the text: it is translated when the panel closes.
    if (gloss.isOpen) {
      abandon();
      result.hidden = true;
      glossRetranslate = true;
      controls();
    } else translate();
  }
}

function restoreTranslation(item) {
  resetWindow(false);
  ipa.clear();
  resetCopy(copyBtn);
  resetCopy(copySourceBtn);
  prefs.source = item.source || "auto";
  prefs.target = item.target;
  input.value = item.source_text;
  old = null;
  last = item.text ? { id:item.id, restored:true, text:item.source_text, translation:item.text,
    detected:item.detected, target:item.displayedTarget || item.target, edited:item.edited, typed:item.typed } : null;
  result.hidden = tools.hidden = !last;
  failure.hidden = true;
  output.classList.remove("muted");
  result.classList.remove("long", "partial");
  showOutput(item.text ?? "");
  shownParts = item.text ? wholeText(item.text) : null;
  if (item.text && item.pairs) pairs.restore(item.pairs);
  else pairs.link(item.text ? [{ src:item.source_text, out:item.text }] : []);
  if (last) {
    last.key = resultKey();
    // The tab holds what is on screen: the draft with its edit, or a saved translation as it was.
    if (last.edited) keepEdit();
    else edits.delete(last.key);
  }
  setDetected(item.detected ?? null);
  renderPickers();
  controls();
  readFromTop();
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
  listen("history_expired", () => { if (run) run.saved = false; forget(); navigation.invalidate(); });
  listen("quick_hidden", () => resetWindow());
  // Speech that finishes after the window was reset belongs to nobody: drop it.
  listen("quick_draft", ({ text }) => onDraft(text));
  listen("quick_dictation", ({ text }) => {
    onDraft("");
    if (text && dictating) insertDictation(text);
  });
  listen("state_changed", ({ state, error_key }) => {
    if (!dictating) return;
    if (state === "recording" || state === "transcribing") return setMic(state);
    dictating = false;
    setMic(null);
    if (error_key) showHintError({ code: error_key });
  });
  listen("settings_changed", ({ settings: s }) => applySettings(s));
  listen("mic_level", ({ level }) => onLevel(level));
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
  warm("keyboard");
}

start();
