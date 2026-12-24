#!/usr/bin/env python3
"""Собирает ui/js/icons.js из набора Lucide: icons.py <папка lucide-static/icons>"""
import re, sys
D = sys.argv[1]
N = dict(now="audio-lines", heart="heart", heartoff="heart-off", search="search", smart="sparkles", files="folder", history="history", friends="users", settings="settings-2",
         library="library", recap="trophy", plus="plus", more="ellipsis", menu="menu", x="x", back="arrow-left", right="chevron-right", left="chevron-left", down="chevron-down", up="chevron-up",
         shuffle="shuffle", repeat="repeat", repeat1="repeat-1", text="mic-vocal", queue="list-music", fx="sliders-vertical", dj="disc-3", moon="moon", mini="picture-in-picture-2",
         vol="volume-2", vol1="volume-1", mute="volume-x", speakers="speaker", headphones="headphones", phone="smartphone", pc="monitor-speaker", download="download", ok="check", trash="trash-2",
         pencil="pencil", refresh="refresh-cw", link="link", copy="copy", open="external-link", wave="radio", next="list-start", end="list-end", album="disc-album", artist="mic", playlist="list-music",
         clock="clock", bug="bug", out="log-out", swap="arrow-left-right", ban="ban", party="party-popper", play_="play", star="star", translate="languages", room="headset", grip="grip-vertical",
         folderplus="folder-plus", image="image", full="maximize", book="book-audio", podcast="podcast", key="key-round", info="info", gift="gift", door="door-open")
out = []
for k, f in N.items():
    s = open(f"{D}/{f}.svg").read()
    s = re.sub(r"<!--.*?-->", "", s, flags=re.S)
    s = re.sub(r"\s+", " ", re.search(r"<svg[^>]*>(.*)</svg>", s, re.S)[1]).strip().replace(" />", "/>").replace("> <", "><")
    out.append(f"  {k}: '{s}',")
out += ["  play: '<path fill=\"currentColor\" stroke-linejoin=\"round\" d=\"M8 5.2v13.6L19 12z\"/>',",
        "  pause: '<path fill=\"currentColor\" stroke=\"none\" d=\"M7 5h3.6v14H7zM13.4 5H17v14h-3.6z\"/>',",
        "  fwd: '<path fill=\"currentColor\" d=\"M6 6v12l8.6-6z\"/><path d=\"M18 6v12\"/>',",
        "  rew: '<path fill=\"currentColor\" d=\"M18 6v12l-8.6-6z\"/><path d=\"M6 6v12\"/>',",
        "  hearted: '<path fill=\"currentColor\" d=\"M2 9.5a5.5 5.5 0 0 1 9.591-3.676.56.56 0 0 0 .818 0A5.49 5.49 0 0 1 22 9.5c0 2.29-1.5 4-3 5.5l-5.492 5.313a2 2 0 0 1-3 .019L5 15c-1.5-1.5-3-3.2-3-5.5\"/>',"]
open("ui/js/icons.js", "w").write("// Иконки Lucide (ISC), собрано tools/icons.py\nconst P = {\n" + "\n".join(out) + "\n};\nexport const icon = (n, s = 20) => `<svg width=\"${s}\" height=\"${s}\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.8\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\">${P[n] || ''}</svg>`;\n")
