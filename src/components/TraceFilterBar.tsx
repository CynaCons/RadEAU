/**
 * TR-027 / TR-028: the display filter bar above the Trace. An expression is
 * checked as it is typed (filterExpr.ts); Enter or Apply applies it only when
 * it parses, so a bad one shows its error in place, with the position
 * marked, while the previous filter keeps applying. Applied expressions go to
 * the history (last 20) and can be saved under a name; both are `ui`
 * settings (traceSettings.ts).
 */

import { Box, Button, IconButton, InputBase, Menu, MenuItem, TextField, Tooltip, Typography } from "@mui/material";
import type { SxProps } from "@mui/material";
import BookmarkBorderIcon from "@mui/icons-material/BookmarkBorder";
import CloseIcon from "@mui/icons-material/Close";
import DeleteOutlineIcon from "@mui/icons-material/DeleteOutline";
import HistoryIcon from "@mui/icons-material/History";
import { memo, useEffect, useMemo, useState, type KeyboardEvent } from "react";
import { formatFilterError, parseFilterExpr } from "../runtime/filterExpr";
import { useUiSetting } from "../runtime/useUiSetting";
import {
  deleteNamedFilter,
  MAX_EXPR_CHARS,
  pushFilterHistory,
  saveNamedFilter,
  traceFilterHistorySetting,
  traceSavedFiltersSetting,
} from "../runtime/traceSettings";

const BAR_SX: SxProps = {
  flexShrink: 0,
  borderBottom: "1px solid var(--border)",
  backgroundColor: "var(--surface-raised)",
  px: 2,
  py: "6px",
};

const INPUT_ROW_SX: SxProps = { display: "flex", alignItems: "center", gap: 0.5 };

const MONO = "var(--font-mono)";

export interface TraceFilterBarProps {
  /** The applied expression, or null. */
  applied: string | null;
  /** Applies a valid expression (null clears). */
  onApply: (expr: string | null) => void;
}

export type DraftState = "empty" | "applied" | "valid" | "invalid";

/** The bar's state for a draft against the applied expression. */
export function draftState(draft: string, applied: string | null, valid: boolean): DraftState {
  if (draft.trim() === "") return "empty";
  if (!valid) return "invalid";
  return draft.trim() === (applied ?? "").trim() ? "applied" : "valid";
}

