import { describe, expect, it } from "vitest";

import {
  captureSettingsKey,
  destinationNeedsMac,
  exportFileName,
  importPresetName,
  initialRestbusTarget,
  isIpv4,
  isMac,
  openRestoreNotes,
  parseCaptureSettings,
  presetNameError,
  presetSummary,
} from "./savedSettings";

describe("saved capture source (VU-031)", () => {
  it("VU-031: reads a stored source and tolerates missing or unknown fields", () => {
    const c = parseCaptureSettings({ sourceKind: "pcap", pcapPath: "/a.pcap", pcapPace: "fast", extra: 1 });
    expect(c).toEqual({
      sourceKind: "pcap",
      simAddr: "",
      pcapPath: "/a.pcap",
      pcapPace: "fast",
      pcapStreamAddr: "",
      liveInterfaceId: "",
      liveFilter: "",
      relayAddr: "",
      relayInterface: "",
      relayFilter: "",
      relayRules: "",
      canChannels: [],
      canRates: {},
    });
    expect(parseCaptureSettings({ sourceKind: "pcap", pcapPace: "warp" })?.pcapPace).toBe("realtime");
    expect(parseCaptureSettings(null)).toBeNull();
    expect(parseCaptureSettings("live")).toBeNull();
    expect(parseCaptureSettings({ sourceKind: "modem" })).toBeNull();
    // CN-043: the chosen CAN channels are kept; anything that is not a name is not.
    expect(
      parseCaptureSettings({ sourceKind: "can", canChannels: ["can0", 2, "vcan0"] })?.canChannels,
    ).toEqual(["can0", "vcan0"]);
  });

  it("VU-031: the key changes only with the source fields", () => {
    const a = parseCaptureSettings({ sourceKind: "live", liveInterfaceId: "eth0" });
    const b = parseCaptureSettings({ sourceKind: "live", liveInterfaceId: "eth1" });
    expect(a && b).toBeTruthy();
    if (!a || !b) return;
    expect(captureSettingsKey(a)).toBe(captureSettingsKey({ ...a }));
    expect(captureSettingsKey(a)).not.toBe(captureSettingsKey(b));
  });

  it("CP-030: the remote relay source and its rules are kept too", () => {
    const r = parseCaptureSettings({
      sourceKind: "remote",
      relayAddr: "127.0.0.1:47800",
      relayInterface: "eth1",
      relayRules: "drop udp dport 50000\nheaders avtp",
    });
    expect(r).toMatchObject({ sourceKind: "remote", relayInterface: "eth1", relayFilter: "" });
    if (!r) return;
    expect(captureSettingsKey(r)).not.toBe(
      captureSettingsKey({ ...r, relayRules: "headers avtp" }),
    );
  });

  it("VU-031: a saved rest-bus target comes back unless its interface is gone", () => {
    expect(initialRestbusTarget(null, [])).toBeNull();
    expect(initialRestbusTarget({ kind: "virtual" }, [])).toEqual({ kind: "virtual" });
    const remote = { kind: "remote" as const, address: "127.0.0.1:47801" };
    expect(initialRestbusTarget(remote, [])).toEqual(remote);
    const nic = { kind: "interface" as const, interfaceId: "eth1" };
    expect(initialRestbusTarget(nic, ["eth0", "eth1"])).toEqual(nic);
    expect(initialRestbusTarget(nic, ["eth0"])).toBeNull();
    expect(initialRestbusTarget(nic, null)).toEqual(nic);
  });
});

describe("rest-bus presets (RB-024, RB-025)", () => {
  it("RB-024: preset names follow the core's file-name rule", () => {
    expect(presetNameError("Radar bench")).toBeNull();
    expect(presetNameError("HIL_2026-12.v2")).toBeNull();
    expect(presetNameError("Prüfstand")).toBeNull();
    for (const bad of ["", "  ", "../up", ".hidden", "a/b", "x".repeat(65)]) {
      expect(presetNameError(bad), bad).not.toBeNull();
    }
  });

  it("RB-024: the list summary names messages, nodes and the save time", () => {
    const p = {
      name: "A",
      path: "/c/A.json",
      title: null,
      messages: 1,
      nodes: 2,
      modifiedMs: Date.UTC(2026, 11, 5, 6, 14),
      error: null,
    };
    expect(presetSummary(p, "en-GB")).toMatch(/^1 message · 2 nodes · 5 Dec 2026/);
    expect(presetSummary({ ...p, error: "bad json" })).toBe("does not load");
  });

  it("RB-025: the export file is named after the config", () => {
    expect(exportFileName("Catalog rest-bus")).toBe("Catalog-rest-bus.json");
    expect(exportFileName(null)).toBe("rest-bus.json");
    expect(exportFileName(" / ")).toBe("rest-bus.json");
  });

  it("RB-027: an imported file is offered under its own name, made valid", () => {
    expect(importPresetName("/home/me/bench/Radar bench.json")).toBe("Radar bench");
    expect(importPresetName("C:\\Users\\me\\zonal.v2.JSON")).toBe("zonal.v2");
    expect(importPresetName("/tmp/a$b (copy).json")).toBe("a b copy");
    expect(importPresetName("/tmp/.hidden.json")).toBe("hidden");
    expect(presetNameError(importPresetName("/tmp/a$b (copy).json"))).toBeNull();
  });
});

describe("add from catalog sender and destination (RB-026)", () => {
  it("RB-026: MAC and IPv4 checks; unicast destinations need a MAC", () => {
    expect(isMac("02:52:41:44:00:01")).toBe(true);
    expect(isMac("02-52-41-44-00-0A")).toBe(true);
    expect(isMac("02:52:41:44:00")).toBe(false);
    expect(isIpv4("10.0.0.7")).toBe(true);
    expect(isIpv4("10.0.0.256")).toBe(false);
    expect(isIpv4("10.0.0")).toBe(false);
    expect(destinationNeedsMac("239.192.0.1")).toBe(false);
    expect(destinationNeedsMac("255.255.255.255")).toBe(false);
    expect(destinationNeedsMac("10.0.0.42")).toBe(true);
  });
});

describe("restore notes (VU-040)", () => {
  const note = "Plotted signals not in the network description any more: ";
  const other = "The saved recording folder is gone";

  it("VU-040: a signal that is plotted again leaves the note, the others stay", () => {
    const notes = [other, note + "Bus.Motion.AccelX, Svc.Ev.Gone"];
    expect(openRestoreNotes(notes, new Set())).toEqual(notes);
    expect(openRestoreNotes(notes, new Set(["Bus.Motion.AccelX"]))).toEqual([other, note + "Svc.Ev.Gone"]);
    expect(openRestoreNotes(notes, new Set(["Bus.Motion.AccelX", "Svc.Ev.Gone"]))).toEqual([other]);
  });
});
