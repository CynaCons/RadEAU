/**
 * Simulation → Presets (SRS_restbus.md RB-024, RB-025): saved rest-bus
 * configurations, kept as files in the app's config folder. Save the
 * rest-bus as it is now (live edits and catalog-added messages included),
 * load one back, delete one, export the current rest-bus to a file, or
 * import a rest-bus JSON file from anywhere as a preset (RB-027).
 */

import {
  Alert,
  Button,
  Dialog,
  DialogActions,
  DialogContent,
  DialogTitle,
  IconButton,
  Stack,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableRow,
  TextField,
  Tooltip,
  Typography,
} from "@mui/material";
import BookmarksIcon from "@mui/icons-material/Bookmarks";
import DeleteOutlineIcon from "@mui/icons-material/DeleteOutline";
import FileDownloadIcon from "@mui/icons-material/FileDownload";
import FileUploadIcon from "@mui/icons-material/FileUpload";
import SaveIcon from "@mui/icons-material/Save";
import { useCallback, useEffect, useState } from "react";
import { EmptyState } from "../components/EmptyState";
import { RaisedPanel } from "../components/RaisedPanel";
import {
  isDesktop,
  pickRestbusFile,
  pickRestbusSavePath,
  restbusExportFile,
  restbusPresetDelete,
  restbusPresetImport,
  restbusPresetLoad,
  restbusPresets,
  restbusPresetSave,
  restbusStatus,
} from "../runtime/desktop";
import { EMPTY_RESTBUS_STATUS, type RestbusStatus } from "../runtime/restbusDisplay";
import {
  exportFileName,
  importPresetName,
  presetNameError,
  presetSummary,
  type RestbusPreset,
} from "../runtime/savedSettings";
import { useViewActive } from "../shell/viewLifecycle";

const MONO = { fontFamily: "var(--font-mono)", fontSize: 13 } as const;

function errorText(err: unknown): string {
  if (err instanceof Error) return err.message;
  return typeof err === "string" ? err : String(err);
}

/** RB-025: export the current rest-bus to a file the user picks. */
export async function exportCurrentRestbus(configName: string | null): Promise<string | null> {
  const path = await pickRestbusSavePath(exportFileName(configName));
  if (!path) return null;
  return restbusExportFile(path);
}

/**
 * RB-024: names and saves the current rest-bus as a preset. A taken name
 * turns the button into "Replace" rather than failing.
 */
export function SavePresetDialog(props: {
  open: boolean;
  defaultName: string;
  existing: readonly string[];
  onClose: () => void;
  onSaved: (p: RestbusPreset) => void;
  /** RB-027: name and add this file instead of saving the current rest-bus. */
  importPath?: string | null;
}) {
  const { open, defaultName, existing, onClose, onSaved, importPath } = props;
  const [name, setName] = useState(defaultName);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    if (open) {
      setName(defaultName);
      setError(null);
    }
  }, [open, defaultName]);
  const invalid = presetNameError(name);
  const taken = existing.some((n) => n.toLowerCase() === name.trim().toLowerCase());
  const save = () => {
    if (invalid || busy) return;
    setBusy(true);
    setError(null);
    (importPath ? restbusPresetImport(importPath, name.trim(), taken) : restbusPresetSave(name.trim(), taken))
      .then(
        (p) => {
          onSaved(p);
          onClose();
        },
        (e: unknown) => setError(errorText(e)),
      )
      .finally(() => setBusy(false));
  };
  return (
    <Dialog open={open} onClose={onClose} maxWidth="xs" fullWidth data-testid="restbus-preset-dialog">
      <DialogTitle sx={{ fontSize: 18 }}>{importPath ? "Import as preset" : "Save as preset"}</DialogTitle>
      <DialogContent>
        {importPath ? (
          <Typography
            sx={{ ...MONO, fontSize: 12, color: "text.secondary", mb: 2, wordBreak: "break-all" }}
            data-testid="restbus-preset-import-path"
          >
            {importPath}
          </Typography>
        ) : (
          <Typography sx={{ fontSize: 12, color: "text.secondary", mb: 2 }}>
            Saves the rest-bus as it is now, with its edits and added messages.
          </Typography>
        )}
        <TextField
          autoFocus
          fullWidth
          size="small"
          label="Preset name"
          value={name}
          error={name.length > 0 && invalid !== null}
          helperText={
            name.length > 0 && invalid ? invalid : taken ? "A preset with this name exists: saving replaces it" : " "
          }
          onChange={(e) => setName(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter") save();
          }}
          inputProps={{ "data-testid": "restbus-preset-name" }}
        />
        {error ? (
          <Alert severity="error" sx={{ mt: 1 }} data-testid="restbus-preset-error">
            {error}
          </Alert>
        ) : null}
      </DialogContent>
      <DialogActions>
        <Button onClick={onClose}>Cancel</Button>
        <Button
          variant="contained"
          disabled={invalid !== null || busy}
          onClick={save}
          data-testid="restbus-preset-save"
        >
          {taken ? "Replace" : importPath ? "Import" : "Save"}
        </Button>
      </DialogActions>
    </Dialog>
  );
}

