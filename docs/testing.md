# Testing by hand

## Lyric timing offset

`%APPDATA%\synics\offsets.json`, read each time a new track starts. Positive values show lyrics earlier.

```json
{
  "global_ms": 0,
  "songs": [
    { "artist": "Quân A.P Official", "title": "Exact title from --probe", "duration_secs": 318, "offset_ms": -2000 }
  ]
}
```

`artist`, `title` and `duration_secs` are what `synics --probe` prints for the playing track. Case and
accents don't matter; the duration may differ by up to 2 s.

Check: run `synics --console`, note when a line appears, set `global_ms` to `5000`, restart the track:
lines now appear 5 s earlier. A file that isn't valid JSON is ignored with a warning.

## Nudging the timing with the keyboard

With the bar running (`synics`, not `--console`): `Ctrl+Alt+→` shows the lyrics 0.5 s earlier, `Ctrl+Alt+←` 0.5 s
later (hold to repeat). The tray tooltip says `timing +2.0 s` (with `hand`/`measured` parts when Shazam measured one).
The change applies at once and is written to the song's entry in `offsets.json` (about 0.4 s after the last press,
and when the track changes). It is added to `global_ms` and to the measured shift.

Check:
1. Play a song, press `Ctrl+Alt+→` four times: lines appear 2 s earlier, the file has the entry with `offset_ms: 2000`.
2. Play the song again: the shift is kept. Press `Ctrl+Alt+←` four times: the entry is gone from the file.
3. Hand edits to `global_ms` and other songs survive a nudge. A file that isn't valid JSON is left alone and a message is printed.
4. A browser video with a saved measurement: nudging adds to it (tooltip shows both parts).

## Recording a browser's sound

`synics --capture <secs> <out.wav> [browser.exe]` records only what the browser plays (WASAPI process
loopback, needs Windows 10 build 20348 or later). Without a browser name it takes the first of Chrome, Edge,
Firefox, Brave, Opera, Vivaldi that is running.

Check: play a video in the browser and Spotify at the same time, run `synics --capture 6 clip.wav`, open `clip.wav`:
only the video is heard. With nothing playing the file is short or silent and the command still exits 0.

## Recognising a clip with Shazam

`synics --shazam <clip.wav>` builds Shazam's signature of a 16 kHz mono wav (what `--capture` writes), asks
Shazam and prints `title - artist (clip starts N s into the song)`. `--shazam <clip.wav> --sig` only prints the
signature (no network). It needs the internet; Shazam's endpoint is unofficial and answers HTTP 429 when asked
too often, so wait a minute and retry.

Check: play a music video in the browser, run `synics --capture 10 clip.wav`, then `synics --shazam clip.wav`.
The song matches the video and the offset is where the clip began inside the song (video position minus lead-in).
Silence prints `no match`; no internet prints `Shazam lookup failed`.

## Automatic alignment of browser videos

In `synics --console` or the bar, the first 8 s capture starts 2 s after Synics loads lyrics for a supported
browser video (Chrome, Edge, Firefox, Brave, Opera, Vivaldi). Capture starts are about 30 s apart during
unverified playback and about 10 s apart when retrying. Synics stops after four consecutive failed attempts.
When Shazam answers that it is asked too often (HTTP 429), that is not counted: Synics waits 5 s, then twice as long
each time up to 120 s, and prints `Shazam is busy, trying again in … s`. If the answer has a `Retry-After` header in seconds, that wait is used instead
(1 hour at most).
Two readings for the same recording must agree within 500 ms to save a new offset. Synics saves the later reading
at the earlier sample's video position in `%APPDATA%\synics\auto-offsets.json`. A positive offset shows lyrics earlier.
After a missed sample, one reading is enough to move the lyrics, but not to save: it must be the recording heard
before, 3 s or more later, and no later than the time since the last good sample allows. It holds until two readings
agree or the old offset is heard again. A pause or seek does not undo any of this.
In a song already heard well, one missed sample hides the lyrics for up to 20 s from where it began, or until the song
is heard again.

Check:
1. Play a music video in a browser, Spotify silent. After the first recognition, expect
   `retrying alignment: offset is not confirmed`. The offset file updates when `aligned: lyrics …` appears.
2. Play across a scene inserted between parts of the same song. Once two readings after the scene agree, check the
   lyrics there; they should be right from the first `offset is not confirmed` after the scene. Then rewind to the
   earlier part. Replay the verified part and check that it uses both saved offsets without capturing again. When the
   new offset shows lyrics 3 s or more later than the one before it, that many seconds just before its position are
   taken as the inserted scene and hidden. Missed samples can hide part of a scene too. Both edges are approximate.
