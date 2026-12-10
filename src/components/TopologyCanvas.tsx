/**
 * NV-007: the topology canvas — a pan/zoom diagram of the nodes and links the
 * core derived from traffic, laid out incrementally so live updates move the
 * picture only where something new appeared. Select a node for its details;
 * drag a node to pin it.
 */
import { Box, Button, FormControlLabel, IconButton, Stack, Switch, Tooltip, Typography } from "@mui/material";
import ZoomInIcon from "@mui/icons-material/ZoomIn";
import ZoomOutIcon from "@mui/icons-material/ZoomOut";
import CenterFocusStrongIcon from "@mui/icons-material/CenterFocusStrong";
import AutorenewIcon from "@mui/icons-material/Autorenew";
import { useCallback, useEffect, useMemo, useRef, useState, type PointerEvent as ReactPointerEvent } from "react";
import type { TopologySnapshot } from "../runtime/desktop";
import {
  buildTopologyModel,
  nodeDetailRows,
  type TopologyLinkView,
  type TopologyNodeView,
} from "../runtime/topologyDisplay";
import {
  boundsOf,
  fitViewport,
  layoutTopology,
  zoomAt,
  type Point,
  type Viewport,
} from "../runtime/topologyLayout";
import { EmptyState } from "./EmptyState";
import { useUiSetting } from "../runtime/useUiSetting";
import { topologyGroupsSetting } from "../runtime/viewSettings";

const STATION_W = 184;
const STATION_H = 48;
const GROUP_W = 196;
const GROUP_H = 30;
const CANVAS_HEIGHT = 640;

const MONO = { fontFamily: "var(--font-mono)", fontVariantNumeric: "tabular-nums" } as const;

function nodeSize(node: TopologyNodeView): { w: number; h: number } {
  return node.group ? { w: GROUP_W, h: GROUP_H } : { w: STATION_W, h: STATION_H };
}

function truncate(text: string, max: number): string {
  return text.length > max ? `${text.slice(0, max - 1)}…` : text;
}

/** Where the segment from the centre (cx, cy) toward (tx, ty) leaves a w×h box. */
export function clipToBox(cx: number, cy: number, w: number, h: number, tx: number, ty: number): Point {
  const dx = tx - cx;
  const dy = ty - cy;
  if (dx === 0 && dy === 0) return { x: cx, y: cy };
  const sx = dx === 0 ? Infinity : w / 2 / Math.abs(dx);
  const sy = dy === 0 ? Infinity : h / 2 / Math.abs(dy);
  const s = Math.min(sx, sy, 1);
  return { x: cx + dx * s, y: cy + dy * s };
}

function linkWidth(link: TopologyLinkView): number {
  return Math.min(5, 1 + Math.log10(Math.max(1, link.bytes)) / 2.2);
}

type Drag =
  | { kind: "pan"; startX: number; startY: number; view: Viewport; moved: boolean }
  | { kind: "node"; id: string; startX: number; startY: number; origin: Point; moved: boolean };

