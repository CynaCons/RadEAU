/**
 * CN-033: the Network view's CAN buses, one bar per channel with the senders
 * of its databases on it. A CAN frame names no sender, so a node counts as
 * seen only while a message its database says it sends arrives.
 */

import { Box, Stack, Typography } from "@mui/material";
import CableIcon from "@mui/icons-material/Cable";
import { RaisedPanel } from "../components/RaisedPanel";
import { canRates, canTone } from "../runtime/canStateStore";
import { CAN_TONE_COLOR, useCanState } from "./CanStatePanel";

export function CanBusPanel(props: { readonly active: boolean; readonly running: boolean }) {
  const channels = useCanState(props.active, props.running).data?.channels ?? [];
  if (channels.length === 0) return null;
  return (
    <RaisedPanel
      icon={<CableIcon sx={{ color: "var(--series-6)" }} />}
      title="CAN buses"
      subtitle="The senders each bus's databases name. A node is lit only while its messages arrive: a CAN frame carries no sender address."
      testId="network-can-panel"
    >
      <Stack spacing={3}>
        {channels.map((channel) => (
          <Box key={channel.channel} data-testid={`network-can-bus-${channel.name}`}>
            <Typography sx={{ fontSize: 13, color: "text.secondary", mb: 0.5 }}>
              <Box component="span" sx={{ color: "text.primary", fontWeight: 600, mr: 1 }}>
                {channel.name}
              </Box>
              {canRates(channel)} · load {channel.loadPercent.toFixed(1)} %
              {channel.state === "active" ? "" : ` · ${channel.state}`}
            </Typography>
            <Box sx={{ height: 6, borderRadius: 3, bgcolor: CAN_TONE_COLOR[canTone(channel.state)] }} />
            <Stack direction="row" spacing={3} sx={{ px: 3 }} flexWrap="wrap" useFlexGap>
              {channel.nodes.map((node) => (
                <Stack
                  key={node.name}
                  alignItems="center"
                  data-testid={`network-can-node-${channel.name}-${node.name}`}
                  data-seen={node.seen}
                  title={node.seen ? "Its messages are arriving" : "None of its messages arrive now"}
                >
                  <Box sx={{ width: 2, height: 14, bgcolor: "var(--border)" }} />
                  <Box
                    sx={{
                      px: 1.5,
                      py: 0.5,
                      borderRadius: 1,
                      border: node.seen ? "1px solid var(--success)" : "1px dashed var(--border)",
                      opacity: node.seen ? 1 : 0.55,
                    }}
                  >
                    <Typography sx={{ fontSize: 13, fontWeight: 500 }}>{node.name}</Typography>
                    <Typography sx={{ fontSize: 11, color: "text.secondary" }}>
                      {node.seen ? `${node.messages} message${node.messages === 1 ? "" : "s"}` : "not seen"}
                    </Typography>
                  </Box>
                </Stack>
              ))}
              {channel.nodes.length === 0 ? (
                <Typography sx={{ fontSize: 13, color: "text.secondary", pt: 1 }}>
                  No database names a sender on this bus
                </Typography>
              ) : null}
            </Stack>
          </Box>
        ))}
      </Stack>
    </RaisedPanel>
  );
}
