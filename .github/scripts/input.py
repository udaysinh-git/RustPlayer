"""Turns the input.json of a Ruffle test into the text file `rustplayer trace` reads."""

import json
import sys

KEYS = {
    "Backspace": 8, "Tab": 9, "Enter": 13, "LeftShift": 16, "RightShift": 16,
    "LeftControl": 17, "RightControl": 17, "LeftAlt": 18, "RightAlt": 18, "Pause": 19,
    "CapsLock": 20, "Escape": 27, "Space": 32, "PageUp": 33, "PageDown": 34, "End": 35,
    "Home": 36, "ArrowLeft": 37, "ArrowUp": 38, "ArrowRight": 39, "ArrowDown": 40,
    "Insert": 45, "Delete": 46, "NumLock": 144, "ScrollLock": 145,
}
KEYS.update({f"F{n}": 111 + n for n in range(1, 13)})
CHARACTERS = {8: 8, 9: 9, 13: 13, 27: 27, 32: 32, 46: 127}
SIGNS = {
    ";": 186, ":": 186, "=": 187, "+": 187, ",": 188, "<": 188, "-": 189, "_": 189,
    ".": 190, ">": 190, "/": 191, "?": 191, "`": 192, "~": 192, "[": 219, "{": 219,
    "\\": 220, "|": 220, "]": 221, "}": 221, "'": 222, '"': 222, " ": 32,
}
EDITS = {"Backspace": 8, "Enter": 13, "Delete": 46, "MoveLeft": 37, "MoveRight": 39}


def key(value):
    if isinstance(value, str):
        code = KEYS.get(value, 0)
        return code, CHARACTERS.get(code, 0)
    (kind, sign), = value.items()
    if kind == "Numpad":
        signs = {"*": 106, "+": 107, "-": 109, ".": 110, "/": 111}
        return signs.get(sign) or 96 + int(sign), ord(sign)
    return SIGNS.get(sign, ord(sign.upper())), ord(sign)


with open(sys.argv[1], encoding="utf-8") as file:
    events = json.load(file)
for event in events:
    kind = event["type"]
    if kind == "Wait":
        print("wait")
    elif kind == "MouseMove":
        print("move", *event["pos"])
    elif kind in ("MouseDown", "MouseUp") and event.get("btn", "Left") == "Left":
        print("down" if kind == "MouseDown" else "up", *event["pos"])
    elif kind == "MouseWheel":
        print("wheel", event.get("lines") or 0)
    elif kind in ("KeyDown", "KeyUp"):
        code, character = key(event["key"])
        print("press" if kind == "KeyDown" else "release", code, character)
    elif kind == "TextInput" and ord(event["codepoint"]) >= 32 and event["codepoint"] != "\x7f":
        print("type", ord(event["codepoint"]))
    elif kind == "TextControl" and event["code"] in EDITS:
        print("edit", EDITS[event["code"]])
