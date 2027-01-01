/**
 * The edit screen's one list of cuts. The pauses and the "um"s Clipy found,
 * the parts cut by hand and the trimmed ends all end up in it, and pressing a
 * cut part takes it out again. Pure, so it is tested without a window; Rust
 * (`local/edit/plan.rs`) applies the same rules when it saves.
 */

export interface EditSpan {
  startMs: number;
  endMs: number;
}

export interface EditChoices {
  /** What stays between the two handles. */
  trim: EditSpan;
  cutSilences: boolean;
  cutFillers: boolean;
  /** Cut by dragging across the timeline. */
  byHand: EditSpan[];
  /** Cut by a switch, but brought back by hand. */
  restored: EditSpan[];
  /** Drawn into the picture. */
  captions: boolean;
  zoom: boolean;
  /** Under the whole video. */
  music: EditMusic | null;
}

/** A copy of the person's file, made for this edit, and the file's name. */
export interface EditMusic {
  path: string;
  name: string;
}

export interface FoundParts {
  silences: EditSpan[];
  fillers: EditSpan[];
}

/** What one change did to the edited video, for an agent to know it by. */
export interface EditChange {
  cut: EditSpan[];
  back: EditSpan[];
  /** Absent: as it was. An empty `music` took it off. */
  captions?: boolean;
  zoom?: boolean;
  music?: string;
}

/** One change, which Undo takes back as a whole. */
export interface EditStep {
  /** No other step of this recording gets it while the app runs, so nobody takes back another one than they mean. */
  id: number;
  byAgent: boolean;
  /** Makes the same change again, for when an earlier one is taken back. */
  make: (choices: EditChoices) => EditChoices;
  /** What it left. */
  choices: EditChoices;
  did: EditChange;
}

/** Everything that was chosen, oldest first. */
export interface EditHistory {
  start: EditChoices;
  steps: EditStep[];
  nextId: number;
}

/** Rust refuses less (`MIN_EDITED_MS`). */
export const MIN_EDITED_MS = 1_000;
/** A shorter drag is a click that slipped. */
export const MIN_HAND_CUT_MS = 100;
const MIN_KEEP_MS = 100;

export function untouched(durationMs: number): EditChoices {
  return {
    trim: { startMs: 0, endMs: durationMs },
    cutSilences: false,
    cutFillers: false,
    byHand: [],
    restored: [],
    captions: false,
    zoom: false,
    music: null,
  };
}

export function begin(durationMs: number, nextId = 1): EditHistory {
  return { start: untouched(durationMs), steps: [], nextId };
}

export function chosenNow(history: EditHistory): EditChoices {
  return history.steps.at(-1)?.choices ?? history.start;
}

const MOST_STEPS = 100;

/**
 * One more change. A change that nobody can see makes no step of its own, or
 * the next Undo would seem to do nothing. A cut inside a part that is cut
 * already is kept with the step before it: it shows when that part comes back.
 */
export function addStep(
  history: EditHistory,
  make: EditStep["make"],
  found: FoundParts,
  durationMs: number,
  byAgent = false,
): EditHistory {
  const next = withStep(history, { id: history.nextId, byAgent, make }, found, durationMs);
  if (next.steps.length === history.steps.length) return next;
  const [oldest, ...others] = next.steps;
  const full = next.steps.length > MOST_STEPS;
  return { ...next, ...(full && { start: oldest.choices, steps: others }), nextId: history.nextId + 1 };
}

/**
 * Takes the last change back, or the ones with these ids. The changes after
 * them stay: each is made again without the ones that are gone. That can
 * leave less of the video than Rust saves: then nothing is undone.
 */
export function undoSteps(history: EditHistory, ids: readonly number[] | null, found: FoundParts, durationMs: number): EditHistory {
  const gone = (step: EditStep) => (ids ? ids.includes(step.id) : step === history.steps.at(-1));
  const first = history.steps.findIndex(gone);
  if (first === -1) return history;
  let next = { ...history, steps: history.steps.slice(0, first) };
  for (const later of history.steps.slice(first + 1)) {
    if (!gone(later)) next = withStep(next, later, found, durationMs);
  }
  const left = (edit: EditHistory) => editedMs(cutsOf(chosenNow(edit), found, durationMs), durationMs);
  return ids && left(next) < Math.min(MIN_EDITED_MS, left(history)) ? history : next;
}

