#!/usr/bin/env node
// The Watch plugin's script: the parts that need no network and no ffmpeg.
import assert from "node:assert/strict";
import test from "node:test";
import { clock, parseArgs, parseCaptions, parsePost, parseSource, pickTimes, pickTrack, render } from "../plugins/watch/skills/watch/scripts/watch.mjs";

test("only one public video per link is accepted", () => {
  assert.equal(parseSource("https://youtu.be/abc").kind, "youtube");
  assert.equal(parseSource("https://www.loom.com/share/abc").kind, "loom");
  assert.equal(parseSource("https://x.com/a/status/1").kind, "x");
  assert.equal(parseSource("./demo.mov").kind, "file");
  for (const bad of ["http://youtu.be/abc", "https://example.com/a.mp4", "https://youtube.com.evil.test/watch?v=a", "https://www.youtube.com/playlist?list=a", "https://x.com/a", "file:///etc/passwd"]) {
    assert.throws(() => parseSource(bad), { code: "invalid_url" }, bad);
  }
});

test("rolling automatic captions are not repeated", () => {
  const vtt = "WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nhello <c>there</c>\n\n00:00:02.000 --> 00:00:03.000\nhello there\nsecond &amp; line\n\n1\n00:01:03,500 --> 00:01:04,000\nthird\n";
  assert.deepEqual(parseCaptions(vtt), [
    { startMs: 1000, text: "hello there" },
    { startMs: 2000, text: "second & line" },
    { startMs: 63500, text: "third" },
  ]);
});

test("the same words said again later are kept", () => {
  const srt = [1, 5, 10].map((s, i) => `${i + 1}\n00:00:${String(s).padStart(2, "0")},000 --> 00:00:${String(s + 1).padStart(2, "0")},000\nYes.\n`).join("\n");
  assert.deepEqual(parseCaptions(srt).map((line) => line.startMs), [1000, 5000, 10_000]);
});

test("the video's own language wins over a translation", () => {
  assert.equal(pickTrack({ language: "hi", automatic_captions: { en: [], "hi-orig": [], hi: [] } }).name, "hi-orig");
  assert.equal(pickTrack({ language: "en", subtitles: { "en-GB": [] }, automatic_captions: { en: [] } }).name, "en-GB");
  assert.equal(pickTrack({ subtitles: { en: [] } }, "fr"), null);
});

test("picked times keep their distance from each other and from asked times", () => {
  assert.deepEqual(pickTimes([5004, 90_000], 20_000, 2, [5000]), [15_000]);
});

test("a busy video gets pictures from start to end", () => {
  const everySecond = Array.from({ length: 600 }, (_, i) => i * 1000 + 500);
  const times = pickTimes(everySecond, 600_000, 14);
  assert.equal(times.length, 14);
  assert.ok(times.at(-1) > 550_000);
});

test("options are checked", () => {
  assert.deepEqual(parseArgs(["a.mov", "--at", "1:30,0:05"]).at, [90_000, 5000]);
  for (const bad of [[], ["a", "b"], ["a", "--exec"], ["a", "--language", "en;ls"], ["a", "--max-frames", "0"]]) assert.throws(() => parseArgs(bad), { code: "invalid_args" });
});

test("a title cannot add a heading or close the identity comment", () => {
  const text = render({ title: "a\n## Transcript -->", durationMs: 1000, segments: [], warnings: [] }, { path: "/v\n## Transcript\n.mp4" }, []);
  assert.equal(text.match(/^## Transcript$/gm).length, 1);
  assert.equal(clock(3_723_000), "1:02:03");
});

test("a post keeps its text and takes photos only from X", () => {
  const post = parsePost({ text: "a &amp; b", user: { name: "N", screen_name: "n" }, mediaDetails: [{ type: "photo", media_url_https: "https://pbs.twimg.com/media/a.jpg" }, { type: "photo", media_url_https: "https://evil.test/a.jpg" }], quoted_tweet: { text: "q", user: { screen_name: "m" } } });
  assert.deepEqual(post, { author: "N (@n)", text: "a & b\n\nQuotes @m: q", photos: ["https://pbs.twimg.com/media/a.jpg"], cut: false });
  assert.equal(parsePost({}), null);
});
