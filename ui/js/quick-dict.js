// Dictionary and pronunciation for the Translate window, ported from translate.aerra.io.
// A single word previews its meanings. The button opens the full entry. IPA is shown for the
// English side of the translation. Entries come from a model: they are rendered as plain text only.

import { h, icon } from "./dom.js";
import { t, errorText } from "./i18n.js";

const ENGLISH = ["English (US)", "English (UK)"];
// translate.aerra.io's limits: one line, 4 words, 60 characters (dictionary); 600 characters (IPA).
const MAX_TERM_CHARS = 60;
const MAX_TERM_WORDS = 4;
export const MAX_IPA_CHARS = 600;

/** The same rule as the server, so a bad selection never costs a request. */
export function isTerm(text) {
  const term = (text ?? "").trim();
  return term.length > 0 && term.length <= MAX_TERM_CHARS && !term.includes("\n") &&
    term.split(/\s+/).length <= MAX_TERM_WORDS && /\p{L}/u.test(term);
}

// Web translator rules: only a single word triggers an automatic lookup.
export function isSingleWord(text) {
  return isTerm(text) && !/\s/.test(text.trim());
}

export function wordRangeAt(text, offset) {
  const part = /[\p{L}\p{M}\p{N}'\u2019-]/u;
  let start = offset, end = offset;
  while (start && part.test(text[start - 1])) start--;
  while (end < text.length && part.test(text[end])) end++;
  const raw = text.slice(start, end);
  const term = raw.replace(/^['\u2019-]+|['\u2019-]+$/g, "");
  if (!isTerm(term)) return null;
  start += raw.indexOf(term);
  return { term, start, end:start + term.length };
}

/** A language name the service lists: the model's plain "English" is the US variant. */
export function listName(name, languages) {
  if (name === "English") name = "English (US)";
  return name && languages.includes(name) ? name : null;
}

/** US and UK English (or any "Name (Variant)" pair) are one language for a lookup. */
export function sameLanguage(a, b) {
  const base = (name) => (name ?? "").replace(/ \((US|UK)\)$/, "");
  return base(a) === base(b);
}

/** Which side to transcribe and in which accent, or null when neither side is English. */
export function englishSide({ source, detected, target }) {
  if (ENGLISH.includes(target)) return { side: "output", variant: target };
  const from = source === "auto" ? detected : source;
  if (from === "English") return { side: "input", variant: "English (US)" };
  return ENGLISH.includes(from) ? { side: "input", variant: from } : null;
}

/**
 * What to look up for a selection: in the input it is read in the source language and explained in
 * the target; in the translation the other way round. When both would be the same language, the
 * explanation goes into the first other favorite, like the reversed translation.
 */
export function lookupRequest({ term, side, source, detected, target, favorites, languages }) {
  const sourceName = source !== "auto" ? source : listName(detected, languages);
  const from = side === "output" ? target : sourceName ?? "auto";
  let into = side === "output" ? sourceName : target;
  if (!into || sameLanguage(into, from)) into = favorites.find((f) => !sameLanguage(f, from)) ?? target;
  return { term: term.trim(), source: from, target: into };
}

/** Dictionary-style IPA label: "[ˈθʌrəli]", or null when there is none. */
export function ipaLabel(ipa) {
  return typeof ipa === "string" && ipa.trim() ? `[${ipa.trim()}]` : null;
}

/**
 * The entry of a single translated word, short: parts of speech, meanings, one example each.
 * use(value) puts a meaning into the translation, open(event) shows the full entry.
 */
export function wordEntry(entry, { use, open }) {
  const parts = entry.entries.slice(0, 3).map((part) => {
    const senses = part.senses ?? [];
    const example = senses.flatMap((s) => s.examples ?? [])[0];
    return h("div", null, part.pos && h("b", null, part.pos),
      h("div.meanings", null, [...new Set(senses.flatMap((s) => s.translations ?? []))].slice(0, 6).map((value) =>
        h("button", { type: "button", dir: "auto", title: t("quick_use"), onclick: () => use(value) }, value))),
      example && h("p", null, h("span", { dir: "auto" }, example.source), " ", h("span", { dir: "auto" }, example.target)));
  });
  return h("div.word-entry", null, parts, h("button.link-btn", { type: "button", onclick: open }, t("quick_full_entry")));
}

/**
 * The dictionary panel. lookup(req) shows one entry at a time; a newer lookup wins, answers are kept
 * in memory, so the same term again is instant and free. speakButton(text, language) returns a
 * speaker button from the window's player.
 */
export function dictionaryPanel({ invoke, speakButton, onClose }) {
  const cache = new Map();
  // Share the in-flight request between the preview and an explicit open.
  function entryFor(req) {
    const key = JSON.stringify(req);
    if (!cache.has(key)) {
      const pending = invoke("lookup_term", req).catch(error => {
        if (cache.get(key) === pending) cache.delete(key);
        throw error;
      });
      cache.set(key, pending);
      if (cache.size > 100) cache.delete(cache.keys().next().value);
    }
    return cache.get(key);
  }
  let shown = null;
  let call = 0;
  const term = h("h2.quick-page-title");
  const closeBtn = h("button.key.back", { type: "button", onclick: () => onClose() }, icon("arrow"));
  const excerpt = h("p.quick-dict-context");
  const body = h("div", { "aria-live": "polite" });
  const scroll = h("div.quick-dict-body", null, excerpt, body);
  const el = h("section.quick-dict.quick-page", { hidden: true, "aria-label": t("quick_dict") },
    h("header.quick-page-head", { "data-tauri-drag-region": true }, closeBtn, term), scroll);

  function message(text, cls = "") {
    body.classList.remove("stale");
    body.replaceChildren(h("p.quick-dict-msg" + cls, null, text));
  }

  function render(req, entry) {
    body.classList.remove("stale");
    const word = entry.headword || req.term;
    term.textContent = `${word} · ${req.target}`;
    if (!entry.entries?.length) return message(t("dict_none"));
    const termLanguage = req.source !== "auto" ? req.source : null;
    body.replaceChildren(...entry.entries.map((part) => {
      const head = h("div.quick-dict-headword", null, h("span.quick-dict-word", null, word),
        ipaLabel(entry.ipa) ? h("span.quick-dict-ipa", null, ipaLabel(entry.ipa)) : null,
        part.pos ? h("span.quick-dict-pos", null, part.pos) : null,
        termLanguage ? speakButton(word, termLanguage) : null);
      const senses = h("ul.quick-dict-senses", null, (part.senses ?? []).map((sense) => h("li", null,
        ...(sense.translations ?? []).map((tr, i) => h("div.quick-dict-line", null,
          h("span.quick-dict-tr", null, tr),
          ipaLabel(sense.ipa?.[i]) ? h("span.quick-dict-ipa", null, ipaLabel(sense.ipa[i])) : null,
          speakButton(tr, req.target),
          i === 0 && sense.hint ? h("span.quick-dict-hint", null, sense.hint) : null)),
        ...(sense.examples ?? []).map((ex) => h("div.quick-dict-ex", null,
          h("span.quick-dict-ex-src", null, ex.source), h("span.quick-dict-ex-tgt", null, ex.target))))));
      return h("div.quick-dict-entry", null, head, senses);
    }));
    scroll.scrollTop = 0;
  }

  async function lookup(req, { before = "", after = "" } = {}) {
    scroll.scrollTop = 0;
    excerpt.hidden = !before.trim() && !after.trim();
    excerpt.replaceChildren(before, h("mark", null, req.term), after);
    const key = JSON.stringify(req);
    el.hidden = false;
    closeBtn.title = t("cc_back") + " (Esc)";
    closeBtn.setAttribute("aria-label", closeBtn.title);
    if (key === shown) return;
    shown = key;
    const mine = ++call;
    term.textContent = `${req.term} · ${req.target}`;
    // A new lookup over an entry on screen keeps that entry, dimmed, until the answer arrives.
    if (body.querySelector(".quick-dict-entry")) body.classList.add("stale");
    else message(t("dict_loading"), ".loading");
    try {
      const entry = await entryFor(req);
      if (mine !== call) return;
      render(req, entry);
    } catch (e) {
      if (mine !== call) return;
      shown = null; // the same lookup may be tried again
      message(errorText(e), ".error");
    }
  }

  function close() {
    call++;
    shown = null;
    el.hidden = true;
  }

  return { el, lookup, entryFor, close, focus() { closeBtn.focus({ preventScroll: true }); }, forget() { cache.clear(); body.replaceChildren(); term.textContent = excerpt.textContent = ""; }, get open() { return !el.hidden; } };
}

/** IPA for the latest text only, with a small cache; onState gets the label or null. */
export function ipaLine(invoke, onState) {
  const cache = new Map();
  let call = 0;
  async function show(text, variant) {
    const mine = ++call;
    if (!text.trim() || text.length > MAX_IPA_CHARS) return onState(null);
    const key = variant + "\n" + text;
    if (cache.has(key)) return onState(cache.get(key));
    try {
      const ipa = await invoke("ipa_text", { text, variant });
      if (mine !== call) return;
      const label = ipaLabel(ipa);
      cache.set(key, label);
      if (cache.size > 50) cache.delete(cache.keys().next().value);
      onState(label);
    } catch {
      if (mine === call) onState(null); // pronunciation is optional: no error line for it
    }
  }
  function clear() {
    call++;
    onState(null);
  }
  return { show, clear, forget() { clear(); cache.clear(); } };
}
