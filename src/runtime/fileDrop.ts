/**
 * DM-004: files dropped anywhere on the window. A capture (.pcap, .pcapng,
 * .cap) or a CAN log (.asc, .blf, .log; CN-007), also gzip-compressed, opens in the Trace like Recorder ›
 * Replay; an .arxml becomes the network description and a .dbc a CAN database
 * beside it (CN-020), like the import button.
 *
 * Two routes reach here. Where the window keeps HTML5 drag and drop
 * (Windows: WebView2 takes no native drop without losing the signal drags),
 * the drop carries File objects without a path: their bytes go to the core,
 * which keeps a copy and returns its path. On Linux the native drop handler
 * is on (it only takes drags of file URIs, so signal drags still work) and
 * gives the files' own paths.
 */
import { navigationStore } from "../shell/navigationStore";
import { catalogStore } from "./catalogStore";
import { droppedFileSave } from "./desktop";
import { replayStore } from "./replayStore";
import { sessionStore } from "./sessionStore";

export type DropKind = "capture" | "arxml" | "dbc";

/** DM-004: what a dropped file is, by its name; null when the app cannot open it. */
export function dropKind(name: string): DropKind | null {
  const n = name.toLowerCase();
  if (/\.(pcap|pcapng|cap|asc|blf|log)(\.gz)?$/.test(n)) return "capture";
  if (n.endsWith(".arxml")) return "arxml";
  if (n.endsWith(".dbc")) return "dbc";
  return null;
}

/** True while an HTML5 drag carries files from outside (not a signal dragged in the app). */
export function dragHasFiles(types: readonly string[] | DOMStringList | null | undefined): boolean {
  if (!types) return false;
  return Array.from(types as ArrayLike<string>).includes("Files");
}

export interface DropOutcome {
  ok: boolean;
  message: string;
}

/** A dropped file: its name, and how to get a path the core can open. */
export interface DroppedItem {
  name: string;
  path: () => Promise<string>;
}

/** The file name at the end of a path (either separator). */
export function baseName(path: string): string {
  return path.split(/[\\/]/).pop() ?? path;
}

/** DM-004: HTML5 drops (no path): the core keeps a copy of each file. */
export function openDroppedFiles(files: readonly File[]): Promise<DropOutcome> {
  return openDropped(files.map((f) => ({ name: f.name, path: () => droppedFileSave(f) })));
}

/** DM-004: native drops: the files' own paths. */
export function openDroppedPaths(paths: readonly string[]): Promise<DropOutcome> {
  return openDropped(paths.map((p) => ({ name: baseName(p), path: () => Promise.resolve(p) })));
}

/**
 * Opens the dropped files: the ARXML and every DBC first (so a capture dropped
 * with its description decodes; several ARXML together), then the first
 * capture.
 * Files of other kinds are named in the outcome.
 */
export async function openDropped(items: readonly DroppedItem[]): Promise<DropOutcome> {
  const arxml = items.filter((f) => dropKind(f.name) === "arxml");
  const captures = items.filter((f) => dropKind(f.name) === "capture");
  const other = items.filter((f) => dropKind(f.name) === null);
  const databases = items.filter((f) => dropKind(f.name) === "dbc");
  const done: string[] = [];
  try {
    // SP-038: several ARXML dropped together are one description.
    if (arxml.length > 0) {
      const names = arxml.map((f) => f.name).join(" + ");
      const paths: string[] = [];
      for (const f of arxml) paths.push(await f.path());
      const [first = "", ...more] = paths;
      if (!(await catalogStore.importPath(first, more))) {
        const why = catalogStore.getSnapshot().lastError ?? "import failed";
        return { ok: false, message: `${names}: ${why}` };
      }
      done.push(
        arxml.length > 1 ? `${names} are the network description` : `${names} is the network description`,
      );
    }
    for (const f of databases) {
      if (!(await catalogStore.importPath(await f.path()))) {
        const why = catalogStore.getSnapshot().lastError ?? "import failed";
        return { ok: false, message: `${f.name}: ${why}` };
      }
      done.push(`${f.name} added as a CAN database`);
    }
    const capture = captures[0];
    if (capture) {
      const path = await capture.path();
      if (sessionStore.getSnapshot().running) await sessionStore.stop();
      await replayStore.open(path);
      navigationStore.navigate("trace");
      done.push(`${capture.name} opened`);
    }
  } catch (err) {
    return { ok: false, message: err instanceof Error ? err.message : String(err) };
  }
  if (other.length > 0 && done.length === 0) {
    return {
      ok: false,
      message: `${other.map((f) => f.name).join(", ")}: drop a .pcap, .pcapng, .arxml or .dbc file`,
    };
  }
  return { ok: true, message: done.join(" · ") };
}
