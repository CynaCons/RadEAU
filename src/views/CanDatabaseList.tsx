/**
 * CN-020 / CN-024: the loaded CAN databases in the catalog popover, each with
 * the channels it applies to and a button that takes it out.
 */
import { Box, IconButton, MenuItem, Select, Stack, Tooltip, Typography } from "@mui/material";
import CloseIcon from "@mui/icons-material/Close";
import { catalogStore } from "../runtime/catalogStore";
import type { CatalogDatabase } from "../runtime/desktop";
import { channelName } from "../runtime/frameModel";

/** Channels always offered; an open capture's and an assigned one are added. */
const OFFERED_CHANNELS = [0, 1, 2, 3];

export function CanDatabaseList({ databases }: { databases: readonly CatalogDatabase[] }) {
  if (databases.length === 0) return null;
  return (
    <Box data-testid="trace-catalog-databases">
      <Typography sx={{ fontSize: 12, color: "text.secondary", mb: 0.5 }}>CAN databases</Typography>
      {databases.map((db) => {
        const selected = db.channels ?? [];
        const offered = [...new Set([...OFFERED_CHANNELS, ...selected])].sort((a, b) => a - b);
        return (
          <Stack
            key={db.id}
            direction="row"
            spacing={1}
            alignItems="center"
            data-testid={`trace-catalog-database-${db.name}`}
          >
            <Box sx={{ flex: 1, minWidth: 0 }}>
              <Typography sx={{ fontSize: 13 }} noWrap title={db.source || db.name}>
                {db.name}
              </Typography>
              <Typography sx={{ fontSize: 11, color: "text.secondary" }}>
                {db.messages.length} message{db.messages.length === 1 ? "" : "s"}
              </Typography>
            </Box>
            <Select
              size="small"
              multiple
              displayEmpty
              value={selected}
              onChange={(e) => {
                const value = e.target.value as number[];
                void catalogStore.setDatabaseChannels(db.id, value.length === 0 ? null : value);
              }}
              renderValue={(value) =>
                value.length === 0 ? "All channels" : value.map((c) => channelName(c)).join(", ")
              }
              inputProps={{ "aria-label": `Channels of ${db.name}` }}
              sx={{ fontSize: 12, width: 130 }}
            >
              {offered.map((c) => (
                <MenuItem key={c} value={c} sx={{ fontSize: 12 }}>
                  {channelName(c)}
                </MenuItem>
              ))}
            </Select>
            <Tooltip title={`Remove ${db.name}`}>
              <IconButton
                size="small"
                aria-label={`Remove ${db.name}`}
                onClick={() => void catalogStore.removeDatabase(db.id)}
              >
                <CloseIcon sx={{ fontSize: 16 }} />
              </IconButton>
            </Tooltip>
          </Stack>
        );
      })}
    </Box>
  );
}
