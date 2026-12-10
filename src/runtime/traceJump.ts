/**
 * TR-024: another view (the DoIP console, the DoIP history) or an agent asks
 * the Trace to show one frame: the Trace becomes the active view, scrolls to
 * the frame, selects it and opens its detail. A frame the Trace no longer
 * holds is said so, not silently ignored.
 */

import { navigationStore } from "../shell/navigationStore";
import type { ExternalStore } from "./useStoreSelector";

export interface TraceJump {
  /** Engine frame index (the Trace's `#` column, `frameIdx` elsewhere). */
  idx: number;
  /** Bumped per request, so asking for the same frame twice jumps twice. */
  nonce: number;
  /**
   * Set when `idx` counts the frames of this capture file from 0 (a DoIP
   * console built from a file): the Trace's file list shows it as No. idx + 1.
   */
  file: string | null;
}

class TraceJumpStore implements ExternalStore<TraceJump | null> {
  private jump: TraceJump | null = null;
  private nonce = 0;
  private listeners = new Set<() => void>();

  subscribe = (cb: () => void): (() => void) => {
    this.listeners.add(cb);
    return () => this.listeners.delete(cb);
  };

  getSnapshot = (): TraceJump | null => this.jump;

  /** Shows frame `idx` in the Trace. */
  request = (idx: number, file: string | null = null): void => {
    this.nonce += 1;
    this.jump = { idx, nonce: this.nonce, file };
    navigationStore.navigate("trace");
    for (const cb of this.listeners) cb();
  };
}

export const traceJumpStore = new TraceJumpStore();

/** Index-addressed rows in ascending frame order (ring views, display rows). */
export interface FrameRows {
  readonly length: number;
  get(index: number): { id: number };
}

/** Binary search for frame `idx`; -1 when the rows do not hold it. */
export function findFrameIndex(rows: FrameRows, idx: number): number {
  let lo = 0;
  let hi = rows.length - 1;
  while (lo <= hi) {
    const mid = (lo + hi) >>> 1;
    const id = rows.get(mid).id;
    if (id === idx) return mid;
    if (id < idx) lo = mid + 1;
    else hi = mid - 1;
  }
  return -1;
}

/** The note shown when the frame is not in the Trace. */
export function missingFrameNote(idx: number, rows: FrameRows): string {
  if (rows.length === 0) return `Frame ${idx} is not in the Trace: it holds no frames.`;
  const first = rows.get(0).id;
  const last = rows.get(rows.length - 1).id;
  if (idx < first) {
    return `Frame ${idx} is no longer in the Trace: it keeps the newest frames (now ${first} to ${last}).`;
  }
  return `Frame ${idx} is not in the Trace (it holds ${first} to ${last}): it was captured in another session or file.`;
}

/** The file's name without its folders, for notes. */
function baseName(path: string): string {
  return path.split(/[\\/]/).pop() ?? path;
}

export type FileJumpPlan =
  /** The Trace lists that file: go to its frame No. `frame`. */
  | { kind: "file"; frame: number }
  /** Look the frame up in the ring. */
  | { kind: "ring" }
  /** The Trace lists a file that the frame is not part of. */
  | { kind: "note"; note: string };

/**
 * Where a jump lands given the file the Trace lists (TR-024 with TR-025).
 * A frame of the listed file is shown in the file list; a frame of the ring
 * cannot be shown while a file is listed, and says how to see it.
 */
export function planJump(jump: TraceJump, listedFile: string | null): FileJumpPlan {
  if (listedFile === null) return { kind: "ring" };
  if (jump.file === listedFile) return { kind: "file", frame: jump.idx + 1 };
  const what = jump.file === null ? "a captured frame" : `a frame of ${baseName(jump.file)}`;
  return {
    kind: "note",
    note: `Frame ${jump.idx} is ${what}, but the Trace lists ${baseName(listedFile)}: close the file list to see it.`,
  };
}
