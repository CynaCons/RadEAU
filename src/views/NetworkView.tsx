/**
 * Network view (SRS_visual_ui.md §5.8, §1.5): Connection panel from the
 * shared session store and the live Topology with the endpoint and
 * conversation tables. The SOME/IP services, SD monitor and PTP panels moved
 * to the Protocols view (§5.6, VU-035); a line of links points to them. No
 * fabricated ECUs, counters, or topology.
 */

import {
  Alert,
  Box,
  Button,
  Chip,
  CircularProgress,
  Link,
  Stack,
  Tooltip,
  Typography,
} from "@mui/material";
import FiberManualRecordIcon from "@mui/icons-material/FiberManualRecord";
import HubIcon from "@mui/icons-material/Hub";
import SettingsEthernetIcon from "@mui/icons-material/SettingsEthernet";
import QueryStatsIcon from "@mui/icons-material/QueryStats";
import { useEffect, useMemo } from "react";
import { EmptyState } from "../components/EmptyState";
import { RaisedPanel } from "../components/RaisedPanel";
import { TopologyCanvas } from "../components/TopologyCanvas";
import { CanBusPanel } from "./CanBusPanel";
import { isDesktop } from "../runtime/desktop";
import { TOPOLOGY_POLL_MS, topologyStore } from "../runtime/topologyStore";
import { analysisStore } from "../runtime/analysisStore";
import {
  droppedBreakdownTooltip,
  linkChipColorVar,
} from "../runtime/captureSource";
import {
  buildNetworkAnalysisTables,
  connectionPanelModel,
  NETWORK_EMPTY,
  nodeRows,
  nodesCaption,
  type NodeRow,
} from "../runtime/networkDisplay";
import { NODES_POLL_MS, nodesStore } from "../runtime/nodesStore";
import { listedFile, useListedFile } from "../runtime/useListedFile";
import { FILE_READING } from "../runtime/protocolsDisplay";
import { sessionStore } from "../runtime/sessionStore";
import {
  automationClientsStore,
  automationStatusText,
} from "../runtime/automationClientsStore";
import { shallowEqual, useStoreSelector } from "../runtime/useStoreSelector";
import { useViewActive, useViewLifecycle } from "../shell/viewLifecycle";
import { PROTOCOL_PAGES, type ProtocolPageId } from "../runtime/protocolsDisplay";
import {
  conversationColumns,
  EmptyAnalysisTable,
  endpointColumns,
  MONO,
  SnapshotTable,
  type TextColumn,
} from "./AnalysisTables";
import { openProtocolPage } from "./protocolsNavigation";

const MOVED_PAGES: readonly ProtocolPageId[] = ["someip", "sd", "ptp"];

/**
 * VU-035: one line in place of the SOME/IP services, SD monitor and PTP
 * panels, each name a link to its page in the Protocols view.
 */
function MovedPanelLinks() {
  return (
    <Typography
      sx={{ fontSize: 13, color: "text.secondary", px: 0.5 }}
      data-testid="network-protocols-links"
    >
      SOME/IP services, the SD monitor and PTP are in Protocols:{" "}
      {MOVED_PAGES.map((id, i) => {
        const label = PROTOCOL_PAGES.find((p) => p.id === id)?.label ?? id;
        return (
          <span key={id}>
            {i > 0 ? " · " : null}
            <Link
              component="button"
              type="button"
              underline="hover"
              onClick={() => openProtocolPage(id)}
              sx={{ fontSize: 13, verticalAlign: "baseline", color: "var(--accent-primary)" }}
              data-testid={`network-link-${id}`}
            >
              {label}
            </Link>
          </span>
        );
      })}
    </Typography>
  );
}

