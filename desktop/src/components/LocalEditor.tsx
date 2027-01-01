import { useCallback, useEffect, useId, useMemo, useRef, useState, type CSSProperties, type KeyboardEvent as ReactKeyboardEvent, type PointerEvent as ReactPointerEvent, type ReactNode } from "react";
import { writeText } from "@tauri-apps/plugin-clipboard-manager";
import { useTranslations } from "use-intl";
import {
  askLocalEdit,
  cancelLocalEdit,
  chooseLocalEditMusic,
  findLocalEditFillers,
  handOverLocalEdit,
  localEditAgents,
  lookLocalEdit,
  onLocalEditAgent,
  onLocalEditProgress,
  readLocalEdit,
  saveLocalEdit,
  showLocalEdit,
  showLocalViewer,
  showSettingsWindow,
  type LocalEditAgent,
  type LocalEditAgentChange,
  type LocalEditAnswerDto,
  type LocalEditDto,
  type LocalEditLookDto,
} from "../lib/bridge";
import { clock } from "../lib/clock";
import {
  MIN_EDITED_MS,
  MIN_HAND_CUT_MS,
  addStep,
  againAt,
  applyAnswer,
  begin,
  bringBack,
  cameraAt,
  chosenNow,
  cutByHand,
  cutsOf,
  editedAt,
  editedMs,
  editedTitle,
  flip,
  innerCuts,
  justCut,
  keepOnly,
  skipCut,
  trimTo,
  undoSteps,
  volumeAt,
  type EditChoices,
  type EditHistory,
  type EditSpan,
  type EditStep,
  type FoundParts,
} from "../lib/localEdit";
import { useRecordingVideoSrc } from "../lib/recordingVideo";
import { Icon, InfoTip, Menu, Notice, Switch } from "./recorder/ui";

/** A press that moves less than this is a click, not a drag. */
const DRAG_PX = 4;
const ZOOMS = [1, 2, 4, 8, 16, 32];
/** No closer than this much of the recording across the window. */
const CLOSEST_MS = 8_000;

/** Names, the same in every language. */
const AGENTS: Record<LocalEditAgent, string> = { claudeCode: "Claude Code", claudeApp: "Claude", codex: "Codex" };

type Fillers = { state: "unasked" | "listening" } | { state: "found"; parts: EditSpan[] };

/**
 * Trim a local recording, take out its pauses and "um"s, and save the result
 * as a new one. The video plays as it will be: cut parts are skipped.
 */
