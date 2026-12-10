/**
 * Protocols › DoIP (SRS_visual_ui §5.6, VU-034, VU-036): the connection
 * strip, the request console with its history, and the diagnostic database
 * panel. Every action calls the same DoIP methods as automation, and an
 * agent's requests show up in the history as they end (doipStore).
 *
 * TesterPresent and Silent sit under the connection (DG-020..024); the
 * Recovery panel shows the last recovery report per target (DG-030..032).
 */

import {
  Alert,
  Box,
  Button,
  Chip,
  CircularProgress,
  FormControlLabel,
  IconButton,
  MenuItem,
  Stack,
  Switch,
  Table,
  TableBody,
  TableCell,
  TableContainer,
  TableHead,
  TableRow,
  TextField,
  Tooltip,
  Typography,
} from "@mui/material";
import CableIcon from "@mui/icons-material/Cable";
import CloseIcon from "@mui/icons-material/Close";
import ExpandLessIcon from "@mui/icons-material/ExpandLess";
import ExpandMoreIcon from "@mui/icons-material/ExpandMore";
import FiberManualRecordIcon from "@mui/icons-material/FiberManualRecord";
import ListAltIcon from "@mui/icons-material/ListAlt";
import MenuBookIcon from "@mui/icons-material/MenuBook";
import OpenInNewIcon from "@mui/icons-material/OpenInNew";
import SendIcon from "@mui/icons-material/Send";
import TerminalIcon from "@mui/icons-material/Terminal";
import TimelineIcon from "@mui/icons-material/Timeline";
import { Fragment, useEffect, useMemo, useRef, useState } from "react";
import { EmptyState } from "../components/EmptyState";
import { RaisedPanel } from "../components/RaisedPanel";
import { isDesktop, onDiagDbState } from "../runtime/desktop";
import {
  DEFAULT_CONNECT_FORM,
  formFromConfig,
  historyRow,
  isOpen,
  parseRequestHex,
  recoveryFacts,
  recoveryTimeline,
  rxAgeText,
  stampedMessages,
  stateTone,
  testerPresentText,
  type ConnectForm,
  type RecoveryReport,
  type StateTone,
  type UdsRecord,
} from "../runtime/doipDisplay";
import { DOIP_POLL_MS, doipStore } from "../runtime/doipStore";
import {
  CONSOLE_POLL_MS,
  CONSOLE_SHOWN_MAX,
  EMPTY_CONSOLE_FILTER,
  addr,
  captureTime,
  consoleRowView,
  counterIssueText,
  countersNote,
  doipConsoleStore,
  ecusSeen,
  fromRequestMs,
  matchesFilter,
  sourceText,
  type ConsoleFilter,
  type ConsoleRow,
  type ConsoleTransfer,
  type OutcomeFilter,
} from "../runtime/doipConsole";
import { traceJumpStore } from "../runtime/traceJump";
import { shallowEqual, useStoreSelector } from "../runtime/useStoreSelector";
import { useUiSetting } from "../runtime/useUiSetting";
import {
  doipConnectFormSetting,
  doipRecoveryProbeSetting,
  doipRequestSetting,
  doipRequestTargetSetting,
  doipTesterPresentAddressingSetting,
  doipTesterPresentPeriodSetting,
} from "../runtime/viewSettings";
import { MONO } from "./AnalysisTables";

const TONE_COLOR: Record<StateTone, string> = {
  success: "var(--success)",
  warning: "var(--warning)",
  error: "var(--error)",
  idle: "var(--text-secondary)",
};

const FIELD_SX = { "& input": { ...MONO, fontSize: 13 } } as const;
const HEAD_SX = {
  bgcolor: "var(--surface-raised-2)",
  color: "text.secondary",
  fontSize: 12,
  fontWeight: 500,
  py: 0.75,
} as const;
const CELL_SX = { fontSize: 13, py: 0.5, borderColor: "var(--border)" } as const;

function Dot({ tone }: { tone: StateTone }) {
  return <FiberManualRecordIcon sx={{ fontSize: 10, color: TONE_COLOR[tone], flexShrink: 0 }} />;
}

// ---------------------------------------------------------------------------
// TesterPresent and Silent (DG-020..024)

function SupervisionRow({ active }: { active: boolean }) {
  const status = useStoreSelector(doipStore, (s) => s.status, Object.is, active);
  const error = useStoreSelector(doipStore, (s) => s.superviseError, Object.is, active);
  const [period, setPeriod] = useUiSetting(doipTesterPresentPeriodSetting);
  const [addressing, setAddressing] = useUiSetting(doipTesterPresentAddressingSetting);
  const [busy, setBusy] = useState(false);
  const open = isOpen(status?.state);
  const tp = status?.testerPresent ?? null;
  const silent = status?.silent === true;
  const periodMs = Number(period);
  const periodOk = Number.isInteger(periodMs) && periodMs >= 100 && periodMs <= 4000;
  const run = (p: Promise<void>) => {
    setBusy(true);
    void p.finally(() => setBusy(false));
  };
  const tpLine = testerPresentText(tp);
  return (
    <Stack spacing={1} data-testid="doip-supervision">
      <Stack direction="row" spacing={1.5} alignItems="center" flexWrap="wrap" useFlexGap>
        <FormControlLabel
          disabled={!open || busy || silent || (!tp && !periodOk)}
          control={
            <Switch
              size="small"
              checked={tp !== null}
              onChange={(e) =>
                run(
                  doipStore.setTesterPresent({
                    enabled: e.target.checked,
                    periodMs,
                    addressing,
                    target: status?.config.targets[0]?.address,
                  }),
                )
              }
              data-testid="doip-tester-present-switch"
            />
          }
          label={<Typography sx={{ fontSize: 13 }}>TesterPresent</Typography>}
        />
        <TextField
          size="small"
          label="Period ms"
          value={period}
          error={!periodOk}
          disabled={tp !== null}
          onChange={(e) => setPeriod(e.target.value)}
          sx={{ width: 100, ...FIELD_SX }}
          slotProps={{ htmlInput: { "data-testid": "doip-tp-period" } }}
        />
        <TextField
          select
          size="small"
          label="Addressing"
          value={addressing}
          disabled={tp !== null}
          onChange={(e) => setAddressing(e.target.value === "physical" ? "physical" : "functional")}
          sx={{ width: 130 }}
          slotProps={{ htmlInput: { "data-testid": "doip-tp-addressing" } }}
        >
          <MenuItem value="functional">functional</MenuItem>
          <MenuItem value="physical">physical</MenuItem>
        </TextField>
        <Box sx={{ width: 8 }} />
        <FormControlLabel
          disabled={!open || busy}
          control={
            <Switch
              size="small"
              checked={silent}
              onChange={(e) => run(doipStore.setSilent(e.target.checked))}
              data-testid="doip-silent-switch"
            />
          }
          label={<Typography sx={{ fontSize: 13 }}>Silent</Typography>}
        />
      </Stack>
      <Typography sx={{ fontSize: 12, color: "text.secondary", pl: "32px" }} data-testid="doip-supervision-caption">
        {silent
          ? "Silent: nothing goes out but alive-check answers and the requests you or an agent send. No TesterPresent, no reconnect, no recovery probes."
          : tpLine
            ? `TesterPresent ${tpLine}`
            : "TesterPresent holds the diagnostic session: functional runs on a fixed cadence, physical only when the target was quiet for the period."}
      </Typography>
      {error ? (
        <Alert severity="error" data-testid="doip-supervision-error">
          {error}
        </Alert>
      ) : null}
    </Stack>
  );
}

