import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { IntlProvider } from "use-intl";
import { describe, expect, it } from "vitest";
import desktop from "../src/vendor/i18n/messages/en/desktop.json";
import {
  PendingUploads,
  isPendingUpload,
  needsAttention,
  pendingUploadStatus,
  type PendingRecording,
} from "../src/components/recorder/PendingUploads";
import { englishT } from "../src/lib/messages";
import { insideSentence } from "../src/lib/recoveryError";

function saved(pending: Partial<PendingRecording["pending"]>): PendingRecording {
  return {
    recording_id: pending.state ?? "waiting",
    bytes: 4_000_000,
    updated_at_ms: 0,
    expires_at_ms: 0,
    pending: { state: "waiting", uploaded_bytes: 0, message: null, ...pending },
  };
}

function render(recordings: PendingRecording[]): string {
  const nothing = () => {};
  return renderToStaticMarkup(
    createElement(
      IntlProvider,
      { locale: "en", messages: { desktop }, timeZone: "UTC" } as never,
      createElement(PendingUploads, {
        recordings,
        finished: [{ video_id: "v", public_id: "p", url: "https://clipy.online/video/p" }],
        formatAge: () => "2 min ago",
        onUpload: nothing,
        onDiscard: nothing,
        onDismissFinished: nothing,
        onError: nothing,
      }),
    ),
  );
}

describe("recordings waiting to upload", () => {
  it("tells them apart from a recording a crash left behind", () => {
    expect(isPendingUpload(saved({}))).toBe(true);
    const crashed = { ...saved({}), pending: null };
    expect(isPendingUpload(crashed)).toBe(false);
    expect(needsAttention(crashed)).toBe(true);
  });

  it("asks nothing of the user while it can upload by itself", () => {
    expect(needsAttention(saved({ state: "waiting" }))).toBe(false);
    expect(needsAttention(saved({ state: "uploading" }))).toBe(false);
    expect(needsAttention(saved({ state: "held" }))).toBe(true);
    expect(needsAttention(saved({ state: "refused" }))).toBe(true);
    expect(render([saved({ state: "waiting" })])).not.toContain(">Upload<");
    expect(render([saved({ state: "held" })])).toContain(">Upload<");
  });

  it("says how each one stands", () => {
    expect(pendingUploadStatus(saved({ state: "uploading", uploaded_bytes: 1_000_000 }), englishT)).toBe("Uploading, 25%");
    expect(pendingUploadStatus(saved({}), englishT)).toBe("Waiting to upload");
    expect(pendingUploadStatus(saved({ state: "held" }), englishT)).toBe("Upload stopped");
    expect(pendingUploadStatus(saved({ state: "refused", message: "Your trial is over." }), englishT)).toBe(
      "Your trial is over.",
    );
  });

  it("offers the link of one that arrived", () => {
    const html = render([]);
    expect(html).toContain("Your recording is on Clipy");
    expect(html).toContain("Copy link");
    expect(html).not.toContain("waiting to upload");
  });
});

describe("a reason inside a longer sentence", () => {
  it("does not end twice", () => {
    expect(insideSentence("Clipy couldn't be reached. Try again.")).toBe("Clipy couldn't be reached. Try again");
    expect(insideSentence("接続できません。")).toBe("接続できません");
  });
});
