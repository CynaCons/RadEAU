/**
 * NV-007: deterministic, incremental force layout for the topology canvas.
 *
 * Pure function: the same nodes, edges and previous positions always give the
 * same result (seeded from the node ids, no Math.random), so a live update
 * that adds one MAC moves the existing diagram only slightly instead of
 * reshuffling it. Pinned nodes (dragged by the user) never move.
 */

export interface Point {
  readonly x: number;
  readonly y: number;
}

export interface LayoutInputNode {
  readonly id: string;
  /** Group (multicast / broadcast) nodes pull more weakly on their members. */
  readonly group?: boolean;
  /** Box size in world units; boxes are pushed apart until they do not overlap. */
  readonly w?: number;
  readonly h?: number;
}

export interface LayoutInputEdge {
  readonly from: string;
  readonly to: string;
}

export interface LayoutOptions {
  /** Previous positions; nodes found here are warm-started. */
  readonly previous?: ReadonlyMap<string, Point>;
  /** Nodes that keep their previous position exactly. */
  readonly pinned?: ReadonlySet<string>;
  readonly iterations?: number;
  /** Ideal edge length in world units. */
  readonly spacing?: number;
  /** Width / height of the canvas: gravity is weaker along the long side. */
  readonly aspect?: number;
}

/** Pull toward the origin, relative to the spring forces. */
const GRAVITY = 0.25;
/** Repulsion acts within this many edge lengths. */
const CUTOFF = 2;
/** Links to multicast / broadcast groups pull at this fraction. */
const GROUP_WEIGHT = 0.5;
/** Pair evaluations allowed per layout (keeps a 1,000-node layout interactive). */
const PAIR_BUDGET = 20_000_000;
/** Clear gap kept between boxes. */
const BOX_GAP = 16;

interface Box {
  x: number;
  y: number;
  readonly w: number;
  readonly h: number;
  readonly fixed: boolean;
}

/** Pushes overlapping boxes apart along their axis of least overlap. */
function separateBoxes(boxes: readonly Box[]): void {
  for (let round = 0; round < 40; round += 1) {
    let moved = false;
    boxes.forEach((a, i) => {
      for (const b of boxes.slice(i + 1)) {
        const ox = (a.w + b.w) / 2 + BOX_GAP - Math.abs(a.x - b.x);
        const oy = (a.h + b.h) / 2 + BOX_GAP - Math.abs(a.y - b.y);
        if (ox <= 0 || oy <= 0 || (a.fixed && b.fixed)) continue;
        moved = true;
        const share = a.fixed ? 0 : b.fixed ? 1 : 0.5;
        if (ox < oy) {
          const dir = a.x < b.x || (a.x === b.x && a.y < b.y) ? -1 : 1;
          a.x += dir * ox * share;
          b.x -= dir * ox * (1 - share);
        } else {
          const dir = a.y < b.y || (a.y === b.y && a.x < b.x) ? -1 : 1;
          a.y += dir * oy * share;
          b.y -= dir * oy * (1 - share);
        }
      }
    });
    if (!moved) return;
  }
}

/** FNV-1a: a small stable hash so seeds depend on the id only. */
export function hashId(id: string): number {
  let h = 0x811c9dc5;
  for (let i = 0; i < id.length; i += 1) {
    h ^= id.charCodeAt(i);
    h = Math.imul(h, 0x01000193);
  }
  return h >>> 0;
}

function seedPoint(id: string, radius: number): Point {
  const h = hashId(id);
  const angle = ((h & 0xffff) / 0x10000) * Math.PI * 2;
  const r = radius * (0.35 + ((h >>> 16) / 0x10000) * 0.65);
  return { x: Math.cos(angle) * r, y: Math.sin(angle) * r };
}

