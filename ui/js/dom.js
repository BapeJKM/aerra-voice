// Tiny DOM builder. User text always goes in as text nodes, never as HTML.

import { icons } from "./icons.js";

/**
 * h("button.btn.primary", { onclick, type: "button" }, "Save")
 * @param {string} tag tag with optional .classes
 * @param {object|null} [props] attributes, on* handlers, dataset via data-*
 * @param {...any} children strings, nodes, arrays, false/null skipped
 */
export function h(tag, props, ...children) {
  const [name, ...classes] = tag.split(".");
  const el = document.createElement(name || "div");
  if (classes.length) el.className = classes.join(" ");
  for (const [k, v] of Object.entries(props || {})) {
    if (v === undefined || v === null || v === false) continue;
    if (k.startsWith("on") && typeof v === "function") el.addEventListener(k.slice(2), v);
    else if (k === "class") el.className += (el.className ? " " : "") + v;
    else if (k === "value" || k === "checked" || k === "disabled" || k === "selected") el[k] = v;
    else el.setAttribute(k, v === true ? "" : String(v));
  }
  append(el, children);
  return el;
}

function append(el, children) {
  for (const c of children) {
    if (c === null || c === undefined || c === false) continue;
    if (Array.isArray(c)) append(el, c);
    else el.append(c instanceof Node ? c : document.createTextNode(String(c)));
  }
}

/** Trusted static icon markup from icons.js. */
const iconTemplates = new Map();
export function icon(name) {
  if (!iconTemplates.has(name)) {
    const span = document.createElement("span");
    span.innerHTML = icons[name];
    iconTemplates.set(name, span.firstElementChild);
  }
  return /** @type {SVGElement} */ (iconTemplates.get(name)?.cloneNode(true));
}

export function iconButton(name, label, onclick, extra = "") {
  return h("button.icon-btn" + extra, { type: "button", "aria-label": label, title: label, onclick }, icon(name));
}

export function switchInput(checked, onchange, label) {
  return h("label.switch", null,
    h("input", { type: "checkbox", checked, "aria-label": label, onchange: (e) => onchange(e.target.checked) }),
    h("span.track"));
}

/** Segmented radio group. options: [{ value, label }] */
export function segmented(options, current, onchange, label) {
  const group = h("div.segmented", { role: "radiogroup", "aria-label": label });
  // data-value is a string; compare as strings so numeric options (minutes) stay selectable.
  const mark = (value) => {
    for (const b of group.children) b.setAttribute("aria-checked", String(b.dataset.value === String(value)));
  };
  let selected = current;
  for (const o of options) {
    group.append(h("button", {
      type: "button",
      role: "radio",
      "data-value": String(o.value),
      onclick: async () => {
        if (o.value === selected) return;
        const before = selected;
        selected = o.value;
        mark(selected);
        // A rejected update (app.update resolves null) puts the previous choice back.
        const result = await onchange(o.value);
        if ((result === null || result === false) && selected === o.value) {
          selected = before;
          mark(selected);
        }
      },
    }, o.label));
  }
  group.syncValue = value => {
    selected = value;
    mark(value);
  };
  mark(selected);
  return group;
}

/** Key caps for a combo label like "Right Ctrl + Space". */
export function keycaps(label) {
  const parts = label.split(" + ");
  const wrap = h("span.keys");
  parts.forEach((p, i) => {
    if (i) wrap.append(h("span.plus", { "aria-hidden": "true" }, "+"));
    wrap.append(h("kbd", null, p));
  });
  return wrap;
}

export function keyHint(text, label) {
  const [before, after] = text.split("{key}");
  return [before, keycaps(label), after];
}

export function formatBytes(n, lang) {
  const gb = n / 1024 ** 3;
  const fmt = (v, unit) => `${v.toLocaleString(lang, { maximumFractionDigits: 1 })} ${unit}`;
  return gb >= 1 ? fmt(gb, lang === "en" ? "GB" : "ГБ") : fmt(n / 1024 ** 2, lang === "en" ? "MB" : "МБ");
}
