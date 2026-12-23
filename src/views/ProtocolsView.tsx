/**
 * Protocols view (SRS_visual_ui.md §5.6, VU-033): laid out like Simulation,
 * a collapsible secondary rail listing the protocols (DoIP, SOME/IP,
 * SOME/IP-SD, PTP) and the selected protocol's page beside it. The rail
 * state and the selected page are kept between starts. A page not built yet
 * would be listed disabled with its caption. DoIP (VU-034) is DoipPage.
 *
 * SOME/IP, SOME/IP-SD and PTP (VU-035) carry the panels that were in the
 * Network view, unchanged in content and test ids, under a source strip:
 * session state and the "Analyze buffered trace" action that fills them.
 * The SOME/IP-SD page adds the live SD state machine above them (NV-002),
 * the PTP page the live sync tree with offset and rate charts (NV-003).
 */

import {
  Alert,
  Box,
  Button,
  Chip,
  CircularProgress,
  FormControlLabel,
  MenuItem,
  Stack,
  Switch,
  TextField,
  Typography,
} from "@mui/material";
import type { SvgIconComponent } from "@mui/icons-material";
import CellTowerIcon from "@mui/icons-material/CellTower";
import DirectionsCarIcon from "@mui/icons-material/DirectionsCar";
import LanIcon from "@mui/icons-material/Lan";
import FiberManualRecordIcon from "@mui/icons-material/FiberManualRecord";
import MedicalServicesIcon from "@mui/icons-material/MedicalServices";
import QueryStatsIcon from "@mui/icons-material/QueryStats";
import ScheduleIcon from "@mui/icons-material/Schedule";
import { useEffect, useMemo } from "react";
import { RaisedPanel } from "../components/RaisedPanel";
import { SecondaryRail, type RailPage } from "../components/SecondaryRail";
import { analysisStore } from "../runtime/analysisStore";
import {
  buildNetworkAnalysisTables,
  NETWORK_EMPTY,
  type NetworkAnalysisTables,
} from "../runtime/networkDisplay";
import {
  PROTOCOL_PAGES,
  protocolPageStore,
  protocolsRailStore,
  type ProtocolPageId,
} from "../runtime/protocolsDisplay";
import {
  autoRefreshStore,
  ProtocolsRefreshLoop,
  refreshCaption,
  REFRESH_PERIODS_MS,
  refreshPeriodStore,
  type RefreshPeriodMs,
} from "../runtime/protocolsRefresh";
import { listedFile, useListedFile } from "../runtime/useListedFile";
import { sessionStore } from "../runtime/sessionStore";
import { shallowEqual, useStoreSelector } from "../runtime/useStoreSelector";
import { useViewActive, useViewLifecycle } from "../shell/viewLifecycle";
import { CanStatePanel } from "./CanStatePanel";
import { DoipPage } from "./DoipPage";
import { PtpStatePanel } from "./PtpStatePanel";
import { SdClientPanel } from "./SdClientPanel";
import { SdStatePanel } from "./SdStatePanel";
import {
  EmptyAnalysisTable,
  ptpColumns,
  sdColumns,
  SnapshotTable,
  someIpColumns,
} from "./AnalysisTables";

const ICONS: Record<ProtocolPageId, SvgIconComponent> = {
  doip: MedicalServicesIcon,
  someip: LanIcon,
  sd: CellTowerIcon,
  ptp: ScheduleIcon,
  can: DirectionsCarIcon,
};

const RAIL_PAGES: readonly RailPage<ProtocolPageId>[] = PROTOCOL_PAGES.map((p) => ({
  id: p.id,
  label: p.label,
  icon: ICONS[p.id],
  ...(p.unavailable !== undefined ? { unavailable: p.unavailable } : {}),
}));

/**
 * VU-042: one loop for the three analysis pages; it re-runs the ring analysis
 * keeping the previous tables on screen until the new snapshot lands.
 */
const refreshLoop = new ProtocolsRefreshLoop(() =>
  analysisStore.run({ kind: "ring" }, undefined, { keepResult: true }),
);

/**
 * The source strip every analysis-backed page starts with (§5.6 skeleton):
 * whether a session runs, and the action that takes a snapshot of the
 * buffered trace for the tables below.
 */
