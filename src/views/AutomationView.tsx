import { Box, Button, IconButton, Stack, TextField, Tooltip, Typography } from "@mui/material";
import DeleteSweepIcon from "@mui/icons-material/DeleteSweep";
import FolderOpenIcon from "@mui/icons-material/FolderOpen";
import PlayArrowIcon from "@mui/icons-material/PlayArrow";
import StopIcon from "@mui/icons-material/Stop";
import { useCallback, useEffect, useRef, useState } from "react";
import { EmptyState } from "../components/EmptyState";
import {
  AUTOMATION_DESKTOP_ONLY,
  AUTOMATION_EMPTY,
  appendLines,
  droppedText,
  scriptFailed,
  scriptStateText,
} from "../runtime/automationDisplay";
import {
  isDesktop,
  pickScriptFile,
  scriptCall,
  type ScriptDetail,
  type ScriptLine,
  type ScriptList,
  type ScriptSummary,
} from "../runtime/desktop";
import { useViewLifecycle } from "../shell/viewLifecycle";

/** How often the view reads the runner while it is shown. */
const POLL_MS = 300;

/**
 * Automation view (SRS_visual_ui.md §5.5, SRS_automation AU-032): run a
 * Python script that drives RadEAU over the automation port, see its
 * output, stop it. Everything shown comes from the engine's script runner.
 */
