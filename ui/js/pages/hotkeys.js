import { invoke, listen, keyLabel } from "../ipc.js";
import { t } from "../i18n.js";
import { h, icon, keycaps, segmented } from "../dom.js";
import { keyId } from "../hotkey-notice.js";
import { keyboard } from "../keyboard.js";
import { look } from "../look.js";
import { picker } from "../picker.js";
import { modelPicker, routerId } from "../translate-models.js";
import { KEYBOARDS, sound, warm } from "../sound.js";

const translationActions = [
  ["quick_keys", "tr_key_quick"],
  ["text_keys", "tr_key_text"],
  ["show_keys", "tr_key_show"],
  ["next_keys", "tr_key_next"],
  ["dictate_hotkey", "tr_key_dictate"],
  // Captions exist only on Windows.
  ...(navigator.userAgent.includes("Windows") ? [["caption_keys", "tr_key_captions"]] : []),
];

function keysFor(settings, field) {
  if (typeof field === "number") return settings.translate.prompts[field]?.keys;
  if (field === "dictation") return settings.hotkey.keys;
  if (field === "lock") return [settings.hotkey.lock_key];
  if (field === "dictate_hotkey") return settings.translate.dictate_hotkey?.keys;
  return settings.translate[field];
}

function conflict(settings, field, keys) {
  if (field === "lock") {
    if (keys.length !== 1) return t("lock_single");
    return settings.hotkey.keys.includes(keys[0]) ? t("lock_conflict") : "";
  }
  if (field === "dictation" && keys.includes(settings.hotkey.lock_key)) return t("lock_conflict");
  const subset = (a, b) => a.every(key => b.includes(key));
  for (const [other, label] of [["dictation", "hotkey_key"], ...translationActions]) {
    const combo = keysFor(settings, other);
    if (other !== field && combo && (subset(keys, combo) || subset(combo, keys))) {
      return t("key_conflict", {action:t(label)});
    }
  }
  for (const [i, prompt] of (settings.translate.prompts ?? []).entries()) {
    if (i !== field && prompt.keys && (subset(keys, prompt.keys) || subset(prompt.keys, keys))) {
      return t("key_conflict", {action:prompt.name});
    }
  }
  return "";
}

function row(title, hint, ...controls) {
  return h("div.row", null,
    h("div.row-label", null, h("div.row-title", null, title), hint && h("div.row-hint", null, hint)),
    h("div.row-control", null, controls));
}

/** What an action does: our two starters explain themselves, an own action shows its instruction. */
function actionHint(prompt, model) {
  if (prompt.model) return actionHint({ ...prompt, model:null }, prompt.model) + " " + t("action_own_model", { v:modelName(prompt.model) });
  if (prompt.instruction.startsWith("Write a ready-to-use Markdown prompt")) {
    // OpenWhispr models are trained to repeat the text without the noise (measured 2026-12-22).
    return model.startsWith("edit-ow-") ? t("action_prompt_model", { v:modelName(model) }) : t("action_prompt_hint");
  }
  if (prompt.instruction.startsWith("Remove filler, false starts")) return t("action_clean_hint");
  const text = prompt.instruction.trim().replace(/\s+/g, " ");
  return text.length > 140 ? text.slice(0, 139).trimEnd() + "…" : text;
}

const modelName = (id) => id.startsWith("edit-") ? t("model_" + id.replaceAll("-", "_")) : id.replace(/^~/, "");

function modeRow(title, current, save) {
  const options = ["ptt", "toggle"].map(value => ({value, label:t("hotkey_" + value)}));
  return row(title, t("hotkey_mode_hint"), segmented(options, current, save, title));
}

