/** Test fixture: a three-node topology snapshot (camera, fusion, SD multicast). */
import type { TopologyNode, TopologySnapshot } from "./desktop";

function node(id: string, extra: Partial<TopologyNode> = {}): TopologyNode {
  return {
    id,
    kind: "station",
    name: null,
    nameSource: null,
    ips: [],
    vlans: [],
    framesTx: 0,
    bytesTx: 0,
    framesRx: 0,
    bytesRx: 0,
    firstS: 0,
    lastS: 10,
    protocols: [],
    offers: [],
    consumes: [],
    roles: [],
    ...extra,
  };
}

export const FIXTURE: TopologySnapshot = {
  revision: 3,
  frames: 1200,
  lastS: 10,
  droppedNodes: 0,
  droppedEdges: 0,
  nodes: [
    node("02:00:00:00:00:11", {
      name: "camera",
      nameSource: "scenario",
      ips: ["10.42.0.11"],
      offers: [{ id: 0x1101, instance: 1, name: "CameraObjects" }],
      roles: ["gPTP master"],
      framesTx: 900,
      bytesTx: 90_000,
      protocols: ["SOME/IP", "SD", "gPTP"],
    }),
    node("02:00:00:00:00:21", { ips: ["10.42.0.21"], lastS: 3, framesRx: 600, consumes: [{ id: 0x1101 }] }),
    node("01:00:5e:74:e0:f5", { kind: "multicast", name: "IPv4 multicast", nameSource: "well-known" }),
  ],
  edges: [
    {
      from: "02:00:00:00:00:11",
      to: "02:00:00:00:00:21",
      frames: 600,
      bytes: 60_000,
      protocols: ["SOME/IP"],
      vlans: [],
      services: [{ id: 0x1101, name: "CameraObjects" }],
      firstS: 0,
      lastS: 9.5,
    },
    {
      from: "02:00:00:00:00:21",
      to: "02:00:00:00:00:11",
      frames: 4,
      bytes: 400,
      protocols: ["SD"],
      vlans: [],
      services: [],
      firstS: 0,
      lastS: 2,
    },
    {
      from: "02:00:00:00:00:11",
      to: "01:00:5e:74:e0:f5",
      frames: 10,
      bytes: 900,
      protocols: ["SD"],
      vlans: [],
      services: [],
      firstS: 0,
      lastS: 5,
    },
  ],
};
