//! Edits of real video files: written with the recorder's encoder, cut, and
//! read back.

use super::*;
use ffmpeg::{codec, format, frame, media, ChannelLayout};

const W: u32 = 320;
const H: u32 = 180;
/// The MP4 the recorder writes starts this much late, sound and picture
/// alike: the sound encoder's own first samples. So does every copy of it.
const LATE_MS: f64 = 1024.0 / 48.0;

/// A recording whose screen turns white for 200 ms every second, on the
/// second, with a tone for exactly as long. `still_from_ms`: nothing moves on
/// screen after this, so no more frames come, as in a real recording.
fn flashes(path: &Path, seconds: u64, still_from_ms: u64) {
    let mut encoder = crate::encoder::Mp4Encoder::open_with_encoders(
        path,
        crate::encoder::Config { width: W, height: H, fps: 30, video_bitrate_bps: 1_500_000 },
        &["libx264"],
    )
    .unwrap();
    let rate = 48_000_i64;
    for n in 0..seconds as i64 * 30 {
        let ms = n * 1000 / 30;
        if ms as u64 <= still_from_ms {
            let mut picture = frame::Video::new(format::Pixel::NV12, W, H);
            let bright = ms % 1000 < 200;
            // Every second has its own shade of grey, to tell them apart.
            let shade = if bright { 235 } else { 20 + (ms / 1000 % 20) as u8 * 6 };
            picture.data_mut(0).fill(shade);
            picture.data_mut(1).fill(128);
            picture.set_pts(Some(n * 1_000_000 / 30));
            encoder.queue_video(picture).unwrap();
        }
        let from = n * rate / 30;
        let count = (n + 1) * rate / 30 - from;
        let mut sound = frame::Audio::new(format::Sample::F32(format::sample::Type::Planar), count as usize, ChannelLayout::STEREO);
        sound.set_rate(rate as u32);
        sound.set_pts(Some(from));
        for channel in 0..2 {
            for (i, sample) in sound.plane_mut::<f32>(channel).iter_mut().enumerate() {
                let at = from + i as i64;
                let on = at % rate < rate / 5;
                *sample = if on { (at as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin() * 0.5 } else { 0.0 };
            }
        }
        encoder.queue_audio(sound).unwrap();
    }
    encoder.finish().unwrap();
}

/// Every frame's time in ms and its brightness.
fn pictures(path: &Path) -> Vec<(i64, u8)> {
    let mut input = format::input(path).unwrap();
    let stream = input.streams().best(media::Type::Video).unwrap();
    let (index, base) = (stream.index(), stream.time_base());
    let mut decoder = codec::context::Context::from_parameters(stream.parameters()).unwrap().decoder().video().unwrap();
    let mut out = Vec::new();
    let mut read = |decoder: &mut codec::decoder::Video| {
        let mut picture = frame::Video::empty();
        while decoder.receive_frame(&mut picture).is_ok() {
            let at = picture.pts().unwrap() * 1000 * i64::from(base.numerator()) / i64::from(base.denominator());
            out.push((at, picture.data(0)[picture.stride(0) * 90 + 160]));
        }
    };
    let packets: Vec<_> = input.packets().filter(|(s, _)| s.index() == index).map(|(_, p)| p).collect();
    for packet in packets {
        decoder.send_packet(&packet).unwrap();
        read(&mut decoder);
    }
    decoder.send_eof().unwrap();
    read(&mut decoder);
    out
}

/// When the sound starts and stops, in ms.
fn tones(path: &Path, duration_ms: u64) -> Vec<(u64, u64)> {
    let pcm = render::SoundReader::mono(path, 16_000, duration_ms, &AtomicBool::new(false)).unwrap().unwrap();
    let loud: Vec<bool> = pcm.chunks(16).map(|ms| ms.iter().any(|s| s.abs() > 0.05)).collect();
    let mut out: Vec<(u64, u64)> = Vec::new();
    for (ms, _) in loud.iter().enumerate().filter(|(_, on)| **on) {
        match out.last_mut() {
            Some(last) if ms as u64 <= last.1 + 10 => last.1 = ms as u64,
            _ => out.push((ms as u64, ms as u64)),
        }
    }
    out
}

fn flash_starts(pictures: &[(i64, u8)]) -> Vec<i64> {
    let mut starts = Vec::new();
    let mut bright = false;
    for (at, shade) in pictures {
        if (*shade > 180) != bright {
            bright = !bright;
            if bright {
                starts.push(*at);
            }
        }
    }
    starts
}

fn span(start_ms: u64, end_ms: u64) -> Span {
    Span { start_ms, end_ms }
}

fn plain() -> Look {
    Look { camera: Camera::new(&[], 0.0), cues: Vec::new() }
}

/// How an edit gets its frames.
#[derive(Clone, Copy, Debug)]
enum By {
    Encoding,
    Copying,
}

fn rendered(source: &Path, output: &Path, cuts: &[Span], ms: u64, by: By) -> Plan {
    let plan = Plan::new(cuts, ms).unwrap();
    let go = AtomicBool::new(false);
    match by {
        By::Encoding => render::encode(source, output, &plan, plain(), None, &go, &mut |_| {}).unwrap(),
        By::Copying => assert!(copy::render(source, output, &plan, None, &go, &mut |_| {}).unwrap(), "not copied"),
    }
    plan
}

#[test]
fn sound_and_picture_stay_together_after_every_cut() {
    // Uneven cuts, off every frame and keyframe, one of them long enough to
    // jump over.
    let cuts = [span(0, 517), span(2_431, 2_777), span(4_333, 4_901), span(5_500, 5_641), span(7_013, 16_477), span(18_555, 20_000)];
    stays_together(20, &cuts, 8, By::Encoding);
    // Fewer: a copy needs parts longer than a keyframe distance.
    let cuts = [span(0, 1_517), span(6_431, 6_777), span(12_333, 21_901), span(29_013, 29_477), span(38_555, 40_000)];
    stays_together(40, &cuts, 27, By::Copying);
}

fn stays_together(seconds: u64, cuts: &[Span], flashes_left: usize, by: By) {
    let folder = tempfile::tempdir().unwrap();
    let (source, output) = (folder.path().join("a.mp4"), folder.path().join("b.mp4"));
    flashes(&source, seconds, u64::MAX);
    let plan = rendered(&source, &output, cuts, seconds * 1000, by);

    let expected: Vec<f64> =
        (0..seconds as u32).filter_map(|s| plan.place(f64::from(s) * 1000.0 + LATE_MS)).map(|at| at + LATE_MS).collect();
    let seen = flash_starts(&pictures(&output));
    let heard = tones(&output, plan.edited_ms() + 200);
    assert_eq!(expected.len(), flashes_left, "{expected:?}");
    for place in &expected {
        let flash = seen.iter().map(|s| (*s as f64 - place).abs()).fold(f64::MAX, f64::min);
        let tone = heard.iter().map(|(s, _)| (*s as f64 - place).abs()).fold(f64::MAX, f64::min);
        // A picture can only change with a frame, the sound at any time.
        assert!(flash <= 34.0, "picture {flash} ms off at {place}: {seen:?}");
        assert!(tone <= 3.0, "sound {tone} ms off at {place}: {heard:?}");
    }
    let end = pictures(&output).last().unwrap().0;
    let late = plan.edited_ms() as i64 + LATE_MS as i64 - end;
    assert!((0..=67).contains(&late), "{end} of {}", plan.edited_ms());
}

#[test]
fn a_still_screen_keeps_its_length_and_its_picture() {
    still_screen(span(1_300, 2_100), By::Encoding);
    // A keyframe comes soon after this one.
    still_screen(span(1_300, 1_950), By::Copying);
}

fn still_screen(cut: Span, by: By) {
    let folder = tempfile::tempdir().unwrap();
    let (source, output) = (folder.path().join("a.mp4"), folder.path().join("b.mp4"));
    flashes(&source, 12, 3_500);
    let plan = rendered(&source, &output, &[cut, span(6_000, 8_000)], 12_000, by);
    let shown = pictures(&output);
    // Nothing moved after 3.5 s, yet the video goes on as long as the sound.
    assert!(shown.last().unwrap().0 >= plan.edited_ms() as i64 - 70, "{:?}", shown.last());
    // The grey of second 3, all the way.
    let grey = shown.iter().filter(|(at, _)| *at > 2_800).map(|(_, shade)| *shade).collect::<Vec<_>>();
    assert!(grey.iter().all(|shade| (30..=48).contains(shade)), "{grey:?}");
    let tones = tones(&output, plan.edited_ms() + 200);
    assert_eq!(tones.len(), 10, "{tones:?}");
}

#[test]
fn the_picture_at_a_cut_is_the_one_that_was_on_screen() {
    picture_at_a_cut(By::Encoding);
    picture_at_a_cut(By::Copying);
}

fn picture_at_a_cut(by: By) {
    let folder = tempfile::tempdir().unwrap();
    let (source, output) = (folder.path().join("a.mp4"), folder.path().join("b.mp4"));
    flashes(&source, 10, u64::MAX);
    rendered(&source, &output, &[span(1_500, 7_500)], 10_000, by);
    let shown = pictures(&output);
    let at = |ms: i64| shown.iter().rev().find(|(t, _)| *t <= ms).unwrap().1;
    assert!((20..=32).contains(&at(1_450)), "second 1: {}", at(1_450));
    assert!((56..=68).contains(&at(1_525)), "second 7: {}", at(1_525));
    // Times only go forward.
    assert!(shown.windows(2).all(|w| w[0].0 < w[1].0));
}

#[test]
fn no_click_is_heard_at_a_cut() {
    no_click(By::Encoding);
    no_click(By::Copying);
}

fn no_click(by: By) {
    let folder = tempfile::tempdir().unwrap();
    let (source, output) = (folder.path().join("a.mp4"), folder.path().join("b.mp4"));
    flashes(&source, 6, u64::MAX);
    // Both sides of the cut are in the middle of a tone.
    let plan = rendered(&source, &output, &[span(1_100, 3_100)], 6_000, by);
    let pcm = render::SoundReader::mono(&output, 48_000, plan.edited_ms(), &AtomicBool::new(false)).unwrap().unwrap();
    let seam = 1_100 * 48 + 1024;
    let step = pcm[seam - 960..seam + 960].windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
    // A 440 Hz tone at half volume moves 0.03 from one sample to the next.
    assert!(step < 0.05, "a jump of {step} at the cut");
    assert!(pcm[seam - 24..seam + 24].iter().all(|s| s.abs() < 0.1));
}

/// The recording's bytes of every video frame.
fn frames_of(path: &Path) -> Vec<Vec<u8>> {
    let mut input = format::input(path).unwrap();
    let index = input.streams().best(media::Type::Video).unwrap().index();
    std::iter::from_fn(|| render::next_packet(&mut input, index)).map(|p| p.data().unwrap().to_vec()).collect()
}

#[test]
fn an_edit_of_an_edit_is_copied_too_and_holds_no_frame_that_was_cut() {
    let folder = tempfile::tempdir().unwrap();
    let [source, once, twice] = ["a.mp4", "b.mp4", "c.mp4"].map(|name| folder.path().join(name));
    flashes(&source, 20, u64::MAX);
    let first = rendered(&source, &once, &[span(3_300, 9_700)], 20_000, By::Copying);
    let recorded = frames_of(&source);
    let copied = |path: &Path| frames_of(path).iter().filter(|frame| recorded.contains(frame)).count();
    assert!(copied(&once) > 280, "{}", copied(&once));

    // Its header now lists the recorder's parameter sets and those of the
    // first edit; a second edit adds its own.
    rendered(&once, &twice, &[span(5_100, 7_900)], first.edited_ms(), By::Copying);
    let shown = pictures(&twice);
    assert!(shown.iter().all(|(_, shade)| *shade > 180 || !(41..=71).contains(shade)), "seconds 4 to 8 are gone: {shown:?}");
    assert!(shown.windows(2).all(|w| w[0].0 < w[1].0));
    assert!((super::super::media::duration_seconds(&twice).unwrap() - 10.8).abs() < 0.1);
}

#[test]
fn a_recording_without_sound_gets_a_silent_track() {
    let folder = tempfile::tempdir().unwrap();
    let [source, silent, output] = ["a.mp4", "s.mp4", "b.mp4"].map(|name| folder.path().join(name));
    flashes(&source, 10, u64::MAX);
    // The same video without its sound.
    let mut input = format::input(&source).unwrap();
    let stream = input.streams().best(media::Type::Video).unwrap();
    let (index, base) = (stream.index(), stream.time_base());
    let mut file = format::output(&silent).unwrap();
    let mut track = file.add_stream(None::<ffmpeg::Codec>).unwrap();
    track.set_parameters(stream.parameters());
    file.write_header().unwrap();
    let to = file.stream(0).unwrap().time_base();
    while let Some(mut packet) = render::next_packet(&mut input, index) {
        packet.set_stream(0);
        packet.rescale_ts(base, to);
        packet.write_interleaved(&mut file).unwrap();
    }
    file.write_trailer().unwrap();
    drop(file);
    let plan = rendered(&silent, &output, &[span(1_500, 5_500)], 10_000, By::Copying);
    assert!((super::super::media::duration_seconds(&output).unwrap() - plan.edited_ms() as f64 / 1000.0).abs() < 0.1);
    assert!(tones(&output, plan.edited_ms()).is_empty(), "a silent track, like a recording's");
}

/// Times a real recording both ways:
/// `CLIPY_EDIT_VIDEO=a.mp4 cargo test --release time_a_real_edit -- --ignored --nocapture`
/// The edits stay beside it. `CLIPY_EDIT_CUTS` is `from-to,from-to` in ms.
#[test]
#[ignore = "needs a recording"]
fn time_a_real_edit() {
    let source = std::path::PathBuf::from(std::env::var("CLIPY_EDIT_VIDEO").unwrap());
    let ms = (super::super::media::duration_seconds(&source).unwrap() * 1000.0) as u64;
    let cuts: Vec<Span> = std::env::var("CLIPY_EDIT_CUTS")
        .unwrap()
        .split(',')
        .map(|cut| cut.split_once('-').map(|(from, to)| span(from.parse().unwrap(), to.parse().unwrap())).unwrap())
        .collect();
    let plan = Plan::new(&cuts, ms).unwrap();
    let go = AtomicBool::new(false);
    let size = |path: &Path| std::fs::metadata(path).unwrap().len();
    let (copied, encoded) = (source.with_extension("copied.mp4"), source.with_extension("encoded.mp4"));
    let start = std::time::Instant::now();
    let did = copy::render(&source, &copied, &plan, None, &go, &mut |_| {});
    let copying = start.elapsed();
    let start = std::time::Instant::now();
    render::encode(&source, &encoded, &plan, plain(), None, &go, &mut |_| {}).unwrap();
    println!(
        "EDIT {} of {} ms: copied {did:?} in {copying:?}, {} bytes; encoded in {:?}, {} bytes; source {} bytes",
        plan.edited_ms(), ms, size(&copied), start.elapsed(), size(&encoded), size(&source),
    );
}

#[test]
fn a_cancelled_edit_stops() {
    let folder = tempfile::tempdir().unwrap();
    let source = folder.path().join("a.mp4");
    flashes(&source, 3, u64::MAX);
    let plan = Plan::new(&[span(0, 1_000)], 3_000).unwrap();
    let error = render::render(&source, &folder.path().join("b.mp4"), &plan, plain(), None, &AtomicBool::new(true), &mut |_| {});
    assert!(error.unwrap_err().to_string().contains("cancelled"));
}

#[test]
fn a_still_screen_moves_with_the_zoom_and_captions_come_and_go() {
    let folder = tempfile::tempdir().unwrap();
    let (source, output) = (folder.path().join("a.mp4"), folder.path().join("b.mp4"));
    flashes(&source, 10, u64::MAX);
    let plan = Plan::new(&[span(0, 1_000)], 10_000).unwrap();
    let look = Look {
        camera: Camera::new(&[camera::Click { ms: 3_000.0, x: 0.8, y: 0.8 }], 9_000.0),
        cues: vec![captions::Cue { start_ms: 6_510.0, end_ms: 7_490.0, text: "Saved".into() }],
    };
    render::render(&source, &output, &plan, look, None, &AtomicBool::new(false), &mut |_| {}).unwrap();
    let times: Vec<f64> = pictures(&output).iter().map(|(at, _)| *at as f64).collect();
    assert!(times.windows(2).all(|pair| pair[1] > pair[0]), "{times:?}");
    let within = |from: f64, to: f64| times.iter().filter(|at| (from..to).contains(at)).count();
    assert!(within(2_300.0, 4_300.0) >= 55, "smooth while it zooms: {}", within(2_300.0, 4_300.0));
    assert!((super::super::media::duration_seconds(&output).unwrap() - 9.0).abs() < 0.1);
}

fn write(dir: &Path, name: &str, value: Value) {
    std::fs::write(dir.join(name), serde_json::to_vec(&value).unwrap()).unwrap();
}

fn json_of(dir: &Path, name: &str) -> Value {
    super::super::viewer::read_json(&dir.join(name))
}

#[test]
fn an_edited_recording_only_says_what_its_video_still_shows() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("original");
    std::fs::create_dir_all(dir.join("frames")).unwrap();
    flashes(&dir.join("recording.mp4"), 10, u64::MAX);
    write(&dir, "metadata.json", json!({"recording_id": "original", "duration_ms": 10_000, "createdAtMs": 5, "mode": "local", "fps": 30}));
    write(&dir, "transcript.json", json!({"through_ms": 10_000, "language": "en", "gaps": [], "segments": [
        {"startMs": 0, "endMs": 1_900, "text": "Open the settings"},
        {"startMs": 4_100, "endMs": 5_900, "text": "my password is hunter2"},
        {"startMs": 8_000, "endMs": 9_800, "text": "and save"},
    ]}));
    write(&dir, "recording.cursor.json", json!({"events": [
        {"kind": "down", "time_ms": 1_000.0, "button": 1, "x": 10, "y": 90},
        {"kind": "down", "time_ms": 5_000.0, "button": 1, "x": 5, "y": 5},
        {"kind": "down", "time_ms": 9_000.0, "button": 1, "x": 9, "y": 9},
    ], "capture": {"x": 0, "y": 0, "width": 100, "height": 100}}));
    write(&dir, "moments.json", json!([
        {"timestamp_ms": 1_000, "reason": "opens settings", "frame_at_ms": 1_050, "source": "click", "x": 0.1, "y": 0.9},
        {"timestamp_ms": 5_000, "reason": "types hunter2"},
        {"timestamp_ms": 9_000, "reason": "saves"},
    ]));
    write(&dir, "agent-details.json", json!({"title": "Settings"}));
    std::fs::write(dir.join("keep"), b"").unwrap();
    std::fs::write(dir.join("meeting-notes.md"), b"hunter2").unwrap();
    std::fs::write(dir.join("recording.arec"), "- Status: Complete").unwrap();
    let before: Vec<_> = list(&dir);

    let id = "11111111-1111-4111-8111-111111111111";
    let temp = root.path().join(format!("{UNFINISHED}{id}"));
    let plan = Plan::new(&[span(4_000, 6_000)], 10_000).unwrap();
    let listened = Listened { heard: Heard::new(&[]), words: None };
    build(&dir, &temp, id, "Settings (edited)", &plan, &listened, &Extras { captions: true, zoom: true, music: None }, None, &AtomicBool::new(false), &mut |_| {}).unwrap();

    assert_eq!(list(&dir), before, "the original is untouched");
    assert_eq!(json_of(&temp, "metadata.json")["duration_ms"], 8_000);
    assert_eq!(json_of(&temp, "metadata.json")["recording_id"], id);
    assert_eq!(json_of(&temp, "metadata.json")["fps"], 30);
    let transcript = json_of(&temp, "transcript.json");
    assert_eq!(transcript["segments"][1], json!({"startMs": 6_000, "endMs": 7_800, "text": "and save"}));
    assert_eq!(transcript["through_ms"], 8_000);
    let frames = json_of(&temp, "frames.json");
    let times: Vec<_> = frames.as_array().unwrap().iter().map(|f| f["timestampMs"].as_u64().unwrap()).collect();
    assert_eq!(times, [1_000, 7_000]);
    // The zoom is on the way to the click in the corner, so the pointer is
    // nearer the middle of the frame than it was.
    let (x, y) = (frames[0]["x"].as_f64().unwrap(), frames[0]["y"].as_f64().unwrap());
    assert!((0.12..0.5).contains(&x) && (0.5..0.88).contains(&y), "{x} {y}");
    for file in frames.as_array().unwrap() {
        assert!(temp.join(file["frame"].as_str().unwrap()).is_file());
    }
    let arec = std::fs::read_to_string(temp.join("recording.arec")).unwrap();
    assert!(arec.contains("# Settings (edited)\n"));
    assert!(arec.contains("- Edited copy: 1 part was cut out of the original video, 2000 ms in all."));
    assert!(arec.contains("The captions in the picture were added by the edit. The picture zooms in around clicks"), "{arec}");
    assert_eq!(missing(&temp, 8_000), (Some(Missing::Drawn), Some(Missing::Drawn)), "not drawn a second time");
    assert!(json_of(&temp, "recording.cursor.json")["events"][0]["x"].as_f64().unwrap() > 10.0, "where the zoomed picture shows it");
    assert!(arec.contains("- Status: Complete"));
    assert!(arec.contains("- Duration: 8000 ms"));
    assert!(temp.join("keep").is_file());
    // What was cut is in no file of the edited recording.
    for (name, bytes) in list(&temp) {
        assert!(!String::from_utf8_lossy(&bytes).contains("hunter2"), "{name} still has it");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&temp).unwrap().permissions().mode() & 0o777, 0o700, "only for this account");
    }
    assert!(!temp.join("status.json").exists(), "not in the library before it is whole");
}

