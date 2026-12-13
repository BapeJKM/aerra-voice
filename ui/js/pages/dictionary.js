// Dictionary (exact spellings) and snippets (spoken phrase -> inserted text). Both live in settings.

import { t } from "../i18n.js";
import { h, iconButton } from "../dom.js";

export function dictionaryPage(app) {
  const chips = h("div.chips");
  const snips = h("div");

  const termInput = h("input.input", { placeholder: t("dict_placeholder"), "aria-label": t("dict_placeholder"), maxlength: 80 });
  const termForm = h("form.add-row", {
    onsubmit: async (e) => {
      e.preventDefault();
      const term = termInput.value.trim();
      const list = app.settings.dictionary;
      if (!term || list.some((x) => x.toLowerCase() === term.toLowerCase())) { termInput.select(); return; }
      const saved = await app.update((cur) => ({ dictionary: [...cur.dictionary.filter((x) => x.toLowerCase() !== term.toLowerCase()), term] }));
      if (!saved) return;
      termInput.value = "";
      renderTerms();
    },
  }, termInput, h("button.btn", { type: "submit" }, t("add")));

  const trigger = h("input.input", { placeholder: t("snip_trigger"), "aria-label": t("snip_trigger"), maxlength: 60, required: true });
  const text = h("textarea.input", { placeholder: t("snip_text"), "aria-label": t("snip_text"), rows: 2, maxlength: 2000, required: true });
  const snipForm = h("form.snip-form", {
    onsubmit: async (e) => {
      e.preventDefault();
      const tr = trigger.value.trim();
      const tx = text.value.trim();
      if (!tr || !tx) return;
      const saved = await app.update((cur) => ({
        snippets: [...cur.snippets.filter((s) => s.trigger.toLowerCase() !== tr.toLowerCase()), { trigger: tr, text: tx }],
      }));
      if (!saved) return;
      trigger.value = "";
      text.value = "";
      renderSnips();
    },
  }, trigger, text, h("button.btn", { type: "submit" }, t("add")));

  function renderTerms() {
    const list = app.settings.dictionary;
    chips.replaceChildren(...(list.length
      ? list.map((term) => h("span.chip", null, term,
          iconButton("x", t("delete") + " " + term, async () => {
            await app.update((cur) => ({ dictionary: cur.dictionary.filter((x) => x !== term) }));
            renderTerms();
          })))
      : [h("p.hint", null, t("dict_empty"))]));
  }

  function renderSnips() {
    const list = app.settings.snippets;
    snips.replaceChildren(list.length
      ? h("ul.snips", null, list.map((s) => h("li.snip", null,
          h("span.snip-trigger", null, s.trigger),
          h("span.snip-text", null, s.text),
          iconButton("trash", t("delete"), async () => {
            await app.update((cur) => ({ snippets: cur.snippets.filter((x) => x.trigger !== s.trigger) }));
            renderSnips();
          }, ".danger"))))
      : h("p.hint.spaced", null, t("snip_empty")));
  }

  renderTerms();
  renderSnips();

  const el = h("div.page", null,
    h("div.page-head", null, h("h1", null, t("nav_dictionary"))),
    h("div.split", null,
      h("section.box.panel", null,
        h("div.panel-head", null, h("h2", null, t("dict_title")), h("p.hint", null, t("dict_hint"))),
        termForm, chips),
      h("section.box.panel", null,
        h("div.panel-head", null, h("h2", null, t("snip_title")), h("p.hint", null, t("snip_hint"))),
        snipForm, snips)));

  return { el };
}