export function LocalEditor({ id, title, videoPath, onClose }: { id: string; title: string; videoPath: string; onClose: () => void }) {
  const t = useTranslations("desktop.viewer.edit");
  const videoSrc = useRecordingVideoSrc(videoPath);
  const [recording, setRecording] = useState<LocalEditDto | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [history, setHistory] = useState<EditHistory | null>(null);
  const choices = history && chosenNow(history);
  const [fillers, setFillers] = useState<Fillers>({ state: "unasked" });
  const [position, setPosition] = useState(0);
  const [playing, setPlaying] = useState(false);
  const [saving, setSaving] = useState<number | null>(null);
  const [wish, setWish] = useState("");
  const [asking, setAsking] = useState(false);
  /** What the model said about its last answer. */
  const [said, setSaid] = useState<string | null>(null);
  /** The last change of the person's own agent that is in `chosen`. */
  const [turn, setTurn] = useState(0);
  const [addingMusic, setAddingMusic] = useState(false);
  const [look, setLook] = useState<LocalEditLookDto | null>(null);
  /** Stays while the next look is worked out, so that a change does not stop the music. */
  const [heard, setHeard] = useState<{ path: string; music: LocalEditLookDto["music"] } | null>(null);
  /** Goes up when the person moves to another moment. */
  const [jumps, setJumps] = useState(0);
  const video = useRef<HTMLVideoElement | null>(null);
  const cancelled = useRef(false);

  useEffect(() => {
    let current = true;
    readLocalEdit(id)
      .then((read) => {
        if (!current) return;
        setRecording(read);
        setHistory(begin(read.durationMs, read.nextChange));
      })
      .catch((err) => {
        if (current) setError(String(err));
      });
    const progress = onLocalEditProgress((event) => {
      if (event.id === id) setSaving((now) => (now === null ? null : event.progress));
    });
    return () => {
      current = false;
      void progress.then((stop) => stop()).catch(() => {});
      void cancelLocalEdit(id).catch(() => {});
      void showLocalEdit(id, null).catch(() => {});
    };
  }, [id]);

  const durationMs = recording?.durationMs ?? 0;
  const found = useMemo(
    () => ({ silences: recording?.silences ?? [], fillers: fillers.state === "found" ? fillers.parts : [] }),
    [recording, fillers],
  );
  const cuts = useMemo(() => (choices ? cutsOf(choices, found, durationMs) : []), [choices, found, durationMs]);
  const leftMs = editedMs(cuts, durationMs);

  const captions = choices?.captions ?? false;
  const zoom = choices?.zoom ?? false;
  const music = choices?.music ?? null;
  useEffect(() => {
    setLook(null);
    if (!captions && !zoom && !music) return;
    let current = true;
    // A handle that is being moved, or a video that is too short to show.
    const wait = window.setTimeout(() => {
      lookLocalEdit(id, cuts, { captions, zoom, music })
        .then((next) => {
          if (!current) return;
          setLook(next);
          setHeard(music && { path: music.path, music: next.music });
        })
        .catch(() => {});
    }, 150);
    return () => {
      current = false;
      window.clearTimeout(wait);
    };
  }, [id, cuts, captions, zoom, music]);

  // `parts`: what was found, when it is newer than the last render.
  const change = useCallback((make: EditStep["make"], byAgent = false, parts: FoundParts = found) => {
    setHistory((before) => before && addStep(before, make, parts, durationMs, byAgent));
  }, [found, durationMs]);
  const undo = useCallback((ids: number[] | null = null) => {
    setHistory((before) => before && undoSteps(before, ids, found, durationMs));
  }, [found, durationMs]);

  const seek = useCallback((ms: number) => {
    if (video.current) video.current.currentTime = ms / 1000;
    setPosition(ms);
    setJumps((count) => count + 1);
  }, []);

  const togglePlay = useCallback(() => {
    const player = video.current;
    if (!player || !choices) return;
    if (!player.paused) {
      player.pause();
      return;
    }
    // From the end, or from a cut that ends the video, play from the start.
    const from = skipCut(player.currentTime * 1000, cuts, durationMs);
    if (from === null || from >= choices.trim.endMs - 50) seek(skipCut(0, cuts, durationMs) ?? 0);
    void player.play().catch(() => {});
  }, [choices, cuts, durationMs, seek]);

  // `timeupdate` comes four times a second, too late to skip a cut before
  // its first word is heard.
  useEffect(() => {
    if (!playing) return;
    let frame = 0;
    const step = () => {
      const player = video.current;
      if (player && !player.seeking) {
        const now = player.currentTime * 1000;
        const next = skipCut(now, cuts, durationMs);
        if (next === null) player.pause();
        else if (next !== now) player.currentTime = next / 1000;
        setPosition(next ?? now);
      }
      frame = window.requestAnimationFrame(step);
    };
    frame = window.requestAnimationFrame(step);
    return () => window.cancelAnimationFrame(frame);
  }, [playing, cuts, durationMs]);

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (saving !== null || event.defaultPrevented) return;
      if ((event.metaKey || event.ctrlKey) && !event.shiftKey && event.key.toLowerCase() === "z") {
        event.preventDefault();
        undo();
      } else if (event.key === " " && !(event.target instanceof Element && event.target.closest("button, input"))) {
        event.preventDefault();
        togglePlay();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [saving, togglePlay, undo]);

  const cutFillers = async (on: boolean) => {
    if (!choices || fillers.state === "listening") return;
    if (!on || fillers.state === "found") {
      change((now) => flip(now, "cutFillers", on, found));
      return;
    }
    setFillers({ state: "listening" });
    setError(null);
    try {
      const parts = await findLocalEditFillers(id);
      setFillers({ state: "found", parts });
      if (parts.length > 0) {
        const heardNow = { ...found, fillers: parts };
        change((now) => flip(now, "cutFillers", true, heardNow), false, heardNow);
      }
    } catch (err) {
      setFillers({ state: "unasked" });
      setError(String(err));
    }
  };

  /** Makes the changes of a model or an agent, as one step to undo. */
  const take = async (answer: LocalEditAnswerDto, byAgent = false): Promise<string | null> => {
    if (!recording) return null;
    let parts = found.fillers;
    if (answer.fillers && fillers.state !== "found" && recording.findsFillers) {
      parts = await findLocalEditFillers(id);
      setFillers({ state: "found", parts });
    }
    const now = { silences: recording.silences, fillers: parts };
    const can = { ...answer, captions: recording.noCaptions ? null : answer.captions, zoom: recording.noZoom ? null : answer.zoom };
    let adds = false;
    if (answer.undo) {
      if (!history?.steps.length) return null;
      undo();
    } else {
      const make: EditStep["make"] = (last) => applyAnswer(last, can, now);
      change(make, byAgent, now);
      adds = history !== null && addStep(history, make, now, durationMs).nextId > history.nextId;
    }
    // Rust cannot tell the model that this computer finds no ums.
    const missed = [
      answer.fillers && !recording.findsFillers && t("ai.umsStay"),
      answer.captions && recording.noCaptions && `${t("captions")}: ${why(recording.noCaptions, "noWords")}.`,
      answer.zoom && recording.noZoom && `${t("zoom")}: ${why(recording.noZoom, "noClicks")}.`,
    ];
    return [...missed, answer.say].filter(Boolean).join(" ") || (byAgent && adds ? t("agent.changed") : null);
  };

  const ask = async () => {
    const wanted = wish.trim();
    if (!wanted || asking || !choices || !recording) return;
    cancelled.current = false;
    setAsking(true);
    setError(null);
    setSaid(null);
    try {
      setSaid(await take(await askLocalEdit(id, wanted, cuts)));
      setWish("");
    } catch (err) {
      if (!cancelled.current) setError(String(err));
    } finally {
      setAsking(false);
    }
  };

  const fromAgent = async (change: LocalEditAgentChange) => {
    if (change.id !== id) return;
    try {
      if (change.answer) setSaid(await take(change.answer, true));
      else if (history && undoSteps(history, change.undo, found, durationMs) !== history) {
        undo(change.undo);
        setSaid(t("agent.undid"));
      }
      setTurn(change.turn);
    } catch (err) {
      setError(String(err));
    }
  };
  const agentChange = useRef(fromAgent);
  useEffect(() => {
    agentChange.current = fromAgent;
  });
  useEffect(() => {
    const changes = onLocalEditAgent((change) => void agentChange.current(change));
    return () => {
      void changes.then((stop) => stop()).catch(() => {});
    };
  }, []);

  const addMusic = async () => {
    cancelled.current = false;
    setAddingMusic(true);
    setError(null);
    try {
      const added = await chooseLocalEditMusic(id);
      if (added) change((now) => ({ ...now, music: added }));
    } catch (err) {
      if (!cancelled.current) setError(String(err));
    } finally {
      setAddingMusic(false);
    }
  };

  const handOver = async (agent: LocalEditAgent | null) => {
    setError(null);
    try {
      const text = await handOverLocalEdit(id, agent, wish);
      if (text !== null) await writeText(text);
      // The agent has it now.
      if (agent) setWish("");
      setSaid(agent ? t("agent.opened", { name: AGENTS[agent] }) : t("agent.copied"));
    } catch (err) {
      setError(String(err));
    }
  };

  const why = (missing: "nothing" | "drawn", nothing: "noWords" | "noClicks") => t(missing === "drawn" ? "alreadyIn" : nothing);

  const save = async () => {
    video.current?.pause();
    cancelled.current = false;
    setError(null);
    setSaving(0);
    try {
      const made = await saveLocalEdit(id, cuts, { captions, zoom, music }, editedTitle(title, t("titleSuffix")));
      await showLocalViewer(made);
      onClose();
    } catch (err) {
      if (!cancelled.current) setError(String(err));
      setSaving(null);
    }
  };
  const stopSaving = () => {
    cancelled.current = true;
    void cancelLocalEdit(id).catch(() => {});
  };

  const changed = cuts.length > 0 || captions || zoom || music !== null;
  const last = history && justCut(history);
  const busy = saving !== null;

  // An agent that was given this recording reads this.
  const steps = history?.steps;
  const canUndo = steps !== undefined && steps.length > 0;
  const occupied = busy || asking || addingMusic || fillers.state === "listening";
  useEffect(() => {
    if (!steps) return;
    const changes = steps.map(({ id, byAgent, did }) => ({ id, byAgent, ...did }));
    void showLocalEdit(id, { cuts, captions, zoom, music: music?.name ?? null, changes, busy: occupied, turn }).catch(() => {});
  }, [id, steps, cuts, captions, zoom, music, occupied, turn]);

  return (
    <main className="flex h-screen flex-col overflow-hidden bg-surface text-ink-text">
      <header className="flex items-center gap-3 border-b border-subtle px-6 py-3">
        <button
          type="button"
          onClick={onClose}
          disabled={busy}
          className="inline-flex shrink-0 items-center gap-1 rounded-full py-2 pl-2 pr-4 text-[13px] font-semibold text-ink-secondary hover:bg-row hover:text-ink-text disabled:opacity-50"
        >
          <Icon name="chevronLeft" size={16} />
          {t("close")}
        </button>
        <p className="min-w-0 flex-1 truncate text-[15px] font-semibold" title={title}>{title}</p>
        {busy ? (
          <>
            <div role="progressbar" aria-label={t("saving")} aria-valuenow={Math.round(saving * 100)} aria-valuemin={0} aria-valuemax={100} className="h-1.5 w-40 overflow-hidden rounded-full bg-row">
              <div className="h-full rounded-full bg-flash-500 transition-[width]" style={{ width: `${saving * 100}%` }} />
            </div>
            <span className="text-[13px] tabular-nums text-ink-secondary">{t("saving")}</span>
            <button type="button" onClick={stopSaving} className="rounded-full bg-row px-4 py-2 text-[13px] font-semibold hover:bg-row-hover">
              {t("cancel")}
            </button>
          </>
        ) : (
          <>
            <span className="text-[12px] text-ink-secondary">{t("originalStays")}</span>
            <button
              type="button"
              onClick={() => void save()}
              disabled={!changed || leftMs < MIN_EDITED_MS}
              className="clipy-press rounded-full bg-flash-500 px-5 py-2 text-[13px] font-bold text-white shadow-action hover:bg-flash-600 disabled:opacity-50"
            >
              {t("save")}
            </button>
          </>
        )}
      </header>

      {music && <Music key={music.path} path={music.path} heard={heard?.path === music.path ? heard.music : null} position={position} cuts={cuts} jumps={jumps} playing={playing} />}
      <Picture look={look} at={editedAt(position, cuts)}>
        {(style, onSize) => (
          <video
            ref={video}
            src={videoSrc}
            playsInline
            onClick={togglePlay}
            onLoadedMetadata={(event) => onSize(event.currentTarget)}
            onPlay={() => setPlaying(true)}
            onPause={() => setPlaying(false)}
            onEnded={() => setPlaying(false)}
            className="h-full w-full cursor-pointer object-contain"
            style={style}
          />
        )}
      </Picture>

      <div className="border-t border-subtle px-6 pb-5 pt-4">
        {error && <div className="mb-3"><Notice tone="error">{error}</Notice></div>}
        {!recording || !choices ? (
          !error && (
            <p role="status" className="flex h-[148px] items-center justify-center gap-2 text-[13px] text-ink-secondary">
              <span className="clipy-boot-spinner" aria-hidden="true" />
              {t("reading")}
            </p>
          )
        ) : (
          <fieldset disabled={busy} className="min-w-0">
            <Timeline
              peaks={recording.peaks}
              durationMs={durationMs}
              cuts={cuts}
              choices={choices}
              position={position}
              playing={playing}
              onPlay={togglePlay}
              onSeek={seek}
              onChange={change}
              onKeepOnly={last && (() => change(keepOnly(history, last)))}
              labels={{
                before: editedAt(position, cuts),
                after: leftMs,
              }}
            />
            <div className="mt-4 flex flex-wrap items-center gap-x-8 gap-y-3">
              <Cleaner
                name={t("silences")}
                more={t("silencesMore")}
                checked={choices.cutSilences}
                disabled={found.silences.length === 0}
                status={found.silences.length === 0 ? t("noSilences") : t("found", { count: found.silences.length })}
                onChange={(on) => change((now) => flip(now, "cutSilences", on, found))}
              />
              <Cleaner
                name={t("fillers")}
                more={t("fillersMore")}
                checked={choices.cutFillers}
                busy={fillers.state === "listening"}
                disabled={!recording.findsFillers || (fillers.state === "found" && fillers.parts.length === 0)}
                status={
                  !recording.findsFillers
                    ? recording.peaks.length === 0 ? t("noSound") : t("needsModel")
                    : fillers.state === "listening"
                      ? t("listening")
                      : fillers.state === "found"
                        ? fillers.parts.length === 0 ? t("noFillers") : t("found", { count: fillers.parts.length })
                        : null
                }
                action={!recording.findsFillers && recording.peaks.length > 0 ? { label: t("getModel"), run: () => void showSettingsWindow("transcription").catch(() => {}) } : undefined}
                onChange={(on) => void cutFillers(on)}
              />
              <Cleaner
                name={t("captions")}
                more={t("captionsMore")}
                checked={captions}
                disabled={recording.noCaptions !== null}
                status={recording.noCaptions && why(recording.noCaptions, "noWords")}
                onChange={(on) => change((now) => ({ ...now, captions: on }))}
              />
              <Cleaner
                name={t("zoom")}
                more={t("zoomMore")}
                checked={zoom}
                disabled={recording.noZoom !== null}
                status={recording.noZoom && why(recording.noZoom, "noClicks")}
                onChange={(on) => change((now) => ({ ...now, zoom: on }))}
              />
              <Cleaner
                name={t("music")}
                more={t("musicMore")}
                checked={music !== null}
                busy={addingMusic}
                disabled={recording.hasMusic}
                status={recording.hasMusic ? t("alreadyIn") : addingMusic ? t("musicAdding") : (music?.name ?? null)}
                onChange={(on) => (on ? void addMusic() : change((now) => ({ ...now, music: null })))}
              />
              <div className="ml-auto flex items-center gap-3">
                {canUndo && (
                  <button type="button" onClick={() => undo()} className="rounded-full px-3 py-1.5 text-[13px] font-semibold text-ink-secondary hover:bg-row hover:text-ink-text">
                    {t("undo")}
                  </button>
                )}
                <p aria-live="polite" className="text-[14px] font-semibold tabular-nums">
                  {cuts.length > 0 ? t("becomes", { before: clock(durationMs), after: clock(leftMs) }) : clock(durationMs)}
                </p>
              </div>
            </div>
            <Asker
              ai={recording.ai}
              wish={wish}
              asking={asking}
              said={said}
              onWish={setWish}
              onAsk={() => void ask()}
              onStop={() => {
                cancelled.current = true;
                void cancelLocalEdit(id).catch(() => {});
              }}
              onHandOver={(agent) => void handOver(agent)}
            />
          </fieldset>
        )}
      </div>
    </main>
  );
}

