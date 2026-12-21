// Translation glossary: preferred translations per direction (docs/ipc-contract.md "Glossary").
// A direction is From -> To; From "Any language" is the fallback a specific pair overrides.

import { invoke } from "./ipc.js";
import { t } from "./i18n.js";
import { h, iconButton } from "./dom.js";
import { picker } from "./picker.js";

export const PER_DIRECTION = 100;
const MAX_CHARS = 100;
const ANY = "*";

const fold = (s) => s.toLowerCase();
const fromValue = (e) => e.source ?? ANY;
/** One direction holds a term once, so direction and term name an entry. */
const sameEntry = (a, b) => a.term === b.term && a.target === b.target && fromValue(a) === fromValue(b);

/** Entries in this direction. */
export function directionEntries(list, from, to) {
  return list.filter((e) => e.target === to && fromValue(e) === from);
}

/** Why an entry cannot be saved, as an i18n key, or null. `original` is the entry being edited. */
export function glossaryProblem(list, entry, original = null) {
  const { term, preferred, target } = entry;
  const from = fromValue(entry);
  if (!term || !preferred) return "gl_err_empty";
  if (term.length > MAX_CHARS || preferred.length > MAX_CHARS) return "gl_err_long";
  if (from === target) return "gl_err_same";
  const others = directionEntries(list, from, target).filter((e) => !(original && sameEntry(e, original)));
  if (others.some((e) => fold(e.term) === fold(term))) return "gl_err_exists";
  if (others.length >= PER_DIRECTION) return "gl_err_full";
  return null;
}

let languages = null;

/**
 * Open the glossary dialog.
 * @param {object} app
 * @param {{ from?: string|null, to?: string, term?: string }} [start] direction and a term to prefill
 */
