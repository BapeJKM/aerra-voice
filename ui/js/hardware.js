// The model and the device it runs on, with the maker's logo, at the foot of the menu.

import { t, modelName } from "./i18n.js";
import { h } from "./dom.js";

/** The maker by the name of the device. The processor name is not reported yet, so a CPU stays neutral. */
export function vendorOf(name, cpu = false) {
  if (/\b(intel|arc|iris|xeon|pentium|celeron)\b/i.test(name)) return "intel";
  if (/\b(amd|ryzen|radeon|athlon|threadripper|epyc)\b/i.test(name)) return "amd";
  if (!cpu && /\b(nvidia|geforce|quadro|rtx|gtx)\b/i.test(name)) return "nvidia";
  return "generic";
}

export function renderHardware(element, { settings, status }) {
  const local = status.engine === "local";
  const cpu = status.gpu?.backend === "cpu";
  const name = local ? (cpu ? status.hardware?.cpu : status.gpu?.name) || "" : "";
  const label = t(local ? "local_model" : "engine_openrouter");
  const model = local ? modelName(settings.local_model) : settings.cloud_model.split("/").pop();
  const device = local ? name || (cpu ? "CPU" : "") : "";
  element.dataset.vendor = local ? vendorOf(name, cpu) : "cloud";
  element.title = [label, model, device].filter(Boolean).join(" · ");
  element.replaceChildren(h("span.device-logo", { "aria-hidden": "true" }),
    h("div", null, h("span", null, label), h("strong", null, model)),
    h("span.device", { hidden: !device }, device.replace(/^NVIDIA GeForce /i, "")));
}
