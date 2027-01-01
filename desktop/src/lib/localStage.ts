import type { LocalRecordingProgressDto } from "./bridge";
import type { DesktopT } from "./messages";

/** The recorder's line for a Local recording that is being worked on. */
export function localStageLabel(status: LocalRecordingProgressDto, t: DesktopT, device: string): string {
  switch (status.stage) {
    case "recording":
      return t("home.localStage.recording");
    case "transcribing":
      return transcribingLabel(status.transcriber, t, device);
    case "selecting":
      return t("home.localStage.selecting");
    case "extracting":
      return t("home.localStage.extracting");
    case "ready":
      // The copy is the part the user cannot see happen, so the line says it
      // happened only when it did.
      return status.arec_copied ? t("home.localStage.readyCopied") : t("home.localStage.ready");
    case "failed":
      return status.message || t("home.localStage.failed");
    default:
      return status.message;
  }
}

/** Says where the work really runs, which can change while it runs. */
function transcribingLabel(by: LocalRecordingProgressDto["transcriber"], t: DesktopT, device: string): string {
  switch (by?.by) {
    case "cloud":
      return t(by.retrying ? "home.localStage.transcribingAgain" : "home.localStage.transcribingWith", {
        service: by.service,
      });
    case "device":
      return by.instead_of
        ? t("home.localStage.transcribingInstead", { service: by.instead_of, device })
        : t("home.localStage.transcribingOnDevice", { device });
    case "download":
      return t("home.localStage.downloadingModel");
    default:
      return t("home.localStage.transcribing");
  }
}
