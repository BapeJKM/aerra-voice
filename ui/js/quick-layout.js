// Track physical typing only. Ill-timed replies must never edit a new draft.
import { aboutToEdit } from "./field-undo.js";
import { byHand } from "./text-field.js";

// A longer pause ends a run. The same limit as in desktop/layout.rs.
const RUN_PAUSE = 10000;

export function quickLayout(input, submit, enabled, invoke) {
  let run = null;
  let key = false;
  let erase = false;
  let applying = false;
  let timer;

  function reset() {
    clearTimeout(timer);
    run = null;
    key = erase = false;
  }

  function current(edit) {
    return run === edit && enabled() && document.hasFocus() && document.activeElement === input
      && !input.readOnly && !input.disabled && input.value === edit.value
      && input.selectionStart === edit.end && input.selectionEnd === edit.end;
  }

  async function check(edit, submitNow) {
    const prefix = edit.value.slice(0, edit.end);
    // Explicit submission ends the word just like Space. The boundary only
    // exists for scoring, never in the textarea or the translation request.
    const boundary = submitNow && !prefix.endsWith(" ") ? " " : "";
    const context = (prefix + boundary).slice(-64).replace(/^[\uDC00-\uDFFF]/u, " ");
    const typed = Math.min(64, edit.typed + boundary.length);
    if (!current(edit)) return false;
    let answer;
    try {
      // If the local checker is unavailable, translation should still work.
      answer = await Promise.race([
        invoke("quick_layout_suggest", { context, typed }),
        new Promise(resolve => setTimeout(resolve, 350)),
      ]);
    } catch { /* Optional on non-Windows builds. */ }
    if (!current(edit)) return false;
    if (!answer) return true;
    if (!answer.original?.endsWith(boundary) || !answer.text?.endsWith(boundary)) return true;
    const { serial } = answer;
    const original = boundary ? answer.original.slice(0, -1) : answer.original;
    const text = boundary ? answer.text.slice(0, -1) : answer.text;
    if (!original || !text || original.length > edit.typed || !prefix.endsWith(original)) return true;
    const start = edit.end - original.length;
    const expected = prefix.slice(0, start) + text + edit.value.slice(edit.end);
    applying = true;
    try {
      // This replacement is an undo step of its own.
      aboutToEdit(input);
      input.setSelectionRange(start, edit.end);
      if (!document.execCommand("insertText", false, text) && input.value === edit.value) {
        input.setRangeText(text, start, edit.end, "end");
      }
    } finally { applying = false; }
    if (input.value !== expected) return false;
    reset();
    invoke("quick_layout_applied", { serial }).catch(() => {});
    return true;
  }

  function flush(submitNow = false) {
    clearTimeout(timer);
    if (!run || run.typed < 3) return true;
    // Enter and mouse clicks invalidate any earlier native input serial.
    if (submitNow && run.pending) run = { ...run, pending: null };
    return run.pending ??= check(run, submitNow);
  }

  input.addEventListener("keydown", e => {
    const plain = e.isTrusted && !e.isComposing && !e.ctrlKey && !e.altKey && !e.metaKey;
    key = plain && e.key.length === 1;
    erase = plain && e.key === "Backspace";
    if (!key && !erase && e.key !== "Shift" && e.key !== "Enter") reset();
  });
  input.addEventListener("keyup", () => { key = erase = false; });
  input.addEventListener("input", e => {
    if (applying) return;
    const prior = run;
    const typed = key && enabled() && byHand(e) && !e.isComposing
      && e.inputType === "insertText" && e.data?.length === 1;
    const erased = erase && enabled() && byHand(e) && !e.isComposing && e.inputType === "deleteContentBackward";
    reset();
    const end = input.selectionEnd;
    const value = input.value;
    if (!(typed || erased) || end !== input.selectionStart || (end < value.length && !/\s/u.test(value[end]))) return;
    const recent = prior && performance.now() - prior.time < RUN_PAUSE;
    if (erased) {
      // One typed character less, the rest of the word is still this run.
      if (recent && prior.end - 1 === end && prior.value.slice(0, end) === value.slice(0, end)
        && prior.value.slice(prior.end) === value.slice(end)) {
        run = { value, end, typed: Math.max(prior.typed - 1, 0), time: performance.now() };
      }
      return;
    }
    const contiguous = recent && prior.end + 1 === end
      && prior.value === value.slice(0, end - 1) + value.slice(end);
    run = { value, end, typed: contiguous ? Math.min(prior.typed + 1, 64) : 1, time: performance.now() };
    if (run.typed >= 3) timer = setTimeout(flush, e.data === " " ? 24 : 650);
  });
  input.addEventListener("compositionstart", reset);
  input.addEventListener("blur", reset);
  window.addEventListener("blur", reset);
  document.addEventListener("pointerdown", e => { if (!submit.contains(e.target)) reset(); }, true);
  submit.addEventListener("mousedown", e => {
    if (run && e.button === 0 && document.activeElement === input) e.preventDefault();
  });
  return { flush, reset, get applying() { return applying; } };
}
