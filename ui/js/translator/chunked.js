// From aerra-translator/public/chunked.js. Here the backend adds the glossary and holds the cache of
// parts (Settings, 10 minutes), so this one keeps only the parts of the text on screen.
import { chunkContext } from "./chunks.js";
import { createParagraphBuffer, unitOf } from "./paragraphs.js";

// Translates a long text part by part. Each part's translation is cached by its text and settings,
// so after an edit only the parts that changed are sent. A part still on its way is kept when the
// new text still has it, and aborted when it does not. A few parts go at once, in text order.
// `translatePart(payload, signal, onText)` resolves to { text, ... } or rejects with the error to show.
// Different from the site: `onText` gets the part as it is written, and the finished paragraphs, lines or sentences of
// the first missing part are reported as `arrived`, so the first words do not wait for the whole part.
export function createChunkTranslator(translatePart, onChange, { concurrency = 4 } = {}) {
  const cache = new Map(); // key -> { text, detected, target }
  const inflight = new Map(); // key -> { controller, arrived }
  const broken = new Map(); // key -> what arrived of a part before its error
  let job = null; // { base, chunks, keys, error, fresh }

  const keyOf = (base, text) => JSON.stringify({ ...base, text });

  const missing = () => job?.keys.find((k) => !cache.has(k));

  function notify() {
    if (!job) return;
    const next = missing();
    onChange({ chunks: job.chunks, results: job.keys.map((k) => cache.get(k) ?? null), error: job.error, busy: inflight.size > 0,
      arrived: inflight.get(next)?.arrived ?? broken.get(next) ?? "" });
  }

  /** Translates these parts with base settings; replaces any earlier job. `fresh` pays for all of them again. */
  function start(base, chunks, { fresh = false } = {}) {
    const keys = chunks.map((c) => keyOf(base, c.text));
    const needed = new Set(keys);
    broken.clear();
    for (const [k, { controller }] of inflight) {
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
    for (const { controller } of inflight.values()) controller.abort();
    inflight.clear();
    broken.clear();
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
    const controller = new AbortController(), flight = { controller, arrived: "" };
    inflight.set(key, flight);
    const finished = createParagraphBuffer(unitOf(chunks[i].text));
    let begun = false;
    const write = (piece) => {
      if (inflight.get(key) !== flight) return;
      if (!begun) piece = piece.trimStart(); // the whole part comes without the blank space around it
      begun ||= Boolean(piece);
      const more = finished.push(piece);
      if (!more) return;
      flight.arrived += more;
      if (missing() === key) notify();
    };
    const payload = { ...base, text: chunks[i].text, fresh };
    // The part before, with its translation when it is already known, keeps terms and style the same.
    const context = chunkContext(chunks, i, (j) => cache.get(keys[j])?.text);
    if (context) payload.context = context;

    let result = null;
    let error = null;
    try {
      result = await translatePart(payload, controller.signal, write);
    } catch (e) {
      error = e ?? { code: "network_error" };
    }
    if (inflight.get(key) !== flight) return; // aborted: the text no longer has this part
    inflight.delete(key);
    if (!error) cache.set(key, result);
    else broken.set(key, flight.arrived + finished.end());
    const mine = job && job.keys.includes(key);
    if (mine && error && !job.error) job.error = error;
    pump();
    // The error is reported again when the last part on its way is in.
    if (mine || job?.error) notify();
  }

  return { start, rest, cancel, forget };
}
