import { describe, expect, it } from "vitest";

import { CoreModelStore } from "./coreModelStore";

describe("CoreModelStore (CP-048)", () => {
  it("drops the old data at once and ignores a late answer for the old source", async () => {
    const answers = new Map<string | null, (v: string) => void>();
    const store = new CoreModelStore<string>((path) => new Promise((resolve) => answers.set(path, resolve)));
    const ring = store.refresh();
    answers.get(null)?.("ring");
    await ring;
    expect(store.getSnapshot().data).toBe("ring");

    const first = store.refresh("a.pcap");
    expect(store.getSnapshot().data).toBeNull();
    const second = store.refresh("b.pcap");
    answers.get("b.pcap")?.("b");
    await second;
    answers.get("a.pcap")?.("a");
    await first;
    expect(store.getSnapshot().data).toBe("b");
  });
});
