# RustPlayer

[![CI](https://github.com/udaysinh-git/RustPlayer/actions/workflows/ci.yml/badge.svg)](https://github.com/udaysinh-git/RustPlayer/actions/workflows/ci.yml)

A desktop player for old Flash games (`.swf`) and console games, with its engines written from scratch in Rust.

Adobe ended support for Flash Player in December 2020 and blocked Flash content from running in it in January 2021. RustPlayer is being built to play those games without the original plugin.

It targets Windows and Linux. macOS may come later.

**Most Flash games do not work yet.** RustPlayer can draw and animate simple Flash files and run ActionScript 3 code that draws, moves things and reacts to the mouse and keyboard. Pictures, text and sound are still missing, and those are in almost every game.

## Progress

Last updated: 31 December 2026

### Flash

- [x] Open SWF files, including zlib and LZMA compressed ones
- [x] Shapes with solid colours, gradients and outlines
- [x] Timeline animation, nested sprites and colour effects
- [ ] Bitmap images
- [x] Masks
- [ ] Morph shapes
- [ ] Text and fonts
- [x] Mouse and keyboard
- [ ] Buttons
- [x] ActionScript 3 language: classes, closures, exceptions, regular expressions, JSON, byte arrays
- [x] ActionScript 3 control of the display list, events and timers
- [ ] ActionScript 3 XML
- [ ] Loading a game packed inside another SWF
- [ ] Sound
- [ ] Saved games
- [ ] ActionScript 1 and 2

CI runs 2,991 ActionScript 3 programs from Ruffle's test suite and compares their output with the original Flash Player's. 1,509 match so far. Most of the others need player features from the list above.

### Other systems

- [x] CHIP-8 (no sound yet)
- [ ] Game Boy
- [ ] NES

Each system needs its own engine, so they are added one at a time.

## Try it

There are no releases yet. Open the latest successful run on the [Actions page](https://github.com/udaysinh-git/RustPlayer/actions/workflows/ci.yml) while signed in to GitHub, and download `rustplayer-Windows` or `rustplayer-Linux`. To build it yourself, run `cargo build --release`.

```
rustplayer game.swf                 play a file
rustplayer info game.swf            list what a Flash file contains and what is missing
rustplayer shot game.swf out.png 10 save frame 10 as an image
rustplayer trace game.swf 10        run 10 frames and print what the scripts write
```

Press Escape to quit. The CHIP-8 keypad is on `1234`, `QWER`, `ASDF` and `ZXCV`.

RustPlayer does not come with any games.

## Security

Flash Player was a common target for attacks through malicious SWF files, so RustPlayer treats every game as untrusted.

- The project's own code is compiled with `unsafe` forbidden. Some libraries it uses do contain `unsafe` code.
- Engines receive the game's bytes and return pixels. They have no code for opening files or connecting to the network.
- Unpacked size, stage size and the number of objects on screen are capped, so a small file cannot use up all your memory.
- Tests feed thousands of damaged files to the Flash engine to check that it does not crash.

The player does not run in an operating system sandbox, and nobody has audited it.

## Code

| Folder | Contents |
| --- | --- |
| `crates/core` | The interface every engine implements |
| `crates/swf` | SWF file reader |
| `crates/avm2` | ActionScript 3 engine |
| `crates/flash` | Flash display list, events, input and drawing |
| `crates/chip8` | CHIP-8 engine |
| `crates/app` | Window, keyboard and command line |

Window handling comes from [minifb](https://github.com/emoon/rust_minifb) and path drawing from [tiny-skia](https://github.com/linebender/tiny-skia). CI also draws sample files from the [Ruffle](https://github.com/ruffle-rs/ruffle) test suite for comparison with the original Flash Player. No Ruffle code is used here.

## Licence

[MIT](LICENSE)