fn list(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        if entry.path().is_dir() {
            files.extend(list(&entry.path()));
        } else {
            files.push((entry.path().display().to_string(), std::fs::read(entry.path()).unwrap()));
        }
    }
    files.sort();
    files
}

#[test]
fn what_an_edit_left_behind_is_removed_and_recordings_are_not() {
    let root = tempfile::tempdir().unwrap();
    for name in [".clipy-edit-1", "11111111-1111-4111-8111-111111111111", ".other"] {
        std::fs::create_dir(root.path().join(name)).unwrap();
    }
    remove_unfinished(root.path());
    let mut left: Vec<_> = std::fs::read_dir(root.path()).unwrap().flatten().map(|e| e.file_name()).collect();
    left.sort();
    assert_eq!(left, [".other", "11111111-1111-4111-8111-111111111111"]);
}

#[test]
fn a_recording_and_its_edited_copy_say_who_got_the_transcript() {
    let dir = tempfile::tempdir().unwrap();
    let doc = |statement: &str| {
        format!("# A\n\n## Evidence boundaries\n\n{} {statement}\n\n## Transcript\n", clipy_local_edition::disclosure::BOUNDARY_INTRO)
    };
    let before = super::super::evidence_boundary(dir.path());
    std::fs::write(dir.path().join("recording.arec"), doc(&before)).unwrap();
    let claude = clipy_local_edition::disclosure::Recipient { name: "Anthropic".into(), host: "Claude Code, on your own plan".into() };
    super::super::record_edit_recipient(dir.path(), claude).unwrap();
    let after = std::fs::read_to_string(dir.path().join("recording.arec")).unwrap();
    assert!(after.contains("The transcript text was sent to Anthropic (Claude Code, on your own plan) to choose cuts for an edit."), "{after}");
    assert!(!after.contains("Nothing from this recording left this computer."));
    assert_eq!(after, doc(&super::super::evidence_boundary(dir.path())));
    // One from an older version, and one that is no AREC of Clipy's.
    std::fs::write(dir.path().join("recording.arec"), doc("Everything stays here.")).unwrap();
    let codex = clipy_local_edition::disclosure::Recipient { name: "OpenAI".into(), host: "Codex, on your own plan".into() };
    super::super::record_edit_recipient(dir.path(), codex.clone()).unwrap();
    let after = std::fs::read_to_string(dir.path().join("recording.arec")).unwrap();
    assert!(after.contains("Everything stays here. The transcript text was sent to Anthropic (Claude Code, on your own plan) and OpenAI"), "{after}");
    assert!(after.ends_with("for an edit.\n\n## Transcript\n"), "{after}");
    std::fs::write(dir.path().join("recording.arec"), "# Other\n").unwrap();
    assert!(super::super::record_edit_recipient(dir.path(), codex).is_err(), "nothing is sent that cannot be stated");
    assert!(STATEMENTS.contains(&clipy_local_edition::disclosure::FILE), "the edited copy keeps the record");
}

