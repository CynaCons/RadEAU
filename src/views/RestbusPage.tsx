/**
 * Simulation → Rest-bus page (SRS_restbus.md RB-017): load a rest-bus config,
 * pick where it transmits, start/stop, and edit messages live. The core owns
 * timing and transmission; this page polls `restbus_status` at 2 Hz while visible.
 */

import {
  Alert,
  Box,
  Button,
  Chip,
  Collapse,
  IconButton,
  MenuItem,
  Stack,
  Switch,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableRow,
  TextField,
  Tooltip,
  Typography,
} from "@mui/material";
import FolderOpenIcon from "@mui/icons-material/FolderOpen";
import KeyboardArrowDownIcon from "@mui/icons-material/KeyboardArrowDown";
import KeyboardArrowRightIcon from "@mui/icons-material/KeyboardArrowRight";
import LibraryAddIcon from "@mui/icons-material/LibraryAdd";
import HubIcon from "@mui/icons-material/Hub";
import PlayArrowIcon from "@mui/icons-material/PlayArrow";
import SaveIcon from "@mui/icons-material/Save";
import FileDownloadIcon from "@mui/icons-material/FileDownload";
import SendIcon from "@mui/icons-material/Send";
import StopIcon from "@mui/icons-material/Stop";
import { Fragment, useCallback, useEffect, useMemo, useState, useSyncExternalStore } from "react";
import { EmptyState } from "../components/EmptyState";
import { RaisedPanel } from "../components/RaisedPanel";
import {
  isDesktop,
  listInterfaces,
  pickRestbusFile,
  restbusLoad,
  restbusSend,
  restbusStart,
  restbusStatus,
  restbusStop,
  restbusPresets,
  restbusUpdate,
  settingsGet,
  type InterfaceInfo,
} from "../runtime/desktop";
import { initialRestbusTarget, openRestoreNotes } from "../runtime/savedSettings";
import { plotStore, plottedPaths } from "../graph/plotState";
import {
  DEFAULT_RELAY_ADDRESS,
  EMPTY_RESTBUS_STATUS,
  formatCycle,
  formatLate,
  isHexPayload,
  isRelayAddress,
  messageTypeLabel,
  parseCycle,
  payloadEditable,
  payloadFromSignals,
  relaySummary,
  restbusSummary,
  targetFromKey,
  targetKey,
  virtualBusWarning,
  type RestbusMessageStatus,
  type RestbusStatus,
} from "../runtime/restbusDisplay";
import { useViewActive } from "../shell/viewLifecycle";
import { CatalogAddDialog } from "./RestbusCatalogAdd";
import { SignalEditor } from "./RestbusSignals";
import { exportCurrentRestbus, SavePresetDialog } from "./RestbusPresets";

const MONO = { fontFamily: "var(--font-mono)", fontSize: 13 } as const;
const POLL_MS = 500;

function errorText(err: unknown): string {
  if (err instanceof Error) return err.message;
  return typeof err === "string" ? err : String(err);
}

