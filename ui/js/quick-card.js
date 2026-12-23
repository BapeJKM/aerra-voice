// The card of a word or a phrase in the Translate window: its meaning, other ways to say it, dictionary, glossary.
// The same gesture as on the TV of the Subtitles page: a click on a word opens it.

import { h, icon, iconButton } from "./dom.js";
import { t, errorText } from "./i18n.js";

/** Where characters start..end of a text field are drawn. A field does not tell, so a hidden copy of it is measured. */
export function textRect(field, start, end) {
  const css = getComputedStyle(field), box = field.getBoundingClientRect();
  const ghost = h("div", { "aria-hidden": "true" });
  for (const k of ["paddingTop", "paddingRight", "paddingBottom", "paddingLeft", "fontFamily", "fontSize", "fontWeight", "letterSpacing", "lineHeight"]) ghost.style[k] = css[k];
  Object.assign(ghost.style, { position: "fixed", visibility: "hidden", boxSizing: "border-box", whiteSpace: "pre-wrap", overflowWrap: "anywhere",
    left: box.left + "px", top: box.top - field.scrollTop + "px", width: field.clientWidth + "px" });
  const mark = h("span", null, field.value.slice(start, end));
  ghost.append(field.value.slice(0, start), mark, field.value.slice(end));
  document.body.append(ghost);
  // The first line of the selection: a phrase over two lines would give a box over the whole text.
  const rect = mark.getClientRects()[0] ?? mark.getBoundingClientRect();
  ghost.remove();
  return rect;
}

/**
 * @param {{ host: HTMLElement, term: string, rect: DOMRect, meaning?: Promise<string>, listen: (button: HTMLElement) => void,
 *           options?: () => Promise<string[]>, choose: (value: string) => void, dictionary?: () => void, glossary?: () => void,
 *           onClose: (focused: boolean) => void }} cfg `focused`: the card had the keyboard. Actions that do not fit the selection are left out.
 */
export function wordCard({ host, term, rect, meaning, listen, options, choose, dictionary, glossary, onClose }) {
  const note = h("span", { dir: "auto" });
  const speak = iconButton("speaker", t("quick_listen"), () => listen(speak));
  const list = h("div.quick-card-options", { hidden: true, role: "group", "aria-label": t("alt_options"), "aria-live": "polite" });
  let asked = false;
  const more = options && h("button.key", { type: "button", "aria-expanded": "false", onclick: async () => {
    list.hidden = !list.hidden;
    more.setAttribute("aria-expanded", String(!list.hidden));
    place();
    if (asked || list.hidden) return;
    asked = true;
    list.replaceChildren(h("p", null, t("alt_loading")));
    try {
      const values = await options();
      if (!el.isConnected) return;
      list.replaceChildren(...(values.length ? values.map((value) => h("button", { type: "button", dir: "auto", onclick: () => choose(value) }, value))
        : [h("p", null, t("alt_empty"))]));
    } catch (e) {
      asked = false; // the next press may try again
      list.replaceChildren(h("p", null, errorText(e)));
    }
    place();
  } }, t("alt_options"));
  const el = h("div.quick-card", { role: "dialog", "aria-label": term },
    h("header", null, h("div", null, h("strong", { dir: "auto" }, term), note), speak, iconButton("x", t("cc_close"), () => close())),
    (more || dictionary || glossary) && h("div.quick-card-actions", null, more,
      dictionary && h("button.key", { type: "button", onclick: dictionary }, icon("book"), t("dict_title")),
      glossary && h("button.key", { type: "button", onclick: glossary }, t("quick_to_gloss"))),
    list);
  function place() {
    const box = host.getBoundingClientRect(), w = el.offsetWidth, tall = el.offsetHeight;
    const above = rect.top - tall - 7, below = rect.bottom + 7;
    el.style.left = Math.max(box.left + 9, Math.min(rect.left + rect.width / 2 - w / 2, box.right - w - 9)) + "px";
    el.style.top = (above >= box.top + 6 ? above : Math.max(box.top + 6, Math.min(below, box.bottom - tall - 8))) + "px";
  }
  function close() {
    if (!el.isConnected) return;
    const focused = el.contains(document.activeElement);
    el.remove();
    onClose(focused);
  }
  // The field keeps the focus, so the word in it stays marked while the card is used with the mouse.
  el.addEventListener("mousedown", (e) => e.preventDefault());
  host.append(el);
  place();
  meaning?.then((text) => { if (el.isConnected && text) { note.textContent = text; place(); } }, () => {});
  return { el, close };
}