/**
 * Plays the music along with the video, as loud as it will be mixed in.
 *
 * It starts at the right place and then runs by itself. The video falls behind
 * a little at every part it skips, and moving the music back to it each time
 * was heard as a stutter. Only a jump, or a change to what comes before this
 * moment, puts it in its place again.
 */
function Music({ path, heard, position, cuts, jumps, playing }: {
  path: string;
  heard: LocalEditLookDto["music"];
  position: number;
  cuts: EditSpan[];
  jumps: number;
  playing: boolean;
}) {
  const src = useRecordingVideoSrc(path);
  const audio = useRef<HTMLAudioElement | null>(null);
  /** What the music was put in its place for. `null` while it stands still or loads. */
  const followed = useRef<{ jumps: number; cuts: EditSpan[] } | null>(null);
  useEffect(() => {
    const player = audio.current;
    if (!player || !heard) {
      player?.pause();
      return;
    }
    const at = editedAt(position, cuts);
    const last = followed.current;
    if (last?.jumps !== jumps || editedAt(position, last.cuts) !== at) {
      const place = (at % heard.lengthMs) / 1000;
      if (Math.abs(player.currentTime - place) > 0.02) player.currentTime = place;
    }
    followed.current = playing && player.readyState > 0 ? { jumps, cuts } : null;
    player.volume = volumeAt(heard.volume, at) * againAt(player.currentTime * 1000, heard.lengthMs, at);
    if (playing && player.paused) void player.play().catch(() => {});
    if (!playing && !player.paused) player.pause();
  }, [heard, position, cuts, jumps, playing, src]);
  return <audio ref={audio} src={src} preload="auto" loop />;
}