function withStep(
  history: EditHistory,
  { id, byAgent, make }: Pick<EditStep, "id" | "byAgent" | "make">,
  found: FoundParts,
  durationMs: number,
): EditHistory {
  const before = chosenNow(history);
  const choices = make(before);
  const [was, is] = [cutsOf(before, found, durationMs), cutsOf(choices, found, durationMs)];
  const switches = ["cutSilences", "cutFillers", "captions", "zoom"] as const;
  if (
    sameSpans(was, is) &&
    sameSpans([before.trim], [choices.trim]) &&
    before.music?.path === choices.music?.path &&
    switches.every((name) => before[name] === choices[name])
  ) {
    if (sameSpans(joinSpans(before.byHand, durationMs), joinSpans(choices.byHand, durationMs))) return history;
    const last = history.steps.at(-1);
    if (!last) return { ...history, start: choices };
    return { ...history, steps: [...history.steps.slice(0, -1), { ...last, choices, make: (now) => make(last.make(now)) }] };
  }
  const did: EditChange = {
    cut: withoutSpans(is, was),
    back: withoutSpans(was, is),
    ...(before.captions !== choices.captions && { captions: choices.captions }),
    ...(before.zoom !== choices.zoom && { zoom: choices.zoom }),
    ...(before.music?.path !== choices.music?.path && { music: choices.music?.name ?? "" }),
  };
  return { ...history, steps: [...history.steps, { id, byAgent, make, choices, did }] };
}

function sameSpans(a: readonly EditSpan[], b: readonly EditSpan[]): boolean {
  return a.length === b.length && a.every((span, i) => span.startMs === b[i].startMs && span.endMs === b[i].endMs);
}

export function joinSpans(spans: readonly EditSpan[], durationMs: number): EditSpan[] {
  const sorted = spans
    .map((s) => ({ startMs: clamp(s.startMs, 0, durationMs), endMs: clamp(s.endMs, 0, durationMs) }))
    .filter((s) => s.endMs > s.startMs)
    .sort((a, b) => a.startMs - b.startMs);
  const joined: EditSpan[] = [];
  for (const span of sorted) {
    const last = joined[joined.length - 1];
    if (last && span.startMs <= last.endMs + MIN_KEEP_MS) last.endMs = Math.max(last.endMs, span.endMs);
    else joined.push(span);
  }
  return joined;
}

export function withoutSpans(spans: readonly EditSpan[], keep: readonly EditSpan[]): EditSpan[] {
  const inOrder = [...keep].sort((a, b) => a.startMs - b.startMs);
  return spans.flatMap((span) => {
    const parts: EditSpan[] = [];
    let from = span.startMs;
    for (const k of inOrder) {
      if (k.endMs <= from || k.startMs >= span.endMs) continue;
      if (k.startMs > from) parts.push({ startMs: from, endMs: k.startMs });
      from = Math.max(from, k.endMs);
    }
    if (from < span.endMs) parts.push({ startMs: from, endMs: span.endMs });
    return parts;
  });
}

/** Everything that goes, in order, the trimmed ends included. */
export function cutsOf(choices: EditChoices, found: FoundParts, durationMs: number): EditSpan[] {
  const bySwitch = [
    ...(choices.cutSilences ? found.silences : []),
    ...(choices.cutFillers ? found.fillers : []),
  ];
  return joinSpans(
    [
      { startMs: 0, endMs: choices.trim.startMs },
      { startMs: choices.trim.endMs, endMs: durationMs },
      ...choices.byHand,
      ...withoutSpans(joinSpans(bySwitch, durationMs), choices.restored),
    ],
    durationMs,
  );
}

/** The cuts between the two handles, which can each be brought back. */
export function innerCuts(cuts: readonly EditSpan[], trim: EditSpan): EditSpan[] {
  return cuts
    .map((cut) => ({ startMs: Math.max(cut.startMs, trim.startMs), endMs: Math.min(cut.endMs, trim.endMs) }))
    .filter((cut) => cut.endMs > cut.startMs);
}

export function editedMs(cuts: readonly EditSpan[], durationMs: number): number {
  return durationMs - cuts.reduce((sum, cut) => sum + cut.endMs - cut.startMs, 0);
}

export function cutByHand(choices: EditChoices, span: EditSpan): EditChoices {
  if (span.endMs - span.startMs < MIN_HAND_CUT_MS) return choices;
  return {
    ...choices,
    byHand: [...choices.byHand, span],
    restored: withoutSpans(choices.restored, [span]),
  };
}

/**
 * The part that the last change cut by hand, long enough to be a video of its
 * own. The person can keep only that instead.
 */
export function justCut(history: EditHistory): EditSpan | null {
  const [now, before] = [chosenNow(history), history.steps.at(-2)?.choices ?? history.start];
  if (now.byHand.length !== before.byHand.length + 1) return null;
  const span = now.byHand[now.byHand.length - 1];
  return span.endMs - span.startMs >= MIN_EDITED_MS ? span : null;
}

/** A clip: only the part that the last change cut by hand stays. */
export function keepOnly(history: EditHistory, span: EditSpan): EditStep["make"] {
  const before = history.steps.at(-2)?.choices ?? history.start;
  // What the hand cut took: parts that had been brought back.
  const taken = withoutSpans(before.restored, chosenNow(history).restored);
  const trim = { startMs: Math.round(span.startMs), endMs: Math.round(span.endMs) };
  return (choices) => {
    const at = choices.byHand.map((cut) => sameSpans([cut], [span])).lastIndexOf(true);
    return { ...choices, byHand: choices.byHand.filter((_, i) => i !== at), restored: [...choices.restored, ...taken], trim };
  };
}

