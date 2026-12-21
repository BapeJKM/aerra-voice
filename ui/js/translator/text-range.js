// From aerra-translator/public/text-range.js
export function textOffset(root, node, offset) {
  const prefix = root.ownerDocument.createRange();
  prefix.selectNodeContents(root);
  prefix.setEnd(node, offset);
  return prefix.toString().length;
}
