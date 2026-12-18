/**
 * SC-011..SC-013: the subscription-set bar of Protocols › SOME/IP-SD ›
 * Subscriptions. A set is a saved copy of the list (JSON file, without the
 * local address); Load copies one into the working list, Save as… stores the
 * working list, Import… / Export… move files, and one set can be the
 * default, loaded into the working list at each start.
 */

import {
  Button,
  Dialog,
  DialogActions,
  DialogContent,
  DialogTitle,
  IconButton,
  MenuItem,
  Stack,
  TextField,
  Tooltip,
  Typography,
} from "@mui/material";
import DeleteOutlineIcon from "@mui/icons-material/DeleteOutline";
import FileDownloadIcon from "@mui/icons-material/FileDownload";
import FileUploadIcon from "@mui/icons-material/FileUpload";
import SaveIcon from "@mui/icons-material/Save";
import StarIcon from "@mui/icons-material/Star";
import StarBorderIcon from "@mui/icons-material/StarBorder";
import { useEffect, useState } from "react";
import { pickSdSetFile, pickSdSetSavePath, type SdClientPreset } from "../runtime/desktop";
import { importPresetName, presetNameError } from "../runtime/savedSettings";
import { presetSummary, sdClientStore } from "../runtime/sdClientStore";

const NONE = "";

/** Names a set: Save as… (the working list) or Import… (a file). */
function NameDialog(props: {
  open: boolean;
  importPath: string | null;
  defaultName: string;
  existing: readonly string[];
  onClose: () => void;
  onSaved: (name: string) => void;
}) {
  const { open, importPath, defaultName, existing, onClose, onSaved } = props;
  const [name, setName] = useState(defaultName);
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    if (open) setName(defaultName);
  }, [open, defaultName]);
  const invalid = presetNameError(name);
  const taken = existing.some((n) => n.toLowerCase() === name.trim().toLowerCase());
  const save = () => {
    if (invalid || busy) return;
    setBusy(true);
    const n = name.trim();
    void (importPath ? sdClientStore.presetImport(importPath, n, taken) : sdClientStore.presetSave(n, taken))
      .then((ok) => {
        if (ok) onSaved(n);
        onClose();
      })
      .finally(() => setBusy(false));
  };
  return (
    <Dialog open={open} onClose={onClose} maxWidth="xs" fullWidth data-testid="sd-set-dialog">
      <DialogTitle sx={{ fontSize: 18 }}>{importPath ? "Import subscription set" : "Save subscription set"}</DialogTitle>
      <DialogContent>
        <Typography sx={{ fontSize: 12, color: "text.secondary", mb: 2, wordBreak: "break-all" }}>
          {importPath ?? "Saves the list as it is now. The local address is not part of a set."}
        </Typography>
        <TextField
          autoFocus
          fullWidth
          size="small"
          label="Set name"
          value={name}
          error={name.length > 0 && invalid !== null}
          helperText={name.length > 0 && invalid ? invalid : taken ? "A set with this name exists: saving replaces it" : " "}
          onChange={(e) => setName(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter") save();
          }}
          slotProps={{ htmlInput: { "data-testid": "sd-set-name" } }}
        />
      </DialogContent>
      <DialogActions>
        <Button onClick={onClose}>Cancel</Button>
        <Button variant="contained" disabled={invalid !== null || busy} onClick={save} data-testid="sd-set-save">
          {taken ? "Replace" : importPath ? "Import" : "Save"}
        </Button>
      </DialogActions>
    </Dialog>
  );
}