/** The video with its zoom and captions, as they will be drawn into it. */
function Picture({
  look,
  at,
  children,
}: {
  look: LocalEditLookDto | null;
  /** On the edited video's clock. */
  at: number;
  children: (style: CSSProperties | undefined, onSize: (video: HTMLVideoElement) => void) => ReactNode;
}) {
  const [ratio, setRatio] = useState<number | null>(null);
  const view = look && cameraAt(look.camera, at);
  const caption = look?.captions.find((cue) => cue.startMs <= at && at < cue.endMs);
  return (
    <section className="flex min-h-0 flex-1 bg-[#0a0d16] p-5">
      <div className="flex min-w-0 flex-1 items-center justify-center" style={{ containerType: "size" }}>
        <div
          className="relative overflow-hidden rounded-xl bg-black"
          style={
            ratio
              ? { width: `min(100cqw, ${100 * ratio}cqh)`, aspectRatio: ratio, containerType: "inline-size" }
              : { width: "100%", height: "100%" }
          }
        >
          {children(
            view ? { transformOrigin: "0 0", transform: `scale(${1 / view.size}) translate(${-100 * view.x}%, ${-100 * view.y}%)` } : undefined,
            (video) => setRatio(video.videoWidth > 0 && video.videoHeight > 0 ? video.videoWidth / video.videoHeight : null),
          )}
          {look && caption && ratio && (
            <p
              className="pointer-events-none absolute inset-x-[7%] text-center font-bold text-white"
              style={{ bottom: `${5 / ratio}cqw`, fontSize: `${100 * look.letters}cqw`, lineHeight: 1.28, fontFamily: "Arial, sans-serif" }}
            >
              <span className="inline-block rounded-[0.35em] bg-black/75 px-[0.55em] py-[0.28em]">{caption.text}</span>
            </p>
          )}
        </div>
      </div>
    </section>
  );
}