export async function openGlossary(app, start = {}) {
  const tr = () => app.settings.translate;
  const names = () => [...new Set([...tr().favorites, ...(languages ?? []), from === ANY ? null : from, to,
    ...tr().glossary.flatMap((e) => [e.target, e.source])].filter(Boolean))];

  let to = start.to ?? tr().target;
  let from = start.from === undefined ? tr().favorites.find((f) => f !== to) ?? ANY : start.from ?? ANY;
  let editing = null;   // the entry in the form
  let deleting = null;  // the entry awaiting confirmation

  const dialog = h("dialog.model-setup.glossary", { "aria-labelledby": "gl-title" });
  const count = (value) => directionEntries(tr().glossary, value, to).length;
  const fromOptions = () => [{ value: ANY, label: t("gl_any") }, { separator: true },
    ...names().map((n) => ({ value: n, label: n }))];
  const toOptions = () => names().map((n) => ({ value: n, label: n }));
  const fromPick = picker({ label: t("gl_from"), value: from, search: true, options: fromOptions(),
    buttonLabel: (o) => o.label + (count(o.value) ? " · " + count(o.value) : ""),
    onChange: (v) => { from = v; reset(); } });
  const toPick = picker({ label: t("gl_to"), value: to, search: true, options: toOptions(),
    onChange: (v) => { to = v; fromPick.setOptions(fromOptions(), from); reset(); } });
  const swap = iconButton("swap", t("gl_swap"), () => {
    [from, to] = [to, from];
    if (!editing) [term.value, preferred.value] = [preferred.value, term.value];
    fromPick.setOptions(fromOptions(), from);
    toPick.setOptions(toOptions(), to);
    reset(true);
  });

  const term = h("input.input", { maxlength: MAX_CHARS, placeholder: t("gl_term"), "aria-label": t("gl_term"), autocomplete: "off" });
  const preferred = h("input.input", { maxlength: MAX_CHARS, placeholder: t("gl_preferred"), "aria-label": t("gl_preferred"), autocomplete: "off" });
  const submit = h("button.btn.primary", { type: "submit" });
  const cancelEdit = h("button.btn", { type: "button", onclick: () => reset(true) }, t("cancel"));
  const error = h("p.gl-error", { role: "alert" });
  const search = h("input.input", { type: "search", placeholder: t("gl_search"), "aria-label": t("gl_search"),
    oninput: () => { deleting = null; render(); } });
  const meta = h("p.gl-meta");
  const hint = h("p.gl-hint");
  const list = h("ul.gl-list");

  const form = h("form.gl-form", { onsubmit: (e) => { e.preventDefault(); save(); } },
    term, preferred, h("div.gl-form-actions", null, cancelEdit, submit));

  function reset(keepFields = false) {
    editing = null;
    deleting = null;
    if (!keepFields) { term.value = ""; preferred.value = ""; }
    search.value = "";
    error.textContent = "";
    render();
  }

  async function commit(build) {
    const saved = await app.update((cur) => ({ translate: { glossary: build(cur.translate.glossary) } }));
    if (!saved) return false;
    fromPick.setOptions(fromOptions(), from);
    return true;
  }

  async function save() {
    const entry = { source: from === ANY ? null : from, target: to, term: term.value.trim(), preferred: preferred.value.trim() };
    const problem = glossaryProblem(tr().glossary, entry, editing);
    if (problem) { error.textContent = t(problem); return; }
    const original = editing;
    submit.disabled = true;
    const ok = await commit((list) => original
      ? list.map((e) => (sameEntry(e, original) ? entry : e))
      : [...list, entry]);
    submit.disabled = false;
    if (!ok || !dialog.open) return;
    reset();
    term.focus();
  }

  function render() {
    const all = directionEntries(tr().glossary, from, to);
    const q = fold(search.value.trim());
    const shown = all.filter((e) => fold(e.term).includes(q) || fold(e.preferred).includes(q))
      .sort((a, b) => a.term.localeCompare(b.term));
    swap.disabled = from === ANY;
    submit.textContent = editing ? t("save") : t("add");
    cancelEdit.hidden = !editing;
    hint.textContent = !app.settings.translate.cloud_glossary ? t("gl_private") : editing ? t("gl_hint_editing") : from === ANY ? t("gl_hint_any") : t("gl_hint_pair");
    meta.textContent = q ? t("gl_found", { n: shown.length, total: all.length })
      : t("gl_count", { n: all.length, max: PER_DIRECTION });
    list.replaceChildren(...(shown.length ? shown.map(line)
      : [h("li.gl-empty", null, t(q ? "gl_none_found" : "gl_empty"))]));
  }

  function line(entry) {
    const confirming = deleting && sameEntry(deleting, entry);
    const actions = confirming
      ? [h("button.btn.small", { type: "button", onclick: () => { deleting = null; render(); } }, t("cancel")),
         h("button.btn.small.danger", { type: "button", onclick: async () => {
           const wasEditing = editing && sameEntry(editing, entry);
           if (!(await commit((list) => list.filter((e) => !sameEntry(e, entry))))) return;
           if (wasEditing) reset();
           else { deleting = null; render(); }
         } }, t("delete"))]
      : [iconButton("edit", t("gl_edit") + " " + entry.term, () => {
           editing = entry;
           deleting = null;
           term.value = entry.term;
           preferred.value = entry.preferred;
           error.textContent = "";
           render();
           term.focus();
         }),
         iconButton("trash", t("delete") + " " + entry.term, () => { deleting = entry; render(); }, ".danger")];
    return h("li.gl-line", { class: editing && sameEntry(editing, entry) ? "active" : "" },
      h("span", { dir: "auto" }, entry.term),
      h("span", { dir: "auto" }, entry.preferred),
      h("div.gl-actions", null, ...actions));
  }

  dialog.addEventListener("close", () => dialog.remove(), { once: true });
  dialog.append(
    h("h1", { id: "gl-title" }, t("gl_title")),
    h("div.gl-direction", null, fromPick.el, swap, toPick.el),
    hint, form, error,
    h("div.gl-tools", null, meta, search),
    list,
    h("div.setup-actions", null, h("span"), h("button.btn", { type: "button", onclick: () => dialog.close() }, t("gl_close"))));
  document.body.append(dialog);
  if (start.term) term.value = [...start.term.trim()].reduce((s, c) => (s + c).length > MAX_CHARS ? s : s + c, "");
  render();
  dialog.showModal();
  (start.term ? preferred : term).focus();
  if (!languages) {
    try { languages = await invoke("list_translate_languages"); } catch { return; }
    if (!dialog.open) return;
    fromPick.setOptions(fromOptions(), from);
    toPick.setOptions(toOptions(), to);
  }
}