export function layoutTopology(
  nodes: readonly LayoutInputNode[],
  edges: readonly LayoutInputEdge[],
  options: LayoutOptions = {},
): Map<string, Point> {
  const spacing = options.spacing ?? 180;
  const aspect = Math.min(3, Math.max(1 / 3, options.aspect ?? 1));
  const gx = GRAVITY / Math.sqrt(aspect);
  const gy = GRAVITY * Math.sqrt(aspect);
  const previous = options.previous ?? new Map<string, Point>();
  const pinned = options.pinned ?? new Set<string>();
  const n = nodes.length;
  const out = new Map<string, Point>();
  if (n === 0) return out;

  interface Body {
    readonly id: string;
    x: number;
    y: number;
    dx: number;
    dy: number;
    fixed: boolean;
    warm: boolean;
    readonly w: number;
    readonly h: number;
    readonly neighbours: Body[];
  }
  const radius = spacing * Math.sqrt(n) * 0.6;
  const bodies: Body[] = nodes.map((node) => {
    const prev = previous.get(node.id);
    return {
      id: node.id,
      x: prev?.x ?? 0,
      y: prev?.y ?? 0,
      dx: 0,
      dy: 0,
      warm: prev !== undefined,
      fixed: prev !== undefined && pinned.has(node.id),
      w: node.w ?? 0,
      h: node.h ?? 0,
      neighbours: [],
    };
  });
  const byId = new Map(bodies.map((b) => [b.id, b]));
  const groupIds = new Set(nodes.filter((node) => node.group).map((node) => node.id));

  const links: Array<{ a: Body; b: Body; weight: number }> = [];
  const seen = new Set<string>();
  for (const edge of edges) {
    const a = byId.get(edge.from);
    const b = byId.get(edge.to);
    if (!a || !b || a === b) continue;
    const key = a.id < b.id ? `${a.id}|${b.id}` : `${b.id}|${a.id}`;
    if (seen.has(key)) continue;
    seen.add(key);
    const weight = groupIds.has(a.id) || groupIds.has(b.id) ? GROUP_WEIGHT : 1;
    links.push({ a, b, weight });
    a.neighbours.push(b);
    b.neighbours.push(a);
  }

  // New nodes start next to an already placed neighbour when there is one,
  // otherwise on a seeded ring around the origin.
  for (const body of bodies) {
    if (body.warm) continue;
    const anchor = body.neighbours.find((other) => other.warm);
    if (anchor) {
      const offset = seedPoint(body.id, spacing * 0.6);
      body.x = anchor.x + offset.x;
      body.y = anchor.y + offset.y;
    } else {
      const p = seedPoint(body.id, radius);
      body.x = p.x;
      body.y = p.y;
    }
  }

  const allWarm = bodies.every((b) => b.warm);
  const anyWarm = bodies.some((b) => b.warm);
  // O(n²) per iteration: large graphs get fewer iterations within a budget.
  const budget = Math.max(20, Math.floor(PAIR_BUDGET / (n * n)));
  const iterations = Math.min(budget, options.iterations ?? (allWarm ? 60 : anyWarm ? 160 : 400));
  const k = spacing;
  let temperature = anyWarm ? spacing * 0.35 : spacing * 1.5;
  const cooling = Math.pow(0.02, 1 / Math.max(1, iterations));

  for (let it = 0; it < iterations; it += 1) {
    for (const body of bodies) {
      body.dx = 0;
      body.dy = 0;
    }
    bodies.forEach((bi, i) => {
      for (let j = i + 1; j < n; j += 1) {
        const bj = bodies[j]!;
        let ex = bi.x - bj.x;
        let ey = bi.y - bj.y;
        let d2 = ex * ex + ey * ey;
        if (d2 < 1e-6) {
          // Coincident points: separate along a seeded direction.
          const p = seedPoint(`${bi.id}|${bj.id}`, 1);
          ex = p.x || 1;
          ey = p.y;
          d2 = ex * ex + ey * ey;
        }
        const d = Math.sqrt(d2);
        // Repulsion fades past a few edge lengths so far islands do not
        // push the whole diagram apart (gravity holds them together).
        if (d > CUTOFF * k) continue;
        const f = (k * k) / d;
        const fx = (ex / d) * f;
        const fy = (ey / d) * f;
        bi.dx += fx;
        bi.dy += fy;
        bj.dx -= fx;
        bj.dy -= fy;
      }
    });
    for (const { a, b, weight } of links) {
      const ex = a.x - b.x;
      const ey = a.y - b.y;
      const d = Math.max(1e-3, Math.sqrt(ex * ex + ey * ey));
      const f = ((d * d) / k) * weight;
      const fx = (ex / d) * f;
      const fy = (ey / d) * f;
      a.dx -= fx;
      a.dy -= fy;
      b.dx += fx;
      b.dy += fy;
    }
    for (const body of bodies) {
      if (body.fixed) continue;
      // Gentle gravity keeps disconnected islands on screen.
      body.dx -= body.x * gx;
      body.dy -= body.y * gy;
      const len = Math.sqrt(body.dx * body.dx + body.dy * body.dy);
      if (len > 0) {
        // Warm nodes move less, so a live update reshapes the picture locally.
        const step = Math.min(len, body.warm && anyWarm ? temperature * 0.15 : temperature);
        body.x += (body.dx / len) * step;
        body.y += (body.dy / len) * step;
      }
    }
    temperature *= cooling;
  }

  separateBoxes(bodies);
  for (const body of bodies) {
    out.set(body.id, { x: Math.round(body.x * 10) / 10, y: Math.round(body.y * 10) / 10 });
  }
  return out;
}

export interface Bounds {
  readonly minX: number;
  readonly minY: number;
  readonly maxX: number;
  readonly maxY: number;
}

export function boundsOf(points: Iterable<Point>): Bounds | null {
  let minX = Infinity;
  let minY = Infinity;
  let maxX = -Infinity;
  let maxY = -Infinity;
  for (const p of points) {
    minX = Math.min(minX, p.x);
    minY = Math.min(minY, p.y);
    maxX = Math.max(maxX, p.x);
    maxY = Math.max(maxY, p.y);
  }
  return Number.isFinite(minX) ? { minX, minY, maxX, maxY } : null;
}

export interface Viewport {
  /** Scale (screen px per world unit). */
  readonly k: number;
  readonly tx: number;
  readonly ty: number;
}

/** A viewport that shows `bounds` (padded by `margin` world units) centred in w×h px. */
export function fitViewport(bounds: Bounds | null, width: number, height: number, margin = 70): Viewport {
  if (!bounds || width <= 0 || height <= 0) return { k: 1, tx: width / 2, ty: height / 2 };
  const bw = bounds.maxX - bounds.minX + margin * 2;
  const bh = bounds.maxY - bounds.minY + margin * 2;
  const k = Math.min(1, Math.max(0.1, Math.min(width / bw, height / bh)));
  const cx = (bounds.minX + bounds.maxX) / 2;
  const cy = (bounds.minY + bounds.maxY) / 2;
  return { k, tx: width / 2 - cx * k, ty: height / 2 - cy * k };
}

/** Zoom by `factor` keeping the screen point (sx, sy) fixed. */
export function zoomAt(view: Viewport, factor: number, sx: number, sy: number): Viewport {
  const k = Math.min(4, Math.max(0.08, view.k * factor));
  const ratio = k / view.k;
  return { k, tx: sx - (sx - view.tx) * ratio, ty: sy - (sy - view.ty) * ratio };
}
