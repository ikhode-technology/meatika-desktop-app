#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
# SPDX-FileCopyrightText: 2026 Meatika contributors
"""The ready-made pictures a cloned voice can wear, drawn here as SVG.

    scripts/voice_profiles.py OUT   # writes OUT/<name>.svg

The PNGs the app carries (src/crates/meatika/assets/voice-profiles) are
these at 192 by 192.
"""
import pathlib
import sys

INK = "#2b2140"


def svg(ground, body):
    return (
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100" width="192" height="192">'
        f'<rect width="100" height="100" fill="{ground}"/>{body}</svg>'
    )


def dot(x, y, r, fill):
    return f'<circle cx="{x}" cy="{y}" r="{r}" fill="{fill}"/>'


def oval(x, y, rx, ry, fill, turn=0):
    return f'<ellipse cx="{x}" cy="{y}" rx="{rx}" ry="{ry}" fill="{fill}" transform="rotate({turn} {x} {y})"/>'


def path(d, fill="none", line=None, wide=2.6):
    stroke = f' stroke="{line}" stroke-width="{wide}" stroke-linecap="round" stroke-linejoin="round"' if line else ""
    return f'<path d="{d}" fill="{fill}"{stroke}/>'


def both(draw):
    """The same shape on the left and mirrored on the right."""
    return draw + f'<g transform="translate(100 0) scale(-1 1)">{draw}</g>'


def eyes(x=38, y=52, r=4.2):
    return both(dot(x, y, r, INK) + dot(x + 1.4, y - 1.5, r * 0.34, "#fff"))


def blush(x=30, y=63, fill="#ff9d9d"):
    return both(f'<g opacity="0.55">{oval(x, y, 5, 3.4, fill)}</g>')


def smile(y=66, w=6):
    return path(f"M{50 - w} {y} Q50 {y + w} {50 + w} {y}", line=INK)


def muzzle(y=62, line=INK):
    return path(f"M50 {y} V{y + 4} M50 {y + 4} Q45.500 {y + 9} 41.500 {y + 5} M50 {y + 4} Q54.500 {y + 9} 58.500 {y + 5}", line=line, wide=2.3)


def nose(y=60, fill=INK, w=4.6):
    return path(f"M{50 - w} {y - 2.4} Q50 {y - 4.4} {50 + w} {y - 2.4} Q{50 + w * 0.7} {y + 2.6} 50 {y + 2.8} Q{50 - w * 0.7} {y + 2.6} {50 - w} {y - 2.4}Z", fill)


