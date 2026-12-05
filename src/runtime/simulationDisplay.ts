/**
 * Simulation view honesty copy (SRS_visual_ui.md §5.4) — no mock signal
 * controls until the simulation core lands in v0.7. The Rest-bus page
 * (SRS_restbus.md RB-017) and the Presets page (RB-024) are live and have no
 * placeholder copy.
 */

export const SIM_EMPTY = {
  node: "node simulation arrives v0.7",
  signal: "signal simulation arrives v0.7",
} as const;

export type SimPageId = "restbus" | "presets" | keyof typeof SIM_EMPTY;
