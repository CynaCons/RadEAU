import { Box, CssBaseline, ThemeProvider } from "@mui/material";
import { useState } from "react";
import { muiTheme } from "./theme/muiTheme";
import { AppTopBar } from "./shell/AppTopBar";
import { NavRail } from "./shell/NavRail";
import { ViewHost } from "./shell/ViewHost";
import { AboutDialog } from "./shell/AboutDialog";
import { ReplayTimeBar } from "./shell/ReplayTimeBar";
import { navigationStore } from "./shell/navigationStore";
import { PerfZone } from "./runtime/perfProbe";
import { useStoreSelector } from "./runtime/useStoreSelector";

export function App() {
  const [railExpanded, setRailExpanded] = useState(false);
  const activeViewId = useStoreSelector(navigationStore, (v) => v);
  const [aboutOpen, setAboutOpen] = useState(false);

  return (
    <ThemeProvider theme={muiTheme}>
      <CssBaseline />
      <Box sx={{ height: "100%", display: "flex", flexDirection: "column" }}>
        <PerfZone id="topbar">
          <AppTopBar onToggleRail={() => setRailExpanded((v) => !v)} />
        </PerfZone>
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
    </ThemeProvider>
  );
}
