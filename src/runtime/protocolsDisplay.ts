/**
 * Protocols view model (SRS_visual_ui §5.6, VU-033/VU-035): the pages in
 * rail order, which of them exist yet, and the two UI preferences kept
 * between starts in localStorage: the selected page and whether the rail is
 * expanded.
 */

import { PersistedValue } from "./persistedValue";

export type ProtocolPageId = "doip" | "someip" | "sd" | "ptp";

export interface ProtocolPageInfo {
  readonly id: ProtocolPageId;
  readonly label: string;
  /** Set while the page is not built: listed disabled with this caption. */
  readonly unavailable?: string;
}

/** Rail order per §5.6: DoIP, SOME/IP, SOME/IP-SD, PTP. */
export const PROTOCOL_PAGES: readonly ProtocolPageInfo[] = [
  { id: "doip", label: "DoIP", unavailable: "arrives with the DoIP tester (v0.1.32)" },
  { id: "someip", label: "SOME/IP" },
  { id: "sd", label: "SOME/IP-SD" },
  { id: "ptp", label: "PTP" },
];

export const PROTOCOLS_PAGE_KEY = "radeau.protocols.page";
export const PROTOCOLS_RAIL_KEY = "radeau.protocols.railExpanded";
export const SIMULATION_RAIL_KEY = "radeau.simulation.railExpanded";

export function isAvailablePage(id: string): id is ProtocolPageId {
  return PROTOCOL_PAGES.some((p) => p.id === id && p.unavailable === undefined);
}

/** First page that exists: what opens when nothing usable was saved. */
export const DEFAULT_PROTOCOL_PAGE: ProtocolPageId =
  PROTOCOL_PAGES.find((p) => p.unavailable === undefined)?.id ?? "someip";

/** A saved page that no longer exists (or was never built) falls back to the default. */
export function parseProtocolPage(raw: string | null): ProtocolPageId {
  if (raw === null) return DEFAULT_PROTOCOL_PAGE;
  let value: unknown = raw;
  try {
    value = JSON.parse(raw);
  } catch {
    value = raw;
  }
  return typeof value === "string" && isAvailablePage(value) ? value : DEFAULT_PROTOCOL_PAGE;
}

/** Rails open expanded unless the user collapsed them last time. */
export function parseRailExpanded(raw: string | null): boolean {
  return raw !== "false";
}

export const protocolPageStore = new PersistedValue<ProtocolPageId>(
  PROTOCOLS_PAGE_KEY,
  parseProtocolPage,
);
export const protocolsRailStore = new PersistedValue<boolean>(PROTOCOLS_RAIL_KEY, parseRailExpanded);
export const simulationRailStore = new PersistedValue<boolean>(SIMULATION_RAIL_KEY, parseRailExpanded);
