/**
 * CN-032 / CN-033: the CAN page's and the Network view's copy of the core's
 * per-channel model, and how its numbers read.
 */
import { CoreModelStore } from "./coreModelStore";
import { canState, type CanBusState, type CanChannelState, type CanSnapshot } from "./desktop";

/** Poll period while a session runs and a view that shows CAN is visible. */
export const CAN_POLL_MS = 1000;

export const canStateStore = new CoreModelStore<CanSnapshot>(canState);

export type CanTone = "ok" | "pending" | "fault";

export function canTone(state: CanBusState): CanTone {
  if (state === "active") return "ok";
  return state === "warning" || state === "passive" ? "pending" : "fault";
}

const rate = (bps: number): string => (bps >= 1_000_000 ? `${bps / 1_000_000} Mbit/s` : `${bps / 1000} kbit/s`);

/** "500 kbit/s · data 2 Mbit/s", marked when nothing states the rates. */
export function canRates(channel: CanChannelState): string {
  const data = channel.ids.some((id) => id.fd) ? ` · data ${rate(channel.dataBitrate)}` : "";
  return `${rate(channel.bitrate)}${data}${channel.ratesAssumed ? " (assumed)" : ""}`;
}

export function formatMs(ms: number | null): string {
  if (ms === null || !Number.isFinite(ms)) return "—";
  return ms < 10 ? ms.toFixed(2) : ms.toFixed(1);
}
