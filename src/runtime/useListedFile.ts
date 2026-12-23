/**
 * CP-048: the capture file the data views read: the one listed in the Trace
 * while no session runs. A running session (a replay included) shows its own
 * frames.
 */
import { sessionStore } from "./sessionStore";
import { traceFileStore } from "./traceFileStore";
import { useStoreSelector } from "./useStoreSelector";

export function useListedFile(running: boolean, active = true): string | null {
  const path = useStoreSelector(traceFileStore, (s) => s.path, Object.is, active);
  return running ? null : path;
}

/** The same, outside React. */
export function listedFile(): string | null {
  return sessionStore.getSnapshot().running ? null : traceFileStore.getSnapshot().path;
}
