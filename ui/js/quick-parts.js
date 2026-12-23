// The Translate window while a translation is on its way: requests that can be stopped, and the text of a long
// translation made of parts, like the pane of translate.aerra.io.

import { invoke, channel } from "./ipc.js";
import { h } from "./dom.js";

/** Runs a command that takes an `id`; aborting the signal stops its request, which is then not paid to the end. */
async function stoppable(command, args, signal) {
  const id = crypto.randomUUID();
  const stop = () => { invoke("stop_quick_translation", { id }).catch(() => {}); };
  signal.addEventListener("abort", stop, { once: true });
  try { return await invoke(command, { ...args, id }); }
  finally { signal.removeEventListener("abort", stop); }
}

/** A text that goes in one request. `onText` gets the translation as it is written. */
export const translateWhole = (args, signal, onText) => stoppable("quick_translate", { ...args, onText: channel(onText) }, signal);

/** One part of a long text. `options` only tells the parts of other settings apart, the backend reads its own. */
export const translatePart = ({ options, ...payload }, signal, onText) => stoppable("quick_translate_part", { ...payload, onText: channel(onText) }, signal);

export const joined = (segments) => segments.map((s) => s.out).join("");

/**
 * Draws the segments of planDisplay in blocks of these lengths, one for each paragraph with a place of its own
 * (quick-pairs.js). A block that did not change stays as it is, with a selection in it.
 */
export function drawParts(el, segments, lengths) {
  const blocks = lengths.map(() => []);
  let i = 0, room = lengths[0];
  for (const { out, stale = false } of segments) {
    for (let at = 0; at < out.length;) {
      while (!room) room = lengths[++i];
      const text = out.slice(at, at + room);
      blocks[i].push({ text, stale });
      at += text.length;
      room -= text.length;
    }
  }
  blocks.forEach((pieces, n) => {
    const node = el.children[n] ?? el.appendChild(h("div"));
    const same = node.children.length === pieces.length && pieces.every((p, k) => node.children[k].textContent === p.text);
    if (!same) node.replaceChildren(...pieces.map((p) => h("span", null, p.text)));
    pieces.forEach((p, k) => node.children[k].classList.toggle("stale-part", p.stale));
  });
  while (el.children.length > blocks.length) el.lastChild.remove();
}
