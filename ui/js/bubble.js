// Translation popup: the translation, Read aloud (pause / resume), Copy, Replace (only for the
// user's own text) and Close. The grip and the language line drag the window.
// The window never takes focus (backend: focusable(false)); mousedown is cancelled so a click
// does not pull focus from the app the user is typing in. It sizes itself to the content.

import { labelHandles } from "./translator-window.js";
import { speechUrl } from "./translate-models.js";
import { invoke, listen, isMock } from "./ipc.js";
import { t, setLanguage, errorText } from "./i18n.js";

const WIDTH = 360;
const MAX_HEIGHT = 420;
const box = document.getElementById("bubble");
const text = document.getElementById("translation");
const langs = document.getElementById("langs");
const copyBtn = document.getElementById("copy");
const replaceBtn = document.getElementById("replace");
const closeBtn = document.getElementById("close");
const speakBtn = document.getElementById("speak");
const stopBtn = document.getElementById("speak-stop");
const rateBtn = document.getElementById("rate");
const voiceBtn = document.getElementById("voice");
const autoBtn = document.getElementById("auto");

/** Speech options, kept in this window's storage: auto-read, speed and voice (the site's voices). */
const RATES = [0.5, 0.75, 1, 1.25, 1.5, 2];
const PREFS_KEY = "aerra.bubble.speech";
const prefs = { auto: false, rate: 1, voice: "female" };
try {
  Object.assign(prefs, JSON.parse(localStorage.getItem(PREFS_KEY) || "{}"));
} catch {}
if (!RATES.includes(prefs.rate)) prefs.rate = 1;
if (prefs.voice !== "male") prefs.voice = "female";
prefs.auto = prefs.auto === true;
const savePrefs = () => localStorage.setItem(PREFS_KEY, JSON.stringify(prefs));

let speech = {};
function showPrefs() {
  voiceBtn.hidden = !!speech.speech_model;
  rateBtn.textContent = `${prefs.rate}×`;
  rateBtn.title = t("bubble_rate");
  rateBtn.setAttribute("aria-label", `${t("bubble_rate")}: ${prefs.rate}×`);
  const voice = speech.default_voice ?? prefs.voice;
  voiceBtn.textContent = voice === "male" ? "♂" : "♀";
  const voiceName = t(voice === "male" ? "bubble_voice_male" : "bubble_voice_female");
  voiceBtn.title = voiceName;
  voiceBtn.setAttribute("aria-label", voiceName);
  autoBtn.textContent = t("bubble_auto");
  autoBtn.title = t("bubble_auto_hint");
  autoBtn.setAttribute("aria-pressed", String(prefs.auto));
}

rateBtn.addEventListener("click", () => {
  prefs.rate = RATES[(RATES.indexOf(prefs.rate) + 1) % RATES.length];
  savePrefs();
  showPrefs();
  if (reading?.audio) reading.audio.playbackRate = prefs.rate;
});
voiceBtn.addEventListener("click", async () => {
  const voice = (speech.default_voice ?? prefs.voice) === "male" ? "female" : "male";
  voiceBtn.disabled = true;
  try {
    await invoke("set_default_voice", {voice});
    prefs.voice = voice;
    savePrefs();
    showPrefs();
  } catch (e) {
    showLangsError(errorText(e));
  } finally {
    voiceBtn.disabled = false;
  }
});
autoBtn.addEventListener("click", () => {
  prefs.auto = !prefs.auto;
  savePrefs();
  showPrefs();
});
let current = null;
let langsTimer = 0;

/** System voices for the offline fallback, by translate.aerra.io language name. */
const VOICE_LANGS = {
  "English (US)": "en-US", "English (UK)": "en-GB", English: "en-US", Russian: "ru-RU", Ukrainian: "uk-UA",
  Bulgarian: "bg-BG", German: "de-DE", French: "fr-FR", Spanish: "es-ES", Italian: "it-IT", Polish: "pl-PL",
  Portuguese: "pt-PT", Turkish: "tr-TR", Czech: "cs-CZ", Dutch: "nl-NL", Japanese: "ja-JP",
};

/**
 * Read aloud. One reading at a time: { text, audio | utterance, state }. Pause keeps the
 * position, so the next press resumes from there; a different selection starts a new reading.
 * Generated clips are kept by text: playing the same text again is instant and free.
 */
