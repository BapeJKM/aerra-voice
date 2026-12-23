// Which paragraph of the original belongs to which one of its translation. Not from the site: there the two panes have no
// common lines. A pair is { src, out }; joined in order the pairs give both texts exactly, and every pair but the last
// ends with a line break on both sides, so each can be a block of its own.
// Pairs are made from the known parts of a long text and from its paragraphs and lines, where both sides have as many.
// Later edits only move or join them: counting again after an edit could put a paragraph opposite to a wrong one.

// Blank lines after a paragraph, up to the indent of the next one.
const PARAGRAPH = /\n[ \t]*\n(?:[ \t]*\n)*/g;
const LINE = /\n/g;

/** The text in pieces that end with the separator. A blank piece goes with the one before, at the start with the next. */
function cut(text, re) {
  const out = [];
  let start = 0, lead = "";
  const add = (piece) => {
    if (piece.trim()) { out.push(lead + piece); lead = ""; }
    else if (out.length) out[out.length - 1] += piece;
    else lead += piece;
  };
  for (const m of text.matchAll(re)) {
    add(text.slice(start, m.index + m[0].length));
    start = m.index + m[0].length;
  }
  add(text.slice(start));
  return out.length ? out : [text];
}

function lines(src, out) {
  const a = cut(src, LINE), b = cut(out, LINE);
  return a.length > 1 && a.length === b.length ? a.map((s, i) => ({ src: s, out: b[i] })) : [{ src, out }];
}

/** One part. Of a partial one only the beginning is there: it belongs to the beginning of the original. */
function split({ src, out, partial, whole }) {
  if (whole) return [{ src, out }];
  const a = cut(src, PARAGRAPH), b = out.trim() ? cut(out, PARAGRAPH) : [];
  if (!partial) return a.length > 1 && a.length === b.length ? a.flatMap((s, i) => lines(s, b[i])) : lines(src, out);
  const waiting = (list) => list.map((s) => ({ src: s, out: "" }));
  if (a.length > 1) {
    if (b.length > a.length) return [{ src, out }];
    return [...b.flatMap((o, i) => i < b.length - 1 || /\n[ \t]*\n\s*$/.test(o) ? lines(a[i], o) : [{ src: a[i], out: o }]), ...waiting(a.slice(b.length))];
  }
  const s = cut(src, LINE), o = b.length ? cut(out, LINE) : [];
  if (o.length > s.length || o.length && s.length < 2) return [{ src, out }];
  return [...o.map((text, i) => ({ src: s[i], out: text })), ...waiting(s.slice(o.length))];
}

/** Joins pairs that cannot stand alone: with nothing on one side, or without a line break at the end. */
function whole(pairs) {
  const out = [];
  pairs.forEach((pair, i) => {
    const prev = out.at(-1);
    const joins = prev && (!prev.src || !pair.src || !prev.src.endsWith("\n") || pair.out && !prev.out.endsWith("\n"));
    if (joins) out[out.length - 1] = { src: prev.src + pair.src, out: prev.out + pair.out };
    else out.push({ src: pair.src, out: pair.out });
  });
  return out;
}

/** @param {{ src: string, out: string, partial?: boolean, whole?: boolean }[]} parts `partial`: more of it is on its way, `whole`: not to be split. */
export function pairsOf(parts) {
  const groups = [];
  let carry = { src: "", out: "" };
  for (const part of parts) {
    let src = carry.src + part.src, out = carry.out + part.out;
    // The indent of a paragraph stands at the end of the part before it.
    const [a, b] = [src, out].map((text) => /\n([ \t]+)$/.exec(text)?.[1] ?? "");
    const last = part === parts.at(-1);
    carry = last ? { src: "", out: "" } : { src: a, out: b };
    if (!last) { src = src.slice(0, src.length - a.length); out = out.slice(0, out.length - b.length); }
    const open = groups.at(-1);
    if (open && (open.partial || !open.src.endsWith("\n") || !open.out.endsWith("\n"))) {
      open.src += src;
      open.out += out;
      open.partial ||= part.partial;
      open.whole ||= part.whole;
    } else groups.push({ src, out, partial: part.partial, whole: part.whole });
  }
  return whole(groups.flatMap(split));
}

const both = (items) => ({ src: items.map((p) => p.src).join(""), out: items.map((p) => p.out).join("") });
/** The list after an edit of one side (`src` or `out`), found by comparing the texts. Entries that the edit reaches over become one. */
export function edit(list, side, text, join = both) {
  const old = list.map((p) => p[side]).join("");
  if (old === text) return list;
  const most = Math.min(old.length, text.length);
  let p = 0, s = 0;
  while (p < most && old[p] === text[p]) p++;
  while (s < most - p && old[old.length - 1 - s] === text[text.length - 1 - s]) s++;
  // What has no translation yet takes no edit of it.
  const final = Math.max(0, list.findLastIndex((x) => x[side]));
  let a = 0, start = 0;
  while (a < final && p >= start + list[a][side].length) start += list[a++][side].length;
  let b = a, end = start + list[a][side].length;
  while (b < final && old.length - s > end) end += list[++b][side].length;
  const one = a === b ? { ...list[a] } : join(list.slice(a, b + 1));
  one[side] = text.slice(start, text.length - (old.length - end));
  return [...list.slice(0, a), one, ...list.slice(b + 1)];
}
export const follow = (pairs, side, text) => whole(edit(pairs, side, text));

/** The parts of the original opposite to the segments of planDisplay. `text` is the field, the chunks leave out the blank space around it. */
export function sourceParts(text, chunks, segments) {
  const all = (list) => list.map((c) => c.text + c.sep).join("");
  const stale = segments.findIndex((s) => s.stale), out = [];
  const add = (list, s, more) => out.push({ src: all(list), out: s?.out ?? "", ...more });
  if (stale < 0) {
    segments.forEach((s, i) => add([chunks[i]], s, s.of !== undefined && { partial: true }));
    if (segments.length < chunks.length) add(chunks.slice(segments.length), null, { partial: true });
  } else {
    const after = segments.length - stale - 1, to = chunks.length - after;
    segments.forEach((s, i) => {
      if (i === stale) add(chunks.slice(stale, to), s, { whole: true });
      else add([chunks[i < stale ? i : to + i - stale - 1]], s);
    });
  }
  if (!out.length) return [{ src: text, out: "" }];
  const lead = text.length - text.trimStart().length;
  const rest = all(chunks).length;
  out[0].src = text.slice(0, lead) + out[0].src;
  out.at(-1).src += text.slice(lead + rest);
  return out;
}

/** The translation on screen after an edit of the original: only the segments between the first and the last change are old. */
export function outdated(segments, chunks) {
  const n = segments.length, m = chunks.length;
  let p = 0, s = 0;
  while (p < n && p < m && segments[p].src === chunks[p].text) p++;
  while (s < n - p && s < m - p && segments[n - 1 - s].src === chunks[m - 1 - s].text) s++;
  const old = segments.slice(p, n - s).map((x) => x.out).join("");
  return [...segments.slice(0, p), ...(old ? [{ src: null, out: old, stale: true }] : []), ...segments.slice(n - s)];
}
