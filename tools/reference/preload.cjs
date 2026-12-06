// Runs before the app's scripts (contextIsolation off, capture window only). inkling registers
// its fonts through the FontFace API, which hides the source URL afterwards; record it so the
// freeze can write the faces back out as @font-face rules.
const Native = window.FontFace;
window.__kitFaces = [];
window.FontFace = function FontFace(family, source, descriptors = {}) {
  if (typeof source === "string") window.__kitFaces.push({ family, source, descriptors: { ...descriptors } });
  return new Native(family, source, descriptors);
};
window.FontFace.prototype = Native.prototype;
