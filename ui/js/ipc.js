// Bridge to the Rust backend (docs/ipc-contract.md).
// Inside Tauri (app.withGlobalTauri = true) calls go to window.__TAURI__.
// In a plain browser a mock backend answers, so the UI can be built and checked without Rust.

const tauri = window.__TAURI__;

export const isMock = !tauri;

// Keep credential operations in submission order across settings page changes.
let credentialQueue = Promise.resolve();
let micTestQueue = Promise.resolve();

/** @param {string} cmd @param {object} [args] */
export function invoke(cmd, args) {
  const run = () => tauri ? tauri.core.invoke(cmd, args) : mock.invoke(cmd, args || {});
  // Keep the old page's stop ahead of a new page's start, even if opening a device is slow.
  if (cmd === "start_mic_test" || cmd === "stop_mic_test") {
    const result = micTestQueue.then(run);
    micTestQueue = result.catch(() => {});
    return result;
  }
  if (!["set_api_key", "delete_api_key", "has_api_key"].includes(cmd)) return run();
  const result = credentialQueue.then(run);
  credentialQueue = result.catch(() => {});
  return result;
}

/** @param {string} name @param {(payload: any) => void} handler @returns {Promise<() => void>} */
export function listen(name, handler) {
  if (tauri) return tauri.event.listen(name, (e) => handler(e.payload));
  return Promise.resolve(mock.on(name, handler));
}

/** A command argument through which the backend sends `handler` many answers before the last one. */
export function channel(handler) {
  if (!tauri) return { onmessage: handler };
  const ch = new tauri.core.Channel();
  ch.onmessage = handler;
  return ch;
}

// ---------------------------------------------------------------------------------------------
// Register first, then replay events delivered while the initial snapshot was in flight.
export function bufferedEvents() {
  const subscriptions = [];
  let queue = [];
  let disposed = false;
  function on(name, handle) {
    subscriptions.push(listen(name, (payload) => {
      if (disposed) return;
      if (queue) queue.push(() => handle(payload));
      else handle(payload);
    }));
  }
  function flush() {
    const pending = queue;
    queue = null;
    for (const run of pending) if (!disposed) run();
  }
  function dispose() {
    if (disposed) return;
    disposed = true;
    queue = null;
    for (const sub of subscriptions) sub.then((off) => off(), () => {});
  }
  return { on, ready: () => Promise.all(subscriptions), flush, dispose };
}

// Mock backend. Same shapes as the contract, state shared between windows of one browser through
// localStorage and BroadcastChannel, so the pill preview reacts to the main window.

export function keyLabel(id) {
    const mac = navigator.platform.startsWith("Mac");
    const names = {
      ctrl_l: "Left Ctrl", ctrl_r: "Right Ctrl", alt_l: mac ? "Left Option" : "Left Alt", alt_r: mac ? "Right Option" : "Right Alt",
      shift_l: "Left Shift", shift_r: "Right Shift", win_l: mac ? "Left Command" : "Left Win", win_r: mac ? "Right Command" : "Right Win",
      up: "↑", down: "↓", left: "←", right: "→",
      space: "Space", caps_lock: "Caps Lock", insert: "Insert", pause: "Pause",
    };
    return names[id] || id.toUpperCase();
  }

