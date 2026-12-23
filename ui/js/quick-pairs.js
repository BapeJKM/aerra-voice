// A paragraph and its translation in the Translate window: they start on one line when the sheets stand side by side, and
// pointing at one of them, or putting the caret into it, marks both. Which belongs to which is decided in translator/pairs.js.

import { follow, pairsOf } from "./translator/pairs.js";

const joined = (pairs, side) => pairs.map((p) => p[side]).join("");

/** @param {{ input: HTMLElement, output: HTMLElement, parts: HTMLElement, sheets: HTMLElement, wide: MediaQueryList }} els `parts` stands in for `output` while it is shown. */
export function sideBySide({ input, output, parts, sheets, wide }) {
  let pairs = [];
  let pointed = null, marked = [];
  const shown = () => parts.hidden ? output : parts;
  const lengths = (side) => pairs.map((p) => p[side].length).filter(Boolean);

  function draw() {
    input.split(pairs.length ? lengths("src") : [input.value.length]);
    // The parts are drawn in their own blocks (drawParts).
    if (parts.hidden) output.split(joined(pairs, "out") === output.value && output.value ? lengths("out") : [output.value.length]);
    align();
  }

  /** New pairs, for a translation that has just been shown or has grown. */
  function set(list) {
    pairs = list;
    draw();
  }

  /** The user, or a script, changed one of the texts. */
  function edited() {
    if (!pairs.length) return draw();
    pairs = follow(follow(pairs, "src", input.value), "out", parts.hidden ? output.value : parts.textContent);
    if (!input.value) pairs = [];
    draw();
  }

  /** Blocks of one pair get the same height: the shorter one has the gap under it. */
  function align() {
    const to = shown(), a = [...input.children], b = [...to.children];
    // Nothing is shown for the moment: the original keeps its place.
    if (pairs.length > 1 && (!to.offsetHeight || !b.length)) return;
    const level = wide.matches && pairs.length > 1;
    const height = (el) => el.getBoundingClientRect().height - (el.gap ?? 0);
    const gaps = [];
    if (level) for (let i = 0; i < a.length; i++) {
      // Below what has arrived the original waits as it is.
      if (!b[i] || !b[i + 1] && a[i + 1]) break;
      const diff = b[i + 1] ? height(a[i]) - height(b[i]) : 0;
      gaps.push([a[i], Math.max(0, -diff)], [b[i], Math.max(0, diff)]);
    }
    else for (const el of [...a, ...b]) gaps.push([el, 0]);
    const top = sheets.scrollTop;
    for (const [el, gap] of gaps) {
      if (Math.abs((el.gap ?? 0) - gap) < .05) continue;
      el.gap = gap;
      el.style.setProperty("--gap", gap + "px");
    }
    if (sheets.scrollTop !== top) sheets.scrollTop = top;
    mark();
  }

  // Marking ---------------------------------------------------------------------------------------------------------
  /** The block with the caret, when the caret is in one of the texts. */
  function atCaret() {
    const field = document.activeElement;
    if (field !== input && field !== output) return -1;
    const node = document.getSelection().focusNode;
    return node && field.contains(node) ? [...field.children].findIndex((b) => b.contains(node)) : -1;
  }
  function mark() {
    const to = shown();
    const i = pointed?.isConnected ? [...pointed.parentNode.children].indexOf(pointed) : atCaret();
    const pair = i >= 0 && pairs.length > 1 && to.children[i] && input.children[i] ? [input.children[i], to.children[i]] : [];
    if (pair[0] === marked[0] && pair[1] === marked[1]) return;
    for (const el of marked) el.classList.remove("pair");
    marked = pair;
    for (const el of pair) {
      el.classList.add("pair");
      // The ground ends with the text, not with the blank lines and the gap after it.
      el.style.setProperty("--blank", Math.max(0, /\n*$/.exec(el.textContent)[0].length - 1));
    }
  }
  for (const field of [input, output, parts]) {
    field.addEventListener("pointermove", (e) => {
      const block = e.target === field ? null : [...field.children].find((b) => b.contains(e.target));
      if (pointed !== block) { pointed = block; mark(); }
    });
    field.addEventListener("pointerleave", () => { pointed = null; mark(); });
    // Who writes looks at the caret, wherever the pointer was left.
    field.addEventListener("keydown", () => { pointed = null; mark(); });
    new ResizeObserver(align).observe(field);
  }
  document.addEventListener("selectionchange", mark);
  document.addEventListener("focusout", () => setTimeout(mark));
  wide.addEventListener("change", align);

  return { set, edited, align,
    /** Pairs from before: the texts may have got a space or an edit since. */
    restore(list) { pairs = list; edited(); },
    /** Pairs of these parts of the original and the translation (see sourceParts). */
    link: (list) => set(pairsOf(list)),
    /** The lengths of the blocks of the translation. */
    get blocks() { return lengths("out"); },
    get list() { return pairs; },
    /** Whether the pairs hold for these two texts. */
    fits: (src, out) => pairs.length > 0 && joined(pairs, "src") === src && joined(pairs, "out") === out,
  };
}
