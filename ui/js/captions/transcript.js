// The text of a broadcast: live while it runs, or a saved one. Reading in pages, export, keeping it after stop.

import { studyPanel, selectionIn } from "./study.js";
import { h, icon, iconButton, segmented, switchInput } from "../dom.js";
import { errorText, getLanguage, t } from "../i18n.js";
import { invoke } from "../ipc.js";
import { sound } from "../sound.js";
import { clock } from "./tv.js";

export const log = (args) => invoke("caption_log", args);
export const dateLabel = (ms) => new Date(ms).toLocaleString(getLanguage(), { dateStyle: "medium", timeStyle: "medium" });

/**
 * @param {{ state?: object, saved?: { id: string, started_ms: number }, onRows?: (rows: object[], total: number) => void,
 *           onClose?: () => void, actions?: HTMLElement[] }} options `state` is the live snapshot, `saved` an archive entry.
 */
export function transcript({ state, saved, onRows, onClose, actions = [] }) {
  const live = !saved;
  const key = live ? { session: state.session } : { id: saved.id };
  let first = 0, last = 0, total = 0, follow = live, pending = false, dirty = false, serial = 0, disposed = false, initialized = false;
  let study = null;
  const text = h("div.tv-log", { tabindex: 0, role: "region", "aria-label": t("cc_review") });
  const note = h("p.hint", { role: "status" });
  const prior = h("button.link-btn", { type: "button", onclick: () => page({ before: first }, "end") }, t("cc_earlier"));
  const next = h("button.link-btn", { type: "button", onclick: () => page({ after: last }, "start") }, t("cc_later"));
  const jump = live ? h("button.link-btn", { type: "button", onclick: () => { follow = true; page({}, "end"); } }, t("cc_jump")) : null;
  const pages = h("div.tv-pages", null, prior, next, jump);
  function navigation() {
    prior.hidden = first <= 1;
    next.hidden = last >= total;
    if (jump) jump.hidden = follow;
  }
  navigation();
  text.addEventListener("scroll", () => {
    follow = live && last === total && text.scrollHeight - text.clientHeight - text.scrollTop < 6;
    navigation();
  });

  let mode = live && state.show === "original" ? "original" : "both";
  const modes = segmented(["original", "translation", "both"].map((value) => ({ value, label: t("cc_" + value) })), mode,
    (value) => { mode = value; note.textContent = ""; }, t("cc_export"));
  const downloads = ["txt", "srt"].map((format) => h("button.btn.small", { type: "button", onclick: async () => {
    const selected = mode;
    try {
      const body = await log({ action: "export", ...key, format, mode: selected });
      if (disposed) return;
      if (!body) { note.textContent = t("cc_no_output"); return; }
      const url = URL.createObjectURL(new Blob([body], { type: "text/plain;charset=utf-8" }));
      const link = h("a", { href: url, download: "Aerra-" + (saved?.id || key.session) + "-" + selected + "." + format });
      document.body.append(link);
      link.click();
      link.remove();
      setTimeout(() => URL.revokeObjectURL(url), 30000);
      sound.play("paper");
      note.textContent = "";
    } catch (e) { if (!disposed) note.textContent = errorText(e); }
  } }, icon("download"), format.toUpperCase()));

  const keep = live ? switchInput(false, async (value) => {
    checkbox.checked = !value;
    checkbox.disabled = true;
    try {
      await invoke("caption_keep", { ...key, keep: value });
      checkbox.checked = value;
      note.textContent = "";
    } catch (e) { note.textContent = errorText(e); }
    finally { checkbox.disabled = false; }
  }, t("cc_keep")) : null;
  const checkbox = keep?.querySelector("input");
  if (checkbox) checkbox.disabled = true;

  const el = h("section.tv-transcript", null,
    h("div.box-head", null, h("h2", null, t("tv_log"), h("span", null, live ? state.source : dateLabel(saved.started_ms))),
      live ? h("div.tv-keep", { title: t("cc_keep") }, h("span", null, t("tv_keep")), keep) : iconButton("x", t("cc_close"), () => onClose?.())),
    text, h("div.tv-export", null, h("span", null, t("cc_export")), modes, downloads, pages, actions), note);

  function dismiss() {
    study?.dispose();
    study?.el.remove();
    study = null;
  }
  function select() {
    const row = window.getSelection()?.anchorNode?.parentElement?.closest(".tv-log p");
    if (!row || !text.contains(row)) return;
    const picked = selectionIn(row);
    if (!picked) return;
    if (!study) {
      study = studyPanel(dismiss, state?.target, { session: state?.session });
      text.after(study.el);
    }
    study.select(picked, row === row.parentNode.lastChild ? state?.target : state?.language);
  }
  text.addEventListener("mouseup", select);
  text.addEventListener("keyup", select);

  async function page(range, position) {
    const request = ++serial;
    pending = true;
    try {
      const data = await log({ action: "read", ...key, ...range });
      if (disposed || request !== serial) return;
      if (!initialized) {
        initialized = true;
        if (checkbox) { checkbox.checked = data.keep; checkbox.disabled = false; }
      }
      const { rows } = data;
      const old = text.scrollTop;
      const anchor = [...text.children].find((child) => child.offsetTop + child.offsetHeight > old);
      const delta = anchor ? old - anchor.offsetTop : 0;
      const wasFollowing = follow;
      total = data.total;
      first = rows[0]?.index || 0;
      last = rows.at(-1)?.index || 0;
      const items = rows.map((row) => {
        const existing = text.querySelector(`[data-index="${row.index}"]`);
        if (existing && existing.querySelector("p").textContent === row.original) {
          const translated = existing.lastChild;
          if (translated.textContent !== (row.translation || "")) translated.textContent = row.translation || "";
          return existing;
        }
        return h("div", { "data-index": row.index }, h("time", null, clock(row.start_ms / 1000)),
          h("p", { dir: "auto" }, row.original), h("p", { dir: "auto" }, row.translation || ""));
      });
      const retained = new Set(items);
      for (const child of [...text.children]) if (!retained.has(child)) child.remove();
      items.forEach((child, i) => { if (child !== text.children[i]) text.insertBefore(child, text.children[i] || null); });
      if (!items.length) text.append(h("p.hint", null, t("cc_wait")));
      for (const button of downloads) button.disabled = !total;
      const kept = anchor?.dataset.index && text.querySelector(`[data-index="${anchor.dataset.index}"]`);
      if (position === "end" || (position === "update" && wasFollowing)) text.scrollTop = text.scrollHeight;
      else if (position === "start") text.scrollTop = 0;
      else text.scrollTop = kept ? kept.offsetTop + delta : old;
      follow = live && last === total && text.scrollHeight - text.clientHeight - text.scrollTop < 6;
      navigation();
      // Reading an earlier page must not stop the lines on the TV set: it needs the newest ones.
      const newest = live && onRows && last < total ? (await log({ action: "read", ...key })).rows : rows;
      if (!disposed) onRows?.(newest, total);
    } catch (e) {
      if (!disposed && request === serial) note.textContent = errorText(e);
    } finally {
      if (request === serial) {
        pending = false;
        if (dirty && !disposed) { dirty = false; refresh(); }
      }
    }
  }
  function refresh() {
    if (pending) { dirty = true; return; }
    page(follow || !first ? {} : { after: first - 1 }, "update");
  }
  page(live ? {} : { after: 0 }, live ? "end" : "start");
  return {
    el,
    changed(session) { if (live && session === key.session) refresh(); },
    /** Pause and resume give the session a new number and keep its rows. */
    update(next) {
      if (state.session !== next.session) dismiss();
      state = next;
      key.session = next.session;
      refresh();
    },
    dispose() { disposed = true; serial++; dismiss(); },
  };
}
