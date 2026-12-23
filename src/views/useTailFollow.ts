/**
 * TR-004: the sequential Trace follows the newest row until the user scrolls
 * up. Following is the view's own state, not "is the scroller at the bottom":
 * under live traffic rows arrive between a scroll and the check of where it
 * ended, so WebKitGTK never counted as at the bottom and the list stayed put.
 */
import { useCallback, useEffect, useLayoutEffect, useRef, useState, type RefObject } from "react";
import type { TableVirtuosoHandle } from "react-virtuoso";

/** Within this of the end, a release or a downward wheel resumes following. */
const AT_END_PX = 48;
const UP_KEYS = new Set(["ArrowUp", "PageUp", "Home"]);

export function useTailFollow(
  enabled: boolean,
  virtuosoRef: RefObject<TableVirtuosoHandle | null>,
  wrapRef: RefObject<HTMLElement | null>,
  rows: { readonly length: number },
  /** Anything that means the user is reading a row (an open detail, a jump). */
  hold: unknown,
): { following: boolean; follow: () => void } {
  const [following, setFollowing] = useState(true);
  const length = useRef(rows.length);
  length.current = rows.length;

  const toEnd = useCallback(() => {
    if (length.current > 0) virtuosoRef.current?.scrollToIndex({ index: length.current - 1, align: "end" });
  }, [virtuosoRef]);

  const follow = useCallback(() => {
    setFollowing(true);
    toEnd();
  }, [toEnd]);

  // Choosing Sequential starts at the newest row.
  useEffect(() => {
    if (enabled) setFollowing(true);
  }, [enabled]);

  useEffect(() => {
    if (hold) setFollowing(false);
  }, [hold]);

  useLayoutEffect(() => {
    if (!enabled || !following) return undefined;
    toEnd();
    // Again once the new rows are laid out, so a stopped session ends on its last row.
    const settled = setTimeout(toEnd, 120);
    return () => clearTimeout(settled);
  }, [enabled, following, rows, rows.length, toEnd]);

  useEffect(() => {
    const el = wrapRef.current;
    if (!el || !enabled) return undefined;
    const scroller = () => el.querySelector<HTMLElement>("[data-virtuoso-scroller]");
    const atEnd = () => {
      const s = scroller();
      return !!s && s.scrollHeight - s.clientHeight - s.scrollTop <= AT_END_PX;
    };
    let onScrollbar = false;
    const wheel = (e: WheelEvent) => {
      if (e.deltaY < 0) setFollowing(false);
      else if (e.deltaY > 0 && atEnd()) setFollowing(true);
    };
    const down = (e: PointerEvent) => {
      // A press on the scroller itself is a press on its scrollbar.
      onScrollbar = e.target === scroller();
      if (onScrollbar) setFollowing(false);
    };
    const up = () => {
      if (onScrollbar && atEnd()) setFollowing(true);
      onScrollbar = false;
    };
    const key = (e: KeyboardEvent) => {
      if (UP_KEYS.has(e.key)) setFollowing(false);
      else if (e.key === "End") setFollowing(true);
    };
    el.addEventListener("wheel", wheel, { passive: true });
    el.addEventListener("pointerdown", down);
    el.addEventListener("keydown", key);
    window.addEventListener("pointerup", up);
    return () => {
      el.removeEventListener("wheel", wheel);
      el.removeEventListener("pointerdown", down);
      el.removeEventListener("keydown", key);
      window.removeEventListener("pointerup", up);
    };
  }, [enabled, wrapRef]);

  return { following, follow };
}