/// A tone in a WAV file, as a stand-in for a song.
fn song(path: &Path, seconds: usize, hz: f32, loud: f32) {
    let rate = 44_100_u32;
    let samples: Vec<u8> = (0..rate as usize * seconds)
        .flat_map(|n| (((n as f32 * hz * std::f32::consts::TAU / rate as f32).sin() * loud * 32_767.0) as i16).to_le_bytes())
        .collect();
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + samples.len() as u32).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16_u32.to_le_bytes());
    for value in [1_u16, 1] {
        wav.extend_from_slice(&value.to_le_bytes());
    }
    wav.extend_from_slice(&rate.to_le_bytes());
    wav.extend_from_slice(&(rate * 2).to_le_bytes());
    for value in [2_u16, 16] {
        wav.extend_from_slice(&value.to_le_bytes());
    }
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&(samples.len() as u32).to_le_bytes());
    wav.extend_from_slice(&samples);
    std::fs::write(path, wav).unwrap();
}

/// How loud one pitch is between two times, in dB of full scale.
fn pitch_db(pcm: &[f32], from_ms: usize, to_ms: usize, hz: f32) -> f32 {
    let part = &pcm[from_ms * 16..to_ms * 16];
    let (mut a, mut b) = (0.0_f64, 0.0_f64);
    for (n, sample) in part.iter().enumerate() {
        let angle = f64::from(n as f32 / 16_000.0 * hz) * std::f64::consts::TAU;
        a += f64::from(*sample) * angle.cos();
        b += f64::from(*sample) * angle.sin();
    }
    (20.0 * (2.0 * a.hypot(b) / part.len() as f64).max(1e-9).log10()) as f32
}

