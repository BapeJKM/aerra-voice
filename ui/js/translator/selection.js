// From aerra-translator/public/selection.js
/** The page selection when it lies wholly inside root (the output pane), trimmed; else "". */
export function elementSelection(root, selection) {
  if (!selection || selection.isCollapsed) return "";
  if (!root.contains(selection.anchorNode) || !root.contains(selection.focusNode)) return "";
  return selection.toString().trim();
}
