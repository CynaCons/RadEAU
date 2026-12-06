/**
 * Snapshot tables of the last trace analysis (AN-008), shared by the Network
 * view (endpoints, conversations) and the Protocols view (SOME/IP services,
 * SD monitor, PTP; SRS_visual_ui §5.6, VU-035).
 */

import {
  Box,
  Table,
  TableBody,
  TableCell,
  TableContainer,
  TableHead,
  TableRow,
} from "@mui/material";
import { EmptyState } from "../components/EmptyState";
import type { NetworkAnalysisTables } from "../runtime/networkDisplay";

export const MONO = {
  fontFamily: "var(--font-mono)",
  fontVariantNumeric: "tabular-nums",
} as const;

type Align = "left" | "right";

export interface TextColumn<T> {
  readonly key: keyof T;
  readonly label: string;
  readonly align?: Align;
  readonly mono?: boolean;
}

export function SnapshotTable<T extends object>(props: {
  readonly testId: string;
  readonly columns: readonly TextColumn<T>[];
  readonly rows: readonly T[];
  readonly rowKey: (row: T, index: number) => string;
  readonly rowTestId?: (row: T, index: number) => string | undefined;
}) {
  const { testId, columns, rows, rowKey, rowTestId } = props;
  return (
    <TableContainer
      data-testid={testId}
      sx={{
        border: "1px solid var(--border)",
        borderRadius: 1,
        overflowX: "auto",
      }}
    >
      <Table size="small" stickyHeader>
        <TableHead>
          <TableRow>
            {columns.map((col) => (
              <TableCell
                key={String(col.key)}
                align={col.align}
                sx={{
                  bgcolor: "var(--surface-raised-2)",
                  color: "text.secondary",
                  fontSize: 12,
                  fontWeight: 500,
                  py: 0.75,
                  ...(col.mono ? MONO : null),
                }}
              >
                {col.label}
              </TableCell>
            ))}
          </TableRow>
        </TableHead>
        <TableBody>
          {rows.map((row, index) => (
            <TableRow key={rowKey(row, index)} data-testid={rowTestId?.(row, index)}>
              {columns.map((col) => (
                <TableCell
                  key={String(col.key)}
                  align={col.align}
                  sx={{
                    fontSize: 13,
                    py: 0.75,
                    borderColor: "var(--border)",
                    ...(col.mono ? MONO : null),
                  }}
                >
                  {String(row[col.key])}
                </TableCell>
              ))}
            </TableRow>
          ))}
        </TableBody>
      </Table>
    </TableContainer>
  );
}

export function EmptyAnalysisTable(props: { text: string; testId: string }) {
  return (
    <Box sx={{ position: "relative", height: 48 }}>
      <EmptyState text={props.text} inset testId={props.testId} />
    </Box>
  );
}

export const endpointColumns: readonly TextColumn<NetworkAnalysisTables["endpoints"][number]>[] = [
  { key: "endpoint", label: "Endpoint", mono: true },
  { key: "kind", label: "Kind" },
  { key: "framesSent", label: "Frames sent", align: "right", mono: true },
  { key: "bytesSent", label: "Bytes sent", align: "right", mono: true },
  { key: "protocols", label: "Protocols" },
];

export const conversationColumns: readonly TextColumn<NetworkAnalysisTables["conversations"][number]>[] = [
  { key: "peers", label: "Conversation", mono: true },
  { key: "transport", label: "Transport" },
  { key: "frames", label: "Frames", align: "right", mono: true },
  { key: "bytes", label: "Bytes", align: "right", mono: true },
  { key: "span", label: "First - last", align: "right", mono: true },
];

export const someIpColumns: readonly TextColumn<NetworkAnalysisTables["someip"][number]>[] = [
  { key: "serviceMethod", label: "Service / method", mono: true },
  { key: "name", label: "Name" },
  { key: "sender", label: "Sender", mono: true },
  { key: "kind", label: "Kind" },
  { key: "count", label: "Count", align: "right", mono: true },
  { key: "periodMean", label: "Period mean", align: "right", mono: true },
  { key: "periodP99", label: "Period p99", align: "right", mono: true },
  { key: "latencyP99", label: "Latency p99", align: "right", mono: true },
  { key: "gaps", label: "Gaps", align: "right", mono: true },
];

export const sdColumns: readonly TextColumn<NetworkAnalysisTables["sd"][number]>[] = [
  { key: "serviceInstance", label: "Service / instance", mono: true },
  { key: "sender", label: "Sender", mono: true },
  { key: "offers", label: "Offers", align: "right", mono: true },
  { key: "stopOffers", label: "Stop offers", align: "right", mono: true },
  { key: "periodMean", label: "Period mean", align: "right", mono: true },
  { key: "ttl", label: "TTL", align: "right", mono: true },
  { key: "reboots", label: "Reboots", align: "right", mono: true },
];

export const ptpColumns: readonly TextColumn<NetworkAnalysisTables["ptp"][number]>[] = [
  { key: "sender", label: "Sender", mono: true },
  { key: "sync", label: "Sync", align: "right", mono: true },
  { key: "followUp", label: "Follow_Up", align: "right", mono: true },
  { key: "pdelay", label: "Pdelay req / resp", align: "right", mono: true },
  { key: "announce", label: "Announce", align: "right", mono: true },
  { key: "syncMean", label: "Sync mean", align: "right", mono: true },
  { key: "grandmaster", label: "Grandmaster", mono: true },
];