export function TopologyCanvas(props: { snapshot: TopologySnapshot | null; live: boolean; emptyText: string }) {
  const { snapshot, live, emptyText } = props;
  const [showGroups, setShowGroups] = useUiSetting(topologyGroupsSetting);
  const [selected, setSelected] = useState<string | null>(null);
  const [size, setSize] = useState({ w: 0, h: CANVAS_HEIGHT });
  const [view, setView] = useState<Viewport>({ k: 1, tx: 0, ty: 0 });
  const [positions, setPositions] = useState<ReadonlyMap<string, Point>>(new Map());
  const [layoutEpoch, setLayoutEpoch] = useState(0);
  const pinned = useRef(new Set<string>());
  const follow = useRef(true);
  const drag = useRef<Drag | null>(null);
  const svgRef = useRef<SVGSVGElement | null>(null);
  const hostRef = useRef<HTMLDivElement | null>(null);

  const model = useMemo(() => buildTopologyModel(snapshot, { showGroups }), [snapshot, showGroups]);
  const structure = useMemo(
    () => `${model.nodes.map((n) => n.id).join(",")}#${model.links.map((l) => l.key).join(",")}`,
    [model],
  );

  // Relayout only when the structure changes; counters alone never move nodes.
  useEffect(() => {
    setPositions((previous) =>
      layoutTopology(
        model.nodes.map((n) => ({ id: n.id, group: n.group, ...(n.group ? { w: GROUP_W, h: GROUP_H } : { w: STATION_W, h: STATION_H }) })),
        model.links.map((l) => ({ from: l.a, to: l.b })),
        { previous, pinned: pinned.current, aspect: size.w > 0 ? size.w / size.h : 1.7 },
      ),
    );
    // eslint-disable-next-line react-hooks/exhaustive-deps -- `structure` is the identity of model.nodes/links
  }, [structure, layoutEpoch]);

  // A hidden view reports zero size (SRS_visual_ui §4.5): measure, skip zero.
  useEffect(() => {
    const host = hostRef.current;
    if (!host || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver((entries) => {
      const rect = entries[0]?.contentRect;
      if (rect && rect.width > 0 && rect.height > 0) setSize({ w: rect.width, h: rect.height });
    });
    observer.observe(host);
    return () => observer.disconnect();
  }, []);

  const fit = useCallback(() => {
    // Bounds over box corners, so edge boxes are never clipped.
    const corners: Point[] = [];
    for (const node of model.nodes) {
      const p = positions.get(node.id);
      if (!p) continue;
      const { w, h } = nodeSize(node);
      corners.push({ x: p.x - w / 2, y: p.y - h / 2 }, { x: p.x + w / 2, y: p.y + h / 2 });
    }
    setView(fitViewport(boundsOf(corners), size.w, size.h, 24));
  }, [model.nodes, positions, size]);

  useEffect(() => {
    if (follow.current && size.w > 0) fit();
  }, [fit, size.w]);

  // Native, non-passive wheel listener so the page does not scroll while zooming.
  const zoomBy = (factor: number) => {
    follow.current = false;
    setView((v) => zoomAt(v, factor, size.w / 2, size.h / 2));
  };
  useEffect(() => {
    const svg = svgRef.current;
    if (!svg) return;
    const onWheel = (event: WheelEvent) => {
      // Plain wheel scrolls the Network view; Ctrl/⌘ + wheel (and trackpad
      // pinch, which arrives as ctrl+wheel) zooms the diagram.
      if (!event.ctrlKey && !event.metaKey) return;
      event.preventDefault();
      const rect = svg.getBoundingClientRect();
      follow.current = false;
      setView((v) => zoomAt(v, Math.exp(-event.deltaY * 0.0015), event.clientX - rect.left, event.clientY - rect.top));
    };
    svg.addEventListener("wheel", onWheel, { passive: false });
    return () => svg.removeEventListener("wheel", onWheel);
  }, []);

  const onBackgroundDown = (event: ReactPointerEvent<SVGSVGElement>) => {
    if (event.button !== 0) return;
    drag.current = { kind: "pan", startX: event.clientX, startY: event.clientY, view, moved: false };
    event.currentTarget.setPointerCapture?.(event.pointerId);
  };
  const onNodeDown = (id: string) => (event: ReactPointerEvent<SVGGElement>) => {
    if (event.button !== 0) return;
    event.stopPropagation();
    const origin = positions.get(id);
    if (!origin) return;
    drag.current = { kind: "node", id, startX: event.clientX, startY: event.clientY, origin, moved: false };
    svgRef.current?.setPointerCapture?.(event.pointerId);
  };
  const onMove = (event: ReactPointerEvent<SVGSVGElement>) => {
    const d = drag.current;
    if (!d) return;
    const dx = event.clientX - d.startX;
    const dy = event.clientY - d.startY;
    if (!d.moved && Math.abs(dx) + Math.abs(dy) < 3) return;
    d.moved = true;
    if (d.kind === "pan") {
      follow.current = false;
      setView({ ...d.view, tx: d.view.tx + dx, ty: d.view.ty + dy });
    } else {
      follow.current = false;
      pinned.current.add(d.id);
      setPositions((prev) => {
        const next = new Map(prev);
        next.set(d.id, { x: d.origin.x + dx / view.k, y: d.origin.y + dy / view.k });
        return next;
      });
    }
  };
  const onUp = () => {
    const d = drag.current;
    drag.current = null;
    if (!d || d.moved) return;
    setSelected(d.kind === "node" ? (selected === d.id ? null : d.id) : null);
  };

  const selectedView = model.nodes.find((n) => n.id === selected) ?? null;
  const selectedRows = selectedView && snapshot ? nodeDetailRows(selectedView.node, snapshot) : null;
  const neighbourKeys = useMemo(() => {
    if (!selected) return null;
    return new Set(model.links.filter((l) => l.a === selected || l.b === selected).map((l) => l.key));
  }, [model.links, selected]);
  const byId = useMemo(() => new Map(model.nodes.map((n) => [n.id, n])), [model.nodes]);

  const empty = model.nodes.length === 0;
  return (
    <Stack spacing={1} data-testid="topology-canvas-root">
      <Stack direction="row" spacing={1.5} alignItems="center" flexWrap="wrap" useFlexGap>
        <Typography sx={{ ...MONO, fontSize: 12, color: "text.secondary" }} data-testid="topology-caption">
          {model.caption || "no traffic observed yet"}
        </Typography>
        {live ? (
          <Typography sx={{ fontSize: 12, color: "var(--success)" }} data-testid="topology-live">
            live
          </Typography>
        ) : null}
        <Box sx={{ flex: 1 }} />
        <FormControlLabel
          control={
            <Switch
              size="small"
              checked={showGroups}
              onChange={(e) => setShowGroups(e.target.checked)}
              inputProps={{ "aria-label": "Show multicast and broadcast" }}
              data-testid="topology-groups-toggle"
            />
          }
          label={<Typography sx={{ fontSize: 12 }}>Multicast / broadcast</Typography>}
        />
        <Tooltip title="Zoom out (Ctrl + scroll)">
          <IconButton size="small" onClick={() => zoomBy(1 / 1.25)} aria-label="Zoom out" data-testid="topology-zoom-out">
            <ZoomOutIcon fontSize="small" />
          </IconButton>
        </Tooltip>
        <Tooltip title="Zoom in (Ctrl + scroll)">
          <IconButton size="small" onClick={() => zoomBy(1.25)} aria-label="Zoom in" data-testid="topology-zoom-in">
            <ZoomInIcon fontSize="small" />
          </IconButton>
        </Tooltip>
        <Button
          size="small"
          variant="outlined"
          startIcon={<AutorenewIcon />}
          onClick={() => {
            pinned.current.clear();
            follow.current = true;
            setPositions(new Map());
            setLayoutEpoch((e) => e + 1);
          }}
          data-testid="topology-relayout"
        >
          Relayout
        </Button>
        <Button
          size="small"
          variant="outlined"
          startIcon={<CenterFocusStrongIcon />}
          onClick={() => {
            follow.current = true;
            fit();
          }}
          data-testid="topology-fit"
        >
          Fit
        </Button>
      </Stack>
      <Box
        sx={{
          display: "flex",
          height: CANVAS_HEIGHT,
          border: "1px solid var(--border)",
          borderRadius: 1,
          overflow: "hidden",
          bgcolor: "var(--surface-canvas)",
        }}
      >
        <Box ref={hostRef} sx={{ position: "relative", flex: 1, minWidth: 0 }}>
          {empty ? <EmptyState text={emptyText} inset testId="topology-empty" /> : null}
          <svg
            ref={svgRef}
            width="100%"
            height="100%"
            role="img"
            aria-label="Network topology"
            data-testid="topology-svg"
            style={{ display: "block", cursor: drag.current?.kind === "pan" ? "grabbing" : "grab", touchAction: "none" }}
            onPointerDown={onBackgroundDown}
            onPointerMove={onMove}
            onPointerUp={onUp}
            onPointerCancel={() => {
              drag.current = null;
            }}
          >
            <defs>
              <marker id="topo-arrow" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="9" markerHeight="9" markerUnits="userSpaceOnUse" orient="auto-start-reverse">
                <path d="M 0 0 L 10 5 L 0 10 z" style={{ fill: "var(--text-secondary)" }} />
              </marker>
              <marker id="topo-arrow-active" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="9" markerHeight="9" markerUnits="userSpaceOnUse" orient="auto-start-reverse">
                <path d="M 0 0 L 10 5 L 0 10 z" style={{ fill: "var(--info)" }} />
              </marker>
            </defs>
            <g transform={`translate(${view.tx} ${view.ty}) scale(${view.k})`}>
              {model.links.map((link) => {
                const a = byId.get(link.a);
                const b = byId.get(link.b);
                const pa = positions.get(link.a);
                const pb = positions.get(link.b);
                if (!a || !b || !pa || !pb) return null;
                const sa = nodeSize(a);
                const sb = nodeSize(b);
                const start = clipToBox(pa.x, pa.y, sa.w + 6, sa.h + 6, pb.x, pb.y);
                const end = clipToBox(pb.x, pb.y, sb.w + 6, sb.h + 6, pa.x, pa.y);
                const dimmed = neighbourKeys !== null && !neighbourKeys.has(link.key);
                const marker = link.active ? "url(#topo-arrow-active)" : "url(#topo-arrow)";
                return (
                  <g key={link.key} data-testid="topology-link" data-link={link.key} opacity={dimmed ? 0.18 : 1}>
                    <title>{link.tooltip}</title>
                    <line
                      x1={start.x}
                      y1={start.y}
                      x2={end.x}
                      y2={end.y}
                      markerEnd={link.forward ? marker : undefined}
                      markerStart={link.reverse ? marker : undefined}
                      strokeDasharray={link.group ? "6 5" : undefined}
                      style={{
                        stroke: link.active ? "var(--info)" : "var(--text-tertiary)",
                        strokeOpacity: link.active ? 0.9 : 0.55,
                        strokeWidth: linkWidth(link),
                      }}
                    />
                    {/* Wide invisible hit line for the tooltip. */}
                    <line x1={start.x} y1={start.y} x2={end.x} y2={end.y} style={{ stroke: "transparent", strokeWidth: 12 }} />
                  </g>
                );
              })}
              {model.nodes.map((node) => {
                const p = positions.get(node.id);
                if (!p) return null;
                const { w, h } = nodeSize(node);
                const isSelected = node.id === selected;
                const dimmed =
                  neighbourKeys !== null &&
                  !isSelected &&
                  !model.links.some((l) => neighbourKeys.has(l.key) && (l.a === node.id || l.b === node.id));
                const stroke = isSelected
                  ? "var(--accent-primary)"
                  : node.kind === "switch"
                    ? "var(--accent-secondary)"
                    : node.active
                      ? "var(--info)"
                      : "var(--border)";
                return (
                  <g
                    key={node.id}
                    transform={`translate(${p.x - w / 2} ${p.y - h / 2})`}
                    onPointerDown={onNodeDown(node.id)}
                    style={{ cursor: "pointer" }}
                    opacity={dimmed ? 0.3 : 1}
                    data-testid="topology-node"
                    data-node={node.id}
                    data-kind={node.kind}
                  >
                    <title>{`${node.title}\n${node.id}${node.node.ips.length ? `\n${node.node.ips.join(", ")}` : ""}`}</title>
                    <rect
                      width={w}
                      height={h}
                      rx={node.group ? h / 2 : 6}
                      strokeDasharray={node.group ? "4 3" : undefined}
                      style={{
                        fill: node.group ? "var(--surface-canvas)" : "var(--surface-raised-2)",
                        stroke,
                        strokeWidth: isSelected ? 2 : 1.25,
                      }}
                    />
                    {node.group ? (
                      <text x={w / 2} y={h / 2 + 4} textAnchor="middle" style={{ fill: "var(--text-secondary)", fontSize: 11, fontFamily: "var(--font-ui)" }}>
                        {truncate(node.title, 30)}
                      </text>
                    ) : (
                      <>
                        <text x={10} y={20} style={{ fill: "var(--text-primary)", fontSize: 13, fontWeight: 500, fontFamily: "var(--font-ui)" }}>
                          {truncate(node.title, node.badges.includes("GM") ? 17 : 22)}
                        </text>
                        <text x={10} y={37} style={{ fill: "var(--text-secondary)", fontSize: 11, fontFamily: "var(--font-mono)" }}>
                          {truncate(node.subtitle, 24)}
                        </text>
                        {node.badges.includes("GM") ? (
                          <g transform={`translate(${w - 34} 7)`} data-testid="topology-gm-badge">
                            <rect width={26} height={16} rx={3} style={{ fill: "var(--fill-subtle)", stroke: "var(--series-16)", strokeWidth: 1 }} />
                            <text x={13} y={12} textAnchor="middle" style={{ fill: "var(--series-16)", fontSize: 10, fontWeight: 700, fontFamily: "var(--font-mono)" }}>
                              GM
                            </text>
                          </g>
                        ) : null}
                      </>
                    )}
                  </g>
                );
              })}
            </g>
          </svg>
        </Box>
        <Box
          data-testid="topology-details"
          sx={{
            width: 300,
            flexShrink: 0,
            borderLeft: "1px solid var(--border)",
            bgcolor: "var(--surface-raised)",
            overflowY: "auto",
            p: 1.5,
          }}
        >
          {selectedView && selectedRows ? (
            <Stack spacing={1}>
              <Typography sx={{ fontSize: 14, fontWeight: 500 }} data-testid="topology-details-title">
                {selectedView.title}
              </Typography>
              {selectedRows.map((row) => (
                <Box key={row.label}>
                  <Typography sx={{ fontSize: 11, color: "text.secondary" }}>{row.label}</Typography>
                  <Typography sx={{ ...MONO, fontSize: 12, wordBreak: "break-word" }} data-testid={`topology-detail-${row.label.toLowerCase().replace(/\s+/g, "-")}`}>
                    {row.value}
                  </Typography>
                </Box>
              ))}
            </Stack>
          ) : (
            <Stack spacing={1}>
              <Typography sx={{ fontSize: 13, color: "text.secondary" }}>
                Select a node for its addresses, services and counters. Drag a node to pin it, drag the background to pan, Ctrl + scroll to zoom.
              </Typography>
              <Typography sx={{ fontSize: 12, color: "text.secondary" }}>
                One node per MAC address seen on the wire. Arrows point from sender to receiver; blue marks traffic in the last 2 s;
                dashed lines go to multicast and broadcast groups. Switches forward frames invisibly and only appear when they announce
                themselves over LLDP.
              </Typography>
            </Stack>
          )}
        </Box>
      </Box>
    </Stack>
  );
}
