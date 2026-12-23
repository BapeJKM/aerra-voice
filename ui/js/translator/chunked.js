// From aerra-translator/public/chunked.js. Here the backend adds the glossary and holds the cache of
// parts (Settings, 10 minutes), so this one keeps only the parts of the text on screen.
import { chunkContext } from "./chunks.js";

// Translates a long text part by part. Each part's translation is cached by its text and settings,
// so after an edit only the parts that changed are sent. A part still on its way is kept when the
// new text still has it, and aborted when it does not. A few parts go at once, in text order.
// `translatePart(payload, signal)` resolves to { text, ... } or rejects with the error to show.
export function createChunkTranslator(translatePart, onChange, { concurrency = 4 } = {}) {
  const cache = new Map(); // key -> { text, detected, target }
  const inflight = new Map(); // key -> AbortController
  let job = null; // { base, chunks, keys, error, fresh }

  const keyOf = (base, text) => JSON.stringify({ ...base, text });

  function notify() {
    if (job) onChange({ chunks: job.chunks, results: job.keys.map((k) => cache.get(k) ?? null), error: job.error, busy: inflight.size > 0 });
  }

  /** Translates these parts with base settings; replaces any earlier job. `fresh` pays for all of them again. */
  function start(base, chunks, { fresh = false } = {}) {
    const keys = chunks.map((c) => keyOf(base, c.text));
    const needed = new Set(keys);
    for (const [k, controller] of inflight) {
      if (needed.has(k) && !fresh) continue;
      controller.abort();
      inflight.delete(k);
    }
    for (const k of cache.keys()) if (fresh || !needed.has(k)) cache.delete(k);
    job = { base, chunks, keys, error: null, fresh };
    pump();
    notify();
  }

  /** The text is being edited: no new parts go out, those on their way are kept for the next start. */
  function rest() {
    job = null;
  }

  function cancel() {
    for (const controller of inflight.values()) controller.abort();
    inflight.clear();
    job = null;
  }

  function forget() {
    cache.clear();
  }

  /** Starts the next parts in text order while there is room; nothing new after an error. */
  function pump() {
    if (!job || job.error) return;
    for (let i = 0; i < job.keys.length && inflight.size < concurrency; i++) {
      const key = job.keys[i];
      if (!cache.has(key) && !inflight.has(key)) launch(i);
    }
  }

  async function launch(i) {
    const { base, chunks, keys, fresh } = job;
    const key = keys[i];
    const controller = new AbortController();
    inflight.set(key, controller);
    const payload = { ...base, text: chunks[i].text, fresh };
    // The part before, with its translation when it is already known, keeps terms and style the same.
    const context = chunkContext(chunks, i, (j) => cache.get(keys[j])?.text);
    if (context) payload.context = context;

    let result = null;
    let error = null;
    try {
      result = await translatePart(payload, controller.signal);
    } catch (e) {
      error = e ?? { code: "network_error" };
    }
    if (inflight.get(key) !== controller) return; // aborted: the text no longer has this part
    inflight.delete(key);
    if (!error) cache.set(key, result);
    const mine = job && job.keys.includes(key);
    if (mine && error && !job.error) job.error = error;
    pump();
    // The error is reported again when the last part on its way is in.
    if (mine || job?.error) notify();
  }

  return { start, rest, cancel, forget };
}
