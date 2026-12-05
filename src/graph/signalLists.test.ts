import { describe, expect, it } from "vitest";

import type { CatalogService } from "../runtime/desktop";
import {
  PANEL_LIMITS,
  capSignals,
  clampWidth,
  dropEffectFor,
  filterServices,
  loadWidths,
  matchesAllWords,
  queryWords,
  saveWidths,
} from "./signalLists";

const sig = (name: string) => ({ name, byteOffset: 0, byteLen: 1, base: "uint8", factor: 1, offset: 0, unit: "" });

/** Thousands of signals: 40 services × 5 events × 20 signals = 4,000. */
function bigCatalog(): CatalogService[] {
  const out: CatalogService[] = [];
  for (let s = 0; s < 40; s++) {
    out.push({
      serviceId: 0x1000 + s,
      name: `Service${s}`,
      instanceId: 1,
      methods: [],
      events: Array.from({ length: 5 }, (_, e) => ({
        eventId: 0x8000 + e,
        name: `Event${e}`,
        signals: Array.from({ length: 20 }, (_, i) => sig(`Sig_${s}_${e}_${i}_Value`)),
      })),
    });
  }
  // Two needles among the hay.
  out[7]!.events[2]!.signals.push(sig("VehicleSpeedFrontLeft"));
  out[31]!.events[0]!.signals.push(sig("FrontRightWheelSpeed"));
  return out;
}

describe("catalog search (GR-011)", () => {
  it("matches a name containing every word, in any order, ignoring case", () => {
    const w = queryWords("  speed   FRONT ");
    expect(w).toEqual(["speed", "front"]);
    expect(matchesAllWords("VehicleSpeedFrontLeft", w)).toBe(true);
    expect(matchesAllWords("FrontRightWheelSpeed", w)).toBe(true);
    expect(matchesAllWords("VehicleSpeedRearLeft", w)).toBe(false);
    expect(matchesAllWords("anything", [])).toBe(true);
  });

  it("narrows thousands of signals to a few with two words, and an empty query restores all", () => {
    const cat = bigCatalog();
    const all = filterServices(cat, []);
    expect(all.matches).toBe(4002);
    const hit = filterServices(cat, queryWords("front speed"));
    expect(hit.matches).toBe(2);
    expect(hit.services.map((s) => s.name)).toEqual(["Service7", "Service31"]);
    expect(hit.services[0]!.events).toHaveLength(1);
    expect(filterServices(cat, queryWords("")).matches).toBe(4002);
  });

  it("caps the rendered rows without dropping the match count", () => {
    const cat = bigCatalog();
    const res = filterServices(cat, queryWords("value"));
    expect(res.matches).toBe(4000);
    const capped = capSignals(res.services, 500);
    const n = capped.reduce((a, s) => a + s.events.reduce((b, e) => b + e.signals.length, 0), 0);
    expect(n).toBe(500);
  });
});

describe("panel widths (GR-010)", () => {
  it("clamps to the set limits", () => {
    expect(clampWidth("explorer", 10)).toBe(PANEL_LIMITS.explorer.min);
    expect(clampWidth("explorer", 5000)).toBe(PANEL_LIMITS.explorer.max);
    expect(clampWidth("legend", 300.4)).toBe(300);
    expect(clampWidth("legend", Number.NaN)).toBe(PANEL_LIMITS.legend.def);
  });

  it("round-trips through storage and survives a corrupt entry", () => {
    const mem = new Map<string, string>();
    const storage = { getItem: (k: string) => mem.get(k) ?? null, setItem: (k: string, v: string) => void mem.set(k, v) };
    expect(loadWidths(storage)).toEqual({ explorer: 340, legend: 240 });
    saveWidths({ explorer: 520, legend: 410 }, storage);
    expect(loadWidths(storage)).toEqual({ explorer: 520, legend: 410 });
    mem.set("radeau.signals.panelWidths", JSON.stringify({ explorer: 99999, legend: "x" }));
    expect(loadWidths(storage)).toEqual({ explorer: PANEL_LIMITS.explorer.max, legend: 240 });
    mem.set("radeau.signals.panelWidths", "{not json");
    expect(loadWidths(storage)).toEqual({ explorer: 340, legend: 240 });
  });
});

describe("drag effects (GR-012, MG-005)", () => {
  it("a plotted-list row (move) is accepted as a move, a catalog row as a copy", () => {
    expect(dropEffectFor("move")).toBe("move");
    expect(dropEffectFor("copy")).toBe("copy");
    expect(dropEffectFor("all")).toBe("copy");
  });
});