// ---------------------------------------------------------------------------
// Connection strip

function ConnectionStrip({ active }: { active: boolean }) {
  const status = useStoreSelector(doipStore, (s) => s.status, Object.is, active);
  const busy = useStoreSelector(doipStore, (s) => s.busy, Object.is, active);
  const error = useStoreSelector(doipStore, (s) => s.connectError, Object.is, active);
  // VU-039: the fields come back as last typed.
  const [form, setForm] = useUiSetting(doipConnectFormSetting);
  const [seeded, setSeeded] = useState(false);
  const open = isOpen(status?.state);

  // The fields follow the connection's config the first time one is seen
  // (opened by an agent, or before a restart of this page), unless the
  // user's own typing came back from the last run.
  useEffect(() => {
    if (!seeded && status) {
      if (shallowEqual(form, DEFAULT_CONNECT_FORM) || open) setForm(formFromConfig(status.config));
      setSeeded(true);
    }
  }, [seeded, status, form, open, setForm]);

  const field = (key: keyof ConnectForm, label: string, width: number, placeholder?: string) => (
    <TextField
      size="small"
      label={label}
      value={form[key]}
      placeholder={placeholder}
      disabled={open || busy !== null}
      onChange={(e) => setForm({ ...form, [key]: e.target.value })}
      sx={{ width, ...FIELD_SX }}
      slotProps={{ htmlInput: { "data-testid": `doip-field-${key}`, spellCheck: false } }}
    />
  );

  const tone = stateTone(status?.state);
  return (
    <RaisedPanel
      icon={<CableIcon sx={{ color: "var(--accent-primary)" }} />}
      title="Connection"
      subtitle="The DoIP entity this tester talks to: routing activation on TCP, protocol version, tester and ECU addresses."
      testId="doip-connection-panel"
    >
      <Stack spacing={1.5}>
        <Stack direction="row" spacing={1} flexWrap="wrap" useFlexGap alignItems="center">
          {field("entity", "Entity ip[:port]", 200, "192.168.0.10")}
          {field("testerAddress", "Tester", 96)}
          {field("targetName", "ECU name", 120, "optional")}
          {field("targetAddress", "ECU address", 110, "0x1001")}
          {field("functionalAddress", "Functional", 104)}
          {field("activationType", "Activation", 96)}
          <TextField
            select
            size="small"
            label="Version"
            value={form.protocolVersion}
            disabled={open || busy !== null}
            onChange={(e) => setForm({ ...form, protocolVersion: e.target.value === "2" ? "2" : "3" })}
            sx={{ width: 92 }}
            slotProps={{ htmlInput: { "data-testid": "doip-field-protocolVersion" } }}
          >
            <MenuItem value="3">3</MenuItem>
            <MenuItem value="2">2</MenuItem>
          </TextField>
          {open ? (
            <Button
              variant="outlined"
              size="small"
              onClick={() => void doipStore.disconnect()}
              disabled={busy !== null}
              data-testid="doip-disconnect-btn"
            >
              Disconnect
            </Button>
          ) : (
            <Button
              variant="contained"
              size="small"
              onClick={() => void doipStore.connect(form)}
              disabled={busy !== null || !isDesktop()}
              startIcon={busy === "connect" ? <CircularProgress size={14} color="inherit" /> : null}
              data-testid="doip-connect-btn"
            >
              Connect
            </Button>
          )}
        </Stack>
        <Stack direction="row" spacing={1} alignItems="center" flexWrap="wrap" useFlexGap data-testid="doip-state">
          <Dot tone={tone} />
          <Typography sx={{ fontSize: 13, fontWeight: 500 }} data-testid="doip-state-name">
            {status?.state ?? "not connected"}
          </Typography>
          {status?.routingCodeName && status.state === "active" ? (
            <Typography sx={{ fontSize: 12, color: "text.secondary" }}>{status.routingCodeName}</Typography>
          ) : null}
          {status?.peerAddr ? (
            <Typography sx={{ ...MONO, fontSize: 12, color: "text.secondary" }}>
              {status.localAddr} → {status.peerAddr}
              {status.entityAddress ? ` · entity ${status.entityAddress}` : ""}
            </Typography>
          ) : null}
          {open ? (
            <Typography sx={{ ...MONO, fontSize: 12, color: "text.secondary" }} data-testid="doip-rx-age">
              {rxAgeText(status?.lastRxAgeMs)}
            </Typography>
          ) : null}
          {status && status.conn !== "default" ? (
            <Chip size="small" variant="outlined" label={`connection "${status.conn}"`} />
          ) : null}
        </Stack>
        {!isDesktop() ? (
          <Typography sx={{ fontSize: 13, color: "text.secondary" }} data-testid="doip-desktop-only">
            The DoIP tester runs in the desktop app.
          </Typography>
        ) : null}
        {error ? (
          <Alert severity="error" data-testid="doip-connect-error">
            {error}
          </Alert>
        ) : null}
        {status?.lastError && status.state !== "active" && !error ? (
          <Alert severity="warning" data-testid="doip-last-error">
            {status.lastError}
          </Alert>
        ) : null}
        <SupervisionRow active={active} />
      </Stack>
    </RaisedPanel>
  );
}

