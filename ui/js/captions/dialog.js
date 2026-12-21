import { transcripts } from "./transcript.js";
import { h, segmented, switchInput } from "../dom.js";
import { errorText, getLanguage, modelName, t } from "../i18n.js";
import { invoke, isMock, listen } from "../ipc.js";
import { picker } from "../picker.js";
import { speechLanguages } from "../pages/settings.js";
import { translationControls, modelPicker, routerId } from "../translate-models.js";
import { blocks, button, editor, glyph, paint, readStyle, newer } from "./controls.js";

export async function setupCaptions(app) {
  const launcher = document.getElementById("open-captions");
  const dialog = document.getElementById("captions");
  let status, languageMenu, language, style, refresher, pressing = false, request = 0;
  // Session choices, kept while the dialog stays open: speech model, what to show, translation language.
  let readAloud = false, model, show = "original", target, speechModels = [], targets = [];
  // Phrases are short and must keep up with speech: the fastest pinned model by default.
  let translateModel = "@preset/gpt-luna";
  let engine = "local", cloudModel, efforts;
  window.addEventListener("pointerup", () => { pressing = false; });
  window.addEventListener("pointercancel", () => { pressing = false; });
  // The approved design opens on programs. Each tab keeps its own exact selection.
  let group = "apps";
  const selected = { apps: undefined, mic: undefined, monitor: "system", tab: "tab" };
  const lists = { apps: [], mic: [], monitor: [], tab: [] };
  // These models detect the language themselves and accept no language.
  const automatic = (id = model) => engine === "local" && /^(parakeet-|ribbon-1$|nemotron-35$|gigaam-ml-2$)/.test(id);
  function label() {
    launcher.replaceChildren(glyph("captions"), t("cc_title"));
    dialog.setAttribute("aria-label", t("cc_title"));
  }
  function state(next) {
    if (!newer(status, next)) return;
    status = next;
    if (dialog.open) {
      if (next.phase === "off") load();
      else if (!review.update(next)) manage();
    }
  }
  const review = transcripts(dialog, mount, load, command);
  await listen("caption_log_changed", review.changed);
  await listen("caption_review", ({session}) => {
    if (session === status?.session && status.phase !== "off") manage();
  });
  await listen("caption_state", state);
  state(await invoke("caption_status"));
  if (isMock) {
    const { attach } = await import("./overlay.js");
    const host = h("div.cc-window.cc-mock");
    document.body.append(host);
    await attach(host);
  }
  let checkReady;
  let statusModel = app.settings.local_model;
  label();
  app.on(kind => {
    if (kind === "status") {
      statusModel = app.settings.local_model;
      checkReady?.();
      return;
    }
    if (kind !== "settings") return;
    if (statusModel !== app.settings.local_model) statusModel = null;
    label();
    if (dialog.open && status.phase === "off" && dialog.dataset.view === "picker") load();
  });
  launcher.hidden = false;
  launcher.addEventListener("click", () => {
    // Paid speech recognition must be selected afresh when opening a new dialog.
    engine = "local";
    show = "original";
    readAloud = false;
    if (status.phase === "off") load();
    else {
      manage();
      command("restore");
    }
  });
  dialog.addEventListener("close", () => {
    if (dialog.open) return; // A queued close can arrive after a rapid reopen.
    request++;
    checkReady = null;
    review.close();
    clearInterval(refresher);
    languageMenu?.close();
    launcher.focus({ preventScroll: true });
    model = undefined;
  });
  dialog.addEventListener("cancel", e => {
    if (dialog.dataset.view === "archive" || dialog.dataset.view === "saved") {
      e.preventDefault();
      if (dialog.dataset.view === "archive") load();
      else review.archive();
    } else if (dialog.dataset.view === "style") {
      e.preventDefault();
      select();
    }
  });

  function mount(view, title, ...content) {
    languageMenu?.close();
    dialog.dataset.view = view;
    const heading = h("h1", { tabindex: -1 }, t(title));
    dialog.replaceChildren(h("div.cc-head", null,
      view === "style" ? button("icon-btn", "back", t("cc_back"), select, true) : glyph("captions"),
      heading, button("icon-btn", "x", t("cc_close"), () => dialog.close(), true)), ...content.filter(Boolean));
    if (!dialog.open) dialog.showModal();
    dialog.scrollTop = 0;
    heading.focus({ preventScroll: true });
  }
  function command(action) {
    invoke("control_captions", { session: status.session, action }).catch(app.toastError);
  }
  function manage() {
    clearInterval(refresher);
    request++;
    review.read(status);
  }
  let modelsReady = false;
  function load() {
    review.close();
    style = readStyle();
    lists.apps = lists.mic = null;
    lists.tab = [{ id:"tab", name:t("cc_tab") }];
    lists.monitor = [{ id:"system", name:t("cc_system") }];
    cloudModel ??= app.settings.cloud_model;
    efforts ??= { ...app.settings.translate.reasoning };
    targets = [...new Set([...app.settings.translate.favorites, app.settings.translate.target, target].filter(Boolean))];
    target ??= app.settings.translate.target;
    modelsReady = false;
    model ??= app.settings.local_model;
    // The dictation language says nothing about a video. Inherit it only for models that need one.
    language ??= automatic() ? "auto" : app.settings.language;
    select();
  }
  function preview() {
    const stage = h("div.cc-scene.cc-example");
    stage.refresh = () => {
      stage.replaceChildren(...blocks(style, show).map(kind => {
        const english = target?.startsWith("English");
        const other = english === (getLanguage() === "en");
        const swap = other ? kind === "original" : kind === "translation";
        const sample = h("div.cc-text", { "data-block":kind }, t(show === "both" && swap ? "cc_example_other" : "cc_example"));
        paint(sample, style[kind]);
        return sample;
      }));
    };
    stage.refresh();
    return stage;
  }
  function customize() {
    const stage = preview();
    mount("style", "cc_style", stage, editor(style, show, stage.refresh),
      h("div.cc-footer", null, show === "both" && h("p.cc-note", null, t("cc_drag_help")),
        button("btn.primary", "check", t("cc_done"), select)));
  }
  function select() {
    const id = ++request;
    const current = () => id === request && dialog.open && status.phase === "off" && dialog.dataset.view === "picker";
    const pending = new Set();
    let starting = false;
    let modelError;
    let selectedReady = false;
    const contextLabel = t("cc_context");
    const contextToggle = switchInput(false, () => {}, contextLabel);
    const consent = contextToggle.querySelector("input");
    consent.id = "cc-share-context";
    const contextRow = h("div.cc-context", null,
      h("label", { for: consent.id }, contextLabel), contextToggle);
    const tabs = h("div.cc-tabs", { role: "group", "aria-label": t("cc_source") });
    const cards = h("div.cc-sources", { role: "group" });
    const hint = h("div.cc-info", { role: "status" });
    for (const [icon, key] of [["apps","cc_apps"], ["tab","cc_tab"], ["mic","s_mic"], ["monitor","cc_monitor"]]) {
      const tab = button("cc-tab", icon, t(key), () => {
        // Choosing the open tab again refreshes its list.
        if (group === icon) return load();
        consent.checked = false;
        group = icon;
        syncShow();
        render();
        fetchSource();
      });
      tab.dataset.group = icon;
      tab.title = t(icon === "tab" ? "cc_tab_hint" : icon === "monitor" ? "cc_system_hint" : "cc_refresh");
      tabs.append(tab);
    }
    const start = button("btn.primary.cc-start", "play", t("cc_start"), async () => {
      const source = lists[group]?.find(item => item.id === selected[group]);
      if (!source || start.disabled) return;
      starting = start.disabled = true;
      try {
        await invoke("start_captions", { kind: { apps: "app", tab: "tab", mic: "microphone", monitor: "system" }[group],
          share_context: show !== "original" && consent.checked,
          read_aloud: readAloud, device: source.id, source: source.name, language, engine,
          model: engine === "local" ? model : null,
          cloud_model: engine === "openrouter" ? cloudModel : null,
          effort: show === "original" ? null : translatorMenu.level(),
          show, target: show === "original" ? null : target,
          translate_model: show === "original" || offline ? null : translateModel });
        dialog.close();
      } catch (e) {
        starting = false;
        if (!current()) return;
        render();
        hint.replaceChildren(errorText(e));
        if (e?.code === "app_closed" || e?.code === "model_checking") {
          statusModel = null;
          load();
        }
      }
    });
    function detail(item) {
      if (group === "monitor") return t("cc_system_card");
      if (group === "mic") return item.is_default && t("mic_default");
      return t(item.browser ? "cc_all_tabs" : item.audible ? "cc_app_sound" : "cc_app_quiet");
    }
    // Fetch only the active source. A late reply cannot replace another tab or a reopened dialog.
    async function fetchSource() {
      const key = group;
      if (lists[key] || pending.has(key)) return;
      pending.add(key);
      try {
        const items = await invoke(key === "apps" ? "list_caption_apps" : "list_microphones");
        if (!current()) return;
        lists[key] = items;
        if (key === "mic") selected.mic ??= app.settings.microphone || items.find(m => m.is_default)?.id || items[0]?.id;
        else selected.apps ??= items[0]?.id;
        if (group === key) render();
      } catch (e) {
        if (!current()) return;
        lists[key] = [];
        if (group === key) render();
      } finally { pending.delete(key); }
    }
    // Programs start and stop playing while the picker is open. Keep the list current without
    // moving the selection or the keyboard focus.
    clearInterval(refresher);
    let busy = false;
    cards.addEventListener("pointerdown", () => { pressing = true; });
    refresher = setInterval(async () => {
      // One request at a time, and never re-render under a pressed card.
      if (group !== "apps" || !lists.apps || busy || pressing || !current() || document.hidden) return;
      busy = true;
      const apps = await invoke("list_caption_apps").catch(() => null);
      busy = false;
      if (!apps || !current() || group !== "apps" || pressing) return;
      const key = list => list.map(a => a.id + a.audible).join();
      if (key(apps) === key(lists.apps)) return;
      lists.apps = apps;
      selected.apps ??= apps[0]?.id;
      if (group !== "apps") return;
      const active = document.activeElement;
      const onCard = cards.contains(active) ? active.dataset.id : null;
      const onHint = hint.contains(active);
      render();
      // Keep the keyboard where it was: the same card, the refresh link, or the selected card.
      const target = (onCard && cards.querySelector(`[data-id="${CSS.escape(onCard)}"]`))
        || (onHint && hint.querySelector("button"))
        || ((onCard || onHint) && (cards.querySelector('[aria-pressed="true"]') || cards.firstElementChild));
      target?.focus({ preventScroll: true });
    }, 2000);
    function syncStart() {
      const missing = !lists[group]?.some(item => item.id === selected[group]);
      start.disabled = starting || missing || (engine === "local" &&
        (modelsReady ? !speechModels.length : !selectedReady));
      return missing;
    }
    function render() {
      for (const tab of tabs.children) tab.setAttribute("aria-pressed", String(tab.dataset.group === group));
      const appTab = tabs.querySelector('[data-group="apps"]');
      appTab.lastChild.textContent = t("cc_apps") + (lists.apps?.length ? " (" + lists.apps.length + ")" : "");
      const list = lists[group] || [];
      cards.dataset.group = group;
      const missing = syncStart();
      cards.setAttribute("aria-label", t({ apps: "cc_apps", tab: "cc_tab", mic: "s_mic", monitor: "cc_monitor" }[group]));
      cards.setAttribute("aria-busy", String(!lists[group]));
      if (!lists[group]) {
        cards.replaceChildren();
        hint.replaceChildren(t("alt_loading"));
        return;
      }
      if (group === "tab") {
        cards.replaceChildren(h("div.cc-tab-help", null, glyph("tab"),
          h("div", null, h("strong", null, "Aerra Translator"), h("p.cc-note", null, t("cc_tab_hint")))));
        hint.replaceChildren(glyph("info"), t("cc_tab_only"));
        return;
      }
      const message = group === "monitor" ? "cc_system_only"
        : group === "mic" ? (missing ? "no_microphone" : "cc_only")
        : !list.length ? "cc_no_apps" : missing ? "cc_app_gone"
        : list.find(item => item.id === selected.apps).audible ? "cc_app_only" : "cc_app_wait";
      hint.replaceChildren(glyph("info"), t(message));
      if (missing) hint.append(button("link-btn.cc-refresh", null, t("cc_refresh"), load));
      cards.replaceChildren(...list.map((item, i) => {
        const active = selected[group] === item.id;
        const icon = group !== "apps" ? glyph(group === "mic" ? "mic" : "monitor")
          : item.icon ? h("img", { src: item.icon, alt: "", width: 32, height: 32 }) : glyph("apps");
        return h("button.cc-device", { type: "button", title: [item.name, detail(item)].filter(Boolean).join(" · "), "data-id": item.id, "aria-pressed": String(active), onclick: () => {
          if (selected[group] !== item.id) consent.checked = false;
          selected[group] = item.id;
          render();
          cards.children[i].focus({ preventScroll: true });
        } }, icon, h("span.cc-device-copy", null,
          h("strong", null, item.name), h("small", null, item.name.length <= 18 ? detail(item) || "" : "")),
          active && glyph("check"));
      }));
    }
    render();
    // Choosing a language never changes the model, and choosing a model never changes the language.
    // Models that detect speech themselves ignore it, but the translation still uses it.
    const note = h("p.cc-note.cc-field-note", { role: "status" });
    function explain() {
      note.textContent = !automatic() ? ""
        : t(language !== "auto" && show !== "original" ? "cc_auto_source" : "cc_auto_only");
    }
    const modelOptions = () => (modelsReady && speechModels.length ? speechModels : [model]).map(id => ({ value: id, label: modelName(id) }));
    // The model sits where the footer named it: the same words, now a choice.
    const modelMenu = picker({ label: t("cc_model"), value: model, options: modelOptions(),
      buttonLabel: option => t("cc_recognition", { model: option.label }),
      onChange: value => {
        consent.checked = false;
        model = value;
        explain();
      } });
    languageMenu = picker({ label: t("s_rec_language"), value: language, search: true,
      options: speechLanguages(),
      onChange: value => {
        consent.checked = false;
        language = value;
        explain();
      } });
    const targetMenu = picker({ label: t("cc_target"), value: target, search: true, wholeRows: true,
      options: targets.map(name => ({ value: name, label: name })),
      onOpen: async () => {
        const languages = await invoke("list_translate_languages").catch(() => []);
        if (!current()) return;
        targets = [...new Set([...app.settings.translate.favorites, ...languages, target])];
        targetMenu.setOptions(targets.map(name => ({ value:name, label:name })), target);
      },
      onChange: value => { consent.checked = false; target = value; example.refresh(); } });
    const targetField = h("div.cc-field", null, t("cc_target"), targetMenu.el);
    const offline = app.settings.translate.local_model;
    const translatorMenu = translationControls(offline || translateModel, efforts, (id, level) => {
      translateModel = id;
      if (level) efforts[id] = level;
    }, true);
    const translatorField = h("div.cc-field", null, t("cc_translator"),
      h("div.cc-model-row", null, translatorMenu.el, translatorMenu.effort));
    const cloud = modelPicker({
      label:t("s_cloud_model"), value:cloudModel, valid:routerId,
      command:"list_cloud_models", onChange:id => { cloudModel = id; },
      buttonLabel: option => t("cc_recognition", { model: option.label }),
      map:m => ({value:m.id, label:m.name, hint:m.price_label}),
    });
    const keyNote = h("p.cc-note.cc-cost", {role:"status"});
    const example = preview();
    function syncShow() {
      // Original captions are not translated: keep the fields in place, but out of reach.
      targetField.inert = translatorField.inert = show === "original";
      contextRow.hidden = !!offline || show === "original";
      if (contextRow.hidden) consent.checked = false;
      example.refresh();
      keyNote.textContent = [engine === "openrouter" && t("cc_cloud_cost"),
        show !== "original" && !offline && t("cc_translation_cost"),
        readAloud && t(show === "original" ? "cc_read_original" : "cc_read_translation"),
        readAloud && group === "mic" && t("cc_headphones")].filter(Boolean).join(" ");
    }
    const speech = h("div.cc-model");
    function syncSpeech() {
      const local = engine === "local";
      const element = local ? modelMenu.el : cloud.el;
      if (speech.firstChild !== element) speech.replaceChildren(element);
      modelMenu.el.querySelector("button").disabled = !modelsReady || !speechModels.length;
      languageMenu.el.querySelector("button").disabled = local && !modelsReady;
      syncStart();
      if (!local) cloud.load();
      if (local && (modelError || (modelsReady && !speechModels.length))) {
        note.replaceChildren(modelError || t("model_missing"), " ", button("link-btn.cc-refresh", null, t("cc_refresh"), load));
      } else explain();
      syncShow();
    }
    const provider = segmented(["local","openrouter"].map(value =>
      ({value,label:t("engine_" + value)})), engine, value => {
        consent.checked = false;
        engine = value;
        syncSpeech();
      }, t("s_engine"));
    syncSpeech();
    const modes = segmented(["original", "translation", "both"].map(value =>
      ({ value, label: t("cc_" + value) })), show, value => { show = value; syncSpeech(); }, t("cc_show"));
    const appearance = button("link-btn", "settings", t("cc_style"), customize);
    const previewHead = h("div.cc-preview-head", null, h("h2", null, t("cc_preview")), appearance);
    mount("picker", "cc_title", tabs, cards, h("div.cc-status-line", null, hint, previewHead),
      h("div.cc-options.cc-options-grid", null,
        h("div.cc-field", null, t("s_rec_language"), languageMenu.el, note),
        h("div.cc-field", null, t("cc_show"), modes),
        targetField, translatorField),
      h("div.cc-sharing", null, keyNote, contextRow),
      example,
      h("div.cc-footer", null, provider, speech, start));
    // The native status already verifies the current local model. Other models
    // can still be hashing when this source is ready. Start rechecks the files.
    checkReady = () => {
      if (!current() || modelsReady || modelError) return;
      const ready = app.settings.engine === "local" && model === statusModel && model === app.settings.local_model &&
        app.status.engine === "local" && app.status.engine_ready;
      if (ready === selectedReady) return;
      selectedReady = ready;
      if (engine === "local") syncSpeech();
    };
    checkReady();
    fetchSource();
    if (!modelsReady) {
      // Show the dialog synchronously. Do not start with an unverified local model.
      invoke("list_models", { editing: false }).then(models => {
        if (!current()) return;
        speechModels = models.filter(m => m.installed).map(m => m.id);
        const preferred = model ?? app.settings.local_model;
        model = speechModels.includes(preferred) ? preferred : speechModels[0] ?? app.settings.local_model;
        modelsReady = true;
        modelMenu.setOptions(modelOptions(), model);
        if (engine === "local") syncSpeech();
      }).catch(e => {
        if (!current()) return;
        modelError = errorText(e);
        selectedReady = false;
        if (engine === "local") syncSpeech();
      });
    }
    const label = t("cc_speech");
    const toggle = switchInput(readAloud, value => { readAloud = value; syncShow(); }, label);
    toggle.querySelector("input").id = "cc-read-aloud";
    const voice = app.settings.translate.speech_model || t("speech_builtin");
    dialog.querySelector(".cc-head h1").after(h("div.cc-read", { title: voice },
      h("label", { for:"cc-read-aloud" }, label), toggle));
    dialog.querySelector(".cc-head .cc-read").after(
      button("icon-btn.cc-history", "history", t("cc_archive"), () => {
        request++;
        clearInterval(refresher);
        review.archive();
      }, true));
  }
}
