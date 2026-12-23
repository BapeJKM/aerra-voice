// From aerra-translator/public/paragraphs.js
// DeepL style: the translation appears a whole paragraph at a time, never token by token or line by
// line. Streamed text is held back until a paragraph ends (a blank line); the rest comes out when the
// answer ends. The model still translates the whole text in one request: only the display is chunked.
// A very long paragraph is not held forever: past HOLD_LIMIT characters it is let out up to its last
// line break or sentence end.

// A paragraph break: a line break, optional spaces, another line break, and any more blank lines.
const PARAGRAPH = /\n[ \t]*\n\s*/g;
const SOFT = /\n+|[.!?…。！？]["'»”)\]]*\s+/gu;
export const HOLD_LIMIT = 1500;

const lastEnd = (text, re) => {
  let cut = 0;
  for (const m of text.matchAll(re)) cut = m.index + m[0].length;
  return cut;
};

export function createParagraphBuffer(holdLimit = HOLD_LIMIT) {
  let held = "";

  /** Adds streamed text; returns the finished paragraphs that can be shown now ("" if none yet). */
  function push(text) {
    held += text;
    let cut = lastEnd(held, PARAGRAPH);
    if (!cut && held.length > holdLimit) cut = lastEnd(held, SOFT);
    if (!cut) return "";
    const out = held.slice(0, cut);
    held = held.slice(cut);
    return out;
  }

  /** The stream ended: returns whatever is still held. */
  function end() {
    const out = held;
    held = "";
    return out;
  }

  return { push, end };
}
