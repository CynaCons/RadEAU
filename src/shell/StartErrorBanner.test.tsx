import { describe, expect, it } from "vitest";
import { splitStartError } from "./StartErrorBanner";

describe("VU-045 start error", () => {
  it("keeps a remedy's command apart from its sentence", () => {
    expect(splitStartError("No permission.\nsudo setcap x")).toEqual({ reason: "No permission.", command: "sudo setcap x" });
    expect(splitStartError("connection refused")).toEqual({ reason: "connection refused", command: "" });
  });
});