function TraceFilterBarImpl({ applied, onApply }: TraceFilterBarProps) {
  const [draft, setDraft] = useState(applied ?? "");
  const [history, setHistory] = useUiSetting(traceFilterHistorySetting);
  const [saved, setSaved] = useUiSetting(traceSavedFiltersSetting);
  const [historyAnchor, setHistoryAnchor] = useState<HTMLElement | null>(null);
  const [savedAnchor, setSavedAnchor] = useState<HTMLElement | null>(null);
  const [saveName, setSaveName] = useState("");

  // A filter applied elsewhere (cleared by a jump, restored at start) shows here.
  useEffect(() => {
    setDraft(applied ?? "");
  }, [applied]);

  const parsed = useMemo(() => (draft.trim() === "" ? null : parseFilterExpr(draft)), [draft]);
  const error = parsed !== null && !parsed.ok ? parsed.error : null;
  const state = draftState(draft, applied, parsed === null || parsed.ok);

  const apply = (text: string = draft): void => {
    const t = text.trim();
    if (t === "") {
      onApply(null);
      return;
    }
    const p = parseFilterExpr(t);
    if (!p.ok) return; // TR-027: the previous filter keeps applying.
    onApply(t);
    setHistory(pushFilterHistory(history, t));
  };

  const onKeyDown = (e: KeyboardEvent<HTMLInputElement>): void => {
    if (e.key === "Enter") {
      e.preventDefault();
      apply();
    } else if (e.key === "Escape") {
      e.preventDefault();
      setDraft(applied ?? "");
    }
  };

  const pick = (expr: string): void => {
    setDraft(expr);
    setHistoryAnchor(null);
    setSavedAnchor(null);
    apply(expr);
  };

  const borderColor =
    state === "invalid" ? "var(--error)" : state === "applied" ? "var(--success)" : state === "valid" ? "var(--accent-primary)" : "var(--border)";
  const stateLabel =
    state === "invalid"
      ? "Invalid expression"
      : state === "applied"
        ? "Applied"
        : state === "valid"
          ? "Press Enter to apply"
          : applied !== null
            ? "Press Enter to clear the expression"
            : "";

  return (
    <Box sx={BAR_SX} data-testid="trace-filter-bar">
      <Box sx={INPUT_ROW_SX}>
        <Box
          sx={{
            flex: 1,
            minWidth: 0,
            display: "flex",
            alignItems: "center",
            border: "1px solid",
            borderColor,
            borderRadius: "4px",
            backgroundColor: "var(--surface-canvas)",
            px: 1,
            height: 28,
          }}
          data-state={state}
          data-testid="trace-filter-expr-box"
        >
          <InputBase
            value={draft}
            onChange={(e) => setDraft(e.target.value.slice(0, MAX_EXPR_CHARS))}
            onKeyDown={onKeyDown}
            placeholder="Display filter, e.g. someip.service == 0x1234 && dir == rx"
            spellCheck={false}
            inputProps={{
              "aria-label": "Display filter expression",
              "aria-invalid": state === "invalid",
              "data-testid": "trace-filter-expr-input",
            }}
            sx={{ flex: 1, fontFamily: MONO, fontSize: 13, "& input": { p: 0 } }}
          />
          {stateLabel ? (
            <Typography
              sx={{ fontSize: 11, color: state === "invalid" ? "var(--error)" : "text.secondary", ml: 1, flexShrink: 0 }}
              data-testid="trace-filter-expr-state"
            >
              {stateLabel}
            </Typography>
          ) : null}
          {draft !== "" || applied !== null ? (
            <Tooltip title="Clear the expression">
              <IconButton
                size="small"
                aria-label="Clear the expression"
                onClick={() => {
                  setDraft("");
                  onApply(null);
                }}
                data-testid="trace-filter-expr-clear"
                sx={{ p: "2px", ml: 0.5, color: "text.secondary" }}
              >
                <CloseIcon sx={{ fontSize: 16 }} />
              </IconButton>
            </Tooltip>
          ) : null}
        </Box>
        <Button
          size="small"
          variant="outlined"
          disabled={state === "invalid" || state === "applied" || (state === "empty" && applied === null)}
          onClick={() => apply()}
          data-testid="trace-filter-expr-apply"
          sx={{ height: 28, minWidth: 0, px: 1.5, fontSize: 12 }}
        >
          Apply
        </Button>
        <Tooltip title="Recent expressions">
          <span>
            <IconButton
              size="small"
              aria-label="Recent expressions"
              disabled={history.length === 0}
              onClick={(e) => setHistoryAnchor(e.currentTarget)}
              data-testid="trace-filter-expr-history-btn"
              sx={{ color: "text.secondary" }}
            >
              <HistoryIcon fontSize="small" />
            </IconButton>
          </span>
        </Tooltip>
        <Tooltip title="Saved filters">
          <IconButton
            size="small"
            aria-label="Saved filters"
            onClick={(e) => setSavedAnchor(e.currentTarget)}
            data-testid="trace-filter-expr-saved-btn"
            sx={{ color: "text.secondary" }}
          >
            <BookmarkBorderIcon fontSize="small" />
          </IconButton>
        </Tooltip>
      </Box>
      {error ? (
        <Box sx={{ mt: "4px", display: "flex", alignItems: "baseline", gap: 1.5, minWidth: 0 }} data-testid="trace-filter-expr-error">
          <Typography component="span" sx={{ fontFamily: MONO, fontSize: 12, whiteSpace: "pre", overflow: "hidden", textOverflow: "ellipsis", minWidth: 0 }}>
            {Array.from(draft).slice(0, error.pos).join("")}
            <Box
              component="span"
              data-testid="trace-filter-expr-error-mark"
              sx={{ color: "var(--error)", borderBottom: "2px solid var(--error)", px: "1px" }}
            >
              {Array.from(draft)[error.pos] ?? " "}
            </Box>
            {Array.from(draft).slice(error.pos + 1).join("")}
          </Typography>
          <Typography component="span" sx={{ fontSize: 12, color: "var(--error)", flexShrink: 0 }} data-testid="trace-filter-expr-error-text">
            {formatFilterError(error)}
            {applied !== null ? " · the previous filter still applies" : ""}
          </Typography>
        </Box>
      ) : null}
      <Menu anchorEl={historyAnchor} open={historyAnchor !== null} onClose={() => setHistoryAnchor(null)}>
        {history.map((h, i) => (
          <MenuItem key={h} onClick={() => pick(h)} data-testid={`trace-filter-expr-history-${i}`} sx={{ fontFamily: MONO, fontSize: 12, maxWidth: 560 }}>
            <Typography noWrap sx={{ fontFamily: MONO, fontSize: 12 }}>
              {h}
            </Typography>
          </MenuItem>
        ))}
      </Menu>
      <Menu anchorEl={savedAnchor} open={savedAnchor !== null} onClose={() => setSavedAnchor(null)}>
        {saved.map((s, i) => (
          <MenuItem key={s.name} onClick={() => pick(s.expr)} data-testid={`trace-filter-expr-saved-${i}`} sx={{ gap: 1.5, maxWidth: 560 }}>
            <Typography sx={{ fontSize: 13, flexShrink: 0 }}>{s.name}</Typography>
            <Typography noWrap sx={{ fontFamily: MONO, fontSize: 12, color: "text.secondary", flex: 1 }}>
              {s.expr}
            </Typography>
            <IconButton
              size="small"
              aria-label={`Delete ${s.name}`}
              onClick={(e) => {
                e.stopPropagation();
                setSaved(deleteNamedFilter(saved, s.name));
              }}
              sx={{ p: "2px", color: "text.secondary" }}
            >
              <DeleteOutlineIcon sx={{ fontSize: 16 }} />
            </IconButton>
          </MenuItem>
        ))}
        <Box
          sx={{ display: "flex", gap: 1, px: 2, py: 1, alignItems: "center" }}
          onKeyDown={(e) => e.stopPropagation()}
        >
          <TextField
            size="small"
            placeholder="Name"
            value={saveName}
            onChange={(e) => setSaveName(e.target.value)}
            inputProps={{ "aria-label": "Saved filter name", "data-testid": "trace-filter-expr-save-name" }}
            sx={{ width: 180, "& input": { fontSize: 13 } }}
          />
          <Button
            size="small"
            variant="outlined"
            disabled={saveName.trim() === "" || applied === null}
            onClick={() => {
              if (applied === null) return;
              setSaved(saveNamedFilter(saved, saveName, applied));
              setSaveName("");
            }}
            data-testid="trace-filter-expr-save"
          >
            Save applied
          </Button>
        </Box>
      </Menu>
    </Box>
  );
}

export const TraceFilterBar = memo(TraceFilterBarImpl);
