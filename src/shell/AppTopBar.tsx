import {
  Box,
  Button,
  Chip,
  Dialog,
  DialogActions,
  DialogContent,
  DialogContentText,
  DialogTitle,
  IconButton,
  Switch,
  TextField,
  Tooltip,
  Typography,
} from "@mui/material";
import MenuIcon from "@mui/icons-material/Menu";
import SaveIcon from "@mui/icons-material/Save";
import SaveOutlinedIcon from "@mui/icons-material/SaveOutlined";
import RadioButtonCheckedIcon from "@mui/icons-material/RadioButtonChecked";
import PlayArrowIcon from "@mui/icons-material/PlayArrow";
import StopIcon from "@mui/icons-material/Stop";
import RemoveIcon from "@mui/icons-material/Remove";
import CropSquareIcon from "@mui/icons-material/CropSquare";
import FilterNoneIcon from "@mui/icons-material/FilterNone";
import CloseIcon from "@mui/icons-material/Close";
import { useEffect, useState } from "react";
import type { PointerEvent as ReactPointerEvent } from "react";
import {
  closeWindow,
  confirmCloseWindow,
  minimizeWindow,
  onCloseConfirm,
  onMaximizedChange,
  toggleMaximizeWindow,
  type CloseBusyWork,
} from "../runtime/desktop";
import { autosaveStore } from "../runtime/autosaveStore";
import { formatFps, frameRateMonitor, frameRateTooltip } from "../runtime/frameRate";
import { flushUiSettings } from "../runtime/uiSettings";
import { useUiSetting } from "../runtime/useUiSetting";
import { sessionTitleSetting } from "../runtime/viewSettings";
import {
  recordIndicatorColor,
  recordIndicatorTooltip,
} from "../runtime/recorderDisplay";
import { automationClientsStore } from "../runtime/automationClientsStore";
import { recordingStore } from "../runtime/recordingStore";
import { sessionStore } from "../runtime/sessionStore";
import { shallowEqual, useStoreSelector } from "../runtime/useStoreSelector";
import radeauMark from "../assets/radeau-mark.png";

/** Interactive app-bar children opt out of the window drag region (VU-008).
 * Tauri's drag script stops at the nearest `data-tauri-drag-region="false"`,
 * so a press anywhere inside a control (a switch track, a text-field border)
 * never starts a window move.
 * VU-009: controls remain usable at the configured minimum window size. */
const noDrag = {
  "data-tauri-drag-region": "false",
  onPointerDown: (e: ReactPointerEvent) => e.stopPropagation(),
};

const WINDOW_BUTTON_SX = {
  width: 24,
  height: 24,
  p: "4px",
  borderRadius: "4px",
  color: "text.secondary",
} as const;

/**
 * VU-044: the app bar never reflows when its live indicators come and go.
 * Each sits in a slot of fixed width that is always laid out, so the session
 * title, record controls, run control and window buttons stay where they are.
 */
export const AGENT_SLOT_WIDTH = 64;
export const FPS_SLOT_WIDTH = 68;

function AgentChip() {
  const { count, lastMethod } = useStoreSelector(automationClientsStore, (state) => state);
  return (
    <Box
      data-testid="appbar-agent-slot"
      sx={{ width: AGENT_SLOT_WIDTH, flexShrink: 0, display: "flex", alignItems: "center" }}
    >
      {count > 0 && (
        <Tooltip title={`${count} agent client(s) · last: ${lastMethod ?? "none"}`}>
          <Chip
            {...noDrag}
            label="Agent"
            size="small"
            color="info"
            variant="outlined"
            data-testid="appbar-agent-chip"
          />
        </Tooltip>
      )}
    </Box>
  );
}

/**
 * VU-029: renderer frame rate while a capture or replay runs. An isolated
 * leaf (VU-027): it re-renders at the readout's 2 Hz publish, the bar never.
 */
function FrameRateReadout() {
  const snap = useStoreSelector(frameRateMonitor, (s) => s);
  return (
    <Box
      data-testid="appbar-fps-slot"
      sx={{ width: FPS_SLOT_WIDTH, flexShrink: 0, display: "flex", justifyContent: "flex-end", pr: 2 }}
    >
      {snap.active && (
        <Tooltip title={<span style={{ whiteSpace: "pre-line" }}>{frameRateTooltip(snap)}</span>}>
          <Typography
            {...noDrag}
            component="span"
            data-testid="appbar-fps"
            data-long-frames={snap.longFrames}
            sx={{
              fontFamily: "var(--font-mono)",
              fontSize: 12,
              fontVariantNumeric: "tabular-nums",
              color: "text.secondary",
              textAlign: "right",
              whiteSpace: "nowrap",
            }}
          >
            {formatFps(snap.fps)}
          </Typography>
        </Tooltip>
      )}
    </Box>
  );
}

