import { describe, expect, it } from "vitest";
import { signalSourceLabel } from "./SignalsView";

describe("Signals view source label (GR-017)", () => {
  it("names the recording read whole, or the capture", () => {
    expect(signalSourceLabel(null, false)).toBe("Capture");
    expect(signalSourceLabel("/home/u/RadEAU/recordings/radeau-1.pcapng", true)).toBe("Reading radeau-1.pcapng…");
    expect(signalSourceLabel("C:\\rec\\radeau-2.pcapng", false)).toBe("Recording radeau-2.pcapng · whole file");
  });
});