export function MessageRow(props: {
  m: RestbusMessageStatus;
  running: boolean;
  onStatus: (s: RestbusStatus) => void;
  onError: (e: string) => void;
}) {
  const { m, running, onStatus, onError } = props;
  const [open, setOpen] = useState(false);
  const [cycle, setCycle] = useState(String(m.cycleMs));
  const [payload, setPayload] = useState(m.payload);
  useEffect(() => setCycle(String(m.cycleMs)), [m.cycleMs]);
  useEffect(() => setPayload(m.payload), [m.payload]);
  const apply = (update: Parameters<typeof restbusUpdate>[0]) =>
    restbusUpdate(update).then(onStatus, (e: unknown) => onError(errorText(e)));
  const cycleValue = parseCycle(cycle);
  const payloadOk = isHexPayload(payload);
  // RB-009 / RB-017: an edit applies on Enter as well as when the field loses focus.
  const commitCycle = () => {
    if (cycleValue !== null && cycleValue !== m.cycleMs) {
      void apply({ name: m.name, cycleMs: cycleValue });
    }
  };
  const commitPayload = () => {
    if (payloadOk && payload.trim() !== m.payload) {
      void apply({ name: m.name, payload });
    }
  };
  const testId = `restbus-row-${m.name}`;
  return (
    <Fragment>
    <TableRow data-testid={testId} hover sx={open ? { "& > td": { borderBottom: "none" } } : undefined}>
      <TableCell padding="checkbox">
        {m.signals > 0 ? (
          <IconButton
            size="small"
            onClick={() => setOpen((o) => !o)}
            aria-label={`${open ? "Hide" : "Show"} signals of ${m.name}`}
            aria-expanded={open}
            data-testid={`${testId}-expand`}
          >
            {open ? <KeyboardArrowDownIcon fontSize="small" /> : <KeyboardArrowRightIcon fontSize="small" />}
          </IconButton>
        ) : null}
      </TableCell>
      <TableCell padding="checkbox">
        <Switch
          size="small"
          checked={m.enabled}
          onChange={(e) => void apply({ name: m.name, enabled: e.target.checked })}
          inputProps={{ "aria-label": `Enable ${m.name}` }}
          data-testid={`${testId}-enabled`}
        />
      </TableCell>
      <TableCell>
        <Typography sx={{ fontSize: 14 }}>{m.name}</Typography>
        <Typography sx={{ fontSize: 12, color: "text.secondary" }}>
          {m.node} · {messageTypeLabel(m.type)} · {m.frameLen} B
          {m.signals > 0 ? ` · ${m.signals} signals` : ""}
        </Typography>
      </TableCell>
      <TableCell sx={{ width: 120 }}>
        <TextField
          size="small"
          value={cycle}
          error={cycleValue === null}
          onChange={(e) => setCycle(e.target.value)}
          onBlur={commitCycle}
          onKeyDown={(e) => {
            if (e.key === "Enter") commitCycle();
          }}
          inputProps={{ "aria-label": `Cycle of ${m.name} in ms`, sx: MONO }}
          // VU-023: an invalid entry says so in words (and the outline is dashed).
          helperText={cycleValue === null ? "invalid" : formatCycle(m.cycleMs)}
          data-testid={`${testId}-cycle`}
        />
      </TableCell>
      <TableCell sx={{ minWidth: 220 }}>
        {payloadFromSignals(m) ? (
          <Typography
            sx={{ ...MONO, fontSize: 12, color: "text.secondary", wordBreak: "break-all" }}
            title="Encoded from the signals; edit them below"
            data-testid={`${testId}-payload-signals`}
          >
            {m.payload}
          </Typography>
        ) : payloadEditable(m.type) ? (
          <TextField
            size="small"
            fullWidth
            value={payload}
            error={!payloadOk}
            {...(payloadOk ? {} : { helperText: "invalid hex" })}
            onChange={(e) => setPayload(e.target.value)}
            onBlur={commitPayload}
            onKeyDown={(e) => {
              if (e.key === "Enter") commitPayload();
            }}
            inputProps={{ "aria-label": `Payload of ${m.name}`, sx: MONO }}
            data-testid={`${testId}-payload`}
          />
        ) : (
          <Typography sx={{ fontSize: 12, color: "text.secondary" }}>
            {m.type === "pduContainer" ? "PDUs from config" : "from config"}
          </Typography>
        )}
      </TableCell>
      <TableCell align="right" sx={MONO} data-testid={`${testId}-sent`}>
        {m.sent.toLocaleString("en-US")}
      </TableCell>
      <TableCell align="right" sx={MONO}>
        {m.missed > 0 ? m.missed.toLocaleString("en-US") : "—"}
      </TableCell>
      <TableCell align="right" sx={MONO}>
        {m.sent > 0 ? `${formatLate(m.lateMeanUs)} / ${formatLate(m.lateMaxUs)}` : "—"}
      </TableCell>
      <TableCell align="right" sx={{ ...MONO, color: m.errors > 0 ? "var(--error)" : undefined }}>
        <Tooltip title={m.lastError ?? ""}>
          <span>{m.errors > 0 ? m.errors.toLocaleString("en-US") : "—"}</span>
        </Tooltip>
      </TableCell>
      <TableCell padding="checkbox">
        <Tooltip title={running ? "Send once now" : "Start the rest-bus to send"}>
          <span>
            <IconButton
              size="small"
              disabled={!running}
              onClick={() => void restbusSend(m.name).then(onStatus, (e: unknown) => onError(errorText(e)))}
              aria-label={`Send ${m.name} once`}
              data-testid={`${testId}-send`}
            >
              <SendIcon fontSize="small" />
            </IconButton>
          </span>
        </Tooltip>
      </TableCell>
    </TableRow>
    {m.signals > 0 ? (
      <TableRow>
        <TableCell colSpan={10} sx={{ py: 0, ...(open ? {} : { borderBottom: "none" }) }}>
          <Collapse in={open} timeout={0} unmountOnExit>
            <SignalEditor message={m.name} />
          </Collapse>
        </TableCell>
      </TableRow>
    ) : null}
    </Fragment>
  );
}

