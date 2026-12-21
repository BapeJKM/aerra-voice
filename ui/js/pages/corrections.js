// Only the main window can read or change local spelling confirmations.
import { h, iconButton, switchInput } from "../dom.js";
import { t, errorText } from "../i18n.js";
import { invoke } from "../ipc.js";

const request = action => invoke("corrections", { action });
const scopeLabel = ([app, lang]) => app + " · " + (lang.startsWith("auto-") ? t("learn_auto") + " (" + t("learn_" + lang.slice(5)) + ")" : lang.toUpperCase());

function editor(app, source, rule, refresh) {
  const title = t(rule ? "learn_edit" : "learn_remember");
  const dialog = h("dialog.model-setup.prompt-editor.learn-editor", { "aria-labelledby": "learn-title" });
  const original = rule ? rule.to : source.text;
  const field = h(rule ? "input.input" : "textarea.input", {
    value: original, maxlength: rule ? 32 : 256, spellcheck: "false",
    "aria-labelledby": "learn-title", "aria-describedby": "learn-help",
  });
  const error = h("p.prompt-error", { role: "alert" });
  const cancel = h("button.btn", { type: "button", onclick: () => dialog.close() }, t("cancel"));
  const save = h("button.btn.primary", { type: "button", disabled: true }, t("save"));
  field.oninput = () => {
    error.textContent = "";
    save.disabled = !field.value.trim() || field.value === original;
  };
  save.onclick = async () => {
    save.disabled = cancel.disabled = field.disabled = true;
    try {
      const updated = await request(rule ? { op: "edit", id: rule.id, to: field.value }
        : { op: "remember", id: source.id, text: field.value });
      refresh?.(updated);
      dialog.close();
      const saved = updated.rules.find(r => rule ? r.id === rule.id : r.confirmations.includes(source.id));
      app.toast(t(saved?.confirmations.length === 2 ? "learn_active" : "learn_pending"), "success");
    } catch (e) {
      error.textContent = errorText(e);
      cancel.disabled = field.disabled = false;
      field.focus();
    }
  };
  dialog.addEventListener("cancel", e => { if (field.disabled) e.preventDefault(); });
  dialog.addEventListener("close", () => dialog.remove(), { once: true });
  dialog.append(h("h1", { id: "learn-title" }, title),
    h("p", null, scopeLabel(rule ? rule.scope : source.correction_scope)),
    h("p", { id: "learn-help" }, rule ? t("learn_edit_help", { word: rule.from }) : t("learn_help")),
    field, error, h("div.setup-actions", null, cancel, save));
  document.body.append(dialog);
  dialog.showModal();
  field.focus();
  if (rule) field.select();
}

export function rememberButton(app, item) {
  if (!item.correction_scope || item.paste_failed || item.kind) return null;
  return iconButton("edit", t("learn_remember"), async () => {
    try {
      const state = await request({ op: "get" });
      if (!state.enabled || !app.settings.save_history || !app.settings.use_dictionary)
        return app.toastError({ code: "correction_unavailable" });
      if (state.rules.some(r => r.confirmations.includes(item.id)))
        return app.toastError({ code: "correction_conflict" });
      editor(app, item);
    } catch (e) { app.toastError(e); }
  }, ".remember");
}

export function correctionsPanel(app) {
  if (navigator.platform.startsWith("Mac")) return null;
  const panel = h("section.box.panel.learn");
  const rows = h("div");
  const description = h("p.hint");
  const toggle = switchInput(false, enabled => change({ op: "enable", enabled }), t("learn_title"));
  const check = toggle.querySelector("input");
  check.disabled = true;
  const header = h("div.learn-head", null, h("h2", null, t("learn_title")), toggle);
  panel.append(header, description, rows);

  let busy = false;
  let previous;
  async function change(action) {
    if (busy) return;
    busy = check.disabled = true;
    rows.inert = true;
    try { render(await request(action)); }
    catch (e) {
      if (previous) render(previous);
      else description.textContent = errorText(e);
      app.toastError(e);
    } finally {
      busy = false;
      rows.inert = false;
      check.disabled = !previous;
    }
  }

  function confirm(button, action) {
    const cancel = h("button.btn.small", { type: "button", onclick: () => {
      group.replaceWith(button);
      button.focus();
    } }, t("cancel"));
    const group = h("span.learn-actions", null, cancel,
      h("button.btn.small.danger", { type: "button", onclick: () => change(action) }, t("delete")));
    button.replaceWith(group);
    cancel.focus();
  }

  function render(state) {
    previous = state;
    check.checked = state.enabled;
    description.textContent = t(!app.settings.save_history || !app.settings.use_dictionary
      ? "learn_disabled" : "learn_note");
    rows.replaceChildren();
    for (const rule of state.rules) {
      const id = rule.id;
      const phrase = rule.before ? rule.cue + " " + rule.from : rule.from + " " + rule.cue;
      const status = rule.confirmations.length === 2 ? "learn_ready" : "learn_once";
      const forget = iconButton("trash", t("learn_forget"), () => confirm(forget, { op: "forget", id }), ".danger");
      rows.append(h("div.learn-rule", null,
        h("div.learn-words", null,
          h("strong", null, rule.from + " → " + rule.to),
          h("div.hint", null, [phrase, scopeLabel(rule.scope), t(status)].join(" · "))),
        h("div.learn-actions", null,
          h("button.btn.small", { type: "button", onclick: () => change({ op: "undo", id }) }, t("learn_undo")),
          iconButton("edit", t("gl_edit"), () => editor(app, null, rule, render)), forget)));
    }
    if (state.rules.length) {
      const clear = h("button.btn.small.danger", { type: "button", onclick: () => confirm(clear, { op: "clear" }) }, t("learn_clear"));
      rows.append(h("div.learn-actions.learn-footer", null, clear));
    }
  }
  change({ op: "get" });
  return panel;
}
