// From aerra-translator/public/chunks.js
export const CONTEXT_CHARS = 800;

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