const takes = new Map();
let reading = null;
let session = 0;

function setSpeak(state) {
  speakBtn.dataset.state = state;
  const key = { idle: "bubble_speak", loading: "bubble_stop", playing: "bubble_pause", paused: "bubble_resume" }[state];
  speakBtn.title = t(key);
  speakBtn.setAttribute("aria-label", t(key));
  // Stop resets to the start; pause keeps the place. Only while something is reading.
  const wasHidden = stopBtn.hidden;
  stopBtn.hidden = state === "idle";
  stopBtn.title = t("bubble_stop");
  stopBtn.setAttribute("aria-label", t("bubble_stop"));
  if (wasHidden !== stopBtn.hidden) fit();
}

function stopReading() {
  session++;
  if (reading?.audio) reading.audio.pause();
  if (reading?.utterance) speechSynthesis.cancel();
  reading = null;
  setSpeak("idle");
}

/** The user's selection inside the translation, else the whole translation. */
function textToRead() {
  const sel = window.getSelection();
  const picked = sel && !sel.isCollapsed && text.contains(sel.anchorNode) && text.contains(sel.focusNode) ? sel.toString().trim() : "";
  return picked || current?.translation || "";
}

function showLangsError(message) {
  clearTimeout(langsTimer);
  langs.textContent = message;
  langs.classList.add("error");
  fit();
  langsTimer = setTimeout(() => { if (current) showLangs(current); }, 4000);
}

function systemVoice(words, language, id) {
  if (id !== session || !("speechSynthesis" in window)) return stopReading();
  const utterance = new SpeechSynthesisUtterance(words);
  utterance.rate = prefs.rate;
  const code = VOICE_LANGS[language];
  if (code) {
    utterance.lang = code;
    const voices = speechSynthesis.getVoices().filter((v) => v.lang === code || v.lang.startsWith(code.slice(0, 2)));
    utterance.voice = voices.sort((a, b) => /natural|online/i.test(b.name) - /natural|online/i.test(a.name))[0] ?? null;
  }
  utterance.onend = utterance.onerror = () => { if (id === session) stopReading(); };
  reading = { text: words, utterance, state: "playing" };
  speechSynthesis.speak(utterance);
  setSpeak("playing");
}

async function startReading(words, language) {
  stopReading();
  const id = session;
  reading = { text: words, state: "loading" };
  setSpeak("loading");
  const take = JSON.stringify([speech.speech_model, speech.speech_format, speech.speech_voice, speech.default_voice ?? prefs.voice, language, words]);
  let url = takes.get(take);
  if (!url) {
    let bytes;
    try {
      bytes = await invoke("speak_text", { text: words, language, voice: prefs.voice });
    } catch (e) {
      if (id !== session) return;
      // Offline or the server is down: the system voice still reads it.
      if (e?.code === "network_error") return systemVoice(words, language, id);
      stopReading();
      return showLangsError(errorText(e));
    }
    if (id !== session) return;
    url = speechUrl(bytes);
    takes.set(take, url);
    if (takes.size > 10) {
      const [oldText, oldUrl] = takes.entries().next().value;
      URL.revokeObjectURL(oldUrl);
      takes.delete(oldText);
    }
  }
  const audio = new Audio(url);
  audio.playbackRate = prefs.rate;
  reading = { text: words, audio, state: "loading" };
  audio.onended = () => { if (id === session) stopReading(); };
  audio.onerror = () => { if (id === session) systemVoice(words, language, id); };
  try {
    await audio.play();
  } catch {
    if (id === session) systemVoice(words, language, id);
    return;
  }
  if (id !== session) return audio.pause();
  reading.state = "playing";
  setSpeak("playing");
}

