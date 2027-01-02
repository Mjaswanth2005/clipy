# Watch: let Claude watch any video

This plugin gives Claude Code a `/watch` command. Point it at a YouTube video, a
Loom link, an X (Twitter) post or a video file, ask a question, and Claude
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
| [Node.js](https://nodejs.org) 18 or later | Runs the plugin's script |
| [yt-dlp](https://github.com/yt-dlp/yt-dlp) | YouTube, Loom and X links |
| [ffmpeg](https://ffmpeg.org) | Screenshots, and video files |
| [whisper](https://github.com/openai/whisper), optional | The words of a video that has no captions |

The plugin installs none of these. If one is missing, Claude says which and
stops.

## How it works

The plugin is one skill and one script,
[`watch.mjs`](skills/watch/scripts/watch.mjs), which you can read. It runs on
your computer:

1. For a link, yt-dlp reads the captions and downloads the video (720p where the site
   offers it).
2. ffmpeg finds where the picture changes and saves a screenshot of each place.
3. If there are no captions, whisper writes the words, when you have it and one
   of its models (`tiny`, `base`, `small` or `turbo`) is already on your
   computer. A caption file next to the video, or one you name, works too.
4. The script writes a folder, `watch-<title>`, in the current folder:
   `recording.arec` with the transcript and timestamps, `frames/` with the
   screenshots, and the video. Claude reads the first two.

For an X post without a video, the script saves the text and the photos instead.
X shares only the start of a very long post, and often does not show a post
this way at all. Then paste its text, or give Claude the video file.

A video over an hour long gets its captions only, unless you ask for screenshots.
The video is not downloaded when you ask for words only and it has no captions.
You can delete the folder at any time.

`recording.arec` is plain Markdown in [AREC](https://arecformat.org), an open
format for recordings that AI agents read. Give `/watch` the path of an `.arec`
file you already have and Claude reads that.

## Privacy

- **What goes out:** the request for the video you asked about, from your
  computer to the site that hosts it: YouTube, Loom or X. yt-dlp makes it, and for
  a Loom video the script also asks Loom for its transcript. A post
  without a video is read from X's public embed service
  (`cdn.syndication.twimg.com`) and its photos from `pbs.twimg.com`.
- **What the plugin sends to us or anyone else:** nothing. It does not contact
  Clipy, and it has no tracking.
- It does not read your browser's cookies or any password or key.
- **What stays on your computer:** the `watch-<title>` folder. The plugin
  changes no settings. Python may keep a cache for yt-dlp and whisper, as it
  does when you run them yourself.
- Claude reads the transcript and the screenshots, so they become part of your
  Claude Code conversation.

## More

- Other ways for AI agents to watch a video: [clipy.online/docs/watch-videos](https://clipy.online/docs/watch-videos)
- Help: [clipy.online/support](https://clipy.online/support)
- [Privacy policy](https://clipy.online/privacy) and [terms](https://clipy.online/terms)

Made by [Clipy](https://clipy.online), the AI screen recorder. License: Apache-2.0.
