/**
 * Settings › Saved settings (SRS_visual_ui §4.3a, VU-041): whether autosave
 * is on, where the file is, when it was last written, and Reset to defaults
 * behind a confirmation.
 */

import {
  Alert,
  Button,
  Chip,
  Dialog,
  DialogActions,
  DialogContent,
  DialogContentText,
  DialogTitle,
  Stack,
  Typography,
} from "@mui/material";
import SaveIcon from "@mui/icons-material/Save";
import { useEffect, useState } from "react";

import { RaisedPanel } from "../components/RaisedPanel";
import { autosaveStore } from "../runtime/autosaveStore";
import { isDesktop } from "../runtime/desktop";
import { shallowEqual, useStoreSelector } from "../runtime/useStoreSelector";

const REFRESH_MS = 2_000;

/** "10 Dec 2026, 05:14:07" in the user's locale. */
export function savedAtText(ms: number | null, locale?: string): string {
  if (ms === null) return "not saved yet";
  return new Date(ms).toLocaleString(locale, {
    day: "numeric",
    month: "short",
    year: "numeric",
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
  });
}

export function SavedSettingsPanel({ active }: { active: boolean }) {
  const s = useStoreSelector(autosaveStore, (v) => v, shallowEqual, active);
  const [confirm, setConfirm] = useState(false);
  const desktop = isDesktop();

  useEffect(() => {
    if (!active || !desktop) return;
    void autosaveStore.refresh();
    const t = window.setInterval(() => void autosaveStore.refresh(), REFRESH_MS);
    return () => window.clearInterval(t);
  }, [active, desktop]);

  return (
    <RaisedPanel
      icon={<SaveIcon sx={{ color: "var(--accent-primary)" }} />}
      title="Saved settings"
      subtitle="Every setting you choose is kept in one file and comes back at the next start. The save button in the top bar turns this on and off."
      testId="settings-saved-panel"
    >
      <Stack spacing={1.5}>
        <Stack direction="row" spacing={1} alignItems="center">
          <Chip
            size="small"
            variant="outlined"
            label={s.on ? "Autosave on" : "Autosave off"}
            data-testid="settings-saved-autosave"
            sx={{ color: s.on ? "var(--accent-primary)" : "text.secondary" }}
          />
          <Typography sx={{ fontSize: 12, color: "text.secondary" }} data-testid="settings-saved-at">
            {s.on ? "Last saved " : "Changes are not being saved. Last saved "}
            {savedAtText(s.savedAtMs)}
          </Typography>
        </Stack>
        <Typography
          sx={{ fontFamily: "var(--font-mono)", fontSize: 12.5, wordBreak: "break-all" }}
          data-testid="settings-saved-dir"
        >
          {s.dir ? `${s.dir}/settings.json` : "Browser mode: kept in this browser only"}
        </Typography>
        {s.error ? (
          <Alert severity="error" data-testid="settings-saved-error">
            {s.error}
          </Alert>
        ) : null}
        <Stack direction="row">
          <Button
            size="small"
            variant="outlined"
            color="error"
            disabled={!desktop}
            onClick={() => setConfirm(true)}
            data-testid="settings-saved-reset"
          >
            Reset to defaults
          </Button>
        </Stack>
      </Stack>
      <Dialog open={confirm} onClose={() => setConfirm(false)} data-testid="settings-reset-dialog">
        <DialogTitle>Reset every setting?</DialogTitle>
        <DialogContent>
          <DialogContentText>
            RadEAU forgets every saved setting: capture source, rest-bus, network description, diagnostic database,
            plotted signals, widths and view choices. The view choices go back to their defaults now; what is loaded
            stays loaded until you close RadEAU. Rest-bus presets are kept.
          </DialogContentText>
        </DialogContent>
        <DialogActions>
          <Button onClick={() => setConfirm(false)} data-testid="settings-reset-cancel">
            Cancel
          </Button>
          <Button
            color="error"
            onClick={() => {
              setConfirm(false);
              void autosaveStore.reset();
            }}
            data-testid="settings-reset-confirm"
          >
            Reset
          </Button>
        </DialogActions>
      </Dialog>
    </RaisedPanel>
  );
}
