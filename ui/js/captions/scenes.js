// Pictures for the TV screen and sample phrases for its preview. Static trusted markup, one scene for each kind of source.
// The photographs in icons/tv are rendered by docs/prototypes/redesign/scenes. The windows around them are drawn here.

export const scenes = (() => {
  const text = (x, y, size, fill, words, more = "") => `<text x="${x}" y="${y}" font-size="${size}" fill="${fill}" ${more}>${words}</text>`;
  const photo = (name, x, y, w, h, more = "") => `<image href="icons/tv/${name}.webp" x="${x}" y="${y}" width="${w}" height="${h}" preserveAspectRatio="xMidYMid slice" ${more}/>`;
  const line = (d, color, width = 2.4) => `<path d="${d}" fill="none" stroke="${color}" stroke-width="${width}" stroke-linecap="round" stroke-linejoin="round"/>`;
  const svg = (body) => `<svg class="tv-window" viewBox="0 0 960 540" preserveAspectRatio="xMidYMid slice">${body}</svg>`;
  const bars = (n, cls) => `<div class="${cls}">` + Array.from({length:n}, (_, i) =>
    `<i style="--h:${Math.round(18 + 78 * Math.abs(Math.sin(i * .71) * Math.cos(i * .23 + .4)))}%;--t:${460 + (i * 137) % 420}ms;--d:-${(i * 211) % 900}ms"></i>`).join("") + "</div>";
  // A meeting with the cameras off: what a call mostly looks like.
  const person = (x, y, name, from, to, speaking) => `<g transform="translate(${x} ${y})"><rect width="452" height="186" rx="14" fill="url(#tv-tile-${name})"/>
    <defs><linearGradient id="tv-tile-${name}" x2=".7" y2="1"><stop stop-color="${from}" stop-opacity=".42"/><stop offset="1" stop-color="${to}" stop-opacity=".20"/></linearGradient>
    <linearGradient id="tv-face-${name}" x2=".6" y2="1"><stop stop-color="${from}"/><stop offset="1" stop-color="${to}"/></linearGradient></defs>
    ${speaking ? `<circle class="speaking" cx="226" cy="84" r="58" fill="${from}" opacity=".32"/><rect x="1.5" y="1.5" width="449" height="183" rx="13" fill="none" stroke="#8ab4ff" stroke-width="3"/>` : ""}
    <circle cx="226" cy="84" r="44" fill="url(#tv-face-${name})"/>${text(226, 99, 42, "#fff", name[0], 'text-anchor="middle" font-weight="500"')}
    <rect x="12" y="150" width="${46 + name.length * 9.5}" height="26" rx="8" fill="#0009"/>${text(38, 168, 15, "#f2f5fa", name)}
    ${line("M25 157v6m-4-2q0 6 4 6t4-6M25 167v3" + (speaking ? "" : "M19 157l12 13"), speaking ? "#8ab4ff" : "#ff8f87", 1.8)}</g>`;
  const task = (x, from, to, mark) => `<g transform="translate(${x} 498)"><rect width="32" height="32" rx="8" fill="url(#tv-task-${x})"/><defs><linearGradient id="tv-task-${x}" x2="0" y2="1"><stop stop-color="${from}"/><stop offset="1" stop-color="${to}"/></linearGradient></defs>${line(mark, "#fff", 2.2)}</g>`;
  const controls = (x, y, color) => line(`M${x} ${y + 5}h10M${x + 32} ${y}h10v10h-10zM${x + 64} ${y}l10 10m0-10-10 10`, color, 1.5);
  return {
    film: `<img class="pan" src="icons/tv/lake.webp" alt="">`,
    call: svg(`<rect width="960" height="540" fill="#15181e"/>
      ${text(24, 35, 17, "#eef2f8", "Weekly sync", 'font-weight="600"')}${text(134, 35, 15, "#98a2b3", "24:10")}
      ${line("M664 20v9m-6-3q0 7 6 7t6-7M664 33v4M712 21h15v13h-15zM727 26l7-4v11l-7-4M758 20h20v13h-12l-5 4v-4h-3zM807 33v-12m-5 5 5-5 5 5M797 37h20", "#dbe2ee", 1.9)}
      <rect x="846" y="13" width="90" height="32" rx="8" fill="#d5433f"/>${text(891, 34, 15, "#fff", "Leave", 'text-anchor="middle" font-weight="600"')}
      ${person(22, 60, "Anna", "#6d9bff", "#3559c8", true)}${person(486, 60, "Max", "#f0a45c", "#b85a2c")}${person(22, 260, "Olena", "#5cc7a6", "#23786a")}${person(486, 260, "Leo", "#b58cf2", "#6a43b8")}`),
    tab: svg(`${photo("stage", 0, 82, 960, 540)}<path d="M0 0h960v82H0z" fill="#1d2026"/><path d="M12 42V20q0-10 10-10h224q10 0 10 10v22z" fill="#343942"/><path d="M0 42h960v40H0z" fill="#343942"/>
      <circle cx="33" cy="26" r="8" fill="#ff5d55"/><path d="M30.5 22l6 4-6 4z" fill="#fff"/>${text(49, 31, 14, "#eef1f6", "How to start a talk")}${line("M234 22l8 8m0-8-8 8M278 26h12m-6-6v12", "#aab2c0", 1.7)}
      ${line("M34 62H20m6-6-6 6 6 6M56 62h14m-6-6 6 6-6 6M107 57a7 7 0 1 0 1 7m0-9v4h-4", "#c3cad6", 1.9)}<rect x="126" y="48" width="700" height="28" rx="14" fill="#1f232a"/>
      ${line("M145 61v-3a4 4 0 0 1 8 0v3m-10 0h12v8h-12z", "#aab2c0", 1.6)}${text(167, 67, 14, "#d5dbe6", "video.example/talks/how-to-start")}${controls(850, 21, "#aab2c0")}<circle cx="920" cy="62" r="11" fill="#7d8ea8"/>${text(920, 67, 13, "#fff", "H", 'text-anchor="middle" font-weight="600"')}
      <defs><linearGradient id="tv-shade" x2="0" y2="1"><stop stop-opacity="0"/><stop offset="1" stop-opacity=".72"/></linearGradient></defs><path d="M0 410h960v130H0z" fill="url(#tv-shade)"/>
      <path d="M22 505l14 8-14 8z" fill="#fff"/><path d="M58 509h5l7-6v20l-7-6h-5z" fill="#fff"/>${line("M75 508q5 5 0 10", "#fff", 2)}${text(94, 518, 14, "#fff", "12:04 / 18:40")}
      ${line("M868 505h22v16h-22zM872 512h5m4 0h5M872 516h9M914 509v-5h6m10 0h6v5m0 7v5h-6m-10 0h-6v-5", "#fff", 1.9)}`) + `<div class="tv-progress"></div>`,
    mic: `<img class="still" src="icons/tv/mic.webp" alt="">${bars(64, "tv-bars")}`,
    desktop: svg(`${photo("wall", 0, 0, 960, 540)}
      <g filter="url(#tv-drop)"><rect x="60" y="42" width="560" height="350" rx="10" fill="#1b1e24"/></g><defs><filter id="tv-drop" x="-20%" y="-20%" width="140%" height="150%"><feDropShadow dy="12" stdDeviation="14" flood-color="#04102c" flood-opacity=".5"/></filter>
      <clipPath id="tv-clip"><path d="M60 74h560v308q0 10-10 10H70q-10 0-10-10z"/></clipPath><clipPath id="tv-art"><rect x="672" y="156" width="196" height="196" rx="8"/></clipPath></defs>
      ${text(76, 63, 13.5, "#dfe5ef", "Frozen lake.mp4")}${controls(534, 53, "#c3cbd8")}<g clip-path="url(#tv-clip)">${photo("lake", 60, 74, 560, 318)}<path d="M60 340h560v52H60z" fill="#0009"/></g>
      <path d="M80 359l13 8-13 8z" fill="#fff"/>${line("M112 367h420", "#ffffff55", 4)}${line("M112 367h168", "#7fb0ff", 4)}<circle cx="280" cy="367" r="6.5" fill="#fff"/>${text(550, 372, 13, "#fff", "41:07")}
      <g filter="url(#tv-drop)"><rect x="650" y="112" width="240" height="334" rx="10" fill="#f7f8fb"/></g>${text(666, 136, 13.5, "#3d4656", "Music")}${controls(804, 126, "#667085")}
      <g clip-path="url(#tv-art)">${photo("stage", 610, 156, 320, 196)}</g>${text(672, 377, 16, "#1b2230", "Evening set", 'font-weight="600"')}${text(672, 396, 13, "#667085", "Live at the hall")}
      <path d="M763 412v18h4v-18zM773 412v18h4v-18zM742 414v14l-10-7zM730 414h2.5v14H730zM798 414v14l10-7zM808 414h2.5v14h-2.5z" fill="#2c3547"/>
      <path d="M0 488h960v52H0z" fill="#0c1a38" opacity=".78"/><g fill="#6fb1ff"><path d="M20 500h13v13H20zM35 500h13v13H35zM20 515h13v13H20zM35 515h13v13H35z"/></g>
      ${task(66, "#ffd36b", "#e79b2c", "M8 12h6l2 3h8v9H8z")}${task(108, "#5aa9ff", "#2360d8", "M16 8a8 8 0 1 0 .1 0M8 16h16M16 8q-7 8 0 16 7-8 0-16")}${task(150, "#ff8a7a", "#d2433f", "M13 10l9 6-9 6z")}${task(192, "#8fe0b4", "#2b9a6c", "M13 22v-11l9-2v11M13 22a2.5 2.5 0 1 1-5 0 2.5 2.5 0 1 1 5 0M22 20a2.5 2.5 0 1 1-5 0 2.5 2.5 0 1 1 5 0")}
      ${line("M806 516q8-8 16 0M810 520q4-4 8 0M836 510h5l6-5v18l-6-5h-5zM852 510q4 4 0 8", "#e8eefb", 1.8)}${text(936, 519, 14, "#eef3fc", "18:42", 'text-anchor="end"')}`),
  };
})();
// What the screen shows before a broadcast. The columns are en, ru, uk, es, de.
const SAMPLES = {
  film: ["The lake freezes from the edges inward.", "Озеро замерзает от берегов к середине.", "Озеро замерзає від берегів до середини.", "El lago se congela desde la orilla hacia el centro.", "Der See friert vom Ufer zur Mitte hin zu."],
  call: ["Can you hear me well?", "Меня хорошо слышно?", "Мене добре чути?", "¿Me escuchas bien?", "Hörst du mich gut?"],
  tab: ["Start with the problem, not with the tool.", "Начинайте с проблемы, а не с инструмента.", "Починайте з проблеми, а не з інструмента.", "Empieza por el problema, no por la herramienta.", "Fang mit dem Problem an, nicht mit dem Werkzeug."],
  mic: ["One, two, three, checking the microphone.", "Раз, два, три, проверяю микрофон.", "Раз, два, три, перевіряю мікрофон.", "Uno, dos, tres, probando el micrófono.", "Eins, zwei, drei, ich teste das Mikrofon."],
};
SAMPLES.desktop = SAMPLES.film;
const CODES = ["en", "ru", "uk", "es", "de"];
const NAMES = [/^English/, /^Russian$/, /^Ukrainian$/, /^Spanish/, /^German$/];

/** A phrase and its translation for the preview, as close to the chosen languages as the samples get. */
export function sample(scene, speech, target) {
  const row = SAMPLES[scene];
  const into = NAMES.findIndex((name) => name.test(target || ""));
  let from = CODES.indexOf(speech);
  if (from < 0) from = into === 0 ? 1 : 0;
  // A language without a sample is shown as English, or as Russian when the speech is English.
  const to = into >= 0 && into !== from ? into : from === 0 ? 1 : 0;
  return { original: row[from], translation: row[to] };
}