function NetworkStatsChips(props: { active: boolean }) {
  const rawStats = useStoreSelector(sessionStore, (snapshot) => snapshot.stats, Object.is, props.active);
  if (!rawStats) return null;
  const snapshot = sessionStore.getSnapshot();
  const stats = connectionPanelModel({ ...snapshot, stats: rawStats }).stats;
  if (!stats) return null;
  const droppedWarning = stats.dropped > 0;
  const droppedTooltip = droppedBreakdownTooltip(rawStats);
  return (
    <>
      <Chip size="small" variant="outlined" label={`Received ${stats.received.toLocaleString("en-US")}`} data-testid="network-stat-received" />
      <Chip size="small" variant="outlined" label={`Emitted ${stats.emitted.toLocaleString("en-US")}`} data-testid="network-stat-emitted" />
      <Tooltip title={droppedTooltip}>
        <Chip size="small" variant="outlined" label={`Dropped ${stats.dropped.toLocaleString("en-US")}`} data-testid="network-stat-dropped"
          sx={droppedWarning ? { color: "var(--warning)", borderColor: "var(--warning)" } : undefined} />
      </Tooltip>
      <Chip size="small" variant="outlined" label={`Gaps ${stats.gaps.toLocaleString("en-US")}`} data-testid="network-stat-gaps" />
      <Chip size="small" variant="outlined" label={`Malformed ${stats.malformed.toLocaleString("en-US")}`} data-testid="network-stat-malformed" />
    </>
  );
}

function NetworkStatsDetails(props: { active: boolean }) {
  const rawStats = useStoreSelector(sessionStore, (snapshot) => snapshot.stats, Object.is, props.active);
  if (!rawStats) return null;
  const stats = connectionPanelModel({ ...sessionStore.getSnapshot(), stats: rawStats }).stats;
  if (!stats) return null;
  return (
    <>
      {stats.classLine ? (
        <Typography sx={{ ...MONO, fontSize: 12, color: "text.secondary" }} data-testid="network-stat-classes">{stats.classLine}</Typography>
      ) : null}
      {stats.caption ? (
        <Typography sx={{ fontSize: 12, color: "text.secondary" }} data-testid="network-stats-caption">{stats.caption}</Typography>
      ) : null}
    </>
  );
}

const nodeColumns: readonly TextColumn<NodeRow>[] = [
  { key: "node", label: "Node", mono: true },
  { key: "name", label: "Name" },
  { key: "state", label: "State", mono: true },
  { key: "peer", label: "Peer", mono: true },
  { key: "injected", label: "Injected", align: "right", mono: true },
  { key: "received", label: "Received", align: "right", mono: true },
  { key: "dropped", label: "Dropped", align: "right", mono: true },
  { key: "reason", label: "Reason" },
];

/**
 * AU-035: external nodes on the node plane (TCP 5562) with their state.
 * State changes arrive as `nodes:state`; the counters refresh once a second
 * while a node is attached and the view is visible.
 */
function ExternalNodes({ active }: { active: boolean }) {
  const list = useStoreSelector(nodesStore, (s) => s, Object.is, active);
  const attached = list?.attached ?? 0;
  useEffect(() => {
    if (!active || !isDesktop()) return;
    void nodesStore.refresh();
    if (attached === 0) return;
    const id = window.setInterval(() => void nodesStore.refresh(), NODES_POLL_MS);
    return () => window.clearInterval(id);
  }, [active, attached]);
  const rows = useMemo(() => nodeRows(list), [list]);
  if (!rows) {
    return (
      <Box sx={{ position: "relative", height: 36 }}>
        <EmptyState
          text={NETWORK_EMPTY.externalNodes}
          inset
          testId="network-external-nodes-empty"
        />
      </Box>
    );
  }
  return (
    <Stack spacing={1} data-testid="network-external-nodes">
      <Typography sx={{ fontSize: 12, color: "text.secondary" }} data-testid="network-external-nodes-caption">
        {nodesCaption(list)}
      </Typography>
      <SnapshotTable
        testId="network-external-nodes-table"
        columns={nodeColumns}
        rows={rows}
        rowKey={(row) => row.key}
        rowTestId={(row) => `network-node-${row.key}`}
      />
    </Stack>
  );
}

/** AU-009: the automation endpoint's live status (agents connected via radeau-mcp). */
function AutomationStatus({ active }: { active: boolean }) {
  const text = useStoreSelector(automationClientsStore, automationStatusText, Object.is, active);
  return (
    <Typography sx={AUTOMATION_STATUS_SX} data-testid="network-automation-status">
      {text}
    </Typography>
  );
}

