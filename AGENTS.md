# Typefelt

Called Key Thock until 29 December 2026, then Soft Keys until 31 December. The local folder and the bundle id `com.julianwei.keythock` keep the first name: macOS ties the Input Monitoring permission and the settings to the id.

Menu bar app in Rust: mechanical keyboard sounds while Julian types, with the strength of each strike read from the MacBook's accelerometer. Open source, MIT. What it must do, the numbers and the design reasons are in `SPEC.md`; traps found while building it are in `learnings.md`.

## Commands

Cargo is at `~/.cargo/bin/cargo` and may not be in PATH.

- `./build.sh`: builds and signs `target.nosync/app.noindex/Typefelt.app`, hidden from Spotlight and iCloud. `./build.sh install` replaces the copy in `/Applications` and leaves no other: Julian wants exactly one.
- `cargo test`: all unit tests. No sound, no permission needed.
- `cargo test --release real_sensor -- --ignored --nocapture`: reads the real accelerometer for 1.6 s and prints only counts. Also `real_output` (starts the sound output silently and detaches it), `what_waiting_buys` (the timing study) and `render_cost`.
- `open -W -n --stdout /tmp/kt.txt "target.nosync/app.noindex/Typefelt.app" --args --simulate 10 30`: 10 made-up keys per second for 30 s through the real app, silent. Prints CPU, latency and measured strengths.
- `open "target.nosync/app.noindex/Typefelt.app" --args --show-menu`: opens the menu for three seconds, for screenshots.
- `cargo run --release --bin lab -- render packs <folder>`: WAV files of every pack, soft to hard. `lab` also makes the packs (`lab packs <Mechvibes soundpacks/keyboard> packs`) and checks foreign ones (`lab inspect <folder>`).

## Rules

- Never start the app normally from an agent's shell (`target.nosync/release/typefelt` or the binary in the bundle). It would inherit the terminal's Input Monitoring permission and hear Julian's real typing. Use `open`, which gives the app its own identity, or `--simulate`, which refuses to listen.
- Never log, print or store key codes, accelerometer samples, or anything derived from them that shows what was typed. Counts and averages are fine.
- No network code, no new dependencies without a reason in `SPEC.md`.
- Nothing in the audio callback (`output.rs`, `mixer.rs`) may allocate, lock, or wait.
- Sounds need a written license. Update `THIRD-PARTY.md` and the credits in `ui.rs` with any new pack.
- After a change to timing, audio or the sensor, run `--simulate` and compare with the table in `SPEC.md`. Unit tests cannot see whether macOS delivers sensor data.
- Keep the bundle id and the signing identity, or the Input Monitoring permission is lost.
- Installing into `/Applications`, login items, pushing and publishing are Julian's call.

## Layout

| File | Does |
|---|---|
| `src/engine.rs` | The input thread: hears keys, reads the sensor, decides when and how to play. Start here |
| `src/strike.rs` | Accelerometer samples to strength, pure arithmetic |
| `src/voicing.rs` | Equalizer curve per pack, applied by the Damping slider |
| `src/mixer.rs`, `src/output.rs` | Voices and limiter; Core Audio device and callback |
| `src/sensor.rs`, `src/tap.rs`, `src/sys.rs` | Accelerometer, keyboard events, hand-written C declarations |
| `src/pack.rs`, `src/library.rs` | The `.ktpack` file format; which packs exist |
| `src/mechvibes.rs`, `src/slicer.rs`, `src/decode.rs` | Importing Mechvibes packs |
| `src/keys.rs` | Where each key is and which group it belongs to |
| `src/ui.rs`, `src/main.rs` | Menu, settings, permission, command line |
| `src/simulate.rs` | Made-up keys and strikes for measuring |
| `src/bin/lab/` | Developer tool, not in the app |

Settings live in the app's preferences (`com.julianwei.keythock`), imported packs in `~/Library/Application Support/Typefelt/Packs`.
