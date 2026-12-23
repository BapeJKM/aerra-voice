// Undo and redo of one text field. The browser keeps a single history for the whole window: Ctrl+Z in one field would
// go on into the text of another one. Typing is taken back a word at a time, a paste or a replacement as one step.

const LIMIT = 200;
const PAUSE = 1000;

/** Call before a script edits the field with execCommand: that gives no `beforeinput`, and the edit would not be a step. */
export const aboutToEdit = (field) => field.dispatchEvent(new InputEvent("beforeinput", { inputType: "insertReplacementText" }));

/** @param {HTMLTextAreaElement} field A value set by script starts a new history, as it does in the browser. */
export function fieldUndo(field) {
  let past = [], future = [];
  let before = null;   // the field ahead of the change that is coming
  let known = null;    // its text after the last recorded change
  let run = null;      // typing or erasing that goes on: { kind, at, time, space }
  let composing = false;
  const state = () => ({ value: field.value, start: field.selectionStart, end: field.selectionEnd });

  function record(kind, data) {
    if (!before || before.value === field.value) return;
    if (known !== before.value) past = [];
    const now = performance.now(), space = /\s/.test(data ?? "");
    const goesOn = past.length && run && kind === run.kind && before.start === before.end && before.start === run.at
      && now - run.time < PAUSE && !(kind === "type" && run.space && !space);
    if (!goesOn) past.push(before);
    if (past.length > LIMIT) past.shift();
    future = [];
    known = field.value;
    before = null;
    run = kind && { kind, at: field.selectionStart, time: now, space };
  }
  function step(from, to, inputType) {
    if (field.readOnly || field.disabled || known !== field.value || !from.length) return;
    to.push(state());
    const { value, start, end } = from.pop();
    field.value = known = value;
    field.setSelectionRange(start, end);
    run = null;
    field.dispatchEvent(new InputEvent("input", { bubbles: true, inputType }));
  }
  const undo = () => step(past, future, "historyUndo");
  const redo = () => step(future, past, "historyRedo");

  field.addEventListener("beforeinput", (e) => {
    if (e.inputType.startsWith("history")) {
      // From the menu of the right button. The browser may aim it at a field without the caret.
      e.preventDefault();
      if (document.activeElement === field) (e.inputType === "historyUndo" ? undo : redo)();
    } else if (!composing) before = state();
  });
  field.addEventListener("input", (e) => {
    if (composing || !e.inputType || e.inputType.startsWith("history")) return;
    record(e.inputType === "insertText" && e.data?.length === 1 ? "type" : e.inputType === "deleteContentBackward" ? "erase" : null, e.data);
  });
  // An input method changes the text many times before a word is done.
  field.addEventListener("compositionstart", () => { composing = true; before = state(); });
  field.addEventListener("compositionend", () => { composing = false; record(null); });
  field.addEventListener("keydown", (e) => {
    if (!(e.ctrlKey || e.metaKey) || e.altKey || e.isComposing) return;
    const key = /^[a-z]$/i.test(e.key) ? e.key.toLowerCase() : { KeyZ: "z", KeyY: "y" }[e.code];
    if (key !== "z" && key !== "y") return;
    e.preventDefault();
    if (key === "y" || e.shiftKey) redo();
    else undo();
  });
}