function AnalysisSourceStrip(props: {
  readonly active: boolean;
  readonly tables: NetworkAnalysisTables | null;
}) {
  const { active, tables } = props;
  const running = useStoreSelector(sessionStore, (s) => s.running, Object.is, active);
  const analysis = useStoreSelector(
    analysisStore,
    ({ running: busy, error }) => ({ busy, error }),
    shallowEqual,
    active,
  );
  const autoRefresh = useStoreSelector(autoRefreshStore, (v) => v, Object.is, active);
  const periodMs = useStoreSelector(refreshPeriodStore, (v) => v, Object.is, active);
  const loop = useStoreSelector(refreshLoop, (v) => v, Object.is, active);
  const file = useListedFile(running, active);
  const refreshText = refreshCaption(autoRefresh, periodMs, loop);
  // A refresh every period would flash the spinner: only a press shows it.
  const showSpinner = analysis.busy && !(autoRefresh && running);
  return (
    <Stack spacing={1} data-testid="protocols-source-strip">
      <Stack direction="row" spacing={1.5} alignItems="center" flexWrap="wrap" useFlexGap>
        <Chip
          size="small"
          variant="outlined"
          icon={<FiberManualRecordIcon sx={{ fontSize: 10 }} />}
          label={running ? "Session running" : "Session stopped"}
          data-testid="protocols-session-chip"
          // The chip's own icon rule outranks an sx colour on the icon itself.
          sx={{ "& .MuiChip-icon": { color: running ? "var(--success)" : "var(--text-secondary)" } }}
        />
        <Button
          variant="outlined"
          size="small"
          startIcon={showSpinner ? <CircularProgress size={14} color="inherit" /> : <QueryStatsIcon />}
          disabled={analysis.busy}
          onClick={() => {
            const listed = listedFile();
            void analysisStore.run(listed === null ? { kind: "ring" } : { kind: "file", path: listed });
          }}
          data-testid="protocols-analyze-btn"
        >
          {file === null ? "Analyze buffered trace" : "Analyze file"}
        </Button>
        <FormControlLabel
          sx={{ mr: 0 }}
          control={
            <Switch
              size="small"
              checked={autoRefresh}
              onChange={(e) => autoRefreshStore.set(e.target.checked)}
              inputProps={{ "aria-label": "Auto refresh" }}
              data-testid="protocols-autorefresh-switch"
            />
          }
          label={<Typography sx={{ fontSize: 13 }}>Auto refresh</Typography>}
        />
        <TextField
          select
          size="small"
          label="Every"
          value={periodMs}
          onChange={(e) => refreshPeriodStore.set(Number(e.target.value) as RefreshPeriodMs)}
          sx={{ width: 96 }}
          slotProps={{ htmlInput: { "data-testid": "protocols-refresh-period" } }}
        >
          {REFRESH_PERIODS_MS.map((ms) => (
            <MenuItem key={ms} value={ms}>
              {ms / 1000} s
            </MenuItem>
          ))}
        </TextField>
        {refreshText ? (
          <Typography
            sx={{ fontSize: 12, color: "text.secondary" }}
            data-testid="protocols-refresh-caption"
          >
            {refreshText}
          </Typography>
        ) : null}
        {tables ? (
          <Typography
            sx={{ fontSize: 12, color: "text.secondary" }}
            data-testid="protocols-analysis-caption"
          >
            {tables.caption}
          </Typography>
        ) : null}
      </Stack>
      {analysis.error ? (
        <Alert severity="error" data-testid="protocols-analysis-error">
          {analysis.error}
        </Alert>
      ) : null}
    </Stack>
  );
}

function SomeIpPanel({ tables }: { tables: NetworkAnalysisTables | null }) {
  return (
    <RaisedPanel
      icon={<QueryStatsIcon sx={{ color: "var(--success)" }} />}
      title="SOME/IP services"
      subtitle="Per service/method/sender counts, periods, latency, and retained gaps from the last analysis snapshot."
      testId="network-someip-panel"
    >
      {tables ? (
        tables.someip.length > 0 ? (
          <SnapshotTable
            testId="network-someip-table"
            columns={someIpColumns}
            rows={tables.someip}
            rowKey={(row, index) => `${row.testId}-${row.sender}-${index}`}
            rowTestId={(row) => row.testId}
          />
        ) : (
          <EmptyAnalysisTable text="snapshot has no SOME/IP services" testId="network-someip-empty" />
        )
      ) : (
        <EmptyAnalysisTable text={NETWORK_EMPTY.analysis} testId="network-someip-empty" />
      )}
    </RaisedPanel>
  );
}

