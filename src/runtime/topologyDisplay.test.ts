import { describe, expect, it } from "vitest";
import { FIXTURE } from "./topologyFixture";
import { buildTopologyModel, nodeDetailRows, serviceLabel } from "./topologyDisplay";

describe("topology display model (NV-007)", () => {
  it("merges both directions into one link with arrows per direction", () => {
    const model = buildTopologyModel(FIXTURE, { showGroups: true });
    expect(model.nodes).toHaveLength(3);
    expect(model.links).toHaveLength(2);
    const unicast = model.links.find((l) => !l.group)!;
    expect(unicast.forward?.frames).toBe(600);
    expect(unicast.reverse?.frames).toBe(4);
    expect(unicast.frames).toBe(604);
    expect(unicast.protocols).toEqual(["SOME/IP", "SD"]);
    expect(unicast.active).toBe(true);
    expect(unicast.tooltip).toContain("camera → 10.42.0.21: 600 frames");
    expect(unicast.tooltip).toContain("CameraObjects (0x1101)");
    expect(model.links.find((l) => l.group)?.active).toBe(false);
  });

  it("labels by scenario name, then IP, then MAC; badges the grandmaster", () => {
    const model = buildTopologyModel(FIXTURE, { showGroups: true });
    const cam = model.nodes.find((n) => n.id === "02:00:00:00:00:11")!;
    expect(cam.title).toBe("camera");
    expect(cam.subtitle).toBe("10.42.0.11");
    expect(cam.badges).toContain("GM");
    const fusion = model.nodes.find((n) => n.id === "02:00:00:00:00:21")!;
    expect(fusion.title).toBe("10.42.0.21");
    expect(fusion.subtitle).toBe("02:00:00:00:00:21");
    expect(fusion.active).toBe(false);
  });

  it("hides group addresses on request and says so in the caption", () => {
    const model = buildTopologyModel(FIXTURE, { showGroups: false });
    expect(model.nodes.map((n) => n.kind)).toEqual(["station", "station"]);
    expect(model.links).toHaveLength(1);
    expect(model.hiddenGroups).toBe(1);
    expect(model.caption).toBe("2 nodes · 1 group address · 3 links · 1,200 frames");
  });

  it("labels group pills by their group address", () => {
    const model = buildTopologyModel(FIXTURE, { showGroups: true });
    expect(model.nodes.find((n) => n.group)?.title).toBe("IPv4 multicast");
  });

  it("is empty without a snapshot", () => {
    expect(buildTopologyModel(null, { showGroups: true }).nodes).toEqual([]);
  });

  it("lists the details of a node", () => {
    const rows = nodeDetailRows(FIXTURE.nodes[0]!, FIXTURE);
    const get = (label: string) => rows.find((r) => r.label === label)?.value;
    expect(get("Name")).toBe("camera (scenario)");
    expect(get("IPv4")).toBe("10.42.0.11");
    expect(get("Offers")).toBe("CameraObjects (0x1101.1)");
    expect(get("Roles")).toBe("gPTP master");
    expect(get("Peers")).toBe("2");
    expect(serviceLabel({ id: 0xbeef })).toBe("0xBEEF");
  });
});
