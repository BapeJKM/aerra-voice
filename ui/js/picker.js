// Dropdown that replaces native <select>: same look as Aerra Translator's picker, optional search,
// keyboard support (arrows, Enter, Esc, Home/End), opens upward when there is no room below.

import { h } from "./dom.js";
import { t } from "./i18n.js";

const CHEVRON = '<svg viewBox="0 0 12 12" aria-hidden="true"><path d="M3 4.5l3 3 3-3"/></svg>';
const CHECK = '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="m5 12.5 4.5 4.5L19 7.5"/></svg>';
const PIN = '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M9 4h6l-1 6 3 3H7l3-3zM12 13v7"/></svg>';
let uid = 0;

/**
 * @param {{ label: string, value: string|null, options: Option[], onChange: (v: string|null) => void, onReselect?: (v: string|null) => void,
 *           search?: boolean, width?: number, onOpen?: Function, custom?: Function, placeholder?: string, buttonLabel?: Function,
 *           pin?: { isPinned: (v: string) => boolean, locked?: (v: string) => boolean, toggle: (v: string) => void } }} cfg
 * Option: { value, label, hint?, pinnable? } or { separator: true }.
 * pin adds a pin button to every option with pinnable !== false. toggle must call setOptions with the
 * new order; the open list keeps its search, scroll and highlighted language.
 */
