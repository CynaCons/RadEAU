import { protocolPageStore, type ProtocolPageId } from "../runtime/protocolsDisplay";
import { navigationStore } from "../shell/navigationStore";

/** Shows the Protocols view on the given page (VU-035 links from Network). */
export function openProtocolPage(id: ProtocolPageId): void {
  protocolPageStore.set(id);
  navigationStore.navigate("protocols");
}
