// Hotkeys do not work inside Aerra Voice's own windows: WebView2 takes the keys past the global
// keyboard hook, and a dictation into our own window loses its focus to the Start menu. When the
// user presses one of their shortcuts here, the page says so instead of doing nothing. Captions need
// no other window, so their shortcut works here too.

import { invoke } from "./ipc.js";

/** Key id the backend hook understands for a KeyboardEvent.code, or undefined. */
export function keyId(code) {
  if (/^Key[A-Z]$/.test(code)) return code.slice(3).toLowerCase();
  if (/^Digit[0-9]$/.test(code)) return code.slice(5);
  if (/^F([1-9]|1[0-9]|2[0-4])$/.test(code)) return code.toLowerCase();
  return ({
    ControlLeft: "ctrl_l", ControlRight: "ctrl_r", AltLeft: "alt_l", AltRight: "alt_r",
    ShiftLeft: "shift_l", ShiftRight: "shift_r", MetaLeft: "win_l", MetaRight: "win_r",
    ArrowUp: "up", ArrowDown: "down", ArrowLeft: "left", ArrowRight: "right",
    Space: "space", CapsLock: "caps_lock", Insert: "insert", Pause: "pause",
  })[code];
}

function bindings(settings) {
  const tr = settings?.translate ?? {};
  return [settings?.hotkey?.keys, tr.dictate_hotkey?.keys, tr.text_keys, tr.show_keys, tr.next_keys, tr.quick_keys, tr.caption_keys, ...(tr.prompts ?? []).map(p => p.keys)]
    .filter((keys) => Array.isArray(keys) && keys.length);
}

/**
 * Call `notify()` when a key completes one of the user's shortcuts in this window. The key is
 * kept from the page, so Ctrl+Shift+V does not paste into a field. `getSettings` returns the
 * current settings. A key-picker dialog that is open takes the keys itself.
 */
export function noticeHotkeys(getSettings, notify) {
  // Windows only: elsewhere the keyboard hook is not known to miss these keys.
  if (!navigator.userAgent.includes("Windows")) return;
  const down = new Set();
  window.addEventListener("keydown", (e) => {
    const id = keyId(e.code);
    if (!id) return;
    // Focus may move between the opening shortcut and its key-up events.
    // Drop stale modifiers before matching a new chord.
    const flags = [["ctrl", e.ctrlKey], ["alt", e.altKey], ["shift", e.shiftKey], ["win", e.metaKey]];
    for (const [prefix, held] of flags) {
      if (!held) {
        down.delete(prefix + "_l");
        down.delete(prefix + "_r");
      }
    }
    down.add(id);
    if (document.querySelector("dialog[open]")) return;
    if (flags.some(([prefix, held]) => held && !down.has(prefix + "_l") && !down.has(prefix + "_r"))) return;
    if (e.altKey && e.shiftKey && !e.ctrlKey && !e.metaKey && /^(Alt|Shift)/.test(e.code)) return;
    const hit = bindings(getSettings()).find((keys) => keys.includes(id) && keys.every(k => down.has(k))
      && ![...down].some(k => /^(alt|ctrl|shift|win)_/.test(k) && !keys.includes(k)));
    if (!hit) return;
    e.preventDefault();
    if (e.repeat) return;
    // On Hotkeys the keys are there to be tried.
    if (hit !== getSettings().translate?.caption_keys || document.body.dataset.page === "hotkeys") return notify();
    invoke("toggle_captions").catch(() => {});
  }, true);
  window.addEventListener("keyup", (e) => down.delete(keyId(e.code)), true);
  window.addEventListener("blur", () => down.clear());
}
