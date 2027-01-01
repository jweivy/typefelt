<img src="assets/icon.svg" width="96" alt="">

# Typefelt

A Mac menu bar app that makes your MacBook sound like a mechanical keyboard. Hit a key harder and it sounds louder and brighter.

MacBook keys only report up or down, not pressure. Typefelt estimates force from the accelerometer in the laptop's base, which picks up the small shake of each keystroke.

<img src="assets/reel.gif" width="300" alt="Silent preview of the Typefelt reel: keys typed soft and hard, the sensor signal, and the sound menu">

This preview is silent. [Download the reel with sound](https://github.com/jweivy/typefelt/raw/main/assets/reel.mp4) (22 seconds, 2.5 MB).

## Install

There is no download yet, so you build it yourself. You need a MacBook, macOS 14 or later, Apple's command line tools (`xcode-select --install`) and [Rust](https://rustup.rs).

```bash
git clone https://github.com/jweivy/typefelt.git
cd typefelt
./build.sh install
```

This puts `Typefelt.app` in `/Applications` and opens it. Click the keycap in the menu bar, choose **Allow Keyboard Access**, and turn on Typefelt under Input Monitoring.

If you have no Apple Development signing certificate, the app is signed ad hoc and macOS may ask for that permission again after each rebuild.

### Which Macs

Tested on one machine: a MacBook Pro with M6, on macOS 27.3. Other MacBooks that expose the same motion sensor may work, but I have not tried them. Without the sensor, or with an external keyboard, every key plays at medium strength.

## What it does

- Seven sound packs: Topre, MX Blue, and five blends of two switches
- Separate press and release sounds, panned by where the key is
- Sliders for volume, damping and sensitivity
- Imports [Mechvibes](https://mechvibes.com) sound packs
- Turns off the sensor and the sound output after 60 seconds without typing

## How it senses force

1. It finds the motion sensor, a low-level input device called `AppleSPUHIDDevice`. Apple has no public Mac API for it.
2. The sensor is silent until a `ReportInterval` is written to its driver. Typefelt asks for 800 readings a second. This needed no admin rights on the test machine.
3. A high-pass filter removes gravity and slow movement. The strike is the peak between 20 ms before and 12 ms after the key event.
4. That peak is compared with your usual typing in that part of the keyboard, so it adapts to you and your desk.
5. Readings arrive in batches about every 10 ms. The sound starts at once from a prediction and is corrected while it plays.

The code is in [`src/sensor.rs`](src/sensor.rs) and [`src/strike.rs`](src/strike.rs). Measurements and design reasons are in [`SPEC.md`](SPEC.md), and the traps found along the way are in [`learnings.md`](learnings.md).

The sensor is undocumented, so a macOS update could break this.

## Privacy

An app that hears your keyboard deserves suspicion. Typefelt has no network code and never stores or logs keys or sensor readings. macOS hides password fields from it, so it stays silent there.

## Credits

Written by Julian Wei with Claude. The code is under the [MIT license](LICENSE).

Keyboard sounds from [Mechvibes](https://mechvibes.com), recorded by Hai Nguyen, [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/), cut, equalized and in some packs blended. Details are in [`THIRD-PARTY.md`](THIRD-PARTY.md).
