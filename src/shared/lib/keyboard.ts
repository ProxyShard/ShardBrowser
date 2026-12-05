import { HOST_OS } from "./utils";

export { TEXT_INPUT_TYPES, keyboardIsTaken, overlayHasKeyboard } from "./keyboardOwner";

/** The platform's command modifier: Cmd on macOS, Ctrl elsewhere. */
export function isMod(e: KeyboardEvent): boolean {
  return HOST_OS === "macOS" ? e.metaKey : e.ctrlKey;
}

/** Shift+F10 or the Menu key: the keyboard's way to a context menu. */
export function isContextMenuKey(e: KeyboardEvent): boolean {
  return (e.shiftKey && e.key === "F10") || e.key === "ContextMenu";
}

/** Opens `el`'s own context menu from the keyboard (PC-006). macOS engines
 *  send no `contextmenu` for Shift+F10, so a list sends it itself, with no
 *  pointer (0,0), as Windows does: the kit menu host opens it under `el`,
 *  never at the window's corner. */
export function openContextMenuFromKeys(el: HTMLElement): void {
  el.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 0, clientY: 0 }));
}