function SdPanel({ tables }: { tables: NetworkAnalysisTables | null }) {
  return (
    <RaisedPanel
      icon={<CellTowerIcon sx={{ color: "var(--accent-secondary)" }} />}
      title="SD offer statistics"
      subtitle="Per instance and sender: offers, stop offers, offer period, TTL and reboots from the last analysis snapshot."
      testId="network-sd-panel"
    >
      {tables ? (
        tables.sd.length > 0 ? (
          <SnapshotTable
            testId="network-sd-table"
            columns={sdColumns}
            rows={tables.sd}
            rowKey={(row, index) => `${row.serviceInstance}-${row.sender}-${index}`}
          />
        ) : (
          <EmptyAnalysisTable text="snapshot has no SD instances" testId="network-sd-empty" />
        )
      ) : (
        <EmptyAnalysisTable text={NETWORK_EMPTY.analysis} testId="network-sd-empty" />
      )}
    </RaisedPanel>
  );
}

function PtpPanel({ tables }: { tables: NetworkAnalysisTables | null }) {
  return (
    <RaisedPanel
      icon={<ScheduleIcon sx={{ color: "var(--series-16)" }} />}
      title="PTP sender statistics"
      subtitle="Per gPTP sender: message counts, Sync period and grandmaster from the last analysis snapshot."
      testId="network-ptp-panel"
    >
      {tables ? (
        tables.ptp.length > 0 ? (
          <SnapshotTable
            testId="network-ptp-table"
            columns={ptpColumns}
            rows={tables.ptp}
            rowKey={(row) => row.sender}
          />
        ) : (
          <EmptyAnalysisTable text="snapshot has no PTP senders" testId="network-ptp-empty" />
        )
      ) : (
        <EmptyAnalysisTable text={NETWORK_EMPTY.analysis} testId="network-ptp-empty" />
      )}
    </RaisedPanel>
  );
}

export function ProtocolsView() {
  useViewLifecycle("protocols", {});
  const active = useViewActive("protocols");
  const railExpanded = useStoreSelector(protocolsRailStore, (v) => v, Object.is, true);
  const activePage = useStoreSelector(protocolPageStore, (v) => v, Object.is, true);
  const result = useStoreSelector(analysisStore, (s) => s.result, Object.is, active);
  const tables = useMemo(() => (result ? buildNetworkAnalysisTables(result) : null), [result]);
  // The session state is read even while hidden so a stop is never missed.
  const running = useStoreSelector(sessionStore, (s) => s.running, Object.is, true);
  const autoRefresh = useStoreSelector(autoRefreshStore, (v) => v, Object.is, true);
  const periodMs = useStoreSelector(refreshPeriodStore, (v) => v, Object.is, true);
  const analysisPage = activePage !== "doip" && activePage !== "can";
  useEffect(() => {
    refreshLoop.update({
      enabled: autoRefresh,
      running,
      visible: active && analysisPage,
      periodMs,
    });
  }, [autoRefresh, running, active, analysisPage, periodMs]);

  return (
    <Box sx={{ flex: 1, minHeight: 0, display: "flex", flexDirection: "row" }}>
      <SecondaryRail
        title="Protocols"
        testIdPrefix="protocols"
        pages={RAIL_PAGES}
        activePage={activePage}
        onSelect={(id) => protocolPageStore.set(id)}
        expanded={railExpanded}
        onToggle={() => protocolsRailStore.set(!railExpanded)}
      />
      <Box
        sx={{ flex: 1, minWidth: 0, overflow: "auto", p: "24px" }}
        data-testid={`protocols-page-${activePage}`}
      >
        {activePage === "doip" ? (
          <DoipPage active={active} />
        ) : activePage === "can" ? (
          <CanStatePanel active={active} running={running} />
        ) : (
          <Stack spacing={2}>
            {activePage === "sd" ? <SdClientPanel active={active} /> : null}
            <AnalysisSourceStrip active={active} tables={tables} />
            {activePage === "someip" ? (
              <SomeIpPanel tables={tables} />
            ) : activePage === "sd" ? (
              <>
                <SdStatePanel active={active} running={running} />
                <SdPanel tables={tables} />
              </>
            ) : (
              <>
                <PtpStatePanel active={active} running={running} />
                <PtpPanel tables={tables} />
              </>
            )}
          </Stack>
        )}
      </Box>
    </Box>
  );
}
