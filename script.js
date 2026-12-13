// This interactive preview uses sample text only. It never requests microphone access.
(() => {
  const examples = {
    en: "Can we move tomorrow’s call to ten? I’ll send the updated invite.",
    uk: "Можемо перенести завтрашній дзвінок на десяту? Я оновлю запрошення.",
    ru: "Перенесём завтрашний звонок на десять? Я обновлю приглашение."
  };
  const languages = document.querySelectorAll(".samples button");
  const transcript = document.getElementById("transcript");
  const pill = document.getElementById("pill");
  const replay = document.getElementById("keycaps");
  const hint = document.getElementById("keyhint");
  const reduced = window.matchMedia("(prefers-reduced-motion: reduce)");
  let language = "en";
  let timer;

  function play(lang) {
    clearTimeout(timer);
    language = lang;
    for (const button of languages) button.setAttribute("aria-pressed", String(button.lang === lang));
    transcript.lang = lang;
    const words = examples[lang].split(" ");
    let count = reduced.matches ? words.length : 2;
    function frame() {
      const active = count < words.length;
      transcript.textContent = words.slice(0, count).join(" ");
      pill.classList.toggle("recording", active);
      replay.classList.toggle("pressed", active);
      hint.textContent = active ? "Dictating…" : "Replay demo";
      if (active) {
        count++;
        timer = setTimeout(frame, 190);
      }
    }
    frame();
  }

  for (const button of languages) button.addEventListener("click", () => play(button.lang));
  replay.addEventListener("click", () => play(language));
  reduced.addEventListener("change", () => play(language));
  play(language);
})();

// The selected screen always links to the full-resolution image.
(() => {
  const screen = document.getElementById("screen");
  const image = screen.querySelector("img");
  const buttons = document.querySelectorAll("[data-view]");
  if (/Mac/.test(navigator.platform)) {
    document.querySelector(".keycap").textContent = "Right Option";
  }
  for (const button of buttons) {
    button.addEventListener("click", () => {
      const label = button.querySelector("strong").textContent;
      const src = "assets/" + button.dataset.view + ".png";
      image.src = src;
      image.alt = "Aerra Voice " + label + " with sample data";
      screen.href = src;
      screen.setAttribute("aria-label", "Open the " + label + " screenshot at full size in a new tab");
      for (const other of buttons) other.setAttribute("aria-pressed", String(other === button));
    });
  }
})();
