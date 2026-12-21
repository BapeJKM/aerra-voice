import { invoke } from "./ipc.js";
import { t, modelName } from "./i18n.js";
import { picker } from "./picker.js";

// translate.aerra.io models (its src/models.ts MODELS). null in settings means the server
// default, Terra. The backend list is src-tauri/src/translate.rs MODELS: change both together.
export const TRANSLATE_MODELS = [
  { id: "@preset/gpt-sol-latest", label: "Sol", hint: "model_hint_sol", tag: "model_tag_sol" },
  { id: "~openai/gpt-terra-latest", label: "Terra", hint: "model_hint_terra", tag: "model_tag_terra" },
  { id: "@preset/gpt-luna", label: "Luna", hint: "model_hint_luna", tag: "model_tag_luna" },
];

export const TONES = ["normal", "chat", "raw"];

export function translationTone(model, preferred = "chat") {
  const luna = model === "@preset/gpt-luna";
  return {
    style: luna && preferred === "raw" ? "chat" : preferred,
    available: luna ? TONES.filter(v => v !== "raw") : TONES,
  };
}

export const DEFAULT_TRANSLATE_MODEL = TRANSLATE_MODELS[1].id;

// The translator accepts plain model IDs and the three pinned IDs above.
// Recognition and cleanup also accept personal presets and latest aliases.
export const translatorId = id => /^[a-z0-9][a-z0-9._-]*\/[A-Za-z0-9._:~-]{1,120}$/.test(id);

const catalogs = new Map();
function catalog(command) {
  const cached = catalogs.get(command);
  if (cached && Date.now() - cached.at < 3600000) return cached.promise;
  const promise = invoke(command).then(list => {
    // Partial STT responses must be retried on the next open.
    if (command === "list_cloud_models") catalogs.delete(command);
    return list;
  }).catch(error => {
    catalogs.delete(command);
    throw error;
  });
  catalogs.set(command, { at: Date.now(), promise });
  return promise;
}

// Start immediately with pinned and saved IDs. A late reply keeps the search query.
// head() returns rows shown above the catalog, such as another provider's models.
export function modelPicker({ label, value, onChange, command, pinned = [], valid, map, onLoaded, buttonLabel, head, onOpen }) {
  let models = [];
  let pending = false;
  let previous;
  function options() {
    const top = head?.() ?? [];
    const saved = [...pinned];
    if (![...top, ...pinned, ...models].some(o => o.value === value)) saved.push({value, label:value});
    return [...top, ...(saved.length && models.length ? [...saved, {separator:true}, ...models] : [...saved, ...models])];
  }
  async function load() {
    if (pending) return;
    pending = true;
    if (!models.length) select.setStatus(t("models_loading"));
    try {
      const entries = await catalog(command);
      if (previous === entries) return;
      previous = entries;
      models = entries.filter(m => valid(m.id) && !pinned.some(o => o.value === m.id)).map(map);
      select.setOptions(options(), value, true);
      onLoaded?.(entries);
    } catch {
      select.setStatus(t("models_retry"));
    } finally {
      pending = false;
    }
  }
  const select = picker({
    label, value, options:options(), search:true, width:360, onOpen:() => { load(); onOpen?.(); },
    placeholder:t("model_search"), buttonLabel,
    custom: id => valid(id) ? {value:id, label:id, hint:t("use_id")} : null,
    onChange: id => {
      value = id;
      select.setOptions(options(), value);
      onChange(id);
    },
  });
  return {el:select.el, load, close:select.close, refresh:() => select.setOptions(options(), value), sync(id) {
    if (value === id) return;
    value = id;
    select.setOptions(options(), value);
  }};
}

// An old installation may have a bubble preference but no shared voice yet.
export function builtInVoice(tr) {
  if (tr?.default_voice) return tr.default_voice;
  try {
    if (JSON.parse(localStorage.getItem("aerra.bubble.speech"))?.voice === "male") return "male";
  } catch {}
  return "female";
}

function compactName(option) {
  // "TranslateGemma 4B" fits the compact button whole.
  if (isLocal(option.value)) return option.label;
  const name = option.label.split(": ").pop().split("/").pop();
  return name.length > 14 ? name.slice(0, 12) + "…" : name;
}

