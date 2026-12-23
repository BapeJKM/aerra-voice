import { h, icon, iconButton } from "./dom.js";
import { invoke } from "./ipc.js";
import { t, errorText } from "./i18n.js";

export function translationHistory({ snapshot, restore, beforeOpen }) {
  const back = iconButton("arrow", "", () => move(1), ".previous");
  const next = iconButton("arrow", "", () => move(-1), ".next");
  const open = iconButton("history", "", show, ".saved");
  const close = h("button.key.back", { type:"button", onclick:() => panel.close() }, icon("arrow"));
  const heading = h("h2.quick-page-title", { id:"history-heading" });
  const search = h("input", { type:"search", oninput:() => { failed = false; draw(); list.scrollTop = 0; } });
  const list = h("div.quick-history-list");
  const panel = h("dialog.quick-history", { "aria-labelledby":"history-heading" },
    h("div.quick-page-head", null, close, heading, h("label.quick-search", null, icon("search"), search)), list);
  document.body.append(panel);
  const el = h("div.quick-nav", null, back, next, open);
  let failed = false; // after an error only the user asks again
  let rows = [], draft, more = true, busy = false, blocked = false, generation = 0;
  let current = null;
  const index = () => current ? rows.findIndex(row => row.id === current) : -1;
  function sync() {
    const i = index();
    back.disabled = blocked || busy || (!more && i + 1 >= rows.length);
    next.disabled = blocked || busy || (i <= 0 && !(i === 0 && draft));
    open.disabled = blocked;
  }
  function label(disabled) {
    blocked = disabled;
    heading.textContent = t("nav_history");
    search.placeholder = t("history_search");
    search.setAttribute("aria-label", search.placeholder);
    for (const [button, key] of [[back,"quick_previous"],[next,"quick_next"],[open,"quick_history"],[close,"cc_back"]]) {
      button.title = t(key);
      button.setAttribute("aria-label", button.title);
    }
    sync();
  }
  function draw() {
    if (!panel.open) return;
    const top = list.scrollTop;
    const dates = new Intl.DateTimeFormat(document.documentElement.lang || undefined,
      { month:"short", day:"numeric", hour:"2-digit", minute:"2-digit" });
    const query = search.value.trim().toLocaleLowerCase();
    const found = query ? rows.filter(item => (item.source_text + "\n" + item.text).toLocaleLowerCase().includes(query)) : rows;
    list.replaceChildren(...found.map(item => {
      const pair = [item.detected, item.target].filter(Boolean).join(" → ");
      const date = dates.format(item.ts * 1000);
      return h("button.quick-entry", { type:"button", disabled:busy, "aria-current":item.id === current ? "true" : null,
        onclick:() => visit(item) },
        h("b", {dir:"auto"}, item.text), h("time", null, date),
        h("span", {dir:"auto"}, item.source_text), h("small", null, pair));
    }));
    if (busy) list.append(h("p", null, t("alt_loading")));
    else if (more) list.append(h("button.btn", { type:"button", onclick:load }, t("history_more")));
    else if (!found.length) list.append(h("p", null, t(rows.length ? "history_no_results" : "quick_history_empty")));
    list.scrollTop = top;
    // A search looks through the whole history, a page at a time.
    if (query && more && !busy && !failed && found.length < 12) load();
  }
  async function load() {
    if (busy || !more) return;
    const token = generation;
    busy = true;
    failed = false;
    sync();
    draw();
    try {
      // Reopening a saved result can start anywhere in history. Read one extra
      // row so the last page never offers an empty Previous step.
      const seeking = current && index() < 0;
      do {
        const batch = await invoke("get_history", { limit:31, offset:rows.length });
        if (token !== generation) return;
        rows.push(...batch.slice(0, 30));
        more = batch.length > 30;
      } while (more && current && (index() < 0 || index() === rows.length - 1));
      if (current && index() < 0) current = null;
      busy = false;
      sync();
      draw();
      if (seeking && panel.open) reveal();
    } catch (e) {
      if (token !== generation) return;
      busy = false;
      failed = true;
      sync();
      draw();
      if (panel.open) list.prepend(h("p", null, errorText(e)));
    }
  }
  function visit(item) {
    if (blocked || busy) return;
    if (!current) {
      const saved = snapshot();
      if (saved.source_text || saved.text) draft = saved;
    }
    current = item.id;
    if (!current) draft = null;
    if (panel.open) panel.close();
    restore(item);
    sync();
    if (more && index() === rows.length - 1) load();
  }
  function move(delta) {
    const i = index();
    const item = rows[i + delta] || (delta < 0 && i === 0 ? draft : null);
    if (item) visit(item);
    else if (more) load();
  }
  function show() {
    beforeOpen();
    search.value = "";
    panel.showModal();
    draw();
    if (!rows.length && more) load();
    reveal();
  }
  function reveal() {
    list.querySelector('[aria-current]')?.scrollIntoView({block:"nearest"});
  }
  function refresh(id) {
    generation++;
    current = id;
    rows = [];
    draft = null;
    more = true;
    busy = false;
    load();
  }
  /** Whether a step back (1) or forward (-1) leads anywhere. */
  const can = (delta) => !(delta > 0 ? back : next).disabled;
  return { el, label, refresh, panel, can, move(delta) { if (can(delta)) move(delta); },
    invalidate() {
      generation++;
      list.replaceChildren();
      rows = [];
      busy = false;
      more = true;
      if (panel.open) load();
      else sync();
    },
    edit() { current = null; draft = null; sync(); },
    hide() {
      generation++;
      if (panel.open) panel.close();
      list.replaceChildren();
      rows = [];
      const unsent = draft;
      draft = null;
      current = null;
      if (unsent) restore(unsent);
    },
  };
}
