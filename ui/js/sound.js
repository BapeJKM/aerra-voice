// Interface sounds. Each set is a module with the audio inside: the content policy lets the page load
// scripts of its own, but not fetch files. docs/prototypes/redesign/workspace/sounds.py writes them.

import { look } from "./look.js";

export const KEYBOARDS = { creamy: "Creamy", thocky: "Thocky", poppy: "Poppy", clacky: "Clacky" };
// Loudness of the whole set. Herman asked for much quieter than the recordings are.
const MASTER = 0.08;
const sets = new Map(); // name -> Map(sound -> AudioBuffer), filled as the audio is decoded
let context;

function load(name) {
  if (sets.has(name) || !window.AudioContext) return;
  const buffers = new Map();
  sets.set(name, buffers);
  import(`./sounds/${name}.js`).then(({ default: files }) => {
    context ??= new AudioContext({ latencyHint: "interactive" });
    for (const [key, base64] of Object.entries(files)) {
      const bytes = Uint8Array.from(atob(base64), (c) => c.charCodeAt(0));
      context.decodeAudioData(bytes.buffer).then((buffer) => buffers.set(key, buffer), () => {});
    }
  }).catch(() => sets.delete(name));
}
const keyboard = () => (Object.hasOwn(KEYBOARDS, look.get("keyboard")) ? look.get("keyboard") : "creamy");
/** Decode ahead of the first press, so it is not silent. Does nothing while sounds are off. */
export function warm(...names) {
  if (look.get("sounds")) for (const name of names) load(name === "keyboard" ? keyboard() : name);
}
look.on((name) => { if (name !== "winter" && sets.size) warm("keyboard", "ui"); });

function start(set, name, { volume = 1, rate = 1, delay = 0 } = {}) {
  if (!look.get("sounds")) return;
  load(set);
  const buffer = sets.get(set)?.get(name);
  if (!buffer) return;
  if (context.state === "suspended") context.resume();
  const source = context.createBufferSource();
  const gain = context.createGain();
  source.buffer = buffer;
  source.playbackRate.value = rate;
  gain.gain.value = volume * MASTER;
  source.connect(gain).connect(context.destination);
  source.start(context.currentTime + delay);
}

// Which recording plays for which key. The deep sound of a space bar belongs to Space alone, so every take
// that comes close to it is left out. Chosen by ear (Herman, 2026-12-22) and by spectrum: in the poppy pack
// the deep hit is among the letters and its "space" is an ordinary key; in thocky key-1 and backspace are deep.
const LETTERS = [1, 2, 3, 4, 5, 6, 7, 8].map((n) => "key-" + n);
const without = (...names) => LETTERS.filter((name) => !names.includes(name));
export const TAKES = {
  creamy: { space: "space", wide: "backspace", letters: LETTERS },
  thocky: { space: "space", wide: "enter", letters: without("key-1") },
  poppy: { space: "key-7", wide: "key-8", letters: without("key-7", "key-8") },
  clacky: { space: "space", wide: "backspace", enter: "enter", letters: LETTERS },
};
// The keys wider than a letter, and the lamp, which already sounded like one of them.
const WIDE = /^(shift|ctrl|alt|win|cmd|caps|tab|enter|backspace|lamp)/;
/** The take a key plays when it goes down. */
export function take(set, id) {
  const key = id.toLowerCase(), takes = TAKES[set];
  if (key === "space") return takes.space;
  if (WIDE.test(key)) return takes[key] ?? takes.wide;
  return takes.letters[hash(id) % takes.letters.length];
}

const hash = (id) => [...id].reduce((sum, c) => sum * 31 + c.charCodeAt(0) >>> 0, 7);
// Every key keeps one take and its own small shift in pitch, and no two hits are exactly equal in level.
function hit(kind, id, options) {
  const set = keyboard();
  load(set);
  const files = sets.get(set);
  let name = take(set, id);
  if (kind === "up") {
    let n = 0;
    while (files?.has(`up-${n + 1}`)) n++;
    // Some keyboards were recorded with press and release in one take. They have no separate release.
    if (!n) return;
    name = `up-${hash(id) % n + 1}`;
  }
  start(set, name, { ...options, volume: .86 + Math.random() * .14,
    rate: (id.toLowerCase() === "space" ? 1 : .975 + hash(id + "~") % 6 * .01) + (Math.random() - .5) * .014 });
}

let ticked = 0;
export const sound = {
  play: (name, options) => start("ui", name, options),
  key: (id, options) => hit("key", id, options),
  keyUp: (id, options) => hit("up", id, options),
  pen: () => start("ui", Math.random() < .5 ? "pen-1" : "pen-2"),
  /** One step of a knob. A fast turn passes many: closer than this they would melt into a rattle. */
  knob(part = .5) {
    const now = performance.now();
    if (now - ticked < 42) return;
    ticked = now;
    start("ui", "knob-" + (1 + Math.floor(Math.random() * 3)), { rate: .94 + part * .1 + Math.random() * .03 });
  },
  /** A short typed phrase, to compare keyboards without leaving the menu. */
  sample() {
    const set = keyboard();
    load(set);
    const type = () => [..."aerra voice"].forEach((c, i) => {
      const id = c === " " ? "space" : c;
      const delay = i * .105 + Math.random() * .025;
      hit("key", id, { delay });
      hit("up", id, { delay: delay + .07 });
    });
    // A keyboard chosen for the first time needs a moment to decode.
    if (sets.get(set)?.has(TAKES[set].space)) type();
    else setTimeout(() => { if (keyboard() === set) type(); }, 260);
  },
};
