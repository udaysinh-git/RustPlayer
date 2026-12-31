# RustPlayer

[![CI](https://github.com/udaysinh-git/RustPlayer/actions/workflows/ci.yml/badge.svg)](https://github.com/udaysinh-git/RustPlayer/actions/workflows/ci.yml)

A desktop player for old Flash games (`.swf`) and console games, with its engines written from scratch in Rust.

Adobe ended support for Flash Player in December 2020 and blocked Flash content from running in it in January 2021. RustPlayer is being built to play those games without the original plugin.

It targets Windows and Linux. macOS may come later. On Intel and AMD it needs a processor with SSE4.2, which nearly all sold since 2010 have.

**Expect most Flash games to break.** The Happy Wheels demo is the first game someone has played through a level in RustPlayer, and its levels ran below full speed when last measured. No other full game has been tried yet. Games written in ActionScript 1 or 2, which covers most Flash games made before 2007, do not run their code at all.

## Progress

Last updated: 31 December 2026

### Flash

- [x] Open SWF files, including zlib and LZMA compressed ones
- [x] Shapes with solid colours, gradients and outlines
- [x] Timeline animation, nested sprites and colour effects
- [x] Bitmap images, filters and blend modes
- [x] Masks
- [x] Morph shapes
- [x] Text and fonts
- [x] Mouse and keyboard
- [x] Buttons
- [x] ActionScript 3 language: classes, closures, exceptions, regular expressions, JSON, byte arrays
- [x] ActionScript 3 control of the display list, events and timers
- [x] ActionScript 3 XML
- [x] Loading a game packed inside another SWF
- [x] Sound
- [x] Saved games
- [x] Drawing at the resolution of the window, on several processor cores
- [ ] Extra frames between those of the game, for screens faster than the game
- [ ] Video
- [ ] 3D
- [ ] ActionScript 1 and 2

CI runs 2,991 ActionScript 3 programs from Ruffle's test suite and compares their output with the original Flash Player's. 1,850 match so far. Most of the others need player features from the list above.

### Making games

RustPlayer Studio is for making Flash games. Today it is a code editor that checks your ActionScript 3 while you type and plays the game when you press Ctrl+Enter. Errors, also those from a running game, lead to their line. Drop pictures, sounds, fonts and data files on the window, then click one to use it in your code. Draw what is on the stage, or give a drawing a name such as Ship and write `new Ship()`. Animation comes next; [the plan](docs/studio.md) has the order.

![The studio with the code of an example game](docs/studio.png)

- [x] Compile ActionScript 3 into a SWF file (`rustplayer build`)
- [x] Studio window with a code editor and a play button (`rustplayer-studio`)
- [x] Pictures, sounds and fonts (PNG, JPEG, MP3, WAV, TTF, OTF)
- [x] Drawing with shapes, a pencil and a pen
- [ ] Timeline, symbols and tweens
- [ ] Export as a program that runs without RustPlayer

The compiler covers classes, interfaces, closures, packages, exceptions, vectors, namespaces and files inside the game with `[Embed]`. It does not support XML literals yet, and it does not check types. There is a small example game in [examples/dodge](examples/dodge/Dodge.as).

### Other systems

- [x] CHIP-8 (no sound yet)
- [ ] Game Boy
- [ ] NES

Each system needs its own engine, so they are added one at a time.

## Try it

There are no releases yet. Open the latest successful run on the [Actions page](https://github.com/udaysinh-git/RustPlayer/actions/workflows/ci.yml) while signed in to GitHub, and download `rustplayer-Windows` or `rustplayer-Linux`. To build it yourself, run `cargo build --release`.

For the studio, run `rustplayer-studio` from the same download and keep it in one folder with `rustplayer`, which plays the games.

```
rustplayer game.swf                 play a file
rustplayer build Main.as game.swf   make a game from ActionScript 3 source
rustplayer info game.swf            list what a Flash file contains and what is missing
rustplayer shot game.swf out.png 10 save frame 10 as an image
rustplayer sound game.swf out.wav 90
                                    save the sound of the first 90 frames
rustplayer speed game.swf report.txt
                                    play a file and write down what takes time
rustplayer trace game.swf 10        run 10 frames and print what the scripts write

rustplayer shot game.swf out.png 90 steps.txt
                                    the same, with mouse and keyboard steps from a file
```

Shapes and text are drawn at the size of the window, so enlarging it makes them sharper. Press Escape to quit. Saved games are kept in `%APPDATA%\RustPlayer\saves` on Windows and `~/.local/share/rustplayer/saves` on Linux, with a folder for each game. The CHIP-8 keypad is on `1234`, `QWER`, `ASDF` and `ZXCV`.

RustPlayer does not come with any games.

## Security

Flash Player was a common target for attacks through malicious SWF files, so RustPlayer treats every game as untrusted.

- The project's own code is compiled with `unsafe` forbidden. Some libraries it uses do contain `unsafe` code.
- Engines receive the game's bytes and return pixels, sound and saved data. They have no code for opening files or connecting to the network. Any request a game makes for a web address ends in an error.
- Saved data is limited to 10 MB for each game.
- Unpacked size, stage size and the number of objects on screen are capped, so a small file cannot use up all your memory.
- Tests feed thousands of damaged files to the Flash engine to check that it does not crash.

The player does not run in an operating system sandbox, and nobody has audited it.

## Code

| Folder | Contents |
| --- | --- |
| `crates/core` | The interface every engine implements |
| `crates/swf` | SWF file reader and writer |
| `crates/as3` | ActionScript 3 compiler |
| `crates/avm2` | ActionScript 3 engine |
| `crates/project` | Projects of games in the making |
| `crates/studio` | Studio window |
| `crates/flash` | Flash display list, events, input, drawing, text and sound |
| `crates/chip8` | CHIP-8 engine |
| `crates/app` | Window, keyboard, sound output, saved files and command line |

Window handling comes from [minifb](https://github.com/emoon/rust_minifb), paths, outlines and masks from [tiny-skia](https://github.com/linebender/tiny-skia), MP3 decoding from [nanomp3](https://crates.io/crates/nanomp3) and sound output from [cpal](https://github.com/RustAudio/cpal). Text that asks for a system font is drawn with the bundled [Liberation fonts](crates/flash/fonts), which have their own [licence](crates/flash/fonts/LICENSE). CI also draws sample files from the [Ruffle](https://github.com/ruffle-rs/ruffle) test suite for comparison with the original Flash Player. No Ruffle code is used here.

## Licence

[MIT](LICENSE), except the Liberation fonts, which use the SIL Open Font License.