export function AutomationView() {
  useViewLifecycle("automation", {});
  const desktop = isDesktop();
  const [path, setPath] = useState("");
  const [scripts, setScripts] = useState<readonly ScriptSummary[]>([]);
  const [selected, setSelected] = useState<number | null>(null);
  const [lines, setLines] = useState<ScriptLine[]>([]);
  const [error, setError] = useState<string | null>(null);
  const afterRef = useRef(0);
  const consoleBodyRef = useRef<HTMLDivElement | null>(null);

  const select = useCallback((id: number) => {
    afterRef.current = 0;
    setLines([]);
    setSelected(id);
  }, []);

  // Poll the list and the selected script's new lines.
  useEffect(() => {
    if (!desktop) return;
    let live = true;
    const tick = async () => {
      try {
        const list = await scriptCall<ScriptList>("script_status");
        if (!live) return;
        setScripts(list.scripts);
        if (selected !== null) {
          const d = await scriptCall<ScriptDetail>("script_status", {
            id: selected,
            afterLine: afterRef.current,
          });
          if (!live) return;
          const newest = d.lines.at(-1);
          if (newest) {
            afterRef.current = newest.n;
            setLines((held) => appendLines(held, d.lines));
          }
        }
      } catch {
        // The selected script rolled off the runner's list; keep what is shown.
      }
    };
    void tick();
    const timer = window.setInterval(() => void tick(), POLL_MS);
    return () => {
      live = false;
      window.clearInterval(timer);
    };
  }, [desktop, selected]);

  // The console follows the tail (SRS_visual_ui.md §5.5).
  useEffect(() => {
    const el = consoleBodyRef.current;
    if (el) el.scrollTop = el.scrollHeight;
  }, [lines]);

  const run = () => {
    setError(null);
    scriptCall<ScriptSummary>("script_run", { path: path.trim() })
      .then((s) => select(s.id))
      .catch((e: unknown) => setError(e instanceof Error ? e.message : String(e)));
  };
  const stop = (id: number) => {
    scriptCall("script_stop", { id }).catch((e: unknown) =>
      setError(e instanceof Error ? e.message : String(e)),
    );
  };
  const browse = () => {
    void pickScriptFile().then((p) => {
      if (p) setPath(p);
    });
  };

  const current = scripts.find((s) => s.id === selected) ?? null;
  const dropped = current ? droppedText(current) : "";

  return (
    <Box
      sx={{
        flex: 1,
        minHeight: 0,
        display: "flex",
        gap: "16px",
        p: "16px",
        boxSizing: "border-box",
      }}
    >
      {/* Script list — fixed 300 px */}
      <Box
        data-testid="automation-script-list"
        sx={{
          width: 300,
          flexShrink: 0,
          bgcolor: "background.paper",
          border: "1px solid var(--border)",
          borderRadius: 1,
          display: "flex",
          flexDirection: "column",
          minHeight: 0,
        }}
      >
        <Stack sx={{ p: "12px", gap: "8px", borderBottom: "1px solid var(--border)" }}>
          <Stack direction="row" sx={{ gap: "4px", alignItems: "center" }}>
            <TextField
              size="small"
              label="Python script"
              placeholder="/path/to/script.py"
              value={path}
              disabled={!desktop}
              onChange={(e) => setPath(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && path.trim()) run();
              }}
              sx={{ flex: 1, "& input": { fontFamily: "var(--font-mono)", fontSize: 12 } }}
              slotProps={{ htmlInput: { "data-testid": "automation-script-path" } }}
            />
            <Tooltip title="Pick a script">
              <span>
                <IconButton
                  size="small"
                  aria-label="Pick a script"
                  disabled={!desktop}
                  onClick={browse}
                  data-testid="automation-browse-btn"
                >
                  <FolderOpenIcon fontSize="small" />
                </IconButton>
              </span>
            </Tooltip>
          </Stack>
          <Button
            size="small"
            variant="outlined"
            color="success"
            startIcon={<PlayArrowIcon />}
            disabled={!desktop || !path.trim()}
            onClick={run}
            data-testid="automation-run-btn"
          >
            Run
          </Button>
          {!desktop ? (
            <Typography sx={{ fontSize: 12, color: "text.secondary" }} data-testid="automation-desktop-only">
              {AUTOMATION_DESKTOP_ONLY}
            </Typography>
          ) : null}
          {error ? (
            <Typography sx={{ fontSize: 12, color: "var(--error)" }} data-testid="automation-run-error">
              {error}
            </Typography>
          ) : null}
        </Stack>
        <Box sx={{ flex: 1, minHeight: 0, overflowY: "auto" }}>
          {scripts.length === 0 ? (
            <Box sx={{ px: "12px" }}>
              <EmptyState text={AUTOMATION_EMPTY} testId="automation-empty" />
            </Box>
          ) : (
            [...scripts].reverse().map((s) => (
              <Stack
                key={s.id}
                direction="row"
                alignItems="center"
                onClick={() => select(s.id)}
                data-testid={`automation-script-${s.id}`}
                sx={{
                  px: "12px",
                  py: "6px",
                  gap: "8px",
                  cursor: "pointer",
                  borderBottom: "1px solid var(--border)",
                  bgcolor: s.id === selected ? "var(--fill-subtle)" : "transparent",
                }}
              >
                <Box sx={{ flex: 1, minWidth: 0 }}>
                  <Typography
                    noWrap
                    sx={{
                      fontSize: 13,
                      fontWeight: s.running ? 700 : 400,
                      color: s.running ? "var(--accent-primary)" : "text.primary",
                    }}
                  >
                    {s.name}
                  </Typography>
                  <Typography noWrap title={s.path} sx={{ fontSize: 12, color: "text.secondary" }}>
                    {s.path}
                  </Typography>
                  <Typography
                    noWrap
                    data-testid={`automation-script-state-${s.id}`}
                    sx={{
                      fontSize: 12,
                      fontFamily: "var(--font-mono)",
                      color: scriptFailed(s) ? "var(--error)" : "var(--text-tertiary)",
                    }}
                  >
                    {scriptStateText(s)} · {s.lines} line{s.lines === 1 ? "" : "s"}
                  </Typography>
                </Box>
                {s.running ? (
                  <Tooltip title="Stop (SIGTERM, then SIGKILL after 2 s)">
                    <IconButton
                      size="small"
                      aria-label={`Stop ${s.name}`}
                      disabled={s.stopping}
                      onClick={(e) => {
                        e.stopPropagation();
                        stop(s.id);
                      }}
                      data-testid="automation-stop-btn"
                      sx={{ color: "var(--error)" }}
                    >
                      <StopIcon fontSize="small" />
                    </IconButton>
                  </Tooltip>
                ) : null}
              </Stack>
            ))
          )}
        </Box>
      </Box>

      {/* Console — flexible */}
      <Box
        data-testid="automation-console"
        sx={{
          flex: 1,
          minWidth: 0,
          display: "flex",
          flexDirection: "column",
          border: "1px solid var(--border)",
          borderRadius: 1,
          overflow: "hidden",
        }}
      >
        <Stack
          direction="row"
          alignItems="center"
          sx={{
            bgcolor: "background.paper",
            borderBottom: "1px solid var(--border)",
            px: "12px",
            minHeight: 40,
            gap: "8px",
          }}
        >
          <Typography
            noWrap
            data-testid="automation-console-title"
            sx={{
              flex: 1,
              minWidth: 0,
              fontFamily: "var(--font-mono)",
              fontSize: 13,
              color: "text.secondary",
            }}
          >
            {current ? `${current.name} — ${scriptStateText(current)}` : "console"}
          </Typography>
          {dropped ? (
            <Typography
              noWrap
              data-testid="automation-console-dropped"
              sx={{ fontSize: 12, color: "var(--warning)" }}
            >
              {dropped}
            </Typography>
          ) : null}
          <Tooltip title="Clear console">
            <IconButton
              size="small"
              aria-label="Clear console"
              onClick={() => setLines([])}
              data-testid="automation-console-clear-btn"
            >
              <DeleteSweepIcon fontSize="inherit" />
            </IconButton>
          </Tooltip>
        </Stack>
        <Box
          ref={consoleBodyRef}
          data-testid="automation-console-body"
          sx={{
            flex: 1,
            minHeight: 0,
            overflowY: "auto",
            bgcolor: "var(--surface-canvas)",
            p: "16px",
            lineHeight: 1.5,
          }}
        >
          {lines.map((line) => (
            <Box key={line.n} sx={{ display: "flex", alignItems: "baseline" }}>
              <Box
                component="span"
                sx={{
                  userSelect: "none",
                  fontFamily: "var(--font-mono)",
                  fontSize: 12.5,
                  color: "var(--text-tertiary)",
                  fontVariantNumeric: "tabular-nums",
                  mr: "16px",
                  minWidth: 56,
                  textAlign: "right",
                  flexShrink: 0,
                }}
              >
                {(line.tMs / 1000).toFixed(3)}
              </Box>
              <Box
                component="span"
                sx={{
                  fontFamily: "var(--font-mono)",
                  fontSize: 14,
                  fontVariantNumeric: "tabular-nums",
                  color: line.stream === "stderr" ? "var(--error)" : "text.primary",
                  whiteSpace: "pre-wrap",
                  overflowWrap: "anywhere",
                  minWidth: 0,
                  flex: 1,
                }}
              >
                {line.text}
              </Box>
            </Box>
          ))}
        </Box>
      </Box>
    </Box>
  );
}
