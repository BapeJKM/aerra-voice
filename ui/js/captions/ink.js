// Input-transparent, command-free mirror. Use only text nodes and a fixed
// set of caption variables. Coordinates come from the layout window in pixels.
window.drawCaptions = lines => {
  const keys = ["size", "stroke", "weight", "color", "bg"];
  const nodes = lines.map(({text, rect, style}) => {
    const node = document.createElement("div");
    node.className = "cc-text";
    node.dir = "auto";
    node.textContent = text;
    keys.forEach((key, i) => node.style.setProperty("--cap-" + key, style[i]));
    const [left, top, width, height] = rect.map(v => v / devicePixelRatio + "px");
    Object.assign(node.style, { position:"absolute", left, top, width, height,
      textWrap:"wrap", whiteSpace:"pre-line", maxHeight:"none", overflow:"hidden" });
    return node;
  });
  document.body.replaceChildren(...nodes);
};
if (window.pendingCaptions) {
  window.drawCaptions(window.pendingCaptions);
  delete window.pendingCaptions;
}
