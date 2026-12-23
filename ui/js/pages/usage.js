import { h } from "../dom.js";
import { t, getLanguage } from "../i18n.js";
import { invoke } from "../ipc.js";
import { actionOf } from "./list.js";
import { sound } from "../sound.js";

const day = d => Date.UTC(d.getFullYear(), d.getMonth(), d.getDate()) / 86400000;
export function summarize(history, today) {
  let words=0, measured=0, ms=0, count=0, timed=0;
  const days = new Map(), details = new Map();
  // Dictation metrics count speech only; typed text sent to translation is counted separately.
  const translations={count:0, words:0, by:{translate:0, show:0, quick:0, voice_translation:0}};
  for (const item of history) {
    if(item.paste_failed) continue;
    const action=actionOf(item);
    if(action!=="dictation"){translations.count++; translations.words+=item.words; translations.by[action]=(translations.by[action]||0)+1;}
    if(action!=="dictation" && action!=="voice_translation") continue;
    const at=new Date(item.ts*1000), date=day(at);
    if(!details.has(date)) details.set(date,{words:0,count:0,ms:0,measured:0,hours:new Array(24).fill(0)});
    const one=details.get(date);
    one.words+=item.words; one.count++; one.hours[at.getHours()]+=item.words;
    if (item.audio_ms>0) {one.ms+=item.audio_ms; one.measured+=item.words;}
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
  return {words, count, days, details, timed, longest, streak, translations, speed:ms?Math.round(measured*60000/ms):null,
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
  const fullDate = new Intl.DateTimeFormat(locale, {weekday:"long", day:"numeric", month:"long", timeZone:"UTC"});
  const spoken = (ms) => { const s=Math.round(ms/1000); return s<60 ? t("eta_sec",{s}) : t("eta_min",{m:Math.floor(s/60),s:s%60}); };
  let revision = 0;
  let pinned = null; // the day the user pressed; it stays when new dictations redraw the page
  async function render(){
    const request = ++revision;
    const history=await invoke("get_history",{limit:100000});
    if (request !== revision) return;
    const now=new Date(), today=day(now);
    const data=summarize(history,today);
    const start=today-(now.getDay()+6)%7-23*7;
    // Days are keys: pointing at one shows it at once, a press keeps it. The card under them has one size for all days.
    const grid=h("div.activity-grid",{role:"group","aria-label":t("usage_activity")});
    const keys=new Map(), rows=[], months=[];
    const last=[...data.days.keys()].filter(n=>n>=start&&n<=today).sort((a,b)=>b-a)[0];
    let chosen=pinned>=start&&pinned<=today ? pinned : last??today;
    const card=h("div.day-card"); // every key reads its own day out, the card would say it twice
    let drawn;
    function showDay(n){
      if(n===drawn) return;
      drawn=n;
      const one=data.details.get(n), most=Math.max(1,...(one?.hours??[0])), row=(n-start)%7, month=new Date(n*86400000).getUTCMonth();
      const near=months.find(m=>m.month===month); // a week can belong to two months
      rows.forEach((e,i)=>e.classList.toggle("on",i===row));
      months.forEach(m=>m.el.classList.toggle("on",m===near));
      const fact=(name,value)=>h("div",null,h("dt",null,t(name)),h("dd",null,value));
      card.replaceChildren(
        h("h3",null,fullDate.format(new Date(n*86400000))),
        // An empty day keeps the room of the numbers, unseen.
        h("dl",one?null:{class:"unseen"},fact("usage_day_words",fmt(one?.words??0)),fact("usage_count",fmt(one?.count??0)),
          fact("usage_spoken",one?.ms?spoken(one.ms):"·"),fact("usage_speed",one?.ms?fmt(Math.round(one.measured*60000/one.ms)):"·")),
        ...(one ? [] : [h("p",null,t(n===today?"usage_today_none":"usage_day_none"))]),
        h("div.hours",{role:"img","aria-label":t("usage_hours")},(one?.hours??new Array(24).fill(0)).map((w,i)=>
          h("i",{style:"--tall:"+(w?Math.max(12,Math.round(w/most*100)):0)+"%"},i%6===0?h("small",null,i+":00"):null))));
    }
    function choose(n,focus){
      keys.get(chosen)?.setAttribute("aria-pressed","false");
      keys.get(chosen)?.setAttribute("tabindex","-1");
      chosen=n;
      const key=keys.get(n);
      key.setAttribute("aria-pressed","true");
      key.setAttribute("tabindex","0");
      if(focus) key.focus();
      showDay(n);
    }
    const dayOf=e=>{const key=e.target.closest?.("button.day");return key?Number(key.dataset.day):null;};
    grid.addEventListener("pointerover",e=>{const n=dayOf(e);if(n!==null)showDay(n);});
    grid.addEventListener("pointerleave",()=>showDay(chosen));
    grid.addEventListener("click",e=>{const n=dayOf(e);if(n===null)return;sound.key("x");pinned=n;choose(n);});
    grid.addEventListener("keydown",e=>{
      const step={ArrowUp:-1,ArrowDown:1,ArrowLeft:-7,ArrowRight:7}[e.key], n=dayOf(e);
      if(n===null||!step&&e.key!=="Home"&&e.key!=="End") return;
      e.preventDefault();
      const to=e.key==="Home"?start:e.key==="End"?today:Math.max(start,Math.min(today,n+step));
      pinned=to;
      choose(to,true);
    });
    const place=(r,c)=>"grid-row:"+r+";grid-column:"+c;
    let lastMonth;
    for(let i=0;i<168;i++){
      const n=start+i, d=new Date(n*86400000), row=i%7+2, col=Math.floor(i/7)+2;
      if(i<7){const name=h("small",{style:place(row,1)},weekday.format(d));rows.push(name);grid.append(name);}
      if(row===2 && lastMonth!==d.getUTCMonth() && (col!==2 || d.getUTCDate()<16)){

        lastMonth=d.getUTCMonth();
        const name=h("small.month",{style:place(1,Math.min(col,24))+" / span 2"},month.format(d));
        months.push({el:name,month:lastMonth});
        grid.append(name);
      }
      if(n>today)continue;
      const words=data.days.get(n)||0;
      const level=words===0?0:words<50?1:words<200?2:words<500?3:4;
      const key=h("button.day",{type:"button",tabindex:"-1","aria-pressed":"false","aria-label":date.format(d)+" · "+t("usage_words")+" "+fmt(words),
        "data-day":n,"data-level":level,style:place(row,col)});
      keys.set(n,key);
      grid.append(key);
    }
    choose(chosen);
    const counts = data.translations;
    content.replaceChildren(
      h("section.metrics", null,
        metric("usage_words", fmt(data.words)),
        metric("usage_saved", data.saved === null ? "·" : t("setup_mins", { m: data.saved }), t("usage_baseline")),
        metric("usage_speed", fmt(data.speed), t("usage_timed", { n: data.timed })),
        metric("usage_count", fmt(data.count)),
        metric("usage_streak", fmt(data.streak), t("usage_longest", { n: data.longest }))),
      h("section.activity", null, h("h2", null, t("usage_activity")), grid,
        h("div.legend", null, t("usage_less"), [0,1,2,3,4].map(level => h("i.day", { "data-level": level })), t("usage_more")), card),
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