ANIMALS = {
    "cat": svg("#ffd9a8", both(path("M22 48 L23 18 Q24 14 28 17 L46 32Z", "#f08a3c") + path("M27 38 L28 24 L38 33Z", "#ffc9b8"))
        + oval(50, 56, 31, 27, "#f08a3c") + path("M46 30 L50 42 L54 30Z", "#c9621c") + both(path("M36 32 L40 41 L43 31Z", "#c9621c"))
        + oval(50, 66, 14, 10, "#fff1e2") + eyes() + nose(61, "#d9566a", 3.6) + muzzle(63)
        + both(path("M27 62 L13 59 M27 67 L14 69", line="#9c4a14", wide=1.7))),
    "dog": svg("#bfe3ff", oval(50, 54, 29, 29, "#f3d9b1") + both(path("M28 28 Q10 28 13 54 Q15 70 25 66 Q32 58 34 34Z", "#9a5b33"))
        + path("M50 25 Q72 24 74 50 Q62 60 55 46 Q52 38 50 25Z", "#c98a56") + oval(50, 67, 16, 12, "#fff7ea")
        + eyes() + nose(61, INK, 5.4) + muzzle(63) + path("M46 72 Q50 84 54 72Z", "#ff7f8f")),
    "panda": svg("#c9f0d2", both(dot(26, 28, 11, INK)) + oval(50, 55, 32, 29, "#ffffff") + both(oval(37, 53, 8, 10, INK, 24))
        + both(dot(39, 52, 3.4, "#fff") + dot(39.6, 52.4, 1.9, INK)) + nose(63, INK, 4.4) + muzzle(65) + blush(27, 66)),
    "fox": svg("#ffe2c4", both(path("M17 50 L20 16 Q22 12 26 16 L47 34Z", "#e8622c") + path("M23 34 L25 23 L34 31Z", INK))
        + path("M16 46 Q50 18 84 46 Q80 70 50 86 Q20 70 16 46Z", "#e8622c") + both(path("M16 47 Q34 50 46 68 L50 86 Q22 72 16 47Z", "#fff6ec"))
        + eyes(36, 53, 4) + nose(77, INK, 5)),
    "bunny": svg("#ffd3e2", both(oval(37, 24, 8, 22, "#ffffff", -8) + oval(37, 25, 4, 15, "#ffb3cb", -8)) + oval(50, 62, 29, 25, "#ffffff")
        + eyes(38, 59) + nose(66, "#ff7fa3", 3.4) + muzzle(67) + blush(29, 69) + path("M46.500 74 H53.500 V79 Q50 81 46.500 79Z", "#fff", "#d8cfe0", 1.4)),
    "bear": svg("#ffe7a3", both(dot(26, 30, 12, "#8b5a3c") + dot(26, 30, 6.4, "#d9a578")) + oval(50, 55, 32, 29, "#8b5a3c")
        + oval(50, 67, 15, 12, "#f0d2ae") + eyes() + nose(62, INK, 5) + muzzle(64)),
    "koala": svg("#d6dcff", both(dot(21, 40, 16, "#8f98ad") + dot(21, 41, 9, "#f7c9d4")) + oval(50, 55, 29, 28, "#a9b2c6")
        + eyes(35, 52) + oval(50, 60, 7, 10, INK) + smile(74, 5) + blush(31, 65)),
    "lion": svg("#cdeef0", "".join(f'<circle cx="50" cy="20" r="12" fill="#c9701f" transform="rotate({a} 50 53)"/>' for a in range(0, 360, 30))
        + both(dot(30, 32, 7, "#f4b545")) + oval(50, 54, 27, 26, "#f8c35a") + oval(50, 65, 12, 9, "#fff2d8") + eyes(39, 51) + nose(60, "#8a3d1c", 4.6) + muzzle(62)),
    "tiger": svg("#d9f2b4", both(dot(25, 30, 11, "#f39a2d") + dot(25, 30, 5.600, "#fff0dc")) + oval(50, 55, 32, 29, "#f8a93a")
        + path("M50 27 V39 M41 28 L43 37 M59 28 L57 37", line=INK, wide=3.6) + both(path("M19 52 L28 54 M20 62 L28 61", line=INK, wide=3.4))
        + oval(50, 67, 15, 11, "#fff6e8") + eyes() + nose(62, "#d9566a", 4.4) + muzzle(64)),
    "penguin": svg("#ffd0c2", oval(50, 56, 32, 32, "#2f3b63") + both(oval(39, 56, 14, 18, "#ffffff")) + oval(50, 70, 21, 15, "#ffffff")
        + eyes(39, 53) + path("M43 61 Q50 56 57 61 Q50 71 43 61Z", "#ffa62b") + blush(29, 66)),
    "frog": svg("#fff0a8", both(dot(31, 32, 13, "#5cb85c") + dot(31, 31, 8, "#fff") + dot(32, 32, 4.4, INK) + dot(33.4, 30.400, 1.500, "#fff"))
        + oval(50, 60, 34, 25, "#6fcb6a") + path("M30 62 Q50 80 70 62", line="#24603a", wide=3) + both(dot(46, 53, 1.500, "#24603a")) + blush(26, 66)),
    "owl": svg("#e2d2ff", both(path("M21 42 L21 18 L42 30Z", "#7a5cc0")) + oval(50, 56, 31, 31, "#8d6fd3") + oval(50, 76, 17, 11, "#c9b6f5")
        + both(dot(37, 49, 13, "#fff") + dot(38, 49, 6.400, INK) + dot(40, 46.500, 2.100, "#fff")) + path("M45 58 L55 58 L50 67Z", "#ffb02e")),
}

SKIN = ["#ffdcc2", "#f3bf98", "#d99b6c", "#a86a43", "#7a4a2e"]


def face(ground, skin, hair_back, hair_front, shirt, extra="", brows=INK):
    shade = f'<g opacity="0.16">{oval(50, 76, 9, 4, INK)}</g>'
    return svg(ground, hair_back + path("M14 104 Q16 82 50 82 Q84 82 86 104Z", shirt) + path("M42 70 H58 V84 Q50 91 42 84Z", skin) + shade
        + both(dot(28.500, 53, 5, skin)) + oval(50, 51, 21.500, 24, skin) + both(dot(41, 53, 2.900, INK) + path("M37 45.500 Q41 43 45 45.500", line=brows, wide=2))
        + path("M43.500 63 Q50 69 56.500 63", line=INK, wide=2.300) + f'<g opacity="0.45">{both(oval(34.500, 60, 3.800, 2.500, "#ff8f8f"))}</g>' + hair_front + extra)