// ---------------------------------------------------------------------------
// Request console and history

function MessagesTable({ rec }: { rec: UdsRecord }) {
  const messages = stampedMessages(rec);
  return (
    <Box sx={{ py: 1, pl: 4 }} data-testid={`doip-history-detail-${rec.id}`}>
      <Table size="small">
        <TableBody>
          {messages.map((m) => (
            <TableRow key={m.key}>
              <TableCell sx={{ ...CELL_SX, ...MONO, width: 28, color: m.dir === "tx" ? "var(--accent-secondary)" : "var(--info)" }}>
                {m.dir}
              </TableCell>
              <TableCell sx={{ ...CELL_SX, whiteSpace: "nowrap" }}>{m.label}</TableCell>
              <TableCell sx={{ ...CELL_SX, ...MONO, wordBreak: "break-all" }}>{m.hex ?? ""}</TableCell>
              <TableCell sx={{ ...CELL_SX, ...MONO, whiteSpace: "nowrap" }} align="right">
                {m.fromRequestMs === null ? "" : `+${m.fromRequestMs.toFixed(3)} ms`}
              </TableCell>
              <TableCell sx={{ ...CELL_SX, ...MONO, whiteSpace: "nowrap" }}>{m.wall}</TableCell>
              <TableCell sx={{ ...CELL_SX, ...MONO, whiteSpace: "nowrap", color: "text.secondary" }}>
                {m.axis ?? "no capture time"}
              </TableCell>
              <TableCell sx={{ ...CELL_SX, ...MONO, whiteSpace: "nowrap", color: "text.secondary" }}>
                {m.frameIdx === null ? "" : (
                  <ShowInTrace frameIdx={m.frameIdx} testId={`doip-history-show-${rec.id}-${m.key}`} />
                )}
              </TableCell>
            </TableRow>
          ))}
        </TableBody>
      </Table>
      {rec.tNsNote ? (
        <Typography sx={{ fontSize: 12, color: "text.secondary", mt: 0.5 }}>
          No capture time: {rec.tNsNote}.
        </Typography>
      ) : null}
    </Box>
  );
}

function History({ active }: { active: boolean }) {
  const history = useStoreSelector(doipStore, (s) => s.history, Object.is, active);
  const [expanded, setExpanded] = useState<ReadonlySet<number>>(() => new Set());
  const rows = useMemo(() => history.map((rec) => ({ rec, row: historyRow(rec) })), [history]);
  if (rows.length === 0) {
    return (
      <Box sx={{ position: "relative", height: 48 }}>
        <EmptyState text="no requests yet; requests sent here or by an agent show up as they end" inset testId="doip-history-empty" />
      </Box>
    );
  }
  const toggle = (id: number) => {
    const next = new Set(expanded);
    if (next.has(id)) next.delete(id);
    else next.add(id);
    setExpanded(next);
  };
  return (
    <TableContainer sx={{ border: "1px solid var(--border)", borderRadius: 1, maxHeight: 420 }} data-testid="doip-history">
      <Table size="small" stickyHeader>
        <TableHead>
          <TableRow>
            <TableCell sx={{ ...HEAD_SX, width: 28 }} />
            <TableCell sx={HEAD_SX}>Time</TableCell>
            <TableCell sx={HEAD_SX}>Target</TableCell>
            <TableCell sx={{ ...HEAD_SX, ...MONO }}>Request</TableCell>
            <TableCell sx={HEAD_SX}>Outcome</TableCell>
            <TableCell sx={HEAD_SX}>NRC</TableCell>
            <TableCell sx={HEAD_SX} align="right">Latency</TableCell>
            <TableCell sx={HEAD_SX} align="right">Pending</TableCell>
            <TableCell sx={HEAD_SX}>Timing</TableCell>
          </TableRow>
        </TableHead>
        <TableBody>
          {rows.map(({ rec, row }) => {
            const open = expanded.has(row.id);
            return (
              <Fragment key={row.id}>
                <TableRow
                  hover
                  onClick={() => toggle(row.id)}
                  sx={{ cursor: "pointer" }}
                  data-testid={`doip-history-row-${row.id}`}
                >
                  <TableCell sx={{ ...CELL_SX, px: 0.5 }}>
                    {open ? <ExpandLessIcon fontSize="small" /> : <ExpandMoreIcon fontSize="small" />}
                  </TableCell>
                  <TableCell sx={{ ...CELL_SX, ...MONO, whiteSpace: "nowrap" }}>{row.time}</TableCell>
                  <TableCell sx={{ ...CELL_SX, ...MONO, whiteSpace: "nowrap" }}>{row.target}</TableCell>
                  <TableCell sx={{ ...CELL_SX, ...MONO }}>{row.request}</TableCell>
                  <TableCell sx={{ ...CELL_SX, whiteSpace: "nowrap" }}>
                    <Stack direction="row" spacing={0.75} alignItems="center">
                      <Dot tone={row.tone} />
                      <span data-testid={`doip-history-outcome-${row.id}`}>{row.outcome}</span>
                      {rec.state !== "done" ? (
                        <Tooltip title="Stop waiting (nothing is sent to the ECU)">
                          <IconButton
                            size="small"
                            onClick={(e) => {
                              e.stopPropagation();
                              void doipStore.cancel(rec.id);
                            }}
                            data-testid={`doip-cancel-${row.id}`}
                          >
                            <CloseIcon sx={{ fontSize: 14 }} />
                          </IconButton>
                        </Tooltip>
                      ) : null}
                    </Stack>
                  </TableCell>
                  <TableCell sx={{ ...CELL_SX, whiteSpace: "nowrap" }}>{row.nrc}</TableCell>
                  <TableCell sx={{ ...CELL_SX, ...MONO, whiteSpace: "nowrap" }} align="right">{row.latency}</TableCell>
                  <TableCell sx={{ ...CELL_SX, ...MONO }} align="right">{row.pendings || ""}</TableCell>
                  <TableCell sx={{ ...CELL_SX, color: "text.secondary" }}>{row.timing}</TableCell>
                </TableRow>
                {open ? (
                  <TableRow>
                    <TableCell colSpan={9} sx={{ p: 0, borderColor: "var(--border)" }}>
                      <MessagesTable rec={rec} />
                    </TableCell>
                  </TableRow>
                ) : null}
              </Fragment>
            );
          })}
        </TableBody>
      </Table>
    </TableContainer>
  );
}

