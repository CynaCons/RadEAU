/**
 * NV-002: the live SOME/IP-SD monitor on the Protocols view's SOME/IP-SD
 * page. The core follows every service instance and subscription passively
 * (SD-002..SD-005); this panel shows their state with the TTL countdown and
 * the transitions list, newest first. Selecting a transition opens the frame
 * that caused it in the Trace (TR-024). Polled once a second while a session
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
  Typography,
} from "@mui/material";
import CellTowerIcon from "@mui/icons-material/CellTower";
import { useEffect, useMemo } from "react";
import { RaisedPanel } from "../components/RaisedPanel";
import { isDesktop } from "../runtime/desktop";
import {
  SD_POLL_MS,
  sdCaption,
  sdServiceRows,
  sdStateStore,
  sdSubscriptionRows,
  sdTone,
  sdTransitionRows,
  type SdTone,
} from "../runtime/sdStateStore";
import { traceJumpStore } from "../runtime/traceJump";
import { useStoreSelector } from "../runtime/useStoreSelector";
import { FILE_READING } from "../runtime/protocolsDisplay";
import { useListedFile } from "../runtime/useListedFile";
import { EmptyAnalysisTable, MONO } from "./AnalysisTables";

const TONE_COLOR: Record<SdTone, string> = {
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

export const SD_EMPTY = {
  browser: "The SD state is derived by the desktop core",
  waiting: "No SOME/IP-SD messages observed yet in this session",
  stopped: "Start a session to follow SOME/IP-SD offers and subscriptions",
  fileNone: "This file holds no SOME/IP-SD messages",
} as const;

function StateCell(props: { state: string; reason: string }) {
  return (
    <TableCell sx={CELL_SX}>
      <Stack direction="row" spacing={0.75} alignItems="center">
        <Box
          component="span"
          sx={{ width: 8, height: 8, borderRadius: "50%", bgcolor: TONE_COLOR[sdTone(props.state)] }}
        />
        <Box component="span" sx={{ color: TONE_COLOR[sdTone(props.state)], fontWeight: 500 }}>
          {props.state}
        </Box>
        <Box component="span" sx={{ color: "text.secondary", fontSize: 12 }}>
          {props.reason}
        </Box>
      </Stack>
    </TableCell>
  );
}

function Head(props: { labels: readonly (readonly [string, boolean])[] }) {
  return (
    <TableHead>
      <TableRow>
        {props.labels.map(([label, right]) => (
          <TableCell key={label} align={right ? "right" : "left"} sx={HEAD_SX}>
            {label}
          </TableCell>
        ))}
      </TableRow>
    </TableHead>
  );
}

const TABLE_SX = { border: "1px solid var(--border)", borderRadius: 1, overflowX: "auto" } as const;

export function SdStatePanel(props: { readonly active: boolean; readonly running: boolean }) {
  const { active, running } = props;
  const state = useStoreSelector(sdStateStore, (s) => s, Object.is, active);
  const file = useListedFile(running, active);
  useEffect(() => {
    if (!active || !isDesktop()) return;
    void sdStateStore.refresh(file);
    if (!running) return;
    const id = window.setInterval(() => void sdStateStore.refresh(), SD_POLL_MS);
    return () => window.clearInterval(id);
  }, [active, running, file]);
  const data = state.data;
  const services = useMemo(() => (data ? sdServiceRows(data) : []), [data]);
  const subscriptions = useMemo(() => (data ? sdSubscriptionRows(data) : []), [data]);
  const transitions = useMemo(() => (data ? sdTransitionRows(data.transitions) : []), [data]);
  const emptyText = !isDesktop()
    ? SD_EMPTY.browser
    : running
      ? SD_EMPTY.waiting
      : file === null
        ? SD_EMPTY.stopped
        : data
          ? SD_EMPTY.fileNone
          : FILE_READING;
  const empty = !data || (data.services.length === 0 && data.subscriptions.length === 0);
  const path = data?.path ?? null;

  return (
    <RaisedPanel
      icon={<CellTowerIcon sx={{ color: "var(--accent-secondary)" }} />}
      title="SD monitor"
      subtitle="Service instances and subscriptions followed passively from the SD traffic, with their TTL countdown. Select a transition to open its frame in the Trace."
      testId="sd-state-panel"
    >
      <Stack spacing={1.5}>
        {data ? (
          <Typography sx={{ fontSize: 12, color: "text.secondary" }} data-testid="sd-state-caption">
            {sdCaption(data)}
          </Typography>
        ) : null}
        {state.error ? (
          <Typography sx={{ fontSize: 12, color: "var(--error)" }} data-testid="sd-state-error">
            {state.error}
          </Typography>
        ) : null}
        {empty ? (
          <EmptyAnalysisTable text={emptyText} testId="sd-state-empty" />
        ) : (
          <>
            <TableContainer sx={TABLE_SX} data-testid="sd-services-table">
              <Table size="small">
                <Head
                  labels={[
                    ["Service", false],
                    ["Server", false],
                    ["State", false],
                    ["TTL left", true],
                    ["Since", true],
                    ["Offers", true],
                  ]}
                />
                <TableBody>
                  {services.map((row) => (
                    <TableRow key={row.key} data-testid={row.testId} data-state={row.state}>
                      <TableCell sx={{ ...CELL_SX, ...MONO }}>{row.service}</TableCell>
                      <TableCell sx={{ ...CELL_SX, ...MONO }}>{row.server}</TableCell>
                      <StateCell state={row.state} reason={row.reason} />
                      <TableCell align="right" sx={{ ...CELL_SX, ...MONO }} data-testid={`${row.testId}-ttl`}>
                        {row.ttl}
                      </TableCell>
                      <TableCell align="right" sx={{ ...CELL_SX, ...MONO }}>
                        {row.since}
                      </TableCell>
                      <TableCell align="right" sx={{ ...CELL_SX, ...MONO }}>
                        {row.offers}
                      </TableCell>
                    </TableRow>
                  ))}
                </TableBody>
              </Table>
            </TableContainer>
            {subscriptions.length > 0 ? (
              <TableContainer sx={TABLE_SX} data-testid="sd-subscriptions-table">
                <Table size="small">
                  <Head
                    labels={[
                      ["Subscription", false],
                      ["Eventgroup", true],
                      ["Client", false],
                      ["State", false],
                      ["TTL left", true],
                      ["Since", true],
                    ]}
                  />
                  <TableBody>
                    {subscriptions.map((row) => (
                      <TableRow key={row.key} data-testid={row.testId} data-state={row.state}>
                        <TableCell sx={{ ...CELL_SX, ...MONO }}>{row.service}</TableCell>
                        <TableCell align="right" sx={{ ...CELL_SX, ...MONO }}>
                          {row.eventgroup}
                        </TableCell>
                        <TableCell sx={{ ...CELL_SX, ...MONO }}>{row.client}</TableCell>
                        <StateCell state={row.state} reason={row.reason} />
                        <TableCell align="right" sx={{ ...CELL_SX, ...MONO }}>
                          {row.ttl}
                        </TableCell>
                        <TableCell align="right" sx={{ ...CELL_SX, ...MONO }}>
                          {row.since}
                        </TableCell>
                      </TableRow>
                    ))}
                  </TableBody>
                </Table>
              </TableContainer>
            ) : null}
            <Typography sx={{ fontSize: 13, fontWeight: 500, pt: 0.5 }}>Transitions</Typography>
            <TableContainer sx={{ ...TABLE_SX, maxHeight: 320 }} data-testid="sd-transitions">
              <Table size="small" stickyHeader>
                <Head
                  labels={[
                    ["Time", true],
                    ["Service / subscription", false],
                    ["Change", false],
                    ["Reason", false],
                    ["Frame", true],
                  ]}
                />
                <TableBody>
                  {transitions.map((row, index) => (
                    <TableRow
                      key={row.key}
                      hover
                      tabIndex={0}
                      role="button"
                      aria-label={`Open frame ${row.frameIdx} in the Trace`}
                      data-testid={`sd-transition-${index}`}
                      onClick={() => traceJumpStore.request(row.frameIdx, path)}
                      onKeyDown={(e) => {
                        if (e.key === "Enter" || e.key === " ") {
                          e.preventDefault();
                          traceJumpStore.request(row.frameIdx, path);
                        }
                      }}
                      sx={{ cursor: "pointer" }}
                    >
                      <TableCell align="right" sx={{ ...CELL_SX, ...MONO }}>
                        {row.time}
                      </TableCell>
                      <TableCell sx={{ ...CELL_SX, ...MONO }}>{row.subject}</TableCell>
                      <TableCell sx={{ ...CELL_SX, color: TONE_COLOR[sdTone(row.to)], fontWeight: 500 }}>
                        {row.change}
                      </TableCell>
                      <TableCell sx={{ ...CELL_SX, color: "text.secondary" }}>{row.reason}</TableCell>
                      <TableCell align="right" sx={{ ...CELL_SX, ...MONO, color: "var(--info)" }}>
                        #{row.frameIdx}
                      </TableCell>
                    </TableRow>
                  ))}
                </TableBody>
              </Table>
            </TableContainer>
          </>
        )}
      </Stack>
    </RaisedPanel>
  );
}
