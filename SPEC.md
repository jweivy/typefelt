# Typefelt: spec

A menu bar app for Julian's MacBook that plays mechanical keyboard sounds as he types and uses the built-in accelerometer to match each sound to how hard the key was struck. Built for personal use, published as open source.

## What done looks like

1. A menu bar item turns the sounds on and off and sets the sound pack, volume, damping and sensitivity. No Dock icon, no window at launch.
2. Every key press and release makes a sound, in any app. Held keys do not repeat. Space, Return, Delete, Tab, Shift and the other modifiers sound different from letters. Each hit varies slightly and sits left or right according to where the key is.
3. A light tap sounds quiet and dull, a hard strike loud and bright, measured by the motion sensor. If the sensor is missing, the menu says so and every key plays at the same strength.
4. Nothing about which keys were pressed is logged, stored or sent. There is no network code.
5. When he stops typing for 60 seconds, or while the Mac is muted, the sensor and the sound output are off and the process uses no CPU.
6. It asks for one permission, Input Monitoring, and only after he clicks the button for it.

## Targets, set before measuring

Measured on 28 December 2026 on a MacBook Pro (Mac18,1, macOS 27.3.1) with the signed release build.

| What | Target | Measured |
|---|---|---|
| Key press reaching the app to its sound reaching the output device, audio running | median 6 ms or less, p99 10 ms or less | **missed on purpose:** median 6.4 to 7.4, p99 14, max 15.4 ms. Without waiting for the sensor: 5.0, 6.4 and 6.4 ms. See "Timing" |
| Same, first key after an idle spell | 60 ms or less | 36 ms |
| CPU when idle | 0.0 %, under 1 wakeup per second | 0.0 %, no wakeups in 30 s |
| CPU at 10 keys per second, press and release sounds, sensor on | 1.5 % of one core or less | 0.6 % |
| Memory (`phys_footprint`), pack loaded, menu not opened | 14 MB or less (a bare AppKit menu bar app is 11 to 12 MB here) | 13 MB idle and while typing; 23 MB once the menu has been opened |
| App binary | 700 KB or less | 623 KB |
| App bundle with all packs | 5 MB or less | 3.6 MB |
| Render callback, 24 voices, 128 frames | p99 under 5 % of the 2.67 ms period | 0.8 % (22 us) |
| Output level, ten overlapping hardest strikes at full volume | peak below -0.5 dBFS, no hard clipping | -0.9 dBFS, no clipped samples |

"Output device" means the time Core Audio gives for the buffer. The built-in speakers add another 15.6 ms of their own (reported by the device), which no app can change. macOS's own audio process, coreaudiod, uses 3 to 4 % of a core more while sound output runs, which is why output stops some time after the last key.

How it was measured: latency, CPU and strengths with `--simulate 10 30`, which sends made-up key events through the shipping app, real sensor and real audio device included, at zero volume. CPU was checked from outside with `ps` and `top`, memory with `footprint`. The part before that, from the physical key through macOS to the app, is not included because measuring it needs a person typing.

## Change of 29 December 2026: tone and timing

Julian found the clicks thin and the timing loose. A first attempt added modeled case resonances; he heard a drum, and so did two listening models. It was removed the same day. What is there now:

- **Damping** (`src/voicing.rs`): an equalizer behind the mixer moves each recording towards the average spectrum of a well-liked damped board (energy mostly 1 to 2 kHz, little below 250 Hz, almost nothing above 5 kHz). The slider sets how much; far right is the default. Topre and its blends have a fitted curve, everything else only loses its edge. The target was measured from a YouTube typing video (1PMEzjJeJkk); none of its audio is in the app.
- **Only good packs ship.** Julian approved Topre and MX Blue and asked for no bad ones. Most switches alone sound thin, bubbly and pitched, so the others are now two recordings layered (`BLENDS` in the lab). Rule: a pack ships if its blind score is not below that of the lower approved pack in the same run. Scores are the mean of realism and satisfaction from GPT-6.3 Astra and Gemini 4 Hydrogen, five shuffled rounds, on the app's own output:

| Pack | Score | Approved packs in the same run |
|---|---|---|
| MX Black + Topre | 6.8 | MX Blue 6.2, Topre 5.8 |
| MX Red + Topre | 6.2 | same |
| Crystal Purple + Topre | 6.0 | same |
| Topre + MX Blue | 5.8 | same |
| MX Brown + MX Blue | 7.0 | MX Blue 7.3, Topre 5.0 |

  Single scores vary by several points between rounds, so small differences mean nothing. Dropped: MX Black, Red, Brown and Crystal Purple alone, Oreo, and the synthesized Walnut and Porcelain (1 to 2). Added room sound did not save the weak ones.
- **Key-ups** play 4 dB louder, and the highs vary by up to 2 dB from hit to hit. More pitch variation than 1.2 % sounded like bubble wrap.
- **Topre is the default pack.**
- **No waiting.** `PATIENCE` is 0 and the strength is corrected while the sound plays. Loudness is off by 1.9 dB on average on Topre and 2.5 on MX Black (0.9 and 1.1 with 8 ms), but every key is equally prompt.
- **64-frame buffer** instead of 128, and sound output rests after 60 s instead of 10.
- `--simulate 10 18`: key to device median 3.2, p99 3.8 ms (before 6.4 to 7.4 and 14); callback p99 7.7 us; app CPU 1.2 % of a core.

## Base: written from scratch

Checked on the repositories on 28 December 2026.

