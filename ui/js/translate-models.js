import { invoke } from "./ipc.js";
import { t } from "./i18n.js";
import { picker } from "./picker.js";

// translate.aerra.io models (its src/models.ts MODELS). null in settings means the server
// default, Terra. The backend list is src-tauri/src/translate.rs MODELS: change both together.
export const TRANSLATE_MODELS = [
  { id: "@preset/gpt-sol-latest", label: "Sol", hint: "model_hint_sol", tag: "model_tag_sol" },
  { id: "~openai/gpt-terra-latest", label: "Terra", hint: "model_hint_terra", tag: "model_tag_terra" },
  { id: "@preset/gpt-luna", label: "Luna", hint: "model_hint_luna", tag: "model_tag_luna" },
];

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
export function modelPicker({ label, value, onChange, command, pinned = [], valid, map, onLoaded, buttonLabel }) {
  let models = [];
  let pending = false;
  let previous;
  function options() {
    const saved = [...pinned];
    if (![...pinned, ...models].some(o => o.value === value)) saved.push({value, label:value});
    return saved.length && models.length ? [...saved, {separator:true}, ...models] : [...saved, ...models];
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
    label, value, options:options(), search:true, width:360, onOpen:load,
    placeholder:t("model_search"), buttonLabel,
    custom: id => valid(id) ? {value:id, label:id, hint:t("use_id")} : null,
    onChange: id => {
      value = id;
      select.setOptions(options(), value);
      onChange(id);
    },
  });
  return {el:select.el, load, close:select.close, sync(id) {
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
  const name = option.label.split(": ").pop().split("/").pop();
  return name.length > 14 ? name.slice(0, 12) + "…" : name;
}

export function translationPicker(value, onChange, compact = false) {
  return modelPicker({
    label:t("tr_model"), value, onChange, valid:translatorId, command:"list_cleanup_models",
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
