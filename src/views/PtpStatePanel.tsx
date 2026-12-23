/**
 * NV-003: the PTP status on the Protocols view's PTP page. The core follows
 * the gPTP domain passively (Sync / Follow_Up, Pdelay, Announce) and this
 * panel shows its sync tree — grandmaster, bridge, every clock under the
 * bridge port that measured it — with each clock's offset to the
 * grandmaster, rate ratio and path delay, and two history charts (offset,
 * rate) on the standard chart stack. Polled once a second while a session
 * runs and the page is visible, once when it stops and whenever it is shown.
 */

import {
  Box,
  Stack,
  Table,
  TableBody,
  TableCell,
  TableContainer,
  TableHead,
  TableRow,
  ToggleButton,
  ToggleButtonGroup,
  Typography,
} from "@mui/material";
import ScheduleIcon from "@mui/icons-material/Schedule";
import { useEffect, useMemo } from "react";
import { RaisedPanel } from "../components/RaisedPanel";
import { isDesktop } from "../runtime/desktop";
import {
  chartedClocks,
  clockLabel,
  formatOffsetNs,
  formatPpm,
  PTP_POLL_MS,
  ptpCaption,
  ptpChartBlock,
  ptpStateStore,
  ptpTone,
  ptpTreeRows,
  type PtpTone,
} from "../runtime/ptpStateStore";
import { useStoreSelector } from "../runtime/useStoreSelector";
import { PTP_WINDOWS_S, ptpWindowSetting, type PtpWindowS } from "../runtime/viewSettings";
import { EmptyAnalysisTable, MONO } from "./AnalysisTables";
import { FILE_READING } from "../runtime/protocolsDisplay";
import { useListedFile } from "../runtime/useListedFile";
import { PtpChart } from "./PtpChart";

const TONE_COLOR: Record<PtpTone, string> = {
  ok: "var(--success)",
  pending: "var(--warning)",
  fault: "var(--error)",
  neutral: "var(--text-secondary)",
};

const HEAD_SX = {
  bgcolor: "var(--surface-raised-2)",
  color: "text.secondary",
  fontSize: 12,
  fontWeight: 500,
  py: 0.75,
} as const;
const CELL_SX = { fontSize: 13, py: 0.75, borderColor: "var(--border)" } as const;
const TABLE_SX = { border: "1px solid var(--border)", borderRadius: 1, overflowX: "auto" } as const;

export const PTP_EMPTY = {
  browser: "The PTP state is derived by the desktop core",
  waiting: "No gPTP messages observed yet in this session",
  stopped: "Start a session to follow the gPTP domain",
  fileNone: "This file holds no gPTP messages",
} as const;

const ROLE_LABEL = { grandmaster: "grandmaster", bridge: "bridge", endStation: "end station" } as const;

function windowLabel(s: PtpWindowS): string {
  return s < 60 ? `${s} s` : `${s / 60} min`;
}

