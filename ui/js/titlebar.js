// The window frame of the main window on Windows. The system one is off there (see shell.rs), so the page draws
// the three buttons. Moving, double click and the system menu stay native: css `app-region: drag` gives them.
// On the Mac the system frame stays and the bar is hidden.

import { t } from "./i18n.js";

const root = document.documentElement;
const bar = document.getElementById("titlebar");
const buttons = [...bar.querySelectorAll("button")];
const frame = window.__TAURI__?.window?.getCurrentWindow();
const maximized = () => root.classList.contains("maximized");

export function labelTitlebar() {
  for (const button of buttons) {
    const { act } = button.dataset;
    button.title = t("win_" + (act === "maximize" && maximized() ? "restore" : act));
    button.setAttribute("aria-label", button.title);
  }
}

async function sync() {
  if (!frame) return;
  root.classList.toggle("maximized", await frame.isMaximized());
  labelTitlebar();
}

function run(act) {
  if (!frame) return; // The browser preview has no window to control.
  // Close goes through the same request as the system button: the app hides to the tray.
  const done = { minimize: () => frame.minimize(), maximize: () => frame.toggleMaximize(), close: () => frame.close() }[act]();
  done.catch(() => {});
}

// An open dialog makes the page around it inert, and a click there lands on the dialog. A window must still close
// and minimize then, as with the system frame, so the buttons are found by place.
const under = (e) => e.target.closest?.("#titlebar button") ?? buttons.find((button) => {
  const box = button.getBoundingClientRect();
  return e.clientX >= box.left && e.clientX < box.right && e.clientY >= box.top && e.clientY < box.bottom;
});

if (navigator.userAgent.includes("Windows")) {
  root.classList.add("framed");
  window.addEventListener("click", (e) => {
    const button = under(e);
    if (!button) return;
    e.preventDefault();
    e.stopImmediatePropagation();
    run(button.dataset.act);
  }, true);
  // The system frame never takes the focus from a field.
  window.addEventListener("mousedown", (e) => { if (under(e)) e.preventDefault(); }, true);
  window.addEventListener("resize", () => { sync().catch(() => {}); });
  // The scroll keys act on the document, but here the body scrolls. With nothing focused they need help.
  window.addEventListener("keydown", (e) => {
    if (e.defaultPrevented || e.ctrlKey || e.altKey || e.metaKey || e.target !== document.body || document.querySelector("dialog[open]")) return;
    const page = document.body.clientHeight * .875;
    const by = { ArrowDown: 40, ArrowUp: -40, PageDown: page, PageUp: -page, " ": e.shiftKey ? -page : page, End: document.body.scrollHeight, Home: -document.body.scrollHeight }[e.key];
    if (!by) return;
    e.preventDefault();
    document.body.scrollBy({ top: by, behavior: "instant" });
  });
  for (const type of ["focus", "blur"]) window.addEventListener(type, () => root.classList.toggle("inactive", !document.hasFocus()));
  sync().catch(() => {});
}
