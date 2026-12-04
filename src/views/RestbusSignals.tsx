/**
 * Rest-bus signal editor (SRS_restbus.md RB-023, SRS_visual_ui.md §5.4): the
 * signals of one message with a slider + numeric field per value (the field
 * authoritative, the slider a coarse input, no value tooltip, no transitions),
 * a value-table choice where the signal has one, and flag toggles for
 * bitfields. Every edit goes through `restbus_set_signal` and applies on the
 * next send; E2E header signals are shown read-only.
 */

import {
  Box,
  Checkbox,
  Chip,
  FormControlLabel,
  MenuItem,
  Slider,
  Stack,
  Switch,
  TextField,
  ToggleButton,
  ToggleButtonGroup,
  Typography,
} from "@mui/material";
import { useEffect, useState } from "react";
import { restbusSetSignal, restbusSignals } from "../runtime/desktop";
import {
  editable,
  flagsSet,
  formatSignalValue,
  isOnOff,
  layoutText,
  parseSignalValue,
  sliderSpec,
  tableEntries,
  toggleFlag,
  type RestbusMessageSignals,
  type RestbusSignal,
} from "../runtime/restbusDisplay";

const MONO = { fontFamily: "var(--font-mono)", fontSize: 13 } as const;
const NO_TRANSITION = { transition: "none" } as const;

function formatDataId(id: number | string): string {
  return typeof id === "number" ? `0x${id.toString(16).toUpperCase().padStart(4, "0")}` : id;
}

function errorText(err: unknown): string {
  if (err instanceof Error) return err.message;
  return typeof err === "string" ? err : String(err);
}

function SignalRow(props: {
  message: string;
  pdu?: number | undefined;
  sig: RestbusSignal;
  onSignals: (s: RestbusMessageSignals[]) => void;
  onError: (e: string | null) => void;
}) {
  const { message, pdu, sig, onSignals, onError } = props;
  const entries = tableEntries(sig);
  const [mode, setMode] = useState<"number" | "table">(entries.length > 0 ? "table" : "number");
  const [text, setText] = useState(formatSignalValue(sig));
  const [drag, setDrag] = useState<number | null>(null);
  useEffect(() => setText(formatSignalValue(sig)), [sig]);
  const parsed = parseSignalValue(sig, text);
  const testId = `restbus-signal-${message}-${sig.name}`;
  const send = (value: number | string) => {
    restbusSetSignal({ name: message, signal: sig.name, value, ...(pdu !== undefined ? { pdu } : {}) }).then(
      (s) => {
        onError(null);
        onSignals(s);
      },
      (e: unknown) => onError(errorText(e)),
    );
  };
  const commitText = () => {
    if ("value" in parsed && parsed.value !== sig.value) send(parsed.value);
  };
  const flags = sig.bitfield ?? [];
  // A bitfield is edited by its flags and the field; a slider over flag bits says nothing.
  const slider = flags.length > 0 ? null : sliderSpec(sig);
  const isSwitch = isOnOff(sig) && entries.length === 0;
  const on = flagsSet(sig);

  let control;
  if (!editable(sig)) {
    control = (
      <Typography sx={{ fontSize: 12, color: "text.secondary" }} data-testid={`${testId}-e2e`}>
        stamped by E2E on every send
      </Typography>
    );
  } else if (isSwitch) {
    control = (
      <Switch
        size="small"
        checked={sig.value !== 0}
        onChange={(e) => send(e.target.checked ? sig.max : sig.min)}
        inputProps={{ "aria-label": `${sig.name} on` }}
        sx={{ "& *": NO_TRANSITION }}
        data-testid={`${testId}-switch`}
      />
    );
  } else if (mode === "table" && entries.length > 0) {
    control = (
      <TextField
        select
        size="small"
        value={sig.label ?? ""}
        onChange={(e) => send(e.target.value)}
        sx={{ minWidth: 220 }}
        inputProps={{ "aria-label": `${sig.name} value` }}
        data-testid={`${testId}-table`}
      >
        {sig.label === null ? (
          <MenuItem value="" disabled>
            {formatSignalValue(sig)} (no label)
          </MenuItem>
        ) : null}
        {entries.map((e) => (
          <MenuItem key={e.label} value={e.label}>
            {e.label}
            <Typography component="span" sx={{ ...MONO, fontSize: 12, color: "text.secondary", ml: 1 }}>
              {formatSignalValue(sig, e.value)}
            </Typography>
          </MenuItem>
        ))}
      </TextField>
    );
  } else {
    control = (
      <Stack direction="row" spacing={2} alignItems="center" sx={{ minWidth: 0, flex: 1 }}>
        {slider ? (
          <Slider
            size="small"
            min={slider.min}
            max={slider.max}
            step={slider.step}
            value={drag ?? sig.value}
            valueLabelDisplay="off"
            onChange={(_, v) => {
              const n = v;
              setDrag(n);
              setText(formatSignalValue(sig, n));
            }}
            onChangeCommitted={(_, v) => {
              setDrag(null);
              send(v);
            }}
            sx={{
              flex: 1,
              minWidth: 120,
              maxWidth: 360,
              "& .MuiSlider-thumb, & .MuiSlider-track, & .MuiSlider-rail": NO_TRANSITION,
            }}
            slotProps={{ input: { "aria-label": `${sig.name} slider` } }}
            data-testid={`${testId}-slider`}
          />
        ) : null}
        <TextField
          size="small"
          value={text}
          error={"error" in parsed}
          helperText={"error" in parsed ? parsed.error : undefined}
          onChange={(e) => setText(e.target.value)}
          onBlur={commitText}
          onKeyDown={(e) => {
            if (e.key === "Enter") commitText();
          }}
          sx={{ width: 150 }}
          inputProps={{ "aria-label": `${sig.name} value`, sx: MONO }}
          InputProps={{
            endAdornment: sig.unit ? (
              <Typography sx={{ fontSize: 12, color: "text.secondary", ml: 0.5 }}>{sig.unit}</Typography>
            ) : undefined,
          }}
          data-testid={`${testId}-value`}
        />
      </Stack>
    );
  }

  return (
    <Box
      data-testid={testId}
      sx={{
        display: "grid",
        gridTemplateColumns: "minmax(160px, 240px) 1fr minmax(110px, auto)",
        columnGap: 2,
        alignItems: "center",
        py: 0.75,
        borderTop: "1px solid var(--border)",
      }}
    >
      <Box sx={{ minWidth: 0 }}>
        <Typography noWrap sx={{ ...MONO, fontWeight: 600 }} title={sig.name}>
          {sig.name}
        </Typography>
        <Typography noWrap sx={{ fontSize: 11.5, color: "text.secondary" }}>
          {layoutText(sig)} · {sig.encoding}
          {sig.factor !== 1 || sig.offset !== 0 ? ` · ×${sig.factor}${sig.offset ? ` ${sig.offset > 0 ? "+" : "−"}${Math.abs(sig.offset)}` : ""}` : ""}
        </Typography>
      </Box>
      <Stack direction="row" spacing={1.5} alignItems="center" sx={{ minWidth: 0 }} flexWrap="wrap" useFlexGap>
        {entries.length > 0 && editable(sig) ? (
          <ToggleButtonGroup
            size="small"
            exclusive
            value={mode}
            onChange={(_, v: "number" | "table" | null) => v && setMode(v)}
            data-testid={`${testId}-mode`}
          >
            <ToggleButton value="table" sx={{ px: 1, py: 0.25, fontSize: 12, textTransform: "none" }}>
              Value table
            </ToggleButton>
            <ToggleButton value="number" sx={{ px: 1, py: 0.25, fontSize: 12, textTransform: "none" }}>
              Number
            </ToggleButton>
          </ToggleButtonGroup>
        ) : null}
        {control}
        {flags.length > 0 && editable(sig) ? (
          <Stack direction="row" flexWrap="wrap" useFlexGap columnGap={1}>
            {flags.map((f) => (
              <FormControlLabel
                key={f.label}
                sx={{ mr: 0, "& .MuiFormControlLabel-label": { fontSize: 12 } }}
                control={
                  <Checkbox
                    size="small"
                    checked={on.has(f.label)}
                    onChange={(e) => send(toggleFlag(sig, f, e.target.checked))}
                    sx={NO_TRANSITION}
                  />
                }
                label={f.label}
              />
            ))}
          </Stack>
        ) : null}
      </Stack>
      <Stack alignItems="flex-end" spacing={0.25}>
        <Typography sx={{ ...MONO, fontSize: 12 }} data-testid={`${testId}-raw`}>
          {sig.raw}
        </Typography>
        {sig.label && mode === "number" ? <Chip size="small" label={sig.label} variant="outlined" /> : null}
      </Stack>
    </Box>
  );
}

