// History: filter by action, search, grouped by day, copy, delete, clear all with an inline confirm.

import { invoke } from "../ipc.js";
import { t, getLanguage } from "../i18n.js";
import { h, icon, segmented } from "../dom.js";
import { dictationList, dayLabel, FILTERS } from "./list.js";

export function historyPage(app) {
  let groups = [];
  let revision = 0;
  const empty = h("p.empty", { hidden: true });
  const body = h("div");
  const search = h("input.input", { type: "search", placeholder: t("history_search"), "aria-label": t("history_search"), oninput: filter });
  const actions = h("div.confirm");
  let kind = "all";
  const tabs = segmented(Object.keys(FILTERS).map((value) => ({ value, label: t("filter_" + value) })), kind,
    (value) => { kind = value; filter(); }, t("filter_label"));

  async function load() {
    const request = ++revision;
    const items = await invoke("get_history", { limit: 500 });
    if (request !== revision) return;
    const lang = getLanguage();
    const byDay = new Map();
    for (const item of items) {
      const label = dayLabel(item.ts, lang);
      if (!byDay.has(label)) byDay.set(label, []);
      byDay.get(label).push(item);
    }
    groups = Array.from(byDay, ([label, entries]) => {
      const list = dictationList(app, entries, { onDelete: load, withTime: "time" });
      const el = h("div", null, h("h3.day", null, label), list);
      const rows = entries.map((item, i) => ({ node: list.children[i], item, text: (item.text + " " + (item.source_text || "")).toLowerCase() }));
      return { el, rows };
    });
    empty.textContent = t(items.length ? "history_no_results" : "history_empty");
    body.replaceChildren(...groups.map((group) => group.el), empty);
    filter();
  }

  function filter() {
    const query = search.value.trim().toLowerCase();
    let any = false;
    for (const { el, rows } of groups) {
      let visible = false;
      for (const { node, item, text } of rows) {
        const match = text.includes(query) && FILTERS[kind](item);
        if (node.hidden === match) node.hidden = !match;
        visible ||= match;
      }
      el.hidden = !visible;
      any ||= visible;
    }
    empty.hidden = any;
    renderActions();
  }

  function renderActions(confirming = false) {
    if (!groups.length) { actions.replaceChildren(); return; }
    actions.replaceChildren(...(confirming
      ? [
          h("span", null, t("history_clear_confirm")),
          h("button.btn.small", { type: "button", onclick: () => renderActions(false) }, t("cancel")),
          h("button.btn.small.danger", { type: "button", onclick: async () => {
            try { await invoke("clear_history"); } catch (e) { app.toastError(e); }
            load();
          } }, t("delete")),
        ]
      : [h("button.btn.small", { type: "button", onclick: () => renderActions(true) }, t("history_clear"))]));
  }

  load();
  const off = app.on((kind) => { if (kind === "dictation") load(); });

  const el = h("div.page", null,
    h("div.page-head", null,
      h("h1", null, t("history_title")),
      h("div.search", null, icon("search"), search)),
    h("div.filter-row", null, tabs),
    h("section.box", null, body),
    actions);

  return { el, dispose() { revision++; off(); } };
}
