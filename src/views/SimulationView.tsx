import { Box } from "@mui/material";
import BookmarksIcon from "@mui/icons-material/Bookmarks";
import HubIcon from "@mui/icons-material/Hub";
import { useUiSetting } from "../runtime/useUiSetting";
import { simulationPageSetting } from "../runtime/viewSettings";
import { SecondaryRail, type RailPage } from "../components/SecondaryRail";
import { simulationRailStore } from "../runtime/protocolsDisplay";
import type { SimPageId } from "../runtime/simulationDisplay";
import { useStoreSelector } from "../runtime/useStoreSelector";
import { useViewLifecycle } from "../shell/viewLifecycle";
import { RestbusPage } from "./RestbusPage";
import { PresetsPage } from "./RestbusPresets";

const SIM_PAGES: readonly RailPage<SimPageId>[] = [
  { id: "restbus", label: "Rest-bus", icon: HubIcon },
  { id: "presets", label: "Presets", icon: BookmarksIcon },
];

/** Simulation (SRS_visual_ui §5.4): secondary rail, kept expanded or collapsed between starts. */
export function SimulationView() {
  useViewLifecycle("simulation", {});
  const railExpanded = useStoreSelector(simulationRailStore, (v) => v, Object.is, true);
  const [activePage, setActivePage] = useUiSetting(simulationPageSetting);

  return (
    <Box sx={{ flex: 1, minHeight: 0, display: "flex", flexDirection: "row" }}>
      <SecondaryRail
        title="Simulation"
        testIdPrefix="simulation"
        pages={SIM_PAGES}
        activePage={activePage}
        onSelect={setActivePage}
        expanded={railExpanded}
        onToggle={() => simulationRailStore.set(!railExpanded)}
      />
      <Box sx={{ flex: 1, minWidth: 0, overflow: "auto", p: "24px" }}>
        <Box sx={{ height: "100%" }}>
          {activePage === "restbus" ? <RestbusPage /> : <PresetsPage />}
        </Box>
      </Box>
    </Box>
  );
}