const AUTOMATION_STATUS_SX = { fontSize: 13, color: "text.secondary", px: 1.5 } as const;

/**
 * NV-006/NV-007: the live topology canvas. Polls the core once a second while
 * a session runs and the view is visible, once more when the session stops,
 * and once whenever the view is shown.
 */
function LiveTopology(props: { active: boolean; running: boolean }) {
  const { active, running } = props;
  const topology = useStoreSelector(topologyStore, (s) => s, Object.is, active);
  const file = useListedFile(running, active);
  useEffect(() => {
    if (!active || !isDesktop()) return;
    void topologyStore.refresh(file);
    if (!running) return;
    const id = window.setInterval(() => void topologyStore.refresh(), TOPOLOGY_POLL_MS);
    return () => window.clearInterval(id);
  }, [active, running, file]);
  const emptyText = !isDesktop()
    ? NETWORK_EMPTY.topologyBrowser
    : running
      ? NETWORK_EMPTY.topologyWaiting
      : file === null
        ? NETWORK_EMPTY.topologyStopped
        : topology.data
          ? NETWORK_EMPTY.topologyFileNone
          : FILE_READING;
  return (
    <>
      <TopologyCanvas snapshot={topology.data} live={running && active} emptyText={emptyText} />
      {topology.error && isDesktop() ? (
        <Alert severity="error" data-testid="network-topology-error">
          {topology.error}
        </Alert>
      ) : null}
    </>
  );
}

