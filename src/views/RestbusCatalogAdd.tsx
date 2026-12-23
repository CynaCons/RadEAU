/**
 * "Add from catalog" (SRS_restbus.md RB-022, RB-023, RB-026): pick a SOME/IP
 * event of the loaded network description and add it to the rest-bus as a
 * message whose payload is encoded from its signals, sent from a chosen
 * station (MAC, IP, source port) to a chosen destination (IP, port, MAC).
 */

import {
  Alert,
  Box,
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
import { parseCycle, type CatalogAddResult, type RestbusNode } from "../runtime/restbusDisplay";
import { destinationNeedsMac, isIpv4, isMac } from "../runtime/savedSettings";

/** The station a new rest-bus sends from when none is loaded (core default). */
const NEW_STATION = "__new__";
const DEFAULT_SENDER = { mac: "02:52:41:44:00:01", ip: "10.0.0.100" };

function portOrBlank(text: string): { ok: boolean; value: number | undefined } {
  if (text.trim() === "") return { ok: true, value: undefined };
  const n = Number(text);
  return Number.isInteger(n) && n > 0 && n < 65536 ? { ok: true, value: n } : { ok: false, value: undefined };
}

function errorText(err: unknown): string {
  if (err instanceof Error) return err.message;
  return typeof err === "string" ? err : String(err);
}

const hex4 = (n: number) => `0x${n.toString(16).toUpperCase().padStart(4, "0")}`;

export function CatalogAddDialog(props: {
  open: boolean;
  /** RB-026: stations of the loaded rest-bus, offered as senders. */
  nodes: readonly RestbusNode[];
  onClose: () => void;
  onAdded: (r: CatalogAddResult) => void;
}) {
  const { open, nodes, onClose, onAdded } = props;
  const senders = useMemo(() => nodes.filter((n) => n.ip), [nodes]);
  const [station, setStation] = useState(NEW_STATION);
  const [senderName, setSenderName] = useState("");
  const [senderMac, setSenderMac] = useState(DEFAULT_SENDER.mac);
  const [senderIp, setSenderIp] = useState(DEFAULT_SENDER.ip);
  const [srcPort, setSrcPort] = useState("");
  const [dstMac, setDstMac] = useState("");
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
    // Default sender: the first station of the loaded rest-bus, else a new one.
    const first = senders[0];
    setStation((cur) => (cur !== NEW_STATION && senders.some((n) => n.name === cur) ? cur : first ? first.name : NEW_STATION));
    // eslint-disable-next-line react-hooks/exhaustive-deps -- reset only when the dialog opens
  }, [open]);

  useEffect(() => {
    const n = senders.find((x) => x.name === station);
    if (n) {
      setSenderMac(n.mac);
      setSenderIp(n.ip ?? "");
    }
  }, [station, senders]);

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
  const src = portOrBlank(srcPort);
  const senderMacOk = isMac(senderMac);
  const senderIpOk = isIpv4(senderIp);
  const dstIpOk = isIpv4(ip);
  const dstMacNeeded = destinationNeedsMac(ip);
  const dstMacOk = dstMac.trim() === "" ? !dstMacNeeded : isMac(dstMac);
  const canAdd =
    serviceId !== "" &&
    eventId !== "" &&
    cycleValue !== null &&
    portOk &&
    src.ok &&
    senderMacOk &&
    senderIpOk &&
    dstIpOk &&
    dstMacOk &&
    !busy;

  const add = () => {
    if (!canAdd) return;
    setBusy(true);
    setError(null);
    restbusCatalogAdd({
      service: serviceId,
      event: eventId,
      cycleMs: cycleValue ?? 100,
      dst: {
        ip: ip.trim(),
        port: portValue,
        ...(dstMac.trim() ? { mac: dstMac.trim() } : {}),
      },
      ...(src.value !== undefined ? { srcPort: src.value } : {}),
      sender: {
        mac: senderMac.trim(),
        ip: senderIp.trim(),
        ...(station === NEW_STATION && senderName.trim() ? { name: senderName.trim() } : {}),
      },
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
          {/* VU-050: the list is SOME/IP only, and says why CAN is missing. */}
          <Box component="span" sx={{ display: "block", mt: 0.5 }} data-testid="restbus-catalog-can-note">
            RadEAU does not send on CAN, so CAN messages are not listed here.
          </Box>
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
          <TextField
            size="small"
            label="Cycle (ms)"
            value={cycle}
            error={cycleValue === null}
            onChange={(e) => setCycle(e.target.value)}
            sx={{ width: 120 }}
            data-testid="restbus-catalog-cycle"
          />
          <Typography sx={{ fontSize: 13, fontWeight: 500 }}>Sender</Typography>
          <Stack direction="row" spacing={2}>
            <TextField
              select
              size="small"
              label="Station"
              value={station}
              onChange={(e) => setStation(e.target.value)}
              sx={{ flex: 1 }}
              data-testid="restbus-catalog-station"
            >
              {senders.map((n) => (
                <MenuItem key={n.name} value={n.name}>
                  {n.name}
                </MenuItem>
              ))}
              <MenuItem value={NEW_STATION} data-testid="restbus-catalog-station-new">
                New station
              </MenuItem>
            </TextField>
            {station === NEW_STATION ? (
              <TextField
                size="small"
                label="Name (optional)"
                value={senderName}
                onChange={(e) => setSenderName(e.target.value)}
                sx={{ flex: 1 }}
                data-testid="restbus-catalog-sender-name"
              />
            ) : null}
          </Stack>
          <Stack direction="row" spacing={2}>
            <TextField
              size="small"
              label="Source MAC"
              value={senderMac}
              error={!senderMacOk}
              disabled={station !== NEW_STATION}
              onChange={(e) => setSenderMac(e.target.value)}
              sx={{ flex: 1 }}
              inputProps={{ sx: { fontFamily: "var(--font-mono)" } }}
              data-testid="restbus-catalog-sender-mac"
            />
            <TextField
              size="small"
              label="Source IP"
              value={senderIp}
              error={!senderIpOk}
              disabled={station !== NEW_STATION}
              onChange={(e) => setSenderIp(e.target.value)}
              sx={{ flex: 1 }}
              inputProps={{ sx: { fontFamily: "var(--font-mono)" } }}
              data-testid="restbus-catalog-sender-ip"
            />
            <TextField
              size="small"
              label="Source port"
              placeholder="default"
              value={srcPort}
              error={!src.ok}
              onChange={(e) => setSrcPort(e.target.value)}
              sx={{ width: 110 }}
              data-testid="restbus-catalog-src-port"
            />
          </Stack>
          <Typography sx={{ fontSize: 13, fontWeight: 500 }}>Destination</Typography>
          <Stack direction="row" spacing={2}>
            <TextField
              size="small"
              label="Destination IP"
              value={ip}
              error={!dstIpOk}
              onChange={(e) => setIp(e.target.value)}
              sx={{ flex: 1 }}
              inputProps={{ sx: { fontFamily: "var(--font-mono)" } }}
              data-testid="restbus-catalog-ip"
            />
            <TextField
              size="small"
              label="Port"
              value={port}
              error={!portOk}
              onChange={(e) => setPort(e.target.value)}
              sx={{ width: 110 }}
              data-testid="restbus-catalog-port"
            />
          </Stack>
          <TextField
            size="small"
            label="Destination MAC"
            value={dstMac}
            error={!dstMacOk}
            placeholder={dstMacNeeded ? "required for a unicast IP" : "from the multicast IP"}
            helperText={
              dstMacNeeded && dstMac.trim() === ""
                ? "A unicast destination needs its MAC (the rest-bus does not use ARP)"
                : " "
            }
            onChange={(e) => setDstMac(e.target.value)}
            inputProps={{ sx: { fontFamily: "var(--font-mono)" } }}
            data-testid="restbus-catalog-dst-mac"
          />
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