function RequestConsole(props: {
  active: boolean;
  input: string;
  onInput: (value: string) => void;
}) {
  const { active, input, onInput } = props;
  const status = useStoreSelector(doipStore, (s) => s.status, Object.is, active);
  const sending = useStoreSelector(doipStore, (s) => s.sending, Object.is, active);
  const sendError = useStoreSelector(doipStore, (s) => s.sendError, Object.is, active);
  const targets = status?.config.targets ?? [];
  // "default" = the connection's default target (its first); MUI's select
  // shows "" as no selection, so it gets a name of its own.
  const [target, setTarget] = useUiSetting(doipRequestTargetSetting);
  const open = status?.state === "active";
  const parsed = parseRequestHex(input);
  const choice = target === "functional" || targets.some((t, i) => i > 0 && t.address === target) ? target : "default";
  const send = () => {
    if (!open || sending) return;
    if (choice === "functional") void doipStore.send(input, "", "functional");
    else void doipStore.send(input, choice === "default" ? "" : choice, "physical");
  };
  return (
    <RaisedPanel
      icon={<TerminalIcon sx={{ color: "var(--success)" }} />}
      title="Requests"
      subtitle="Raw UDS in hex. Each request is matched to its answer, with response pending (0x78), P2 and P2* handled; the history lists requests from this page and from agents."
      testId="doip-console-panel"
    >
      <Stack spacing={1.5}>
        <Stack direction="row" spacing={1} alignItems="flex-start">
          <TextField
            select
            size="small"
            label="Target"
            value={choice}
            onChange={(e) => setTarget(e.target.value)}
            sx={{ width: 200 }}
            slotProps={{ htmlInput: { "data-testid": "doip-target-select" } }}
          >
            {targets.length === 0 ? <MenuItem value="default">default target</MenuItem> : null}
            {targets.map((t, i) => (
              <MenuItem key={t.address} value={i === 0 ? "default" : t.address}>
                {t.name ? `${t.name} ${t.address}` : t.address}
              </MenuItem>
            ))}
            <MenuItem value="functional">
              functional {status?.config.functionalAddress ?? ""}
            </MenuItem>
          </TextField>
          <TextField
            size="small"
            label="Request (hex)"
            value={input}
            onChange={(e) => onInput(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") send();
            }}
            error={input.trim() !== "" && !parsed.ok}
            helperText={input.trim() !== "" && !parsed.ok ? parsed.error : " "}
            placeholder="22 F1 90"
            sx={{ flex: 1, ...FIELD_SX }}
            slotProps={{ htmlInput: { "data-testid": "doip-request-input", spellCheck: false } }}
          />
          <Button
            variant="contained"
            size="small"
            startIcon={sending ? <CircularProgress size={14} color="inherit" /> : <SendIcon />}
            disabled={!open || !parsed.ok || sending}
            onClick={send}
            sx={{ mt: "4px" }}
            data-testid="doip-send-btn"
          >
            Send
          </Button>
          <Button
            size="small"
            onClick={() => doipStore.clearHistory()}
            sx={{ mt: "4px" }}
            data-testid="doip-clear-history-btn"
          >
            Clear
          </Button>
        </Stack>
        {!open ? (
          <Typography sx={{ fontSize: 12, color: "text.secondary", mt: -1 }}>
            Connect first: requests go out on an active connection.
          </Typography>
        ) : null}
        {sendError ? (
          <Alert severity="error" data-testid="doip-send-error">
            {sendError}
          </Alert>
        ) : null}
        <History active={active} />
      </Stack>
    </RaisedPanel>
  );
}

// ---------------------------------------------------------------------------
// Console from the trace (SRS_diagnostics §16): DG-051 sources, DG-052 the
// table, DG-054 connection events on a switch.

function ShowInTrace({ frameIdx, testId, file = null }: { frameIdx: number; testId: string; file?: string | null }) {
  return (
    <Tooltip title={`Show frame ${frameIdx} in the Trace`}>
      <Button
        size="small"
        startIcon={<OpenInNewIcon sx={{ fontSize: 14 }} />}
        onClick={(e) => {
          e.stopPropagation();
          traceJumpStore.request(frameIdx, file);
        }}
        sx={{ fontSize: 12, py: 0, minWidth: 0, textTransform: "none", whiteSpace: "nowrap" }}
        data-testid={testId}
      >
        frame {frameIdx}
      </Button>
    </Tooltip>
  );
}

/** DG-056: what a transfer row knows besides its messages. */
function TransferFacts({ transfer: t, seq }: { transfer: ConsoleTransfer; seq: number }) {
  const hexAddr =
    t.memoryAddress === null
      ? "?"
      : `0x${t.memoryAddress.toString(16).toUpperCase().padStart((t.addressBytes ?? 4) * 2, "0")}`;
  const facts = [
    `address ${hexAddr}`,
    t.memorySize === null ? null : `${t.memorySize.toLocaleString("en-US")} bytes announced`,
    `${t.bytes.toLocaleString("en-US")} bytes moved`,
    t.maxBlockLength === null ? null : `max block ${t.maxBlockLength} bytes`,
    t.firstCounter === null
      ? null
      : `counter 0x${t.firstCounter.toString(16).toUpperCase().padStart(2, "0")} → 0x${(t.lastCounter ?? 0).toString(16).toUpperCase().padStart(2, "0")}`,
    t.durationMs === null ? null : `${t.durationMs.toFixed(3)} ms`,
    t.messagesNotListed > 0 ? `${t.messagesNotListed.toLocaleString("en-US")} block messages not listed` : null,
  ].filter((x): x is string => x !== null);
  return (
    <Box sx={{ mb: 0.75 }} data-testid={`doip-trace-transfer-${seq}`}>
      <Typography sx={{ ...MONO, fontSize: 12 }}>{facts.join(" · ")}</Typography>
      {(t.counterIssues ?? []).map((i) => (
        <Typography key={`${i.block}-${i.kind}`} sx={{ ...MONO, fontSize: 12, color: "var(--warning)" }}>
          {counterIssueText(i)}
        </Typography>
      ))}
    </Box>
  );
}