const mock = (() => {
  const channel = "BroadcastChannel" in window ? new BroadcastChannel("aerra-voice-mock") : null;
  const handlers = new Map();
  const store = {
    load(key, fallback) {
      try { const v = localStorage.getItem("av-mock-" + key); return v ? JSON.parse(v) : fallback; }
      catch { return fallback; }
    },
    save(key, value) { localStorage.setItem("av-mock-" + key, JSON.stringify(value)); },
  };

  const defaults = {
    engine: "local",
    ui_language: "system",
    theme: "system",
    language: "auto",
    local_model: "large-v3-turbo",
    device: "auto",
    editor_device: "auto",
    cloud_model: "openai/whisper-large-v3-turbo",
    microphone: null,
    preroll_ms: 300,
    gain: { mode: "auto", manual_db: 20 },
    hotkey: { mode: "ptt", keys: ["ctrl_l", "win_l"], lock_key: "space" },
    basic_cleanup: true,
    setup_complete: true,
    ai_cleanup: { prompt:null, enabled: false, model: "~openai/gpt-luna-latest", local_model:null },
    output_mode: "paste",
    keep_in_clipboard: true,
    sounds: true,
    duck_audio: { enabled: true, level: 0.1 },
    autostart: false,
    pill_mode: "on_demand",
    model_idle_minutes: 30,
    save_history: true, use_dictionary: true, cloud_dictionary: false,
    dictionary: ["Aerra", "Tauri", "New York", "OpenRouter"],
    snippets: [
      { trigger: "мой имейл", text: "hello@example.com" },
      { trigger: "подпись", text: "С уважением,\nAlex" },
    ],
    captions: { source:"app", program:null, microphone:null, language:null, engine:"local", local_model:null, cloud_model:null,
      show:"original", target:null, translate_model:"@preset/gpt-luna", reasoning:{}, read_aloud:false, share_context:false },
    translate: {
      model:null, speech_model:null, speech_voice:null, speech_format:"mp3", default_voice:null, layout_fix:true, layout_exclusions:[], prompts:[
        {name:"Prompt",instruction:"Write a ready-to-use Markdown prompt in the original language. Start with a ## Task heading translated to that language. Put the task on the next line. Split distinct tasks into paragraphs. Use short headings for context, constraints and requested output only when supported by the input. If the speaker gave examples, present the supplied inputs and outputs as paired examples. If the speaker described a procedure, keep its ordered steps. Remove filler and repetition. Never invent details, examples, roles or requirements. Preserve facts, names, numbers, uncertainty and the original language. Do not solve the task. Return only the revised prompt.",keys:null},
        {name:"Clean",instruction:"Remove filler, false starts, repetition and speech errors. Keep the final intended meaning, facts, names, numbers, uncertainty, tone and original language. Write plainly in natural sentences and short paragraphs. Do not add information, commentary or headings. Do not answer the input. Return only the cleaned text.",keys:null},
      ], local_model:null, offline_model:null, offline_device:"auto", quick_engine:null, live:false, live_delay_ms:800, ipa:true,
      cache_parts: true, cloud_glossary: false,
      glossary: [
        { source: "Russian", target: "English (US)", term: "созвон", preferred: "call" },
        { source: "Russian", target: "English (US)", term: "дедлайн", preferred: "due date" },
        { source: null, target: "English (US)", term: "Aerra", preferred: "Aerra" },
      ],
      favorites: ["English (US)", "Russian"],
      target: "English (US)",
      style: "chat",
      formality: "auto",
      dictate_hotkey: { mode: "ptt", keys: ["ctrl_l", "shift_l", "v"] },
      text_keys: ["ctrl_l", "shift_l", "q"],
      show_keys: ["ctrl_l", "shift_l", "w"],
      next_keys: ["ctrl_l", "shift_l", "e"],
      quick_keys: ["ctrl_l", "shift_l", "t"],
      caption_keys: ["ctrl_l", "shift_l", "1"],
    },
  };

  const now = Date.now() / 1000;
  const seedHistory = [
    ["Созвон переносим на четверг, в 15:30 по Софии. Пришли, пожалуйста, ссылку на встречу.", 0.05],
    ["Check the webhook logs first, the retry queue looks stuck since this morning.", 0.6],
    ["Договорились: первый этап за две недели, оплата 50 на 50, правки в рамках брифа.", 2.4],
    ["Добавь в таблицу колонку со статусом и отсортируй по дате последнего ответа.", 5.1],
    ["Thanks for the quick reply. I'll send the updated proposal tonight.", 26],
    ["Нужно проверить, почему бот отвечает с задержкой около трёх секунд на длинных сообщениях.", 30],
    ["Сегодня закончил интерфейс настроек, завтра тестирую на реальных диктовках.", 52],
  ].map(([text, hoursAgo], i) => ({
    id: "h" + (i + 1),
    ts: now - hoursAgo * 3600,
    text,
    words: text.split(/\s+/).length,
    engine: i % 3 === 1 ? "openrouter" : "local",
  })).concat([
    { id: "t1", ts: now - 0.3 * 3600, text: "Could we move the call to Thursday at 3:30?", words: 9, engine: "openrouter", kind: "translation",
      action: "translate", source_text: "Можем перенести созвон на четверг на 15:30?", detected: "Russian", target: "English (US)", style: "chat" },
    { id: "t2", ts: now - 1.1 * 3600, text: "I will send the invoice tonight.", words: 6, engine: "local", kind: "translation", audio_ms: 2400,
      action: "voice_translation", source_text: "Я сегодня вечером отправлю счёт.", detected: "Russian", target: "English (US)", style: "chat" },
  ]).sort((a, b) => b.ts - a.ts);

  const models = [
    {id:"ribbon-1",recommended:true,size_bytes:508471871,installed:false},
    {id:"gigaam-ml-2",recommended:true,size_bytes:793087985,installed:false},
    ...["ow-08","ow-2","ow-4","qwen-2","qwen-4"].map((id,i)=>({id:"edit-"+id,size_bytes:[811843616,1274396960,2708804800,1280835840,2740937888][i],installed:false})),
    { id: "large-v3-turbo", size_bytes: 1_624_555_275, installed: true, recommended: true },
    { id: "medium", size_bytes: 1_533_763_059, installed: false, recommended: false },
    { id: "large-v3", size_bytes: 3_095_033_483, installed: false, recommended: false },
    { id: "small", size_bytes: 487_601_967, installed: false, recommended: false },
    { id: "base", size_bytes: 147_951_465, installed: false, recommended: false },
    { id: "parakeet-ultra", size_bytes: 629_512_715, installed: false, recommended: true },
    { id: "parakeet-psy2", size_bytes: 670_589_751, installed: false, recommended: true },
    { id: "parakeet-redux", size_bytes: 416_471_283, installed: false, recommended: false },
    { id:"translategemma-4b", size_bytes:2489909760, installed:true },
    { id:"translategemma-12b", size_bytes:7300794112, installed:false },
    { id:"translategemma-27b", size_bytes:16546704480, installed:false },
    { id: "parakeet-v3", size_bytes: 670_000_000, installed: false, recommended: false },
  ];

  let settings = deepMerge(defaults, store.load("settings", {}));
  let history = store.load("history", seedHistory);
  const storedModels = store.load("models", []);
  const modelState = models.map((model) => ({
    ...model, installed: storedModels.find((old) => old.id === model.id)?.installed ?? model.installed,
  }));
  let keys = store.load("keys", { openrouter: false });
  let state = "idle";
  const downloads = new Map();
  let levelTimer = 0;
  let recStart = 0;
  let locked = false;
  let latestTicket = 0;
  let activeTicket = null;
  let cancelCapture = null;
  let captureKey = null;

  function deepMerge(base, patch) {
    const out = structuredClone(base);
    for (const [k, v] of Object.entries(patch || {})) {
      out[k] = v && typeof v === "object" && !Array.isArray(v) && out[k] && typeof out[k] === "object"
        ? deepMerge(out[k], v) : v;
    }
    return out;
  }

  function emit(name, payload, broadcast = true) {
    for (const h of handlers.get(name) || []) h(payload);
    if (broadcast && channel) channel.postMessage({ name, payload });
  }
  if (channel) channel.onmessage = (e) => {
    const { name, payload } = e.data;
    if (name === "settings_changed") settings = payload.settings;
    if (name === "state_changed") state = payload.state;
    emit(name, payload, false);
  };

  function status() {
    const local = settings.engine === "local";
    const model = modelState.find((m) => m.id === settings.local_model);
    const ready = local ? Boolean(model && model.installed) : Boolean(keys[settings.engine]);
    return {
      state,
      locked,
      engine: settings.engine,
      engine_ready: ready,
      not_ready_key: ready ? null : local ? "model_missing" : "key_missing",
      hotkey_label: settings.hotkey.keys.map(keyLabel).join(" + "),
      hardware:{whisper_gpu:true,gpu:"NVIDIA GeForce RTX 4050 Laptop GPU",ram_mb:16000,vram_mb:6144,threads:16,editor:"edit-ow-4",recognition:"parakeet-ultra"},
      gpu: settings.device === "cpu" || (settings.device === "auto" && ["ribbon-1","gigaam-ml-2"].includes(settings.local_model))
        ? {backend:"cpu", name:null} : {backend:"vulkan",name:"NVIDIA GeForce RTX 4050 Laptop GPU"},
      version: "2.0.0-dev",
      translate_label: translateLabel(),
    };
  }

  const CODES = { "English (US)": "EN", "English (UK)": "EN", Russian: "RU", Ukrainian: "UK", Bulgarian: "BG", German: "DE", French: "FR", Spanish: "ES", Polish: "PL" };
  function translateLabel() {
    const t = settings.translate;
    const tone = { normal: "Normal", chat: "Chat", raw: "Raw" }[t.style];
    return (CODES[t.target] || t.target.slice(0, 2).toUpperCase()) + " · " + tone;
  }

  let quick = false;
  function setState(next, extra = {}) {
    state = next;
    emit("state_changed", { state, ...extra });
  }

  function levelsOn(on) {
    clearInterval(levelTimer);
    if (!on) return;
    // Simulate ordinary speech, quiet speech and pauses on the same dB scale as the microphone.
    let t = 0;
    levelTimer = setInterval(() => {
      t += 1;
      const phase = t % 150;
      const loud = phase < 60 ? 0.055 : phase < 100 ? 0.015 : 0;
      const syllables = Math.abs(Math.sin(t / 2.3)) * (0.6 + Math.random() * 0.4);
      const rms = 0.0005 + Math.random() * 0.0005 + loud * syllables;
      const gain = settings.gain.mode === "manual" ? settings.gain.manual_db : 0;
      const db = 20 * Math.log10(rms) + gain;
      emit("mic_level", { level: Math.min(1, Math.max(0, (db + 60) / 54)) });
    }, 33);
  }

  const err = (code, params) => Promise.reject({ code, params });

  // Browser preview shares the real controls but never opens a microphone.
  let caption = { session: 0, phase: "off", kind: "microphone", source: "", language: "auto", show: "original", target: null, read_aloud: false, notice_key: null, error_key: null };
  const DEMO_SPEECH = [
    ["The lake freezes from the edges inward.", "Озеро замерзает от берегов к середине."],
    ["By morning the ice is strong enough to walk on.", "К утру лёд уже выдерживает человека."],
    ["Listen. That sound is the ice moving.", "Послушайте. Это звук движущегося льда."],
    ["In spring it all starts again.", "Весной всё начинается сначала."],
  ];
  let speaking = 0;
  let phraseTimers = [];
  let ccRows = [], keepLog = false;
  const archives = new Map();
  function previewLog({action, session, id, before, after, format, mode}) {
    if (action === "list") return [...archives.values()].map(({id,started_ms}) => ({id,started_ms})).reverse();
    if (action === "delete") { archives.delete(id); return; }
    if (!id && session !== caption.session) return err("cancelled");
    const rows = id ? archives.get(id)?.rows : ccRows;
    if (!rows) return err("cc_file_error");
    if (action === "read") {
      const end = before ? before-1 : after != null ? after+120 : rows.length;
      return {total:rows.length, keep:!id && keepLog, rows:rows.slice(Math.max(0,end-120),end)};
    }
    const stamp = ms => new Date(ms).toISOString().slice(11,23).replace(".",",");
    let n=0;
    return rows.map(row => {
      const lines=[mode!=="translation" && row.original,mode!=="original" && row.translation].filter(Boolean);
      if (!lines.length) return "";
      if (format==="txt") return lines.join("\r\n")+"\r\n"+(mode==="both"?"\r\n":"");
      return (++n)+"\r\n"+stamp(row.start_ms)+" --> "+stamp(row.end_ms)+"\r\n"+lines.join("\r\n")+"\r\n\r\n";
    }).join("");
  }
  function captionState(phase, patch = {}) {
    caption = { ...caption, ...patch, phase, session: caption.session + 1,
      theme: settings.theme, ui_language: settings.ui_language };
    emit("caption_state", caption, false);
  }
  const studySessions = new Map();
  const commands = {
    caption_status: () => caption,
    caption_log: previewLog,
    study_languages: () => [...new Set([settings.translate.target,...settings.translate.favorites])],
    study_translate: ({term}) => ({translation:"Demo · "+term, detected:null}),
    study_words: ({action,entry,id,query,session}) => {
      let rows = store.load("study",[]);
      if (action === "list") return rows;
      if (action === "hints") return rows.filter(r=>r.term.toLowerCase()===query.term.toLowerCase()
        && r.target===query.target && (r.source || "")===query.source
        && (query.source || (session && session===caption.session && studySessions.get(r.id)===session))).map(({translation,detected})=>({translation,detected}));
      if (action === "delete") rows = rows.filter(row => row.id !== id);
      else {
        const match = rows.find(row => ["term","translation","target","detected","source"].every(k =>
          (row[k] || "").toLowerCase()===(entry[k] || "").toLowerCase()));
        rows = rows.filter(row => row !== match);
        const row = match || {...entry,id:crypto.randomUUID(),count:1,examples:[]};
        if (entry.dated) row.saved_ms = Date.now();
        if (row.example!==entry.example && !row.examples.includes(entry.example)) {
          row.examples.push(entry.example);
          row.count++;
        }
        if (session) studySessions.set(row.id,session);
        rows.unshift(row);
      }
      store.save("study",rows);
      emit("study_changed",null,false);
    },
    caption_keep: ({session,keep}) => {
      if (session !== caption.session) return err("cancelled");
      keepLog=keep;
    },
    // Demo programs. The real list comes from Windows audio sessions.
    list_caption_apps: () => [
      { id: "app-1", exe: "chrome.exe", name: "Google Chrome", browser: true, audible: true, icon: null },
      { id: "app-2", exe: "discord.exe", name: "Discord", browser: false, audible: true, icon: null },
      { id: "app-3", exe: "telegram.exe", name: "Telegram Desktop", browser: false, audible: false, icon: null },
      // A busy desktop: the picker grows to three rows of cards.
      ...["NVIDIA Broadcast", "Remote Desktop Connection", "Spotify", "Zoom Workplace", "WhatsApp"].map((name, i) =>
        ({ id: "app-" + (i + 4), exe: name.toLowerCase() + ".exe", name, browser: false, audible: i === 0, icon: null })),
    ],
    start_captions: ({ kind, source, language, show = "original", target = null, read_aloud = false }) => {
      ccRows=[];
      keepLog=false;
      captionState("listening", { kind, source, language, show, target, read_aloud });
      // Demo speech until the capture ends. Pause and resume change the session and keep the rows.
      clearInterval(speaking);
      speaking = setInterval(() => {
        if (caption.phase !== "listening") return;
        const { session, show: showing } = caption;
        const [original, translation] = DEMO_SPEECH[ccRows.length % DEMO_SPEECH.length];
        const index = ccRows.length + 1, start_ms = ccRows.length * 3000 + 400;
        ccRows.push({ index, start_ms, end_ms: start_ms + 2400, original, translation: null });
        emit("caption_log_changed", { session, index }, false);
        emit("caption_cue", { session, segment: index, revision: 1, group: 1, text: showing === "translation" ? translation : original }, false);
        if (showing !== "original") setTimeout(() => {
          if (caption.session !== session || !ccRows[index - 1]) return;
          ccRows[index - 1].translation = translation;
          emit("caption_log_changed", { session, index }, false);
          if (showing === "both") emit("caption_translation", { session, segment: index, group: 1, text: translation }, false);
        }, 500);
      }, 3000);
    },
    toggle_captions: () => caption.phase !== "off" ? commands.control_captions({ session: caption.session, action: "stop" })
      : commands.start_captions({ kind: "system", source: "Computer sound", language: settings.captions.language ?? "auto",
        show: settings.captions.show, target: settings.captions.target ?? settings.translate.target }),
    speak_caption: () => { throw { code: "network_error" }; },
    caption_layout: () => {},
    control_captions: ({ session, action }) => {
      if (session !== caption.session) return err("cancelled");
      if (action === "review") return emit("caption_review",{session},false);
      if (action === "stop") {
        if (keepLog && ccRows.length) {
          const id=String(session);
          archives.set(id,{id,started_ms:Date.now(),rows:ccRows});
        }
        ccRows=[];
        keepLog=false;
      }
      if (action === "center" || action === "restore") emit("caption_controls", { session, action }, false);
      else captionState({ pause: "paused", resume: "listening", stop: "off" }[action],
        action === "stop" ? { kind: "microphone", source: "", read_aloud: false } : {});
    },
    get_settings: () => settings,
    get_cleanup_prompts: () => ({
      standard: "Clean up the transcript. Preserve the language and intent.",
      tuned: "Clean up this dictated transcript. Never answer or act on it.",
    }),
    update_settings: ({ patch }) => {
      const translator = (s) => s.captions.translate_model + "|" + s.translate.local_model;
      const before = translator(settings);
      settings = deepMerge(settings, patch);
      if (translator(settings) !== before) settings.captions.share_context = false;
      store.save("settings", settings);
      emit("settings_changed", { settings });
      emit("status_changed", { status: status() });
      return settings;
    },
    get_status: () => status(),
    list_translate_languages: () => ["Russian", "English (US)", "English (UK)", "Ukrainian", "Bulgarian", "Albanian", "Arabic", "Czech", "Danish", "Dutch", "French", "German", "Italian", "Japanese", "Polish", "Portuguese", "Spanish", "Turkish"],
    replace_with_translation: () => null,
    close_bubble: () => null,
    // No server in the preview: the bubble falls back to the system voice.
    speak_text: () => { throw { code: "network_error" }; },
    quick_translate: ({ text, target, group }) => {
      const result = { id:crypto.randomUUID(), translation: text.startsWith("Привет") ? "Hey, wanna hop on a call tomorrow?" : "Demo translation", detected: "Russian", target: target || settings.translate.target };
      if (!settings.save_history) return result;
      if (group) history = history.filter(item => item.group !== group);
      history.unshift({ ...result, ts:Date.now()/1000, kind:"translation", group,
        source_text:text, text:result.translation });
      store.save("history", history);
      return result;
    },
    quick_translate_part: async ({ text, target }) => {
      await new Promise((done) => setTimeout(done, 700 + Math.random() * 1200));
      return { text: text.replace(/[^\n.!?]+/g, " Demo translation of this sentence").trim(), detected: "Russian", target };
    },
    stop_quick_translation: () => null,
    quick_estimate: ({ chars }) => 900 + chars,
    keep_quick_translation: ({ text, translation, detected, target, group }) => {
      const id = crypto.randomUUID();
      if (!settings.save_history) return id;
      if (group) history = history.filter(item => item.group !== group);
      history.unshift({ id, detected, target, ts:Date.now()/1000, kind:"translation", group, source_text:text, text:translation });
      store.save("history", history);
      return id;
    },
    close_quick: () => null,
    // Demo entry in the translator's shape; the real one comes from translate.aerra.io.
    lookup_term: ({ term, target }) => ({ lang: "English", headword: term.trim().toLowerCase(), ipa: "kɔl",
      entries: [{ pos: "noun", senses: [{ translations: target.startsWith("English") ? ["phone call"] : ["звонок", "созвон"], hint: "on the phone",
        examples: [{ source: "Let's have a quick call.", target: "Давай быстро созвонимся." }] }] },
        { pos: "verb", senses: [{ translations: ["звонить"], examples: [{ source: "Call me tomorrow.", target: "Позвони мне завтра." }] }] }] }),
    alternatives_available: () => true,
    translation_options: () => ["Hello", "Hi", "Hi there", "Greetings", "Hello there"],
    ipa_text: ({ text }) => "heɪ, ˈwɑnə hɑp ɑn ə kɔl təˈmɑroʊ?" + (text.length > 60 ? " …" : ""),
    list_microphones: () => [
      { id: "mic-1", name: "Microphone (NVIDIA Broadcast)", is_default: true },
      { id: "mic-2", name: "Headset Microphone (HyperX Cloud II)", is_default: false },
      { id: "mic-3", name: "Microphone Array (Realtek Audio)", is_default: false },
    ],
    start_mic_test: () => levelsOn(true),
    stop_mic_test: () => levelsOn(false),
    // Demo data: latencies are illustrative, the real list and numbers come from OpenRouter.
    set_default_voice: ({voice}) => commands.update_settings({patch:{translate:{default_voice:voice}}}),
    list_speech_models: () => [
      {id:"google/gemini-2.5-pro-tts", name:"Google: Gemini 2.5 Pro TTS", format:"wav", voices:["Zephyr","Kore"]},
      {id:"qwen/qwen3-tts-1.7b", name:"Qwen: Qwen3 TTS 1.7B", format:"mp3", voices:["vivian"]},
      {id:"fish-audio/drama-3", name:"Fish Audio: Drama 3", format:"mp3", voices:[]},
    ],
    list_cleanup_models: () => [{id:"~openai/gpt-terra-latest",name:"Terra",efforts:["none","low","medium","high"]},{id:"~openai/gpt-luna-latest",name:"OpenAI: GPT Luna Latest"},{id:"anthropic/claude-sonnet-4.5",name:"Anthropic: Claude Sonnet 4.5",efforts:["none","low","medium","high"],effort:"medium"}],
    list_cloud_models: () => new Promise((r) => setTimeout(() => r([
      { id: "openai/whisper-large-v3-turbo", name: "Whisper Large V3 Turbo", price_label: null, latency_ms: 387 },
      { id: "openai/whisper-large-v3", name: "Whisper Large V3", price_label: null, latency_ms: 1100 },
      { id: "deepgram/nova-3", name: "Deepgram Nova-3", price_label: null, latency_ms: 600 },
      { id: "assemblyai/universal-3-6-pro", name: "AssemblyAI Universal-3.6 Pro", price_label: null, latency_ms: 900 },
      { id: "elevenlabs/scribe-v2", name: "ElevenLabs Scribe v2", price_label: null, latency_ms: 800 },
      { id: "openai/gpt-transcribe", name: "OpenAI GPT Transcribe", price_label: null, latency_ms: 1200 },
      { id: "microsoft/mai-transcribe-2.5", name: "Microsoft MAI-Transcribe 2.5", price_label: null, latency_ms: 370 },
      { id: "nvidia/nemotron-3.5-transcribe", name: "NVIDIA Nemotron 3.5 Transcribe", price_label: null, latency_ms: 1146 },
    ].sort((x, y) => x.latency_ms - y.latency_ms)), 300)),
    list_models: ({editing,translating=false}) => modelState.filter(m => m.id.startsWith("translategemma-") === translating && (translating || editing == null || m.id.startsWith("edit-") === editing)).map((m) => ({ ...m, checking: false, downloading: downloads.has(m.id) })),
    download_model: ({ id }) => {
      const m = modelState.find((x) => x.id === id);
      if (!m) return err("unknown_model");
      let done = 0;
      const timer = setInterval(() => {
        done = Math.min(m.size_bytes, done + m.size_bytes / 60);
        emit("model_progress", { id, downloaded_bytes: done, total_bytes: m.size_bytes });
        if (done >= m.size_bytes) {
          clearInterval(timer);
          downloads.delete(id);
          m.installed = true;
          store.save("models", modelState);
          emit("model_done", { id });
          emit("status_changed", { status: status() });
        }
      }, 100);
      downloads.set(id, timer);
    },
    cancel_download: ({ id }) => {
      clearInterval(downloads.get(id));
      downloads.delete(id);
      emit("model_failed", { id, error_key: "cancelled" });
    },
    delete_model: ({ id }) => {
      if (id === settings.local_model && settings.engine === "local") return err("model_in_use");
      const m = modelState.find((x) => x.id === id);
      if (m) m.installed = false;
      store.save("models", modelState);
      emit("status_changed", { status: status() });
    },
    has_api_key: ({ provider }) => Boolean(keys[provider]),
    set_api_key: ({ provider, key }) => {
      if (!key || key.length < 8) return err("invalid_key");
      keys = { ...keys, [provider]: true };
      store.save("keys", keys);
      emit("status_changed", { status: status() });
    },
    delete_api_key: ({ provider }) => {
      keys = { ...keys, [provider]: false };
      store.save("keys", keys);
      emit("status_changed", { status: status() });
    },
    check_api_key: ({ provider }) => new Promise((r) => setTimeout(
      () => r(keys[provider]
        ? { ok: true, message_key: "key_ok", usage: { limit: 5, remaining: 3.2, reset: "monthly", monthly: 1.8 } }
        : { ok: false, message_key: "key_missing" }), 700)),
    open_link: ({ link }) => { console.info("open_link", link); },
    cancel_capture: ({ ticket }) => {
      latestTicket = Math.max(latestTicket, ticket);
      if (ticket === activeTicket) cancelCapture?.();
    },
    capture_key: (input) => { if (input.ticket === activeTicket) captureKey?.(input); },
    capture_hotkey: ({ ticket }) => new Promise((resolve, reject) => {
      if (ticket <= latestTicket) return reject({ code: "cancelled" });
      cancelCapture?.();
      latestTicket = activeTicket = ticket;
      const timer = setTimeout(() => cancelCapture?.(), 30000);
      const held = new Set();
      const keys = [];
      let releasing = false;
      const clear = () => { clearTimeout(timer); activeTicket = cancelCapture = captureKey = null; };
      cancelCapture = () => { clear(); reject({ code: "cancelled" }); };
      captureKey = ({ id, down }) => {
        if (down && !held.has(id)) {
          if (releasing || keys.length === 3) return cancelCapture();
          held.add(id);
          keys.push(id);
          emit("hotkey_preview", { ticket, label: keys.map(keyLabel).join(" + ") }, false);
        } else if (!down && held.delete(id)) {
          releasing = true;
          if (!held.size) { clear(); resolve(keys); }
        }
      };
      emit("hotkey_preview", { ticket, label: "" }, false);
    }),
    corrections: ({ action: a }) => {
      const state = store.load("corrections", { enabled: true, rules: [] });
      const rule = state.rules.find(r => r.id === a.id);
      if (a.op === "get") return state;
      if (a.op === "enable") state.enabled = a.enabled;
      else if (a.op === "clear") state.rules = [];
      else if (a.op === "remember") {
        const item = history.find(i => i.id === a.id);
        if (!state.enabled || !item?.correction_scope || item.paste_failed || item.kind ||
            !settings.save_history || !settings.use_dictionary) return err("correction_unavailable");
        const tokens = s => [...s.matchAll(/\p{L}+/gu)].map(m => m[0]);
        const old = tokens(item.text), revised = tokens(a.text);
        const i = old.findIndex((w, j) => w !== revised[j]);
        const from = old[i], to = revised[i];
        if (!from || !to || from.length < 4 || to.length < 4 || from.toLowerCase() === to.toLowerCase()
            || item.text.replace(from, to) !== a.text) return err("correction_invalid");
        const before = old[i-1]?.length >= 4;
        const cue = old[before ? i-1 : i+1]?.toLowerCase();
        if (!cue || cue.length < 4) return err("correction_invalid");
        const scope = item.correction_scope;
        const match = state.rules.find(r => r.from === from && r.cue === cue && r.before === before
          && r.scope.join() === scope.join());
        if (state.rules.some(r => r.confirmations.includes(item.id)) ||
            match && (match.to !== to || match.confirmations.length >= 2)) return err("correction_conflict");
        if (match) match.confirmations.push(item.id);
        else state.rules.push({ id: "c" + Date.now(), scope, from, to, cue, before, confirmations: [item.id] });
      } else if (!rule) return err("correction_unavailable");
      else if (a.op === "edit") {
        if (!/^\p{L}{4,32}$/u.test(a.to)) return err("correction_invalid");
        rule.to = a.to;
        rule.confirmations.length = 1;
      } else if (a.op === "undo") rule.confirmations.pop();
      else if (a.op === "forget") rule.confirmations = [];
      state.rules = state.rules.filter(r => r.confirmations.length);
      store.save("corrections", state);
      return state;
    },
    get_history: ({ limit, offset = 0 }) => history.filter(i => !location.pathname.endsWith("/quick.html")
      || (i.kind === "translation" && i.source_text && i.target)).sort((a, b) => b.ts - a.ts).slice(offset, offset + (limit || 500)),
    reopen_translation: ({ id }) => {
      sessionStorage.setItem("av-demo-reopen", JSON.stringify(history.find(item => item.id === id)));
      location.href = "quick.html";
    },
    delete_history_item: ({ id }) => { history = history.filter((h) => h.id !== id); store.save("history", history); },
    translation_cache_size: () => 0,
    clear_translation_cache: () => null,
    clear_history: () => { history = []; store.save("history", history); },
    get_stats: () => {
      const t = Date.now() / 1000;
      const startOfDay = new Date().setHours(0, 0, 0, 0) / 1000;
      const completed = history.filter((item) => !item.paste_failed);
      const sum = (items) => items.reduce((n, h) => n + h.words, 0);
      return {
        words_today: sum(completed.filter((h) => h.ts >= startOfDay)),
        words_week: sum(completed.filter((h) => h.ts >= t - 7 * 86400)),
        words_total: sum(completed) + 18_342,
        dictations_total: completed.length + 1_206,
      };
    },
    copy_text: ({ text }) => navigator.clipboard?.writeText(text),
    start_dictation: () => { recStart = Date.now(); locked = false; quick = false; setState("recording"); levelsOn(true); },
    quick_dictation: () => {
      recStart = Date.now(); locked = false; quick = true; setState("recording"); levelsOn(true);
      // Drafts of the open phrase, then the phrase itself, then silence until the user stops.
      const words = "Я прочитал ваше предложение, сроки нам подходят.".split(" ");
      phraseTimers = [2, 4, 6].map((n, i) => setTimeout(() => emit("quick_draft", { text: words.slice(0, n).join(" ") }), 1200 * (i + 1)));
      phraseTimers.push(setTimeout(() => emit("quick_dictation", { text: words.join(" ") }), 4800));
    },
    lock_dictation: () => {
      if (state !== "recording") return err("not_recording");
      if (settings.hotkey.mode !== "ptt") return;
      locked = true;
      setState("recording", { locked: true });
    },
    stop_dictation: () => {
      if (state !== "recording") return;
      locked = false;
      levelsOn(false);
      phraseTimers.forEach(clearTimeout);
      // Mock real-time factor 0.6: a 9 s recording takes about 5.4 s, enough to show the notice.
      const audio_ms = Date.now() - recStart;
      const eta_ms = Math.round(audio_ms * 0.6);
      setState("transcribing", { audio_ms, eta_ms });
      setTimeout(() => {
        const text = "Это пример распознанного текста из заглушки бэкенда.";
        const item = { id: "h" + Date.now(), ts: Date.now() / 1000, text, words: 8, engine: settings.engine };
        if (settings.save_history) {
          if (!quick && settings.use_dictionary && store.load("corrections", {}).enabled)
            item.correction_scope = ["demo.exe", "auto-cyr"];
          history = [item, ...history];
          store.save("history", history);
        }
        if (quick) emit("quick_dictation", { text });
        setState("idle");
        if (settings.save_history) emit("dictation_done", { item });
      }, Math.max(600, eta_ms));
    },
    cancel_dictation: () => { locked = false; levelsOn(false); phraseTimers.forEach(clearTimeout); setState("idle"); },
    set_pill_interactive: () => {},
    open_main_window: () => {},
    // ?mock-update in the URL pretends a newer version exists, to preview the update notice.
    check_update: () => new Promise((r) => setTimeout(() => {
      const available = new URLSearchParams(location.search).has("mock-update");
      r({ available, version: available ? "0.1.99" : null });
    }, 600)),
    install_update: () => new Promise((r) => setTimeout(r, 2000)),
  };

  return {
    async invoke(cmd, args) {
      const fn = commands[cmd];
      if (!fn) throw { code: "unknown_command", params: { cmd } };
      return structuredClone(await fn(args));
    },
    on(name, handler) {
      if (!handlers.has(name)) handlers.set(name, new Set());
      handlers.get(name).add(handler);
      return () => handlers.get(name).delete(handler);
    },
  };
})();
