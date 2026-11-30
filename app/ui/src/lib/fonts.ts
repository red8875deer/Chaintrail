// The report fonts (ADR-0014): the app's Atkinson Hyperlegible typefaces (SIL OFL 1.1),
// bundled as data so the desktop app reads them without file or network access.

import boldExt from "@fontsource/atkinson-hyperlegible-next/files/atkinson-hyperlegible-next-latin-ext-700-normal.woff?inline";
import boldLatin from "@fontsource/atkinson-hyperlegible-next/files/atkinson-hyperlegible-next-latin-700-normal.woff?inline";
import regularExt from "@fontsource/atkinson-hyperlegible-next/files/atkinson-hyperlegible-next-latin-ext-400-normal.woff?inline";
import regularLatin from "@fontsource/atkinson-hyperlegible-next/files/atkinson-hyperlegible-next-latin-400-normal.woff?inline";
import monoExt from "@fontsource/atkinson-hyperlegible-mono/files/atkinson-hyperlegible-mono-latin-ext-400-normal.woff?inline";
import monoLatin from "@fontsource/atkinson-hyperlegible-mono/files/atkinson-hyperlegible-mono-latin-400-normal.woff?inline";
import type { FontFiles } from "./pdf";

/** A `data:` URL's bytes. */
function bytes(dataUrl: string): Uint8Array {
  const bin = atob(dataUrl.slice(dataUrl.indexOf(",") + 1));
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i += 1) out[i] = bin.charCodeAt(i);
  return out;
}

export function fontFiles(): FontFiles {
  return {
    regular: [bytes(regularLatin), bytes(regularExt)],
    bold: [bytes(boldLatin), bytes(boldExt)],
    mono: [bytes(monoLatin), bytes(monoExt)],
  };
}
