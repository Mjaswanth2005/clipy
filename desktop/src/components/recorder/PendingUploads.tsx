import { writeText } from "@tauri-apps/plugin-clipboard-manager";
import { open } from "@tauri-apps/plugin-shell";
import { useEffect, useState } from "react";
import { formatRecordingBytes } from "../../lib/byteSize";
import type { RecoverableRecordingDto, ShareLinkDto } from "../../lib/bridge";
import { useDesktopT, type DesktopT } from "../../lib/messages";
import { uploadPercent } from "../UploadToClipy";
import { Icon } from "./ui";

export type PendingRecording = RecoverableRecordingDto & {
  pending: NonNullable<RecoverableRecordingDto["pending"]>;
};

export function isPendingUpload(recording: RecoverableRecordingDto): recording is PendingRecording {
  return recording.pending !== null;
}

/** Only these ask something of the user; the rest upload by themselves. */
export function needsAttention(recording: RecoverableRecordingDto): boolean {
  return !isPendingUpload(recording) || recording.pending.state === "held" || recording.pending.state === "refused";
}

/** What one saved recording's row says about its upload. */
export function pendingUploadStatus({ bytes, pending }: PendingRecording, t: DesktopT): string {
  switch (pending.state) {
    case "uploading":
      return t("home.recovery.uploading", { percent: uploadPercent(pending.uploaded_bytes, bytes) ?? 0 });
    case "waiting":
      return pending.message ?? t("home.recovery.waiting");
    case "held":
      return t("home.recovery.held");
    case "refused":
      return pending.message ?? t("home.recovery.held");
  }
}

/**
 * Recordings that are finished but not on Clipy yet, and the links of those
 * that got there while nobody was waiting for them. The upload itself is
 * Rust's (`src-tauri/src/upload_queue.rs`); this only shows it.
 */
export function PendingUploads({
  recordings,
  finished,
  formatAge,
  onUpload,
  onDiscard,
  onDismissFinished,
  onError,
}: {
  recordings: PendingRecording[];
  finished: ShareLinkDto[];
  formatAge: (updatedAtMs: number) => string;
  onUpload: (recording: PendingRecording) => void;
  onDiscard: (recording: PendingRecording) => void;
  onDismissFinished: (link: ShareLinkDto) => void;
  onError: (message: string) => void;
}) {
  const t = useDesktopT();
  const attention = recordings.some(needsAttention);
  const [opened, setOpened] = useState(false);
  if (recordings.length === 0 && finished.length === 0) return null;
  const expanded = opened || attention;
  const running = recordings.find((recording) => recording.pending.state === "uploading");
  return (
    <section className="w-full rounded-2xl border border-subtle bg-row px-3 py-2">
      {finished.map((link) => (
        <FinishedUpload
          key={link.public_id}
          link={link}
          onDismiss={() => onDismissFinished(link)}
          onError={onError}
        />
      ))}
      {recordings.length > 0 && (
        <button
          type="button"
          aria-expanded={expanded}
          disabled={attention}
          onClick={() => setOpened((open) => !open)}
          className="flex w-full items-center gap-2 py-1 text-left"
        >
          <Icon name="cloudUpload" size={16} className="shrink-0 text-ink-secondary" />
          <span className="min-w-0 flex-1 truncate text-xs font-semibold text-ink-text">
            {running && recordings.length === 1
              ? pendingUploadStatus(running, t)
              : t("home.recovery.waitingTitle", { count: recordings.length })}
          </span>
          {!attention && (
            <Icon name="chevronDown" size={14} className={`shrink-0 text-ink-secondary ${expanded ? "rotate-180" : ""}`} />
          )}
        </button>
      )}
      {expanded && !attention && recordings.length > 0 && (
        <p className="pb-1.5 text-[11px] leading-relaxed text-ink-secondary">{t("home.recovery.waitingBody")}</p>
      )}
      {expanded && (
        <div className="space-y-1.5 pb-1">
          {recordings.map((recording) => (
            <PendingRow
              key={recording.recording_id}
              recording={recording}
              age={formatAge(recording.updated_at_ms)}
              onUpload={() => onUpload(recording)}
              onDiscard={() => onDiscard(recording)}
            />
          ))}
        </div>
      )}
    </section>
  );
}

function PendingRow({
  recording,
  age,
  onUpload,
  onDiscard,
}: {
  recording: PendingRecording;
  age: string;
  onUpload: () => void;
  onDiscard: () => void;
}) {
  const t = useDesktopT();
  const status = pendingUploadStatus(recording, t);
  const attention = needsAttention(recording);
  return (
    <div className="rounded-xl border border-subtle bg-surface px-3 py-2">
      <p className={`line-clamp-3 break-words text-xs font-medium ${attention ? "text-flash-600" : "text-ink-text"}`} title={status}>
        {status}
      </p>
      <div className="mt-1 flex items-center gap-1">
        <p className="min-w-0 flex-1 truncate text-[11px] text-ink-secondary">
          {age} · {formatRecordingBytes(recording.bytes)}
        </p>
        <button
          type="button"
          onClick={onDiscard}
          className="shrink-0 rounded-lg px-2 py-1 text-xs font-medium text-ink-secondary transition-colors hover:bg-row-hover hover:text-ink-text"
        >
          {t("home.recovery.discard")}
        </button>
        {attention && (
          <button
            type="button"
            onClick={onUpload}
            className="shrink-0 rounded-lg bg-flash-500 px-3 py-1 text-xs font-semibold text-white transition-colors hover:bg-flash-600"
          >
            {t("home.recovery.uploadNow")}
          </button>
        )}
      </div>
    </div>
  );
}

function FinishedUpload({
  link,
  onDismiss,
  onError,
}: {
  link: ShareLinkDto;
  onDismiss: () => void;
  onError: (message: string) => void;
}) {
  const t = useDesktopT();
  const [copied, setCopied] = useState(false);
  useEffect(() => {
    if (!copied) return;
    const timer = window.setTimeout(() => setCopied(false), 1800);
    return () => window.clearTimeout(timer);
  }, [copied]);
  return (
    <div className="flex items-center gap-2 px-1 text-xs">
      <p role="status" className="min-w-0 flex-1 font-medium text-ink-text">
        {t("home.recovery.uploaded")}
      </p>
      <button
        type="button"
        className="font-semibold text-flash-600"
        onClick={() => void writeText(link.url).then(() => setCopied(true)).catch((err) => onError(String(err)))}
      >
        {copied ? t("cloudUpload.copied") : t("cloudUpload.copyLink")}
      </button>
      <button
        type="button"
        className="font-semibold text-flash-600"
        onClick={() => void open(link.url).catch((err) => onError(String(err)))}
      >
        {t("cloudUpload.openShort")}
      </button>
      <button
        type="button"
        aria-label={t("home.close")}
        onClick={onDismiss}
        className="flex h-6 w-6 items-center justify-center rounded-full text-ink-secondary hover:bg-row-hover"
      >
        <Icon name="close" size={14} />
      </button>
    </div>
  );
}
