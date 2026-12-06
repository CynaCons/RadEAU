/**
 * Protocols › DoIP (SRS_visual_ui §5.6, VU-034, VU-036): the connection
 * strip, the request console with its history, and the diagnostic database
 * panel. Every action calls the same DoIP methods as automation, and an
 * agent's requests show up in the history as they end (doipStore).
 *
 * TesterPresent, Silent and the recovery timeline need the v0.1.33 methods
 * and are listed disabled with that caption until they land.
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
import MenuBookIcon from "@mui/icons-material/MenuBook";
import SendIcon from "@mui/icons-material/Send";
import TerminalIcon from "@mui/icons-material/Terminal";
import TimelineIcon from "@mui/icons-material/Timeline";
import { Fragment, useEffect, useMemo, useState } from "react";
import { EmptyState } from "../components/EmptyState";
import { RaisedPanel } from "../components/RaisedPanel";
import { isDesktop } from "../runtime/desktop";
import {
  DEFAULT_CONNECT_FORM,
  formFromConfig,
  historyRow,
  isOpen,
  parseRequestHex,
  rxAgeText,
  stampedMessages,
  stateTone,
  type ConnectForm,
  type StateTone,
  type UdsRecord,
} from "../runtime/doipDisplay";
import { DOIP_POLL_MS, doipStore } from "../runtime/doipStore";
import { useStoreSelector } from "../runtime/useStoreSelector";
import { MONO } from "./AnalysisTables";

const TONE_COLOR: Record<StateTone, string> = {
  success: "var(--success)",
  warning: "var(--warning)",
  error: "var(--error)",
  idle: "var(--text-secondary)",
};

/** Caption for what needs the v0.1.33 methods (TesterPresent, silence, recovery). */
export const DOIP_NEXT = "arrives v0.1.33 (TesterPresent and recovery)";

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
// Connection strip

function ConnectionStrip({ active }: { active: boolean }) {
  const status = useStoreSelector(doipStore, (s) => s.status, Object.is, active);
  const busy = useStoreSelector(doipStore, (s) => s.busy, Object.is, active);
  const error = useStoreSelector(doipStore, (s) => s.connectError, Object.is, active);
  const [form, setForm] = useState<ConnectForm>(DEFAULT_CONNECT_FORM);
  const [seeded, setSeeded] = useState(false);
  const open = isOpen(status?.state);

  // The fields follow the connection's config the first time one is seen
  // (opened by an agent, or before a restart of this page).
  useEffect(() => {
    if (!seeded && status) {
      setForm(formFromConfig(status.config));
      setSeeded(true);
    }
  }, [seeded, status]);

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
        <Stack direction="row" spacing={3} alignItems="center" flexWrap="wrap" useFlexGap>
          {/* VU-034: shown now, live once doip_tester_present / doip_silent land. */}
          <Tooltip title={DOIP_NEXT}>
            <FormControlLabel
              disabled
              control={<Switch size="small" data-testid="doip-tester-present-switch" />}
              label={<Typography sx={{ fontSize: 13 }}>TesterPresent</Typography>}
            />
          </Tooltip>
          <Tooltip title={DOIP_NEXT}>
            <FormControlLabel
              disabled
              control={<Switch size="small" data-testid="doip-silent-switch" />}
              label={<Typography sx={{ fontSize: 13 }}>Silent</Typography>}
            />
          </Tooltip>
          <Typography sx={{ fontSize: 12, color: "text.secondary" }}>{DOIP_NEXT}</Typography>
        </Stack>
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
                {m.frameIdx === null ? "" : `frame ${m.frameIdx}`}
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
  const [target, setTarget] = useState("default");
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
// Recovery and database

function RecoveryPanel() {
  return (
    <RaisedPanel
      icon={<TimelineIcon sx={{ color: "var(--warning)" }} />}
      title="Recovery"
      subtitle="After an ECU reset or a lost connection: when the connection went, came back, and the first positive answer."
      testId="doip-recovery-panel"
    >
      <Box sx={{ position: "relative", height: 36 }}>
        <EmptyState text={`recovery timeline ${DOIP_NEXT}`} inset testId="doip-recovery-empty" />
      </Box>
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

  useEffect(() => {
    if (!loaded) return;
    const id = window.setTimeout(() => void doipStore.search(query), 150);
    return () => window.clearTimeout(id);
  }, [query, loaded]);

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
              ? `${db.kind?.toUpperCase() ?? ""} ${db.version ?? ""} · ${db.ecus.join(", ")} · ${db.serviceCount} services`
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
                      data-testid={`doip-db-service-${svc.name}`}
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
  const [input, setInput] = useState("");

  useEffect(() => {
    if (!active || !isDesktop()) return;
    void doipStore.refresh();
    void doipStore.refreshDb();
    const id = window.setInterval(() => void doipStore.refresh(), DOIP_POLL_MS);
    return () => window.clearInterval(id);
  }, [active]);

  return (
    <Stack spacing={2} data-testid="doip-page">
      <ConnectionStrip active={active} />
      <RequestConsole active={active} input={input} onInput={setInput} />
      <RecoveryPanel />
      <DatabasePanel active={active} onPick={setInput} />
    </Stack>
  );
}
