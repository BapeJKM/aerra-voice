// Dropdown that replaces native <select>: same look as Aerra Translator's picker, optional search,
// keyboard support (arrows, Enter, Esc, Home/End), opens upward when there is no room below.

import { h } from "./dom.js";
import { t } from "./i18n.js";

const CHEVRON = '<svg viewBox="0 0 12 12" aria-hidden="true"><path d="M3 4.5l3 3 3-3"/></svg>';
const CHECK = '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="m5 12.5 4.5 4.5L19 7.5"/></svg>';
let uid = 0;

/**
 * @param {{ label: string, value: string|null, options: Option[], onChange: (v: string|null) => void,
 *           search?: boolean, width?: number }} cfg
 * Option: { value, label, hint? } or { separator: true }.
 */
export function picker(cfg) {
  const id = "picker-" + ++uid;
  let options = cfg.options;
  let value = cfg.value;
  let shown = [];
  let active = -1;

  const labelEl = h("span.picker-label");
  const btn = h("button.picker-btn", {
    type: "button", "aria-haspopup": "listbox", "aria-expanded": "false", "aria-controls": id, "aria-label": cfg.label,
    onclick: () => (panel.hidden ? open() : close()),
    onkeydown: (e) => { if (["ArrowDown", "ArrowUp"].includes(e.key)) { e.preventDefault(); open(); } },
  }, labelEl);
  btn.insertAdjacentHTML("beforeend", CHEVRON);

  const list = h("ul.picker-list", { id, role: "listbox", "aria-label": cfg.label, tabindex: "-1" });
  const searchInput = cfg.search
    ? h("input.picker-search", { type: "search", placeholder: t("history_search"), "aria-label": t("history_search"), oninput: render })
    : null;
  const panel = h("div.picker-panel", { hidden: true, onkeydown: onKey }, searchInput, list);
  if (cfg.width) panel.style.width = cfg.width + "px";
  const el = h("div.picker", null, btn, panel);

  function selectable() { return options.filter((o) => !o.separator); }

  function syncLabel() {
    const cur = selectable().find((o) => o.value === value);
    labelEl.textContent = cur ? cur.label : "…";
  }

  function render() {
    const q = searchInput?.value.trim().toLocaleLowerCase() || "";
    // While searching, separators only get in the way.
    shown = q ? selectable().filter((o) => o.label.toLocaleLowerCase().includes(q) || String(o.value).toLocaleLowerCase().includes(q)) : options;
    list.replaceChildren(...shown.map((o, i) => {
      if (o.separator) return h("li.picker-sep", { role: "separator" });
      const li = h("li.picker-option", {
        role: "option", id: `${id}-${i}`, "aria-selected": String(o.value === value),
        onmousedown: (e) => e.preventDefault(),
        onclick: () => choose(o),
        onmousemove: () => setActive(i, false),
      }, h("span.picker-text", null, o.label), o.hint ? h("span.picker-hint", null, o.hint) : null);
      if (o.value === value) li.insertAdjacentHTML("beforeend", CHECK);
      return li;
    }));
    if (!shown.some((o) => !o.separator)) list.append(h("li.picker-empty", null, t("history_no_results")));
    const sel = shown.findIndex((o) => !o.separator && o.value === value);
    setActive(sel >= 0 && !q ? sel : shown.findIndex((o) => !o.separator), true);
  }

  function setActive(i, scroll) {
    active = i;
    [...list.children].forEach((li, j) => li.classList.toggle("active", j === i));
    const li = list.children[i];
    if (li) {
      (searchInput || list).setAttribute("aria-activedescendant", li.id);
      // Scroll the list only: scrollIntoView would also scroll the page under the sticky header.
      if (scroll) {
        if (li.offsetTop < list.scrollTop) list.scrollTop = li.offsetTop - 6;
        else if (li.offsetTop + li.offsetHeight > list.scrollTop + list.clientHeight) list.scrollTop = li.offsetTop + li.offsetHeight - list.clientHeight + 6;
      }
    }
  }

  function move(step) {
    let i = active;
    for (let n = 0; n < shown.length; n++) {
      i = (i + step + shown.length) % shown.length;
      if (!shown[i].separator) { setActive(i, true); return; }
    }
  }

  function onKey(e) {
    if (e.key === "ArrowDown") { e.preventDefault(); move(1); }
    else if (e.key === "ArrowUp") { e.preventDefault(); move(-1); }
    else if (e.key === "Home") { e.preventDefault(); active = -1; move(1); }
    else if (e.key === "End") { e.preventDefault(); active = 0; move(-1); }
    else if (e.key === "Enter") { e.preventDefault(); const o = shown[active]; if (o && !o.separator) choose(o); }
    else if (e.key === "Escape") { e.preventDefault(); close(); btn.focus(); }
    else if (e.key === "Tab") close();
  }

  function choose(o) {
    const changed = o.value !== value;
    value = o.value;
    syncLabel();
    close();
    btn.focus();
    if (changed) cfg.onChange(value);
  }

  function onOutside(e) { if (!el.contains(e.target)) close(); }

  function open() {
    if (!panel.hidden) return;
    panel.hidden = false;
    btn.setAttribute("aria-expanded", "true");
    el.classList.add("open");
    if (searchInput) searchInput.value = "";
    render();
    // Open on the side with more room, never under a sticky header, and fit the height to it.
    panel.removeAttribute("data-up");
    panel.style.maxHeight = "";
    const b = btn.getBoundingClientRect();
    const top = document.querySelector("header")?.getBoundingClientRect().bottom ?? 0;
    const below = window.innerHeight - b.bottom - 14;
    const above = b.top - top - 14;
    const need = panel.getBoundingClientRect().height;
    const up = need > below && above > below;
    if (up) panel.setAttribute("data-up", "");
    panel.style.maxHeight = Math.max(160, Math.min(360, up ? above : below)) + "px";
    (searchInput || list).focus({ preventScroll: true });
    document.addEventListener("mousedown", onOutside, true);
  }

  function close() {
    if (panel.hidden) return;
    panel.hidden = true;
    btn.setAttribute("aria-expanded", "false");
    el.classList.remove("open");
    document.removeEventListener("mousedown", onOutside, true);
  }

  syncLabel();
  return {
    el,
    /** Replace the options (e.g. after a list loads) and optionally the value. */
    setOptions(next, nextValue = value) {
      options = next;
      value = nextValue;
      syncLabel();
      if (!panel.hidden) render();
    },
  };
}
