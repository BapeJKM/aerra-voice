import { studyPanel, selectionIn } from "./study.js";
import { h, segmented, switchInput } from "../dom.js";
import { errorText, getLanguage, t } from "../i18n.js";
import { invoke } from "../ipc.js";
import { button, glyph } from "./controls.js";

const log = args => invoke("caption_log", args);
const date = value => new Date(value).toLocaleString(getLanguage(), { dateStyle:"medium", timeStyle:"medium" });
function clock(ms) {
  const seconds = Math.floor(ms / 1000);
  return [Math.floor(seconds / 3600), Math.floor(seconds / 60) % 60, seconds % 60]
    .map(n => String(n).padStart(2, "0")).join(":");
}

export function transcripts(dialog, mount, load, command) {
  let refresh, updatePhase, serial = 0;
  const current = el => dialog.open && dialog.contains(el);
  let study;
  function dismiss() {
    study?.dispose();
    study?.el.remove();
    study = null;
  }
  function close() {
    dismiss();
    serial++;
    refresh = updatePhase = null;
    if (["manage","saved","archive"].includes(dialog.dataset.view)) dialog.replaceChildren();
  }
  function back(action) {
    dialog.querySelector(".cc-head > svg").replaceWith(button("icon-btn", "back", t("cc_back"), action, true));
  }
  async function archive() {
    dismiss();
    refresh = updatePhase = null;
    const list = h("div.cc-archive", null, t("alt_loading"));
    const note = h("p.cc-note", {role:"status"}, t("cc_retention"));
    mount("archive", "cc_archive", list, note);
    back(load);
    try {
      const entries = await log({action:"list"});
      if (!current(list)) return;
      list.replaceChildren();
      if (!entries.length) list.append(h("p.cc-empty", null, t("cc_empty_archive")));
      for (const entry of entries) {
        const label = date(entry.started_ms);
        const open = button("link-btn", "history", label, () => read(null,entry));
        const remove = button("icon-btn.danger", "trash", t("cc_remove")+" "+label, () => {
          const yes = button("btn.danger", null, t("cc_remove"), async () => {
            yes.disabled = true;
            try {
              await log({action:"delete",id:entry.id});
              if (current(yes)) archive();
            } catch (e) { yes.disabled = false; note.textContent = errorText(e); }
          });
          const cancel = button("btn", null, t("cc_cancel"), () => { row.replaceChildren(open,remove); remove.focus(); });
          row.replaceChildren(h("span", null, t("cc_remove_ask",{date:label})), cancel, yes);
          cancel.focus();
        }, true);
        const row = h("div.cc-archive-item", null, open, remove);
        list.append(row);
      }
    } catch (e) { if (current(list)) list.textContent = errorText(e); }
  }

  function read(state, saved) {
    dismiss();
    const live = !saved;
    const key = live ? {session:state.session} : {id:saved.id};
    let first = 0, last = 0, total = 0, follow = live, pending = false;
    const text = h("div.cc-log", {tabindex:0,role:"region","aria-label":t("cc_review")});
    const note = h("p.cc-note.cc-log-note", {role:"status"});
    const prior = button("link-btn", "back", t("cc_earlier"), () => page({before:first},"end"));
    const next = button("link-btn", "arrow", t("cc_later"), () => page({after:last},"start"));
    const jump = button("link-btn", null, t("cc_jump"), () => { follow = true; page({},"end"); });
    const caption = h("span", null, live ? state.source : date(saved.started_ms));
    const nav = h("div.cc-log-nav", null, caption, prior, next, live && jump);
    function navigation() {
      prior.disabled = first <= 1;
      next.disabled = last >= total;
      jump.disabled = follow;
    }
    navigation();
    text.addEventListener("scroll", () => {
      follow = live && last === total && text.scrollHeight - text.clientHeight - text.scrollTop < 6;
      navigation();
    });
    let mode = live && state.show === "original" ? "original" : "both";
    const modes = segmented(["original","translation","both"].map(value =>
      ({value,label:t("cc_"+value)})), mode, v => {mode=v; note.textContent="";}, t("cc_export"));
    const downloads = ["txt","srt"].map(format => button("btn", "download", format.toUpperCase(), async () => {
      try {
        const selected = mode;
        const body = await log({action:"export", ...key, format, mode:selected});
        if (!current(text)) return;
        if (!body) { note.textContent=t("cc_no_output"); return; }
        const url = URL.createObjectURL(new Blob([body], {type:"text/plain;charset=utf-8"}));
        const link = h("a", {href:url, download:"Aerra-"+(saved?.id || state.session)+"-"+selected+"."+format});
        document.body.append(link);
        link.click();
        link.remove();
        setTimeout(() => URL.revokeObjectURL(url), 30000);
        note.textContent="";
      } catch(e) { if (current(text)) note.textContent=errorText(e); }
    }));
    const exports = h("div.cc-export", null, h("span",null,t("cc_export")), modes, downloads);
    const keep = switchInput(false, async value => {
      checkbox.checked = !value;
      busy(true);
      try {
        await invoke("caption_keep", {...key, keep:value});
        checkbox.checked = value;
        note.textContent = "";
      } catch(e) { note.textContent = errorText(e); }
      finally { busy(false); }
    }, t("cc_keep"));
    const checkbox = keep.querySelector("input");
    checkbox.id="cc-keep";
    const pause = live && !state.error_key && button("btn", null, t("cc_pause"),
      () => command(state.phase==="paused" ? "resume" : "pause"));
    const actions = live && h("div.cc-actions", null, pause,
      button("icon-btn","center",t("cc_center"),()=>command("center"),true),
      button("btn.primary","captions",t("cc_return"),()=>{command("restore");dialog.close();}),
      button("btn.danger","stop",t("cc_stop"),()=>command("stop")));
    const choice = live && h("div.cc-keep", null, keep, h("label",{for:checkbox.id},t("cc_keep")));
    const error = live && state.error_key && h("p.cc-note",{role:"alert"},t(state.error_key));
    mount(live?"manage":"saved", "cc_review", error, nav, text, exports, note, choice, actions);
    if (!live) back(archive);
    function select() {
      const row = window.getSelection()?.anchorNode?.parentElement?.closest(".cc-log-row p");
      if (!row || !text.contains(row)) return;
      const picked = selectionIn(row);
      if (!picked) return;
      if (!study) {
        study = studyPanel(dismiss,state?.target,{session:state?.session});
        text.after(study.el);
      }
      study.select(picked, row === row.parentNode.lastChild ? state?.target : state?.language);
    }
    text.addEventListener("mouseup",select);
    text.addEventListener("keyup",select);
    function busy(value) {
      if (!live) return;
      checkbox.disabled = value;
      for (const btn of actions.querySelectorAll("button")) btn.disabled = value;
    }
    function syncPause() {
      if (!pause) return;
      const paused = state.phase === "paused";
      const label = t(paused ? "cc_resume" : "cc_pause");
      pause.setAttribute("aria-label", label);
      pause.replaceChildren(glyph(paused ? "play" : "pause"), label);
    }
    syncPause();
    busy(true);
    let initialized=false;
    async function page(range,position) {
      const request=++serial;
      pending=true;
      try {
        const data = await log({action:"read", ...key, ...range});
        if (!current(text) || request!==serial) return;
        if (!initialized) { checkbox.checked=data.keep; busy(false); initialized=true; }
        const {rows}=data;
        const old = text.scrollTop;
        const anchor = [...text.children].find(el => el.offsetTop + el.offsetHeight > old);
        const delta = anchor ? old - anchor.offsetTop : 0;
        const wasFollowing=follow;
        total=data.total;
        first=rows[0]?.index || 0;
        last=rows.at(-1)?.index || 0;
        const items=rows.map(row => {
          const existing=text.querySelector('[data-index="'+row.index+'"]');
          if (existing && existing.querySelector("p").textContent === row.original) {
            const translated = existing.lastChild.lastChild;
            if (translated.textContent !== (row.translation || "")) translated.textContent = row.translation || "";
            return existing;
          }
          return h("div.cc-log-row",{"data-index":row.index},
            h("time",null,clock(row.start_ms)), h("div",null,
              h("p",{dir:"auto"},row.original),h("p",{dir:"auto"},row.translation || "")));
        });
        const retained = new Set(items);
        for (const el of [...text.children]) if (!retained.has(el)) el.remove();
        items.forEach((el,i) => {
          if (el !== text.children[i]) text.insertBefore(el, text.children[i] || null);
        });
        if (!items.length) text.append(h("p.cc-empty",null,t("cc_wait")));
        for (const button of downloads) button.disabled=!total;
        const keepAnchor = anchor?.dataset.index && text.querySelector('[data-index="'+anchor.dataset.index+'"]');
        if (position==="end" || (position==="update" && wasFollowing)) text.scrollTop=text.scrollHeight;
        else if (position==="start") text.scrollTop=0;
        else text.scrollTop=keepAnchor ? keepAnchor.offsetTop+delta : old;
        follow=live && last===total && text.scrollHeight-text.clientHeight-text.scrollTop<6;
        navigation();
      } catch(e) {
        if (current(text) && request===serial) {
          note.textContent=errorText(e);
          if (!initialized) { busy(false); checkbox.disabled=true; }
        }
      } finally {
        if(request===serial) {
          pending=false;
          if (dirty && current(text)) {dirty=false; refresh?.(state.session);}
        }
      }
    }
    let dirty=false;
    refresh = live ? session => {
      if (!current(text) || session!==state.session) return;
      if (pending) { dirty=true; return; }
      page(follow || !first ? {} : {after:first-1},"update");
    } : null;
    updatePhase = pause ? next => {
      if (!current(text) || next.error_key) return false;
      if (state.session !== next.session) dismiss();
      if (state.session !== next.session && state.phase !== "paused" && next.phase !== "paused") return false;
      state = next;
      key.session = next.session;
      syncPause();
      page(follow || !first ? {} : {after:first-1}, "update");
      return true;
    } : null;
    page(live ? {} : {after:0}, live ? "end" : "start");
  }
  return { read, archive, close, update:next => updatePhase?.(next), changed:({session}) => refresh?.(session) };
}