BLACK, BROWN, GOLD, RED, GREY, WHITE = "#2a2333", "#5f3a26", "#efb94e", "#c8502b", "#8e93a3", "#eceaf0"
SHORT = "M27 48 Q24 21 50 21 Q76 21 73 48 Q70 36 60 35 Q42 38 33 34 Q29 39 27 48Z"
FRINGE = "M27 50 Q26 22 50 22 Q74 22 73 50 Q71 38 64 34 Q50 42 36 34 Q29 38 27 50Z"
PART = "M27 52 Q24 21 50 21 Q76 21 73 52 Q70 38 48 30 Q34 34 27 52Z"
GLASSES = both('<circle cx="41" cy="53" r="7" fill="#ffffff" fill-opacity="0.25" stroke="#2b2140" stroke-width="2.200"/>') + path("M48 52 Q50 50.500 52 52", line=INK, wide=2.200)
LONG = lambda c: path("M22 92 Q18 18 50 18 Q82 18 78 92 Q64 96 50 90 Q36 96 22 92Z", c)

FACES = {
    "face-01": face("#bfe3ff", SKIN[0], "", path(SHORT, BLACK), "#3f7de0"),
    "face-02": face("#ffd3e2", SKIN[0], LONG(BLACK), path(FRINGE, BLACK), "#ff6f91"),
    "face-03": face("#ffe7a3", SKIN[1], "", path(SHORT, BROWN), "#2fa37c", GLASSES),
    "face-04": face("#d9f2b4", SKIN[1], LONG(BROWN), path(PART, BROWN), "#f0a02f"),
    "face-05": face("#e2d2ff", SKIN[3], dot(50, 34, 28, BLACK) + both(dot(27, 44, 14, BLACK)), path("M29 44 Q32 27 50 27 Q68 27 71 44 Q60 35 50 35 Q40 35 29 44Z", BLACK), "#ffcf3f"),
    "face-06": face("#cdeef0", SKIN[3], "", path("M28 45 Q27 24 50 24 Q73 24 72 45 Q68 34 50 33 Q32 34 28 45Z", BLACK), "#ef5d4e",
        path("M31 58 Q32 78 50 78 Q68 78 69 58 Q66 69 58 67 Q50 64 42 67 Q34 69 31 58Z", BLACK) + path("M44 68.500 Q50 73 56 68.500", line="#fff", wide=2.200)),
    "face-07": face("#ffd9a8", SKIN[0], dot(50, 17, 10, GOLD), path(PART, GOLD), "#6a5be2", brows="#b47c1f"),
    "face-08": face("#c9f0d2", SKIN[0], LONG(RED), path(FRINGE, RED), "#2d8f8a", brows="#8a3013"),
    "face-09": face("#d6dcff", SKIN[1], "", both(path("M27 54 Q22 40 31 32 Q31 44 27 54Z", GREY)) + "", "#5b6b8c",
        GLASSES + path("M37 62 Q44 57 50 61 Q56 57 63 62 Q56 67 50 64 Q44 67 37 62Z", WHITE), brows=GREY),
    "face-10": face("#ffe2c4", SKIN[1], dot(50, 18, 10, WHITE) , path(PART, WHITE), "#b45aa8", GLASSES, brows=GREY),
    "face-11": face("#ffd0c2", SKIN[2], path("M20 94 Q14 16 50 16 Q86 16 80 94 Q66 98 50 92 Q34 98 20 94Z", "#2f8f83"),
        path("M25 62 Q22 22 50 21 Q78 22 75 62 Q73 33 50 32 Q27 33 25 62Z", "#3aa899"), "#2f8f83", path("M27 64 Q32 82 50 84 Q68 82 73 64 L78 92 H22Z", "#3aa899")),
    "face-12": face("#fff0a8", SKIN[2], "", path("M26 44 Q24 19 50 19 Q76 19 74 44 Q62 38 50 38 Q38 38 26 44Z", "#e5484d") + path("M60 38 Q82 36 88 44 Q74 47 58 42Z", "#b8323a"), "#3f7de0", brows=BLACK),
}


def main():
    out = pathlib.Path(sys.argv[1])
    out.mkdir(parents=True, exist_ok=True)
    for name, text in {**ANIMALS, **FACES}.items():
        (out / f"{name}.svg").write_text(text, encoding="utf-8")


if __name__ == "__main__":
    main()
