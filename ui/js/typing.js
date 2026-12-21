// Live translation timing in the Translate window, the same rules as translate.aerra.io: a finished
// sentence or a new line is translated at once, anything else after the chosen pause in typing.
// A space between words does not end a sentence, so a sentence typed in one go costs one request.

// Sentence enders, optionally followed by closing quotes or brackets.
const SENTENCE_END = /[.!?…。！？]["'»”)\]]*$/u;

/** True when this input event finished a sentence or a line. */
export function endsSentence(inputType, data) {
  if (inputType === "insertLineBreak" || inputType === "insertParagraph") return true;
  return inputType === "insertText" && typeof data === "string" && SENTENCE_END.test(data);
}

/** Milliseconds to wait after an input event; pauseMs is the Settings delay. Paste and drop go at once. */
export function liveDelay(inputType, data, pauseMs) {
  if (inputType === "insertFromPaste" || inputType === "insertFromDrop") return 0;
  return endsSentence(inputType, data) ? 0 : pauseMs;
}

/**
 * True when an edit still works on the same draft: one text grows from or trims the other, or a fix
 * inside keeps most of it. Replacing the text with something new starts a new draft, which gets its
 * own history entry instead of overwriting the previous one.
 */
export function sameDraft(before, after) {
  if (!before || !after) return false;
  // A few characters share too little to tell: only typing on from the same start counts.
  if (Math.min(before.length, after.length) < 8) return before.startsWith(after) || after.startsWith(before);
  const max = Math.min(before.length, after.length);
  let prefix = 0;
  while (prefix < max && before[prefix] === after[prefix]) prefix++;
  let suffix = 0;
  while (suffix < max - prefix && before[before.length - 1 - suffix] === after[after.length - 1 - suffix]) suffix++;
  return prefix + suffix >= Math.ceil(max / 2);
}