export function NetworkView() {
  useViewLifecycle("network", {});
  const active = useViewActive("network");
  const analysis = useStoreSelector(
    analysisStore,
    ({ running, result, error }) => ({ running, result, error }),
    shallowEqual,
    active,
  );
  const session = useStoreSelector(
    sessionStore,
    ({ running, sourceKind, simAddr, pcapPath, pcapStreamAddr, liveInterfaceId, relayAddr, relayInterface, linkStatus, sessionInfo, canChannels }) =>
      ({ running, sourceKind, simAddr, pcapPath, pcapStreamAddr, liveInterfaceId, relayAddr, relayInterface, linkStatus, sessionInfo, canChannels }),
    shallowEqual,
    active,
  );
  const model = useMemo(
    () =>
      connectionPanelModel({
        running: session.running,
        sourceKind: session.sourceKind,
        simAddr: session.simAddr,
        pcapPath: session.pcapPath,
        pcapStreamAddr: session.pcapStreamAddr,
        liveInterfaceId: session.liveInterfaceId,
        canChannels: session.canChannels,
        relayAddr: session.relayAddr,
        relayInterface: session.relayInterface,
        linkStatus: session.linkStatus,
        sessionInfo: session.sessionInfo,
        stats: null,
      }),
    [session],
  );
  const listedPath = useListedFile(session.running, active);
  const tables = useMemo(
    () => (analysis.result ? buildNetworkAnalysisTables(analysis.result) : null),
    [analysis.result],
  );

  const linkColor = model.linkState
    ? linkChipColorVar(model.linkState)
    : "var(--text-secondary)";
  return (
    <Stack spacing={2}>
      <RaisedPanel
        icon={<SettingsEthernetIcon sx={{ color: "var(--accent-primary)" }} />}
        title="Connection"
        subtitle="Everything the core is connected to in this session."
        testId="network-connection-panel"
      >
        <Stack spacing={2}>
          <Box>
            <Typography sx={{ fontSize: 14, fontWeight: 500 }} data-testid="network-source-kind">
              {model.sourceLabel}
            </Typography>
            {model.address ? (
              <Typography
                sx={{ ...MONO, fontSize: 13, color: "text.secondary" }}
                data-testid="network-source-addr"
              >
                {model.address}
              </Typography>
            ) : null}
            {model.scenario ? (
              <Typography
                sx={{ fontSize: 13, color: "text.secondary" }}
                data-testid="network-source-scenario"
              >
                Scenario: {model.scenario}
              </Typography>
            ) : null}
            {model.timestampSource ? (
              <Typography
                sx={{ fontSize: 13, color: "text.secondary" }}
                data-testid="network-timestamp-source"
              >
                Timestamp source: {model.timestampSource}
              </Typography>
            ) : null}
          </Box>

          {model.stoppedHint ? (
            <Typography
              sx={{ fontSize: 14, color: "text.secondary" }}
              data-testid="network-stopped-hint"
            >
              {model.stoppedHint}
            </Typography>
          ) : null}

          <Stack direction="row" spacing={1} flexWrap="wrap" useFlexGap>
            <Chip
              size="small"
              variant="outlined"
              icon={<FiberManualRecordIcon sx={{ fontSize: 10 }} />}
              label={model.sessionChipLabel}
              data-testid="network-session-chip"
              // The chip's own icon rule outranks an sx colour on the icon itself.
              sx={{
                "& .MuiChip-icon": {
                  color: model.running ? "var(--success)" : "var(--text-secondary)",
                },
              }}
            />
            {model.linkChipLabel ? (
              <Chip
                size="small"
                variant="outlined"
                icon={<FiberManualRecordIcon sx={{ fontSize: 10 }} />}
                label={model.linkChipLabel}
                data-testid="network-link-chip"
                sx={{
                  color: linkColor,
                  borderColor: linkColor,
                  "& .MuiChip-icon": { color: linkColor },
                }}
              />
            ) : null}
            {model.linkDetail ? (
              <Typography
                sx={{ ...MONO, fontSize: 12, color: "text.secondary", alignSelf: "center" }}
                data-testid="network-link-detail"
              >
                {model.linkDetail}
              </Typography>
            ) : null}
            <NetworkStatsChips active={active} />
          </Stack>

          <NetworkStatsDetails active={active} />

          <Stack direction="row" spacing={1.5} alignItems="center" flexWrap="wrap" useFlexGap>
            <Button
              variant="outlined"
              size="small"
              startIcon={
                analysis.running ? (
                  <CircularProgress size={14} color="inherit" />
                ) : (
                  <QueryStatsIcon />
                )
              }
              disabled={analysis.running}
              onClick={() => {
                const listed = listedFile();
                void analysisStore.run(listed === null ? { kind: "ring" } : { kind: "file", path: listed });
              }}
              data-testid="network-analyze-btn"
            >
              {listedPath === null ? "Analyze buffered trace" : "Analyze file"}
            </Button>
            {tables ? (
              <Typography
                sx={{ fontSize: 12, color: "text.secondary" }}
                data-testid="network-analysis-caption"
              >
                {tables.caption}
              </Typography>
            ) : null}
          </Stack>
          {analysis.error ? (
            <Alert severity="error" data-testid="network-analysis-error">
              {analysis.error}
            </Alert>
          ) : null}

          <ExternalNodes active={active} />
          <AutomationStatus active={active} />
        </Stack>
      </RaisedPanel>

      {/* VU-035: the protocol panels live in the Protocols view now. */}
      <MovedPanelLinks />

      {/* NV-004 */}
      <CanBusPanel active={active} running={session.running} />

      <RaisedPanel
        icon={<HubIcon sx={{ color: "var(--info)" }} />}
        title="Topology"
        subtitle="Every MAC address seen on the wire and who talks to whom, derived live from the traffic of the current session."
        testId="network-topology-panel"
      >
        <Stack spacing={1.5}>
        <LiveTopology active={active} running={session.running} />
        {tables ? (
          <Stack spacing={1.5}>
            {tables.endpoints.length > 0 ? (
              <SnapshotTable
                testId="network-endpoints-table"
                columns={endpointColumns}
                rows={tables.endpoints}
                rowKey={(row) => row.endpoint}
              />
            ) : (
              <EmptyAnalysisTable
                text="snapshot has no endpoints"
                testId="network-endpoints-empty"
              />
            )}
            {tables.conversations.length > 0 ? (
              <SnapshotTable
                testId="network-conversations-table"
                columns={conversationColumns}
                rows={tables.conversations}
                rowKey={(row, index) => `${row.peers}-${index}`}
              />
            ) : (
              <EmptyAnalysisTable
                text="snapshot has no conversations"
                testId="network-conversations-empty"
              />
            )}
          </Stack>
        ) : null}
        </Stack>
      </RaisedPanel>

    </Stack>
  );
}
