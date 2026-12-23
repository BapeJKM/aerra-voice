// Choices that belong to the interface alone: sounds, the keyboard they come from and the winter look.
// They stay in this program's web storage, like the caption style. The backend does not need them.

const KEY = "av.look";
const defaults = { sounds: true, keyboard: "creamy", winter: true };
const listeners = new Set();

function read() {
  let saved = null;
  try { saved = JSON.parse(localStorage.getItem(KEY)); } catch { /* Storage is optional. */ }
  const next = { ...defaults };
  for (const [name, value] of Object.entries(saved || {})) if (typeof value === typeof defaults[name]) next[name] = value;
  return next;
}
let values = read();

export const look = {
  get: (name) => values[name],
  set(name, value) {
    values = { ...values, [name]: value };
    try { localStorage.setItem(KEY, JSON.stringify(values)); } catch { /* This session only. */ }
    for (const fn of listeners) fn(name, value);
  },
  on(fn) { listeners.add(fn); return () => listeners.delete(fn); },
};
// The translation windows follow what was chosen in the main one.
window.addEventListener("storage", (e) => {
  if (e.key !== KEY) return;
  const before = values;
  values = read();
  for (const name of Object.keys(values)) if (values[name] !== before[name]) for (const fn of listeners) fn(name, values[name]);
});