| Project | License | Verdict |
|---|---|---|
| hainguyents13/mechvibes | code MIT, its own recordings CC BY 4.0 | Rust with a webview, no motion sensor. Too heavy to fork. **Six packs reused** |
| JabrailShahbazov/macbook-motion, unixzii/SimRun | MIT or Apache-2.0; MIT | How to start the sensor without root was learned here. No code copied: the first wakes every motion sensor, runs at 50 Hz and never switches it off |
| KunalBagaria/rustyvibes | MIT or Apache-2.0 | Command line, no sensor, last change July 2024 |
| 5tuffy13/open-haptyk, 6vansh9/kliq, kamillobinski/thock | MIT, Swift | Sounds without a clear license, or no sensor |
| tplai/kbsim | MIT | Says nothing about the origin of its recordings |
| zevv/bucklespring | GPL-2.0 | Copyleft, left out |
| jainsamyak15/haptyk (Keyfeel) | proprietary | Only its published timing measurements were read |

No copyleft code or sound is included. Credits and licenses are in `THIRD-PARTY.md`.

## Design

### Timing

A sound should start at once, but the information about force comes late:

- The laptop's base starts to move 6 to 8 ms before macOS reports the key, and the impact peaks about 4 ms after it (published measurements on M5 MacBook Airs by Keyfeel and keytremor, not checked on this Mac).
- The sensor takes 800 samples per second but macOS hands them over in batches of 8, every 10 ms. No setting changes that. In the very first run here the samples came one by one, for an unknown reason; the app handles both.

So when a key arrives, the newest sample is 1 to 11 ms old. The app does this:

1. Predict the final force from the samples so far. It learns while typing how much a strike usually still grows after each millisecond, and how reliable that is.
2. If the prediction is usually within 2.5 dB, play at once. Otherwise wait for the next batch, but only if it is due within 8 ms of the key event.
3. Correct the volume and brightness of the sound that is already playing as later batches arrive, up to the sample taken 12 ms after the key event.

What waiting buys (measured with the first set of packs), from synthetic strikes sent through the real strike meter, mixer and packs (`cargo test --release what_waiting_buys -- --ignored --nocapture`):

| Longest wait after the key event | Average wait | MX Black, loudness off by, mean and p90 | Walnut |
|---|---|---|---|
| none | 0 ms | 3.0 and 6.3 dB | 1.2 and 2.3 dB |
| 6 ms | 0.9 ms | 1.9 and 4.2 dB | 0.8 and 1.9 dB |
| **8 ms** | 2.1 ms | 1.2 and 3.0 dB | 0.6 and 1.4 dB |
| 12 ms | 5.5 ms | 0.4 and 1.5 dB | 0.2 and 0.6 dB |

8 ms was chosen at first. It is 0 now, see the change of 29 December. To change it, edit `PATIENCE` in `src/engine.rs`.

The first key after 60 s without typing plays at medium strength, because the sensor was off when it was struck.

### Strength

Samples are high-passed at 28 Hz to remove gravity and movement. The peak within -20 to +12 ms of the key event, minus what is left of the previous strike, is compared in decibels with what is usual for this typist, this surface and this part of the keyboard. At medium sensitivity 5 dB more force makes 4 to 8 dB more sound, depending on the pack. At the left end of the slider every key sounds the same.

A keyboard the sensor cannot feel (an external one) is noticed after about a dozen keys, and from then on plays at once at medium strength.

### Sound

- Raw Core Audio callback, 64 frames (1.33 ms), 24 voices, a lock-free queue, no allocation and no waiting in the callback. 128 frames would add 2 ms and save coreaudiod about 2 % of a core.
- Every pack is made of recordings, one or two per key. Each key was recorded once, so soft and hard are made with level and treble.
- While the output device is muted nothing runs, and the menu says so.
- Mechvibes packs can be imported from a folder, both format versions. The result is stored in `~/Library/Application Support/Typefelt/Packs`.

### Privacy

- The event tap can only listen. A key code picks a sound and a stereo position and is then forgotten; only keys that are down right now are remembered, to pair them with their release.
- Accelerometer samples can reveal typed text (keytremor shows how), so they get the same treatment: newer samples overwrite them in memory within half a second, the buffer is cleared when the sensor stops, and nothing is written anywhere.
- With secure input on, as in password fields, macOS sends the app no keys and it stays silent.
- No network code and no networking library. The hardened runtime keeps other programs from loading code into it.

## Acceptance test

1. `cargo test` passes: strike detection on synthetic accelerometer traces, mapping, mixer, pack loader, Mechvibes import, key event parsing. `cargo test --release real_sensor -- --ignored` passes on a MacBook.
2. `./build.sh` produces a signed `target.nosync/app.noindex/Typefelt.app`, and `codesign --verify --strict` passes.
3. `cargo run --release --bin lab -- render packs <folder>` writes WAV files whose levels, spectra and soft-to-hard differences are checked.
4. `--simulate` runs the shipping app on made-up key events and prints latency and strengths. CPU and memory are read from outside with `ps` and `footprint`.
5. By hand, after Julian allows Input Monitoring: type in any app, tap softly, hit hard, hold a key, type in a password field (silent), change the output device, leave it for 20 seconds and check that Activity Monitor shows 0 % CPU.

1 to 4 passed on 28 December 2026. 5 is open: no real key press has reached the app yet, because only Julian can give the permission. Also open: whether loud playback through the laptop's own speakers shakes the sensor enough to disturb the readings (the Mac was muted during the build).
