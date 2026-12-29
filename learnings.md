# Learnings

Facts found on Julian's MacBook Pro (Mac18,1, M6, macOS 27.3.1), 28 December 2026, unless a source is named.

## Accelerometer

- An ordinary signed app can read it: no root, no entitlement, no permission prompt. Checked with a hardened test app that had no Input Monitoring permission: `IOHIDDeviceOpen` returned 0 and 1607 reports came in 2 s. The App Sandbox would block it (according to SimRun's notes).
- It is a Bosch BMI286 behind `AppleSPUHIDDevice`. Usage page 0xFF00, usage 3 is not enough to find it, because the trackpad has the same pair. Check the class name too.
- It is silent until `ReportInterval` (in microseconds) is written to its `AppleSPUHIDDriver` registry entry. 0 stops it. Reading the property back never shows the value. Setting it on the HID device itself does nothing.
- 22-byte report: counter at 0 (u32), x, y, z at 6, 10, 14 (i32, 65536 = 1 g). Timestamps use the same clock as key events. Noise at rest about 0.0007 g.
- Rates: 50, 100, 200, 400, 800 Hz. 1250 us is best; 1000 us gives 20 ms batches.
- Reports come in batches of 8 every 10 ms, 0.8 to 9.6 ms old. In the very first run they came one by one within 0.4 ms. Cause unknown; no setting brings that back.
- Quitting the app or `kill` switches the sensor off. After a force kill (`kill -9`) it keeps streaming, for nobody, until the app is used again.
- The stream starts 3 to 10 ms after the request. The kernel queue holds 340 reports and then drops new ones, not old ones.
- **`IOHIDDeviceScheduleWithRunLoop` with a second run loop mode silently removes the device from the first.** The engine used two modes, so no sample arrived after a key and every strike was judged on half its data. All unit tests passed; only comparing made-up strikes with measured strengths in the running app showed it.

## Audio

- Core Audio's IOProc buffers are already zeroed. A raw IOProc is enough; an audio unit adds nothing here.
- Lead time grows with the buffer: 512 frames 11.6 ms, 256 6.3, 128 3.7, 64 2.3. The built-in speakers add 15.6 ms on top.
- Starting the device takes about 30 ms cold and 5 to 6 ms when it ran recently.
- `AudioDeviceStop` is not documented to wait for the callback, so shared state is guarded by a flag the callback tries once and never waits for.

## Recordings

- Raw Mechvibes recordings reach their peak 20 to 40 ms after the start of the file. Cut to the onset, it is about 2 ms.
- Release sounds hide in the tail of the press. The quietest stretch between the two is the best place to cut.
- The Cherry MX recordings have almost no energy below 400 Hz. That is how they were recorded; the slices match the originals band for band.

## App

- A bare AppKit menu bar app uses 11 to 12 MB. Creating sliders and labels costs 3 MB, so the menu is filled when it is first opened. Opening any menu loads about 430 more Swift classes and costs 6 to 7 MB, in an empty test app too, and `malloc_zone_pressure_relief` does not get it back.
- `NSSwitch` looks switched off inside a menu. A checked menu item is clearer.
- A run loop timer on the main thread fires up to several ms late. For latency measurements, wake the engine from another thread instead.
- A program started from a terminal or an agent's shell uses that program's privacy permissions. One started with `open` uses its own.
- Zero in a timestamp field meant "not measured" to the sender and "1970" to the recorder, which gave a latency of 1.9 million ms. Check both ends when adding a special value.
- iCloud syncs `~/Documents` and stamps every `.app` there with `com.apple.FinderInfo` within seconds to minutes. `codesign --verify --strict` then fails, and signing can fail too if the stamp comes first. A `.nosync` name or the attribute `com.apple.fileprovider.ignore#P` on a new folder did not prevent it; cargo's `target/` was the only place left alone. The app still ran with the stamp.
- With the Mac muted, sound output still costs coreaudiod 3 to 4 % of a core. Ask the device for `mute` and rest instead.

## Tone (29 December 2026)

- Adding synthetic resonances to a recording sounds like a drum, whatever the spectrum plot says. Reshaping the real recording sounds real.
- Levels and spectra cannot tell good from bad. Listen blind: put a real board among the candidates and ask both models to rank them. `gpt-6.3-astra` in Codex hears files through its `audio()` tool (say so in the prompt; `-i` did not work for audio). Gemini in `agy` hears only the sound track of a local video, not a WAV and not a YouTube link.
- A boost of 7 dB around 500 Hz made MX Red "plonk".
- Layering a thin switch recording with a full one (Topre or MX Blue) makes it sound real; equalizing or adding room to it alone does not. Both listening models vary by several points between runs: use five shuffled rounds with approved packs mixed in.
