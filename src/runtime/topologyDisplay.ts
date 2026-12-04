/**
 * NV-007: pure view model for the topology canvas — labels, merged links,
 * activity and the node detail rows — derived from a core TopologySnapshot.
 */
import type {
  TopologyEdge,
  TopologyNode,
  TopologyServiceRef,
  TopologySnapshot,
} from "./desktop";

/** A node or link is "active" when it carried a frame this recently (seconds). */
export const ACTIVE_WINDOW_S = 2;

export interface TopologyNodeView {
  readonly id: string;
  readonly kind: TopologyNode["kind"];
  readonly group: boolean;
  readonly title: string;
  readonly subtitle: string;
  readonly badges: readonly string[];
  readonly active: boolean;
  readonly node: TopologyNode;
}

export interface TopologyLinkView {
  /** Sorted pair key: `a|b` with a < b. */
  readonly key: string;
  readonly a: string;
  readonly b: string;
  /** Traffic observed a → b / b → a. */
  readonly forward: TopologyEdge | null;
  readonly reverse: TopologyEdge | null;
  readonly frames: number;
  readonly bytes: number;
  readonly protocols: readonly string[];
  readonly group: boolean;
  readonly active: boolean;
  readonly tooltip: string;
}

export interface TopologyModel {
  readonly nodes: readonly TopologyNodeView[];
  readonly links: readonly TopologyLinkView[];
  readonly stations: number;
  readonly groups: number;
  readonly hiddenGroups: number;
  readonly caption: string;
}

const GROUP_KINDS = new Set(["multicast", "broadcast"]);

export function serviceLabel(ref: TopologyServiceRef): string {
  const id = `0x${ref.id.toString(16).toUpperCase().padStart(4, "0")}`;
  const instance = ref.instance === undefined ? "" : `.${ref.instance}`;
  return ref.name ? `${ref.name} (${id}${instance})` : `${id}${instance}`;
}

export function nodeTitle(node: TopologyNode): string {
  return node.name ?? node.ips[0] ?? node.id;
}

export function nodeSubtitle(node: TopologyNode): string {
  if (node.name) return node.ips[0] ?? node.id;
  if (node.ips.length > 0) return node.id;
  return node.kind === "station" ? "no IP observed" : node.kind;
}

function nodeBadges(node: TopologyNode): string[] {
  const badges: string[] = [];
  if (node.roles.includes("gPTP master")) badges.push("GM");
  if (node.roles.includes("DoIP")) badges.push("DoIP");
  if (node.vlans.length > 0) badges.push(`VLAN ${node.vlans.join(",")}`);
  if (node.offers.length > 0) badges.push(`${node.offers.length} svc`);
  return badges;
}

