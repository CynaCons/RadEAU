import { Box, Chip, Typography } from "@mui/material";
import FileDownloadOutlinedIcon from "@mui/icons-material/FileDownloadOutlined";
import { useEffect, useRef, useState } from "react";
import { onNativeFileDrag } from "../runtime/desktop";
import {
  dragHasFiles,
  openDroppedFiles,
  openDroppedPaths,
  type DropOutcome,
} from "../runtime/fileDrop";

const RESULT_MS = 6000;

/**
 * DM-004: the whole window takes dropped files, as HTML5 drops (Windows) or
 * native drops (Linux, see fileDrop.ts). While files are dragged over it an
 * overlay names what each kind does; after the drop a chip says what opened
 * (or why not). Drags inside the app (signals) carry no files and are left
 * alone.
 */
export function FileDropLayer() {
  const [over, setOver] = useState(false);
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<DropOutcome | null>(null);
  const depth = useRef(0);

  useEffect(() => {
    const enter = (e: DragEvent) => {
      if (!dragHasFiles(e.dataTransfer?.types)) return;
      e.preventDefault();
      depth.current += 1;
      setOver(true);
    };
    const overEv = (e: DragEvent) => {
      if (!dragHasFiles(e.dataTransfer?.types)) return;
      e.preventDefault();
      if (e.dataTransfer) e.dataTransfer.dropEffect = "copy";
    };
    const leave = (e: DragEvent) => {
      if (!dragHasFiles(e.dataTransfer?.types)) return;
      depth.current = Math.max(0, depth.current - 1);
      if (depth.current === 0) setOver(false);
    };
    const drop = (e: DragEvent) => {
      if (!dragHasFiles(e.dataTransfer?.types)) return;
      e.preventDefault();
      depth.current = 0;
      setOver(false);
      const files = Array.from(e.dataTransfer?.files ?? []);
      if (files.length > 0) run(openDroppedFiles(files));
    };
    const run = (work: Promise<DropOutcome>) => {
      setBusy(true);
      setResult(null);
      void work.then((outcome) => {
        setBusy(false);
        setResult(outcome);
      });
    };
    // Linux: the native handler takes file drags and gives their paths.
    const stopNative = onNativeFileDrag((ev) => {
      if (ev.type === "enter") setOver(ev.paths.length > 0);
      else if (ev.type === "leave") setOver(false);
      else if (ev.type === "drop") {
        setOver(false);
        if (ev.paths.length > 0) run(openDroppedPaths(ev.paths));
      }
    });
    window.addEventListener("dragenter", enter);
    window.addEventListener("dragover", overEv);
    window.addEventListener("dragleave", leave);
    window.addEventListener("drop", drop);
    return () => {
      window.removeEventListener("dragenter", enter);
      window.removeEventListener("dragover", overEv);
      window.removeEventListener("dragleave", leave);
      window.removeEventListener("drop", drop);
      stopNative();
    };
  }, []);

  useEffect(() => {
    if (!result) return;
    const t = setTimeout(() => setResult(null), RESULT_MS);
    return () => clearTimeout(t);
  }, [result]);

  return (
    <>
      {over ? (
        <Box
          data-testid="file-drop-overlay"
          sx={{
            position: "fixed",
            inset: 12,
            zIndex: 2000,
            pointerEvents: "none",
            border: "2px dashed var(--accent-primary)",
            borderRadius: 2,
            display: "flex",
            alignItems: "center",
            justifyContent: "center",
          }}
        >
          <Box
            sx={{
              position: "absolute",
              inset: 0,
              borderRadius: 2,
              backgroundColor: "var(--surface-canvas)",
              opacity: 0.85,
            }}
          />
          <Box sx={{ textAlign: "center", position: "relative" }}>
            <FileDownloadOutlinedIcon sx={{ fontSize: 48, color: "var(--accent-primary)" }} />
            <Typography sx={{ fontSize: 18, color: "var(--text-primary)", mt: 1 }}>
              Drop to open
            </Typography>
            <Typography sx={{ fontSize: 14, color: "var(--text-secondary)", mt: 0.5 }}>
              .pcap / .pcapng / .asc / .blf / .log: the capture opens in the Trace · .arxml: the network description · .dbc: a CAN database
            </Typography>
          </Box>
        </Box>
      ) : null}
      {busy || result ? (
        <Chip
          data-testid="file-drop-result"
          role="status"
          label={busy ? "Opening dropped file…" : result?.message}
          variant="outlined"
          onDelete={busy ? undefined : () => setResult(null)}
          sx={{
            position: "fixed",
            bottom: 16,
            left: "50%",
            transform: "translateX(-50%)",
            zIndex: 2000,
            maxWidth: 640,
            backgroundColor: "var(--surface-raised-2)",
            color: result && !result.ok ? "var(--error)" : "var(--text-primary)",
            borderColor: result && !result.ok ? "var(--error)" : "var(--border)",
          }}
        />
      ) : null}
    </>
  );
}
