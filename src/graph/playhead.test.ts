/** GR-021: replay playhead position → pixel mapping and visibility. */
import { describe, expect, it } from "vitest";
import type { ReplayInfo, ReplayPosition } from "../runtime/desktop";
import type { ReplaySnapshot } from "../runtime/replayStore";
import { playheadTime, playheadX } from "./playhead";

const PATH = "fixtures/pcap/sensor-fusion-5s.pcap";
const info: ReplayInfo = {
  path: PATH,
  frames: 1000,
  firstTsNs: 1_700_000_000_000_000_000,
  lastTsNs: 1_700_000_005_000_000_000,
  durationNs: 5_000_000_000,
  interfaces: [],
  comment: null,
  cut: false,
};

function replay(state: ReplayPosition["state"] | null, tNs = 0, path = PATH): ReplaySnapshot {
  return {
    info: { ...info, path },
    position:
      state === null ? null : { state, tNs, frame: 0, frames: 1000, durationNs: info.durationNs, speed: 1 },
    opening: false,
    error: null,
  };
}

const rect = { x: 60, y: 10, w: 500, h: 200 };

describe("replay playhead (GR-021)", () => {
  it("maps the replay position, relative to the file's first frame, onto the plot X", () => {
    const t = playheadTime(PATH, replay("playing", 2_500_000_000));
    expect(t).toBe(2.5);
    expect(playheadX(t, { min: 0, max: 5 }, rect)).toBe(60 + 250);
    expect(playheadX(t, { min: 2, max: 3 }, rect)).toBe(60 + 250);
    // Window edges are inside.
    expect(playheadX(0, { min: 0, max: 5 }, rect)).toBe(60);
    expect(playheadX(5, { min: 0, max: 5 }, rect)).toBe(560);
  });

  it("follows a seek: a new position is a new X", () => {
    const a = playheadX(playheadTime(PATH, replay("paused", 1_000_000_000)), { min: 0, max: 5 }, rect);
    const b = playheadX(playheadTime(PATH, replay("paused", 4_000_000_000)), { min: 0, max: 5 }, rect);
    expect(a).toBe(160);
    expect(b).toBe(460);
  });

  it("is not drawn outside the X window", () => {
    const t = playheadTime(PATH, replay("playing", 4_000_000_000));
    expect(playheadX(t, { min: 0, max: 3 }, rect)).toBeNull();
    expect(playheadX(t, { min: 4.5, max: 5 }, rect)).toBeNull();
    expect(playheadX(t, { min: 0, max: 5 }, { ...rect, w: 0 })).toBeNull();
  });

  it("is not drawn for a live source, a closed file, another file or an ended replay", () => {
    // Live capture: the plot reads the ring, not a file.
    expect(playheadTime(null, replay("playing", 1e9))).toBeNull();
    // No replay open.
    expect(playheadTime(PATH, { info: null, position: null, opening: false, error: null })).toBeNull();
    expect(playheadTime(PATH, replay(null))).toBeNull();
    // The plot reads a different recording than the one replaying.
    expect(playheadTime("other.pcapng", replay("playing", 1e9))).toBeNull();
    expect(playheadTime(PATH, replay("ended", info.durationNs))).toBeNull();
  });
});
