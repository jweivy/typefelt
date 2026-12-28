# Key Thock: spec

A menu bar app for Julian's MacBook that plays mechanical keyboard sounds as he types and uses the built-in accelerometer to match each sound to how hard the key was struck. Personal use, not for release.

## What done looks like

1. A menu bar item turns the sounds on and off and sets the sound pack, volume and sensitivity. No Dock icon, no window at launch.
2. Every key press and release makes a sound, in any app. Held keys do not repeat. Space, Return, Delete, Tab, Shift and the other modifiers sound different from letters. Each hit varies slightly and sits left or right according to where the key is.
3. A light tap sounds quiet and dull, a hard strike loud and bright, measured by the motion sensor. If the sensor is missing, the menu says so and every key plays at the same strength.
4. Nothing about which keys were pressed is logged, stored or sent. There is no network code.
5. When he stops typing, the sensor and the audio device are released and the process uses no CPU.
6. It asks for one permission, Input Monitoring, and only after he clicks the button for it.

## Targets, set before measuring

| What | Target | Measured |
|---|---|---|
| Key event reaching the app to its sound reaching the output device, audio running | median 6 ms or less, p99 10 ms or less | |
| Same, first key after an idle spell | 60 ms or less | |
| CPU when idle | 0.0 %, under 1 wakeup per second | |
| CPU at 10 keys per second, press and release sounds, sensor on | 1.5 % of one core or less | |
| Memory (`phys_footprint`), pack loaded, menu not opened | 14 MB or less (a bare AppKit menu bar app is 11 MB here) | |
| App binary | 700 KB or less | |
| App bundle with all packs | 5 MB or less | |
| Render callback, 24 voices, 128 frames | p99 under 5 % of the 2.67 ms period | |
| Output level, ten overlapping hardest strikes at full volume | peak below -0.5 dBFS, no hard clipping | |

"Output device" means the time Core Audio gives for the buffer. The speaker's own fixed delay is reported separately because no app can change it.

## Acceptance test

1. `cargo test` passes: strike detection on synthetic accelerometer traces, mapping, mixer, pack loader, Mechvibes import, key event parsing.
2. `./build.sh` produces a signed `build/Key Thock.app`, and `codesign --verify --strict` passes.
3. `cargo run --release --bin lab -- render` writes WAV files whose levels, spectra and soft-to-hard differences are checked.
4. `--simulate` runs the shipping app on made-up key events and prints latency. CPU and memory are read from outside with `ps` and `footprint`.
5. By hand, after Julian allows Input Monitoring: type in any app, tap softly, hit hard, hold a key, type in a password field (silent), change the output device, leave it for 20 seconds and check that Activity Monitor shows 0 % CPU.
