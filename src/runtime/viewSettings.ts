/**
 * Saved choices of the app bar, the navigation and the smaller views
 * (SRS_visual_ui §4.3a, VU-039). The Trace and Signals views keep theirs
 * in traceSettings.ts and graph/signalsSettings.ts; frame-rate limit,
 * column widths and the Protocols/Simulation rails in their own modules.
 */

import { DEFAULT_CONNECT_FORM, type ConnectForm } from "./doipDisplay";
import type { SimPageId } from "./simulationDisplay";
import { parseBool, parseOneOf, parseString, uiSetting } from "./uiSettings";
import { shallowEqual } from "./useStoreSelector";

// App bar and navigation ------------------------------------------------------

export const sessionTitleSetting = uiSetting("app.sessionTitle", "", parseString("", 200), {
  sample: "Brake test, car 7",
});

/** Every main view, in rail order (viewRegistry.tsx). */
export const VIEW_IDS = [
  "trace",
  "signals",
  "network",
  "recorder",
  "simulation",
  "automation",
  "protocols",
  "settings",
] as const;
export type ViewId = (typeof VIEW_IDS)[number];

export const activeViewSetting = uiSetting<ViewId>("app.view", "trace", parseOneOf<ViewId>(VIEW_IDS, "trace"), {
  sample: "signals",
});

export const navRailExpandedSetting = uiSetting("app.navRailExpanded", false, parseBool(false), { sample: true });

// Simulation, Settings, Network -----------------------------------------------

export const simulationPageSetting = uiSetting<SimPageId>(
  "simulation.page",
  "restbus",
  parseOneOf<SimPageId>(["restbus", "presets", "node", "signal"], "restbus"),
  { sample: "presets" },
);

/** Settings › Interface › Transmit-only mode (not wired to the capture yet). */
export const transmitOnlySetting = uiSetting("settings.transmitOnly", false, parseBool(false), { sample: true });

export const topologyGroupsSetting = uiSetting("network.showGroups", true, parseBool(true), { sample: false });

/** Protocols › PTP › chart window, seconds (NV-003). */
export const PTP_WINDOWS_S = [30, 120, 600] as const;
export type PtpWindowS = (typeof PTP_WINDOWS_S)[number];
export const ptpWindowSetting = uiSetting<PtpWindowS>("protocols.ptpWindowS", 120, parseOneOf<PtpWindowS>(PTP_WINDOWS_S, 120), {
  sample: 30,
});

// Protocols › DoIP -------------------------------------------------------------

export function parseConnectForm(v: unknown): ConnectForm {
  if (typeof v !== "object" || v === null) return DEFAULT_CONNECT_FORM;
  const o = v as Partial<Record<keyof ConnectForm, unknown>>;
  const s = (k: Exclude<keyof ConnectForm, "protocolVersion">) => parseString(DEFAULT_CONNECT_FORM[k], 200)(o[k]);
  return {
    entity: s("entity"),
    testerAddress: s("testerAddress"),
    targetName: s("targetName"),
    targetAddress: s("targetAddress"),
    functionalAddress: s("functionalAddress"),
    activationType: s("activationType"),
    protocolVersion: o.protocolVersion === "2" ? "2" : "3",
  };
}

export const doipConnectFormSetting = uiSetting<ConnectForm>("doip.connectForm", DEFAULT_CONNECT_FORM, parseConnectForm, {
  sample: { ...DEFAULT_CONNECT_FORM, entity: "192.168.0.10", targetAddress: "0x1001", protocolVersion: "2" },
  equals: shallowEqual,
});

export const doipTesterPresentPeriodSetting = uiSetting("doip.testerPresentPeriod", "2000", parseString("2000", 16), {
  sample: "1500",
});

export const doipTesterPresentAddressingSetting = uiSetting<"functional" | "physical">(
  "doip.testerPresentAddressing",
  "functional",
  parseOneOf<"functional" | "physical">(["functional", "physical"], "functional"),
  { sample: "physical" },
);

export const doipRequestSetting = uiSetting("doip.request", "", parseString("", 8192), { sample: "22 F1 90" });

export const doipRequestTargetSetting = uiSetting("doip.requestTarget", "default", parseString("default", 64), {
  sample: "functional",
});

export const doipRecoveryProbeSetting = uiSetting("doip.recoveryProbe", "3E 00", parseString("3E 00", 8192), {
  sample: "22 F1 86",
});
