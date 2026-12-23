import { h } from "../dom.js";
import { t, getLanguage } from "../i18n.js";
import { invoke } from "../ipc.js";
import { actionOf } from "./list.js";

const day = d => Date.UTC(d.getFullYear(), d.getMonth(), d.getDate()) / 86400000;
export function summarize(history, today) {
  let words=0, measured=0, ms=0, count=0, timed=0;
  const days = new Map();
  // Dictation metrics count speech only; typed text sent to translation is counted separately.
  const translations={count:0, words:0, by:{translate:0, show:0, quick:0, voice_translation:0}};
  for (const item of history) {
    if(item.paste_failed) continue;
    const action=actionOf(item);
    if(action!=="dictation"){translations.count++; translations.words+=item.words; translations.by[action]=(translations.by[action]||0)+1;}
    if(action!=="dictation" && action!=="voice_translation") continue;
    const date=day(new Date(item.ts*1000));
    words+=item.words; count++;
    days.set(date,(days.get(date)||0)+item.words);
    if (item.audio_ms>0) {measured+=item.words;ms+=item.audio_ms;timed++;}
  }
  let longest=0, streak=0, last;
  for (const key of [...days.keys()].sort((a,b)=>a-b)) {
    streak=last+1===key?streak+1:1;
    longest=Math.max(longest,streak);
    last=key;
  }
  if(last<today-1) streak=0;
  return {words, count, days, timed, longest, streak, translations, speed:ms?Math.round(measured*60000/ms):null,
    saved:ms?Math.round(Math.max(0,measured/40-ms/60000)):null};
}

export function usagePage(app) {
  const content = h("div.usage-content");
  const el = h("div.page.usage", null, h("div.page-head", null, h("h1", null, t("nav_usage"))), content);
  const locale=getLanguage();
  const fmt=(n)=>n==null?"·":n.toLocaleString(locale);
  const metric = (title, value, detail) => h("div.metric", null,
    h("div.metric-label", null, t(title)), h("strong", null, value), detail ? h("small", null, detail) : null);
  const date = new Intl.DateTimeFormat(locale, {timeZone:"UTC"});
  const weekday = new Intl.DateTimeFormat(locale, {weekday:"short", timeZone:"UTC"});
  const month = new Intl.DateTimeFormat(locale, {month:"short", timeZone:"UTC"});
  let revision = 0;
  async function render(){
    const request = ++revision;
    const history=await invoke("get_history",{limit:500});
    if (request !== revision) return;
    const now=new Date(), today=day(now);
    const data=summarize(history,today);
    const start=today-(now.getDay()+6)%7-23*7;
    const grid=h("div.activity-grid");
    const place=(r,c)=>"grid-row:"+r+";grid-column:"+c;
    let lastMonth;
    for(let i=0;i<168;i++){
      const n=start+i, d=new Date(n*86400000), row=i%7+2, col=Math.floor(i/7)+2;
      if(i<7)grid.append(h("small",{style:place(row,1)},weekday.format(d)));
      if(row===2 && lastMonth!==d.getUTCMonth() && (col!==2 || d.getUTCDate()<16)){

        lastMonth=d.getUTCMonth();
        grid.append(h("small.month",{style:place(1,Math.min(col,24))+" / span 2"},month.format(d)));
      }
      if(n>today)continue;
      const words=data.days.get(n)||0;
      const level=words===0?0:words<50?1:words<200?2:words<500?3:4;
      const title=date.format(d)+" · "+t("usage_words")+" "+fmt(words);
      grid.append(h("i",{title, "aria-label":title, "data-level":level,style:place(row,col)}));
    }
    const counts = data.translations;
    content.replaceChildren(
      h("section.metrics", null,
        metric("usage_words", fmt(data.words)),
        metric("usage_saved", data.saved === null ? "·" : t("setup_mins", { m: data.saved }), t("usage_baseline")),
        metric("usage_speed", fmt(data.speed), t("usage_timed", { n: data.timed })),
        metric("usage_count", fmt(data.count)),
        metric("usage_streak", fmt(data.streak), t("usage_longest", { n: data.longest }))),
      h("section.activity", null, h("h2", null, t("usage_activity")), grid,
        h("div.legend", null, t("usage_less"), [0,1,2,3,4].map(level => h("i", { "data-level": level })), t("usage_more"))),
      h("section.translation-summary", null,
        h("h2", null, t("usage_translation")),
        h("div.translation-metrics", null,
          metric("usage_translations", fmt(counts.count)),
          metric("usage_words_translated", fmt(counts.words)),
          h("dl.breakdown", null, ["translate", "show", "quick", "voice_translation"].map(action =>
            h("div", null, h("dt", null, t("act_" + action)), h("dd", null, fmt(counts.by[action] || 0))))))),
      h("p.usage-hint", null, t("usage_hint")));
  }
  render().catch(app.toastError);
  const dispose=app.on(kind=>{if(kind==="dictation")render().catch(app.toastError);});
  return {el,dispose(){ revision++; dispose(); }};
}
