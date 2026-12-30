# RustPlayer

A desktop player for old Adobe Flash games (`.swf` files), written in Rust.

Adobe ended support for Flash Player in December 2020 and blocked Flash content from running in it in January 2021. RustPlayer aims to keep those games playable without the original plugin.

## Goals

- Run games written in ActionScript 1, 2 and 3
- Treat every SWF as untrusted: no file system access and no network access unless the user allows it
- Keep saved games (local shared objects) in a separate folder per game
- Run at the frame rate the game was made for

## Status

Planning. There is no working player yet.
