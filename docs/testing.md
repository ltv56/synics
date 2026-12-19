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

In `synics --console` or the bar, a browser video (Chrome, Edge, Firefox, Brave, Opera, Vivaldi) whose lyrics
were found is listened to once: 2 s after the lyrics load it records 8 s of that browser, asks Shazam, and
saves the result in `%APPDATA%\synics\auto-offsets.json` (same keys as `offsets.json`, `offset_ms` positive =
lyrics earlier). A second try follows 25 s later if the first one fails. Spotify and other players are not listened to.

Check:
1. Play a music video that has a lead-in (talking or a title card) in the browser, Spotify silent. The status line
   says `aligned: lyrics -12.3 s` (the number is how much later the lyrics are read) and the file appears; lyrics now match the singing.
2. Play the same video again: no second capture, the saved shift is used at once.
3. Mute the tab before it starts: after two tries the status says `not aligned: no sound from the browser`, no file entry.
4. Seek or pause while it listens: `playback jumped while listening`, nothing saved.
5. Put the song in `offsets.json`: it is still listened to, and the hand value is added to the measured one.
6. Delete the entry from `auto-offsets.json` to measure again. A file that isn't valid JSON is left alone (nothing is saved over it).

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