function ConsoleMessages({ row, file }: { row: ConsoleRow; file: string | null }) {
  return (
    <Box sx={{ py: 1, pl: 4 }} data-testid={`doip-trace-detail-${row.seq}`}>
      <Typography sx={{ ...MONO, fontSize: 12, color: "text.secondary", mb: 0.5 }}>
        {row.conn} · {row.transport.toUpperCase()}
        {row.ecuName ? ` · database ECU ${row.ecuName}` : ""}
      </Typography>
      {row.transfer ? <TransferFacts transfer={row.transfer} seq={row.seq} /> : null}
      <Table size="small">
        <TableBody>
          {row.messages.map((m, i) => (
            <TableRow key={`${m.frameIdx}-${i}`}>
              <TableCell
                sx={{
                  ...CELL_SX,
                  ...MONO,
                  width: 80,
                  color: m.kind === "request" ? "var(--accent-secondary)" : "var(--info)",
                }}
              >
                {m.kind}
              </TableCell>
              <TableCell sx={{ ...CELL_SX, ...MONO, whiteSpace: "nowrap", color: "text.secondary" }}>
                {addr(m.source)}
              </TableCell>
              <TableCell sx={{ ...CELL_SX, ...MONO, wordBreak: "break-all" }}>
                {m.hex}
                {m.len > m.hex.split(" ").length ? ` … (${m.len} bytes)` : ""}
                {m.decoded?.detail ? (
                  <Typography
                    component="div"
                    sx={{ fontSize: 12, color: "text.secondary", wordBreak: "normal" }}
                    data-testid={`doip-trace-decoded-${row.seq}-${i}`}
                  >
                    {m.decoded.detail}
                  </Typography>
                ) : null}
              </TableCell>
              <TableCell sx={{ ...CELL_SX, ...MONO, whiteSpace: "nowrap" }} align="right">
                {fromRequestMs(row, m)}
              </TableCell>
              <TableCell sx={{ ...CELL_SX, ...MONO, whiteSpace: "nowrap", color: "text.secondary" }}>
                {captureTime(m.tNs)} s
              </TableCell>
              <TableCell sx={{ ...CELL_SX, whiteSpace: "nowrap" }}>
                <ShowInTrace frameIdx={m.frameIdx} file={file} testId={`doip-trace-show-${row.seq}-${i}`} />
              </TableCell>
            </TableRow>
          ))}
        </TableBody>
      </Table>
    </Box>
  );
}

