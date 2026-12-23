/** F5, Ctrl+R and Ctrl+Shift+R reload the WebView; the editor would forget its open files. */
export function isReloadKey(e: Pick<KeyboardEvent, "key" | "ctrlKey" | "metaKey" | "altKey">): boolean {
  if (e.altKey) return false;
  return e.key === "F5" || ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "r");
}
