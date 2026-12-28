# What Key Thock contains from others

## Sounds

MX Black, MX Blue, MX Brown, MX Red, Topre and Crystal Purple are made from the keyboard sound packs of
Mechvibes, recorded by Hai Nguyen.

- Credit line asked for: Keyboard sounds from Mechvibes (https://mechvibes.com)
- License: Creative Commons Attribution 4.0 International (CC BY 4.0),
  https://creativecommons.org/licenses/by/4.0/. Full text in `packs/LICENSE-mechvibes-sounds.txt`
  (in the app: `Resources/Packs`).
- Source: https://github.com/hainguyents13/mechvibes, folder `soundpacks/keyboard`, commit
  a39e0b8a224cdcd7b66979fcd3fe12c76222bfe2 (25 December 2026).
- Changed: each recording was cut into its press and its release, the lead-in was removed, levels were
  evened out, rumble below 40 Hz was filtered, and 25 of about 86 keys per pack were kept, as 48 kHz mono.

Walnut and Porcelain are synthesized by `src/bin/lab/synth.rs` in this project. No recording is involved.

## Code

| Crate | Version | License |
|---|---|---|
| objc2 | 0.6.5 | MIT |
| objc2-encode | 4.1.0 | MIT |
| objc2-foundation | 0.3.2 | MIT |
| objc2-app-kit | 0.3.2 | Zlib OR Apache-2.0 OR MIT |
| objc2-core-foundation | 0.3.2 | Zlib OR Apache-2.0 OR MIT |
| bitflags | 2.13.2 | MIT OR Apache-2.0 |
| Rust standard library | 1.101.0 | MIT OR Apache-2.0 |

The way to start the motion sensor without root was learned from
https://github.com/JabrailShahbazov/macbook-motion (MIT OR Apache-2.0) and
https://github.com/unixzii/SimRun (MIT). No code was copied from either.
