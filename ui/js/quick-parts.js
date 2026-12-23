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
export const translatePart = ({ options, ...payload }, signal) => stoppable("quick_translate_part", payload, signal);

export const joined = (segments) => segments.map((s) => s.out).join("");

/** Draws the segments of planDisplay. Those that did not change stay as they are, with a selection in them. */
export function drawParts(el, segments) {
  segments.forEach((s, i) => {
    let node = el.children[i];
    if (!node) el.append(node = h("span"));
    if (node.textContent !== s.out) node.textContent = s.out;
    node.classList.toggle("stale-part", s.stale);
  });
  while (el.children.length > segments.length) el.lastChild.remove();
}
