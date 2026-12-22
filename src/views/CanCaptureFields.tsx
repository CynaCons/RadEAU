/**
 * CN-043, CN-044, CN-061: the channels of a "CAN bus" capture. RadEAU lists
 * the SocketCAN interfaces, shows their settings and never changes them.
 */

import RefreshIcon from "@mui/icons-material/Refresh";
import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Checkbox from "@mui/material/Checkbox";
import Chip from "@mui/material/Chip";
import FormControlLabel from "@mui/material/FormControlLabel";
import Stack from "@mui/material/Stack";
import Typography from "@mui/material/Typography";
import { useCallback, useEffect, useState } from "react";
import {
  CAN_LISTEN_NOTE,
  canInterfaceRows,
  canInterfaceSettings,
  SOCKETCAN_SUPPORT_LABEL,
  type CanInterfaceInfo,
} from "../runtime/captureSource";
import { listCanInterfaces } from "../runtime/desktop";
import { sessionStore } from "../runtime/sessionStore";

const CHIP_SX = { height: 20, fontSize: 11 } as const;

export function CanCaptureFields({
  locked,
  selected,
}: {
  locked: boolean;
  selected: readonly string[];
}) {
  const [interfaces, setInterfaces] = useState<CanInterfaceInfo[] | null>(null);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(async () => {
    setError(null);
    try {
      setInterfaces(await listCanInterfaces());
    } catch (err) {
      setInterfaces([]);
      setError(err instanceof Error ? err.message : String(err));
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load]);

  const rows = canInterfaceRows(interfaces ?? [], selected);

  return (
    <Stack spacing={1} data-testid="settings-can-fields">
      <Stack direction="row" spacing={1} alignItems="center">
        <Typography sx={{ fontSize: 13, flex: 1 }}>CAN channels</Typography>
        <Chip size="small" variant="outlined" label={SOCKETCAN_SUPPORT_LABEL} sx={CHIP_SX} />
        <Button
          size="small"
          variant="outlined"
          startIcon={<RefreshIcon />}
          disabled={locked}
          onClick={() => void load()}
          data-testid="settings-can-refresh"
        >
          Refresh
        </Button>
      </Stack>
      {interfaces !== null && rows.length === 0 ? (
        <Typography sx={{ fontSize: 12, color: "text.secondary" }} data-testid="settings-can-none">
          No CAN interface found. Plug in an adapter that has a Linux driver, or create a virtual one
          with: sudo ip link add vcan0 type vcan && sudo ip link set vcan0 up
        </Typography>
      ) : null}
      {rows.map((row) => (
        <Box key={row.id}>
          <FormControlLabel
            disabled={locked}
            control={
              <Checkbox
                size="small"
                checked={selected.includes(row.id)}
                onChange={(e) => sessionStore.setCanChannel(row.id, e.target.checked)}
                inputProps={{ "aria-label": `CAN channel ${row.id}` }}
              />
            }
            label={
              <Stack direction="row" spacing={1} alignItems="center">
                <Typography sx={{ fontSize: 14 }}>{row.id}</Typography>
                <Chip
                  size="small"
                  variant="outlined"
                  label={row.info === null ? "not found" : row.info.up ? "up" : "down"}
                  sx={{
                    ...CHIP_SX,
                    color: row.info?.up ? "var(--success)" : "var(--text-secondary)",
                    borderColor: row.info?.up ? "var(--success)" : "var(--text-secondary)",
                  }}
                />
                {row.info ? (
                  <Typography sx={{ fontSize: 12, color: "text.secondary" }}>
                    {canInterfaceSettings(row.info)}
                  </Typography>
                ) : null}
              </Stack>
            }
          />
        </Box>
      ))}
      {error ? (
        <Alert severity="error" data-testid="settings-can-error">
          {error}
        </Alert>
      ) : null}
      <Typography sx={{ fontSize: 12, color: "text.secondary" }} data-testid="settings-can-note">
        {CAN_LISTEN_NOTE}
      </Typography>
    </Stack>
  );
}
