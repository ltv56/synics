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
