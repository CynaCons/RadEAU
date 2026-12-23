import { Box, Button, CircularProgress, Stack, Typography } from "@mui/material";
import PlayCircleOutlineIcon from "@mui/icons-material/PlayCircleOutline";
import FileOpenOutlinedIcon from "@mui/icons-material/FileOpenOutlined";
import { demoStore } from "../runtime/demo";
import { catalogStore } from "../runtime/catalogStore";
import { pickPcapFile } from "../runtime/desktop";
import { replayStore } from "../runtime/replayStore";
import { sessionStore } from "../runtime/sessionStore";
import { useStoreSelector } from "../runtime/useStoreSelector";

/**
 * DM-003 / DM-005: what an empty, stopped Trace shows. The one-click demo is
 * the first thing a new user meets, and the drop target says which files the
 * window opens. An exception to the one-line empty state (SRS_visual_ui §7.3),
 * because this is the app's first screen.
 */
export function WelcomePanel() {
  const demo = useStoreSelector(demoStore, (s) => s);
  const starting = demo.phase === "starting";

  const openCapture = async () => {
    const path = await pickPcapFile();
    if (path === null) return;
    if (sessionStore.getSnapshot().running) await sessionStore.stop();
    await replayStore.open(path).catch(() => undefined);
  };

  return (
    <Box
      data-testid="welcome-panel"
      sx={{
        height: "100%",
        display: "flex",
        alignItems: "center",
        justifyContent: "center",
        p: 3,
        overflow: "auto",
      }}
    >
      <Stack spacing={3} sx={{ maxWidth: 560, width: "100%" }}>
        <Box>
          <Typography sx={{ fontSize: 20, fontWeight: 500, color: "var(--text-primary)" }}>
            Automotive Ethernet and CAN, decoded and plotted
          </Typography>
          <Typography sx={{ fontSize: 14, color: "var(--text-secondary)", mt: 0.5 }}>
            See a running sensor-fusion network first, or open your own files.
          </Typography>
        </Box>

        <Stack direction="row" spacing={2} alignItems="center">
          <Button
            variant="contained"
            size="large"
            disabled={!demo.available || starting}
            onClick={() => void demoStore.start()}
            startIcon={
              starting ? <CircularProgress size={18} color="inherit" /> : <PlayCircleOutlineIcon />
            }
            data-testid="welcome-try-demo"
            sx={{ px: 3, py: 1.25, fontSize: 16, whiteSpace: "nowrap" }}
          >
            {starting ? "Starting demo…" : "Try demo"}
          </Button>
          <Typography sx={{ fontSize: 13, color: "var(--text-secondary)" }}>
            {demo.available
              ? "Starts the built-in ECU simulator, loads its ARXML and plots live SOME/IP and CAN signals. No setup, no terminal."
              : "The demo runs in the desktop app."}
          </Typography>
        </Stack>
        {demo.phase === "error" && demo.error ? (
          <Typography
            role="alert"
            data-testid="welcome-demo-error"
            sx={{ fontSize: 13, color: "var(--error)" }}
          >
            The demo could not start: {demo.error}
          </Typography>
        ) : null}

        <Box
          data-testid="welcome-drop-zone"
          sx={{
            border: "1.5px dashed var(--border-hairline-hover)",
            borderRadius: 2,
            px: 3,
            py: 2.5,
            backgroundColor: "var(--fill-subtle)",
          }}
        >
          <Stack direction="row" spacing={2} alignItems="center">
            <FileOpenOutlinedIcon sx={{ fontSize: 32, color: "var(--text-secondary)" }} />
            <Box sx={{ flex: 1, minWidth: 0 }}>
              <Typography sx={{ fontSize: 14, color: "var(--text-primary)" }}>
                Drop files anywhere on this window
              </Typography>
              <Typography sx={{ fontSize: 13, color: "var(--text-secondary)" }}>
                <Box component="span" sx={{ fontFamily: "var(--font-mono)" }}>
                  .pcap .pcapng .asc .blf .log
                </Box>{" "}
                opens a capture or CAN log in the Trace ·{" "}
                <Box component="span" sx={{ fontFamily: "var(--font-mono)" }}>
                  .arxml
                </Box>{" "}
                becomes the network description ·{" "}
                <Box component="span" sx={{ fontFamily: "var(--font-mono)" }}>
                  .dbc
                </Box>{" "}
                adds a CAN database
              </Typography>
            </Box>
          </Stack>
          <Stack direction="row" spacing={1} sx={{ mt: 1.5, ml: 6 }}>
            <Button
              size="small"
              variant="outlined"
              disabled={!demo.available}
              onClick={() => void openCapture()}
              data-testid="welcome-open-capture"
            >
              Open capture…
            </Button>
            <Button
              size="small"
              variant="outlined"
              disabled={!demo.available}
              onClick={() => void catalogStore.importArxml()}
              data-testid="welcome-import-arxml"
            >
              Import ARXML or DBC…
            </Button>
          </Stack>
        </Box>

        <Typography sx={{ fontSize: 13, color: "var(--text-tertiary)" }}>
          On a real network: pick an interface in Settings › Interface and press Start.
        </Typography>
      </Stack>
    </Box>
  );
}