#[test]
fn music_goes_under_the_voice_whether_the_picture_is_copied_or_not() {
    let folder = tempfile::tempdir().unwrap();
    let (source, file) = (folder.path().join("a.mp4"), folder.path().join("My song.wav"));
    flashes(&source, 24, u64::MAX);
    // Far too loud, and shorter than the video.
    song(&file, 9, 1_000.0, 0.9);
    let go = AtomicBool::new(false);
    let music = music::prepare(&file, folder.path(), &go).unwrap();
    assert_eq!(music.name, "My song");
    assert!(music::is_prepared(folder.path(), &music.path) && !music::is_prepared(folder.path(), &file));

    let plan = Plan::new(&[span(20_000, 22_000)], 24_000).unwrap();
    // The "voice" is a tone; here it speaks from 8 to 12 seconds.
    let mut pcm = vec![0.0_f32; 24 * 16_000];
    for (n, sample) in pcm.iter_mut().enumerate().take(12 * 16_000).skip(8 * 16_000) {
        *sample = (n as f32 * 0.2).sin() * 0.1;
    }
    let heard = Heard::new(&pcm);
    let volume = Volume::new(&heard, &plan);
    let bed = Bed { path: music.path, volume };
    for by in [By::Encoding, By::Copying] {
        let output = folder.path().join("b.mp4");
        match by {
            By::Encoding => render::encode(&source, &output, &plan, plain(), Some(&bed), &go, &mut |_| {}).unwrap(),
            By::Copying => assert!(copy::render(&source, &output, &plan, Some(&bed), &go, &mut |_| {}).unwrap()),
        }
        let pcm = render::SoundReader::mono(&output, 16_000, 22_000, &go).unwrap().unwrap();
        let music = |from, to| pitch_db(&pcm, from, to, 1_000.0);
        let (between, under, again) = (music(4_300, 4_900), music(8_800, 8_950), music(14_300, 14_900));
        assert!((between - under - 10.0).abs() < 2.0, "{by:?}: {between} and {under}");
        assert!((between - again).abs() < 1.5, "{by:?}: {between}, then {again} the second time");
        assert!(music(0, 100) < between - 12.0 && music(21_900, 22_000) < between - 12.0, "{by:?}: no fades");
        // The recording's own sound is still there, where it was.
        assert!(pitch_db(&pcm, 5_050, 5_200, 440.0) > -12.0);
        assert_eq!(flash_starts(&pictures(&output)).len(), 22, "{by:?}");
    }
}

#[test]
fn only_a_file_with_sound_becomes_music() {
    let folder = tempfile::tempdir().unwrap();
    let go = AtomicBool::new(false);
    let text = folder.path().join("notes.mp3");
    std::fs::write(&text, "not a song").unwrap();
    let silent = folder.path().join("silent.wav");
    song(&silent, 3, 440.0, 0.0);
    for file in [&text, &silent, &folder.path().join("gone.mp3")] {
        assert_eq!(music::prepare(file, folder.path(), &go).unwrap_err().to_string(), crate::i18n::t("errors.editMusicUnreadable"));
    }
    assert_eq!(std::fs::read_dir(folder.path().join("edit-music")).map_or(0, Iterator::count), 0);
    // A video's sound can be music too.
    let video = folder.path().join("a.mp4");
    flashes(&video, 4, u64::MAX);
    assert!((music::length_ms(&music::prepare(&video, folder.path(), &go).unwrap().path).unwrap() - 4_000.0).abs() < 60.0);
}