function TraceConsole({ active }: { active: boolean }) {
  const state = useStoreSelector(doipConsoleStore, (s) => s, Object.is, active);
  // TR-024 with TR-025: a file console's frames are shown in the Trace's file list.
  const consoleFile = state.source?.kind === "file" ? state.source.path : null;
  const [filter, setFilter] = useState<ConsoleFilter>(EMPTY_CONSOLE_FILTER);
  const [follow, setFollow] = useState(true);
  const [expanded, setExpanded] = useState<ReadonlySet<number>>(() => new Set());
  const scrollRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!active || !isDesktop()) return;
    void doipConsoleStore.refresh();
    const id = window.setInterval(() => void doipConsoleStore.refresh(), CONSOLE_POLL_MS);
    return () => window.clearInterval(id);
  }, [active]);

  const ecus = useMemo(() => ecusSeen(state.rows), [state.rows]);
  const matched = useMemo(() => state.rows.filter((r) => matchesFilter(r, filter)), [state.rows, filter]);
  const shown = matched.length > CONSOLE_SHOWN_MAX ? matched.slice(matched.length - CONSOLE_SHOWN_MAX) : matched;
  const requests = state.rows.filter((r) => r.kind === "request").length;

  const newestRev = shown.length > 0 ? shown[shown.length - 1]!.rev : 0;
  useEffect(() => {
    const el = scrollRef.current;
    if (follow && el) el.scrollTop = el.scrollHeight;
  }, [follow, shown.length, newestRev]);

  const toggle = (seq: number) => {
    const next = new Set(expanded);
    if (next.has(seq)) next.delete(seq);
    else next.add(seq);
    setExpanded(next);
  };
  const note = countersNote(state.counters);
  return (
    <RaisedPanel
      icon={<ListAltIcon sx={{ color: "var(--info)" }} />}
      title="Console"
      subtitle="Every diagnostic request in the capture, from any tester (this page, an agent, CANoe, a flashing tool), paired with its acknowledgement, response pending (0x78) and final answer. Follows the running capture or replay; an opened recording or Wireshark file is read whole without playing it."
      testId="doip-trace-console"
    >
      <Stack spacing={1.25}>
        <Stack direction="row" spacing={1} alignItems="center" flexWrap="wrap" useFlexGap>
          <TextField
            select
            size="small"
            label="ECU"
            value={filter.ecu || "all"}
            onChange={(e) => setFilter({ ...filter, ecu: e.target.value === "all" ? "" : e.target.value })}
            sx={{ width: 130 }}
            slotProps={{ htmlInput: { "data-testid": "doip-trace-ecu" } }}
          >
            <MenuItem value="all">all</MenuItem>
            {ecus.map((e) => (
              <MenuItem key={e} value={e}>
                {e}
              </MenuItem>
            ))}
          </TextField>
          <TextField
            select
            size="small"
            label="Outcome"
            value={filter.outcome}
            onChange={(e) => setFilter({ ...filter, outcome: e.target.value as OutcomeFilter })}
            sx={{ width: 170 }}
            slotProps={{ htmlInput: { "data-testid": "doip-trace-outcome" } }}
          >
            <MenuItem value="all">all</MenuItem>
            <MenuItem value="positive">positive</MenuItem>
            <MenuItem value="negative">negative (NRC)</MenuItem>
            <MenuItem value="noResponse">no response</MenuItem>
            <MenuItem value="problems">NRC, NACK or none</MenuItem>
            <MenuItem value="open">waiting</MenuItem>
          </TextField>
          <TextField
            size="small"
            placeholder="Search: service, bytes, NRC"
            value={filter.text}
            onChange={(e) => setFilter({ ...filter, text: e.target.value })}
            sx={{ flex: 1, minWidth: 180, ...FIELD_SX }}
            slotProps={{ htmlInput: { "data-testid": "doip-trace-search", spellCheck: false } }}
          />
          <FormControlLabel
            control={
              <Switch
                size="small"
                checked={filter.events}
                onChange={(e) => setFilter({ ...filter, events: e.target.checked })}
                data-testid="doip-trace-events-switch"
              />
            }
            label={<Typography sx={{ fontSize: 13 }}>Connection events</Typography>}
          />
          <FormControlLabel
            control={
              <Switch
                size="small"
                checked={follow}
                onChange={(e) => setFollow(e.target.checked)}
                data-testid="doip-trace-follow-switch"
              />
            }
            label={<Typography sx={{ fontSize: 13 }}>Follow newest</Typography>}
          />
        </Stack>
        <Typography sx={{ fontSize: 12, color: "text.secondary" }} data-testid="doip-trace-source">
          {requests.toLocaleString("en-US")} request{requests === 1 ? "" : "s"} {sourceText(state)}
          {matched.length !== state.rows.length ? ` · ${matched.length.toLocaleString("en-US")} match` : ""}
          {matched.length > shown.length ? ` · newest ${shown.length} shown, narrow with the filters` : ""}
        </Typography>
        {state.error ? (
          <Alert severity="error" data-testid="doip-trace-error">
            {state.error}
          </Alert>
        ) : null}
        {shown.length === 0 ? (
          <Box sx={{ position: "relative", height: 48 }}>
            <EmptyState
              text={
                state.rows.length === 0
                  ? "no DoIP diagnostic traffic in the capture yet; start a capture, replay a recording or open a Wireshark file"
                  : "no request matches the filters"
              }
              inset
              testId="doip-trace-empty"
            />
          </Box>
        ) : (
          <TableContainer
            ref={scrollRef}
            sx={{ border: "1px solid var(--border)", borderRadius: 1, maxHeight: 480 }}
            data-testid="doip-trace-table"
          >
            <Table size="small" stickyHeader>
              <TableHead>
                <TableRow>
                  <TableCell sx={{ ...HEAD_SX, width: 28 }} />
                  <TableCell sx={HEAD_SX}>Time (s)</TableCell>
                  <TableCell sx={HEAD_SX}>Tester</TableCell>
                  <TableCell sx={HEAD_SX}>ECU</TableCell>
                  <TableCell sx={HEAD_SX}>Service</TableCell>
                  <TableCell sx={{ ...HEAD_SX, ...MONO }}>Request</TableCell>
                  <TableCell sx={HEAD_SX}>Outcome</TableCell>
                  <TableCell sx={HEAD_SX} align="right">Latency</TableCell>
                  <TableCell sx={HEAD_SX} align="right">Pending</TableCell>
                </TableRow>
              </TableHead>
              <TableBody>
                {shown.map((r) => {
                  const v = consoleRowView(r);
                  const open = expanded.has(r.seq);
                  const event = r.kind === "event";
                  return (
                    <Fragment key={r.seq}>
                      <TableRow
                        hover
                        onClick={() => toggle(r.seq)}
                        sx={{ cursor: "pointer", ...(event ? { "& td": { color: "text.secondary" } } : null) }}
                        data-testid={`doip-trace-row-${r.seq}`}
                      >
                        <TableCell sx={{ ...CELL_SX, px: 0.5 }}>
                          {open ? <ExpandLessIcon fontSize="small" /> : <ExpandMoreIcon fontSize="small" />}
                        </TableCell>
                        <TableCell sx={{ ...CELL_SX, ...MONO, whiteSpace: "nowrap" }}>{v.time}</TableCell>
                        <TableCell sx={{ ...CELL_SX, ...MONO, whiteSpace: "nowrap" }}>{v.tester}</TableCell>
                        <TableCell sx={{ ...CELL_SX, ...MONO, whiteSpace: "nowrap" }}>
                          {v.ecu}
                          {v.responders ? (
                            <Typography component="div" sx={{ ...MONO, fontSize: 11, color: "text.secondary" }}>
                              {v.responders}
                            </Typography>
                          ) : null}
                        </TableCell>
                        <TableCell sx={{ ...CELL_SX, whiteSpace: event ? "normal" : "nowrap" }} colSpan={event ? 2 : 1}>
                          {v.service}
                          {v.detail ? (
                            <Typography
                              component="div"
                              title={v.detail}
                              sx={{
                                fontSize: 11,
                                color: "text.secondary",
                                maxWidth: 420,
                                overflow: "hidden",
                                textOverflow: "ellipsis",
                              }}
                              data-testid={`doip-trace-detail-line-${r.seq}`}
                            >
                              {v.detail}
                            </Typography>
                          ) : null}
                        </TableCell>
                        {event ? null : (
                          // DG-052: up to 32 bytes wrap at their spaces, so Latency and the
                          // expanded rows' frame links stay in view at 1440 px.
                          <TableCell sx={{ ...CELL_SX, ...MONO, minWidth: 160 }} data-testid={`doip-trace-request-${r.seq}`}>
                            {v.request}
                          </TableCell>
                        )}
                        <TableCell sx={{ ...CELL_SX, whiteSpace: "nowrap" }}>
                          {event ? null : (
                            <Stack direction="row" spacing={0.75} alignItems="center">
                              <Dot tone={v.tone} />
                              <span data-testid={`doip-trace-outcome-${r.seq}`}>{v.outcome}</span>
                            </Stack>
                          )}
                        </TableCell>
                        <TableCell sx={{ ...CELL_SX, ...MONO, whiteSpace: "nowrap" }} align="right">
                          {v.latency}
                        </TableCell>
                        <TableCell sx={{ ...CELL_SX, ...MONO }} align="right">
                          {v.pendings}
                        </TableCell>
                      </TableRow>
                      {open ? (
                        <TableRow>
                          <TableCell colSpan={9} sx={{ p: 0, borderColor: "var(--border)" }}>
                            <ConsoleMessages row={r} file={consoleFile} />
                          </TableCell>
                        </TableRow>
                      ) : null}
                    </Fragment>
                  );
                })}
              </TableBody>
            </Table>
          </TableContainer>
        )}
        {note ? (
          <Typography sx={{ fontSize: 12, color: "text.secondary" }} data-testid="doip-trace-counters">
            {note}
          </Typography>
        ) : null}
      </Stack>
    </RaisedPanel>
  );
}

