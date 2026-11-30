---
title: Set up the OBS replay buffer for QlipQ
description: Configure OBS Studio's replay buffer to capture the last few minutes on a hotkey — the ideal source for QlipQ.
order: 2
---

The **replay buffer** keeps the last few minutes of gameplay in memory and writes them to disk only when you press a hotkey. It is the perfect companion to QlipQ: you capture moments as they happen, and QlipQ queues each saved clip for editing.

## 1. Choose an output mode

Open **Settings → Output**. Either _Simple_ or _Advanced_ mode works; Advanced unlocks multiple audio tracks (recommended for QlipQ's per-track mixing).

![OBS Settings → Output with the Output Mode list open, showing Simple and Advanced](./obs-replay-buffer/output-mode.webp)

## 2. Enable the replay buffer

- **Simple mode:** tick `Replay Buffer`, then set `Maximum Replay Time` (e.g. 120s).
- **Advanced mode:** go to the `Replay Buffer` tab, tick `Enable Replay Buffer`, then set `Maximum Replay Time`.

![Advanced output mode: the Replay Buffer tab with Enable Replay Buffer ticked and Maximum Replay Time set to 120 s](./obs-replay-buffer/advanced-replay-buffer.webp)

![Simple output mode: the Recording section set to Matroska Video (.mkv) and the Replay Buffer section ticked with Maximum Replay Time set to 120 sec](./obs-replay-buffer/simple-replay-buffer.webp)

> **Format:** choose `mkv` (or fragmented `mp4`) as the recording format. Plain `mp4` can corrupt if OBS crashes mid-record. QlipQ reads `mkv` happily and can remux on export. MKV also preserves OBS's per-track names (Master/Mic/Desktop/…), which `mp4` does not.

## 3. Set the recording path

Under **Settings → Output → Recording**, set the `Recording Path`. This is the folder you will add to QlipQ's **watched folders** (QlipQ can auto-detect it).

![Advanced output mode: the Recording tab with Recording Path, Recording Format set to Matroska Video (.mkv), and audio tracks 1, 2 and 3 ticked](./obs-replay-buffer/recording-path.webp)

## 4. Enable multiple audio tracks (optional but recommended)

In Advanced output mode you can record each audio source to its own track:

1. **Settings → Output → Recording → Audio Track:** tick the tracks you want (e.g. Track 1 = mix, Track 2 = desktop, Track 3 = mic).
2. Select the gear button at the bottom of the **Audio Mixer** to open `Advanced Audio Properties`, then assign each source to tracks.

![Advanced Audio Properties with Desktop Audio on tracks 1 and 2, and Mic/Aux on tracks 1 and 3](./obs-replay-buffer/audio-tracks.webp)

QlipQ detects every audio track in the file, so you can mute the mic or rebalance levels per clip at export time.

## 5. Set a filename format QlipQ can read

Go to **Settings → Advanced → Recording → Filename Formatting**. QlipQ parses the timestamp from the name and treats any leading text as the _source_ (game/scene). Good options:

```text
%CCYY-%MM-%DD %hh-%mm-%ss
%CCYY-%MM-%DD_%hh-%mm-%ss
```

![Settings → Advanced → Recording with Filename Formatting set to %CCYY-%MM-%DD %hh-%mm-%ss and the Replay Buffer Filename Prefix set to Replay](./obs-replay-buffer/filename-format.webp)

OBS also adds the `Replay Buffer Filename Prefix` (`Replay` by default) to saved replays. QlipQ ignores it.

Want the game name in the clip too? Prefix it, e.g. `Apex %CCYY-%MM-%DD %hh-%mm-%ss`. QlipQ surfaces it as the `{source}` token in your naming template (and stamps it into the exported clip's metadata).

To add the game name automatically, use [QlipQRenamer](/guide/organize-by-game), our optional OBS Lua script. It sorts saved replays into per-game folders and can prefix filenames with the detected game title. QlipQ reads the game from either the folder or the filename.

## 6. Assign hotkeys

Open **Settings → Hotkeys** and bind `Start Replay Buffer`, `Save Replay`, and `Stop Replay Buffer`. Type `replay` in the **Filter** box to list only those three.

![Settings → Hotkeys filtered to "replay", with Start Replay Buffer, Stop Replay Buffer and Save Replay bound to keys](./obs-replay-buffer/hotkeys.webp)

## 7. Run it

![The OBS Controls dock with the Start Replay Buffer button](./obs-replay-buffer/controls-dock.webp)

1. Start the replay buffer.
2. Play. When something good happens, press **Save Replay**.
3. OBS writes a clip into your recording folder.
4. QlipQ picks it up in the **Queue** — open it, trim, and export.

**Next:** point QlipQ at your recording folder in [Getting started](/guide/getting-started).
