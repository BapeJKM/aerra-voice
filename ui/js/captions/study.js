import { h, switchInput } from "../dom.js";
import { errorText, t } from "../i18n.js";
import { invoke } from "../ipc.js";
import { picker } from "../picker.js";
import { speechUrl } from "../translate-models.js";
import { createSpeaker, langCode } from "../translator/speak.js";
import { elementSelection } from "../translator/selection.js";
import { textOffset } from "../translator/text-range.js";
import { chunkContext } from "../translator/chunks.js";
import { button, glyph } from "./controls.js";

// Keep the web speaker's replay cache and system fallback. Only Rust handles credentials.
export function studySpeaker() {
  const speaker = createSpeaker({
    fetchFn: async (_, { body }) => {
      const bytes = await invoke("speak_text", JSON.parse(body));
      return { ok:true, blob:async () => bytes };
    },
    makeAudio:url => new Audio(url), toUrl:speechUrl, revokeUrl:url => URL.revokeObjectURL(url),
    synth:window.speechSynthesis, makeUtterance:text => new SpeechSynthesisUtterance(text),
    onState(owner, state) {
      const idle = state === "idle";
      owner.replaceChildren(glyph(idle ? "speaker" : "stop"));
      owner.title = t(idle ? "quick_listen" : "cc_stop");
      owner.setAttribute("aria-label",owner.title);
      owner.dataset.state = state;
    },
  });
  return {
    stop:speaker.stop,
    play(owner, text, language) {
      if (owner.dataset.state && owner.dataset.state !== "idle") speaker.stop();
      else speaker.speak(text,language,owner);
    },
  };
}

export function selectionIn(root, sel = window.getSelection(), {prefix="",suffix=""} = {}) {
  // Caption lines end with a newline; the sentence does not.
  const term = elementSelection(root,sel).replace(/\n/gu," ");
  if (!term) return null;
  const range = sel.getRangeAt(0);
  const raw = range.toString();
  const start = textOffset(root,range.startContainer,range.startOffset) + raw.length - raw.trimStart().length;
  const full = root.textContent.replace(/\n/gu," ");
  if (full.slice(start,start+term.length) !== term) return null;
  const ctx = chunkContext([{text:prefix+full.slice(0,start)}, {text:term}, {text:full.slice(start+term.length)+suffix}],1,()=>null);
  const before = ctx.before.source.replace(/^[\uDC00-\uDFFF]/u,"");
  const after = ctx.after.replace(/[\uD800-\uDBFF]$/u,"");
  return { term, before, after };
}

// The word under a point of a caption, or null between words and outside the text.
export function wordAt(root, x, y) {
  const at = document.caretPositionFromPoint
    ? document.caretPositionFromPoint(x, y) : document.caretRangeFromPoint(x, y);
  const node = at?.offsetNode ?? at?.startContainer, offset = at?.offset ?? at?.startOffset;
  if (node?.nodeType !== Node.TEXT_NODE || !root.contains(node)) return null;
  const words = new Intl.Segmenter(undefined, { granularity: "word" }).segment(node.data);
  // The caret falls after a letter when its right half is hit, so look on both sides.
  for (const i of [offset, offset - 1]) {
    const word = i >= 0 && words.containing(i);
    if (!word?.isWordLike) continue;
    const range = document.createRange();
    range.setStart(node, word.index);
    range.setEnd(node, word.index + word.segment.length);
    if ([...range.getClientRects()].some(r => x >= r.left - 2 && x <= r.right + 2 && y >= r.top - 2 && y <= r.bottom + 2)) {
      return { start: word.index, end: word.index + word.segment.length, text: node.data };
    }
  }
  return null;
}