export function picker(cfg) {
  const id = "picker-" + ++uid;
  let options = cfg.options;
  let value = cfg.value;
  let shown = [];
  let active = -1;
  let pinning = null; // the row whose pin was just clicked keeps the highlight

  const labelEl = h("span.picker-label");
  const btn = h("button.picker-btn", {
    type: "button", "aria-haspopup": "listbox", "aria-expanded": "false", "aria-controls": id, "aria-label": cfg.label,
    onclick: () => (panel.hidden ? open() : close()),
    onkeydown: (e) => { if (["ArrowDown", "ArrowUp"].includes(e.key)) { e.preventDefault(); open(); } },
  }, labelEl);
  btn.insertAdjacentHTML("beforeend", CHEVRON);

  const list = h("ul.picker-list", { id, role: "listbox", "aria-label": cfg.label, tabindex: "-1" });
  const searchInput = cfg.search
    ? h("input.picker-search", { type: "search", placeholder: cfg.placeholder || t("history_search"), "aria-label": cfg.placeholder || t("history_search"), oninput: () => render() })
    : null;
  const panel = h("div.picker-panel", { hidden: true, onkeydown: onKey }, searchInput, list);
  if (cfg.width) panel.style.width = cfg.width + "px";
  const el = h("div.picker", null, btn, panel);

  function selectable() { return options.filter((o) => !o.separator); }

  function syncLabel() {
    const cur = selectable().find((o) => o.value === value);
    labelEl.textContent = cur ? (cfg.buttonLabel?.(cur) ?? cur.label) : "…";
    btn.title = cur ? cur.label : "";
  }

  function render(keepActive = false) {
    // A late catalog must not move the row the user reached with the keyboard.
    const previous = pinning ? { value: pinning } : keepActive ? shown[active] : null;
    const q = searchInput?.value.trim().toLocaleLowerCase() || "";
    // While searching, separators only get in the way.
    shown = q ? selectable().filter((o) => o.label.toLocaleLowerCase().includes(q) || String(o.value).toLocaleLowerCase().includes(q)) : options;
    const custom = q && cfg.custom?.(searchInput.value.trim());
    if (custom && !shown.some(o => o.value === custom.value)) shown = [...shown, custom];
    active = -1;
    list.replaceChildren(...shown.map((o, i) => {
      if (o.separator) return h("li.picker-sep", { role: "separator" });
      const li = h("li.picker-option", {
        role: "option", title: o.label === o.value ? o.label : [o.label, o.value].filter(Boolean).join(" · "), id: `${id}-${i}`, "aria-selected": String(o.value === value),
        onmousedown: (e) => e.preventDefault(),
        onclick: () => choose(o),
        onmousemove: () => setActive(i, false),
      }, h("span.picker-text", null, o.label), o.hint ? h("span.picker-hint", null, o.hint) : null);
      if (o.value === value) li.insertAdjacentHTML("beforeend", CHECK);
      if (cfg.pin && o.pinnable !== false) li.append(pinButton(o));
      return li;
    }));
    if (!shown.some((o) => !o.separator) && !panel.dataset.status) list.append(h("li.picker-empty", null, t("history_no_results")));
    const sel = shown.findIndex(o => !o.separator && (q ? o.value === searchInput.value.trim() : o.value === value));
    const keep = previous ? shown.findIndex(o => !o.separator && o.value === previous.value) : -1;
    setActive(keep >= 0 ? keep : sel >= 0 ? sel : shown.findIndex(o => !o.separator), !pinning);
  }

  /** Pins or unpins an option without choosing it. The last pinned language cannot be unpinned. */
  function pinButton(o) {
    const on = cfg.pin.isPinned(o.value);
    const locked = on && Boolean(cfg.pin.locked?.(o.value));
    const b = h("button.picker-pin" + (on ? ".on" : ""), {
      type: "button", tabindex: "-1", "aria-disabled": locked ? "true" : null,
      title: locked ? t("pin_last") : on ? t("pin_off") : t("pin_on"),
      "aria-label": `${on ? t("pin_off") : t("pin_on")}: ${o.label}`, "aria-pressed": String(on),
      onmousedown: (e) => e.preventDefault(),
      onclick: (e) => {
        e.stopPropagation(); // pinning is not choosing
        if (locked) return;
        const top = list.scrollTop;
        pinning = o.value;
        cfg.pin.toggle(o.value);
        pinning = null;
        list.scrollTop = top;
        const i = shown.findIndex((x) => !x.separator && x.value === o.value);
        if (i >= 0) setActive(i, false);
        (searchInput || list).focus({ preventScroll: true });
      },
    });
    b.innerHTML = PIN;
    return b;
  }

  function setActive(i, scroll) {
    if (i < 0) (searchInput || list).removeAttribute("aria-activedescendant");
    if (!scroll && active === i) return;
    if (active >= 0) list.children[active]?.classList.remove("active");
    active = i;
    list.children[i]?.classList.add("active");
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
    if (e.isComposing) return;
    if (e.key === "ArrowDown") { e.preventDefault(); move(1); }
    else if (e.key === "ArrowUp") { e.preventDefault(); move(-1); }
    else if (e.key === "Home") { e.preventDefault(); setActive(-1, false); move(1); }
    else if (e.key === "End") { e.preventDefault(); setActive(-1, false); active = 0; move(-1); }
    else if (e.key === "Enter") { e.preventDefault(); const o = shown[active]; if (o && !o.separator) choose(o); }
    else if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); close(); btn.focus(); }
    else if (e.key === "Tab") close();
  }

  function choose(o) {
    const changed = o.value !== value;
    value = o.value;
    syncLabel();
    close();
    btn.focus({ preventScroll:true });
    if (changed) cfg.onChange(value);
    else cfg.onReselect?.(value);
  }

  function onOutside(e) { if (!el.contains(e.target)) close(); }

  function open() {
    if (!panel.hidden) return;
    cfg.onOpen?.();
    panel.hidden = false;
    btn.setAttribute("aria-expanded", "true");
    el.classList.add("open");
    if (searchInput) searchInput.value = "";
    render();
    // Open on the side with more room, never under a sticky header, and fit the height to it.
    panel.removeAttribute("data-up");
    panel.style.maxHeight = "";
    const b = btn.getBoundingClientRect();
    panel.style.right = Math.min(0, b.right - panel.offsetWidth - 10) + "px";
    const top = document.querySelector("header")?.getBoundingClientRect().bottom ?? 0;
    const below = window.innerHeight - b.bottom - 14;
    const above = b.top - top - 14;
    const need = cfg.onOpen ? 360 : panel.getBoundingClientRect().height;
    const up = need > below && above > below;
    if (up) panel.setAttribute("data-up", "");
    panel.style.maxHeight = Math.max(160, Math.min(360, up ? above : below)) + "px";
    if (active >= 0) setActive(active, true);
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
    el, close,
    setStatus(message) {
      if (message) panel.dataset.status = message;
      else delete panel.dataset.status;
      if (!panel.hidden) render(true);
    },
    /** Replace the options (e.g. after a list loads) and optionally the value. */
    setOptions(next, nextValue = value, loaded = false) {
      if (loaded) delete panel.dataset.status;
      options = next;
      value = nextValue;
      syncLabel();
      if (!panel.hidden) render(true);
    },
  };
}