/** Tell a model what to cut, in words. Its cuts show up like any other. */
function Asker({
  ai,
  wish,
  asking,
  said,
  onWish,
  onAsk,
  onStop,
  onHandOver,
}: {
  ai: LocalEditDto["ai"];
  wish: string;
  asking: boolean;
  said: string | null;
  onWish: (wish: string) => void;
  onAsk: () => void;
  onStop: () => void;
  onHandOver: (agent: LocalEditAgent | null) => void;
}) {
  const t = useTranslations("desktop.viewer.edit.ai");
  const noteId = useId();
  return (
    <div className="mt-4">
      <form
        onSubmit={(event) => {
          event.preventDefault();
          onAsk();
        }}
        className="flex items-center gap-2 rounded-full border border-strong bg-row py-1 pl-4 pr-1 focus-within:ring-2 focus-within:ring-flash-500/50"
      >
        <Icon name="sparkle" size={16} />
        <input
          type="text"
          value={wish}
          maxLength={2_000}
          disabled={asking}
          aria-label={t("label")}
          aria-describedby={noteId}
          placeholder={t("example")}
          onChange={(event) => onWish(event.target.value)}
          className="min-w-0 flex-1 bg-transparent py-1.5 text-[14px] text-ink-text placeholder:text-ink-muted focus:outline-none disabled:opacity-60"
        />
        {asking ? (
          <button type="button" onClick={onStop} className="rounded-full bg-surface px-4 py-1.5 text-[13px] font-semibold hover:bg-row-hover">
            {t("stop")}
          </button>
        ) : (
          <button
            type="submit"
            disabled={!ai || !wish.trim()}
            className="rounded-full bg-ink-text px-4 py-1.5 text-[13px] font-semibold text-surface disabled:opacity-40"
          >
            {t("ask")}
          </button>
        )}
      </form>
      <div className="mt-1.5 flex items-center gap-1 pl-4 text-[12px] text-ink-secondary">
        <p id={noteId} role="status">
          {ai && asking
            ? t("asking", { name: ai.name })
            : (said ?? (!ai ? t("missing") : ai.onThisComputer ? t("staysHere", { name: ai.name }) : t("sends", { name: ai.name })))}
        </p>
        <InfoTip text={ai?.onThisComputer ? t("moreHere") : t("more")} labelledBy={noteId} />
        <OwnAgent disabled={asking} onHandOver={onHandOver} />
      </div>
    </div>
  );
}