export function RestbusPage() {
  if (!isDesktop()) {
    return (
      <EmptyState
        text="rest-bus simulation runs in the desktop app"
        testId="simulation-restbus-desktop-only"
      />
    );
  }
  return <RestbusPanel />;
}

function RestbusPanel() {
  const active = useViewActive("simulation");
  const [status, setStatus] = useState<RestbusStatus>(EMPTY_RESTBUS_STATUS);
  const [error, setError] = useState<string | null>(null);
  const [interfaces, setInterfaces] = useState<InterfaceInfo[]>([]);
  const [target, setTarget] = useState("virtual");
  const [catalogOpen, setCatalogOpen] = useState(false);
  const [notes, setNotes] = useState<string[]>([]);
  const [relayAddress, setRelayAddress] = useState(DEFAULT_RELAY_ADDRESS);
  const [restoreNotes, setRestoreNotes] = useState<string[]>([]);
  const panes = useSyncExternalStore(plotStore.subscribe, () => plotStore.getSnapshot().panes);
  const openNotes = useMemo(() => openRestoreNotes(restoreNotes, plottedPaths(panes)), [restoreNotes, panes]);
  const [presetOpen, setPresetOpen] = useState(false);
  const [presetNames, setPresetNames] = useState<string[]>([]);
  const [saved, setSaved] = useState<string | null>(null);

  const refresh = useCallback(() => {
    restbusStatus().then(setStatus, () => undefined);
  }, []);

  useEffect(() => {
    if (!active) return;
    refresh();
    const timer = window.setInterval(refresh, POLL_MS);
    return () => window.clearInterval(timer);
  }, [active, refresh]);

  useEffect(() => {
    // VU-031: the target of the last start is preselected (an interface only
    // while it still exists); what did not come back at start is said once.
    let cancelled = false;
    const ifs = listInterfaces().then(
      (list) => list,
      () => [] as InterfaceInfo[],
    );
    void Promise.all([settingsGet().catch(() => null), ifs]).then(([settings, list]) => {
      if (cancelled) return;
      setInterfaces(list);
      if (!settings) return;
      setRestoreNotes(settings.restoreNotes);
      const t = initialRestbusTarget(
        settings.restbus.target,
        list.map((i) => i.id),
      );
      if (t) {
        setTarget((cur) => (cur === "virtual" ? targetKey(t) : cur));
        if (t.kind === "remote") setRelayAddress(t.address);
      }
    });
    return () => {
      cancelled = true;
    };
  }, []);

  useEffect(() => {
    if (!status.target) return;
    setTarget(targetKey(status.target));
    if (status.target.kind === "remote") setRelayAddress(status.target.address);
  }, [status.target]);

  const run = (p: Promise<RestbusStatus>) => {
    setError(null);
    p.then(setStatus, (e: unknown) => setError(errorText(e)));
  };

  const warning = virtualBusWarning(status);
  const relay = relaySummary(status);
  const relayOk = target !== "remote" || isRelayAddress(relayAddress);
  return (
    <Stack spacing={2} data-testid="simulation-restbus">
      <RaisedPanel
        icon={<HubIcon sx={{ color: "var(--accent-primary)" }} />}
        title="Rest-bus"
        subtitle={
          status.loaded
            ? `${status.name ?? "Unnamed rest-bus"} · ${status.source ?? ""}`
            : "Send configured PDUs cyclically: SOME/IP events and SD offers, UdpNm, PDU containers with SecOC, UDP and raw Ethernet."
        }
        testId="restbus-panel"
      >
        <Stack direction="row" spacing={1.5} alignItems="center" flexWrap="wrap" useFlexGap>
          <Button
            variant="outlined"
            startIcon={<FolderOpenIcon />}
            disabled={status.running}
            onClick={() =>
              void pickRestbusFile().then((path) => {
                if (path) run(restbusLoad({ path }));
              })
            }
            data-testid="restbus-open"
          >
            Open config…
          </Button>
          <Button
            variant="text"
            disabled={status.running}
            onClick={() => run(restbusLoad({ example: true }))}
            data-testid="restbus-load-example"
          >
            Load example
          </Button>
          <Button
            variant="text"
            startIcon={<LibraryAddIcon />}
            onClick={() => setCatalogOpen(true)}
            data-testid="restbus-add-catalog"
          >
            Add from catalog
          </Button>
          <Tooltip title="Keep this rest-bus, with its edits, on the Presets page">
            <span>
              <Button
                variant="text"
                startIcon={<SaveIcon />}
                disabled={!status.loaded}
                onClick={() => {
                  restbusPresets().then(
                    (list) => setPresetNames(list.map((p) => p.name)),
                    () => setPresetNames([]),
                  );
                  setPresetOpen(true);
                }}
                data-testid="restbus-save-preset"
              >
                Save as preset…
              </Button>
            </span>
          </Tooltip>
          <Tooltip title="Write this rest-bus, with its edits, to a config file">
            <span>
              <Button
                variant="text"
                startIcon={<FileDownloadIcon />}
                disabled={!status.loaded}
                onClick={() => {
                  setError(null);
                  exportCurrentRestbus(status.name).then(
                    (path) => {
                      if (path) setSaved(`Exported to ${path}`);
                    },
                    (e: unknown) => setError(errorText(e)),
                  );
                }}
                data-testid="restbus-export"
              >
                Export…
              </Button>
            </span>
          </Tooltip>
          <TextField
            select
            size="small"
            label="Transmit on"
            value={target}
            disabled={status.running}
            onChange={(e) => setTarget(e.target.value)}
            sx={{ minWidth: 260 }}
            data-testid="restbus-target"
          >
            <MenuItem value="virtual">Virtual bus (shown in Trace)</MenuItem>
            <MenuItem value="remote" data-testid="restbus-target-remote">
              Remote relay (another host)
            </MenuItem>
            {interfaces
              .filter((i) => !i.loopback)
              .map((i) => (
                <MenuItem key={i.id} value={`if:${i.id}`}>
                  {i.description?.trim() || i.name}
                </MenuItem>
              ))}
          </TextField>
          {target === "remote" ? (
            <Tooltip title="Address of radeau-relay, usually the local end of an SSH tunnel: ssh -N -L 47800:127.0.0.1:47800 user@relay-host">
              <TextField
                size="small"
                label="Relay address"
                value={relayAddress}
                error={!relayOk}
                disabled={status.running}
                onChange={(e) => setRelayAddress(e.target.value)}
                inputProps={{ "aria-label": "Relay address", sx: MONO }}
                sx={{ minWidth: 200 }}
                data-testid="restbus-relay-address"
              />
            </Tooltip>
          ) : null}
          {status.running ? (
            <Button
              variant="contained"
              color="error"
              startIcon={<StopIcon />}
              onClick={() => run(restbusStop())}
              data-testid="restbus-stop"
            >
              Stop
            </Button>
          ) : (
            <Button
              variant="contained"
              startIcon={<PlayArrowIcon />}
              disabled={!status.loaded || !relayOk}
              onClick={() => run(restbusStart(targetFromKey(target, relayAddress)))}
              data-testid="restbus-start"
            >
              Start
            </Button>
          )}
          {status.running ? (
            status.remote && !status.remote.connected ? (
              <Chip size="small" color="error" label="Relay lost" data-testid="restbus-running" />
            ) : (
              <Chip size="small" color="success" label="Sending" data-testid="restbus-running" />
            )
          ) : null}
        </Stack>
        <Typography sx={{ ...MONO, mt: 1.5, color: "text.secondary" }} data-testid="restbus-summary">
          {restbusSummary(status)}
        </Typography>
        {error ? (
          <Alert severity="error" sx={{ mt: 1.5, whiteSpace: "pre-wrap" }} data-testid="restbus-error">
            {error}
          </Alert>
        ) : null}
        {openNotes.length > 0 ? (
          <Alert
            severity="warning"
            sx={{ mt: 1.5, whiteSpace: "pre-wrap" }}
            onClose={() => setRestoreNotes([])}
            data-testid="restbus-restore-notes"
          >
            {openNotes.join("\n")}
          </Alert>
        ) : null}
        {saved ? (
          <Alert severity="success" sx={{ mt: 1.5 }} onClose={() => setSaved(null)} data-testid="restbus-saved">
            {saved}
          </Alert>
        ) : null}
        {notes.length > 0 ? (
          <Alert severity="info" sx={{ mt: 1.5 }} onClose={() => setNotes([])} data-testid="restbus-notes">
            {notes.join(" ")}
          </Alert>
        ) : null}
        {relay ? (
          <Alert
            severity={relay.severity}
            sx={{ mt: 1.5, whiteSpace: "pre-wrap" }}
            data-testid="restbus-relay"
          >
            {relay.text}
          </Alert>
        ) : null}
        {warning ? (
          <Alert severity="warning" sx={{ mt: 1.5 }} data-testid="restbus-warning">
            {warning}
          </Alert>
        ) : null}
      </RaisedPanel>
      {status.loaded ? (
        <Box sx={{ border: "1px solid var(--border)", borderRadius: 1, bgcolor: "background.paper", overflowX: "auto" }}>
          <Table size="small" data-testid="restbus-table">
            <TableHead>
              <TableRow>
                <TableCell padding="checkbox" />
                <TableCell padding="checkbox">On</TableCell>
                <TableCell>Message</TableCell>
                <TableCell>Cycle (ms)</TableCell>
                <TableCell>Payload (hex)</TableCell>
                <TableCell align="right">Sent</TableCell>
                <TableCell align="right">Missed</TableCell>
                <TableCell align="right" sx={{ whiteSpace: "nowrap" }}>Late mean / max</TableCell>
                <TableCell align="right">Errors</TableCell>
                <TableCell padding="checkbox" />
              </TableRow>
            </TableHead>
            <TableBody>
              {status.messages.map((m) => (
                <MessageRow
                  key={m.name}
                  m={m}
                  running={status.running}
                  onStatus={setStatus}
                  onError={setError}
                />
              ))}
            </TableBody>
          </Table>
        </Box>
      ) : (
        <EmptyState
          text="open a rest-bus config, load the example, or add an event from the catalog"
          testId="simulation-restbus-empty"
        />
      )}
      <SavePresetDialog
        open={presetOpen}
        defaultName={status.name ?? ""}
        existing={presetNames}
        onClose={() => setPresetOpen(false)}
        onSaved={(p) => setSaved(`Saved as preset "${p.name}" (Simulation → Presets).`)}
      />
      <CatalogAddDialog
        nodes={status.nodes ?? []}
        open={catalogOpen}
        onClose={() => setCatalogOpen(false)}
        onAdded={(r) => {
          setStatus(r.status);
          setNotes(r.notes);
        }}
      />
    </Stack>
  );
}
