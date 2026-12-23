import { Box, CssBaseline, ThemeProvider } from "@mui/material";
import { useState } from "react";
import { linkPlotOptions } from "./graph/signalsSettings";
import { useUiSetting } from "./runtime/useUiSetting";
import { navRailExpandedSetting } from "./runtime/viewSettings";
import { muiTheme } from "./theme/muiTheme";
import { AppTopBar } from "./shell/AppTopBar";
import { NavRail } from "./shell/NavRail";
import { ViewHost } from "./shell/ViewHost";
import { AboutDialog } from "./shell/AboutDialog";
import { ReplayTimeBar } from "./shell/ReplayTimeBar";
import { FileDropLayer } from "./shell/FileDropLayer";
import { StartErrorBanner } from "./shell/StartErrorBanner";
import { navigationStore } from "./shell/navigationStore";
import { PerfZone } from "./runtime/perfProbe";
import { useStoreSelector } from "./runtime/useStoreSelector";
import { fetchPlotState, isDesktop, onPlotApply, reportPlot } from "./runtime/desktop";
import { plotStore } from "./graph/plotState";
import { startPlotSync } from "./graph/plotSync";
import { startPlotExport } from "./graph/plotExport";

// AU-026..AU-028: agents read and set the plotted signals through the core.
if (isDesktop()) {
  startPlotSync(plotStore, {
    fetchState: fetchPlotState,
    report: reportPlot,
    onApply: onPlotApply,
    refetchMs: [2_000, 6_000, 15_000, 40_000],
  });
  // MG-004: an agent's plot_export_csv gets the Export button's file.
  startPlotExport();
}
// VU-039: the plot options (zoom mode, autoscale, markers, cursor, window) are saved.
linkPlotOptions();

export function App() {
  const [railExpanded, setRailExpanded] = useUiSetting(navRailExpandedSetting);
  const activeViewId = useStoreSelector(navigationStore, (v) => v);
  const [aboutOpen, setAboutOpen] = useState(false);

  return (
    <ThemeProvider theme={muiTheme}>
      <CssBaseline />
      <Box sx={{ height: "100%", display: "flex", flexDirection: "column" }}>
        <PerfZone id="topbar">
          <AppTopBar onToggleRail={() => setRailExpanded((v) => !v)} />
        </PerfZone>
        <StartErrorBanner />
        <Box sx={{ flex: 1, minHeight: 0, display: "flex" }}>
          <PerfZone id="navrail">
            <NavRail
              expanded={railExpanded}
              activeViewId={activeViewId}
              onNavigate={navigationStore.navigate}
              onAbout={() => setAboutOpen(true)}
            />
          </PerfZone>
          <Box sx={{ flex: 1, minWidth: 0, display: "flex", flexDirection: "column" }}>
            <ReplayTimeBar />
            <ViewHost activeViewId={activeViewId} />
          </Box>
        </Box>
      </Box>
      <AboutDialog open={aboutOpen} onClose={() => setAboutOpen(false)} />
      {/* DM-004: files dropped anywhere on the window. */}
      <FileDropLayer />
    </ThemeProvider>
  );
}
