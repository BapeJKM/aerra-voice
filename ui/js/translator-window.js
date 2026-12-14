import { t } from "./i18n.js";

const resize = document.getElementById("resize");
resize.addEventListener("mousedown", event => {
  if (event.button !== 0) return;
  event.preventDefault();
  window.__TAURI__?.window.getCurrentWindow().startResizeDragging("SouthEast").catch(() => {});
});

export function labelHandles() {
  document.getElementById("grip").title = t("bubble_move");
  resize.title = t("window_resize");
}