/** Editor for one message's signals; loads them when opened. */
export function SignalEditor(props: { message: string }) {
  const { message } = props;
  const [views, setViews] = useState<RestbusMessageSignals[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    restbusSignals(message).then(setViews, (e: unknown) => setError(errorText(e)));
  }, [message]);
  if (views === null) {
    return error ? (
      <Typography sx={{ color: "var(--error)", fontSize: 13 }}>{error}</Typography>
    ) : null;
  }
  return (
    <Box sx={{ px: 1, pb: 1 }} data-testid={`restbus-signals-${message}`}>
      {views.map((v) => (
        <Box key={`${v.message}-${v.pdu ?? ""}`} sx={{ mt: 1 }}>
          <Typography sx={{ fontSize: 12, color: "text.secondary", mb: 0.5 }}>
            {v.pduName ? `PDU ${v.pduName} · ` : ""}
            {v.signals.length} signals
            {v.e2e ? ` · E2E ${v.e2e.profile}, Data ID ${formatDataId(v.e2e.dataId)}` : ""}
            {" · payload "}
            <Box component="span" sx={MONO} data-testid={`restbus-signals-${message}-payload`}>
              {v.payload || "—"}
            </Box>
          </Typography>
          {v.signals.map((sig) => (
            <SignalRow
              key={sig.name}
              message={message}
              pdu={v.pdu}
              sig={sig}
              onSignals={setViews}
              onError={setError}
            />
          ))}
        </Box>
      ))}
      {error ? (
        <Typography sx={{ color: "var(--error)", fontSize: 13, mt: 1 }} data-testid={`restbus-signals-${message}-error`}>
          {error}
        </Typography>
      ) : null}
    </Box>
  );
}
