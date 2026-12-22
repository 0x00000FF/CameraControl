# Testing on real footage

`cctv-bench` sends recorded footage through the same capture and vision code as the camera, writes real recording files, and compares the result with the annotations of the datasets. The footage shows real people: keep it outside the repository, never pass it on, and never try to find out who somebody is.

## Running it

About 30 GB of disk is needed for the footage.

```sh
scripts/fetch-models.sh  /data/models
scripts/fetch-footage.sh /data/footage            # or only some: ... caviar meva
cargo build --release -p cctv-bench
B="target/release/cctv-bench"
A="--manifest crates/cctv-bench/manifest.toml --footage /data/footage --models /data/models"

$B run   $A --out /data/out/now --part held --jobs 2 --threads 3   # everything, one file per clip
$B score --out /data/out/now --part held                          # tables; --failures lists what to look at
```

Rules can be tried without running the models each time:

```sh
$B record $A --out /data/out/rec --memory /data/memory
$B again  $A --out /data/out/try --memory /data/memory --whole /data/out/now --fps 15
```

`again` takes motion, recording files and speed from the full run given with `--whole`. `--real-time` plays at the camera's pace and is the only mode whose latency means anything; run it alone on the machine and note `uptime`.

## Rules for judging a change

- Every clip is marked `tune` or `held` in `crates/cctv-bench/manifest.toml`. Choose rules and thresholds on `tune` only, then confirm once on `held`.
- Look at the failures as pictures, not only at the figures.
- "0 of n" is not 0 %. Intervals are 95 %: Wilson for counts, resampled by person for names.
- A wrong name is worse than a missing one, and a wrong direction worse than "unknown".

## Footage

| Set | Shows | Tuning | Held out | Licence |
|---|---|---|---|---|
| ChokePoint | one person after another through a portal, from above, with ids | portal 1 | portal 2 | research and personal experiments, not commercial |
| MEVA | doors, stairs, lobbies, waiting rooms, 5 min each | 7 and 9 March | other days, and cameras not in tuning | CC BY 4.0 |
| CAVIAR | lobby and shop entrances, 384x288 | see the manifest | see the manifest | CC BY-SA |

MEVA's actors and most of its cameras appear on both sides, so its held-out part is new days, not new people. ChokePoint is easy: people walk towards the camera one at a time.

## Results

State of 23 December 2026. "Before" is the first version of the pipeline, run in full at 10 looks per second. The name threshold is 0.50 in every column. Counts are in brackets, with 95 % intervals where they matter.

How "now" was measured differs:

- **CAVIAR**: a full run at the shipped 10 looks per second, recording files included.
- **MEVA and ChokePoint**: the current rules replayed on recorded detections, at 7.5 and at 15 looks per second. The shipped 10 lies between them and has not been run in full. Motion and recording there come from the "before" run, whose motion detection is the same.

### Recording

| Set (both parts) | Passages | At least partly recorded, before | Now |
|---|---|---|---|
| MEVA, 390 min | 664 | 664 | not run again in full |
| ChokePoint, 101 min | 1282 | 1282 | not run again in full |

CAVIAR's figures are too small for "at least partly" to say enough, so there every second counts. Of the 298 people who appear later than 5 s into a clip (before that no pre-roll exists), 9 were missing from the recording for part of the time, now 6, for 0.8 to 7.2 s each.

Recording now goes on while vision follows somebody who stands still. The six who are still missing are about 6 to 35 pixels tall, and the detector scores them no higher than furniture. **Scenes in which people are less than about 40 pixels tall need `recording.mode = "continuous"`.**

Quiet scenes: 12 MEVA clips, 1 hour. 8 motion triggers, 175 s recorded, all of it around those triggers; nobody logged.

### Log entries, held-out part

"Logged twice" and "split" count one person with several entries or tracks, "merged" several people in one entry.

| MEVA, 62 clips, 310 min, 441 passages | Before | Now, 7.5/s | Now, 15/s |
|---|---|---|---|
| Found | 88.9 % (392/441) | 91.4 % (403/441) | 94.6 % (417/441) |
| Split | 4.8 % (19/392) | 6.0 % (24/403) | 8.9 % (37/417) |
| Logged twice | 1.8 % (7/392) | 3.5 % (14/403) | 4.1 % (17/417) |
| Merged | 17.1 % (58/340) | 14.7 % (54/368) | 16.0 % (61/381) |
| Direction right | 77.7 % (248/319) | 85.9 % (280/326) | 86.3 % (289/335) |
| Direction wrong | 0.9 % (3/319; 0.3-2.7) | 1.5 % (5/326; 0.7-3.5) | 1.8 % (6/335; 0.8-3.9) |

The rest of the directions are "unknown". More people are found and get a direction; more are logged twice, and wrong directions have not become fewer. About 60 % of MEVA's entries belong to people the dataset does not annotate, so false entries cannot be counted there.

| CAVIAR, 37 clips, 33 min, 221 passages | Before | Now, 10/s |
|---|---|---|
| Found | 71.5 % (158/221) | 72.4 % (160/221) |
| Split | 19.6 % (31/158) | 26.9 % (43/160) |
| Logged twice | 10.1 % (16/158) | 18.1 % (29/160) |
| Merged | 15.8 % (26/165) | 10.8 % (20/185) |
| Direction right | 15 of 18 | 17 of 18 |
| Logged, nobody there | 2.8 % (5/181) | 2.3 % (5/214) |

By place, on MEVA at 15/s and CAVIAR (replayed at 15/s): close door 67 of 67 found, stairs and entrance 156 of 165, dim underpass 59 of 61, waiting room 35 of 44, CAVIAR corridor 93 of 102, shop front 51 of 59, straight down through a fisheye lens 18 of 60.

### Names, ChokePoint, held-out part

54 clips, 60 min, 681 passages, 29 people who are not in the tuning part.

| | Before | Now, 7.5/s | Now, 15/s |
|---|---|---|---|
| Registered person named | 97.5 % (395/405) | 99.6 % (472/474) | 99.6 % (478/480) |
| Wrong name | 0 of 405 | 0 of 474 | 0 of 480 |
| Stranger named | 1.5 % (8/521) | 0.2 % (1/521) | 0 of 521 |
| Visitor keeps the number | 82.2 % (143/174) | 99.4 % (173/174) | 100.0 % (174/174) |
| Merged | 2.9 % (19/650) | 1.8 % (12/679) | 1.2 % (8/682) |

With 29 people, no error at all still allows a rate of up to 11.7 % per person (95 %). The stranger named at 7.5/s was on a track that held two people; tracks of one person gave no wrong name. ChokePoint is far easier than a real door: good light, one person at a time, facing the camera.

### Not measured yet

- Latency, dropped frames and memory over an hour, on a machine doing nothing else.
- MEVA and ChokePoint in full at 10 looks per second with the current code.
- The disturbed copies in the manifest (noise, darkness, blur, shake, frame loss) with the current code.
- Masks, hats and East Asian faces in video, and the real door camera.