export function PtpStatePanel(props: { readonly active: boolean; readonly running: boolean }) {
  const { active, running } = props;
  const state = useStoreSelector(ptpStateStore, (s) => s, Object.is, active);
  const windowS = useStoreSelector(ptpWindowSetting, (v) => v, Object.is, active);
  const file = useListedFile(running, active);
  useEffect(() => {
    if (!active || !isDesktop()) return;
    void ptpStateStore.refresh(file);
    if (!running) return;
    const id = window.setInterval(() => void ptpStateStore.refresh(), PTP_POLL_MS);
    return () => window.clearInterval(id);
  }, [active, running, file]);
  const data = state.data;
  const rows = useMemo(() => (data ? ptpTreeRows(data) : []), [data]);
  const charted = useMemo(() => (data ? chartedClocks(data) : []), [data]);
  const labels = useMemo(() => charted.map(clockLabel), [charted]);
  const offsetBlock = useMemo(
    () => ptpChartBlock(charted, "offset", data?.nowS ?? 0, windowS),
    [charted, data, windowS],
  );
  const rateBlock = useMemo(() => ptpChartBlock(charted, "rate", data?.nowS ?? 0, windowS), [charted, data, windowS]);
  const emptyText = !isDesktop()
    ? PTP_EMPTY.browser
    : running
      ? PTP_EMPTY.waiting
      : file === null
        ? PTP_EMPTY.stopped
        : data
          ? PTP_EMPTY.fileNone
          : FILE_READING;
  const empty = !data || data.clocks.length === 0;

  return (
    <RaisedPanel
      icon={<ScheduleIcon sx={{ color: "var(--series-16)" }} />}
      title="PTP status"
      subtitle="The gPTP sync tree followed passively from the wire: each clock's offset to the grandmaster and rate ratio from the Pdelay exchanges its bridge port asks, against grandmaster time from Sync / Follow_Up."
      testId="ptp-state-panel"
    >
      <Stack spacing={1.5}>
        {data ? (
          <Typography sx={{ fontSize: 12, color: "text.secondary" }} data-testid="ptp-state-caption">
            {ptpCaption(data)}
          </Typography>
        ) : null}
        {state.error ? (
          <Typography sx={{ fontSize: 12, color: "var(--error)" }} data-testid="ptp-state-error">
            {state.error}
          </Typography>
        ) : null}
        {empty ? (
          <EmptyAnalysisTable text={emptyText} testId="ptp-state-empty" />
        ) : (
          <>
            <TableContainer sx={TABLE_SX} data-testid="ptp-tree">
              <Table size="small">
                <TableHead>
                  <TableRow>
                    {(
                      [
                        ["Clock", false],
                        ["Role", false],
                        ["State", false],
                        ["Offset to GM", true],
                        ["Rate", true],
                        ["Path delay", true],
                        ["Measured", true],
                      ] as const
                    ).map(([label, right]) => (
                      <TableCell key={label} align={right ? "right" : "left"} sx={HEAD_SX}>
                        {label}
                      </TableCell>
                    ))}
                  </TableRow>
                </TableHead>
                <TableBody>
                  {rows.map(({ key, testId, depth, clock, via }) => {
                    const tone = ptpTone(clock.state);
                    return (
                      <TableRow key={key} data-testid={testId} data-state={clock.state}>
                        <TableCell sx={CELL_SX}>
                          <Stack direction="row" spacing={0.75} alignItems="baseline" sx={{ pl: depth * 2.5 }}>
                            {depth > 0 ? (
                              <Box component="span" sx={{ color: "text.secondary", ...MONO }}>
                                └
                              </Box>
                            ) : null}
                            <Box component="span" sx={{ fontWeight: 500 }}>
                              {clockLabel(clock)}
                            </Box>
                            <Box component="span" sx={{ color: "text.secondary", fontSize: 11, ...MONO }}>
                              {clock.identity}
                            </Box>
                          </Stack>
                        </TableCell>
                        <TableCell sx={{ ...CELL_SX, color: "text.secondary" }}>
                          {ROLE_LABEL[clock.role]}
                          {via ? ` · ${via}` : ""}
                        </TableCell>
                        <TableCell sx={CELL_SX}>
                          <Stack direction="row" spacing={0.75} alignItems="center">
                            <Box component="span" sx={{ width: 8, height: 8, borderRadius: "50%", bgcolor: TONE_COLOR[tone] }} />
                            <Box component="span" sx={{ color: TONE_COLOR[tone], fontWeight: 500 }}>
                              {clock.state}
                            </Box>
                          </Stack>
                        </TableCell>
                        <TableCell align="right" sx={{ ...CELL_SX, ...MONO }} data-testid={`${testId}-offset`}>
                          {formatOffsetNs(clock.offsetNs)}
                        </TableCell>
                        <TableCell align="right" sx={{ ...CELL_SX, ...MONO }}>
                          {formatPpm(clock.ratePpm)}
                        </TableCell>
                        <TableCell align="right" sx={{ ...CELL_SX, ...MONO }}>
                          {clock.pathDelayNs === null ? "—" : `${clock.pathDelayNs.toFixed(0)} ns`}
                        </TableCell>
                        <TableCell align="right" sx={{ ...CELL_SX, ...MONO }}>
                          {clock.lastS === null ? "—" : `${clock.lastS.toFixed(3)} s`}
                        </TableCell>
                      </TableRow>
                    );
                  })}
                </TableBody>
              </Table>
            </TableContainer>
            <Stack direction="row" spacing={1.5} alignItems="center">
              <Typography sx={{ fontSize: 13, fontWeight: 500 }}>History</Typography>
              <ToggleButtonGroup
                size="small"
                exclusive
                value={windowS}
                onChange={(_, v: PtpWindowS | null) => {
                  if (v !== null) ptpWindowSetting.set(v);
                }}
                data-testid="ptp-window"
              >
                {PTP_WINDOWS_S.map((s) => (
                  <ToggleButton key={s} value={s} sx={{ py: 0.25, px: 1, fontSize: 12 }} data-testid={`ptp-window-${s}`}>
                    {windowLabel(s)}
                  </ToggleButton>
                ))}
              </ToggleButtonGroup>
            </Stack>
            <Stack direction="row" spacing={2} flexWrap="wrap" useFlexGap>
              <PtpChart
                block={offsetBlock}
                labels={labels}
                title="Offset to grandmaster (µs)"
                emptyText="No offset measured yet"
                testId="ptp-offset-chart"
              />
              <PtpChart
                block={rateBlock}
                labels={labels}
                title="Rate ratio (ppm)"
                emptyText="No rate measured yet"
                testId="ptp-rate-chart"
              />
            </Stack>
          </>
        )}
      </Stack>
    </RaisedPanel>
  );
}