/** Where a moment of the original is in the edited video. */
export function editedAt(ms: number, cuts: readonly EditSpan[]): number {
  return ms - cuts.reduce((sum, cut) => sum + Math.max(0, Math.min(ms, cut.endMs) - cut.startMs), 0);
}

export type CameraKey = [ms: number, x: number, y: number, size: number];

/** What of the picture is seen, between the two keys around `ms`. */
export function cameraAt(keys: readonly CameraKey[], ms: number): { x: number; y: number; size: number } | null {
  const next = keys.findIndex((key) => key[0] > ms);
  const to = next === -1 ? keys[keys.length - 1] : keys[next];
  if (!to) return null;
  const from = keys[Math.max(0, (next === -1 ? keys.length : next) - 1)];
  const share = to[0] > from[0] ? clamp((ms - from[0]) / (to[0] - from[0]), 0, 1) : 1;
  const [x, y, size] = [1, 2, 3].map((i) => from[i] + (to[i] - from[i]) * share);
  return size >= 1 ? null : { x, y, size };
}

/** Where the music starts again, it fades out and in for this long (`AGAIN_MS` in `music.rs`). */
const MUSIC_AGAIN_MS = 300;

/** The fade at both ends of the music's file. `ms` is where the music is, `at` where the edited video is. */
export function againAt(ms: number, lengthMs: number, at: number): number {
  return at <= MUSIC_AGAIN_MS ? 1 : clamp(Math.min(ms, lengthMs - ms) / MUSIC_AGAIN_MS, 0, 1);
}

/** How loud the music plays at `ms` of the edited video. Its keys are a time and a factor. */
export function volumeAt(keys: readonly (readonly [number, number])[], ms: number): number {
  const next = keys.findIndex((key) => key[0] > ms);
  const [from, to] = next === -1 ? [keys.at(-1), keys.at(-1)] : [keys[Math.max(0, next - 1)], keys[next]];
  if (!from || !to) return 0;
  const share = to[0] > from[0] ? clamp((ms - from[0]) / (to[0] - from[0]), 0, 1) : 0;
  return clamp(from[1] + (to[1] - from[1]) * share, 0, 1);
}

/** Brings a cut part back, whoever cut it. */
export function bringBack(choices: EditChoices, cut: EditSpan): EditChoices {
  return {
    ...choices,
    byHand: withoutSpans(choices.byHand, [cut]),
    restored: [...choices.restored, cut],
  };
}

/** A switch cuts all it found again, also what was brought back before. */
export function flip(choices: EditChoices, which: "cutSilences" | "cutFillers", on: boolean, found: FoundParts): EditChoices {
  const parts = which === "cutSilences" ? found.silences : found.fillers;
  return { ...choices, [which]: on, restored: on ? withoutSpans(choices.restored, parts) : choices.restored };
}

/** What a model said to cut, as one change. */
export function applyAnswer(
  choices: EditChoices,
  answer: { cut: EditSpan[]; keep: EditSpan[]; silences: boolean | null; fillers: boolean | null; captions: boolean | null; zoom: boolean | null; music?: EditMusic | null },
  found: FoundParts,
): EditChoices {
  let next = { ...choices, captions: answer.captions ?? choices.captions, zoom: answer.zoom ?? choices.zoom, music: answer.music === undefined ? choices.music : answer.music };
  if (answer.silences !== null && found.silences.length > 0) next = flip(next, "cutSilences", answer.silences, found);
  if (answer.fillers !== null && found.fillers.length > 0) next = flip(next, "cutFillers", answer.fillers, found);
  for (const span of answer.cut) next = cutByHand(next, span);
  for (const span of answer.keep) {
    next = bringBack(next, span);
    next = {
      ...next,
      trim: { startMs: Math.min(next.trim.startMs, span.startMs), endMs: Math.max(next.trim.endMs, span.endMs) },
    };
  }
  return next;
}

export function trimTo(choices: EditChoices, end: "startMs" | "endMs", ms: number, durationMs: number): EditChoices {
  const { trim } = choices;
  const at = Math.round(ms);
  return {
    ...choices,
    trim:
      end === "startMs"
        ? { ...trim, startMs: clamp(at, 0, Math.max(0, trim.endMs - MIN_EDITED_MS)) }
        : { ...trim, endMs: clamp(at, Math.min(durationMs, trim.startMs + MIN_EDITED_MS), durationMs) },
  };
}

/**
 * Where playback goes on from `ms`: past the cut it is in, or `null` when
 * nothing is left to play.
 */
export function skipCut(ms: number, cuts: readonly EditSpan[], durationMs: number): number | null {
  // A frame early, or the first picture of a cut part shows for a moment.
  const cut = cuts.find((c) => ms >= c.startMs - 20 && ms < c.endMs - 1);
  if (!cut) return ms;
  return cut.endMs >= durationMs - 1 ? null : cut.endMs;
}

/** "Demo (edited)" once, however often it is edited. `label` is " (edited)". */
export function editedTitle(title: string, label: string): string {
  return title.trimEnd().endsWith(label.trim()) ? title : `${title}${label}`;
}

function clamp(value: number, low: number, high: number): number {
  return Math.min(high, Math.max(low, value));
}
