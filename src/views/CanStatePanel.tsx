/**
 * CN-032: Protocols › CAN. One strip per channel (state, rates, bus load,
 * frames, errors) above the table of its identifiers with their rhythm.
 * Polled once a second while a session runs and the page is visible, once
 * when it stops and whenever it is shown.
 */

import { Box, Stack, Table, TableBody, TableCell, TableContainer, TableHead, TableRow, Typography } from "@mui/material";
import DirectionsCarIcon from "@mui/icons-material/DirectionsCar";
import { useEffect } from "react";
import { RaisedPanel } from "../components/RaisedPanel";
import { CAN_POLL_MS, canRates, canStateStore, canTone, formatMs, type CanTone } from "../runtime/canStateStore";
import { isDesktop, type CanChannelState } from "../runtime/desktop";
import { useStoreSelector } from "../runtime/useStoreSelector";
import { FILE_READING } from "../runtime/protocolsDisplay";
import { useListedFile } from "../runtime/useListedFile";
import { EmptyAnalysisTable, MONO } from "./AnalysisTables";

export const CAN_TONE_COLOR: Record<CanTone, string> = {
  ok: "var(--success)",
  pending: "var(--warning)",
  fault: "var(--error)",
};

export const CAN_EMPTY = {
  browser: "The CAN state is derived by the desktop core",
  waiting: "No CAN frames observed yet in this session",
  stopped: "Start a session with a CAN source, or open a capture that holds CAN frames",
  fileNone: "This file holds no CAN frames",
} as const;

/** Identifiers listed per channel; `can_state` returns all of them. */
const SHOWN_IDS = 300;

const HEAD_SX = {
  bgcolor: "var(--surface-raised-2)",
  color: "text.secondary",
  fontSize: 12,
  fontWeight: 500,
  py: 0.75,
  whiteSpace: "nowrap",
} as const;
const CELL_SX = { fontSize: 13, py: 0.5, borderColor: "var(--border)", whiteSpace: "nowrap" } as const;
const NUMBER_SX = { ...CELL_SX, ...MONO } as const;

const COLUMNS = [
  ["ID", false],
  ["Message", false],
  ["Sender", false],
  ["Bytes", true],
  ["Count", true],
  ["Expected ms", true],
  ["Cycle ms", true],
  ["Jitter ms", true],
  ["Gaps", true],
] as const;

export function useCanState(active: boolean, running: boolean) {
  const state = useStoreSelector(canStateStore, (s) => s, Object.is, active);
  const file = useListedFile(running, active);
  useEffect(() => {
    if (!active || !isDesktop()) return;
    void canStateStore.refresh(file);
    if (!running) return;
    const id = window.setInterval(() => void canStateStore.refresh(), CAN_POLL_MS);
    return () => window.clearInterval(id);
  }, [active, running, file]);
  return state;
}

function Figure({ label, value, testId }: { label: string; value: string; testId: string }) {
  return (
    <Box>
      <Typography sx={{ fontSize: 11, color: "text.secondary" }}>{label}</Typography>
      <Typography sx={{ fontSize: 14, ...MONO }} data-testid={testId}>
        {value}
      </Typography>
    </Box>
  );
}