export function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KiB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / 1024 / 1024).toFixed(1)} MiB`;
  return `${(bytes / 1024 / 1024 / 1024).toFixed(2)} GiB`;
}

function union(a: readonly string[], b: readonly string[]): string[] {
  return [...new Set([...a, ...b])];
}

export function buildTopologyModel(
  snapshot: TopologySnapshot | null,
  options: { showGroups: boolean },
): TopologyModel {
  if (!snapshot) {
    return { nodes: [], links: [], stations: 0, groups: 0, hiddenGroups: 0, caption: "" };
  }
  const horizon = snapshot.lastS - ACTIVE_WINDOW_S;
  const allGroups = snapshot.nodes.filter((n) => GROUP_KINDS.has(n.kind)).length;
  const visible = snapshot.nodes.filter((n) => options.showGroups || !GROUP_KINDS.has(n.kind));
  const visibleIds = new Set(visible.map((n) => n.id));
  const byId = new Map(snapshot.nodes.map((n) => [n.id, n]));
  // Group pills show their group IP; range names ("IPv6 multicast") shared by
  // several visible groups get the MAC's tail so the pills stay distinct.
  const groupNames = new Map<string, number>();
  for (const node of visible) {
    if (GROUP_KINDS.has(node.kind) && node.ips.length === 0 && node.name) {
      groupNames.set(node.name, (groupNames.get(node.name) ?? 0) + 1);
    }
  }
  const title = (node: TopologyNode): string => {
    if (!GROUP_KINDS.has(node.kind)) return nodeTitle(node);
    if (node.kind === "broadcast") return node.name ?? node.id;
    if (node.ips[0]) return `${node.ips[0]}`;
    if (node.name && (groupNames.get(node.name) ?? 0) > 1) return `${node.name} · ${node.id.slice(9)}`;
    return node.name ?? node.id;
  };
  const nodes: TopologyNodeView[] = visible.map((node) => ({
    id: node.id,
    kind: node.kind,
    group: GROUP_KINDS.has(node.kind),
    title: title(node),
    subtitle: nodeSubtitle(node),
    badges: nodeBadges(node),
    active: node.lastS >= horizon,
    node,
  }));

  const pairs = new Map<string, { a: string; b: string; fwd: TopologyEdge | null; rev: TopologyEdge | null }>();
  for (const edge of snapshot.edges) {
    if (!visibleIds.has(edge.from) || !visibleIds.has(edge.to)) continue;
    const forward = edge.from < edge.to;
    const a = forward ? edge.from : edge.to;
    const b = forward ? edge.to : edge.from;
    const key = `${a}|${b}`;
    const pair = pairs.get(key) ?? { a, b, fwd: null, rev: null };
    if (forward) pair.fwd = edge;
    else pair.rev = edge;
    pairs.set(key, pair);
  }
  const links: TopologyLinkView[] = [...pairs.entries()].map(([key, pair]) => {
    const edges = [pair.fwd, pair.rev].filter((e): e is TopologyEdge => e !== null);
    const frames = edges.reduce((sum, e) => sum + e.frames, 0);
    const bytes = edges.reduce((sum, e) => sum + e.bytes, 0);
    const protocols = edges.reduce<string[]>((acc, e) => union(acc, e.protocols), []);
    const name = (id: string) => {
      const node = byId.get(id);
      return node ? nodeTitle(node) : id;
    };
    const lines = edges.map((e) => {
      const services = e.services.length > 0 ? ` · ${e.services.map(serviceLabel).join(", ")}` : "";
      return `${name(e.from)} → ${name(e.to)}: ${e.frames.toLocaleString("en-US")} frames, ${formatBytes(e.bytes)} · ${e.protocols.join(", ")}${services}`;
    });
    return {
      key,
      a: pair.a,
      b: pair.b,
      forward: pair.fwd,
      reverse: pair.rev,
      frames,
      bytes,
      protocols,
      group: GROUP_KINDS.has(byId.get(pair.a)?.kind ?? "") || GROUP_KINDS.has(byId.get(pair.b)?.kind ?? ""),
      active: edges.some((e) => e.lastS >= horizon),
      tooltip: lines.join("\n"),
    };
  });
  links.sort((x, y) => x.key.localeCompare(y.key));

  const stations = snapshot.nodes.length - allGroups;
  const parts = [
    `${stations} ${stations === 1 ? "node" : "nodes"}`,
    `${allGroups} group ${allGroups === 1 ? "address" : "addresses"}`,
    `${snapshot.edges.length} ${snapshot.edges.length === 1 ? "link" : "links"}`,
    `${snapshot.frames.toLocaleString("en-US")} frames`,
  ];
  if (snapshot.droppedNodes > 0 || snapshot.droppedEdges > 0) {
    parts.push(`over capacity: ${snapshot.droppedNodes} nodes, ${snapshot.droppedEdges} links not shown`);
  }
  return {
    nodes,
    links,
    stations,
    groups: allGroups,
    hiddenGroups: options.showGroups ? 0 : allGroups,
    caption: parts.join(" · "),
  };
}

export interface DetailRow {
  readonly label: string;
  readonly value: string;
}

/** The detail panel rows for one node; empty values are left out. */
export function nodeDetailRows(node: TopologyNode, snapshot: TopologySnapshot): DetailRow[] {
  const peers = new Set<string>();
  for (const e of snapshot.edges) {
    if (e.from === node.id) peers.add(e.to);
    if (e.to === node.id) peers.add(e.from);
  }
  const rows: Array<DetailRow | null> = [
    { label: "MAC", value: node.id },
    node.name ? { label: "Name", value: `${node.name} (${node.nameSource ?? "observed"})` } : null,
    { label: "Kind", value: node.kind },
    node.ips.length > 0 ? { label: "IPv4", value: node.ips.join(", ") } : null,
    node.vlans.length > 0 ? { label: "VLAN", value: node.vlans.join(", ") } : null,
    node.roles.length > 0 ? { label: "Roles", value: node.roles.join(", ") } : null,
    node.lldpPort ? { label: "LLDP port", value: node.lldpPort } : null,
    node.offers.length > 0 ? { label: "Offers", value: node.offers.map(serviceLabel).join(", ") } : null,
    node.consumes.length > 0 ? { label: "Consumes", value: node.consumes.map(serviceLabel).join(", ") } : null,
    node.protocols.length > 0 ? { label: "Protocols", value: node.protocols.join(", ") } : null,
    {
      label: "Sent",
      value: `${node.framesTx.toLocaleString("en-US")} frames · ${formatBytes(node.bytesTx)}`,
    },
    {
      label: "Received",
      value: `${node.framesRx.toLocaleString("en-US")} frames · ${formatBytes(node.bytesRx)}`,
    },
    { label: "Peers", value: String(peers.size) },
    { label: "Seen", value: `${node.firstS.toFixed(3)} s → ${node.lastS.toFixed(3)} s` },
  ];
  return rows.filter((r): r is DetailRow => r !== null);
}
