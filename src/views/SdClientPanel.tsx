/**
 * SC-001..SC-008, SC-009: Protocols › SOME/IP-SD › Subscriptions. RadEAU's own
 * SOME/IP-SD client: the user lists the eventgroups to subscribe to and the
 * local address the ECUs send the events to; Start finds the services,
 * subscribes to every matching offer, renews and shows Ack / Nack, TTL and
 * the events received per row; Stop sends StopSubscribe.
 *
 * The list is saved in settings.json shortly after each change (when every
 * field reads) and comes back at the next start; the client is never
 * started by itself. Editing is closed while it runs.
 */

import {
  Alert,
  Autocomplete,
  Box,
  Button,
  CircularProgress,
  FormControlLabel,
  IconButton,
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
import AddIcon from "@mui/icons-material/Add";
import DeleteOutlineIcon from "@mui/icons-material/DeleteOutline";
import PlayArrowIcon from "@mui/icons-material/PlayArrow";
import StopIcon from "@mui/icons-material/Stop";
import SubscriptionsIcon from "@mui/icons-material/Subscriptions";
import { useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { catalogStore } from "../runtime/catalogStore";
import { RaisedPanel } from "../components/RaisedPanel";
import { isDesktop, type SdClientRowStatus } from "../runtime/desktop";
import {
  catalogEventgroupOptions,
  catalogOptionLabel,
  configFromForm,
  eventsDetail,
  eventsText,
  formFromConfig,
  formProblems,
  hex4,
  NEW_ROW,
  optionInRows,
  rowFromCatalog,
  SD_CLIENT_POLL_MS,
  SD_CLIENT_SAVE_DELAY_MS,
  sameConfig,
  sdClientCaption,
  sdClientStore,
  sdClientTone,
  ttlLeftText,
  type CatalogEventgroupOption,
  type SdClientForm,
  type SdClientFormRow,
  type SdClientTone,
} from "../runtime/sdClientStore";
import { useStoreSelector } from "../runtime/useStoreSelector";
import { MONO } from "./AnalysisTables";
import { SdClientSets } from "./SdClientSets";

const TONE_COLOR: Record<SdClientTone, string> = {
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
  px: 0.75,
  whiteSpace: "nowrap",
} as const;
const CELL_SX = { fontSize: 13, py: 0.5, px: 0.75, borderColor: "var(--border)" } as const;
const INPUT_SX = {
  "& input": { ...MONO, fontSize: 13, py: "5px", px: "8px" },
  // VU-023: an invalid field is told apart by a dashed outline, not colour alone.
  "& .Mui-error .MuiOutlinedInput-notchedOutline": { borderStyle: "dashed", borderWidth: 2 },
} as const;
const TABLE_SX = { border: "1px solid var(--border)", borderRadius: 1, overflowX: "auto" } as const;

export const SD_CLIENT_TEXT = {
  browser: "The SD client runs in the desktop app",
  none: "No subscription yet. Add one, then Start.",
  pick: "Add from network description",
  noCatalog: "Load an ARXML to pick eventgroups by name",
  noGroups: "The loaded description lists no eventgroups",
} as const;

/** SC-010: adds a row filled from an eventgroup of the loaded description. */
function CatalogPicker(props: {
  disabled: boolean;
  rows: readonly SdClientFormRow[];
  onPick: (o: CatalogEventgroupOption) => void;
}) {
  const catalog = useSyncExternalStore(catalogStore.subscribe, catalogStore.getSnapshot);
  const options = useMemo(() => catalogEventgroupOptions(catalog.services), [catalog.services]);
  const empty = options.length === 0;
  const hint = !catalog.loaded || catalog.services.length === 0 ? SD_CLIENT_TEXT.noCatalog : SD_CLIENT_TEXT.noGroups;
  return (
    <Tooltip title={empty ? hint : ""} disableHoverListener={!empty}>
      <span>
        <Autocomplete
          size="small"
          options={options}
          value={null}
          blurOnSelect
          clearOnBlur
          disabled={props.disabled || empty}
          getOptionLabel={catalogOptionLabel}
          getOptionKey={(o) => o.key}
          getOptionDisabled={(o) => optionInRows(o, props.rows)}
          isOptionEqualToValue={(a, b) => a.key === b.key}
          onChange={(_, o) => {
            if (o) props.onPick(o);
          }}
          renderOption={(liProps, o) => {
            const { key, ...rest } = liProps;
            return (
              <li key={key} {...rest} data-testid={`sd-client-pick-option-${o.key}`}>
                <Box>
                  <Typography sx={{ fontSize: 13 }}>
                    {o.serviceName} <Box component="span" sx={{ ...MONO, color: "text.secondary" }}>{hex4(o.serviceId)}</Box>
                    {" › "}
                    {o.eventgroupName || "eventgroup"}{" "}
                    <Box component="span" sx={{ ...MONO, color: "text.secondary" }}>
                      {hex4(o.eventgroupId)}
                    </Box>
                  </Typography>
                  {o.events.length > 0 || optionInRows(o, props.rows) ? (
                    <Typography sx={{ fontSize: 12, color: "text.secondary" }}>
                      {[optionInRows(o, props.rows) ? "already in the list" : "", o.events.join(", ")].filter(Boolean).join(" · ")}
                    </Typography>
                  ) : null}
                </Box>
              </li>
            );
          }}
          renderInput={(params) => (
            <TextField
              {...params}
              placeholder={empty ? hint : SD_CLIENT_TEXT.pick}
              inputProps={{ ...params.inputProps, "data-testid": "sd-client-pick", "aria-label": SD_CLIENT_TEXT.pick }}
            />
          )}
          sx={{ width: 380, "& input": { fontSize: 13 } }}
          data-testid="sd-client-picker"
        />
      </span>
    </Tooltip>
  );
}

function Cell(props: {
  value: string;
  width: number;
  problem?: string | undefined;
  disabled: boolean;
  testId: string;
  placeholder?: string;
  label: string;
  onChange: (v: string) => void;
}) {
  return (
    <TableCell sx={CELL_SX}>
      <Tooltip title={props.problem ?? ""} disableHoverListener={!props.problem}>
        <TextField
          size="small"
          value={props.value}
          error={Boolean(props.problem)}
          disabled={props.disabled}
          placeholder={props.placeholder}
          onChange={(e) => props.onChange(e.target.value)}
          sx={{ width: props.width, ...INPUT_SX }}
          slotProps={{
            htmlInput: { "data-testid": props.testId, spellCheck: false, "aria-label": props.label },
          }}
        />
      </Tooltip>
    </TableCell>
  );
}

function StateCell({ row }: { row: SdClientRowStatus | undefined }) {
  if (!row) return <TableCell sx={{ ...CELL_SX, color: "text.secondary" }}>—</TableCell>;
  const color = TONE_COLOR[sdClientTone(row.state)];
  return (
    <TableCell sx={{ ...CELL_SX, minWidth: 170, maxWidth: 230 }}>
      <Stack direction="row" spacing={0.75} alignItems="center">
        <Box component="span" sx={{ width: 8, height: 8, borderRadius: "50%", bgcolor: color, flex: "none" }} />
        <Box component="span" sx={{ color, fontWeight: 500 }} data-testid={`sd-client-state-${row.index}`}>
          {row.state}
        </Box>
        {row.state === "acked" ? (
          <Box component="span" sx={{ ...MONO, fontSize: 12, color: "text.secondary" }} data-testid={`sd-client-ttl-left-${row.index}`}>
            {ttlLeftText(row)}
            {row.ttlLeftS === null ? "" : " left"}
          </Box>
        ) : null}
      </Stack>
      <Typography sx={{ fontSize: 12, color: "text.secondary", lineHeight: 1.3 }}>{row.reason}</Typography>
    </TableCell>
  );
}

export function SdClientPanel(props: { readonly active: boolean }) {
  const { active } = props;
  const desktop = isDesktop();
  const s = useStoreSelector(sdClientStore, (v) => v, Object.is, active);
  const running = s.status?.running ?? false;
  const [form, setForm] = useState<SdClientForm | null>(null);
  const saveTimer = useRef<number | null>(null);

  useEffect(() => {
    if (!active || !desktop) return;
    void sdClientStore.load();
  }, [active, desktop]);

  // The form starts from the saved config (and follows an agent's change
  // while the user has nothing unsaved).
  useEffect(() => {
    if (!s.config) return;
    const config = s.config;
    setForm((f) => {
      if (!f) return formFromConfig(config);
      const typed = configFromForm(f);
      // Unsaved or unreadable typing stays; a saved form that differs was changed elsewhere.
      if (saveTimer.current !== null || !typed || sameConfig(typed, config)) return f;
      return formFromConfig(config);
    });
  }, [s.config]);

  // Polled while stopped too: an agent can start the client (SC-008), and the
  // panel must then show it running, not offer Start.
  useEffect(() => {
    if (!active || !desktop) return;
    const id = window.setInterval(() => void sdClientStore.refreshStatus(), SD_CLIENT_POLL_MS);
    return () => window.clearInterval(id);
  }, [active, desktop]);

  const problems = useMemo(() => (form ? formProblems(form) : {}), [form]);

  const edit = (next: SdClientForm) => {
    setForm(next);
    if (saveTimer.current !== null) window.clearTimeout(saveTimer.current);
    saveTimer.current = window.setTimeout(() => {
      saveTimer.current = null;
      const config = configFromForm(next);
      if (config && !sameConfig(config, sdClientStore.getSnapshot().config)) void sdClientStore.save(config);
    }, SD_CLIENT_SAVE_DELAY_MS);
  };
  const editRow = (i: number, patch: Partial<SdClientFormRow>) => {
    if (!form) return;
    edit({ ...form, rows: form.rows.map((r, j) => (j === i ? { ...r, ...patch } : r)) });
  };

  const locked = running || !desktop || s.busy !== null;
  const statusRows = s.status?.rows ?? [];
  const saved = form ? sameConfig(configFromForm(form), s.config) : true;
  const enabledRows = form?.rows.filter((r) => r.enabled).length ?? 0;
  const canStart = desktop && saved && !!form?.localIp.trim() && enabledRows > 0 && s.busy === null;

  const field = (key: "localIp" | "sdPort" | "group", label: string, width: number, placeholder?: string) => (
    <TextField
      size="small"
      label={label}
      value={form?.[key] ?? ""}
      error={Boolean(problems[key])}
      helperText={problems[key]}
      placeholder={placeholder}
      disabled={locked}
      onChange={(e) => form && edit({ ...form, [key]: e.target.value })}
      sx={{ width, ...INPUT_SX, "& input": { ...MONO, fontSize: 13 } }}
      slotProps={{ htmlInput: { "data-testid": `sd-client-${key}`, spellCheck: false } }}
    />
  );

  return (
    <RaisedPanel
      icon={<SubscriptionsIcon sx={{ color: "var(--accent-primary)" }} />}
      title="Subscriptions"
      subtitle="RadEAU subscribes to eventgroups of the ECUs itself. The list is saved with your settings; the client only sends when you start it."
      testId="sd-client-panel"
    >
      <Stack spacing={1.5}>
        <Stack direction="row" spacing={1} alignItems="flex-start" flexWrap="wrap" useFlexGap>
          {field("localIp", "Local address", 170, "192.168.0.100")}
          {field("sdPort", "SD port", 96)}
          {field("group", "SD group", 160)}
          <Box sx={{ flex: 1 }} />
          <Tooltip title="Start the client when a live capture starts, and stop it when that capture stops. A client started by hand keeps running.">
            <FormControlLabel
              sx={{ mr: 0.5, mt: "2px", "& .MuiFormControlLabel-label": { fontSize: 13 } }}
              control={
                <Switch
                  size="small"
                  checked={s.options?.startWithSession ?? false}
                  disabled={!desktop || s.options === null}
                  onChange={(e) => void sdClientStore.setOptions({ startWithSession: e.target.checked })}
                  data-testid="sd-client-with-capture"
                />
              }
              label="Start with capture"
            />
          </Tooltip>
          {running ? (
            <Button
              variant="contained"
              color="error"
              size="small"
              startIcon={s.busy === "stop" ? <CircularProgress size={14} color="inherit" /> : <StopIcon />}
              onClick={() => void sdClientStore.stop()}
              disabled={s.busy !== null}
              data-testid="sd-client-stop"
              sx={{ mt: "4px" }}
            >
              Stop
            </Button>
          ) : (
            <Tooltip
              title={
                !form?.localIp.trim()
                  ? "Set the local address first"
                  : enabledRows === 0
                    ? "Add or enable a subscription first"
                    : !saved
                      ? "Waiting for the list to be saved"
                      : "Find the services and subscribe"
              }
            >
              <span>
                <Button
                  variant="contained"
                  color="success"
                  size="small"
                  startIcon={s.busy === "start" ? <CircularProgress size={14} color="inherit" /> : <PlayArrowIcon />}
                  onClick={() => void sdClientStore.start()}
                  disabled={!canStart}
                  data-testid="sd-client-start"
                  sx={{ mt: "4px" }}
                >
                  Start
                </Button>
              </span>
            </Tooltip>
          )}
        </Stack>
        {!desktop ? (
          <Typography sx={{ fontSize: 13, color: "text.secondary" }} data-testid="sd-client-browser">
            {SD_CLIENT_TEXT.browser}
          </Typography>
        ) : null}
        {desktop ? (
          <SdClientSets
            presets={s.presets}
            defaultPreset={s.options?.defaultPreset ?? null}
            locked={locked}
            saved={saved && Object.keys(problems).length === 0}
          />
        ) : null}
        <TableContainer sx={TABLE_SX} data-testid="sd-client-table">
          <Table size="small">
            <TableHead>
              <TableRow>
                {[
                  ["On", false],
                  ["Name", false],
                  ["Service", false],
                  ["Instance", false],
                  ["Eventgroup", false],
                  ["Major", false],
                  ["TTL s", false],
                  ["Port", false],
                  ["State", false],
                  ["Ack / Nack", true],
                  ["Events", true],
                  ["", false],
                ].map(([label, right], i) => (
                  <TableCell key={i} align={right ? "right" : "left"} sx={HEAD_SX}>
                    {label}
                  </TableCell>
                ))}
              </TableRow>
            </TableHead>
            <TableBody>
              {(form?.rows ?? []).map((r, i) => {
                const st = statusRows[i];
                const p = (k: string) => problems[`rows.${i}.${k}`];
                return (
                  <TableRow key={i} data-testid={`sd-client-row-${i}`} data-state={st?.state ?? "off"}>
                    <TableCell sx={CELL_SX}>
                      <Switch
                        size="small"
                        checked={r.enabled}
                        disabled={locked}
                        onChange={(e) => editRow(i, { enabled: e.target.checked })}
                        slotProps={{ input: { "aria-label": `Subscription ${i + 1} on` } }}
                        data-testid={`sd-client-enabled-${i}`}
                      />
                    </TableCell>
                    <Cell
                      value={r.name}
                      width={118}
                      disabled={locked}
                      placeholder="optional"
                      label="Name"
                      testId={`sd-client-name-${i}`}
                      onChange={(v) => editRow(i, { name: v })}
                    />
                    <Cell
                      value={r.serviceId}
                      width={76}
                      problem={p("serviceId")}
                      disabled={locked}
                      placeholder="0x1101"
                      label="Service"
                      testId={`sd-client-serviceId-${i}`}
                      onChange={(v) => editRow(i, { serviceId: v })}
                    />
                    <Cell
                      value={r.instanceId}
                      width={64}
                      problem={p("instanceId")}
                      disabled={locked}
                      label="Instance"
                      testId={`sd-client-instanceId-${i}`}
                      onChange={(v) => editRow(i, { instanceId: v })}
                    />
                    <Cell
                      value={r.eventgroupId}
                      width={76}
                      problem={p("eventgroupId")}
                      disabled={locked}
                      placeholder="0x0001"
                      label="Eventgroup"
                      testId={`sd-client-eventgroupId-${i}`}
                      onChange={(v) => editRow(i, { eventgroupId: v })}
                    />
                    <Cell
                      value={r.majorVersion}
                      width={50}
                      problem={p("majorVersion")}
                      disabled={locked}
                      label="Major version"
                      testId={`sd-client-majorVersion-${i}`}
                      onChange={(v) => editRow(i, { majorVersion: v })}
                    />
                    <Cell
                      value={r.ttl}
                      width={56}
                      problem={p("ttl")}
                      disabled={locked}
                      label="TTL in seconds"
                      testId={`sd-client-ttl-${i}`}
                      onChange={(v) => editRow(i, { ttl: v })}
                    />
                    <Cell
                      value={r.eventPort}
                      width={64}
                      problem={p("eventPort")}
                      disabled={locked}
                      placeholder="40001"
                      label="Event port"
                      testId={`sd-client-eventPort-${i}`}
                      onChange={(v) => editRow(i, { eventPort: v })}
                    />
                    <StateCell row={st} />
                    <TableCell align="right" sx={{ ...CELL_SX, ...MONO }}>
                      {st ? `${st.acks} / ${st.nacks}` : "—"}
                    </TableCell>
                    <TableCell align="right" sx={{ ...CELL_SX, whiteSpace: "nowrap" }}>
                      <Box sx={{ ...MONO }} data-testid={`sd-client-events-${i}`}>
                        {st ? eventsText(st) : "—"}
                      </Box>
                      {st && eventsDetail(st) ? (
                        <Typography
                          sx={{ fontSize: 12, color: "text.secondary", lineHeight: 1.3 }}
                          data-testid={`sd-client-events-detail-${i}`}
                        >
                          {eventsDetail(st)}
                        </Typography>
                      ) : null}
                    </TableCell>
                    <TableCell sx={CELL_SX}>
                      <Tooltip title="Remove">
                        <span>
                          <IconButton
                            size="small"
                            disabled={locked}
                            aria-label={`Remove subscription ${i + 1}`}
                            onClick={() => form && edit({ ...form, rows: form.rows.filter((_, j) => j !== i) })}
                            data-testid={`sd-client-remove-${i}`}
                          >
                            <DeleteOutlineIcon fontSize="small" />
                          </IconButton>
                        </span>
                      </Tooltip>
                    </TableCell>
                  </TableRow>
                );
              })}
              {form && form.rows.length === 0 ? (
                <TableRow>
                  <TableCell colSpan={12} sx={{ ...CELL_SX, color: "text.secondary", py: 1.5 }} data-testid="sd-client-none">
                    {SD_CLIENT_TEXT.none}
                  </TableCell>
                </TableRow>
              ) : null}
            </TableBody>
          </Table>
        </TableContainer>
        <Stack direction="row" spacing={1.5} alignItems="center">
          <Button
            size="small"
            variant="outlined"
            startIcon={<AddIcon />}
            disabled={locked || !form || form.rows.length >= 64}
            onClick={() => form && edit({ ...form, rows: [...form.rows, NEW_ROW] })}
            data-testid="sd-client-add"
          >
            Add subscription
          </Button>
          <CatalogPicker
            disabled={locked || !form || form.rows.length >= 64}
            rows={form?.rows ?? []}
            onPick={(o) => form && edit({ ...form, rows: [...form.rows, rowFromCatalog(o, form.rows)] })}
          />
          <Typography sx={{ fontSize: 12, color: "text.secondary" }} data-testid="sd-client-saved">
            {!desktop
              ? ""
              : Object.keys(problems).length > 0
                ? "Not saved: a field does not read (dashed outline)."
                : saved
                  ? running
                    ? "Saved. Stop the client to edit."
                    : "Saved with your settings."
                  : "Saving…"}
          </Typography>
        </Stack>
        <Typography sx={{ fontSize: 12, color: "text.secondary" }} data-testid="sd-client-caption">
          {sdClientCaption(s.status)}
        </Typography>
        {s.status?.sessionNote && !running ? (
          <Alert severity="warning" data-testid="sd-client-session-note">
            {s.status.sessionNote}
          </Alert>
        ) : null}
        {s.info ? (
          <Alert severity="success" onClose={() => sdClientStore.dismissInfo()} data-testid="sd-client-info">
            {s.info}
          </Alert>
        ) : null}
        {s.status?.error ? (
          <Alert severity="warning" data-testid="sd-client-socket-error">
            {s.status.error}
          </Alert>
        ) : null}
        {s.error ? (
          <Alert severity="error" data-testid="sd-client-error">
            {s.error}
          </Alert>
        ) : null}
      </Stack>
    </RaisedPanel>
  );
}
