# Record: show Claude Code your screen

Some things are faster to show than to type. Record your screen with the
[Clipy app](https://clipy.online/download), talk through what you want, and
`/record` has Claude Code read the recording and get to work.

```text
/plugin install record --marketplace clipy-recorder/clipy
```

Then:

```text
/record fix the bug I'm about to show you
/record make the settings page look like the design I'm about to show you
/record write a how-to guide for the steps I'm about to do
/record <path to recording.arec>
```

1. Type `/record` and what you want done.
2. In Clipy, choose **Local** and record. Show the problem and talk it through.
3. Stop, and paste the path Clipy copied, or just say `done`.

Claude reads what you said, what you clicked and a screenshot of each moment
that matters. The full name of the command is `/record:record`, if another
plugin also has a `/record`.

## What you need

The Clipy app on a Mac or a Windows PC. It is free to start: 7-day free trial, no
card needed. Clipy Local, the
[open-source edition](https://clipy.online/docs/clipy-local), works too, with no
account.

## How it works

The plugin is one skill: a page of instructions for Claude. It has no script, no
hook and no server.

Clipy saves each Local recording in a folder on your computer. In it,
`recording.arec` holds the transcript with timestamps, the key moments (your
clicks, highlights and what you said about them) and the screenshots. Claude
reads that file and the screenshots. It is plain Markdown in
[AREC](https://arecformat.org), an open format.

If you say `done` without a path, Claude lists the newest recordings in Clipy's
own `local-recordings` folder and takes the one you just made. It does not look
anywhere else.

## Privacy

- The plugin sends nothing to Clipy or anyone else. It reads files that are
  already on your computer. It does not start a recording or change a setting.
- Claude reads `recording.arec` and the screenshots, so they become part of your
  Claude Code conversation.
- **What the Clipy app does when you record**, with or without this plugin: it
  keeps the video and screenshots on your computer. When you are signed in, the
  audio and the words in your Clipy dictionary go through Clipy to Deepgram for
  the transcript, and the transcript, the names of what you clicked and a sample
  of your clicks, pointer movements and key presses go through Clipy to
  OpenRouter to pick the key moments. You can have a speech model on your
  computer write the transcript instead. Every provider is listed at
  [clipy.online/trust](https://clipy.online/trust).

## More

- Local recordings: [clipy.online/docs/local-recording](https://clipy.online/docs/local-recording)
- Help: [clipy.online/support](https://clipy.online/support)
- [Privacy policy](https://clipy.online/privacy) and [terms](https://clipy.online/terms)

License: Apache-2.0.
