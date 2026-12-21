import { chooseBreak } from "./line-break.js";

// Use actual browser line breaks, including fallback fonts and unspaced languages.
// Find the first grapheme on the requested line without splitting an emoji.
const graphemes = new Intl.Segmenter(undefined, { granularity: "grapheme" });
function lineStart(box, line) {
  const node = box.firstChild;
  const text = node.data;
  const range = document.createRange();
  const segments = graphemes.segment(text);
  function top(i) {
    const { index, segment } = segments.containing(i);
    range.setStart(node, index);
    range.setEnd(node, index + segment.length);
    return range.getBoundingClientRect().top;
  }
  const threshold = top(0) + (line - .5) * parseFloat(getComputedStyle(box).lineHeight);
  let lo = 0, hi = text.length;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if (top(mid) < threshold) lo = mid + 1;
    else hi = mid;
  }
  return lo;
}

export const maxLines = 2;
// Two-line roll-up, as in live TV and YouTube captions: a new phrase continues below the
// current text and a full line scrolls up instead of the block being replaced. Pacing
// follows subtitle reading guidance (about 17-20 characters per second; at least two
// seconds for the last line before blanking), with catch-up when speech outruns reading.
const idleMs = 4500;
const lineMs = 2000;
const settleMs = 1500;

const canvas = document.createElement("canvas").getContext("2d");
// Approximate text width for comparing breaks. The browser itself decides what fits.
function measure(box) {
  const css = getComputedStyle(box);
  canvas.font = `${css.fontWeight} ${css.fontSize} ${css.fontFamily}`;
  const spacing = parseFloat(css.letterSpacing) || 0;
  const padding = css.boxSizing === "border-box" ? parseFloat(css.paddingLeft) + parseFloat(css.paddingRight) : 0;
  const max = (parseFloat(css.maxWidth) || box.clientWidth) - padding;
  return { max: Math.min(max - 8, max * .97), width: s => canvas.measureText(s).width + spacing * s.length };
}
const flat = text => text.replace(/\n/gu, " ");

export function roll(box, place, language = () => "auto") {
  let held = false, latest, recent, prefix = "", suffix = "";
  let visible = "", pending = "", timer, advanceAt = 0, expires = 0;
  let group;
  function reset() {
    group = undefined;
    clearTimeout(timer);
    visible = pending = "";
    advanceAt = expires = 0;
  }
  function expire() {
    const remaining = expires - performance.now();
    if (remaining > 0) {
      timer = setTimeout(expire, remaining);
      return;
    }
    reset();
    box.textContent = "";
    place();
  }
  function begin(next) {
    prefix = "";
    group = next.group;
    visible = "";
    pending = next.text;
    advanceAt = expires = 0;
    draw();
  }
  // Close full lines with a newline at a grammatical place. A closed line keeps its words until
  // it scrolls away, so text on screen never moves between lines when speech continues.
  function breakLines(text) {
    const shown = visible.trimEnd().length;
    let start = 0, ruler;
    for (let line = 1; line <= maxLines; line++) {
      const closed = text.indexOf("\n", start);
      if (closed >= 0) { start = closed + 1; continue; }
      const rest = text.slice(start);
      if (!rest) break;
      box.textContent = rest;
      const fit = lineStart(box, 1);
      if (fit >= rest.length) break;
      ruler ||= measure(box);
      const at = chooseBreak(rest, { from: shown - start, fit, ...ruler, language: language() });
      if (at < 0) break;
      text = text.slice(0, start + at) + "\n" + text.slice(start + at + 1);
      start += at + 1;
    }
    return text;
  }
  function draw() {
    clearTimeout(timer);
    const now = performance.now();
    let text = breakLines((visible + pending).trimStart());
    box.textContent = text;
    let end = lineStart(box, maxLines);
    if (end < text.length && now >= advanceAt) {
      const first = lineStart(box, 1);
      // A long new cue may also complete the first line. Show those words first.
      if (first <= visible.length) {
        const remaining = text.slice(first).trimStart();
        prefix = (prefix + text.slice(0,text.length - remaining.length)).slice(-800);
        visible = visible.slice(text.length - remaining.length);
        text = breakLines(remaining);
        box.textContent = text;
        end = lineStart(box, maxLines);
      }
      // Catch up on a backlog without ever jumping over a line.
      advanceAt = now + Math.max(500, lineMs * end / text.length);
    }
    visible = text.slice(0, end);
    pending = text.slice(end);
    box.textContent = visible.trimEnd();
    recent = box.textContent;
    suffix = text.slice(recent.length,recent.length + 800);
    place();
    if (pending) {
      expires = 0;
      timer = setTimeout(draw, Math.max(1, advanceAt - now));
    } else {
      // A just completed line stays readable before the next phrase can push it up.
      advanceAt = Math.max(advanceAt, now + settleMs);
      expires ||= now + idleMs;
      timer = setTimeout(expire, Math.max(0, expires - now));
    }
  }
  return {
    context() { return { prefix: flat(prefix), suffix: flat(suffix) }; },
    hold() {
      held = true;
      if (!recent) return false;
      clearTimeout(timer);
      box.textContent = recent;
      return true;
    },
    release() {
      if (!held) return;
      const next = latest;
      held = false;
      if (!next && visible) {
        expires = 0;
        draw();
        return;
      }
      latest = null;
      reset();
      box.textContent = "";
      if (next) begin(next);
    },
    activity(id = 0) {
      // Only extend the idle deadline. Never restart a roll or resurrect old text.
      if (expires && id === group) expires = performance.now() + idleMs;
    },
    append(raw, id = 0) {
      const text = raw.trim().replace(/\s+/gu, " ");
      if (!text) return;
      if (held) { latest = {group:id,text}; return; }
      if (!visible && !pending) return begin({ group: id, text });
      // Continue below the current lines; the roll scrolls them up at reading pace.
      group = id;
      expires = 0;
      pending += (visible || pending ? " " : "") + text;
      draw();
    },
    reflow() {
      if (!visible || held) return;
      // The size or width changed: every break is chosen again.
      pending = flat(visible + pending);
      visible = "";
      draw();
    },
    reset() { prefix = suffix = ""; held = false; latest = recent = null; reset(); },
  };
}
