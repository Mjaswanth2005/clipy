import { describe, expect, it } from "vitest";
import {
  addStep,
  againAt,
  applyAnswer,
  begin,
  cameraAt,
  chosenNow,
  editedAt,
  justCut,
  keepOnly,
  bringBack,
  cutByHand,
  cutsOf,
  editedMs,
  editedTitle,
  flip,
  innerCuts,
  skipCut,
  trimTo,
  undoSteps,
  untouched,
  volumeAt,
  type EditHistory,
  type EditStep,
  type FoundParts,
} from "../src/lib/localEdit";

const LENGTH = 60_000;
const span = (startMs: number, endMs: number) => ({ startMs, endMs });
const found: FoundParts = {
  silences: [span(5_000, 8_000), span(20_000, 21_000), span(40_000, 45_000)],
  fillers: [span(7_900, 8_400), span(30_000, 30_500)],
};

describe("the edit screen's cuts", () => {
  it("changes nothing until something is chosen", () => {
    expect(cutsOf(untouched(LENGTH), found, LENGTH)).toEqual([]);
  });

  it("joins what the switches, the handles and the hand cut", () => {
    let edit = flip(untouched(LENGTH), "cutSilences", true, found);
    edit = flip(edit, "cutFillers", true, found);
    edit = trimTo(edit, "startMs", 1_000, LENGTH);
    edit = trimTo(edit, "endMs", 42_000, LENGTH);
    edit = cutByHand(edit, span(20_500, 25_000));
    const cuts = cutsOf(edit, found, LENGTH);
    expect(cuts).toEqual([span(0, 1_000), span(5_000, 8_400), span(20_000, 25_000), span(30_000, 30_500), span(40_000, 60_000)]);
    expect(editedMs(cuts, LENGTH)).toBe(60_000 - 1_000 - 3_400 - 5_000 - 500 - 20_000);
    // The last silence is half outside the handles.
    expect(innerCuts(cuts, edit.trim)).toEqual([span(5_000, 8_400), span(20_000, 25_000), span(30_000, 30_500), span(40_000, 42_000)]);
  });

  it("brings a part back and cuts it again with the switch", () => {
    let edit = flip(untouched(LENGTH), "cutSilences", true, found);
    edit = bringBack(edit, span(20_000, 21_000));
    expect(cutsOf(edit, found, LENGTH)).toEqual([span(5_000, 8_000), span(40_000, 45_000)]);
    edit = flip(flip(edit, "cutSilences", false, found), "cutSilences", true, found);
    expect(cutsOf(edit, found, LENGTH)).toHaveLength(3);
  });

  it("brings a hand cut back, and cuts a restored part again by hand", () => {
    let edit = cutByHand(untouched(LENGTH), span(10_000, 12_000));
    edit = bringBack(edit, span(10_000, 12_000));
    expect(cutsOf(edit, found, LENGTH)).toEqual([]);
    edit = cutByHand(edit, span(11_000, 13_000));
    expect(cutsOf(edit, found, LENGTH)).toEqual([span(11_000, 13_000)]);
    // A click that slipped a little cuts nothing.
    expect(cutByHand(edit, span(100, 150))).toBe(edit);
  });

  it("keeps at least a second between the handles", () => {
    const edit = trimTo(untouched(LENGTH), "startMs", 70_000, LENGTH);
    expect(edit.trim).toEqual(span(59_000, 60_000));
    expect(trimTo(edit, "endMs", 0, LENGTH).trim).toEqual(span(59_000, 60_000));
  });

  it("plays over the cuts and stops at the end", () => {
    const cuts = [span(0, 1_000), span(5_000, 8_000), span(50_000, 60_000)];
    expect(skipCut(0, cuts, LENGTH)).toBe(1_000);
    expect(skipCut(3_000, cuts, LENGTH)).toBe(3_000);
    expect(skipCut(4_985, cuts, LENGTH)).toBe(8_000);
    expect(skipCut(8_000, cuts, LENGTH)).toBe(8_000);
    expect(skipCut(55_000, cuts, LENGTH)).toBeNull();
  });

  it("names an edit of an edit once", () => {
    expect(editedTitle("Demo", " (edited)")).toBe("Demo (edited)");
    expect(editedTitle("Demo (edited)", " (edited)")).toBe("Demo (edited)");
  });

  it("applies what a model answered as one change, and brings back what it names", () => {
    const start = { ...untouched(60_000), trim: span(5_000, 60_000) };
    const answer = { cut: [span(30_000, 40_000)], keep: [span(0, 6_000)], silences: true, fillers: null, captions: true, zoom: null };
    const next = applyAnswer(start, answer, { silences: [span(3_000, 4_000), span(50_000, 52_000)], fillers: [] });
    // The silence at 3 s is in the part it asked to keep.
    expect(cutsOf(next, { silences: [span(3_000, 4_000), span(50_000, 52_000)], fillers: [] }, 60_000)).toEqual([
      span(30_000, 40_000),
      span(50_000, 52_000),
    ]);
  });

  it("keeps only the part that was just cut", () => {
    const parts = { silences: [span(12_000, 14_000)], fillers: [] };
    const cut = (history: EditHistory, part: ReturnType<typeof span>) => addStep(history, (now) => cutByHand(now, part), parts, LENGTH);
    const start = addStep(begin(LENGTH), (now) => flip(now, "cutSilences", true, parts), parts, LENGTH);
    const after = cut(start, span(10_000, 25_000));
    expect(justCut(after)).toEqual(span(10_000, 25_000));
    expect(justCut(start)).toBeNull();
    expect(justCut(cut(start, span(10_000, 10_500)))).toBeNull();
    const clip = addStep(after, keepOnly(after, span(10_000, 25_000)), parts, LENGTH);
    expect(cutsOf(chosenNow(clip), parts, LENGTH)).toEqual([span(0, 10_000), span(12_000, 14_000), span(25_000, 60_000)]);
  });

  describe("undo", () => {
    const steps = (...makes: EditStep["make"][]) => makes.reduce((history, make) => addStep(history, make, found, LENGTH), begin(LENGTH));
    const cutsNow = (history: EditHistory) => cutsOf(chosenNow(history), found, LENGTH);
    const silences: EditStep["make"] = (now) => flip(now, "cutSilences", true, found);
    const captions: EditStep["make"] = (now) => ({ ...now, captions: true });
    const intro: EditStep["make"] = (now) => cutByHand(now, span(0, 4_000));

    it("always takes something back: a change that changes nothing is no step", () => {
      const once = steps(silences, captions);
      expect(addStep(once, captions, found, LENGTH)).toBe(once);
      expect(addStep(once, silences, found, LENGTH)).toBe(once);
      expect(chosenNow(undoSteps(once, null, found, LENGTH)).captions).toBe(false);
    });

    it("keeps a cut inside a part that is cut already, for when that part comes back", () => {
      const inside: EditStep["make"] = (now) => cutByHand(now, span(5_500, 7_000));
      const all = addStep(steps(silences, captions), inside, found, LENGTH);
      expect(all.steps.map((step) => step.id)).toEqual([1, 2]);
      expect(all.nextId).toBe(3);
      const off = addStep(all, (now) => flip(now, "cutSilences", false, found), found, LENGTH);
      expect(cutsNow(off)).toEqual([span(5_500, 7_000)]);
      expect(cutsNow(undoSteps(all, [1], found, LENGTH))).toEqual([span(5_500, 7_000)]);
      // The one before it takes it along.
      expect(chosenNow(undoSteps(all, null, found, LENGTH)).byHand).toEqual([]);
    });

    it("leaves a clip as it is when something before it is undone", () => {
      const part = span(10_000, 25_000);
      let all = steps(captions, silences, (now) => bringBack(now, span(20_000, 21_000)), (now) => cutByHand(now, span(16_000, 18_000)), (now) => cutByHand(now, part));
      all = addStep(all, keepOnly(all, part), found, LENGTH);
      const clip = [span(0, 10_000), span(16_000, 18_000), span(25_000, 60_000)];
      expect(cutsNow(all)).toEqual(clip);
      const without = undoSteps(all, [1], found, LENGTH);
      expect([cutsNow(without), chosenNow(without).captions]).toEqual([clip, false]);
    });

    it("undoes nothing when that would leave no video", () => {
      const all = steps((now) => cutByHand(now, span(0, 30_000)), (now) => bringBack(now, span(0, 30_000)), (now) => cutByHand(now, span(29_500, 60_000)));
      expect(undoSteps(all, [2], found, LENGTH)).toBe(all);
      expect(undoSteps(all, null, found, LENGTH).steps).toHaveLength(2);
    });

    it("gives back exactly what was there before", () => {
      const before = steps(silences, captions);
      const after = addStep(before, (now) => cutByHand(now, span(18_000, 30_200)), found, LENGTH);
      expect(chosenNow(undoSteps(after, null, found, LENGTH))).toBe(chosenNow(before));
      expect(chosenNow(undoSteps(steps(silences), null, found, LENGTH))).toEqual(untouched(LENGTH));
      expect(undoSteps(begin(LENGTH), null, found, LENGTH).steps).toEqual([]);
    });

    it("takes one from the middle and leaves the ones after it", () => {
      const all = steps(intro, silences, captions);
      const without = undoSteps(all, [2], found, LENGTH);
      expect(cutsNow(without)).toEqual([span(0, 4_000)]);
      expect(chosenNow(without).captions).toBe(true);
      expect(without.steps.map((step) => step.id)).toEqual([1, 3]);
      expect(cutsNow(undoSteps(all, [1, 3], found, LENGTH))).toEqual(found.silences);
      expect(undoSteps(all, [9], found, LENGTH)).toBe(all);
      // A number is never used again.
      expect(addStep(undoSteps(all, null, found, LENGTH), captions, found, LENGTH).steps.at(-1)?.id).toBe(4);
    });

    it("drops a later change that was only about the one that is gone", () => {
      const all = steps(intro, (now) => bringBack(now, span(0, 4_000)), captions);
      expect(undoSteps(all, [1], found, LENGTH).steps.map((step) => step.id)).toEqual([3]);
    });

    it("says what each change did", () => {
      const all = steps(silences, (now) => ({ ...now, captions: true, music: { path: "/m/1.m4a", name: "Rain" } }), (now) => bringBack(now, span(20_000, 21_000)), (now) => ({ ...now, music: null }));
      expect(all.steps.map((step) => step.did)).toEqual([
        { cut: found.silences, back: [] },
        { cut: [], back: [], captions: true, music: "Rain" },
        { cut: [], back: [span(20_000, 21_000)] },
        { cut: [], back: [], music: "" },
      ]);
    });

    it("remembers a hundred changes", () => {
      const all = steps(...Array.from({ length: 105 }, (_, n): EditStep["make"] => (now) => ({ ...now, captions: n % 2 === 0 })));
      expect([all.steps.length, all.steps[0].id, chosenNow(all).captions]).toEqual([100, 6, true]);
    });
  });

  it("finds the camera and the edited time of a moment", () => {
    expect(editedAt(20_000, [span(0, 5_000), span(18_000, 22_000)])).toBe(13_000);
    const keys: [number, number, number, number][] = [[0, 0, 0, 1], [999, 0, 0, 1], [1_000, 0, 0, 1], [1_100, 0.2, 0.1, 0.8], [5_000, 0, 0, 1]];
    expect(cameraAt(keys, 500)).toBeNull();
    const half = cameraAt(keys, 1_050);
    expect(half?.size).toBeCloseTo(0.9);
    expect(half?.x).toBeCloseTo(0.1);
    expect(cameraAt(keys, 9_000)).toBeNull();
    expect(cameraAt([], 1)).toBeNull();
  });

  it("plays the music as loud as its keys say", () => {
    const keys: [number, number][] = [[0, 0], [1_000, 0.5], [3_000, 0.5], [4_000, 0.1]];
    expect([0, 500, 2_000, 3_500, 9_000].map((ms) => Number(volumeAt(keys, ms).toFixed(3)))).toEqual([0, 0.25, 0.5, 0.3, 0.1]);
    expect(volumeAt([], 100)).toBe(0);
    // It fades where it starts again, wherever its player is by then.
    expect([9_850, 10_000, 0, 150, 5_000].map((ms) => againAt(ms, 10_000, 12_000))).toEqual([0.5, 0, 0, 0.5, 1]);
    expect(againAt(0, 10_000, 0)).toBe(1);
  });

  it("changes the music only when an answer says so", () => {
    const answer = { cut: [], keep: [], silences: null, fillers: null, captions: null, zoom: null };
    const found = { silences: [], fillers: [] };
    const song = { path: "/m/1.m4a", name: "Rain" };
    const withSong = applyAnswer(untouched(10_000), { ...answer, music: song }, found);
    expect(withSong.music).toEqual(song);
    expect(applyAnswer(withSong, answer, found).music).toEqual(song);
    expect(applyAnswer(withSong, { ...answer, music: null }, found).music).toBeNull();
  });
});
