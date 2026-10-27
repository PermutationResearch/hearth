import { ImageAddon } from "@xterm/addon-image";
import type { Terminal } from "@xterm/xterm";

/** Load before opening: the image renderer initializes with the terminal. */
export function loadTerminalImages(term: Terminal): ImageAddon {
  const images = new ImageAddon();
  term.loadAddon(images);
  return images;
}
