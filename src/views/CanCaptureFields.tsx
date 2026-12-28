/**
 * CN-043, CN-044, CN-048, CN-061: the channels of a "CAN bus" capture. RadEAU
 * lists the SocketCAN interfaces, whose settings it shows and never changes,
 * and the Kvaser channels, whose bit rates are chosen here.
 */

import RefreshIcon from "@mui/icons-material/Refresh";
import Alert from "@mui/material/Alert";
import Button from "@mui/material/Button";
import Checkbox from "@mui/material/Checkbox";
import Chip from "@mui/material/Chip";
import FormControlLabel from "@mui/material/FormControlLabel";
import MenuItem from "@mui/material/MenuItem";
import Select from "@mui/material/Select";
import Stack from "@mui/material/Stack";
import Typography from "@mui/material/Typography";
import { useCallback, useEffect, useState } from "react";
import {
  CAN_BITRATES,
  CAN_DRIVER_NAMES,
  CAN_FD_BITRATES,
  CAN_FD_DATA_BITRATES,
  CAN_LISTEN_NOTE,
  DEFAULT_CAN_BITRATE,
  canInterfaceRows,
  canInterfaceSettings,
  type CanInterfaces,
  type CanRate,
} from "../runtime/captureSource";
import { listCanInterfaces } from "../runtime/desktop";
import { sessionStore } from "../runtime/sessionStore";

const CHIP_SX = { height: 20, fontSize: 11 } as const;

function rateLabel(bitsPerSecond: number): string {
  return bitsPerSecond >= 1_000_000
    ? `${bitsPerSecond / 1_000_000} Mbit/s`
    : `${bitsPerSecond / 1000} kbit/s`;
}

/** CN-048: the nominal rate, and a data rate that turns CAN FD on. */
function RateFields({ id, fd, locked, rate }: { id: string; fd: boolean; locked: boolean; rate: CanRate }) {
  const nominal: readonly number[] = rate.dataBitrate ? CAN_FD_BITRATES : CAN_BITRATES;
  return (
    <>
      <Select
        size="small"
        disabled={locked}
        value={rate.bitrate}
        onChange={(e) => sessionStore.setCanRate(id, { ...rate, bitrate: Number(e.target.value) })}
        inputProps={{ "aria-label": `Bit rate of ${id}` }}
        sx={{ fontSize: 12 }}
      >
        {nominal.map((bits) => (
          <MenuItem key={bits} value={bits} sx={{ fontSize: 12 }}>
            {rateLabel(bits)}
          </MenuItem>
        ))}
      </Select>
      {fd ? (
        <Select
          size="small"
          disabled={locked}
          value={rate.dataBitrate ?? 0}
          onChange={(e) => {
            const data = Number(e.target.value);
            // CAN FD has fewer nominal rates: fall back to one of them.
            const bitrate =
              data && !(CAN_FD_BITRATES as readonly number[]).includes(rate.bitrate)
                ? DEFAULT_CAN_BITRATE
                : rate.bitrate;
            sessionStore.setCanRate(id, data ? { bitrate, dataBitrate: data } : { bitrate });
          }}
          inputProps={{ "aria-label": `CAN FD data rate of ${id}` }}
          sx={{ fontSize: 12 }}
        >
          <MenuItem value={0} sx={{ fontSize: 12 }}>
            Classic CAN
          </MenuItem>
          {CAN_FD_DATA_BITRATES.map((bits) => (
            <MenuItem key={bits} value={bits} sx={{ fontSize: 12 }}>
              FD data {rateLabel(bits)}
            </MenuItem>
          ))}
        </Select>
      ) : null}
    </>
  );
}

export function CanCaptureFields({
  locked,
  selected,
  rates,
}: {
  locked: boolean;
  selected: readonly string[];
  rates: Readonly<Record<string, CanRate>>;
}) {
  const [found, setFound] = useState<CanInterfaces | null>(null);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(async () => {
    setError(null);
    try {
      setFound(await listCanInterfaces());
    } catch (err) {
      setFound({ interfaces: [], notes: [] });
      setError(err instanceof Error ? err.message : String(err));
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load]);

  const rows = canInterfaceRows(found?.interfaces ?? [], selected);

  return (
    <Stack spacing={1} data-testid="settings-can-fields">
      <Stack direction="row" spacing={1} alignItems="center">
        <Typography sx={{ fontSize: 13, flex: 1 }}>CAN channels</Typography>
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
      {found !== null && rows.length === 0 ? (
        <Typography sx={{ fontSize: 12, color: "text.secondary" }} data-testid="settings-can-none">
          No CAN channel found. On Windows, install the adapter maker's driver. On Linux, plug in an
          adapter that has a Linux driver, or create a virtual interface with: sudo ip link add vcan0
          type vcan && sudo ip link set vcan0 up
        </Typography>
      ) : null}
      {rows.map((row) => (
        <Stack key={row.id} direction="row" spacing={1} alignItems="center" flexWrap="wrap">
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
                <Typography sx={{ fontSize: 14 }}>
                  {row.info
                    ? row.info.driver === "socketcan"
                      ? row.info.id
                      : `${CAN_DRIVER_NAMES[row.info.driver]} ${row.info.id}`
                    : row.id}
                </Typography>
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
          {row.info ? (
            <Chip size="small" variant="outlined" label={row.info.support} sx={CHIP_SX} />
          ) : null}
          {row.info && row.info.driver !== "socketcan" && selected.includes(row.id) ? (
            <RateFields
              id={row.id}
              fd={row.info.fd}
              locked={locked}
              rate={rates[row.id] ?? { bitrate: DEFAULT_CAN_BITRATE }}
            />
          ) : null}
        </Stack>
      ))}
      {found?.notes.map((note) => (
        <Typography key={note} sx={{ fontSize: 12, color: "text.secondary" }} data-testid="settings-can-driver-note">
          {note}
        </Typography>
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