function Channel({ channel }: { channel: CanChannelState }) {
  const id = `can-channel-${channel.name}`;
  const color = CAN_TONE_COLOR[canTone(channel.state)];
  const hidden = channel.ids.length - SHOWN_IDS + channel.droppedIds;
  return (
    <Stack spacing={1} data-testid={id}>
      <Stack direction="row" spacing={3} alignItems="center" flexWrap="wrap" useFlexGap>
        <Stack direction="row" spacing={0.75} alignItems="center" data-testid={`${id}-state`}>
          <Typography sx={{ fontSize: 14, fontWeight: 600 }}>{channel.name}</Typography>
          <Box component="span" sx={{ width: 8, height: 8, borderRadius: "50%", bgcolor: color }} />
          <Typography sx={{ fontSize: 13, color }}>{channel.state}</Typography>
        </Stack>
        <Figure label="Bit rate" value={canRates(channel)} testId={`${id}-rates`} />
        <Figure label="Bus load" value={`${channel.loadPercent.toFixed(1)} %`} testId={`${id}-load`} />
        <Figure
          label="Average / peak"
          value={`${channel.averageLoadPercent.toFixed(1)} % / ${channel.peakLoadPercent.toFixed(1)} %`}
          testId={`${id}-average`}
        />
        <Figure label="Frames" value={String(channel.frames)} testId={`${id}-frames`} />
        <Figure label="Error frames" value={String(channel.errors)} testId={`${id}-errors`} />
      </Stack>
      <TableContainer sx={{ border: "1px solid var(--border)", borderRadius: 1, overflowX: "auto" }}>
        <Table size="small" data-testid={`${id}-table`}>
          <TableHead>
            <TableRow>
              {COLUMNS.map(([label, right]) => (
                <TableCell key={label} align={right ? "right" : "left"} sx={HEAD_SX}>
                  {label}
                </TableCell>
              ))}
            </TableRow>
          </TableHead>
          <TableBody>
            {channel.ids.slice(0, SHOWN_IDS).map((row) => (
              <TableRow key={`${row.extended}-${row.id}`} data-testid={`can-id-${channel.name}-${row.idHex}`}>
                <TableCell sx={NUMBER_SX}>{row.idHex}</TableCell>
                <TableCell sx={CELL_SX}>{row.name ?? "—"}</TableCell>
                <TableCell sx={{ ...CELL_SX, color: "text.secondary" }}>{row.sender ?? "—"}</TableCell>
                <TableCell align="right" sx={NUMBER_SX}>
                  {row.fd ? `${row.length} FD` : row.length}
                </TableCell>
                <TableCell align="right" sx={NUMBER_SX}>
                  {row.count}
                </TableCell>
                <TableCell align="right" sx={NUMBER_SX}>
                  {row.expectedCycleMs ?? "—"}
                </TableCell>
                <TableCell align="right" sx={NUMBER_SX}>
                  {formatMs(row.cycleMs)}
                </TableCell>
                <TableCell align="right" sx={NUMBER_SX}>
                  {formatMs(row.jitterMs)}
                </TableCell>
                <TableCell align="right" sx={{ ...NUMBER_SX, color: row.gaps > 0 ? "var(--warning)" : undefined }}>
                  {row.gaps}
                </TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      </TableContainer>
      {hidden > 0 ? (
        <Typography sx={{ fontSize: 12, color: "text.secondary" }}>{hidden} more identifiers are not listed</Typography>
      ) : null}
    </Stack>
  );
}

export function CanStatePanel(props: { readonly active: boolean; readonly running: boolean }) {
  const state = useCanState(props.active, props.running);
  const channels = state.data?.channels ?? [];
  const file = useListedFile(props.running, props.active);
  const emptyText = !isDesktop()
    ? CAN_EMPTY.browser
    : props.running
      ? CAN_EMPTY.waiting
      : file === null
        ? CAN_EMPTY.stopped
        : state.data
          ? CAN_EMPTY.fileNone
          : FILE_READING;
  return (
    <RaisedPanel
      icon={<DirectionsCarIcon sx={{ color: "var(--series-6)" }} />}
      title="CAN channels"
      subtitle="State, bus load counted from the frames' bits with their stuff bits, and each identifier's rhythm against the cycle its database states."
      testId="can-state-panel"
    >
      <Stack spacing={2.5}>
        {state.error ? (
          <Typography sx={{ fontSize: 12, color: "var(--error)" }} data-testid="can-state-error">
            {state.error}
          </Typography>
        ) : null}
        {channels.length === 0 ? (
          <EmptyAnalysisTable text={emptyText} testId="can-state-empty" />
        ) : (
          channels.map((channel) => <Channel key={channel.channel} channel={channel} />)
        )}
      </Stack>
    </RaisedPanel>
  );
}
