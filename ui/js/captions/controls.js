import { t } from "../i18n.js";
import { h, icon, segmented } from "../dom.js";

const paths = {
  center: 'M12 2v5m0 10v5M2 12h5m10 0h5M4 8V5q0-1 1-1h3m8 0h3q1 0 1 1v3m0 8v3q0 1-1 1h-3m-8 0H5q-1 0-1-1v-3M10 10h4v4h-4z',
  hide: 'M3 3l18 18M10 5q7-1 12 7l-3 4M6 6Q3 9 2 12q6 10 15 6M10 10a3 3 0 0 0 4 4',
  apps: 'M3 3h7v7H3zM14 3h7v7h-7zM3 14h7v7H3zM14 14h7v7h-7z',
  tab: 'M3 5h7l2 3h9v12H3zM3 11h18',
  monitor: 'M3 4h18v13H3zM9 21h6m-3-4v4',
  phones: 'M3 15v-3a9 9 0 0 1 18 0v3M3 13h4v7H5a2 2 0 0 1-2-2zM21 13h-4v7h2a2 2 0 0 0 2-2z',
  muted: 'M11 5 6 9H3v6h3l5 4zM16 9l6 6m0-6-6 6',
  play: 'M7 4v16l13-8z', pause: 'M8 5v14m8-14v14',
  captions: 'M4 4h16q2 0 2 2v12q0 2-2 2H4q-2 0-2-2V6q0-2 2-2ZM6 11h3m4 0h5M6 15h7m3 0h2',
  grip: 'M5 10h14m-14 4h14', back: 'M14 6l-6 6 6 6',
  info: 'M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0ZM12 11v5m0-9v.2',
};
export function glyph(name) {
  if (!paths[name]) return icon(name);
  const el = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  el.setAttribute("viewBox", "0 0 24 24");
  el.setAttribute("aria-hidden", "true");
  const path = document.createElementNS(el.namespaceURI, "path");
  path.setAttribute("d", paths[name]);
  el.append(path);
  return el;
}

export const button = (classes, name, label, action, compact = false) =>
  h("button." + classes, { type:"button", "aria-label":label, title: compact ? label : null, onclick:action },
    name && glyph(name), compact ? null : label);

