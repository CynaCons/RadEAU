/**
 * Simulation view pages (SRS_visual_ui.md §5.4): the Rest-bus page
 * (SRS_restbus.md RB-017) and the Presets page (RB-024).
 */

export const SIM_PAGE_IDS = ["restbus", "presets"] as const;
export type SimPageId = (typeof SIM_PAGE_IDS)[number];
