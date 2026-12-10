import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, describe, expect, it, vi } from "vitest";

// Every module that declares a saved setting (the inventory, VU-039).
import "../graph/signalsSettings";
import "./frameLimit";
import "./protocolsDisplay";
import "./protocolsRefresh";
import "./traceColumns";
import "./traceSettings";
import "./viewSettings";
import { frameLimitStore } from "./frameLimit";
import { protocolPageStore } from "./protocolsDisplay";
import { traceColumnWidths } from "./traceColumns";
import { traceModeSetting } from "./traceSettings";
import {
  browserSink,
  flushUiSettings,
  hydrateUiSettings,
  LEGACY_KEYS,
  readBrowserUi,
  resetUiSettingsForTest,
  setUiSink,
  startUiSettings,
  uiSettings,
  uiSnapshot,
} from "./uiSettings";

const repoRoot = join(dirname(fileURLToPath(import.meta.url)), "..", "..");

/** The `ui.*` keys of the §4.3a inventory table in SRS_visual_ui.md. */
function inventoryUiKeys(): string[] {
  const doc = readFileSync(join(repoRoot, "docs", "SRS_visual_ui.md"), "utf8");
  const start = doc.indexOf("### 4.3a");
  const end = doc.indexOf("### 4.4", start);
  const section = doc.slice(start, end);
  const keys: string[] = [];
  for (const line of section.split("\n")) {
    const m = /^\|[^|]*\| `ui\.([^`]+)` \|/.exec(line);
    if (m?.[1]) keys.push(m[1]);
  }
  return keys;
}

/** Plain JSON comparable form (Sets become arrays). */
const stored = (v: unknown, serialize: (x: never) => unknown) => JSON.parse(JSON.stringify(serialize(v as never)));

function memoryStorage(init: Record<string, string> = {}): Storage {
  const m = new Map(Object.entries(init));
  return {
    get length() {
      return m.size;
    },
    clear: () => m.clear(),
    getItem: (k) => m.get(k) ?? null,
    key: (i) => [...m.keys()][i] ?? null,
    removeItem: (k) => void m.delete(k),
    setItem: (k, v) => void m.set(k, v),
  };
}

afterEach(() => {
  vi.useRealTimers();
  resetUiSettingsForTest();
});

describe("settings inventory (VU-039)", () => {
  it("every declared setting has a row in the §4.3a table and every row is declared", () => {
    const declared = uiSettings().map((s) => s.key).sort();
    const documented = inventoryUiKeys().sort();
    expect(documented.length).toBeGreaterThan(20);
    expect(declared.filter((k) => !documented.includes(k))).toEqual([]);
    expect(documented.filter((k) => !declared.includes(k))).toEqual([]);
  });

  it("each setting set to a non-default value comes back after a reload from the file", () => {
    for (const s of uiSettings()) {
      expect(stored(s.sample, s.serialize), `${s.key} sample must differ from its default`).not.toEqual(
        stored(s.defaultValue, s.serialize),
      );
      s.set(s.sample);
    }
    // The file as the core writes it: JSON text.
    const file = JSON.parse(JSON.stringify(uiSnapshot())) as Record<string, unknown>;
    hydrateUiSettings({});
    for (const s of uiSettings()) {
      expect(stored(s.getSnapshot(), s.serialize), `${s.key} back to default`).toEqual(stored(s.defaultValue, s.serialize));
    }
    hydrateUiSettings(file);
    for (const s of uiSettings()) {
      expect(stored(s.getSnapshot(), s.serialize), `${s.key} restored`).toEqual(stored(s.sample, s.serialize));
    }
  });

  it("a malformed stored value reads as the default, never as an error", () => {
    const junk: Record<string, unknown> = {};
    for (const s of uiSettings()) junk[s.key] = { nonsense: [1, "x"] };
    hydrateUiSettings(junk);
    for (const s of uiSettings()) {
      expect(() => JSON.stringify(s.serialize(s.getSnapshot()))).not.toThrow();
    }
    expect(traceModeSetting.getSnapshot()).toBe("fixed");
    expect(frameLimitStore.getSnapshot()).toBe(60);
  });
});

describe("saving (VU-038)", () => {
  it("coalesces changes into one patch sent within a second", async () => {
    vi.useFakeTimers();
    const sent: Record<string, unknown>[] = [];
    setUiSink({ send: (p) => (sent.push(p), Promise.resolve()) });
    traceModeSetting.set("sequential");
    frameLimitStore.set(30);
    frameLimitStore.set(120);
    expect(sent).toHaveLength(0);
    await vi.advanceTimersByTimeAsync(1000);
    expect(sent).toEqual([{ "trace.mode": "sequential", "performance.maxFps": 120 }]);
  });

  it("flush sends what is pending at once (before the toggle or a close)", async () => {
    const sent: Record<string, unknown>[] = [];
    setUiSink({ send: (p) => (sent.push(p), Promise.resolve()) });
    protocolPageStore.set("sd");
    await flushUiSettings();
    expect(sent).toEqual([{ "protocols.page": "sd" }]);
    await flushUiSettings();
    expect(sent).toHaveLength(1);
  });

  it("an unchanged value is not sent", async () => {
    const sent: Record<string, unknown>[] = [];
    setUiSink({ send: (p) => (sent.push(p), Promise.resolve()) });
    traceModeSetting.set("fixed");
    traceColumnWidths.set({});
    await flushUiSettings();
    expect(sent).toHaveLength(0);
  });
});

describe("start and migration (VU-039)", () => {
  it("reads the file before the first render and moves the old localStorage keys in once", async () => {
    const storage = memoryStorage({
      "radeau.ui.maxFps": "120",
      "radeau.protocols.page": '"ptp"',
      "radeau.trace.columnWidths": '{"name":999}',
      "radeau.unrelated": "kept",
    });
    const sent: Record<string, unknown>[] = [];
    await startUiSettings({
      load: () => Promise.resolve({ "trace.mode": "sequential", "trace.columnWidths": { name: 500 } }),
      sink: { send: (p) => (sent.push(p), Promise.resolve()) },
      storage,
    });
    expect(traceModeSetting.getSnapshot()).toBe("sequential");
    expect(frameLimitStore.getSnapshot()).toBe(120);
    expect(protocolPageStore.getSnapshot()).toBe("ptp");
    // A key already in the file wins over the old copy.
    expect(traceColumnWidths.getSnapshot()).toEqual({ name: 500 });
    expect(sent).toEqual([{ "performance.maxFps": 120, "protocols.page": "ptp" }]);
    for (const legacy of Object.keys(LEGACY_KEYS)) expect(storage.getItem(legacy)).toBeNull();
    expect(storage.getItem("radeau.unrelated")).toBe("kept");
  });

  it("a core that does not answer starts on defaults", async () => {
    await startUiSettings({
      load: () => Promise.reject(new Error("no core")),
      sink: { send: () => Promise.resolve() },
      storage: null,
    });
    expect(traceModeSetting.getSnapshot()).toBe("fixed");
  });

  it("browser mode keeps the same map in localStorage", async () => {
    const storage = memoryStorage();
    await startUiSettings({ load: () => Promise.resolve(null), sink: null, storage });
    traceModeSetting.set("sequential");
    await flushUiSettings();
    expect(readBrowserUi(storage)).toEqual({ "trace.mode": "sequential" });
    hydrateUiSettings({});
    await startUiSettings({ load: () => Promise.resolve(null), sink: null, storage });
    expect(traceModeSetting.getSnapshot()).toBe("sequential");
    await browserSink(storage).send({ "trace.mode": null });
    expect(readBrowserUi(storage)).toEqual({});
  });
});
