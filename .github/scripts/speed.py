"""Writes small Flash files that keep one part of the player busy.

Usage: speed.py <folder>
"""
import struct
import sys
import zlib
from pathlib import Path


def u30(n):
    out = bytearray()
    while n > 127:
        out.append(n & 127 | 128)
        n >>= 7
    return bytes(out) + bytes([n])


def s24(n):
    return struct.pack("<i", n)[:3]


def pool(items, write):
    return u30(len(items) + 1 if items else 0) + b"".join(write(i) for i in items)


STRINGS = ["x", "y", "f", "g", "Number", "trace", "Math", "abs"]
X, Y, F, G, NUMBER, TRACE, MATH, ABS = (u30(n + 1) for n in range(len(STRINGS)))
THIS, COUNTER = b"\xd0", b"\xd1"


def get(name):
    return b"\x66" + name


def put(name):
    return b"\x61" + name


def script(step, count):
    """A script with numbers x and y that repeats some code, then prints y."""
    methods = u30(2)
    methods += u30(1) + NUMBER + NUMBER + F + b"\0"  # f(n: Number): Number
    methods += u30(0) + u30(0) + u30(0) + b"\0"
    start = b"\xd0\x30" + b"\x24\0\xd5"
    test = COUNTER + b"\x2d\x01"
    body = b"\x09" + step + b"\xc2\x01"
    loop = b"\x10" + s24(len(body)) + body + test
    loop += b"\x15" + s24(-(len(body) + len(test) + 4))
    end = b"\x5d" + TRACE + THIS + get(Y) + b"\x4f" + TRACE + u30(1) + b"\x47"
    main = start + loop + end
    square = b"\xd0\x30\xd1\xd1\xa2\x48"

    def code(method, data):
        return u30(method) + bytes([8, 3, 1, 3]) + u30(len(data)) + data + b"\0\0"

    traits = u30(3)
    traits += X + b"\0" + u30(1) + NUMBER + u30(1) + b"\x06"
    traits += Y + b"\0" + u30(2) + NUMBER + u30(1) + b"\x06"
    traits += F + b"\x01" + u30(0) + u30(0)
    abc = struct.pack("<HH", 16, 46)
    abc += pool([count], u30) + pool([], u30)
    abc += pool([0.5], lambda n: struct.pack("<d", n))
    abc += pool(STRINGS, lambda s: u30(len(s)) + s.encode())
    abc += u30(2) + b"\x16\0"  # The public namespace.
    abc += pool([], u30)
    abc += pool(range(1, len(STRINGS) + 1), lambda n: b"\x07\x01" + u30(n))
    abc += methods + u30(0) + u30(0)
    abc += u30(1) + u30(1) + traits
    abc += u30(2) + code(0, square) + code(1, main)
    return [(82, struct.pack("<I", 0) + b"\0" + abc)]


def rect(width, height):
    bits = f"{16:05b}{0:016b}{width * 20:016b}{0:016b}{height * 20:016b}"
    return int(bits.ljust(72, "0"), 2).to_bytes(9, "big")


def picture(scale):
    """A large picture that is half see-through."""
    width, height = 900, 500
    pixels = bytes((x * y >> s & 127) if s < 24 else 128 for y in range(height)
                   for x in range(width) for s in (24, 0, 4, 8))
    data = struct.pack("<HBHH", 1, 5, width, height) + zlib.compress(pixels, 1)
    scaled = int(scale * 65536)
    bits = f"1{20:05b}{scaled:020b}{scaled:020b}0{10:05b}{7:010b}{13:010b}"
    matrix = int(bits.ljust(-(-len(bits) // 8) * 8, "0"), 2).to_bytes(-(-len(bits) // 8), "big")
    return [(36, data), (26, struct.pack("<BHH", 6, 1, 1) + matrix)]


def swf(tags):
    body = rect(900, 500) + b"\0\x1e" + struct.pack("<H", 1)
    for code, data in [(69, b"\x08\0\0\0"), *tags, (1, b""), (0, b"")]:
        body += struct.pack("<HI", code << 6 | 63, len(data)) + data
    return b"FWS\x0a" + struct.pack("<I", len(body) + 8) + body


half = b"\x2f\x01\xa2"
files = {
    # y = (x + y) * 0.5
    "properties": script(THIS + THIS + get(X) + THIS + get(Y) + b"\xa0" + half + put(Y), 6_000_000),
    # y = this.f(y)
    "calls": script(THIS + THIS + THIS + get(Y) + b"\x46" + F + u30(1) + put(Y), 3_000_000),
    # y = Math.abs(y)
    "classes": script(THIS + b"\x60" + MATH + THIS + get(Y) + b"\x46" + ABS + u30(1) + put(Y), 3_000_000),
    "picture": picture(1.0),
    "scaled": picture(1.3),
}
folder = Path(sys.argv[1])
folder.mkdir(parents=True, exist_ok=True)
for name, tags in files.items():
    (folder / f"{name}.swf").write_bytes(swf(tags))