/** Opens the edit in the person's own agent, which changes it from there. */
function OwnAgent({ disabled, onHandOver }: { disabled: boolean; onHandOver: (agent: LocalEditAgent | null) => void }) {
  const t = useTranslations("desktop.viewer.edit.agent");
  const labelId = useId();
  const [open, setOpen] = useState(false);
  const [agents, setAgents] = useState<LocalEditAgent[]>([]);
  const close = useCallback(() => setOpen(false), []);
  useEffect(() => {
    localEditAgents().then(setAgents).catch(() => {});
  }, []);
  return (
    <div className="relative ml-auto flex shrink-0 items-center gap-1">
      <button
        id={labelId}
        type="button"
        disabled={disabled}
        aria-haspopup="menu"
        aria-expanded={open}
        onClick={() => setOpen(true)}
        className="flex items-center gap-1 rounded-full px-3 py-1.5 text-[13px] font-semibold text-ink-secondary hover:bg-row hover:text-ink-text disabled:opacity-40"
      >
        {t("use")}
        <Icon name="chevronDown" size={14} />
      </button>
      <InfoTip text={t("more")} labelledBy={labelId} />
      {open && (
        <div className="absolute bottom-full right-0 h-0 w-[290px]">
          <div className="absolute bottom-1 left-0 right-0 [&>[role=menu]]:static">
            <Menu
              open
              onClose={close}
              ariaLabel={t("use")}
              value=""
              items={[
                ...agents.map((agent) => ({ value: agent as string, label: t("openIn", { name: AGENTS[agent] }) })),
                { value: "copy", label: t("copy"), hint: t("copyHint") },
              ]}
              onSelect={(value) => onHandOver(value === "copy" ? null : (value as LocalEditAgent))}
            />
          </div>
        </div>
      )}
    </div>
  );
}

function Cleaner({
  name,
  more,
  checked,
  disabled,
  busy,
  status,
  action,
  onChange,
}: {
  name: string;
  more: string;
  checked: boolean;
  disabled?: boolean;
  busy?: boolean;
  status: string | null;
  action?: { label: string; run: () => void };
  onChange: (on: boolean) => void;
}) {
  const labelId = useId();
  return (
    <div className="flex items-center gap-2.5">
      <Switch checked={checked} onChange={onChange} disabled={disabled} busy={busy} label={name} />
      <div>
        <div className="flex items-center gap-1">
          <span id={labelId} className="text-[14px] font-semibold">{name}</span>
          <InfoTip text={more} labelledBy={labelId} />
        </div>
        {(status || action) && (
          <p role="status" title={action ? undefined : (status ?? undefined)} className={`text-[12px] tabular-nums text-ink-secondary ${action ? "" : "max-w-[180px] truncate"}`}>
            {status}{" "}
            {action && (
              <button type="button" onClick={action.run} className="font-semibold text-sheet-link hover:underline">
                {action.label}
              </button>
            )}
          </p>
        )}
      </div>
    </div>
  );
}

