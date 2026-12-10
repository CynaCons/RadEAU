import { Box } from "@mui/material";
import BookmarksIcon from "@mui/icons-material/Bookmarks";
import DnsIcon from "@mui/icons-material/Dns";
import HubIcon from "@mui/icons-material/Hub";
import TuneIcon from "@mui/icons-material/Tune";
import { useUiSetting } from "../runtime/useUiSetting";
import { simulationPageSetting } from "../runtime/viewSettings";
import { EmptyState } from "../components/EmptyState";
import { SecondaryRail, type RailPage } from "../components/SecondaryRail";
import { simulationRailStore } from "../runtime/protocolsDisplay";
import { SIM_EMPTY, type SimPageId } from "../runtime/simulationDisplay";
import { useStoreSelector } from "../runtime/useStoreSelector";
import { useViewLifecycle } from "../shell/viewLifecycle";
import { RestbusPage } from "./RestbusPage";
import { PresetsPage } from "./RestbusPresets";

const SIM_PAGES: readonly RailPage<SimPageId>[] = [
  { id: "restbus", label: "Rest-bus", icon: HubIcon },
  { id: "node", label: "Node simulation", icon: DnsIcon },
  { id: "signal", label: "Signal simulation", icon: TuneIcon },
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
          {activePage === "restbus" ? (
            <RestbusPage />
          ) : activePage === "presets" ? (
            <PresetsPage />
          ) : (
            <EmptyState
              text={SIM_EMPTY[activePage]}
              testId={`simulation-${activePage}-empty`}
            />
          )}
        </Box>
      </Box>
    </Box>
  );
}