// ---------------------------------------------------------------------------
// Recovery and database

/** firstPositive success, tcpDown error, the rest info. */
const ANCHOR_COLOR = (name: string): string =>
  name === "firstPositive" ? "var(--success)" : name === "tcpDown" || name === "linkDown" ? "var(--error)" : "var(--info)";

function RecoveryTimeline({ report }: { report: RecoveryReport }) {
  const points = recoveryTimeline(report);
  const facts = recoveryFacts(report);
  const tone: StateTone = report.outcome === "recovered" ? "success" : report.outcome === "gaveUp" ? "error" : "idle";
  return (
    <Box sx={{ border: "1px solid var(--border)", borderRadius: 1, p: 2 }} data-testid={`doip-recovery-${report.target}`}>
      <Stack direction="row" spacing={1} alignItems="center" sx={{ mb: 1.5 }}>
        <Dot tone={tone} />
        <Typography sx={{ fontSize: 14, fontWeight: 500 }}>
          {report.targetName ? `${report.targetName} ` : ""}
          <Box component="span" sx={MONO}>{report.target}</Box>
        </Typography>
        <Typography sx={{ fontSize: 13, color: "text.secondary" }}>{report.outcome}</Typography>
      </Stack>
      {/* Anchors on one bar, first anchor at 0 (tooltips); the table below names each. */}
      <Box sx={{ position: "relative", height: 16, mx: 1 }} data-testid="doip-recovery-timeline">
        <Box sx={{ position: "absolute", left: 0, right: 0, top: 7, height: 2, bgcolor: "var(--border)" }} />
        {points.map((p, i) => (
          <Tooltip key={`${p.name}-${i}`} title={`${p.label} +${p.atMs.toFixed(3)} ms`}>
            <Box
              sx={{
                position: "absolute",
                left: `${p.pos * 100}%`,
                top: 2,
                width: 12,
                height: 12,
                ml: "-6px",
                borderRadius: "50%",
                bgcolor: ANCHOR_COLOR(p.name),
              }}
            />
          </Tooltip>
        ))}
      </Box>
      <Table size="small" sx={{ mt: 1, width: "auto" }} data-testid="doip-recovery-anchors">
        <TableBody>
          {points.map((p, i) => (
            <TableRow key={`${p.name}-${i}`}>
              <TableCell sx={{ ...CELL_SX, ...MONO, borderBottom: "none", py: 0.25 }} align="right">
                +{p.atMs.toFixed(3)} ms
              </TableCell>
              <TableCell sx={{ ...CELL_SX, borderBottom: "none", py: 0.25 }}>
                <Stack direction="row" spacing={1} alignItems="center">
                  <Box sx={{ width: 8, height: 8, borderRadius: "50%", bgcolor: ANCHOR_COLOR(p.name) }} />
                  <span>{p.label}</span>
                </Stack>
              </TableCell>
              <TableCell sx={{ ...CELL_SX, ...MONO, borderBottom: "none", py: 0.25, color: "text.secondary" }}>
                {p.axis ?? ""}
              </TableCell>
              <TableCell sx={{ ...CELL_SX, ...MONO, borderBottom: "none", py: 0.25, color: "text.secondary" }}>
                {p.frameIdx === null ? "" : `frame ${p.frameIdx}`}
              </TableCell>
              <TableCell sx={{ ...CELL_SX, borderBottom: "none", py: 0.25, color: "text.secondary" }}>
                {p.note}
              </TableCell>
            </TableRow>
          ))}
        </TableBody>
      </Table>
      <Box
        sx={{ display: "grid", gridTemplateColumns: "max-content 1fr", columnGap: 2, rowGap: 0.25, mt: 1.5 }}
        data-testid="doip-recovery-facts"
      >
        {facts.map((f) => (
          <Fragment key={f.label}>
            <Typography sx={{ fontSize: 12, color: "text.secondary" }}>{f.label}</Typography>
            <Typography sx={{ ...MONO, fontSize: 12 }}>{f.value}</Typography>
          </Fragment>
        ))}
      </Box>
    </Box>
  );
}

function RecoveryPanel({ active }: { active: boolean }) {
  const status = useStoreSelector(doipStore, (s) => s.status, Object.is, active);
  const [probe, setProbe] = useUiSetting(doipRecoveryProbeSetting);
  const reports = Object.values(status?.lastRecovery ?? {});
  const recovering = status?.recovering ?? [];
  const target = status?.config.targets[0]?.address;
  return (
    <RaisedPanel
      icon={<TimelineIcon sx={{ color: "var(--warning)" }} />}
      title="Recovery"
      subtitle="After an ECU reset (11 xx) or a lost connection the tester probes the ECU until its first positive answer and reports every step."
      testId="doip-recovery-panel"
    >
      <Stack spacing={1.5}>
        <Stack direction="row" spacing={1} alignItems="center" flexWrap="wrap" useFlexGap>
          <TextField
            size="small"
            label="Probe"
            value={probe}
            onChange={(e) => setProbe(e.target.value)}
            sx={{ width: 160, ...FIELD_SX }}
            slotProps={{ htmlInput: { "data-testid": "doip-recovery-probe", spellCheck: false } }}
          />
          <Button
            variant="outlined"
            size="small"
            disabled={status?.state !== "active" || target === undefined || status.silent === true}
            onClick={() => target && void doipStore.armRecovery(target, probe)}
            data-testid="doip-recovery-arm-btn"
          >
            Measure now
          </Button>
          <Typography sx={{ fontSize: 12, color: "text.secondary" }}>
            An ECU reset sent from here or by an agent arms it by itself.
          </Typography>
        </Stack>
        {recovering.map((r) => (
          <Stack key={r.target} direction="row" spacing={1} alignItems="center" data-testid={`doip-recovering-${r.target}`}>
            <CircularProgress size={12} sx={{ color: "var(--warning)" }} />
            <Typography sx={{ fontSize: 13 }}>
              Measuring <Box component="span" sx={MONO}>{r.target}</Box>: armed by {r.armedBy},{" "}
              {r.probing ? `${r.probes} probes so far` : "waiting for the reset's answer"}
            </Typography>
          </Stack>
        ))}
        {reports.length === 0 && recovering.length === 0 ? (
          <Box sx={{ position: "relative", height: 36 }}>
            <EmptyState text="no recovery measured yet on this connection" inset testId="doip-recovery-empty" />
          </Box>
        ) : null}
        {reports.map((r) => (
          <RecoveryTimeline key={r.target} report={r} />
        ))}
      </Stack>
    </RaisedPanel>
  );
}

