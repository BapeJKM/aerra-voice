// Translate window: the glossary of the language pair on screen. It takes the place of the text fields:
// add a term (a selection is filled in), and see, edit or delete the pair's entries. The header pickers
// choose the pair; the same list is in Settings > Translation.

import { t } from "./i18n.js";
import { h, iconButton } from "./dom.js";
import { glossaryProblem, directionEntries, PER_DIRECTION } from "./glossary.js";

const fold = (s) => s.toLowerCase();
const same = (a, b) => a.term === b.term && a.target === b.target && (a.source ?? null) === (b.source ?? null);

/**
 * @param {{ save: (glossary: object[]) => Promise<boolean>, current: () => object[], onClose: () => void }} cfg
 * save stores the whole list and resolves true when the app accepted it; current is the saved list now.
 */
export function glossaryPanel({ save, current, enabled, onClose }) {
  let pair = null;      // { source: string|null, target }
  let editing = null;   // entry loaded into the form
  let deleting = null;  // entry awaiting confirmation
  let pinned = false;   // editing started from the pencil: renaming the term keeps editing it
  let filled = null;    // the translation match() put in, cleared again if the match goes
  let busy = false;

  const title = h("span.quick-dict-term", { id: "quick-gloss-title" });
  const closeBtn = iconButton("x", "", () => onClose());
  const term = h("input.input", { maxlength: 100, autocomplete: "off", oninput: () => match() });
  const preferred = h("input.input", { maxlength: 100, autocomplete: "off" });
  const submit = h("button.btn.primary.small", { type: "submit" });
  const cancel = h("button.btn.small", { type: "button", onclick: () => reset() });
  const msg = h("p.quick-gloss-msg", { role: "status" });
  const list = h("ul.quick-gloss-list");
  const form = h("form.quick-gloss-form", { onsubmit: (e) => { e.preventDefault(); store(); } },
    term, preferred, h("div.quick-gloss-buttons", null, cancel, submit));
  const el = h("section.quick-gloss", { hidden: true, "aria-labelledby": "quick-gloss-title" },
    h("header.quick-dict-head", null, title, closeBtn), form, msg, list);

  const entries = () => directionEntries(current(), pair.source ?? "*", pair.target);

  function note(text = "", cls = "") {
    msg.className = "quick-gloss-msg" + cls;
    msg.textContent = text || (enabled() ? '' : t('gl_private'));
  }

  // Typing a term the pair already has switches the form to editing that entry.
  function match() {
    if (pinned) return;
    const key = fold(term.value.trim());
    const found = key ? entries().find((e) => fold(e.term) === key) ?? null : null;
    if (found && !(editing && same(found, editing))) {
      editing = found;
      if (!preferred.value.trim()) preferred.value = filled = found.preferred;
      render();
      note(t("gl_exists_note", { v: found.preferred }));
    } else if (!found && editing) {
      editing = null;
      if (filled !== null && preferred.value === filled) preferred.value = "";
      filled = null;
      render();
      note();
    }
  }

  function reset() {
    editing = null;
    deleting = null;
    pinned = false;
    filled = null;
    term.value = "";
    preferred.value = "";
    note();
    render();
    term.focus();
  }

  async function commit(build) {
    if (busy) return false;
    busy = true;
    submit.disabled = true;
    // Settings may have changed the list since: always build on the saved one.
    const ok = await save(build(current())).catch(() => false);
    busy = false;
    submit.disabled = false;
    if (!ok) note(t("gl_save_failed"), " error");
    return ok;
  }

  async function store() {
    const entry = { source: pair.source, target: pair.target, term: term.value.trim(), preferred: preferred.value.trim() };
    const original = editing && entries().find((e) => same(e, editing));
    const problem = glossaryProblem(current(), entry, original ?? null);
    if (problem) return note(t(problem), " error");
    const ok = await commit((all) => original ? all.map((e) => (same(e, original) ? entry : e)) : [...all, entry]);
    if (!ok || el.hidden) return;
    editing = null;
    deleting = null;
    pinned = false;
    filled = null;
    term.value = "";
    preferred.value = "";
    note(t(enabled() ? "gl_saved" : "gl_private"), " done");
    render();
    term.focus();
  }

  function line(entry) {
    const confirming = deleting && same(deleting, entry);
    const actions = confirming
      ? [h("button.btn.small", { type: "button", onclick: () => { deleting = null; render(); } }, t("cancel")),
         h("button.btn.small.danger", { type: "button", onclick: async () => {
           if (!(await commit((all) => all.filter((e) => !same(e, entry))))) return;
           if (editing && same(editing, entry)) {
             editing = null;
             pinned = false;
             term.value = "";
             preferred.value = "";
           }
           deleting = null;
           note();
           render();
         } }, t("delete"))]
      : [iconButton("edit", t("gl_edit") + " " + entry.term, () => {
           editing = entry;
           pinned = true;
           filled = null;
           deleting = null;
           term.value = entry.term;
           preferred.value = entry.preferred;
           note();
           render();
           preferred.focus();
           preferred.select();
         }),
         iconButton("trash", t("delete") + " " + entry.term, () => { deleting = entry; render(); }, ".danger")];
    return h("li.quick-gloss-line", { class: editing && same(editing, entry) ? "active" : "" },
      h("span", { dir: "auto" }, entry.term),
      h("span", { dir: "auto" }, entry.preferred),
      h("div.quick-gloss-actions", null, ...actions));
  }

  function render() {
    if (!pair) return;
    const all = entries().sort((a, b) => a.term.localeCompare(b.term));
    title.textContent = `${t("gl_title")} · ${pair.source ?? t("gl_any")} → ${pair.target} · ${all.length}/${PER_DIRECTION}`;
    submit.textContent = t(editing ? "save" : "add");
    cancel.textContent = t("cancel");
    cancel.hidden = !editing;
    list.replaceChildren(...(all.length ? all.map(line)
      : [h("li.quick-gloss-empty", null, t(pair.source ? "gl_empty" : "gl_empty_any"))]));
  }

  function labels() {
    closeBtn.title = t("dict_close");
    closeBtn.setAttribute("aria-label", closeBtn.title);
    for (const [field, key] of [[term, "gl_term"], [preferred, "gl_preferred"]]) {
      field.placeholder = t(key);
      field.setAttribute("aria-label", t(key));
    }
  }

  /** Open for a pair, with an optional selection: { source, target, term?, preferred? }. */
  function open(next) {
    pair = { source: next.source ?? null, target: next.target };
    el.hidden = false;
    editing = null;
    deleting = null;
    pinned = false;
    filled = null;
    labels();
    term.value = next.term ?? "";
    preferred.value = next.preferred ?? "";
    note();
    render();
    match();
    (term.value ? preferred : term).focus();
  }

  /** The header pickers changed the pair: the form keeps what was typed, the list follows. */
  function setPair(next) {
    if (el.hidden) return;
    const changed = (next.source ?? null) !== pair.source || next.target !== pair.target;
    pair = { source: next.source ?? null, target: next.target };
    if (!changed) return render();
    editing = null;
    deleting = null;
    pinned = false;
    filled = null;
    note();
    render();
    match();
  }

  function close() {
    el.hidden = true;
    pair = null;
    editing = null;
    deleting = null;
    pinned = false;
    filled = null;
  }

  return { el, open, close, setPair, get isOpen() { return !el.hidden; } };
}