/** VU-030: copy for the close confirmation, naming what would stop. */
export function closeConfirmText(busy: CloseBusyWork): string {
  const parts: string[] = [];
  if (busy.capture) parts.push("the capture");
  if (busy.restbus) parts.push("the rest-bus");
  return `Closing RadEAU stops ${parts.join(" and ")}.`;
}

/** VU-030: the core held a close because a capture or rest-bus is running. */
function CloseConfirmDialog() {
  const [busy, setBusy] = useState<CloseBusyWork | null>(null);
  useEffect(() => onCloseConfirm(setBusy), []);
  return (
    <Dialog
      open={busy !== null}
      onClose={() => setBusy(null)}
      data-testid="close-confirm-dialog"
      {...noDrag}
    >
      <DialogTitle sx={{ fontSize: 16 }}>Close while running?</DialogTitle>
      <DialogContent>
        <DialogContentText sx={{ fontSize: 13 }}>
          {busy ? closeConfirmText(busy) : ""}
        </DialogContentText>
      </DialogContent>
      <DialogActions>
        <Button onClick={() => setBusy(null)} data-testid="close-confirm-cancel" autoFocus>
          Keep running
        </Button>
        <Button
          color="error"
          onClick={() => {
            setBusy(null);
            void flushUiSettings().finally(confirmCloseWindow);
          }}
          data-testid="close-confirm-ok"
        >
          Close
        </Button>
      </DialogActions>
    </Dialog>
  );
}

function RecordingControls(props: { disabled: boolean }) {
  const recording = useStoreSelector(
    recordingStore,
    ({ armed, active, frames, path }) => ({ armed, active, hasFrames: frames > 0, path }),
    shallowEqual,
  );
  const indicatorColor = recordIndicatorColor({ ...recording, frames: recording.hasFrames ? 1 : 0 });
  const indicatorTooltip = recordIndicatorTooltip(recording);
  const switchTooltip = props.disabled
    ? "Recording is disabled while a pcap file is the capture source"
    : recording.armed
      ? "Disarm continuous pcap recording"
      : "Arm continuous pcap recording";

  return (
    <>
      <Tooltip title={indicatorTooltip}>
        <RadioButtonCheckedIcon
          data-testid="appbar-record-indicator"
          data-color-token={recording.active && recording.hasFrames ? "error" : recording.armed ? "warning" : "text-secondary"}
          sx={{ fontSize: 16, color: indicatorColor, mx: 1 }}
        />
      </Tooltip>
      <Tooltip title={switchTooltip}>
        {/* The opt-out sits on the wrapper: MUI forwards Switch props to the
            thumb, which would leave the track draggable. */}
        <span data-tauri-drag-region="false">
          <Switch
            {...noDrag}
            size="small"
            checked={recording.armed}
            disabled={props.disabled}
            onChange={(_, checked) => { void recordingStore.arm(checked); }}
            data-testid="appbar-record-switch"
            inputProps={{ "aria-label": "Arm recording" }}
            sx={{
              mr: 1,
              "& .MuiSwitch-switchBase.Mui-checked": { color: "var(--error)" },
              "& .MuiSwitch-switchBase.Mui-checked + .MuiSwitch-track": { backgroundColor: "var(--error)" },
            }}
          />
        </span>
      </Tooltip>
    </>
  );
}

/** VU-038: the tooltip says what is true now and what a click does. */
export function autosaveTooltip(on: boolean): string {
  return on
    ? "Autosave on: every setting is saved and comes back at the next start. Click to stop saving."
    : "Autosave off: changes are not saved; the next start restores the settings last saved. Click to save again.";
}

/**
 * App bar (SRS_visual_ui.md §4.3): 48 px, surface-raised, 1 px bottom border,
 * a window drag region with the specified nine-control inventory. The run
 * control owns the capture session via sessionStore.
 */
