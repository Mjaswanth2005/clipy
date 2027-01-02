# Watch: let Gemini CLI watch any video

This is the [Gemini CLI](https://github.com/google-gemini/gemini-cli) version of
Clipy's `/watch` command. Point it at a YouTube video, a Loom link, an X
(Twitter) post or a video file on your machine, ask a question, and Gemini answers with the timestamps
that back it up — the same workflow as the
[Claude Code `watch` plugin](../watch/README.md).

## Install

Gemini CLI installs an extension from a folder, so clone this repository and
install from this one:

```bash
git clone https://github.com/clipy-recorder/clipy
gemini extensions install ./clipy/plugins/gemini-watch
```

Then, in any Gemini CLI session:

```text
/watch https://www.youtube.com/watch?v=<id> what are the three main steps?
/watch https://www.loom.com/share/<id> list every bug the speaker points out
/watch https://x.com/<user>/status/<id> what does this demo show?
/watch ./demo.mov summarize this
```

If another extension also defines `/watch`, Gemini prefixes this one with the
extension name (`/gemini-watch.watch`).

## What you need

- The Clipy command line tool. To install or update it, with Node.js 18.17 or
  later: `npm i -g @clipy/cli`.
- ffmpeg, for the screenshots: `brew install ffmpeg` on macOS,
  `winget install Gyan.FFmpeg` on Windows, `sudo apt install ffmpeg` on Linux.
- yt-dlp, for YouTube and Loom links. If you do not have it, the Clipy command
  line tool fetches a copy for itself.

## How it works

The command runs the Clipy command line tool. Each import turns the video into an AREC file (the transcript,
the key moments and timestamps in plain Markdown), which Gemini reads to answer.

AREC is the open format that makes a recording readable by AI agents. The spec
is public domain (CC0); read it at [arecformat.org](https://arecformat.org).

## Privacy

No Clipy account and no login. YouTube captions and Loom transcripts are fetched
on your machine. To take the screenshots for a YouTube or Loom link, a copy of
the video (720p at most, with its sound) is downloaded to your machine and cut
there with ffmpeg; it stays in the import's folder so you can watch it. A `--local` file import transcribes on your machine with an
on-device model, and so does the video of an X post. An X post
needs no X account, but it needs a free Clipy account: X rarely shows a post to a
signed-out reader, so the command sends the post's link, and nothing else, to
Clipy's server, which reads it whole (`--local` turns this off). Your files are never uploaded to Clipy unless you add `--sync` (which
needs an account).

License: Apache-2.0.
