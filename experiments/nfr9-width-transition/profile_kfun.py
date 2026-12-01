#!/usr/bin/env python3
# Usage: python3 -I profile_kfun.py <export.xml> <frames>
# Inclusive main-thread time (ms/frame) of Kotlin and Rust frames, and of named concerns.
import re, sys
sys.path.insert(0, __file__.rsplit("/", 1)[0])
from profile_agg import parse
from collections import Counter
samples = parse(sys.argv[1]); frames = float(sys.argv[2])
mainname = next(t for t, _, _ in samples if "Main Thread" in t)
main = [(w, [n for n, _ in f]) for t, w, f in samples if t == mainname]
ms = lambda w: w / 1e6 / frames
incl = Counter()
for w, fr in main:
    for n in set(fr):
        if n.startswith("kfun:") or n.startswith("_RN"):
            incl[re.sub(r"\(.*", "", n)] += w
print("top 70 inclusive Kotlin/Rust symbols (ms/frame):")
for n, w in incl.most_common(70):
    print(f"  {ms(w):7.3f}  {n[:140]}")
concerns = {
  "semantics/accessibility": r"[Ss]emantics|[Aa]ccessib|describe__at__",
  "Recomposer/recompose": r"Recomposer|recompose|Composition.*apply|applyChanges",
  "compose-rust applying records (interpreter/apply)": r"composerust.*([Aa]pply|[Ii]nterpret|[Bb]atch|[Rr]ecord)",
  "MeasureAndLayoutDelegate/remeasure": r"MeasureAndLayoutDelegate|remeasure|measureAndLayout",
  "draw": r"#draw|performDraw|drawContent",
  "snapshot observer": r"SnapshotStateObserver|observeReads",
  "text layout (paragraph)": r"[Pp]aragraph|TextLayout|MultiParagraph",
  "GC/alloc on main": r"kotlin::(alloc|gc|mm)|GC|Safepoint|safepoint",
  "render_frame": r"render_frame",
}
print("\nconcerns, inclusive (ms/frame):")
for k, p in concerns.items():
    w = sum(w for w, fr in main if any(re.search(p, n) for n in fr))
    wo = sum(w for w, fr in main if any(re.search(p, n) for n in fr) and not any("render_frame" in n for n in fr))
    print(f"  {ms(w):7.3f} (outside render_frame {ms(wo):7.3f})  {k}")
