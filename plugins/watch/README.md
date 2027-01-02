# Watch: let Claude watch any video

This plugin gives Claude Code a `/watch` command. Point it at a YouTube video, a
Loom link, an X (Twitter) post with a video, or a video file, ask a question, and Claude
answers with the timestamps that back it up.

```text
/plugin install watch --marketplace clipy-recorder/clipy
```

Then:

```text
/watch https://www.youtube.com/watch?v=<id> what are the three main steps?
/watch https://www.loom.com/share/<id> list every bug the speaker points out
/watch https://x.com/<user>/status/<id> what does this demo show?
/watch ./demo.mov summarize this
```

The full name of the command is `/watch:watch`, if another plugin also has a
`/watch`. You do not need the command at all: share a video link and ask, and
Claude uses the skill by itself.

No account, no login and no API key.

## What you need

| Program | What for |
|---|---|
| [yt-dlp](https://github.com/yt-dlp/yt-dlp) | YouTube, Loom and X links |
| [ffmpeg](https://ffmpeg.org) | Screenshots, and joining the picture and sound of a download |
| [whisper](https://github.com/openai/whisper), optional | The words of a video that has no captions |

The plugin installs none of these. If one is missing, Claude says which and
stops.

## How it works

The plugin is one Markdown skill,
[`SKILL.md`](skills/watch/SKILL.md), and nothing else: no script, no package and
no server. It tells Claude which yt-dlp and ffmpeg commands to run on your
computer, and Claude Code asks you before it runs them, unless your permission settings allow them:

1. For a link, yt-dlp saves the captions and the video (720p where the site
   offers it) in a folder, `watch-<name>`, in the current folder. Ask only for
   what was said and the video is not downloaded.
2. Claude reads the captions, and ffmpeg takes screenshots spread over the video
   and at the moments that matter to your question.
3. Claude answers with timestamps.

A video with no captions needs a caption file (`.srt` or `.vtt`) next to it, or
whisper. Loom and X videos usually have none. For an X post without a video,
paste its text.

A video over an hour long gets its captions only, unless you ask for
screenshots. You can delete the folder at any time.

Ask Claude to keep the result and it writes `recording.arec`: plain Markdown in
[AREC](https://arecformat.org), an open format for recordings that AI agents
read. Give `/watch` the path of an `.arec` file you already have and Claude reads
that.

## Privacy

- **What goes out:** yt-dlp asks the site that hosts the video you named
  (YouTube, Loom or X) for it, from your computer.
- **What the plugin sends to us or anyone else:** nothing. It does not contact
  Clipy, and it has no tracking.
- It does not read your browser's cookies or any password or key.
- **What stays on your computer:** the `watch-<name>` folder. The plugin changes
  no settings. yt-dlp may keep a cache, and whisper keeps the model it downloads,
  as they do when you run them yourself.
- Claude reads the captions and the screenshots, so they become part of your
  Claude Code conversation.

## More

- Other ways for AI agents to watch a video: [clipy.online/docs/watch-videos](https://clipy.online/docs/watch-videos)
- Help: [clipy.online/support](https://clipy.online/support)
- [Privacy policy](https://clipy.online/privacy) and [terms](https://clipy.online/terms)

Made by [Clipy](https://clipy.online), the AI screen recorder. License: Apache-2.0.
