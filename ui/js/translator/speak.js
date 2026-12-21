// From aerra-translator/public/speak.js
// Text to speech: Fish Audio through the Worker first, the browser's own voice as the fallback.
const CODES = {
  Russian: "ru-RU", English: "en-US", "English (US)": "en-US", "English (UK)": "en-GB", Ukrainian: "uk-UA", Bulgarian: "bg-BG", Arabic: "ar-SA",
  "Chinese (Simplified)": "zh-CN", Czech: "cs-CZ", Danish: "da-DK", Dutch: "nl-NL", Estonian: "et-EE",
  Finnish: "fi-FI", French: "fr-FR", Georgian: "ka-GE", German: "de-DE", Greek: "el-GR", Hebrew: "he-IL",
  Hindi: "hi-IN", Hungarian: "hu-HU", Indonesian: "id-ID", Italian: "it-IT", Japanese: "ja-JP",
  Kazakh: "kk-KZ", Korean: "ko-KR", Latvian: "lv-LV", Lithuanian: "lt-LT", Norwegian: "nb-NO",
  Polish: "pl-PL", Portuguese: "pt-PT", Romanian: "ro-RO", Serbian: "sr-RS", Slovak: "sk-SK",
  Spanish: "es-ES", Swedish: "sv-SE", Turkish: "tr-TR", Vietnamese: "vi-VN",
  "Albanian": "sq-AL",
  "Armenian": "hy-AM",
  "Azerbaijani": "az-AZ",
  "Belarusian": "be-BY",
  "Bengali": "bn-IN",
  "Bosnian": "bs-BA",
  "Catalan": "ca-ES",
  "Chinese (Traditional)": "zh-TW",
  "Croatian": "hr-HR",
  "Filipino": "fil-PH",
  "Icelandic": "is-IS",
  "Macedonian": "mk-MK",
  "Malay": "ms-MY",
  "Persian": "fa-IR",
  "Slovenian": "sl-SI",
  "Swahili": "sw-KE",
  "Tamil": "ta-IN",
  "Thai": "th-TH",
  "Urdu": "ur-PK",
  "Uzbek": "uz-UZ",
};

export function langCode(language) {
  return CODES[language];
}

/** Best browser voice for a language: neural ("Natural", "Online") and Google voices first. */
function pickVoice(voices, code) {
  if (!code) return null;
  const prefix = code.slice(0, 2);
  const matching = voices.filter((v) => v.lang === code || v.lang.startsWith(prefix));
  const rank = (v) => (/natural|online/i.test(v.name) ? 0 : /google/i.test(v.name) ? 1 : 2);
  return matching.sort((a, b) => rank(a) - rank(b))[0] ?? null;
}

/** extraBody: more /api/speak fields per request (advanced mode's speech model). */
export function createSpeaker({ fetchFn, makeAudio, toUrl, revokeUrl, synth, makeUtterance, onState, cacheLimit = 20, extraBody = () => ({}) }) {
  let session = 0;
  let rate = 1;
  let active = null; // { owner, text, audio, controller, paused }
  // Generated speech by request: Fish varies the intonation on every generation, so playing the same
  // text again replays the first take instead of asking for a new one (also instant and free).
  const takes = new Map();

  function setRate(value) {
    rate = value;
    if (active?.audio) active.audio.playbackRate = rate;
  }

  function stop() {
    session++;
    if (active) {
      active.controller.abort();
      if (active.audio) active.audio.pause();
      if (active.revoke) active.revoke();
      onState(active.owner, "idle");
      active = null;
    }
    if (synth) synth.cancel();
  }

  function browserSpeak(text, language, owner, id) {
    if (id !== session) return;
    if (!active || active.fallback) return;
    active.fallback = true;
    active.revoke?.();
    active.revoke = null;
    active.audio = null;
    if (!synth) {
      active = null;
      onState(owner, "idle");
      return;
    }
    const utterance = makeUtterance(text);
    utterance.rate = rate;
    const code = langCode(language);
    if (code) utterance.lang = code;
    utterance.voice = pickVoice(synth.getVoices(), code);
    const finish = () => {
      if (id === session && active && active.owner === owner) {
        active = null;
        onState(owner, "idle");
      }
    };
    utterance.onend = finish;
    utterance.onerror = finish;
    synth.speak(utterance);
    onState(owner, "playing");
  }

  async function speak(text, language, owner, voice) {
    stop();
    const id = session;
    const controller = new AbortController();
    active = { owner, text, language, voice, audio: null, controller, paused: false };
    onState(owner, "loading");
    // The language picks the voice's reference clip for that language on the server; without it
    // the server cannot lock the voice.
    const body = { text, ...extraBody() };
    if (voice) body.voice = voice;
    if (language && language !== "auto") body.language = language;
    const key = JSON.stringify(body);
    let blob = takes.get(key);
    if (!blob) {
      let res;
      try {
        res = await fetchFn("/api/speak", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: key,
          signal: controller.signal,
        });
      } catch {
        return browserSpeak(text, language, owner, id);
      }
      if (id !== session) return;
      if (!res.ok) return browserSpeak(text, language, owner, id);
      blob = await res.blob();
      if (id !== session) return;
      takes.set(key, blob);
      if (takes.size > cacheLimit) takes.delete(takes.keys().next().value);
    }
    const url = toUrl(blob);
    const audio = makeAudio(url);
    audio.playbackRate = rate;
    active.audio = audio;
    active.revoke = () => revokeUrl && revokeUrl(url);
    const finish = () => {
      if (id === session && active?.audio === audio) {
        active.revoke?.();
        active = null;
        onState(owner, "idle");
      }
    };
    audio.onended = finish;
    audio.onerror = () => browserSpeak(text, language, owner, id);
    try {
      await audio.play();
    } catch {
      return browserSpeak(text, language, owner, id);
    }
    if (id === session) onState(owner, "playing");
  }

  /** Pauses what is playing; the same text resumes from there without generating speech again. */
  function pause() {
    if (!active || active.paused) return;
    if (active.audio) active.audio.pause();
    else if (synth) synth.pause();
    else return;
    active.paused = true;
    onState(active.owner, "paused");
  }

  async function resume() {
    if (!active?.paused) return;
    const current = active;
    current.paused = false;
    if (current.audio) {
      try {
        await current.audio.play();
      } catch {
        return stop();
      }
    } else if (synth) {
      synth.resume();
    }
    if (active === current) onState(current.owner, "playing");
  }

  /**
   * True when this owner's speech of exactly this text is paused, so a press resumes it. With a
   * language or voice given, those must match too: a changed one starts a new reading.
   */
  function isPaused(owner, text, language = active?.language, voice = active?.voice) {
    return Boolean(active?.paused && active.owner === owner && active.text === text && active.language === language && active.voice === voice);
  }

  return { speak, stop, setRate, pause, resume, isPaused };
}