export function SdClientSets(props: {
  readonly presets: readonly SdClientPreset[];
  readonly defaultPreset: string | null;
  /** Running, busy or not on the desktop: no loading. */
  readonly locked: boolean;
  /** The working list is saved in the core (Save as… stores that). */
  readonly saved: boolean;
}) {
  const { presets, defaultPreset, locked, saved } = props;
  const [selected, setSelected] = useState<string>(NONE);
  const [dialog, setDialog] = useState<{ importPath: string | null } | null>(null);
  const [confirmDelete, setConfirmDelete] = useState(false);
  // The default is the set shown at first; a deleted set is no longer shown.
  useEffect(() => {
    setSelected((cur) => {
      if (cur && presets.some((p) => p.name === cur)) return cur;
      return defaultPreset && presets.some((p) => p.name === defaultPreset) ? defaultPreset : NONE;
    });
  }, [presets, defaultPreset]);
  useEffect(() => setConfirmDelete(false), [selected]);
  const chosen = presets.find((p) => p.name === selected) ?? null;
  const isDefault = chosen !== null && chosen.name === defaultPreset;

  const importFile = () => {
    void pickSdSetFile().then((path) => {
      if (path) setDialog({ importPath: path });
    });
  };
  const exportFile = () => {
    void pickSdSetSavePath(`${selected || "sd-subscriptions"}.json`).then((path) => {
      if (path) void sdClientStore.exportList(path);
    });
  };

  return (
    <Stack direction="row" spacing={1} alignItems="center" flexWrap="wrap" useFlexGap data-testid="sd-sets">
      <TextField
        select
        size="small"
        label="Subscription set"
        value={selected}
        onChange={(e) => setSelected(e.target.value)}
        sx={{ width: 240, "& .MuiSelect-select": { fontSize: 13 } }}
        slotProps={{ htmlInput: { "data-testid": "sd-set-select" } }}
        disabled={presets.length === 0}
        helperText={chosen ? presetSummary(chosen) : presets.length === 0 ? "No set saved yet" : " "}
        error={chosen?.error != null}
      >
        <MenuItem value={NONE} sx={{ fontSize: 13, color: "text.secondary" }}>
          Choose a set
        </MenuItem>
        {presets.map((p) => (
          <MenuItem key={p.name} value={p.name} sx={{ fontSize: 13 }} data-testid={`sd-set-option-${p.name}`}>
            {p.name}
            {p.name === defaultPreset ? " (default)" : ""}
          </MenuItem>
        ))}
      </TextField>
      <Tooltip title={locked ? "Stop the client to load a set" : "Replace the list with this set (the local address stays)"}>
        <span>
          <Button
            size="small"
            variant="outlined"
            disabled={locked || !chosen || chosen.error !== null}
            onClick={() => chosen && void sdClientStore.presetLoad(chosen.name)}
            data-testid="sd-set-load"
            sx={{ mb: "20px" }}
          >
            Load
          </Button>
        </span>
      </Tooltip>
      <Tooltip title={isDefault ? "Loaded at each start. Click to stop that." : "Load this set at each start of RadEAU"}>
        <span>
          <IconButton
            size="small"
            disabled={!chosen}
            aria-label={isDefault ? "Default set: loaded at start" : "Make this the default set"}
            aria-pressed={isDefault}
            onClick={() => chosen && void sdClientStore.setOptions({ defaultPreset: isDefault ? null : chosen.name })}
            data-testid="sd-set-default"
            sx={{ mb: "20px", color: isDefault ? "var(--warning)" : undefined }}
          >
            {isDefault ? <StarIcon fontSize="small" /> : <StarBorderIcon fontSize="small" />}
          </IconButton>
        </span>
      </Tooltip>
      {confirmDelete && chosen ? (
        <>
          <Button size="small" onClick={() => setConfirmDelete(false)} sx={{ mb: "20px" }}>
            Keep
          </Button>
          <Button
            size="small"
            color="error"
            onClick={() => {
              setConfirmDelete(false);
              void sdClientStore.presetDelete(chosen.name);
            }}
            data-testid="sd-set-delete-confirm"
            sx={{ mb: "20px" }}
          >
            Delete "{chosen.name}"
          </Button>
        </>
      ) : (
        <Tooltip title="Delete this set">
          <span>
            <IconButton
              size="small"
              disabled={!chosen}
              aria-label="Delete this set"
              onClick={() => setConfirmDelete(true)}
              data-testid="sd-set-delete"
              sx={{ mb: "20px" }}
            >
              <DeleteOutlineIcon fontSize="small" />
            </IconButton>
          </span>
        </Tooltip>
      )}
      <Tooltip title={saved ? "Save the list as a named set" : "Waiting for the list to be saved"}>
        <span>
          <Button
            size="small"
            variant="outlined"
            startIcon={<SaveIcon />}
            disabled={!saved}
            onClick={() => setDialog({ importPath: null })}
            data-testid="sd-set-save-as"
            sx={{ mb: "20px" }}
          >
            Save as…
          </Button>
        </span>
      </Tooltip>
      <Button
        size="small"
        variant="outlined"
        startIcon={<FileUploadIcon />}
        onClick={importFile}
        data-testid="sd-set-import"
        sx={{ mb: "20px" }}
      >
        Import…
      </Button>
      <Tooltip title={saved ? "Write the list to a file" : "Waiting for the list to be saved"}>
        <span>
          <Button
            size="small"
            variant="outlined"
            startIcon={<FileDownloadIcon />}
            disabled={!saved}
            onClick={exportFile}
            data-testid="sd-set-export"
            sx={{ mb: "20px" }}
          >
            Export…
          </Button>
        </span>
      </Tooltip>
      <NameDialog
        open={dialog !== null}
        importPath={dialog?.importPath ?? null}
        defaultName={dialog?.importPath ? importPresetName(dialog.importPath) : selected}
        existing={presets.map((p) => p.name)}
        onClose={() => setDialog(null)}
        onSaved={(n) => setSelected(n)}
      />
    </Stack>
  );
}
