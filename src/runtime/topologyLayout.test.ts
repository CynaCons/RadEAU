import { describe, expect, it } from "vitest";
import { boundsOf, fitViewport, hashId, layoutTopology, zoomAt } from "./topologyLayout";

const ring = (n: number) => Array.from({ length: n }, (_, i) => ({ id: `n${i}` }));
const star = (n: number) => Array.from({ length: n - 1 }, (_, i) => ({ from: "n0", to: `n${i + 1}` }));

function minDistance(points: Map<string, { x: number; y: number }>): number {
  const list = [...points.values()];
  let min = Infinity;
  list.forEach((p, i) => {
    for (const q of list.slice(i + 1)) min = Math.min(min, Math.hypot(p.x - q.x, p.y - q.y));
  });
  return min;
}

describe("topology layout (NV-007)", () => {
  it("is deterministic for the same input", () => {
    const a = layoutTopology(ring(8), star(8));
    const b = layoutTopology(ring(8), star(8));
    expect([...a.entries()]).toEqual([...b.entries()]);
    expect(hashId("02:00:00:00:00:11")).toBe(hashId("02:00:00:00:00:11"));
  });

  it("spreads nodes apart so boxes do not overlap", () => {
    const pos = layoutTopology(ring(12), star(12));
    expect(pos.size).toBe(12);
    expect(minDistance(pos)).toBeGreaterThan(120);
  });

  it("adding one node barely moves the existing ones", () => {
    const before = layoutTopology(ring(6), star(6));
    const after = layoutTopology(ring(7), star(7), { previous: before });
    for (const [id, p] of before) {
      const q = after.get(id)!;
      // Less than one edge length: neighbours shuffle to make room, nothing jumps across.
      expect(Math.hypot(p.x - q.x, p.y - q.y), id).toBeLessThan(220);
    }
    // The newcomer lands near its neighbour, not across the canvas.
    const hub = after.get("n0")!;
    const added = after.get("n6")!;
    expect(Math.hypot(hub.x - added.x, hub.y - added.y)).toBeLessThan(600);
  });

  it("never moves a pinned node", () => {
    const before = layoutTopology(ring(5), star(5));
    const pinnedAt = { x: 999, y: -999 };
    const previous = new Map(before);
    previous.set("n2", pinnedAt);
    const after = layoutTopology(ring(6), star(6), { previous, pinned: new Set(["n2"]) });
    expect(after.get("n2")).toEqual(pinnedAt);
  });

  it("fits and zooms around a fixed screen point", () => {
    const bounds = boundsOf([{ x: -100, y: -50 }, { x: 300, y: 150 }]);
    const view = fitViewport(bounds, 800, 400);
    // The centre of the bounds maps to the centre of the screen.
    expect(100 * view.k + view.tx).toBeCloseTo(400);
    expect(50 * view.k + view.ty).toBeCloseTo(200);
    const zoomed = zoomAt(view, 2, 200, 100);
    const worldX = (200 - view.tx) / view.k;
    expect(worldX * zoomed.k + zoomed.tx).toBeCloseTo(200);
    expect(boundsOf([])).toBeNull();
  });
});

describe("topology layout boxes (NV-007)", () => {
  it("leaves no two boxes overlapping", () => {
    const nodes = Array.from({ length: 20 }, (_, i) => ({ id: `b${i}`, w: 184, h: 48 }));
    const edges = nodes.slice(1).map((n) => ({ from: "b0", to: n.id }));
    const pos = layoutTopology(nodes, edges, { spacing: 120 });
    const list = [...pos.values()];
    list.forEach((p, i) => {
      for (const q of list.slice(i + 1)) {
        const overlap = Math.abs(p.x - q.x) < 184 && Math.abs(p.y - q.y) < 48;
        expect(overlap).toBe(false);
      }
    });
  });
});
