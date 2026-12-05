/**
 * Settings › Interface fields for the remote relay source (CP-030..CP-032):
 * relay address, the interface on the relay host, an optional BPF filter,
 * the reduction rules, and the relay's counters once a session ran.
 */

import { Box, Stack, TextField, Tooltip, Typography } from "@mui/material";
import {
  DEFAULT_RELAY_ADDR,
  parseRuleLines,
  remoteCountersLines,
  type RemoteCaptureCounters,
} from "../runtime/captureSource";
import { sessionStore } from "../runtime/sessionStore";

const MONO_SX = {
  fontFamily: "var(--font-mono)",
  fontSize: 13,
  fontVariantNumeric: "tabular-nums",
};

export const RULES_PLACEHOLDER = [
  "drop udp dport 50000",
  "headers avtp",
  "headers udp greater 1000",
].join("\n");

const RULES_HELP =
  "One rule per line, applied on the relay before sending; the first that matches decides. " +
  "drop: leave the stream out. headers: keep only its headers (Ethernet, VLAN, IP, UDP/TCP, SOME/IP or AVTP). " +
  "keep N: keep the first N bytes. Terms: udp, tcp, avtp, vlan N, host/src/dst ADDR[/len], port/sport/dport N, ether N, greater N. " +
  "Cut frames keep their length on the wire, so sizes and data rates stay true.";

function Locked(props: { locked: boolean; children: React.ReactNode }) {
  if (!props.locked) return <>{props.children}</>;
  return (
    <Tooltip title="Interface cannot change while a session is running">
      <Box component="span" sx={{ display: "block" }}>
        {props.children}
      </Box>
    </Tooltip>
  );
}

export function RemoteCounters(props: { counters: RemoteCaptureCounters }) {
  const { counters } = props;
  return (
    <Box
      data-testid="settings-remote-counters"
      sx={{
        border: "1px solid var(--border)",
        borderRadius: 1,
        px: 1.5,
        py: 1,
      }}
    >
      <Typography sx={{ fontSize: 12, color: "text.secondary", mb: 0.5 }}>
        Relay · {counters.elapsedS.toFixed(1)} s
      </Typography>
      {remoteCountersLines(counters).map((line) => (
        <Stack key={line.label} direction="row" spacing={1} sx={{ py: 0.25 }}>
          <Typography sx={{ fontSize: 13, minWidth: 170, color: "text.secondary" }}>
            {line.label}
          </Typography>
          <Typography
            sx={{ ...MONO_SX, color: line.fault ? "var(--error)" : "text.primary" }}
            data-testid={`settings-remote-${line.id}`}
          >
            {line.value}
          </Typography>
        </Stack>
      ))}
      {counters.rules.length > 0 ? (
        <Box sx={{ mt: 0.75 }}>
          {counters.rules.map((r, i) => (
            <Stack key={i} direction="row" spacing={1} sx={{ py: 0.125 }}>
              <Typography sx={{ ...MONO_SX, fontSize: 12, flex: 1, minWidth: 0 }} noWrap title={r.rule}>
                {r.rule}
              </Typography>
              <Typography sx={{ ...MONO_SX, fontSize: 12, color: "text.secondary" }}>
                {r.packets.toLocaleString("en-US")} packets
              </Typography>
            </Stack>
          ))}
        </Box>
      ) : null}
      {counters.error ? (
        <Typography sx={{ fontSize: 13, color: "var(--error)", mt: 0.5 }}>
          {counters.error}
        </Typography>
      ) : null}
    </Box>
  );
}

export function RemoteCaptureFields(props: {
  locked: boolean;
  relayAddr: string;
  relayInterface: string;
  relayFilter: string;
  relayRules: string;
  counters: RemoteCaptureCounters | undefined;
}) {
  const { locked } = props;
  const ruleCount = parseRuleLines(props.relayRules).length;
  return (
    <Stack spacing={1.5} data-testid="settings-remote-fields">
      <Locked locked={locked}>
        <Stack direction="row" spacing={1}>
          <TextField
            size="small"
            label="Relay address"
            value={props.relayAddr}
            disabled={locked}
            onChange={(e) => sessionStore.setRelayAddr(e.target.value)}
            placeholder={DEFAULT_RELAY_ADDR}
            helperText="radeau-relay, usually through an SSH tunnel"
            inputProps={{ "aria-label": "relay host:port", sx: MONO_SX }}
            sx={{ flex: 1 }}
            data-testid="settings-remote-addr"
          />
          <TextField
            size="small"
            label="Interface on the relay"
            value={props.relayInterface}
            disabled={locked}
            onChange={(e) => sessionStore.setRelayInterface(e.target.value)}
            placeholder="eth1"
            helperText="radeau-relay --list-interfaces"
            inputProps={{ "aria-label": "interface on the relay host", sx: MONO_SX }}
            sx={{ flex: 1 }}
            data-testid="settings-remote-interface"
          />
        </Stack>
      </Locked>
      <Locked locked={locked}>
        <TextField
          size="small"
          fullWidth
          label="BPF filter"
          value={props.relayFilter}
          disabled={locked}
          onChange={(e) => sessionStore.setRelayFilter(e.target.value)}
          placeholder="everything"
          helperText="applied by the relay's capture; leave empty to capture everything"
          inputProps={{ "aria-label": "relay BPF filter", sx: MONO_SX }}
          data-testid="settings-remote-filter"
        />
      </Locked>
      <Locked locked={locked}>
        <TextField
          size="small"
          fullWidth
          multiline
          minRows={3}
          label={`Reduce before sending${ruleCount ? ` · ${ruleCount} rule${ruleCount > 1 ? "s" : ""}` : ""}`}
          value={props.relayRules}
          disabled={locked}
          onChange={(e) => sessionStore.setRelayRules(e.target.value)}
          placeholder={RULES_PLACEHOLDER}
          helperText={RULES_HELP}
          inputProps={{ "aria-label": "reduction rules", sx: MONO_SX }}
          data-testid="settings-remote-rules"
        />
      </Locked>
      {props.counters ? <RemoteCounters counters={props.counters} /> : null}
    </Stack>
  );
}