3. Mute the tab before it starts. After four unsuccessful attempts, expect `not aligned` and the last failure reason.
4. Seek or pause during a capture. Synics discards the interrupted reading. A prior saved offset stays in effect.
5. Put the song in `offsets.json`: it is still listened to, and the hand value is added to the measured one.
6. Delete the entry from `auto-offsets.json` to measure again. A file that isn't valid JSON is left alone (nothing is saved over it).
7. Play a remix that Shazam answers as the original, such as `youtube.com/watch?v=YQ-qToZUybM`. Expect
   `heard "Die For You", the video is "…(Remix…"` and no `aligned`. The lyrics stay up and nothing is saved.
   An answer is used only when it and the video title agree on "remix".

For the local 20 s dialogue fixture and live browser trials, run `node .local/mv-segment-check.mjs`. It uses the
existing assets in `.local/mv-timing-bench` and `.local/mv-real-browser.mjs`, creates isolated settings and a browser
profile, and writes the combined report and logs under `.local/mv-segment-runs`. It tries Vivaldi first, then Edge
if Vivaldi is unavailable or already open. The test profile needs to be the only instance of the selected browser.
If live MV playback fails, the runner checks replay against the archived MV and studio cue data.

## Finding lyrics by sound

When the title of a browser video (under 15 minutes) finds no lyrics, Synics listens and looks them up by the name
Shazam gives. Two answers must agree (same recording, shift within 500 ms) before anything is shown, so expect about
20-30 s. It gives up after four tries. Not for Spotify, mixes or network errors.

Check:
1. Play a music video whose title finds nothing. In `--console`, expect `no synced lyrics found`, then
   `heard "…" by …` and `loaded … timed lines`; lines follow the singing. Settings… says "Listening…" meanwhile.
2. Play a video without music. Expect `not aligned: …` after four tries and no more listening.

## Lyrics off stops listening

Check, hovering the tray icon for the status:
1. Hide the bar (Ctrl+Alt+L), then play a music video not measured before. No `listening for alignment`.
2. Show the bar. Listening starts within 10 s.
3. Hide it during a recording. No result and no failed try.
4. With the bar hidden, Settings… → ••• → "Listen again" still runs one round, then stops listening.

## Timing window ("Settings…" in the tray menu)

Drawn like design A of https://claude.ai/artifact/8mfg2Dku9yHmzsbChBsGse: the lyrics first, on the song's picture,
dimmed. Always dark.

1. Play a song with lyrics in a browser, tray icon → right-click → "Settings…": title, "artist · Browser", the song's
   thumbnail, five lyric lines with the sung one large, then − / "On time" / +, Reset and •••.
2. Click a line the moment you hear it start: it becomes the sung one and the pill says how much earlier or later.
   While the song is paused the lines do nothing.
3. − / + move 0.1 s. Hold one: after a short pause it keeps going; slide off the button and it stops.
4. ••• opens the drawer: "Auto-aligned …" with "Listen again", "Total", −0.5 / +0.5, a field, and the hotkey hint.
   Spotify has no "Auto-aligned" row and no "Listen again".
5. Click the field, type `1.5`, Enter: "1.5 s earlier". Esc, or clicking elsewhere, drops what was typed.
6. "Listen again": the window shrinks and says "Listening to …"; the old measurement stays until a new one is found.
   If nothing is heard the row reads "Not heard, still …".
7. Reset: "On time", and the song's entry leaves `offsets.json`.
8. A long sung line gets smaller type instead of being cut.
9. Change track or stop the player: `Looking for lyrics…`, `Timing needs lyrics.`, `Nothing is playing`.
10. "Settings…" again: the same window comes to the front. Close it and reopen: works.
11. Move the window to a monitor with another scale (not tested before): text stays sharp and the buttons still hit.

## Direct2D renderer

1. Play a song with synced lyrics. Check that the bar follows the vocals, then switch songs and check that it updates.
2. Drag the bar between displays with different scaling. Check that the text stays sharp and the lyrics keep updating.
3. Open Settings from the tray. Hold + until the offset repeats, then release it. The offset should stop changing.

## Media sessions

- `synics --probe` prints every media session 20 times, with the buttons each player offers (`controls:`).
  `*` marks the one the lyrics follow.
- `synics --probe watch` keeps the session chosen at the start and prints it beside a fresh list for about 60 s.
  Switch tabs, start a second player or close the source and see what the held one does.
- `synics --probe pause spotify` sends one command (`play`, `pause`, `next`, `previous`, `seek <secs>`) to the
  session whose app id contains the last word. It must match exactly one session.

Check: play a browser video, run `synics --probe pause <browser name>`: `accepted: true` and `after` shows
`[paused]`. `synics --probe pause nothing` says no media session matches and exits 1.