export function translationPicker(value, onChange, compact = false, onLoaded, extra = {}) {
  return modelPicker({
    label:t("tr_model"), value, onChange, valid:translatorId, command:"list_cleanup_models", onLoaded, ...extra,
    buttonLabel:compact ? compactName : null,
    pinned:TRANSLATE_MODELS.map(m => ({value:m.id, label:m.label, hint:t(m.tag)})),
    map:m => ({value:m.id, label:m.name}),
  });
}

export function speechUrl(bytes) {
  // The translator may fall back to MP3 even after a WAV request.
  const signature = new Uint8Array(bytes).subarray(0, 4);
  const type = String.fromCharCode(...signature) === "RIFF" ? "audio/wav" : "audio/mpeg";
  return URL.createObjectURL(new Blob([bytes], {type}));
}

const part = s => /^[a-z0-9][a-z0-9_.-]{0,95}$/i.test(s);
export function routerId(id) {
    const [author, model, ...extra] = id.split("/");
    return !extra.length && model && (author === "@preset" ? part(model) :
      part(author.replace(/^~/, "")) && model.length <= 150 && model.split(":").every(part));
  }

const isLocal = id => id?.startsWith("translategemma-");

// Keep the model and its own effort in sync, including late catalog replies.
// With switchable, local TranslateGemma models are listed above the OpenRouter ones, so one
// menu switches the translator. Models that are not downloaded stay visible but disabled.
export function translationControls(value, levels, change, compact = false, switchable = false) {
  if (!switchable && isLocal(value)) {
    const model = picker({label:t("tr_model"), value, options:[{value,label:modelName(value)}]});
    const button = model.el.querySelector("button");
    button.disabled = true;
    button.title = modelName(value) + " · " + t("tr_local");
    const effort = document.createElement("span");
    effort.hidden = true;
    return {el:model.el, effort, close:model.close, sync() {}, level:() => null};
  }
  let catalog = [];
  let allowed = [];
  const own = { value:"default", label:t("reasoning_default") };
  const effort = picker({
    label:t("tr_reasoning"), value:"default", options:[own],
    buttonLabel:o => o.value === "default" ? t("device_auto") : o.label,
    onChange:level => change(value, level),
  });
  effort.el.classList.add("model-effort");
  function refresh() {
    // The translator owns reasoning for pinned models, even if the provider lists levels.
    allowed = translatorId(value) && !TRANSLATE_MODELS.some(m => m.id === value)
      ? catalog.find(entry => entry.id === value)?.efforts ?? [] : [];
    if (!allowed.length) effort.close();
    effort.el.hidden = !allowed.length;
    effort.setOptions([own, ...allowed.map(level => ({value:level, label:t("reasoning_" + level)}))],
      allowed.includes(levels[value]) ? levels[value] : "default");
  }
  let local = null;
  let localLoad = 0;
  function head() {
    if (!switchable) return [];
    const rows = local ?? (isLocal(value) ? [{id:value, installed:true}] : []);
    if (!rows.length) return [];
    return [{heading:t("engine_local")}, ...rows.map(m => ({
      value:m.id, label:modelName(m.id), disabled:!m.installed && m.id !== value,
      hint:m.installed || m.id === value ? null : t("tr_local_missing"),
    })), {heading:"OpenRouter"}];
  }
  async function loadLocal() {
    const mine = ++localLoad;
    try {
      const list = await invoke("list_models", {translating:true, preview:true});
      if (mine !== localLoad) return;
      local = list.filter(m => isLocal(m.id));
      model.refresh();
    } catch {}
  }
  const model = translationPicker(value, id => {
    value = id;
    refresh();
    change(id);
  }, compact, entries => { catalog = entries; refresh(); }, switchable ? {head, onOpen:loadLocal} : {});
  if (switchable) loadLocal();
  function sync(id, saved) {
    value = id;
    levels = saved ?? {};
    model.sync(id);
    refresh();
    if (translatorId(id) && !catalog.length) model.load();
  }
  sync(value, levels);
  return { ...model, close() { model.close(); effort.close(); }, effort:effort.el, sync, level:() => allowed.length ?
    (allowed.includes(levels[value]) ? levels[value] : "default") : null };
}