export function AppTopBar(props: { onToggleRail: () => void }) {
  // VU-038: the toggle is saved and governs every setting write.
  const autosave = useStoreSelector(autosaveStore, (s) => s.on);
  const [sessionTitle, setSessionTitle] = useUiSetting(sessionTitleSetting);
  const [maximized, setMaximized] = useState(false);
  const { running, sourceKind } = useStoreSelector(
    sessionStore,
    ({ running, sourceKind }) => ({ running, sourceKind }),
    shallowEqual,
  );
  // Recording a replay of a pcap file is pointless — keep the switch off.
  const recordDisabled = sourceKind === "pcap";

  useEffect(() => onMaximizedChange(setMaximized), []);

  return (
    <Box
      // "deep": a press on any non-interactive descendant (title, logo, the
      // flexible spacer around the session title) moves the window. A bare
      // attribute only fires when the bar element itself is the click target,
      // which left only a few pixels of padding draggable.
      data-tauri-drag-region="deep"
      data-testid="app-bar"
      sx={{
        height: 48,
        flexShrink: 0,
        display: "flex",
        alignItems: "center",
        bgcolor: "background.paper",
        borderBottom: "1px solid var(--border)",
        px: 1,
      }}
    >
      <Tooltip title="Toggle navigation rail">
        <IconButton
          {...noDrag}
          size="small"
          aria-label="Toggle navigation rail"
          onClick={props.onToggleRail}
          data-testid="appbar-rail-toggle"
          sx={{ mr: "16px" }}
        >
          <MenuIcon fontSize="small" />
        </IconButton>
      </Tooltip>

      <Box
        component="img"
        src={radeauMark}
        alt=""
        aria-hidden
        sx={{ height: 40, width: 40, mr: "12px", pointerEvents: "none" }}
      />

      <Typography noWrap sx={{ fontSize: 20, fontWeight: 500, mr: "16px" }}>
        RadEAU
      </Typography>

      <Tooltip title={autosaveTooltip(autosave)}>
        <IconButton
          {...noDrag}
          size="small"
          aria-label={autosave ? "Disable session autosave" : "Enable session autosave"}
          aria-pressed={autosave}
          onClick={() => void autosaveStore.set(!autosave)}
          data-testid="appbar-autosave-toggle"
          sx={{ color: autosave ? "var(--accent-primary)" : "var(--text-secondary)" }}
        >
          {/* VU-023: on and off differ in shape (filled / outline), not only in colour. */}
          {autosave ? <SaveIcon fontSize="small" /> : <SaveOutlinedIcon fontSize="small" />}
        </IconButton>
      </Tooltip>

      <Box sx={{ flex: 1, display: "flex", justifyContent: "center" }}>
        <TextField
          {...noDrag}
          size="small"
          placeholder="Session title"
          value={sessionTitle}
          onChange={(e) => setSessionTitle(e.target.value)}
          inputProps={{ "aria-label": "Session title", "data-testid": "appbar-session-title" }}
          sx={{
            width: 300,
            "& .MuiOutlinedInput-root": { backgroundColor: "var(--fill-subtle)" },
            "& input::placeholder": { opacity: 0.6 },
          }}
        />
      </Box>

      <RecordingControls disabled={recordDisabled} />

      <AgentChip />

      <Button
        {...noDrag}
        variant="contained"
        size="small"
        color={running ? "error" : sourceKind === "pcap" ? "info" : "success"}
        startIcon={running ? <StopIcon /> : <PlayArrowIcon />}
        onClick={() => {
          void sessionStore.toggle();
        }}
        data-testid="appbar-run-btn"
        sx={{ mr: 2, minWidth: 88 }}
      >
        {running ? "Stop" : "Start"}
      </Button>

      <FrameRateReadout />

      <Box sx={{ display: "flex", gap: "4px" }}>
        <Tooltip title="Minimize">
          <IconButton
            {...noDrag}
            aria-label="Minimize window"
            onClick={minimizeWindow}
            data-testid="appbar-minimize-btn"
            sx={WINDOW_BUTTON_SX}
          >
            <RemoveIcon sx={{ fontSize: 16 }} />
          </IconButton>
        </Tooltip>
        <Tooltip title={maximized ? "Restore" : "Maximize"}>
          <IconButton
            {...noDrag}
            aria-label={maximized ? "Restore window" : "Maximize window"}
            onClick={toggleMaximizeWindow}
            data-testid="appbar-maximize-btn"
            sx={WINDOW_BUTTON_SX}
          >
            {maximized ? <FilterNoneIcon sx={{ fontSize: 14 }} /> : <CropSquareIcon sx={{ fontSize: 16 }} />}
          </IconButton>
        </Tooltip>
        <Tooltip title="Close">
          <IconButton
            {...noDrag}
            aria-label="Close window"
            onClick={() => void flushUiSettings().finally(closeWindow)}
            data-testid="appbar-close-btn"
            sx={{
              ...WINDOW_BUTTON_SX,
              "&:hover": { bgcolor: "var(--error)", color: "var(--text-primary)" },
            }}
          >
            <CloseIcon sx={{ fontSize: 16 }} />
          </IconButton>
        </Tooltip>
      </Box>
      <CloseConfirmDialog />
    </Box>
  );
}