const defaults = { outline: 0, stroke: "#000000", weight: 600, color: "#ffffff", bg: "#08121e", opacity: 82 };
// Until the user sets them, size and width follow the screen: text about 1/30 of its height and
// lines of roughly 45 letters, at most 72% of its width.
function fitted(kind, { w, h }) {
  const full = Math.max(18, Math.min(50, Math.round(h / 30)));
  const size = kind === "translation" ? Math.max(16, Math.round(full * .86)) : full;
  return { size, width: Math.max(360, Math.min(1400, Math.round(Math.min(full * 27, w * .72) / 20) * 20)) };
}
const screenArea = () => ({ w: screen.availWidth, h: screen.availHeight });
const key = "av.subtitleStyle.v2";
const bounds = { outline:[0,3], size:[16,50], weight:[400,750], opacity:[0,100], width:[360,1400] };
const sized = ["size", "width"];
function validate(saved, base) {
  const style = { ...base };
  for (const [k,v] of Object.entries(saved || {})) {
    if (Object.hasOwn(bounds,k) && Number.isFinite(v) && v >= bounds[k][0] && v <= bounds[k][1]) style[k] = v;
    if (["bg","color","stroke"].includes(k) && typeof v === "string" && /^#[a-f0-9]{6}$/i.test(v)) style[k] = v;
  }
  return style;
}
// What the user set by hand. Before 2026-12-21 every save stored the old fixed values too.
function chosen(saved, old) {
  if (!saved) return [];
  if (Array.isArray(saved.fixed)) return sized.filter(k => saved.fixed.includes(k));
  return sized.filter(k => Number.isFinite(saved[k]) && !old[k].includes(saved[k]));
}
export function readStyle(area = screenArea()) {
  let saved, old;
  try {
    saved = JSON.parse(localStorage.getItem(key));
    old = JSON.parse(localStorage.getItem("av.subtitleStyle.v1"));
  } catch { /* Storage is optional. */ }
  const first = saved?.original ?? old;
  const build = (kind, values, base, legacy) => {
    const fixed = chosen(values, legacy);
    const style = { ...validate(values, base), fixed };
    const auto = fitted(kind, area);
    for (const k of sized) if (!fixed.includes(k)) style[k] = base[k] ?? auto[k];
    return style;
  };
  const original = build("original", first, defaults, { size: [24], width: [680] });
  // A translation without its own values follows the size and width chosen for the original.
  const base = { ...original, size: undefined, width: undefined };
  if (original.fixed.includes("size")) base.size = Math.max(16, Math.round(original.size * .86));
  if (original.fixed.includes("width")) base.width = original.width;
  const translation = build("translation", saved?.translation, base,
    { size: [21, Math.max(16, Math.round((first?.size ?? 24) * .86))], width: [680, first?.width] });
  const point = p => [p?.x, p?.y].every(n => Number.isFinite(n) && n >= 0 && n <= 1) ? p : null;
  return { original, translation, above: saved?.above === true,
    positions: { original: point(saved?.positions?.original), translation: point(saved?.positions?.translation) } };
}
export function saveStyle(style) {
  try { localStorage.setItem(key, JSON.stringify(style)); } catch { /* Session only. */ }
}
export function blocks(style, show) {
  return show !== "both" ? [show] : style.above ? ["translation", "original"] : ["original", "translation"];
}
export function paint(target, style) {
  target.style.setProperty("--cap-size", style.size + "px");
  // Paint fill last so the stroke extends outside the glyph without thinning it.
  target.style.setProperty("--cap-stroke", 2 * style.outline + "px " + style.stroke);
  target.style.setProperty("--cap-weight", style.weight);
  target.style.setProperty("--cap-color", style.color);
  target.style.setProperty("--cap-bg", style.bg + Math.round(style.opacity * 2.55).toString(16).padStart(2,"0"));
  target.style.setProperty("--cap-width", style.width + "px");
}

// Ready styles, the same on the Subtitles page and over the video.
const LOOKS = {
  plate: { color: "#ffffff", bg: "#08121e", opacity: 82, outline: 0, stroke: "#000000", weight: 600 },
  film: { color: "#ffffff", bg: "#08121e", opacity: 0, outline: 1.5, stroke: "#000000", weight: 600 },
  yellow: { color: "#ffe04a", bg: "#08121e", opacity: 0, outline: 2, stroke: "#1a1503", weight: 700 },
  paper: { color: "#16213a", bg: "#f7f3e8", opacity: 94, outline: 0, stroke: "#000000", weight: 600 },
  blue: { color: "#ffffff", bg: "#1c54c9", opacity: 92, outline: 0, stroke: "#000000", weight: 600 },
};
/** A row of the ready styles. A click dresses both texts, then calls `pick`. `read` gives the style in use now. */
export function looksRow(read, pick) {
  const row = h("div.tv-looks", { role: "group", "aria-label": t("cc_style") }, Object.entries(LOOKS).map(([id, look]) => {
    const sample = h("span.cc-text", null, "Aa");
    paint(sample, { ...look, size: 19, width: 200 });
    return h("button", { type: "button", "data-look": id, "aria-label": t("tv_look_" + id), title: t("tv_look_" + id), onclick: () => {
      Object.assign(read().original, look);
      Object.assign(read().translation, look);
      pick();
    } }, sample);
  }));
  row.sync = () => {
    for (const button of row.children) {
      button.setAttribute("aria-pressed", String(Object.entries(LOOKS[button.dataset.look]).every(([k, v]) => read().original[k] === v)));
    }
  };
  row.sync();
  return row;
}

/** `tab` keeps the open text when the editor is built again. */
export function editor(settings, show, change, area = screenArea(), tab = "original") {
  let active = show === "both" ? tab : show;
  let style = settings[active];
  const panel = h("div.cc-style");
  function save() {
    saveStyle(settings);
    change();
  }
  function range(k,label,step,suffix) {
    const out = h("output", null, style[k]+suffix);
    const input = h("input", { type:"range", min:bounds[k][0], max:bounds[k][1], step, value:style[k],
      "aria-label":label, oninput:() => {
        style[k] = input.valueAsNumber;
        if (sized.includes(k) && !style.fixed.includes(k)) style.fixed.push(k);
        out.textContent = style[k]+suffix;
        fill();
        save();
      } });
    const fill = () => input.style.setProperty("--fill", (style[k] - bounds[k][0]) / (bounds[k][1] - bounds[k][0]));
    fill();
    return h("label.cc-range", null, h("span", null, label), input, out);
  }
  function color(k,label) {
    return h("label.cc-color", null, label, h("input", { type:"color", value:style[k],
      "aria-label":label, oninput:e => { style[k]=e.target.value; save(); } }));
  }
  function render() {
    const tabs = show === "both" && segmented(["original", "translation"].map(value =>
      ({ value, label:t("cc_" + value) })), active, value => {
        active = value;
        style = settings[value];
        render();
        panel.querySelector('[data-value="' + active + '"]').focus({preventScroll:true});
      }, t("cc_style"));
    const order = h("button.link-btn.cc-order", { type:"button", onclick:() => {
      settings.above = !settings.above;
      const p = settings.positions;
      if (p.original && p.translation) [p.original.y, p.translation.y] = [p.translation.y, p.original.y];
      save();
      order.textContent = t(settings.above ? "cc_move_below" : "cc_move_above");
    } }, t(settings.above ? "cc_move_below" : "cc_move_above"));
    panel.replaceChildren(...(tabs ? [tabs, h("div.cc-arrange", null, order)] : []), range("size",t("cc_size"),1," px"), range("weight",t("cc_weight"),50,""),
      range("width",t("cc_width"),20," px"), range("opacity",t("cc_opacity"),1,"%"),
      range("outline",t("cc_outline"),.5," px"),
      h("div.cc-colors",null, color("color",t("cc_text")),color("bg",t("cc_bg")),
        color("stroke",t("cc_stroke")),
        button("link-btn",null,t("cc_reset"),() => {
          Object.assign(style, defaults, fitted(active, area), { fixed: [] });
          settings.positions[active] = null;
          save(); render(); })));
  }
  render();
  return panel;
}

// A startup snapshot can arrive after an event, including within a single session.
export function newer(current, next) {
  const order = { starting: 0, listening: 1, error: 2 };
  return !current || next.session > current.session ||
    (next.session === current.session && (order[next.phase] > order[current.phase] ||
      (next.phase === current.phase && (next.notice_key ?? null) !== (current.notice_key ?? null))));
}
