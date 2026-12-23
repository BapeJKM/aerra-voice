// Dictionary (exact spellings) and snippets (spoken phrase -> inserted text). Both live in settings.

import { correctionsPanel } from "./corrections.js";
import { studySpeaker } from "../captions/study.js";
import { invoke, listen } from "../ipc.js";
import { errorText, getLanguage, t } from "../i18n.js";
import { h, iconButton } from "../dom.js";
import { sound, warm } from "../sound.js";

export function dictionaryPage(app) {
  warm("ui");
  const chips = h("div.chips");
  const snips = h("div");

  const termInput = h("input.input", { placeholder: t("dict_placeholder"), "aria-label": t("dict_placeholder"), maxlength: 80 });
  const termForm = h("form.add-row", {
    onsubmit: async (e) => {
      e.preventDefault();
      const term = termInput.value.trim();
      const list = app.settings.dictionary;
      if (!term || list.some((x) => x.toLowerCase() === term.toLowerCase())) { termInput.select(); return; }
      const saved = await app.update((cur) => ({ dictionary: [...cur.dictionary.filter((x) => x.toLowerCase() !== term.toLowerCase()), term] }));
      if (!saved) return;
      termInput.value = "";
      sound.pen();
      renderTerms();
    },
  }, termInput, h("button.btn", { type: "submit" }, t("add")));

  const trigger = h("input.input", { placeholder: t("snip_trigger"), "aria-label": t("snip_trigger"), maxlength: 60, required: true });
  const text = h("textarea.input", { placeholder: t("snip_text"), "aria-label": t("snip_text"), rows: 2, maxlength: 2000, required: true });
  const snipForm = h("form.snip-form", {
    onsubmit: async (e) => {
      e.preventDefault();
      const tr = trigger.value.trim();
      const tx = text.value.trim();
      if (!tr || !tx) return;
      const saved = await app.update((cur) => ({
        snippets: [...cur.snippets.filter((s) => s.trigger.toLowerCase() !== tr.toLowerCase()), { trigger: tr, text: tx }],
      }));
      if (!saved) return;
      trigger.value = "";
      text.value = "";
      sound.play("paper");
      renderSnips();
    },
  }, trigger, text, h("button.btn", { type: "submit" }, t("add")));

  function renderTerms() {
    const list = app.settings.dictionary;
    chips.replaceChildren(...(list.length
      ? list.map((term) => h("span.chip", null, h("span", null, term),
          iconButton("x", t("delete") + " " + term, async () => {
            if (await app.update((cur) => ({ dictionary: cur.dictionary.filter((x) => x !== term) }))) sound.play("discard");
            renderTerms();
          })))
      : [h("p.hint", null, t("dict_empty"))]));
  }

  function renderSnips() {
    const list = app.settings.snippets;
    snips.replaceChildren(list.length
      ? h("ul.snips", null, list.map((s) => h("li.snip", null,
          h("span.snip-trigger", null, s.trigger),
          h("span.snip-text", null, s.text),
          iconButton("trash", t("delete"), async () => {
            if (await app.update((cur) => ({ snippets: cur.snippets.filter((x) => x.trigger !== s.trigger) }))) sound.play("discard");
            renderSnips();
          }, ".danger"))))
      : h("p.hint.spaced", null, t("snip_empty")));
  }

  renderTerms();
  renderSnips();

  const examples = h("div.study-words");
  const speaker = studySpeaker();
  let cards = [], practice;
  const review = h("button.btn.small.study-review",{type:"button",onclick:()=>{
    const deck = cards.flatMap(row=>[row.example,...row.examples || []].map(example=>({row,example})));
    if (!deck.length || practice) return;
    let index = 0;
    const voice = studySpeaker();
    const modal = practice = h("dialog.model-setup.study-practice",{"aria-label":t("study_review")});
    function render() {
      voice.stop();
      const {row,example} = deck[index];
      const play = iconButton("speaker", t("quick_listen"),()=>voice.play(play,row.term,row.detected));
      const answer = h("div.study-answer",{hidden:true,dir:"auto"},row.translation);
      const next = h("button.btn.primary",{type:"button",onclick:()=>{
        if (answer.hidden) {
          answer.hidden=false;
          next.textContent=t(index+1 === deck.length ? "cc_close" : "study_next");
        } else if (++index===deck.length) modal.close();
        else render();
      }},t("study_reveal"));
      modal.replaceChildren(h("div.cc-pophead",null,h("strong",null,t("study_review")+" · "+(index+1)+" / "+deck.length),
        iconButton("x",t("cc_close"),()=>modal.close())),
        h("p",{dir:"auto"},example),h("div.study-fields",null,play,h("strong",{dir:"auto"},row.term)),answer,
        h("div.setup-actions",null,next));
      if (modal.open) next.focus();
    }
    modal.onclose=()=>{voice.stop();modal.remove();practice=null;};
    speaker.stop();
    document.body.append(modal);
    render();
    modal.showModal();
  }},t("study_review"));
  const vocabulary = h("section.box.panel", {hidden:true},
    h("div.panel-head",null,h("div.cc-pophead",null,h("h2",null,t("study_title")),review),h("p.hint",null,t("study_hint"))),examples);
  let generation = 0;
  async function refresh() {
    const id = ++generation;
    try {
      const rows = await invoke("study_words",{action:"list"});
      if (id !== generation) return;
      if (cards.length && cards.length===rows.length && cards.every((c,i)=>c.id===rows[i].id
          && c.saved_ms===rows[i].saved_ms && c.examples?.length===rows[i].examples?.length) && !vocabulary.hidden
          && examples.children.length===rows.length) {
        cards=rows;
        examples.querySelectorAll(".study-count").forEach((el,i)=>el.textContent=t("study_count",{n:rows[i].count}));
        return;
      }
      cards=rows;
      if (practice) practice.close();
      speaker.stop();
      review.hidden=false;
      vocabulary.hidden = !rows.length;
      examples.replaceChildren(...rows.map(row => {
        const play = iconButton("speaker", t("quick_listen"), () => speaker.play(play,row.term,row.detected));
        const remove = iconButton("trash",t("delete")+" "+row.term,async () => {
          remove.disabled = true;
          try { await invoke("study_words",{action:"delete",id:row.id}); await refresh(); }
          catch(e) { remove.disabled=false; app.toast?.(errorText(e)); }
        },".danger");
        return h("div.study-word",null,play,h("div",null,
          h("strong",{dir:"auto"},row.term), " · ", h("span",{dir:"auto"},row.translation),
          h("p.hint",{dir:"auto"},row.example),
          row.examples?.length ? h("details",null,h("summary",null,t("study_more",{n:row.examples.length})),
            row.examples.map(ex=>h("p.hint",{dir:"auto"},ex))) : null,
          h("div.hint",null,h("span.study-count",null,t("study_count",{n:row.count})),
            row.source && " · "+row.source,row.saved_ms && " · "+new Date(row.saved_ms).toLocaleDateString(getLanguage()))),remove);
      }));
    } catch (e) {
      if (id === generation) { vocabulary.hidden=false; review.hidden=true; examples.textContent=errorText(e); }
    }
  }
  const subscription = navigator.platform.startsWith("Mac") ? null : listen("study_changed",refresh);
  subscription?.then(refresh);

  const el = h("div.page.dictionary", null,
    h("div.page-head", null, h("h1", null, t("nav_dictionary"))),
    vocabulary,
    h("div.split", null,
      h("section.panel.term-book", null,
        h("div.panel-head", null, h("h2", null, t("dict_terms")), h("p.hint", null, t("dict_hint"))),
        h("div.panel-body", null, termForm, chips)),
      h("section.panel.snippet-pad", null,
        h("div.panel-head", null, h("h2", null, t("snip_title")), h("p.hint", null, t("snip_hint"))),
        h("div.panel-body", null, snipForm, snips))),
    correctionsPanel(app));

  return { el, dispose() { generation++; practice?.close(); speaker.stop(); subscription?.then(off => off()); } };
}
