// A text field that works like a textarea for the scripts around it (value, selectionStart, setRangeText, readOnly) and
// for the user, but whose text can be split into blocks. A textarea cannot leave a gap between two paragraphs, and the
// Translate window needs one to keep a paragraph and its translation on one line.
// The text is exactly the text of the element. The field makes every change itself, so the browser adds no markup to it.
// Only an input method writes on its own, and what it wrote is put in order when it ends.

import { textOffset } from "./translator/text-range.js";

const made = new WeakSet();
/** Whether an `input` event comes from the user. The field reports its own changes, and those are not `isTrusted`. */
export const byHand = (e) => e.isTrusted || made.has(e);

const plain = (text) => String(text ?? "").replace(/\r\n?/g, "\n");

/** @param {HTMLElement} el An empty element. It becomes the field and is returned. */
export function textField(el) {
  let saved = [0, 0, "forward"]; // the selection, also while another element has the focus
  let composing = null; // the field before an input method started: { value, start, end }
  let pointing = false;
  let readOnly = false;

  // A block is <div>text<br><span hidden>\n</span></div>. The line break that ends it is there for the text only: drawn, it
  // would be the end of a line that is over already, and the browser loses its way there (the up arrow jumped to the
  // beginning). <br> gives an empty last line its height.
  const node = (block) => block.firstChild;
  const read = (block) => block.textContent;
  function write(block, text, last) {
    const body = last ? text : text.slice(0, -1), old = node(block).data;
    if (body !== old) {
      // The typed letters only: the marks of the spelling check around them stay.
      let p = 0, s = 0;
      while (p < old.length && p < body.length && old[p] === body[p]) p++;
      while (s < Math.min(old.length, body.length) - p && old[old.length - 1 - s] === body[body.length - 1 - s]) s++;
      node(block).replaceData(p, old.length - s - p, body.slice(p, body.length - s));
    }
    const empty = !body || body.endsWith("\n"), after = (empty ? "BR" : "") + (last ? "" : "SPAN");
    if ([...block.children].map((e) => e.nodeName).join("") === after) return;
    while (block.childNodes.length > 1) block.lastChild.remove();
    if (empty) block.append(document.createElement("br"));
    if (last) return;
    const end = document.createElement("span");
    end.hidden = true;
    end.textContent = "\n";
    block.append(end);
  }
  const block = (text, last) => {
    const div = document.createElement("div");
    div.append(document.createTextNode(""));
    write(div, text, last);
    return div;
  };
  const value = () => el.textContent;

  // Selection -------------------------------------------------------------------------------------------------------
  function selection() {
    const s = document.getSelection();
    if (s?.rangeCount && el.contains(s.anchorNode) && el.contains(s.focusNode)) {
      const r = s.getRangeAt(0);
      const start = textOffset(el, r.startContainer, r.startOffset), end = r.collapsed ? start : textOffset(el, r.endContainer, r.endOffset);
      saved = [start, end, !r.collapsed && s.anchorNode === r.endContainer && s.anchorOffset === r.endOffset ? "backward" : "forward"];
    }
    return saved;
  }
  /** The place of a character. Between two blocks it is the beginning of the second one. */
  function point(offset) {
    let at = 0;
    for (const b of el.children) {
      const { length } = read(b), text = node(b);
      if (offset >= at + length && b !== el.lastChild) at += length;
      else return text.length ? [text, Math.min(offset - at, text.length)] : [b, 0];
    }
  }
  const active = () => document.activeElement === el || el.contains(document.getSelection()?.anchorNode);
  function select(start, end = start, way = "forward") {
    const { length } = value();
    end = Math.max(0, Math.min(end, length));
    saved = [Math.max(0, Math.min(start, end)), end, way];
    if (!active()) return;
    const ends = [point(saved[0]), point(end)];
    if (way === "backward") ends.reverse();
    document.getSelection().setBaseAndExtent(...ends[0], ...ends[1]);
  }

  // Text ------------------------------------------------------------------------------------------------------------
  const mark = () => el.classList.toggle("empty", !value());
  function put(start, end, text) {
    const blocks = [...el.children], texts = blocks.map(read);
    let at = 0, a = 0;
    while (a < blocks.length - 1 && start >= at + texts[a].length) at += texts[a++].length;
    const from = start - at;
    let b = a;
    while (b < blocks.length - 1 && end > at + texts[b].length) at += texts[b++].length;
    let whole = texts[a].slice(0, from) + text + texts[b].slice(end - at);
    // Every block but the last ends with a line break: one that lost it, or all of its text, joins the next one.
    while (b < blocks.length - 1 && !whole.endsWith("\n")) whole += texts[++b];
    for (let i = a + 1; i <= b; i++) blocks[i].remove();
    write(blocks[a], whole, b === blocks.length - 1);
    mark();
  }
  function setValue(text) {
    text = plain(text);
    const old = value();
    if (text === old) return;
    // Only what differs is changed: the blocks around it stay as they are.
    const most = Math.min(old.length, text.length);
    let p = 0, s = 0;
    while (p < most && old[p] === text[p]) p++;
    while (s < most - p && old[old.length - 1 - s] === text[text.length - 1 - s]) s++;
    put(p, old.length - s, text.slice(p, text.length - s));
    select(text.length);
  }
  /** After a change by the browser itself. */
  function repair(text = value(), caret = [...selection()]) {
    const blocks = [...el.childNodes], last = blocks.at(-1);
    const whole = blocks.length && blocks.every((b) => b.nodeName === "DIV" && b.firstChild?.nodeType === 3
      && [...b.childNodes].slice(1).every((e) => e.nodeName === "BR" || e.hidden) && (b === last || b.lastChild.hidden));
    if (whole && value() === text) for (const b of blocks) write(b, read(b), b === last);
    else el.replaceChildren(block(text, true));
    mark();
    select(...caret);
  }
  /** A change made by the user: an input event tells about it, as after a change in a textarea. */
  function change(start, end, text, inputType, data = null) {
    if (start === end && !text) return;
    put(start, end, text);
    select(start + text.length);
    reveal();
    const e = new InputEvent("input", { bubbles: true, inputType, data });
    made.add(e);
    el.dispatchEvent(e);
  }

  // Places on the screen --------------------------------------------------------------------------------------------
  function rects(start, end) {
    const r = document.createRange();
    r.setStart(...point(start));
    r.setEnd(...point(end));
    return r.getClientRects();
  }
  function caretRect() {
    const [text, at] = point(saved[1]);
    if (text.nodeType !== 3) return text.querySelector("br").getBoundingClientRect();
    if (at === text.length && text.nextSibling?.nodeName === "BR") return text.nextSibling.getBoundingClientRect();
    const r = document.createRange();
    r.setStart(text, at === text.length ? at - 1 : at);
    r.setEnd(text, at === text.length ? at : at + 1);
    return [...r.getClientRects()].at(at === text.length ? -1 : 0);
  }
  /** The browser scrolls to the caret only after changes of its own. */
  function reveal() {
    const caret = document.activeElement === el && caretRect();
    if (!caret) return;
    for (let p = el; p; p = p.parentElement) {
      const css = getComputedStyle(p);
      if (!/auto|scroll/.test(css.overflowY) || p.scrollHeight <= p.clientHeight) continue;
      const box = p.getBoundingClientRect(), top = box.top + (parseFloat(css.scrollPaddingTop) || 0), bottom = box.bottom - (parseFloat(css.scrollPaddingBottom) || 0);
      if (caret.bottom > bottom) p.scrollTop += caret.bottom - bottom;
      else if (caret.top < top) p.scrollTop += caret.top - top;
      return;
    }
  }

  /** What a key erases. The browser names the range only for some of them, and takes a line break along with a word. */
  function erased(inputType) {
    const [start, end] = selection(), [, unit, way] = /^delete(Content|Word|SoftLine|HardLine)(Backward|Forward)$/.exec(inputType) ?? [];
    if (!unit || start !== end) return [start, end];
    document.getSelection().modify("extend", way.toLowerCase(), { Content: "character", Word: "word", SoftLine: "lineboundary", HardLine: "paragraphboundary" }[unit]);
    const range = [...selection()];
    select(start);
    const text = value().slice(...range), line = text.lastIndexOf("\n");
    if (unit === "Word" && way === "Backward" && line >= 0 && line < text.length - 1) range[0] += line + 1;
    // The space after the last word of a line goes with it, as between two words.
    if (unit === "Word" && way === "Forward") range[1] += /^[ \t]*/.exec(value().slice(range[1]))[0].length;
    // An accent typed after its letter goes first, the letter stays.
    if (unit === "Content" && way === "Backward" && /\p{M}$/u.test(text) && !/\p{Emoji_Presentation}|\uFE0F/u.test(text)) range[0] = end - 1;
    return range;
  }

  // Events ----------------------------------------------------------------------------------------------------------
  // On the document: the listeners of the field, such as its undo, see the text before the change.
  document.addEventListener("beforeinput", (e) => {
    if (!el.contains(e.target) || !e.isTrusted || e.defaultPrevented || composing || /^history|Composition/.test(e.inputType)) return;
    e.preventDefault();
    if (readOnly || e.inputType.startsWith("format")) return;
    // Only a correction of the spelling and a dropped text go elsewhere than to the selection.
    const range = /^insert(ReplacementText|FromDrop)$/.test(e.inputType) && e.getTargetRanges()[0];
    const [start, end] = range ? [textOffset(el, range.startContainer, range.startOffset), textOffset(el, range.endContainer, range.endOffset)] : erased(e.inputType);
    const text = /^insert(LineBreak|Paragraph)$/.test(e.inputType) ? "\n"
      : e.inputType.startsWith("insert") ? plain(e.data ?? e.dataTransfer?.getData("text/plain")) : "";
    change(start, end, text, e.inputType, e.data);
  });
  el.addEventListener("input", (e) => { if (e.isTrusted && !composing) repair(); }, true);
  el.addEventListener("compositionstart", () => {
    const [start, end] = selection();
    composing = { value: value(), start, end };
  }, true);
  el.addEventListener("compositionend", (e) => {
    const { value: old, start, end } = composing;
    composing = null;
    const text = plain(e.data), caret = start + text.length;
    repair(old.slice(0, start) + text + old.slice(end), [caret, caret]);
  }, true);
  function take(e) {
    const [start, end] = selection();
    if (start === end) return;
    e.preventDefault();
    e.clipboardData.setData("text/plain", value().slice(start, end));
    if (e.type !== "cut" || readOnly) return;
    el.dispatchEvent(new InputEvent("beforeinput", { inputType: "deleteByCut" }));
    change(start, end, "", "deleteByCut");
  }
  // What cannot be edited is a part of the page for the browser: it would select all of the page.
  el.addEventListener("keydown", (e) => {
    if (!readOnly || !(e.ctrlKey || e.metaKey) || e.altKey || e.shiftKey || e.code !== "KeyA" && e.key.toLowerCase() !== "a") return;
    e.preventDefault();
    select(0, value().length);
  });
  el.addEventListener("copy", take);
  el.addEventListener("cut", take);
  document.addEventListener("selectionchange", selection);
  el.addEventListener("blur", selection);
  el.addEventListener("mousedown", () => { pointing = true; });
  window.addEventListener("mouseup", () => { pointing = false; }, true);
  // The browser would put the caret at the beginning.
  el.addEventListener("focus", () => { if (!pointing) select(...saved); });

  Object.defineProperties(el, {
    value: { get: value, set: setValue },
    selectionStart: { get: () => selection()[0] },
    selectionEnd: { get: () => selection()[1] },
    placeholder: { get: () => el.dataset.placeholder ?? "", set: (text) => { el.dataset.placeholder = text; el.setAttribute("aria-placeholder", text); } },
    readOnly: { get: () => readOnly, set(on) {
      if (readOnly === Boolean(on) && el.hasAttribute("contenteditable")) return;
      const kept = [...selection()], focused = document.activeElement === el;
      readOnly = Boolean(on);
      el.contentEditable = readOnly ? "false" : "plaintext-only";
      el.setAttribute("aria-readonly", String(readOnly));
      if (focused) { el.focus({ preventScroll: true }); select(...kept); }
    } },
    blocks: { get: () => [...el.children] },
  });
  Object.assign(el, {
    setSelectionRange: select,
    select: () => select(0, value().length),
    setRangeText(text, start, end, mode) {
      put(start, end, plain(text));
      if (mode === "end") select(start + plain(text).length);
    },
    /** Splits the text into blocks of these lengths. Every one but the last has to end with a line break. */
    split(lengths) {
      const old = [...el.children], text = value();
      if (composing || lengths.reduce((a, b) => a + b, 0) !== text.length) return;
      let at = 0;
      const texts = lengths.map((n) => text.slice(at, at += n));
      const fits = (b, t) => b && read(b) === t;
      let p = 0, s = 0;
      while (p < texts.length && fits(old[p], texts[p])) p++;
      while (s < Math.min(texts.length, old.length) - p && fits(old[old.length - 1 - s], texts[texts.length - 1 - s])) s++;
      if (p === texts.length && p === old.length) return;
      const caret = [...selection()];
      for (const b of old.slice(p, old.length - s)) b.remove();
      const rest = el.children[p] ?? null;
      texts.slice(p, texts.length - s).forEach((t, i) => el.insertBefore(block(t, p + i === texts.length - 1), rest));
      write(el.lastChild, read(el.lastChild), true); // it may have been followed by an empty block
      if (active()) select(...caret);
      saved = caret;
    },
    /** Where these characters are drawn, line by line. */
    rectsOf: rects,
  });
  el.setAttribute("role", "textbox");
  el.setAttribute("aria-multiline", "true");
  el.tabIndex = 0;
  el.classList.add("text-field");
  el.replaceChildren(block("", true));
  mark();
  el.readOnly = false;
  return el;
}
