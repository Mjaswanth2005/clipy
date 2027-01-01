import { describe, expect, it } from "vitest";
import type { LocalRecordingProgressDto } from "../src/lib/bridge";
import { localStageLabel } from "../src/lib/localStage";
import { englishT } from "../src/lib/messages";

const line = (status: Partial<LocalRecordingProgressDto>, device = "Mac") =>
  localStageLabel(
    { id: "a", stage: "transcribing", message: "", directory: "/a", arec_path: null, ...status },
    englishT,
    device,
  );

describe("the recorder's line while a Local recording is transcribed", () => {
  it("names Clipy cloud or the provider that has the audio", () => {
    expect(line({ transcriber: { by: "cloud", service: "Clipy cloud" } })).toBe("Transcribing with Clipy cloud…");
    expect(line({ transcriber: { by: "cloud", service: "OpenRouter" } }, "PC")).toBe("Transcribing with OpenRouter…");
  });

  it("says so when the service is asked again", () => {
    expect(line({ transcriber: { by: "cloud", service: "Clipy cloud", retrying: true } })).toBe(
      "Clipy cloud didn't answer, trying again…",
    );
  });

  it("names this computer only when it does the work", () => {
    expect(line({ transcriber: { by: "device" } })).toBe("Transcribing on this Mac…");
    expect(line({ transcriber: { by: "device" } }, "computer")).toBe("Transcribing on this computer…");
    expect(line({ transcriber: { by: "device", instead_of: "Clipy cloud" } })).toBe(
      "Clipy cloud isn't available, using this Mac…",
    );
    expect(line({ transcriber: { by: "download" } }, "PC")).toBe("Downloading the speech model…");
  });

  it("claims no place when nothing transcribes, or an older status says nothing", () => {
    expect(line({})).toBe("Transcribing…");
    expect(line({ transcriber: null })).toBe("Transcribing…");
  });

  it("keeps the other stages", () => {
    expect(line({ stage: "ready", arec_copied: true })).toBe("AREC ready · path copied");
    expect(line({ stage: "failed", message: "Disk full" })).toBe("Disk full");
  });
});
