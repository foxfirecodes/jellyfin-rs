# Atmos resume test

Open **Atmos Resume Test** on the Android TV home screen. Leave the TV and soundbar audio settings as they were when the gap occurred.

1. Select **Normal resume**. It plays a short audio excerpt, pauses for 1.2 seconds, then resumes. Listen for the pop and whether the first sound is cut off.
2. Select **Primed resume**. It plays the same excerpt with the same pause. When the screen says **Priming Atmos**, the player sends 1.216 seconds of encoded silence before the excerpt resumes. Listen throughout the resume for the same first sound.
3. Repeat in the opposite order. For each trial, note whether the first sound is intact and whether the Atmos badge appears again.

The app plays both versions through Media3 with Dolby Digital Plus passthrough. It contains just the audio excerpts and runs offline. **Back** cancels the trial.

## Build a private copy

Choose a 48 kHz, 5.1 DD+ Atmos sample with at least seven seconds of audible material and a 1.216-second span of silence on its first audio track. Supply the start of each span in seconds.

```sh
mise run qa:atmos-resume -- /path/to/test.mkv SAMPLE_START_SECONDS SILENCE_START_SECONDS
adb install -r dist/atmos-resume-test.apk
adb logcat -d -s AtmosResumeQA
```

Treat the APK as private because it contains copied audio. Keep it out of release feeds. The build copies the original compressed frames, inserts silence at the 3.072-second pause point, and packages both variants. The app logs the output encoding, pause position, audio progress, and underruns. Those logs measure the Android output and the listening test measures what reaches the soundbar.