function DatabasePanel(props: { active: boolean; onPick: (template: string) => void }) {
  const { active, onPick } = props;
  const db = useStoreSelector(doipStore, (s) => s.db, Object.is, active);
  const busy = useStoreSelector(doipStore, (s) => s.dbBusy, Object.is, active);
  const error = useStoreSelector(doipStore, (s) => s.dbError, Object.is, active);
  const services = useStoreSelector(doipStore, (s) => s.services, Object.is, active);
  const total = useStoreSelector(doipStore, (s) => s.servicesTotal, Object.is, active);
  const [query, setQuery] = useState("");
  const loaded = db?.loaded === true;

  // A new status (import, restore at start, an agent's import) runs the search again.
  useEffect(() => {
    if (!loaded) return;
    const id = window.setTimeout(() => void doipStore.search(query), 150);
    return () => window.clearTimeout(id);
  }, [query, loaded, db]);

  return (
    <RaisedPanel
      icon={<MenuBookIcon sx={{ color: "var(--info)" }} />}
      title="Diagnostic database"
      subtitle="ODX-D, PDX or AUTOSAR DEXT. Pick a service to put its request in the request field; fill any {placeholder} before sending."
      testId="doip-db-panel"
    >
      <Stack spacing={1.5}>
        <Stack direction="row" spacing={1.5} alignItems="center" flexWrap="wrap" useFlexGap>
          <Button
            variant="outlined"
            size="small"
            onClick={() => void doipStore.importDb()}
            disabled={busy || !isDesktop()}
            startIcon={busy ? <CircularProgress size={14} color="inherit" /> : null}
            data-testid="doip-db-import-btn"
          >
            Import…
          </Button>
          <Typography sx={{ fontSize: 13, color: loaded ? "text.primary" : "text.secondary" }} data-testid="doip-db-status">
            {loaded
              ? `${db.kind?.toUpperCase() ?? ""} ${db.version ?? ""} · ${db.ecus.map((e) => e.id).join(", ")} · ${db.serviceCount} services`
              : "no database loaded"}
          </Typography>
          {loaded && db.source ? (
            <Typography sx={{ ...MONO, fontSize: 12, color: "text.secondary" }} noWrap title={db.source}>
              {db.source}
            </Typography>
          ) : null}
        </Stack>
        {error ? (
          <Alert severity="error" data-testid="doip-db-error">
            {error}
          </Alert>
        ) : !loaded && db?.lastError ? (
          <Alert severity="warning" data-testid="doip-db-restore-error">
            {db.lastError}
          </Alert>
        ) : null}
        {loaded ? (
          <>
            <TextField
              size="small"
              placeholder="Search services: name, DID or RID"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              slotProps={{ htmlInput: { "data-testid": "doip-db-search" } }}
            />
            <TableContainer sx={{ border: "1px solid var(--border)", borderRadius: 1, maxHeight: 320 }} data-testid="doip-db-services">
              <Table size="small" stickyHeader>
                <TableHead>
                  <TableRow>
                    <TableCell sx={HEAD_SX}>Service</TableCell>
                    <TableCell sx={HEAD_SX}>ECU</TableCell>
                    <TableCell sx={{ ...HEAD_SX, ...MONO }}>Request template</TableCell>
                    <TableCell sx={HEAD_SX}>Sessions</TableCell>
                  </TableRow>
                </TableHead>
                <TableBody>
                  {services.map((svc) => (
                    <TableRow
                      key={`${svc.ecu}/${svc.name}`}
                      hover
                      onClick={() => svc.requestTemplate && onPick(svc.requestTemplate)}
                      sx={{ cursor: svc.requestTemplate ? "pointer" : "default" }}
                      data-testid={`doip-db-service-${svc.ecu}-${svc.name}`}
                    >
                      <TableCell sx={CELL_SX}>
                        <Typography sx={{ fontSize: 13 }}>{svc.longName ?? svc.name}</Typography>
                        <Typography sx={{ ...MONO, fontSize: 11, color: "text.secondary" }}>{svc.name}</Typography>
                      </TableCell>
                      <TableCell sx={CELL_SX}>{svc.ecu}</TableCell>
                      <TableCell sx={{ ...CELL_SX, ...MONO }}>{svc.requestTemplate ?? "no request bytes"}</TableCell>
                      <TableCell sx={{ ...CELL_SX, color: "text.secondary" }}>{svc.sessions.join(", ")}</TableCell>
                    </TableRow>
                  ))}
                </TableBody>
              </Table>
            </TableContainer>
            <Typography sx={{ fontSize: 12, color: "text.secondary" }} data-testid="doip-db-count">
              {services.length < total ? `first ${services.length} of ${total}; type to narrow` : `${total} services`}
            </Typography>
          </>
        ) : null}
      </Stack>
    </RaisedPanel>
  );
}

// ---------------------------------------------------------------------------

export function DoipPage({ active }: { active: boolean }) {
  const [input, setInput] = useUiSetting(doipRequestSetting);

  useEffect(() => {
    if (!active || !isDesktop()) return;
    void doipStore.refresh();
    void doipStore.refreshDb();
    const id = window.setInterval(() => void doipStore.refresh(), DOIP_POLL_MS);
    // VU-037: a database restored at start or imported by an agent shows up here.
    const off = onDiagDbState(() => void doipStore.refreshDb());
    return () => {
      window.clearInterval(id);
      off();
    };
  }, [active]);

  return (
    <Stack spacing={2} data-testid="doip-page">
      <ConnectionStrip active={active} />
      <RequestConsole active={active} input={input} onInput={setInput} />
      <TraceConsole active={active} />
      <RecoveryPanel active={active} />
      <DatabasePanel active={active} onPick={setInput} />
    </Stack>
  );
}
