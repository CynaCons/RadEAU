/**
 * Protocols view model (SRS_visual_ui §5.6, VU-033/VU-035): the pages in
 * rail order, which of them exist yet, and the two UI preferences kept
 * between starts in settings.json `ui` (VU-039): the selected page and whether the rail is
 * expanded.
 */

import { parseBool, unwrapJson, uiSetting } from "./uiSettings";

export type ProtocolPageId = "doip" | "someip" | "sd" | "ptp" | "can";

export interface ProtocolPageInfo {
  readonly id: ProtocolPageId;
  readonly label: string;
  /** Set while the page is not built: listed disabled with this caption. */
  readonly unavailable?: string;
}

/** Rail order per §5.6: DoIP, SOME/IP, SOME/IP-SD, PTP, then CAN. */
export const PROTOCOL_PAGES: readonly ProtocolPageInfo[] = [
  { id: "doip", label: "DoIP" },
  { id: "someip", label: "SOME/IP" },
  { id: "sd", label: "SOME/IP-SD" },
  { id: "ptp", label: "PTP" },
  { id: "can", label: "CAN" },
];

export const PROTOCOLS_PAGE_KEY = "protocols.page";
export const PROTOCOLS_RAIL_KEY = "protocols.railExpanded";
export const SIMULATION_RAIL_KEY = "simulation.railExpanded";

export function isAvailablePage(id: string): id is ProtocolPageId {
  return PROTOCOL_PAGES.some((p) => p.id === id && p.unavailable === undefined);
}

/** First page that exists: what opens when nothing usable was saved. */
export const DEFAULT_PROTOCOL_PAGE: ProtocolPageId =
  PROTOCOL_PAGES.find((p) => p.unavailable === undefined)?.id ?? "someip";

/** A saved page that no longer exists (or was never built) falls back to the default. */
export function parseProtocolPage(raw: unknown): ProtocolPageId {
  if (raw === null || raw === undefined) return DEFAULT_PROTOCOL_PAGE;
  const value = unwrapJson(raw);
  return typeof value === "string" && isAvailablePage(value) ? value : DEFAULT_PROTOCOL_PAGE;
}

/** Rails open expanded unless the user collapsed them last time. */
export const parseRailExpanded = (raw: unknown): boolean => parseBool(true)(raw);

export const protocolPageStore = uiSetting<ProtocolPageId>(PROTOCOLS_PAGE_KEY, DEFAULT_PROTOCOL_PAGE, parseProtocolPage, {
  sample: "ptp",
});
export const protocolsRailStore = uiSetting<boolean>(PROTOCOLS_RAIL_KEY, true, parseRailExpanded, { sample: false });
export const simulationRailStore = uiSetting<boolean>(SIMULATION_RAIL_KEY, true, parseRailExpanded, { sample: false });

/** CP-048: shown while the listed file is being read. */
export const FILE_READING = "Reading the file…";