stopBtn.addEventListener("click", stopReading);
speakBtn.addEventListener("click", () => {
  if (!current) return;
  if (reading?.state === "loading") return stopReading();
  // Playing: this button only pauses, whatever is selected now.
  if (reading?.state === "playing") {
    if (reading.audio) reading.audio.pause(); else speechSynthesis.pause();
    reading.state = "paused";
    return setSpeak("paused");
  }
  const words = textToRead();
  // Paused: resume, unless the user selected another piece to read.
  const picked = window.getSelection()?.isCollapsed === false && words !== reading?.text;
  if (reading?.state === "paused" && !picked) {
    const id = session;
    const resumed = reading;
    if (resumed.audio) resumed.audio.play().catch(() => { if (id === session && reading === resumed) stopReading(); });
    else speechSynthesis.resume();
    resumed.state = "playing";
    return setSpeak("playing");
  }
  startReading(words, current.target);
});

document.addEventListener("mousedown", (e) => {
  if (e.target.closest("button")) e.preventDefault();
});

function label() {
  showPrefs();
  setSpeak(speakBtn.dataset.state || "idle");
  labelHandles();
  copyBtn.textContent = t("bubble_copy");
  replaceBtn.textContent = t("bubble_replace");
  closeBtn.title = t("bubble_close");
  closeBtn.setAttribute("aria-label", t("bubble_close"));
}

/** Size the window to the content, up to MAX_HEIGHT (beyond it the text scrolls). */
async function fit() {
  if (box.classList.contains("manual")) return;
  box.style.maxHeight = "none";
  const natural = Math.ceil(box.getBoundingClientRect().height);
  box.style.maxHeight = "";
  const height = Math.min(MAX_HEIGHT, natural + 12);
  const tauri = window.__TAURI__;
  if (!tauri) return;
  await tauri.window.getCurrentWindow().setSize(new tauri.dpi.LogicalSize(WIDTH, height)).catch(() => {});
}

document.getElementById("resize").addEventListener("mousedown", (e) => {
  if (e.button === 0) box.classList.add("manual");
});

/** The language line: "Russian → English (US)" (also restores it after an error message). */
function showLangs(payload) {
  clearTimeout(langsTimer);
  langs.classList.remove("error");
  langs.textContent = (payload.detected ? payload.detected + " → " : "→ ") + payload.target;
  fit();
}

function render(payload) {
  box.classList.remove("manual", "fresh");
  void box.offsetWidth;
  box.classList.add("fresh");
  stopReading();
  current = payload;
  text.textContent = payload.translation;
  text.scrollTop = 0;
  showLangs(payload);
  replaceBtn.hidden = !payload.can_replace;
  copyBtn.textContent = t("bubble_copy");
  fit();
  // Auto-read: a new translation is read at once (the window allows audio without a click).
  if (prefs.auto && speech.local_model === null && payload.engine === "openrouter" && payload.translation) startReading(payload.translation, payload.target);
}

copyBtn.addEventListener("click", async () => {
  if (!current) return;
  const item = current;
  try {
    await invoke("copy_text", { text: item.translation });
    if (current === item) copyBtn.textContent = t("bubble_copied");
  } catch (e) {
    if (current === item) showLangsError(errorText(e));
  }
});
replaceBtn.addEventListener("click", () => {
  if (current) invoke("replace_with_translation", { id: current.id }).catch(() => {});
});
closeBtn.addEventListener("click", () => {
  stopReading();
  invoke("close_bubble").catch(() => {});
});

async function start() {
  listen("translation_ready", (payload) => render(payload));
  listen("bubble_hidden", stopReading);
  function apply(settings) {
    const next = settings?.translate ?? {};
    if (["speech_model","speech_voice","speech_format","default_voice"].some(k => speech[k] !== next[k])) stopReading();
    document.documentElement.dataset.theme = settings?.theme || "system";
    speech = next;
    autoBtn.hidden = !!speech.local_model;
    setLanguage(settings?.ui_language ?? "system");
    label();
  }
  listen("settings_changed", ({ settings }) => apply(settings));
  apply(await invoke("get_settings").catch(() => null));
  if (isMock) {
    document.body.classList.add("preview");
    const long = new URLSearchParams(location.search).get("demo") === "long";
    render({
      id: "demo",
      source_text: "Привет, го завтра созвонимся?",
      translation: long
        ? "Hey! Wanna hop on a call tomorrow? I went through the draft you sent and I think we can ship the first version this week if we cut the export screen for now. ".repeat(4).trim()
        : "Hey, wanna hop on a call tomorrow?",
      detected: "Russian",
      target: "English (US)",
      can_replace: true,
    });
  }
}

start();
