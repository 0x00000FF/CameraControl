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
$B record $A --out /data/out/rec --memory /data/memory --every 1
$B again  $A --out /data/out/try --memory /data/memory --whole /data/out/now --fps 15
```

`--jitter 1`, `2` and so on shift the looks by chance; compare rules over several of them. `again` takes motion, recording files and speed from the full run given with `--whole`. `--real-time` plays at the camera's pace and is the only mode whose latency means anything; run it alone on the machine and note `uptime`.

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

"Now" is a full run at the shipped 10 looks per second, recording files included. MEVA and ChokePoint ran with the code of commit 7a0b343, CAVIAR with that of 93904c4, before names were shown sooner.

### Recording

| Set (both parts) | Passages | At least partly recorded, before | Now |
|---|---|---|---|
| MEVA, 390 min | 664 | 664 | 664 |
| ChokePoint, 101 min | 1282 | 1282 | 1282 |

No frame was dropped, and all 17322 timestamps checked in the recordings were right.

CAVIAR's figures are too small for "at least partly" to say enough, so there every second counts. Of the 298 people who appear later than 5 s into a clip (before that no pre-roll exists), 9 were missing from the recording for part of the time, now 6, for 0.8 to 7.2 s each.

Recording now goes on while vision follows somebody who stands still. The six who are still missing are about 6 to 35 pixels tall, and the detector scores them no higher than furniture. **Scenes in which people are less than about 40 pixels tall need `recording.mode = "continuous"`.**

Quiet scenes: 12 MEVA clips, 1 hour. 8 motion triggers, 175 s recorded, all of it around those triggers; nobody logged.

### Log entries, held-out part

"Logged twice" and "split" count one person with several entries or tracks, "merged" several people in one entry.

| MEVA, 62 clips, 310 min, 441 passages | Before | Now |
|---|---|---|
| Found | 88.9 % (392/441; 85.6-91.5) | 93.7 % (413/441; 91.0-95.6) |
| Split | 4.8 % (19/392; 3.1-7.4) | 7.7 % (32/413; 5.5-10.7) |
| Logged twice | 1.8 % (7/392; 0.9-3.6) | 3.1 % (13/413; 1.8-5.3) |
| Merged | 17.1 % (58/340; 13.4-21.4) | 17.2 % (63/367; 13.7-21.4) |
| Direction right | 77.7 % (248/319; 72.9-82.0) | 87.1 % (291/334; 83.1-90.3) |
| Direction wrong | 0.9 % (3/319; 0.3-2.7) | 2.4 % (8/334; 1.2-4.7) |

The rest of the directions are "unknown". More people are found and get a direction. The price: more are split or logged twice, and there are more wrong directions, 5 of the 8 in one crowded lobby. About 60 % of MEVA's entries belong to people the dataset does not annotate, so false entries cannot be counted there.

| CAVIAR, 37 clips, 33 min, 221 passages | Before | Now, 10/s |
|---|---|---|
| Found | 71.5 % (158/221) | 72.4 % (160/221) |
| Split | 19.6 % (31/158) | 26.9 % (43/160) |
| Logged twice | 10.1 % (16/158) | 18.1 % (29/160) |
| Merged | 15.8 % (26/165) | 10.8 % (20/185) |
| Direction right | 15 of 18 | 17 of 18 |
| Logged, nobody there | 2.8 % (5/181) | 2.3 % (5/214) |

Found by place: close door 67 of 67, stairs and entrance 155 of 165, stairwell 69 of 72, dim underpass 59 of 61, waiting room 32 of 44; on CAVIAR corridor 92 of 102, shop front 52 of 59, straight down through a fisheye lens 16 of 60.

### Names, ChokePoint, held-out part

54 clips, 60 min, 681 passages, 29 people who are not in the tuning part.

| In the log | Before | Now |
|---|---|---|
| Registered person named | 97.5 % (395/405) | 99.6 % (478/480) |
| Wrong name | 0 of 405 | 0 of 480 |
| Stranger named | 1.5 % (8/521) | 0.2 % (1/521) |
| Visitor keeps the number | 82.2 % (143/174) | 100 % (174/174) |
| Merged | 2.9 % (19/650) | 1.6 % (11/680) |

The stranger was named on a track that held two people; tracks of one person gave no wrong name (0 of 998). With 29 people, no error at all still allows a rate of up to 11.7 % per person (95 %). ChokePoint is far easier than a real door: good light, one person at a time, facing the camera.

Since then the log withholds a name when faces that do not fit it look like each other, because then two people were on the track. Such a passage is stored without a face, so that it is not grouped with anybody either. ChokePoint in full at 10/s:

| In the log | Tuning, before | With the rule | Held out, before | With the rule |
|---|---|---|---|---|
| Registered person named | 450 of 450 | 448 of 450 | 478 of 480 | 477 of 480 |
| Wrong name | 0 of 450 | 0 of 450 | 0 of 480 | 0 of 480 |
| Stranger named | 0 of 450 | 0 of 450 | 1 of 521 | 0 of 521 |
| Merged | 3 of 602 | 3 of 602 | 11 of 680 | 4 of 683 |

Two people on one track are rare in these clips, so passages of two people from the tuning part were also joined to one track, about 4,000 at a time, and the rules simulated on them. A stranger ended up under the other's name in 8.4 % before and 4.4 % with the rule (another draw: 7.2 and 3.4 %). About half of what remains shows no usable face of the second person, which no rule about faces can notice.

A first look at a real door showed what ChokePoint does not: one person became three visitors, because the lights had just been switched on, the face was blurred by walking, and such faces resemble nobody. Face quality now measures detail relative to contrast and counts washed-out and black faces as poor, a new visitor needs a face of quality 0.8, and a track is joined across a sudden change of light by its place alone. ChokePoint in full at 10/s:

| In the log | Tuning, before | Now | Held out, before | Now |
|---|---|---|---|---|
| Registered person named | 448 of 450 | 449 of 450 | 477 of 480 | 474 of 480 |
| Wrong name | 0 of 450 | 0 of 450 | 0 of 480 | 0 of 480 |
| Stranger named | 0 of 450 | 0 of 450 | 0 of 521 | 0 of 521 |
| Visitor keeps the number | 148 of 150 | 150 of 150 | 173 of 174 | 171 of 174 |
| Face too poor for a new visitor | 0 of 600 | 54 of 600 | 0 of 681 | 52 of 680 |

On MEVA's tuning part the change moved single entries both ways: split 37 to 38 of 218, logged twice 18 to 19, wrong directions 7 to 9 of 205, merged 40 both times.

| Copies of four tuning clips | Median likeness to the same person elsewhere | Median quality, before | Now |
|---|---|---|---|
| Unchanged (all 24 clips) | 0.79 | 0.70 | 0.75 |
| Overexposed 1.7 times | 0.78 | 0.74 | 0.73 |
| Overexposed 2.6 times | 0.68 | 0.77 | 0.57 |
| Darkened to a fifth | 0.72 | 0.53 | 0.61 |
| Motion blur, light | 0.35 | 0.54 | 0.43 |
| Motion blur, strong | 0.14 | 0.57 | 0.42 |

The live view needs 0.10 more similarity than the log. The live rules were simulated on every face seen in the same clips:

| Live, held-out part | 10/s | 15/s | 30/s |
|---|---|---|---|
| Registered person shown as somebody else, of 481 | 0 | 0 | 0 |
| Stranger shown with a name, of 521 | 0 | 0 | 0 |
| Name within 150 ms of the first usable face | 58 % | 66 % | 77 % |
| Wait, median / 95 % | 133 / 567 ms | 100 / 533 ms | 33 / 633 ms |
| Name never shown live, of 481 | 16 | 17 | 17 |

On the tuning part, two strangers were shown with a name at the log's threshold and none at the stricter one.

Since then the newest face alone may also clear the stricter limit, once all faces together speak for the same person at the log's limit. Before, a face that would have shown the name had it come first waited until it had pulled up the mean of poorer ones. Measured by playing recordings of ChokePoint through the pipeline itself at 15/s, half of the people registered, means of four shifted schedules. Computing time is not included, and the table above came from a simulation, so the two do not compare:

| Live, 15/s | Tuning, before | Now | Held out, before | Now |
|---|---|---|---|---|
| Name within 150 ms of the first usable face | 77.7 % | 80.2 % | 81.0 % | 81.5 % |
| Stranger shown with a name, 4 x 450 and 4 x 562 passages | 0 | 0 | 2 | 2 |
| Registered person shown as somebody else, 4 x 450 and 4 x 480 | 1 | 1 | 0 | 0 |

In one of the schedules, 86 of 450 names on the tuning part were late or missing: 35 by that rule, 6 with it, on the held-out part 12 and 5 of 87. The others wait for a face that is like the registered one, and a third of those fell between two looks.

The wrong names in that table were two events, and neither was a name given too early. A registered person was named rightly and left, and their track went on with the next person: 2.07 s later on the tuning part, where the old name stayed for 0.37 s, and 0.67 s later on the held-out part, where it stayed for about 1 s in one schedule and one look in another. Now the name is hidden when a track goes on after somebody was missed for more than 0.3 s, and when a clear face is less than 0.35 like the person named. It comes back with the first new face that reaches the log's limit. Chosen on the tuning part, then played once on the held-out part, both with four schedules:

| Live, 15/s | Tuning, before | Now | Held out, before | Now |
|---|---|---|---|---|
| Passages shown with a wrong name | 1 of 3600 | 0 | 2 of 4168 | 0 |
| Name within 150 ms of the first usable face | 80.2 % | 80.2 % | 81.5 % | 81.5 % |
| Looks with the right name, after it first appeared | 99.66 % | 99.57 % | 99.94 % | 99.85 % |
| In the log: registered person named | 447.6 of 450 | 447.1 | 474.5 of 478 | 474.0 |
| In the log: wrong name, or stranger named | 0 | 0 | 0 | 0 |

The log moves a little because more faces are looked at while a name is hidden. The clips hold no change of person without a gap, so that was simulated: half-way through 444 passages the faces became another person's. The old name then stayed for 100 ms (95 %: 167 ms) instead of 167 (300). ChokePoint shows people from the front; at a door where they turn sideways the name will be hidden more often than here.

### Speed

Played at the camera's pace with the encoder running, nothing else on the machine but the live server (0.11 cores) and its desktop; load 0.3 to 3.5. Ryzen 5 8600G. Times count from the arrival of a frame in vision until its result leaves; in an earlier measurement on the real camera, a frame arrived about 22 ms after the kernel's timestamp.

| Looks per second | Boxes, one person: median / 95 % / 99 % | Boxes, four people | Cores, one person / several |
|---|---|---|---|
| 10 | 13 / 14 / 14 ms | 13 / 14 / 15 ms | 0.63 / 0.95 |
| 15 | 13 / 14 / 14 ms | 13 / 14 / 15 ms | 0.70 / 1.17 |
| 30 | 12 / 14 / 14 ms | 12 / 13 / 14 ms | 0.88 / 1.73 |

On top comes the wait for the next look: 50, 33 or 17 ms on average.

**One hour** at 30 looks per second, a busy five-minute clip in a loop: no dropped frame, no gap in the recording, 3540 of 3540 timestamps right, boxes 12 / 13 / 14 ms from beginning to end, 1.74 cores. The memory of the test tool grew from 293 to 314 MB; it collects results all the while. The live server stayed at 284 to 285 MB over two hours.

### How often to look

One frame earlier or later decides whether somebody is split in a crowd: on MEVA's tuning part, shifting the looks at 10/s by a frame here and there gives anything from 38 to 48 split passages of 218. A single run therefore says little about a rate or a rule. Below, `record --every 1` kept what the models saw in every frame, and `again --jitter 0` to `9` (ChokePoint: `5`) played it back; the figures are means, with the lowest and highest in brackets. "Before" is commit 08dea1b.

| MEVA, tuning part | 10/s, before | now | 15/s, before | now | 30/s, before | now |
|---|---|---|---|---|---|---|
| Found, of 223 | 217.8 | 217.9 | 217.0 | 217.0 | 217.7 | 217.6 |
| Split, of 218 | 44.6 (38-48) | 44.4 (39-48) | 46.1 (41-49) | 45.4 (39-49) | 51.8 (49-57) | 49.6 (47-54) |
| Logged twice | 19.8 | 19.7 | 21.3 | 20.9 | 25.4 | 22.5 |
| Merged, of about 210 | 44.4 (38-47) | 44.0 (38-47) | 44.5 (40-49) | 44.1 (40-50) | 46.9 (45-48) | 46.5 (45-49) |
| Direction wrong, of 205 | 7.0 | 6.8 | 5.5 | 5.8 | 4.5 | 5.3 |

| MEVA, held-out part | 10/s, before | now | 15/s, before | now | 30/s, before | now |
|---|---|---|---|---|---|---|
| Found, of 441 | 408.5 | 408.5 | 413.0 | 413.1 | 416.2 | 416.1 |
| Split | 28.4 (26-32) | 28.5 (25-32) | 27.2 (25-30) | 27.0 (25-30) | 27.7 (23-31) | 27.8 (23-31) |
| Logged twice | 12.4 | 11.8 | 12.4 | 11.4 | 12.8 | 12.3 |
| Merged, of about 370 | 59.6 (53-63) | 60.4 (53-64) | 58.9 (55-63) | 60.7 (56-64) | 58.9 (56-62) | 58.8 (56-62) |
| Direction wrong, of about 330 | 6.7 | 6.9 | 6.2 | 6.0 | 4.9 | 3.2 |

| ChokePoint, held-out part | 10/s, before | now | 15/s, before | now | 30/s, before | now |
|---|---|---|---|---|---|---|
| Right name, of 478 | 473.7 | 473.7 | 473.8 | 473.8 | 475.0 | 475.0 |
| Wrong name, or stranger named | 0 | 0 | 0 | 0 | 0 | 0 |
| Split, of 681 | 4.2 | 4.2 | 1.7 | 1.5 | 0.7 | 1.0 |
| Merged, of 680 | 4.7 | 4.7 | 2.8 | 2.7 | 1.8 | 2.2 |

The larger difference in earlier versions of this page had three causes. The score counted three looks as a passage at every rate, which is 0.3 s at 10/s and 0.1 s at 30/s; it now goes by time. The run at 10/s had been a lucky one. And a box had to overlap the expected place more at a high rate, which is changed. Making a track wait 0.19 s before odd faces split it brought the rates closest together on the tuning part, but merged twice as many people on ChokePoint's held-out part (4.7 to 9.8 of 680 at 10/s), so it was dropped. After that the held-out part was played once more with the overlap rule alone. Smoothing the speed or the clothes by time, not starting a second track on the same body and a longer shortest track made no difference.

**The default is 15.** The rule was set before looking at the held-out part: the highest rate that is within the spread of 10/s everywhere. At 30/s the tuning part still has more splits; 15/s finds as many people on one part and more on the other, shows names sooner and needs about a tenth to a quarter more processor time.

Wrong directions on the held-out part, looked at one by one in a run at 10/s (8 of 328):

| Cause | Cases |
|---|---|
| One track went over three people who came in closely behind each other | 3 |
| The person was never followed: hidden behind somebody nearer, or small and far away behind others, whose track was counted | 2 |
| Followed rightly, but first seen when already inside, so that the way after that decided | 1 |
| Logged rightly, and in addition a fragment of half a second with the wrong direction | 1 |
| Logged rightly: the annotation begins after the person had passed behind somebody, whose track was counted | 1 |

### Telling people apart by their bodies

A model that recognises bodies was tried where a match in tracking is not plain, and left out. It was Intel's person-reidentification-retail-0288 (Open Model Zoo, Apache-2.0, 0.18 million parameters, 2 ms per body on one thread), converted to ONNX with the same results to 4e-6. The common OSNet files are published under MIT, but were trained on data sets for research only.

By itself it is much better than the colour of clothes: of two overlapping people half a second to 1.5 s later, colour takes the wrong one in 30 % and the model in 4 %. In tracking, on MEVA's tuning part with ten shifted schedules, the best of the settings tried gave:

| | 10/s, colour | with the model | 15/s, colour | with the model | 30/s, colour | with the model |
|---|---|---|---|---|---|---|
| Switches | 106.6 | 106.6 | 111.8 | 111.3 | 135.5 | 137.6 |
| Split, of 217 | 44.3 | 42.6 | 44.8 | 44.1 | 49.3 | 48.4 |
| Merged, of about 210 | 44.0 | 41.2 | 44.1 | 42.5 | 46.5 | 43.1 |
| Direction wrong, of 204 | 6.8 | 6.3 | 5.8 | 5.5 | 5.3 | 5.3 |
| Entry with a wrong direction | 5.2 | 6.4 | 5.7 | 5.9 | 3.2 | 5.3 |

The goal was fewer switches, so the held-out part was not used. There is little for the model to refuse. In about six of ten switches both tracks were there already and nothing was missed in between: somebody is hidden, and their annotated box lies on the neighbour. Where a track passes from one annotated person to another, that takes 1.2 s in the middle, and neighbouring boxes stay alike all the while. Of six such cases looked at, only one was a real change of person. Splitting a track whose looks drift away is no way out either: the two least alike pairs were one person walking from the dark into the light.

### Passing by outside an open door

A track is not logged if it was seen through the open door only: always inside the door area, the feet never in its lowest 15 % and moving up or down by less than a fifth of the height. At the first real door this removed all 16 false entries of people in the corridor and none of the 14 entries of people in the room. On MEVA, with the settings of the section above, at 15/s:

| | Tuning, before | now | Held out, before | now |
|---|---|---|---|---|
| Found | 217.0 of 223 | 216.5 | 413.1 of 441 | 411.9 |
| Direction right | 161.3 of 205 | 161.4 of 204 | 288.4 of 333 | 288.4 of 332 |
| Direction wrong | 5.8 | 5.8 | 6.0 | 6.0 |
| Entries dropped in one run | | 1 of 670 | | 3 of 1083 |

Two of the four dropped entries were on somebody who does use the door: one waited in a crowded lobby for 17 s, the other came into view half a second before the end of the clip. Without the limit on the movement of the feet, 15 entries of the tuning part were lost. Names cannot change: ChokePoint has no door area.

### Two boxes on one person

At the real door somebody who raised an arm was taken for two people for 0.9 s, and logged twice. Such a second track is now joined to the first: it begins within 0.15 s of it, lasts at most 1.5 s, has no face and no direction, and in half of the looks they share 80 % of the smaller box lies in the other. Played from the recording, the second entry came in 6 of 10 shifted schedules at 15/s before and in none now, at 10, 15 and 30/s; the other entries of 22 door recordings are the same.

On the held-out parts at 15/s, before and after are equal in every figure:

| | MEVA | ChokePoint |
|---|---|---|
| Found | 411.9 of 441 | 681 of 681 |
| Direction right / wrong | 288.4 / 6.0 of 332 | no door |
| Entry with a wrong direction | 4.4 of 320 | no door |
| Split / merged | 27.0 / 60.7 | 1.2 / 2.3 |
| Wrong name, or stranger named | no names | 0 of 478, 0 of 521 |

These figures do not see everything, because people in the background and in ChokePoint's dense crowds (S5) are not annotated. The entries that went were therefore looked at. Without the condition on the beginning, 6 to 12 of about 1,080 went on MEVA and 18 to 24 of about 1,215 on ChokePoint, many of them real people behind somebody nearer. With it 0 to 2 and 1 to 5 go. Those on MEVA are second boxes; among those in the crowds there is still a real person now and then, who came into view in the same moment as the one in front, without a face.

### One person taken for two by their faces

At the real door somebody turned and bent their head while walking. Two of their faces were unlike the earlier ones but like each other, so the rule about two people on a track withheld the name, although both were like the person named. Now a face outside the main group is no sign of a second person if it is at least 0.40 like the person named.

The limit was chosen on ChokePoint's tuning part, with passages of two people joined to one track as above. The target was set first: at most 1 more stranger per 10,000 under the other's name. Eight draws, 33,284 cases:

| Outside faces are ignored if | Strangers under a name | More, per 10,000 |
|---|---|---|
| never (before) | 1214 | |
| at least 0.35 like the person | 1221 | 2.1 |
| the same, and more like them than like anybody else known | 1221 | 2.1 |
| **at least 0.40** | 1217 | 0.9 |
| at least 0.45 | 1216 | 0.6 |
| no rule about two people at all | 1894 | 204 |

ChokePoint in full at 15/s, means of six shifted schedules, is the same before and after: held out, 473.8 of 478 named, 0 wrong names, 0 of 521 strangers named. MEVA is played without registered people, so its figures cannot change, and do not.

103 recordings of one day at the door, ten schedules each, with six faces of the one registered person: 7 of 385 entries gained the name, none lost it. All 7 are in three recordings, which were looked at: each shows one person throughout.

### Not measured yet

- CAVIAR with the code that shows names sooner, and MEVA's held-out part with the rule about two people on a track.
- People who stay for minutes and often turn sideways: their side views could look like a second person and cost them the name.
- The disturbed copies in the manifest (noise, darkness, blur, shake, frame loss) with the current code.
- Masks, hats and East Asian faces in video, and the real door camera.
