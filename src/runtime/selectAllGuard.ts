/**
 * VU-051: Ctrl+A selects the text of the field or log that has the focus, not
 * the whole window as it would on a web page.
 */
export function guardSelectAll(e: KeyboardEvent): void {
  if (!(e.ctrlKey || e.metaKey) || e.altKey || e.key.toLowerCase() !== "a") return;
  const t = e.target;
  if (t instanceof HTMLElement && (t.isContentEditable || t.matches("input, textarea"))) return;
  e.preventDefault();
}
