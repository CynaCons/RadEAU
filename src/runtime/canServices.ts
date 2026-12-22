/** CN-030: CAN databases listed like services, for signal lists and plots. */
import type { CatalogDatabase, CatalogService } from "./desktop";

/** Signal keys of a CAN database use service `CAN_SOURCE_BASE + id` (Rust). */
export const CAN_SOURCE_BASE = 0x1_0000;

export function canServices(databases: readonly CatalogDatabase[]): CatalogService[] {
  return databases.map((db) => ({
    serviceId: CAN_SOURCE_BASE + db.id,
    name: db.name,
    instanceId: 0,
    events: db.messages.map((m) => ({ eventId: m.frame, name: m.name, signals: m.signals })),
    methods: [],
  }));
}
