/** NV-006: the topology canvas's copy of the core's passive topology. */
import { CoreModelStore } from "./coreModelStore";
import { topologySnapshot, type TopologySnapshot } from "./desktop";

/** Poll period while a session runs and the Network view is visible. */
export const TOPOLOGY_POLL_MS = 1000;

export const topologyStore = new CoreModelStore<TopologySnapshot>(topologySnapshot);
