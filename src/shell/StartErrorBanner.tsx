import { Alert, Box, Button } from "@mui/material";
import { sessionStore } from "../runtime/sessionStore";
import { useStoreSelector } from "../runtime/useStoreSelector";
import { navigationStore } from "./navigationStore";

/** A remedy carries its command on the lines after the sentence. */
export function splitStartError(error: string): { reason: string; command: string } {
  const [reason = "", ...rest] = error.split("\n");
  return { reason, command: rest.join("\n").trim() };
}

/**
 * VU-045: why Start did nothing, under the app bar that holds the button, in
 * every view. Stays until dismissed or until the next Start.
 */
export function StartErrorBanner() {
  const error = useStoreSelector(sessionStore, (s) => s.lastError);
  if (!error) return null;
  const { reason, command } = splitStartError(error);
  return (
    <Alert
      severity="error"
      data-testid="start-error-banner"
      onClose={() => sessionStore.dismissError()}
      sx={{ borderRadius: 0, "& .MuiAlert-message": { flex: 1, userSelect: "text" } }}
      action={
        <>
          {command ? (
            <Button color="inherit" size="small" onClick={() => void navigator.clipboard.writeText(command)}>
              Copy command
            </Button>
          ) : null}
          <Button
            color="inherit"
            size="small"
            data-testid="start-error-settings"
            onClick={() => navigationStore.navigate("settings")}
          >
            Open Settings
          </Button>
          <Button color="inherit" size="small" onClick={() => sessionStore.dismissError()}>
            Dismiss
          </Button>
        </>
      }
    >
      <strong>Capture did not start.</strong> {reason}
      {command ? (
        <Box component="code" sx={{ display: "block", mt: 0.5, whiteSpace: "pre-wrap" }}>
          {command}
        </Box>
      ) : null}
    </Alert>
  );
}
