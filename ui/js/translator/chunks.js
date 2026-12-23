// From aerra-translator/public/chunks.js
// Long texts are translated a part (chunk) at a time, DeepL style: an edit retranslates only the
// part it touched, the other parts come from the cache. Parts follow the text's own structure:
// paragraphs first, several short ones grouped together; a paragraph too long for one part is cut
// between sentences or lines, never inside a sentence. A short text stays one part (one request).

/** Up to this many characters the text goes as one request, as before. */
export const SINGLE_MAX = 1500;
/** A part is closed once it reaches this size... */
export const TARGET = 600;
/** ...and does not grow past this one (unless a single sentence is longer). */
export const MAX = 1000;
/** How much of each neighbouring part goes along as context. */
export const CONTEXT_CHARS = 800;

// A blank line between paragraphs, with any further blank lines.
const PARAGRAPH_BREAK = /\n[ \t]*\n\s*/g;
// Inside a paragraph: a line break, or a sentence end with closing quotes and the space after it.
const SOFT_BREAK = /\n\s*|[.!?…。！？]["'»”)\]]*\s+/gu;

/** Splits text at the ends of the separator matches: [{ text, sep }], sep being the whitespace after. */
function splitAt(text, re) {
  const out = [];
  let start = 0;
  for (const m of text.matchAll(re)) {
    const end = m.index + m[0].length;
    const piece = text.slice(start, end);
    const body = piece.trimEnd();
    if (body) out.push({ text: body, sep: piece.slice(body.length) });
    else if (out.length) out[out.length - 1].sep += piece;
    start = end;
  }
  const rest = text.slice(start);
  const body = rest.trimEnd();
  if (body) out.push({ text: body, sep: rest.slice(body.length) });
  else if (rest && out.length) out[out.length - 1].sep += rest;
  return out;
}

/** Greedy grouping: a group closes once it reaches target, and never grows past max. */
function group(units, target, max) {
  const out = [];
  let cur = null;
  for (const u of units) {
    if (cur && cur.text.length + cur.sep.length + u.text.length > max) {
      out.push(cur);
      cur = null;
    }
    cur = cur ? { text: cur.text + cur.sep + u.text, sep: u.sep } : { ...u };
    if (cur.text.length >= target) {
      out.push(cur);
      cur = null;
    }
  }
  if (cur) out.push(cur);
  return out;
}

/**
 * The text as parts [{ text, sep }]: joined back (text + sep, in order) they give the text without
 * its leading whitespace. Grouping is greedy from the start, so an edit leaves every part before it
 * as it was, and the parts after it fall back into the same places within a part or two.
 */
export function splitChunks(text, { single = SINGLE_MAX, target = TARGET, max = MAX } = {}) {
  const body = text.trimStart();
  if (!body.trim()) return [];
  if (body.length <= single) {
    const t = body.trimEnd();
    return [{ text: t, sep: body.slice(t.length) }];
  }
  const units = [];
  for (const para of splitAt(body, PARAGRAPH_BREAK)) {
    if (para.text.length <= max) {
      units.push(para);
      continue;
    }
    // A long paragraph: its sentences or lines become the units, so it stays one paragraph when joined.
    const pieces = splitAt(para.text, SOFT_BREAK);
    pieces[pieces.length - 1].sep += para.sep;
    units.push(...group(pieces, target, max));
  }
  return group(units, target, max);
}

/**
 * Context for part i: the end of the part before (with its translation when the cache has it) and
 * the start of the part after, so terms and style carry across the joins.
 */
export function chunkContext(chunks, i, translationOf, chars = CONTEXT_CHARS) {
  const context = {};
  if (i > 0) {
    const prev = chunks[i - 1].text;
    context.before = { source: prev.slice(-chars) };
    const tr = translationOf(i - 1);
    if (tr) context.before.translation = tr.slice(-Math.round(chars * 1.5));
  }
  if (i < chunks.length - 1) context.after = chunks[i + 1].text.slice(0, chars);
  return context.before || context.after ? context : undefined;
}

/** A change touching more parts than this shows the new parts as they come, not the old dimmed text. */
export const SMALL_CHANGE = 3;

/**
 * What the translation pane shows while parts are translated. prev is what it showed before:
 * { key, segments: [{ src, out }] } (src is the part's source text, null for dimmed old text).
 * The parts unchanged at the start and the end show at once; the changed middle keeps the old
 * translation of that place, dimmed, until all of it is ready. A big change (a new text, other
 * languages) shows the new parts in order instead, never one after a gap, so nothing jumps.
 * Returns { key, segments: [{ src, out, stale }], complete }, which is also the next call's prev.
 * Different from the site: `arrived` is what is finished of the first missing part. It is shown after the parts
 * before it as a segment { src: null, out, of } (`of` is the source text of its part), in place of nothing at all.
 */
export function planDisplay(prev, key, chunks, results, arrived = "") {
  const out = (i) => ({ src: chunks[i].text, out: results[i].text + chunks[i].sep, stale: false });
  const n = chunks.length;
  const missing = chunks.findIndex((_, i) => !results[i]);
  // The beginning of a part is replaced by more of it. After an error it stays, dimmed, until there is more.
  const old = (prev?.segments ?? []).filter((x) => x.of === undefined
    || !chunks.some((c, i) => c.text === x.of && (results[i] || i === missing && arrived)));
  const same = prev?.key === key;
  let p = 0;
  let s = 0;
  if (same) {
    while (p < old.length && p < n && old[p].src === chunks[p].text && results[p]) p++;
    while (s < old.length - p && s < n - p && old[old.length - 1 - s].src === chunks[n - 1 - s].text && results[n - 1 - s]) s++;
  }
  const staleText = old.slice(p, old.length - s).map((x) => x.out).join("");
  const segments = [];
  for (let i = 0; i < p; i++) segments.push(out(i));

  const middle = [];
  for (let i = p; i < n - s; i++) middle.push(i);
  const pending = middle.filter((i) => !results[i]);
  const revealed = [];
  for (const i of middle) {
    if (!results[i]) break;
    revealed.push(i);
  }
  const suffix = () => {
    for (let i = n - s; i < n; i++) segments.push(out(i));
  };

  if (!pending.length) {
    for (const i of middle) segments.push(out(i));
    suffix();
  } else if (staleText.trim() && (middle.length <= SMALL_CHANGE || !revealed.length && !arrived)) {
    segments.push({ src: null, out: staleText, stale: true });
    suffix();
  } else {
    for (const i of revealed) segments.push(out(i));
    if (arrived) segments.push({ src: null, out: arrived, stale: false, of: chunks[missing].text });
  }
  return { key, segments, complete: results.length === n && results.every(Boolean) };
}
