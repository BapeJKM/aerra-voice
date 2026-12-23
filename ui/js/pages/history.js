// History: filter by action, search, grouped by day, copy, delete, clear all with an inline confirm.

import { selectionIn, studyPanel } from "../captions/study.js";
import { picker } from "../picker.js";
import { invoke } from "../ipc.js";
import { t, getLanguage } from "../i18n.js";
import { h, icon, segmented } from "../dom.js";
import { sound } from "../sound.js";
import { dictationList, dayLabel, FILTERS } from "./list.js";

export function historyPage(app) {
  // Search all loaded text, but create controls only as rows approach the viewport.
  const batchSize = 32;
  let records = [], matches = [], rendered = 0, lastDay, lastList;
  const more = h("button.btn.small", { type:"button", hidden:true, onclick: () => {
    if (rendered < matches.length) return appendBatch();
    count += 500;
    load(true);
  } }, t("history_more"));
  const observer = new IntersectionObserver(entries => {
    if (entries.some(e => e.isIntersecting) && more.isConnected && rendered < matches.length) appendBatch();
    // The margin counts only for the element that scrolls: the body under the frame drawn by the page.
  }, { root: document.documentElement.classList.contains("framed") ? document.body : null, rootMargin: "600px 0px" });
  let hasMore = false;
  let count = 500;
  const options = ["day", "week", "month", "forever"].map(value => ({ value, label: t("keep_" + value) }));
  const current = () => app.settings.translation_retention || "forever";
  const confirm = h("div.confirm");
  const keep = picker({
    label: t("keep_translations"), value: current(), options, width: 180,
    onChange(value) {
      confirm.replaceChildren();
      const save = async () => {
        confirm.replaceChildren();
        await app.update({ translation_retention: value });
        keep.setOptions(options, current());
        load();
      };
      if (options.findIndex(o => o.value === value) >= options.findIndex(o => o.value === current())) return save();
      const cancel = () => { confirm.replaceChildren(); keep.setOptions(options, current()); };
      confirm.replaceChildren(h("span", null, t("keep_confirm", { v: t("keep_" + value) })),
        h("button.btn.small", { type: "button", onclick: cancel }, t("cancel")),
        h("button.btn.small.danger", { type: "button", onclick: save }, t("delete")));
    },
  });
  let revision = 0;
  const empty = h("p.empty", { hidden: true });
  const body = h("div");
  const search = h("input.input", { type: "search", placeholder: t("history_search"), "aria-label": t("history_search"), oninput: () => filter() });
  const actions = h("div.confirm");
  let kind = "all";
  const tabs = segmented(Object.keys(FILTERS).map((value) => ({ value, label: t("filter_" + value) })), kind,
    (value) => { kind = value; filter(); }, t("filter_label"));

  async function load(extend = false) {
    const request = ++revision;
    let items;
    try { items = await invoke("get_history", { limit: count + 1 }); }
    catch (e) { app.toastError(e); return; }
    if (request !== revision) return;
    hasMore = items.length > count;
    if (hasMore) items.pop();
    // A concurrent edit can change the page boundary. Only append when the
    // previous page is still the exact prefix of the refreshed data.
    const append = extend && items.length >= records.length &&
      records.every(({item}, i) => item.id === items[i].id && item.text === items[i].text &&
        item.ts === items[i].ts && item.source_text === items[i].source_text);
    records = items.map(item => ({
      item, text: (item.text + " " + (item.source_text || "")).toLowerCase(),
    }));
    empty.textContent = t(items.length ? "history_no_results" : "history_empty");
    filter(Math.max(batchSize, rendered), append);
  }

  function appendBatch(limit = batchSize) {
    observer.disconnect();
    const end = Math.min(matches.length, rendered + limit);
    const lang = getLanguage();
    while (rendered < end) {
      const first = rendered;
      const day = new Date(matches[first].ts * 1000).setHours(0, 0, 0, 0);
      do { rendered++; } while (rendered < end &&
        new Date(matches[rendered].ts * 1000).setHours(0, 0, 0, 0) === day);
      const list = dictationList(app, matches.slice(first, rendered), { onDelete: load, withTime: "time" });
      if (lastDay === day) lastList.append(...Array.from(list.children));
      else {
        lastDay = day;
        lastList = list;
        body.append(h("div", null, h("h3.day", null, dayLabel(matches[first].ts, lang)), list));
      }
    }
    more.hidden = !hasMore && rendered >= matches.length;
    highlight();
    if (rendered < matches.length) observer.observe(more);
  }

  // Mark what was searched for in the rows on the page.
  function highlight() {
    if (!window.CSS?.highlights) return;
    CSS.highlights.delete("matches");
    const needle = search.value.trim().toLowerCase();
    if (!needle) return;
    const marks = new Highlight();
    for (const node of [...body.querySelectorAll(".item-text,.item-source")].map(el => el.firstChild)) {
      const text = node?.data?.toLowerCase();
      // Lowercase can be longer in some languages. Skip those rows instead of marking a wrong place.
      if (!text || text.length !== node.data.length) continue;
      for (let at = text.indexOf(needle); at >= 0; at = text.indexOf(needle, at + needle.length)) {
        const range = new Range();
        range.setStart(node, at);
        range.setEnd(node, at + needle.length);
        marks.add(range);
      }
    }
    CSS.highlights.set("matches", marks);
  }

  function filter(limit = batchSize, append = false) {
    const query = search.value.trim().toLowerCase();
    matches = records.filter(({item, text}) => text.includes(query) && FILTERS[kind](item)).map(r => r.item);
    if (append) {
      appendBatch();
      renderActions();
      return;
    }
    rendered = 0;
    lastDay = lastList = null;
    body.replaceChildren(empty);
    empty.hidden = matches.length > 0;
    appendBatch(limit);
    renderActions();
  }

  function renderActions(confirming = false) {
    if (!records.length) { actions.replaceChildren(); return; }
    actions.replaceChildren(...(confirming
      ? [
          h("span", null, t("history_clear_confirm")),
          h("button.btn.small", { type: "button", onclick: () => renderActions(false) }, t("cancel")),
          h("button.btn.small.danger", { type: "button", onclick: async () => {
            try { await invoke("clear_history"); sound.play("discard"); } catch (e) { app.toastError(e); }
            load();
          } }, t("delete")),
        ]
      : [h("button.btn.small", { type: "button", onclick: () => renderActions(true) }, icon("trash"), t("history_clear"))]));
  }

  load();
  const off = app.on((kind) => { if (kind === "dictation" || kind === "history_expired") load(); });

  const el = h("div.page.history", null,
    h("div.page-head", null, h("h1", null, t("history_title"))),
    h("div.history-tools", null,
      h("div.search", null, icon("search"), search),
      h("div.history-policy", null, h("span", null, t("keep_translations")), keep.el),
      actions),
    confirm,
    h("div.filter-row.history-filters", null, tabs),
    body, more);

  let study;
  function closeStudy() {
    study?.dispose();
    study?.el.remove();
    study = null;
  }
  function select(event) {
    if (!event.target.closest(".item-text,.item-source") && event.type==="mouseup") return;
    if (event.target.closest(".cc-study,.item-actions")) return;
    if (navigator.platform.startsWith("Mac")) return;
    const row = getSelection()?.anchorNode?.parentElement?.closest(".item-text,.item-source");
    if (!row || !body.contains(row)) return;
    const picked = selectionIn(row);
    if (!picked) return;
    closeStudy();
    study = studyPanel(closeStudy);
    row.closest(".item").append(study.el);
    study.select(picked);
    study.el.scrollIntoView({block:"nearest"});
  }
  body.addEventListener("mouseup",select);
  body.addEventListener("keyup",select);
  const removed = new MutationObserver(() => { if (study && !study.el.isConnected) closeStudy(); });
  removed.observe(body,{childList:true,subtree:true});
  return { el, dispose() { window.CSS?.highlights?.delete("matches"); removed.disconnect(); closeStudy(); revision++; observer.disconnect(); off(); } };
}