export function studyPanel(close, preferred, {session,overlay=false}={}) {
  const speaker = studySpeaker();
  let selected, target, result, source, languages = [], request = 0, disposed = false, wanted = false;
  const term = h("strong",{dir:"auto"},t("study_select"));
  const message = h("div.study-message",{role:"status",dir:"auto"});
  const hint = h("small",null,t("study_cloud"));
  const listen = button("icon-btn","speaker",t("quick_listen"),() =>
    speaker.play(listen,selected.term,result?.detected || sourceName()),true);
  const channel = h("input.input",{placeholder:t("study_source"),"aria-label":t("study_source"),maxlength:100});
  const correction = h("input.input",{placeholder:t("study_correction"),"aria-label":t("study_correction"),maxlength:3000});
  const date = switchInput(false,()=>{},t("study_date"));
  const suggestions = h("div.study-hints");
  const options = h("details.study-options",null,h("summary",null,t("study_options")),
    h("div.study-fields",null,channel,correction),h("small",null,t("study_scope")));
  const dateChoice = h("div.study-date",null,date,t("study_date"));
  date.onchange = () => {
    save.disabled = false;
    hint.textContent = t("study_hint");
  };
  let hintId = 0, timer, fromHint = false;
  function refreshHints() {
    clearTimeout(timer);
    const id = ++hintId;
    suggestions.replaceChildren();
    const label = channel.value.trim();
    if (!selected || !target || (!label && !session) || selected.term.length>3000) return;
    timer = setTimeout(async () => {
      try {
        const query = {term:selected.term,target,source:label};
        const values = await invoke("study_words",{action:"hints",query,session});
        if (id !== hintId || disposed || !values.length) return;
        suggestions.append(h("small",null,label ? t("study_known") : t("study_here")));
        for (const {translation,detected} of values) {
          suggestions.append(button("link-btn",null,translation,() => {
            ++request;
            correction.value = "";
            fromHint = true;
            show({translation,detected});
          }));
        }
      } catch(e) { if (id===hintId) hint.textContent=errorText(e); }
    },label ? 220 : 0);
  }
  function show(answer) {
    result = answer;
    message.textContent = answer.translation;
    hint.textContent = t("study_hint");
    save.hidden = save.disabled = false;
    lookup.hidden = true;
    dateChoice.hidden = false;
    suggestions.replaceChildren();
    hintId++;
  }
  channel.oninput = () => {
    if (fromHint) { reset(); return; }
    if (save.disabled && !save.hidden) request++;
    refreshHints();
    save.disabled = !target;
    dateChoice.hidden = save.hidden;
    if (result) hint.textContent = t("study_hint");
  };
  correction.oninput = () => {
    ++request;
    if (!result) message.textContent = "";
    lookup.disabled = !target;
    save.hidden = !(result || correction.value.trim());
    lookup.hidden = !save.hidden;
    save.disabled = !target;
    dateChoice.hidden = save.hidden;
    hint.textContent = t(save.hidden ? "study_cloud" : "study_hint");
  };
  const lookup = button("btn.small.primary",null,t("study_translate"),async () => {
    const id = ++request;
    lookup.disabled = true;
    message.textContent = t("alt_loading");
    try {
      const answer = await invoke("study_translate",{...selected,target});
      if (id !== request) return;
      show(answer);
    } catch (e) {
      if (id === request) { message.textContent = errorText(e); lookup.disabled = false; }
    }
  });
  const save = button("btn.small.primary","book",t("study_save"),async () => {
    const id = ++request;
    save.disabled = true;
    const {term,before,after} = selected;
    try {
      const entry = {term,target,example:before+term+after,source:channel.value.trim(),
        dated:date.querySelector("input").checked,detected:result ? result.detected : sourceName() || null,
        translation:correction.value.trim() || result?.translation};
      await invoke("study_words",{action:"save",entry,session});
      if (id === request) {
        hint.textContent = t("study_saved");
        dateChoice.hidden = true;
      }
    } catch(e) {
      if (id === request) { hint.textContent = errorText(e); save.disabled = false; }
    }
  });
  const menu = picker({label:t("cc_target"),options:[],onChange:v => { target=v; reset(); }});
  const actions = h("div.study-actions",null,listen,menu.el,lookup,save);
  const el = h("section.cc-study",null,
    h("div.cc-pophead",null,term,button("icon-btn","x",t("cc_close"),close,true)),
    message,suggestions,actions,dateChoice,hint,!overlay && options);
  function reset() {
    request++;
    result = null;
    fromHint = false;
    correction.value = "";
    dateChoice.hidden = true;
    refreshHints();
    speaker.stop();
    actions.hidden = !selected || selected.term.length > 3000;
    message.textContent = selected?.term.length > 3000 ? t("speak_too_long") : "";
    hint.textContent = t("study_cloud");
    lookup.disabled = !target;
    lookup.hidden = save.disabled = false;
    save.hidden = true;
  }
  reset();
  function sourceName() {
    return languages.find(v => v === source || langCode(v)?.split("-")[0] === source);
  }
  function chooseTarget() {
    if (!languages.length) return;
    const from = sourceName();
    const options = languages.map(value => ({value,label:value}));
    if (!target) target = languages.includes(preferred) ? preferred : languages[0];
    if (from && from === target) target = languages.find(v => v !== from) || target;
    menu.setOptions(options,target);
    lookup.disabled = false;
  }
  invoke("study_languages").then(values => {
    if (disposed) return;
    languages = values;
    chooseTarget();
    refreshHints();
    if (!save.hidden) save.disabled=false;
    translateWanted();
  }).catch(e => { message.textContent = errorText(e); });
  // A clicked word is translated at once, as soon as the list of languages is known.
  function translateWanted() {
    if (!wanted || !selected || !target) return;
    wanted = false;
    lookup.click();
  }
  return { el, select(value, language, translate = false) {
    date.querySelector("input").checked = false;
    channel.value = "";
    options.open = false;
    selected = value;
    source = language;
    chooseTarget();
    term.textContent = selected.term;
    reset();
    wanted = translate;
    translateWanted();
  }, dispose() {
    disposed = true;
    clearTimeout(timer);
    hintId++;
    request++;
    speaker.stop();
    menu.close();
  }};
}
