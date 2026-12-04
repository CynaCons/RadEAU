/**
 * "Add from catalog" (SRS_restbus.md RB-022, RB-023): pick a SOME/IP event of
 * the loaded network description and add it to the rest-bus as a message
 * whose payload is encoded from its signals.
 */

import {
  Alert,
  Button,
  Dialog,
  DialogActions,
  DialogContent,
  DialogTitle,
  MenuItem,
  Stack,
  TextField,
  Typography,
} from "@mui/material";
import { useEffect, useMemo, useState } from "react";
import { fetchCatalogModel, restbusCatalogAdd, type CatalogService } from "../runtime/desktop";
import { parseCycle, type CatalogAddResult } from "../runtime/restbusDisplay";

function errorText(err: unknown): string {
  if (err instanceof Error) return err.message;
  return typeof err === "string" ? err : String(err);
}

const hex4 = (n: number) => `0x${n.toString(16).toUpperCase().padStart(4, "0")}`;

export function CatalogAddDialog(props: {
  open: boolean;
  onClose: () => void;
  onAdded: (r: CatalogAddResult) => void;
}) {
  const { open, onClose, onAdded } = props;
  const [services, setServices] = useState<CatalogService[]>([]);
  const [source, setSource] = useState("");
  const [serviceId, setServiceId] = useState<number | "">("");
  const [eventId, setEventId] = useState<number | "">("");
  const [cycle, setCycle] = useState("100");
  const [ip, setIp] = useState("239.192.0.1");
  const [port, setPort] = useState("30501");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (!open) return;
    setError(null);
    fetchCatalogModel().then(
      (m) => {
        setSource(m.loaded ? m.source : "");
        const withSignals = m.loaded ? m.services.filter((s) => s.events.length > 0) : [];
        setServices(withSignals);
        {
          const first = withSignals[0];
          if (first) setServiceId((cur) => (cur === "" ? first.serviceId : cur));
        }
      },
      (e: unknown) => setError(errorText(e)),
    );
  }, [open]);

  const service = useMemo(() => services.find((s) => s.serviceId === serviceId), [services, serviceId]);
  useEffect(() => {
    if (service && !service.events.some((e) => e.eventId === eventId)) {
      setEventId(service.events[0]?.eventId ?? "");
    }
  }, [service, eventId]);

  const cycleValue = parseCycle(cycle);
  const portValue = Number(port);
  const portOk = Number.isInteger(portValue) && portValue > 0 && portValue < 65536;
  const canAdd = serviceId !== "" && eventId !== "" && cycleValue !== null && portOk && !busy;

  const add = () => {
    if (!canAdd) return;
    setBusy(true);
    setError(null);
    restbusCatalogAdd({
      service: serviceId,
      event: eventId,
      cycleMs: cycleValue ?? 100,
      dst: { ip: ip.trim(), port: portValue },
    })
      .then(
        (r) => {
          onAdded(r);
          onClose();
        },
        (e: unknown) => setError(errorText(e)),
      )
      .finally(() => setBusy(false));
  };

  return (
    <Dialog open={open} onClose={onClose} maxWidth="sm" fullWidth data-testid="restbus-catalog-dialog">
      <DialogTitle sx={{ fontSize: 18 }}>Add from catalog</DialogTitle>
      <DialogContent>
        <Typography sx={{ fontSize: 12, color: "text.secondary", mb: 2 }}>
          {source
            ? `Catalog: ${source}. The event's payload is encoded from its signals with the catalog layout and byte order; the interface version comes from the catalog and a Profile 6 E2E header is stamped when the event has one.`
            : "No catalog is loaded. Import a network description from the Trace view's catalog panel first."}
        </Typography>
        <Stack spacing={2}>
          <TextField
            select
            size="small"
            label="Service"
            value={serviceId}
            onChange={(e) => setServiceId(Number(e.target.value))}
            disabled={services.length === 0}
            data-testid="restbus-catalog-service"
          >
            {services.map((s) => (
              <MenuItem key={s.serviceId} value={s.serviceId}>
                {s.name} · {hex4(s.serviceId)}
              </MenuItem>
            ))}
          </TextField>
          <TextField
            select
            size="small"
            label="Event"
            value={eventId}
            onChange={(e) => setEventId(Number(e.target.value))}
            disabled={!service}
            data-testid="restbus-catalog-event"
          >
            {(service?.events ?? []).map((e) => (
              <MenuItem key={e.eventId} value={e.eventId}>
                {e.name} · {hex4(e.eventId)} · {e.signals.length} signals
              </MenuItem>
            ))}
          </TextField>
          <Stack direction="row" spacing={2}>
            <TextField
              size="small"
              label="Cycle (ms)"
              value={cycle}
              error={cycleValue === null}
              onChange={(e) => setCycle(e.target.value)}
              sx={{ width: 120 }}
              data-testid="restbus-catalog-cycle"
            />
            <TextField
              size="small"
              label="Destination IP"
              value={ip}
              onChange={(e) => setIp(e.target.value)}
              sx={{ flex: 1 }}
              data-testid="restbus-catalog-ip"
            />
            <TextField
              size="small"
              label="Port"
              value={port}
              error={!portOk}
              onChange={(e) => setPort(e.target.value)}
              sx={{ width: 100 }}
              data-testid="restbus-catalog-port"
            />
          </Stack>
          {error ? (
            <Alert severity="error" sx={{ whiteSpace: "pre-wrap" }} data-testid="restbus-catalog-error">
              {error}
            </Alert>
          ) : null}
        </Stack>
      </DialogContent>
      <DialogActions>
        <Button onClick={onClose}>Cancel</Button>
        <Button variant="contained" disabled={!canAdd} onClick={add} data-testid="restbus-catalog-add">
          Add
        </Button>
      </DialogActions>
    </Dialog>
  );
}