export function hotkeysPage(app) {
  const lifetime = new AbortController();
  const dictation = h("div.box");
  const translation = h("div.box");
  const prompts = h("div.box.prompt-list");
  warm("keyboard");
  const board = keyboard();
  const groups = [[t("dictation_group"), dictation], [t("s_translate"), translation],
    ...(navigator.userAgent.includes("Windows") ? [[t("prompt_group"), prompts]] : [])]
    .map(([title, box]) => ({ title, el: h("section.section", { "aria-label": title }, box) }));
  let selected = 0;
  let active = null; // the row whose shortcut is lit
  function light(row) {
    const field = row?.querySelector("[data-binding]")?.dataset.binding;
    if (row && field === undefined) return;
    active?.classList.remove("illuminated");
    active = row;
    const keys = row ? keysFor(app.settings, /^\d+$/.test(field) ? Number(field) : field) : null;
    active?.classList.toggle("illuminated", Boolean(keys?.length));
    board.show(keys || []);
  }
  function open(index) {
    selected = Number(index);
    groups.forEach((group, i) => { group.el.hidden = i !== selected; });
    light(groups[selected].el.querySelector(".keys")?.closest(".row"));
  }
  const tabs = segmented(groups.map(({ title }, i) => ({ value: String(i), label: title })), "0", open, t("nav_hotkeys"));
  const switches = picker({ label: t("key_switches"), value: look.get("keyboard"),
    options: Object.entries(KEYBOARDS).map(([value, label]) => ({ value, label })),
    onChange: (value) => { look.set("keyboard", value); sound.sample(); } });
  for (const { el: group } of groups) {
    group.addEventListener("pointermove", (e) => {
      const row = e.target.closest(".row");
      if (row && row !== active) light(row);
    });
    group.addEventListener("focusin", (e) => light(e.target.closest(".row") || active));
  }
  const el = h("div.page.hotkeys", null,
    h("div.page-head", null, h("h1", null, t("nav_hotkeys"))),
    board.el, h("div.filter-row", null, tabs, h("div.switch-choice", null, switches.el)), groups.map((group) => group.el));

  function assign(field, keys) {
    return app.update(s => {
      if (typeof field === "number") {
        return {translate:{prompts:s.translate.prompts.map((p,i) => i === field ? {...p,keys} : p)}};
      }
      if (field === "dictation") return {hotkey:{keys}};
      if (field === "lock") return {hotkey:{lock_key:keys[0]}};
      const value = field === "dictate_hotkey" && keys
        ? {mode:s.translate.dictate_hotkey?.mode ?? "ptt", keys} : keys;
      return {translate:{[field]:value}};
    });
  }

  async function edit(field, title) {
    const lock = field === "lock";
    let picked;
    do {
      picked = await captureKeys(app, el, lifetime.signal, {
        title, guidanceText:t(lock ? "lock_key_hint" : "hotkey_hint"),
        validate:keys => conflict(app.settings, field, keys),
        warn:lock ? () => "" : prefixWarning,
      });
    } while (picked === "retry" && !lifetime.signal.aborted);
    if (picked && !lifetime.signal.aborted) await assign(field, picked);
  }

  function binding(field, label, hint, optional = false) {
    const title = typeof field === "number" ? label : t(label);
    const keys = keysFor(app.settings, field);
    const button = (text, onclick) => h("button.btn.small", {
      type:"button", "aria-label":text + " · " + title, onclick,
    }, text);
    const change = button(t(keys ? (typeof field === "number" ? "action_keys" : "hotkey_change") : "assign_key"), () => edit(field, title));
    change.dataset.binding = field;
    // An assigned shortcut is its own button: the keys and a pencil.
    if (keys) {
      change.title = change.getAttribute("aria-label");
      change.classList.add("assigned");
      change.replaceChildren(keycaps(keys.map(keyLabel).join(" + ")), icon("edit"));
    }
    return row(title, hint, keys ? null : h("span.muted", null, t("tr_off")),
      change, optional && keys ? button(t("tr_turn_off"), () => assign(field, null)) : null);
  }

  function editPrompt(index) {
    const current = app.settings.translate.prompts ?? [];
    const item = current[index];
    const dialog = h("dialog.model-setup.prompt-editor.prompt-action", {"aria-label":t("prompt_group")});
    const name = h("input.input", {value:item?.name ?? "", maxlength:60, placeholder:t("action_name"), "aria-label":t("action_name")});
    const instruction = h("textarea.input", {value:item?.instruction ?? "", maxlength:3000,
      placeholder:t("action_instruction"), "aria-label":t("action_instruction")});
    const ai = app.settings.ai_cleanup;
    let own = item?.model ?? "", local = own.startsWith("edit-") ? [{id:own, installed:true}] : [];
    const note = h("div.row-hint");
    const model = modelPicker({ label:t("action_model"), value:own, valid:routerId, command:"list_cleanup_models",
      map:m => ({value:m.id, label:m.name}),
      head:() => [{value:"", label:t("action_model_same"), hint:modelName(ai.local_model || ai.model)},
        ...(local.length ? [{heading:t("engine_local")}, ...local.map(m => ({value:m.id, label:modelName(m.id),
          disabled:!m.installed && m.id !== own, hint:m.installed ? null : t("tr_local_missing")}))] : []),
        {heading:"OpenRouter"}],
      onChange:id => { own = id; describe(); } });
    const describe = () => { note.textContent = (own ? !own.startsWith("edit-") : !ai.local_model) ? t("action_model_cloud") : t("action_model_local"); };
    describe();
    model.load();
    invoke("list_models", {editing:true, preview:true}).then(list => { local = list; model.refresh(); }).catch(() => {});
    const cancel = h("button.btn", {onclick:()=>dialog.close()}, t("cancel"));
    const save = h("button.btn.primary", {onclick:()=>commit(false)}, t("save"));
    const remove = item && h("button.btn", {onclick:() => {
      if (remove.dataset.confirm) return commit(true);
      remove.dataset.confirm = "1";
      remove.textContent = t("action_remove");
    }}, t("delete"));
    const validate = () => { save.disabled = !name.value.trim() || !instruction.value.trim(); };
    async function commit(deleting) {
      save.disabled = true;
      if (remove) remove.disabled = true;
      const next = [...current];
      if (deleting) next.splice(index, 1);
      else next[index] = {name:name.value.trim(),instruction:instruction.value.trim(),keys:item?.keys ?? null, ...(own ? {model:own} : {})};
      if (await app.update({translate:{prompts:next}})) dialog.close();
      else { validate(); if (remove) remove.disabled = false; }
    }
    dialog.oninput = validate;
    dialog.onclose = () => dialog.remove();
    lifetime.signal.addEventListener("abort", () => dialog.close(), {once:true});
    dialog.append(h("h1", null, t("prompt_group")), h("p", null, t("action_help")), name, instruction,
      h("div.row", null, h("div.row-label", null, h("div.row-title", null, t("action_model")), note), h("div.row-control", null, model.el)),
      h("div.setup-actions", null, remove, cancel, save));
    document.body.append(dialog);
    validate();
    dialog.showModal();
  }

  function render() {
    const {hotkey, translate} = app.settings;
    const hint = [t("hotkey_key_hint"), t("home_cancel"), prefixWarning(hotkey.keys)].filter(Boolean).join(" ");
    dictation.replaceChildren(
      binding("dictation", "hotkey_key", hint),
      modeRow(t("hotkey_mode"), hotkey.mode, mode => app.update({hotkey:{mode}})),
      binding("lock", "lock_key", t("lock_key_help")));
    const rows = translationActions.map(([field, label]) => binding(field, label, t(label + "_hint"), true));
    if (translate.dictate_hotkey) rows.push(modeRow(t("tr_dictate_mode"), translate.dictate_hotkey.mode,
      mode => app.update({translate:{dictate_hotkey:{mode}}})));
    translation.replaceChildren(...rows);
    const list = translate.prompts ?? [];
    const ai = app.settings.ai_cleanup, model = ai.local_model || ai.model;
    const provider = (ai.local_model ? "" : "OpenRouter · ") + modelName(model);
    prompts.replaceChildren(row(t("action_source", {v:provider}), t("action_hint"),
      h("button.btn.small", {disabled:list.length >= 32, onclick:()=>editPrompt(list.length)}, t("action_add"))),
      ...list.map((p,i) => {
        const entry = binding(i, p.name, actionHint(p, model), true);
        entry.querySelector(".row-control").append(h("button.btn.small", {
          "aria-label":t("prompt_edit")+" · "+p.name, onclick:()=>editPrompt(i),
        }, t("action_edit")));
        return entry;
      }));
    // The rows are new: light the same shortcut again, or the first one of the group.
    const field = active?.querySelector("[data-binding]")?.dataset.binding;
    const again = field !== undefined && groups[selected].el.querySelector(`[data-binding="${field}"]`);
    if (again) light(again.closest(".row"));
    else open(selected);
  }

  render();
  const off = app.on(kind => { if (kind === "settings") render(); });
  return {el, dispose() { off(); board.dispose(); switches.close(); lifetime.abort(); }};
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

/**
 * Key-combo capture dialog through the backend hook. Resolves with the key ids, or null when the
 * user cancels. `validate(keys)` returns an error text to show instead of accepting the combo.
 */
function captureKeys(app, box, signal, { title, guidanceText, validate = () => "", warn = () => "" }) {
  return new Promise((resolve) => {
    const ticket = nextTicket();
    const preview = h("div.capture", { "aria-live": "polite" }, t("hotkey_press"));
    const cancel = h("button.btn", { type: "button", onclick: close }, t("cancel"));
    const save = h("button.btn.primary", { type: "button", disabled: true, onclick: commit }, t("save"));
    const guidance = h("p", { "aria-live": "polite" }, guidanceText);
    const dialog = h("dialog.hotkey-picker", { "aria-label": title },
      h("h2", null, title), guidance, preview,
      h("div.picker-actions", null, cancel, save));
    let pending = true;
    let candidate = null;
    let off;
    let armed = false;
    let ready = false;
    let settled = false;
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

    function done(keys) {
      if (settled) return;
      settled = true;
      signal.removeEventListener("abort", close);
      dialog.close();
      dialog.remove();
      resolve(keys);
    }

    function close() {
      stop();
      done(null);
    }

    function finish(keys) {
      if (!pending) return;
      stop();
      const error = validate(keys);
      if (error) {
        preview.textContent = error;
        save.textContent = t("retry_key");
        save.disabled = false;
        save.focus();
        return;
      }
      candidate = keys;
      const warning = warn(keys);
      if (warning) guidance.textContent = warning;
      preview.replaceChildren(keycaps(keys.map(keyLabel).join(" + ")));
      save.disabled = false;
      save.focus();
    }

    function commit() {
      if (!save.disabled) done(candidate ?? "retry");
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

    dialog.addEventListener("cancel", (e) => { e.preventDefault(); close(); });
    signal.addEventListener("abort", close);
    box.append(dialog);
    dialog.showModal();
    window.addEventListener("keydown", keyboard, true);
    window.addEventListener("keyup", keyboard, true);
    window.addEventListener("blur", close);
    start();
  });
}