function Timeline({
  peaks,
  durationMs,
  cuts,
  choices,
  position,
  playing,
  onPlay,
  onSeek,
  onChange,
  onKeepOnly,
  labels,
}: {
  peaks: number[];
  durationMs: number;
  cuts: EditSpan[];
  choices: EditChoices;
  position: number;
  playing: boolean;
  onPlay: () => void;
  onSeek: (ms: number) => void;
  onChange: (make: EditStep["make"]) => void;
  /** Makes a clip of the part that was cut last. */
  onKeepOnly: (() => void) | null;
  /** Where the edited video is, and how long it will be. */
  labels: { before: number; after: number };
}) {
  const t = useTranslations("desktop.viewer.edit");
  const scroller = useRef<HTMLDivElement | null>(null);
  const track = useRef<HTMLDivElement | null>(null);
  const [zoom, setZoom] = useState(0);
  const [drag, setDrag] = useState<EditSpan | null>(null);
  /** The trimmed ends while a handle moves, so that one move is one undo. */
  const [pulled, setPulled] = useState<{ trim: EditSpan; make: EditStep["make"] } | null>(null);
  const start = useRef<{ x: number; ms: number; what: "track" | "startMs" | "endMs" } | null>(null);
  const zooms = ZOOMS.filter((z) => z === 1 || durationMs / z >= CLOSEST_MS);

  const percent = (ms: number) => `${(ms / Math.max(1, durationMs)) * 100}%`;
  const msAt = (clientX: number) => {
    const box = track.current?.getBoundingClientRect();
    if (!box || box.width === 0) return 0;
    return Math.min(durationMs, Math.max(0, ((clientX - box.left) / box.width) * durationMs));
  };

  // Keep the moment being looked at in view while playing and zooming.
  const lastZoom = useRef(zoom);
  useEffect(() => {
    const box = scroller.current;
    if (!box || zoom === 0) return;
    const x = (position / Math.max(1, durationMs)) * box.scrollWidth;
    if (lastZoom.current !== zoom || (playing && (x < box.scrollLeft || x > box.scrollLeft + box.clientWidth - 40))) {
      box.scrollLeft = x - box.clientWidth / 3;
    }
    lastZoom.current = zoom;
  }, [position, playing, zoom, durationMs]);

  const press = (event: ReactPointerEvent, what: "track" | "startMs" | "endMs") => {
    if (event.button !== 0) return;
    event.stopPropagation();
    track.current?.setPointerCapture(event.pointerId);
    start.current = { x: event.clientX, ms: msAt(event.clientX), what };
  };
  const move = (event: ReactPointerEvent) => {
    const from = start.current;
    if (!from) return;
    const ms = msAt(event.clientX);
    if (from.what !== "track") {
      const end = from.what;
      const make = (now: EditChoices) => trimTo(now, end, ms, durationMs);
      const { trim } = make(choices);
      setPulled({ trim, make });
      onSeek(end === "startMs" ? trim.startMs : Math.max(0, trim.endMs - 40));
    } else if (drag || Math.abs(event.clientX - from.x) > DRAG_PX) {
      setDrag({ startMs: Math.min(from.ms, ms), endMs: Math.max(from.ms, ms) });
    }
  };
  const release = (event: ReactPointerEvent) => {
    const from = start.current;
    start.current = null;
    if (!from) return;
    if (from.what !== "track") {
      if (pulled) onChange(pulled.make);
    } else if (drag && drag.endMs - drag.startMs >= MIN_HAND_CUT_MS) {
      const part = { startMs: Math.round(drag.startMs), endMs: Math.round(drag.endMs) };
      onChange((now) => cutByHand(now, part));
    } else {
      onSeek(msAt(event.clientX));
    }
    setDrag(null);
    setPulled(null);
  };
  const abandon = () => {
    start.current = null;
    setDrag(null);
    setPulled(null);
  };
  const nudge = (event: ReactKeyboardEvent, end: "startMs" | "endMs") => {
    const step = { ArrowLeft: -100, ArrowRight: 100, ArrowDown: -1_000, ArrowUp: 1_000 }[event.key];
    if (!step) return;
    event.preventDefault();
    const make = (now: EditChoices) => trimTo(now, end, choices.trim[end] + step, durationMs);
    const { trim } = make(choices);
    onChange(make);
    onSeek(end === "startMs" ? trim.startMs : Math.max(0, trim.endMs - 40));
  };

  const { trim } = pulled ?? choices;
  const wave = useMemo(() => {
    if (peaks.length === 0) return "";
    const top = peaks.map((p, i) => `${i},${(50 - p * 0.46).toFixed(1)}`);
    const bottom = peaks.map((p, i) => `${i},${(50 + p * 0.46).toFixed(1)}`).reverse();
    return `M${top.join("L")}L${bottom.join("L")}Z`;
  }, [peaks]);

  return (
    <div>
      <div className="mb-2 flex items-center gap-3 text-[12px] text-ink-secondary">
        <button
          type="button"
          onClick={onPlay}
          aria-label={playing ? t("pause") : t("play")}
          title={playing ? t("pause") : t("play")}
          className="flex h-9 w-9 shrink-0 items-center justify-center rounded-full bg-row text-ink-text hover:bg-row-hover"
        >
          <svg width="14" height="14" viewBox="0 0 14 14" fill="currentColor" aria-hidden="true">
            {playing ? <path d="M2.5 1.5h3v11h-3zM8.5 1.5h3v11h-3z" /> : <path d="M3 1.2v11.6L12.5 7z" />}
          </svg>
        </button>
        <span className="tabular-nums">{clock(labels.before)} / {clock(labels.after)}</span>
        <span className="min-w-0 flex-1 truncate">
          {onKeepOnly ? (
            <button type="button" onClick={onKeepOnly} className="rounded-full bg-row px-3 py-1.5 font-semibold text-ink-text hover:bg-row-hover">
              {t("keepOnly")}
            </button>
          ) : (
            t("hint")
          )}
        </span>
        {zooms.length > 1 && (
          <span className="flex items-center gap-1">
            {([["zoomOut", -1, "−"], ["zoomIn", 1, "+"]] as const).map(([key, step, sign]) => (
              <button
                key={key}
                type="button"
                onClick={() => setZoom((z) => Math.min(zooms.length - 1, Math.max(0, z + step)))}
                disabled={step < 0 ? zoom === 0 : zoom >= zooms.length - 1}
                aria-label={t(key)}
                title={t(key)}
                className="flex h-7 w-7 items-center justify-center rounded-full bg-row text-[15px] font-semibold text-ink-text hover:bg-row-hover disabled:opacity-40"
              >
                {sign}
              </button>
            ))}
          </span>
        )}
      </div>
      <div ref={scroller} className="overflow-x-auto overflow-y-hidden rounded-xl bg-row">
        <div
          ref={track}
          data-testid="edit-timeline"
          onPointerDown={(event) => press(event, "track")}
          onPointerMove={move}
          onPointerUp={release}
          onPointerCancel={abandon}
          className="relative h-24 cursor-crosshair touch-none select-none"
          style={{ width: `${(zooms[zoom] ?? 1) * 100}%` }}
        >
          <svg className="pointer-events-none absolute inset-0 h-full w-full text-ink-secondary" viewBox={`0 0 ${Math.max(1, peaks.length - 1)} 100`} preserveAspectRatio="none" aria-hidden="true">
            <path d={wave} fill="currentColor" opacity="0.65" />
          </svg>

          {innerCuts(cuts, trim).map((cut) => (
            <button
              key={`${cut.startMs}-${cut.endMs}`}
              type="button"
              onPointerDown={(event) => event.stopPropagation()}
              onClick={() => onChange((now) => bringBack(now, cut))}
              aria-label={t("keepPart", { from: clock(cut.startMs), to: clock(cut.endMs) })}
              title={t("keep")}
              className="absolute inset-y-0 min-w-[3px] cursor-pointer border-x border-flash-500 bg-flash-500/40 hover:bg-flash-500/60 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-sheet-link"
              style={{ left: percent(cut.startMs), width: percent(cut.endMs - cut.startMs) }}
            />
          ))}
          {drag && (
            <div className="pointer-events-none absolute inset-y-0 bg-flash-500/40" style={{ left: percent(drag.startMs), width: percent(drag.endMs - drag.startMs) }} />
          )}

          {/* What the handles leave out. */}
          <div className="pointer-events-none absolute inset-y-0 left-0 bg-surface/75" style={{ width: percent(trim.startMs) }} />
          <div className="pointer-events-none absolute inset-y-0 right-0 bg-surface/75" style={{ width: percent(durationMs - trim.endMs) }} />

          <div className="pointer-events-none absolute inset-y-0 w-0.5 -translate-x-1/2 bg-sheet-link" style={{ left: percent(position) }} />

          {(["startMs", "endMs"] as const).map((end) => (
            <div
              key={end}
              role="slider"
              tabIndex={0}
              aria-label={end === "startMs" ? t("trimStart") : t("trimEnd")}
              aria-valuemin={0}
              aria-valuemax={durationMs}
              aria-valuenow={trim[end]}
              aria-valuetext={clock(trim[end])}
              onPointerDown={(event) => press(event, end)}
              onKeyDown={(event) => nudge(event, end)}
              className={`absolute inset-y-0 flex w-3.5 cursor-ew-resize items-center justify-center bg-ink-text focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-sheet-link ${
                end === "startMs" ? "rounded-l-xl" : "-translate-x-full rounded-r-xl"
              }`}
              style={{ left: percent(trim[end]) }}
            >
              <span className="h-6 w-0.5 rounded-full bg-surface" aria-hidden="true" />
            </div>
          ))}
        </div>
      </div>
    </div>
  );
}