export function PresetsPage() {
  if (!isDesktop()) {
    return (
      <EmptyState
        text="rest-bus presets are kept by the desktop app"
        testId="simulation-presets-desktop-only"
      />
    );
  }
  return <PresetsPanel />;
}

function PresetsPanel() {
  const active = useViewActive("simulation");
  const [presets, setPresets] = useState<RestbusPreset[]>([]);
  const [status, setStatus] = useState<RestbusStatus>(EMPTY_RESTBUS_STATUS);
  const [error, setError] = useState<string | null>(null);
  const [info, setInfo] = useState<string | null>(null);
  const [saveOpen, setSaveOpen] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState<string | null>(null);
  const [importPath, setImportPath] = useState<string | null>(null);

  const refresh = useCallback(() => {
    restbusPresets().then(setPresets, (e: unknown) => setError(errorText(e)));
    restbusStatus().then(setStatus, () => undefined);
  }, []);
  useEffect(() => {
    if (active) refresh();
  }, [active, refresh]);

  const load = (name: string) => {
    setError(null);
    setInfo(null);
    restbusPresetLoad(name).then(
      (s) => {
        setStatus(s);
        setInfo(`Loaded "${name}": ${s.messages.length} messages. Start it on the Rest-bus page.`);
      },
      (e: unknown) => setError(errorText(e)),
    );
  };
  const remove = (name: string) => {
    setConfirmDelete(null);
    restbusPresetDelete(name).then(refresh, (e: unknown) => setError(errorText(e)));
  };
  const exportNow = () => {
    setError(null);
    setInfo(null);
    exportCurrentRestbus(status.name).then(
      (path) => {
        if (path) setInfo(`Exported to ${path}`);
      },
      (e: unknown) => setError(errorText(e)),
    );
  };

  const importFile = () => {
    setError(null);
    setInfo(null);
    pickRestbusFile().then((path) => {
      if (path) {
        setImportPath(path);
        setSaveOpen(true);
      }
    }, (e: unknown) => setError(errorText(e)));
  };

  const current = status.loaded
    ? `Current: ${status.name ?? "Unnamed rest-bus"} · ${status.messages.length} messages${status.running ? " · sending" : ""}`
    : "No rest-bus is loaded: open one on the Rest-bus page, or load a preset below.";
  return (
    <Stack spacing={2} data-testid="simulation-presets">
      <RaisedPanel
        icon={<BookmarksIcon sx={{ color: "var(--accent-primary)" }} />}
        title="Rest-bus presets"
        subtitle="Saved rest-bus configurations. A preset keeps the messages, nodes, cycles, payloads and signal values; loading one replaces the current rest-bus."
        testId="restbus-presets-panel"
      >
        <Stack direction="row" spacing={1.5} alignItems="center" flexWrap="wrap" useFlexGap>
          <Button
            variant="contained"
            startIcon={<SaveIcon />}
            disabled={!status.loaded}
            onClick={() => {
              setImportPath(null);
              setSaveOpen(true);
            }}
            data-testid="restbus-presets-save-current"
          >
            Save current as preset…
          </Button>
          <Button
            variant="outlined"
            startIcon={<FileDownloadIcon />}
            disabled={!status.loaded}
            onClick={exportNow}
            data-testid="restbus-presets-export"
          >
            Export current…
          </Button>
          <Button
            variant="outlined"
            startIcon={<FileUploadIcon />}
            onClick={importFile}
            data-testid="restbus-presets-import"
          >
            Import…
          </Button>
          <Typography sx={{ fontSize: 13, color: "text.secondary" }} data-testid="restbus-presets-current">
            {current}
          </Typography>
        </Stack>
        {error ? (
          <Alert severity="error" sx={{ mt: 1.5, whiteSpace: "pre-wrap" }} data-testid="restbus-presets-error">
            {error}
          </Alert>
        ) : null}
        {info ? (
          <Alert severity="success" sx={{ mt: 1.5 }} onClose={() => setInfo(null)} data-testid="restbus-presets-info">
            {info}
          </Alert>
        ) : null}
      </RaisedPanel>
      {presets.length === 0 ? (
        <EmptyState text="no presets saved yet" testId="restbus-presets-empty" />
      ) : (
        <Table
          size="small"
          sx={{ border: "1px solid var(--border)", bgcolor: "background.paper" }}
          data-testid="restbus-presets-table"
        >
          <TableHead>
            <TableRow>
              <TableCell>Preset</TableCell>
              <TableCell>Contents</TableCell>
              <TableCell align="right" />
            </TableRow>
          </TableHead>
          <TableBody>
            {presets.map((p) => (
              <TableRow key={p.name} hover data-testid={`restbus-preset-${p.name}`}>
                <TableCell>
                  <Typography sx={{ fontSize: 14 }}>{p.name}</Typography>
                  {p.title && p.title !== p.name ? (
                    <Typography sx={{ fontSize: 12, color: "text.secondary" }}>{p.title}</Typography>
                  ) : null}
                </TableCell>
                <TableCell>
                  <Tooltip title={p.error ?? p.path}>
                    <Typography
                      sx={{ ...MONO, fontSize: 12, color: p.error ? "var(--error)" : "text.secondary" }}
                    >
                      {presetSummary(p)}
                    </Typography>
                  </Tooltip>
                </TableCell>
                <TableCell align="right" sx={{ whiteSpace: "nowrap" }}>
                  {confirmDelete === p.name ? (
                    <>
                      <Button size="small" onClick={() => setConfirmDelete(null)}>
                        Keep
                      </Button>
                      <Button
                        size="small"
                        color="error"
                        onClick={() => remove(p.name)}
                        data-testid={`restbus-preset-${p.name}-delete-confirm`}
                      >
                        Delete
                      </Button>
                    </>
                  ) : (
                    <>
                      <Button
                        size="small"
                        variant="outlined"
                        disabled={p.error !== null || status.running}
                        onClick={() => load(p.name)}
                        data-testid={`restbus-preset-${p.name}-load`}
                      >
                        Load
                      </Button>
                      <IconButton
                        size="small"
                        aria-label={`Delete preset ${p.name}`}
                        onClick={() => setConfirmDelete(p.name)}
                        data-testid={`restbus-preset-${p.name}-delete`}
                      >
                        <DeleteOutlineIcon fontSize="small" />
                      </IconButton>
                    </>
                  )}
                </TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      )}
      <SavePresetDialog
        open={saveOpen}
        defaultName={importPath ? importPresetName(importPath) : (status.name ?? "")}
        existing={presets.map((p) => p.name)}
        importPath={importPath}
        onClose={() => {
          setSaveOpen(false);
          setImportPath(null);
        }}
        onSaved={(p) => {
          setInfo(importPath ? `Imported "${p.name}" from ${importPath}.` : `Saved "${p.name}".`);
          refresh();
        }}
      />
    </Stack>
  );
}
