import { picker } from "../picker.js";
import { h, formatBytes } from "../dom.js";
import { invoke, bufferedEvents } from "../ipc.js";
import { t, getLanguage, modelName } from "../i18n.js";
import { strain } from "../model-fit.js";

export function recommendedModel(model, hardware) {
  // Never one this computer struggles with.
  if (strain(model, hardware)) return false;
  // Ribbon and GigaAM need no graphics card; GigaAM is the most accurate on Russian and English.
  if (model.id === "ribbon-1" || model.id === "gigaam-ml-2") return true;
  if (!hardware) return model.recommended;
  if (!model.id.startsWith("edit-")) {
    return model.id === hardware.recognition ||
      (model.id === "large-v3-turbo" && hardware.vram_mb >= 4096);
  }
  return model.id === hardware.editor ||
    (model.id === "edit-qwen-4" && hardware.editor === "edit-ow-4");
}

/** The cleanup model to select: the user's own choice, then one already on disk, then the recommended one. */
export function editorModel(chosen, models, hardware) {
  if (chosen) return chosen;
  const ready = models.filter(m => m.id.startsWith("edit-") && (m.installed || m.checking));
  return (ready.find(m => m.id === hardware.editor) || ready[0])?.id || hardware.editor;
}

export async function setupModels(app) {
  const hardware = app.status.hardware;
  const dialog = h("dialog.model-setup", { "aria-labelledby": "setup-heading" });
  const status = h("p.setup-note", { role: "status" }, t("setup_wait"));
  const progress = h("progress", { max: 1, hidden: true });
  const start = h("button.btn.primary", { type: "button", disabled: true });
  const skip = h("button.btn", { type: "button" }, t("setup_skip"));
  function modelChoice(label) {
    const field = { value:"" };
    const menu = picker({label:t(label),options:[],wholeRows:true,onChange:value=>{
      field.value=value;
      refresh();
    }});
    const button=menu.el.querySelector("button");
    button.disabled=true;
    return Object.assign(field,{menu,button});
  }
  const speech = modelChoice("s_engine");
  const editor = modelChoice("ai_cleanup");
  const size = n => formatBytes(n, getLanguage());
  const field = (label, el) => h("div.setup-field", null, t(label), el.menu.el);
  dialog.append(h("h1", {id:"setup-heading"}, t("choose_local")), h("p", null,t("setup_intro")),
    h("p.setup-device",null, [hardware.gpu, hardware.threads + " " + t("setup_threads"), Math.round(hardware.ram_mb/1024)+"\u00a0GB\u00a0RAM"].filter(Boolean).join(" · ")),
    field("s_engine",speech), field("ai_cleanup",editor),
    progress,status,h("div.setup-actions",null,skip,start));
  document.body.append(dialog);
  dialog.showModal();
  const events = bufferedEvents();
  let models = [], busy = false, current = null, total = 0, finished = 0;
  let queue = [];
  function close() { speech.menu.close(); editor.menu.close(); events.dispose(); dialog.close(); dialog.remove(); }
  function toggle(value) {
    busy = speech.button.disabled = editor.button.disabled = value;
    progress.hidden = !value;
    skip.textContent = t(value ? "cancel" : "setup_skip");
    start.disabled = value || !speech.value;
  }
  function refresh() {
    const bytes = models.filter(m => !m.installed && [speech.value,editor.value].includes(m.id)).reduce((sum,m) => sum + m.size_bytes,0);
    start.textContent = t(bytes ? "setup_install" : "setup_ready");
    status.textContent = bytes ? t("download") + " · " + size(bytes) : t("setup_privacy");
    toggle(false);
  }
  function fail(error) {
    current=null;
    refresh();
    status.textContent = t(error?.code || "download_failed");
  }
  async function next() {
    if (!busy) return;
    current = queue.shift();
    if (!current) {
      skip.disabled=true;
      const saved = await app.update({setup_complete:true, engine:"local", local_model:speech.value, device:"auto",
        ai_cleanup:{enabled:!!editor.value,local_model:editor.value || null}});
      skip.disabled=false;
      if (saved) {close();app.go("home");}
      else fail({code:"invalid_setting"});
      return;
    }
    const id=current.id;
    status.textContent=t("download")+" · "+modelName(id);
    try { await invoke("download_model",{id}); } catch (e) { if(current?.id===id) fail(e); }
  }
  events.on("model_progress", ({id,downloaded_bytes})=>{
    if(current?.id===id) progress.value=(finished+downloaded_bytes)/total;
  });
  events.on("model_done", ({id})=>{
    const model=models.find(m=>m.id===id);
    if(model) model.installed=true;
    if(current?.id===id) {finished+=current.size_bytes;next();}
  });
  events.on("model_failed",({id,error_key})=>{
    if(current?.id===id) fail({code:error_key});
  });
  skip.onclick=async()=>{
    if (busy) {
      if (!current) return;
      const id=current.id;
      current=null;
      try{await invoke("cancel_download",{id});} catch(e){app.toastError(e);}
      refresh();
    } else {
      start.disabled=skip.disabled=true;
      if (await app.update({setup_complete:true})) close();
      else {skip.disabled=false;refresh();}
    }
  };
  dialog.oncancel=e=>{e.preventDefault();skip.click();};
  start.onclick=()=>{
    queue=[speech.value,editor.value].map(id=>models.find(m=>m.id===id)).filter(m=>m&&!m.installed);
    total=queue.reduce((sum,m)=>sum+m.size_bytes,0);
    finished=progress.value=0;
    toggle(true);
    next();
  };
  try {
    await events.ready();
    models=await invoke("list_models");
    if (!dialog.isConnected) return;
    function fill(field, editing, preferred) {
      const options=models.filter(m=>m.id.startsWith("edit-")===editing).map(m=>({
        value:m.id, label:modelName(m.id),
        hint:[m.installed?t("setup_active"):size(m.size_bytes),recommendedModel(m,hardware)?t("recommended"):null,
          strain(m,hardware)&&t("fit_"+strain(m,hardware))]
          .filter(Boolean).join(" · ")
      }));
      if (editing) options.push({value:"",label:t("setup_opt")});
      field.value=options.some(o=>o.value===preferred) ? preferred : editing ? "" : options[0]?.value || "";
      field.menu.setOptions(options,field.value);
    }
    fill(speech,false,hardware.recognition);
    const chosen=app.settings.ai_cleanup.local_model;
    fill(editor,true,hardware.ram_mb<6144&&!chosen?"":editorModel(chosen,models,hardware));
    events.flush();
    refresh();
  } catch(e){fail(e);}
}
