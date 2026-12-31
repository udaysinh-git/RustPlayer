# Plan for the studio

The studio will be a desktop program for making Flash games: draw something, turn it into a symbol, give it code, press a key and play. It will run on Windows and Linux, and its files will be SWF, so they play in RustPlayer, in Ruffle and on sites that accept SWF.

This plan comes from reading Adobe's manuals, interviews with people who made well-known Flash games, and the code and documentation of the tools that exist today.

## What people used Flash for

- Drawing and code lived in one file. A drawing could become a symbol and get behaviour within a minute.
- Symbols have their own timelines and can contain each other. A character with frames labelled `idle`, `run` and `jump` was enough to animate a player.
- Shapes on one layer cut and join each other, and any edge could be dragged. People compared it to clay.
- The stage was also the level editor: walls and enemies were placed by hand and found by name from code.
- Ctrl+Enter ran the game.

Complaints were as consistent: project files that version control could not compare, builds of half a minute, and mistakes that failed without a message.

Most games were small. In a 2011 survey of Flash developers, 57% worked alone and 75% finished within three months.

## Who it is for

People making a small 2D game alone or in a pair. Free engines such as Godot and GDevelop already serve larger projects and other platforms well. Tools such as Flare work on Flash-style animation. The studio is worth building if it makes the step from drawing to playing shorter than any of them.

## Order of work

Each step gives something that can be used.

1. **Compiler.** ActionScript 3 source becomes a SWF. Done, apart from XML literals and checking types: see `crates/as3`.
2. **Studio window.** Code editor, play button, output of `trace`, and errors that lead to their line. The game runs as a separate process, so a frozen game can be stopped. Done.
3. **Images and sounds.** Import them and use them from code. Done. Placing them on the stage by hand comes with the next step, which adds the stage.
4. **Drawing.** Rectangle, oval, pen, pencil and fills, with undo. Changes are saved within a second, so a crash loses little. Done, except for gradients and placing pictures and symbols on the stage.
5. **Timeline.** Layers, keyframes, nested symbols, frame scripts and labels, classic tweens, onion skin.
6. **Shapes that cut and join,** and the paint bucket.
7. **Text, buttons, shape tweens and masks.**
8. **Export as a program** for Windows and Linux, then as a web page.
9. **Templates:** a platformer and a shooter first. Then helpers for collisions, saved games and level editors inside games.

Importing old project files (XFL, and maybe FLA) comes after that. Scenes, the second tween system from CS4, 3D tools and large sets of interface components are left out.

## Choices made

| Subject | Choice | Reason |
| --- | --- | --- |
| Interface | egui | Permissive licence, stays in Rust, and the stage and timeline are drawn by hand in any toolkit |
| Drawing on screen | The player's own renderer | What you see while editing is what plays |
| Project | A folder of small text files | Version control can compare them, and one damaged file does not take the rest with it |
| Test runs | A separate process | A crash or endless loop leaves the studio alone |
| Code | ActionScript 3 | Existing tutorials and libraries work, and it was the main language by 2011 |
| Compiler | Written here | Adobe's compiler cannot be shared, and the open ones need Java |

## Known risks

- The compiler can grow without end. What it does not support gives an error that says so.
- Compiler and player come from the same people and could agree on the same mistake. CI compares results with what the real Flash Player printed.
- Joining curves breaks down when edges nearly touch. If it fails, the drawing has to stay as it was.
- Gaps in the player become gaps in the studio, so work on compatibility goes on.
