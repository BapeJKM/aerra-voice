// History rows shared by Home and History: text, time, what made it, copy and delete.

import { rememberButton } from "./corrections.js";
import { invoke } from "../ipc.js";
import { t, tn, getLanguage } from "../i18n.js";
import { h, iconButton, icon } from "../dom.js";
import { sound } from "../sound.js";

/** Filter tabs for Home and History: everything, or one kind of action. */
export const FILTERS = {
  all: () => true,
  dictation: (item) => actionOf(item) === "dictation",
  translation: (item) => ["translate", "show", "quick"].includes(actionOf(item)),
  voice_translation: (item) => actionOf(item) === "voice_translation",
};

/** The action that made an entry; the backend fills it, older mock data may not have it. */
export function actionOf(item) {
  if (item.action) return item.action;
  if (item.kind === "translation") return item.audio_ms ? "voice_translation" : "translate";
  return "dictation";
}

export function dictationList(app, items, { onDelete, withTime = true } = {}) {
  const clock = withTime === "time" ? new Intl.DateTimeFormat(getLanguage(), { hour:"2-digit", minute:"2-digit" }) : null;
  return h("ul.list", null, items.map((item) => row(app, item, onDelete, clock)));
}

function row(app, item, onDelete, clock) {
  const time = new Date(item.ts * 1000);
  const lang = getLanguage();
  const when = clock
    ? clock.format(time)
    : relative(time, lang);

  const copyBtn = iconButton("copy", t("copy"), async () => {
    try { await invoke("copy_text", { text: item.text }); } catch (e) { app.toastError(e); return; }
    sound.play("copy");
    copyBtn.replaceChildren(icon("check"));
    app.toast(t("copied"), "success");
    setTimeout(() => copyBtn.replaceChildren(icon("copy")), 1400);
  }, ".copy-one");

  const translated = item.kind === "translation";
  const copySource = translated ? iconButton("copy", t("copy_original"), async () => {
    try { await invoke("copy_text", { text: item.source_text }); } catch (e) { app.toastError(e); return; }
    sound.play("copy");
    app.toast(t("copied"), "success");
  }, ".copy-one.secondary-copy") : null;
  const direction = translated
    ? [item.detected, item.target].filter(Boolean).join(" → ") + (item.style ? " · " + t("tone_" + item.style) : "")
    : "";
  const action = actionOf(item);

  const details = [direction, item.paste_failed ? t("not_pasted") : tn("words", item.words)].filter(Boolean).join(" · ");
  return h("li.item" + (translated ? ".translated" : ""), null,
    h("time", null, when),
    icon(translated ? "swap" : "mic"),
    h("p.item-text", null, item.text),
    translated ? h("p.item-source", null, item.source_text) : null,
    h("span.item-meta", null, h("b", null, t("act_" + action)), " · " + details),
    h("div.item-actions", null,
      translated && item.source_text && item.target ? iconButton("arrow", t("history_open"), async () => {
        try { await invoke("reopen_translation", { id: item.id }); } catch (e) { app.toastError(e); }
      }) : null,
      rememberButton(app, item),
      copyBtn,
      copySource,
      iconButton("trash", t("delete"), async () => {
        try { await invoke("delete_history_item", { id: item.id }); } catch (e) { app.toastError(e); return; }
        sound.play("discard");
        onDelete?.();
      }, ".danger")));
}

function relative(date, lang) {
  const today = new Date().setHours(0, 0, 0, 0);
  const day = new Date(date).setHours(0, 0, 0, 0);
  const hm = date.toLocaleTimeString(lang, { hour: "2-digit", minute: "2-digit" });
  if (day === today) return t("today") + ", " + hm;
  if (today - day === 86400000) return t("yesterday") + ", " + hm;
  return date.toLocaleDateString(lang, { day: "numeric", month: "short" }) + ", " + hm;
}

/** Day heading for History groups. */
export function dayLabel(ts, lang) {
  const today = new Date().setHours(0, 0, 0, 0);
  const day = new Date(ts * 1000).setHours(0, 0, 0, 0);
  if (day === today) return t("today");
  if (today - day === 86400000) return t("yesterday");
  return new Date(day).toLocaleDateString(lang, { weekday: "long", day: "numeric", month: "long" });
}
