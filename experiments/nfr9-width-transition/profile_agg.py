#!/usr/bin/env python3
# Usage: python3 -I profile_agg.py <time-profile export .xml> <frames> [--json out]
#
# Aggregates the main thread's samples of an `xctrace export` of the Time Profiler table:
# buckets (by the sample's leaf frame), self time by symbol, heaviest stacks, and the split
# between the NSTimer turn and AppKit's display pass. <frames> converts totals to ms/frame.
import re
import sys
import xml.etree.ElementTree as ET
from collections import Counter, defaultdict


def bucket(name, binary):
    n = name or ""
    b = binary or ""
    if re.search(r"dioxus|blitz|stylo|style::|taffy|parley|selectors|servo|compose_rust|nfr9_dioxus|core::|alloc::|hashbrown|std::|_rust|rust_|<.* as ", n) or b.startswith("nfr9-dioxus"):
        if "kfun:" not in n:
            return "Host (Rust)"
    if n.startswith("kfun:") or "androidx" in n or "skiko" in n.lower() or n.startswith("Kotlin_") or "konan" in n.lower() or b.startswith("compose-baseline") or "libcompose" in b.lower() or "renderer" in b.lower():
        if re.match(r"(Sk|Gr|sk_|skia)", n) or "skia" in n.lower():
            return "Skia"
        return "Kotlin/Compose"
    if re.match(r"(Sk|Gr[A-Z]|sk_|skgpu|SkSL)", n) or "skia" in n.lower():
        return "Skia"
    if re.search(r"AppKit|CoreAnimation|CA::|Metal|MTL|AGX|IOGPU|QuartzCore|CoreGraphics|CG", b + " " + n):
        return "AppKit/CA/Metal"
    if b.startswith("libsystem_malloc") or "malloc" in n or n in ("free", "_free"):
        return "malloc"
    return "other"


def parse(path):
    # xctrace exports refer to earlier elements by ref="id"; resolve them.
    ids = {}
    samples = []
    for ev, el in ET.iterparse(path, events=("end",)):
        if "id" in el.attrib:
            ids[el.attrib["id"]] = el
        if el.tag != "row":
            continue

        def res(e):
            if e is None:
                return None
            return ids.get(e.attrib["ref"], e) if "ref" in e.attrib else e

        thread = res(el.find("thread"))
        tname = thread.attrib.get("fmt", "") if thread is not None else ""
        weight = res(el.find("weight"))
        w = 1_000_000
        if weight is not None:
            m = re.match(r"([0-9.]+) (ms|µs|us|s)", weight.attrib.get("fmt", ""))
            if m:
                w = int(float(m.group(1)) * {"ms": 1e6, "µs": 1e3, "us": 1e3, "s": 1e9}[m.group(2)])
        bt = el.find(".//backtrace")
        bt = res(bt) if bt is not None else None
        frames = []
        if bt is not None:
            for f in bt.findall("frame"):
                f = res(f)
                binary = res(f.find("binary"))
                frames.append((f.attrib.get("name", "?"), binary.attrib.get("name", "") if binary is not None else ""))
        samples.append((tname, w, frames))
    return samples


def main():
    path, frames = sys.argv[1], float(sys.argv[2])
    samples = parse(path)
    threads = Counter()
    for t, w, _ in samples:
        threads[t] += w
    main_name = next((t for t in threads if "Main Thread" in t or "main-thread" in t.lower()), threads.most_common(1)[0][0])
    ms = lambda ns: ns / 1e6 / frames
    print(f"samples: {len(samples)}; threads (ms/frame):")
    for t, w in threads.most_common(8):
        print(f"  {ms(w):8.3f}  {t}")
    print(f"main thread: {main_name}")
    main = [(w, f) for t, w, f in samples if t == main_name]
    total = sum(w for w, _ in main)
    print(f"main thread total: {ms(total):.3f} ms/frame")

    def has(fr, pat):
        return any(re.search(pat, n) for n, _ in fr)

    buckets = Counter()
    selfsym = Counter()
    for w, fr in main:
        if not fr:
            continue
        buckets[bucket(*fr[0])] += w
        selfsym[f"{fr[0][0]}  [{fr[0][1]}]"] += w
    print("\nbuckets by leaf (ms/frame):")
    for k, w in buckets.most_common():
        print(f"  {ms(w):8.3f}  {k}")

    # Inclusive buckets for paths of interest.
    paths = {
        "in render_frame (Host)": r"render_frame",
        "under pumpHost (NSTimer turn)": r"pumpHost",
        "under updateLayer/display (AppKit redraw)": r"updateLayer|_NSViewUpdateLayer|displayIfNeeded|CA::Transaction::commit|paintFrame",
        "paintFrame": r"paintFrame",
        "scene render": r"[Ss]cene.*render|render.*[Ss]cene",
        "recompose": r"[Rr]ecompos",
        "measure/layout (Compose)": r"kfun:.*(measure|Measure|layout|Layout)",
        "draw (Compose)": r"kfun:.*(draw|Draw)",
        "Skia flush/submit": r"flush|submit|GrDirectContext",
        "idle/mach_msg wait": r"mach_msg|__CFRunLoopServiceMachPort",
    }
    print("\ninclusive (ms/frame):")
    for k, p in paths.items():
        w = sum(w for w, fr in main if has(fr, p))
        print(f"  {ms(w):8.3f}  {k}")
    timer_not_display = sum(w for w, fr in main if has(fr, "pumpHost") and not has(fr, paths["under updateLayer/display (AppKit redraw)"]))
    display_not_timer = sum(w for w, fr in main if has(fr, paths["under updateLayer/display (AppKit redraw)"]) and not has(fr, "pumpHost"))
    print(f"  {ms(timer_not_display):8.3f}  pumpHost path only")
    print(f"  {ms(display_not_timer):8.3f}  display path only")
    for label, pat in (("pumpHost", "pumpHost"), ("display", paths["under updateLayer/display (AppKit redraw)"])):
        sub = [(w, fr) for w, fr in main if has(fr, pat)]
        rf = sum(w for w, fr in sub if has(fr, "render_frame"))
        print(f"  {label}: render_frame {ms(rf):.3f}, rest {ms(sum(w for w, _ in sub) - rf):.3f}")

    print("\nbottom-up self time, top 30 (ms/frame):")
    for k, w in selfsym.most_common(30):
        print(f"  {ms(w):8.3f}  {k[:160]}")

    outside = [(w, fr) for w, fr in main if fr and not has(fr, "render_frame") and not has(fr, r"mach_msg2?_trap|__CFRunLoopServiceMachPort")]
    print(f"\nmain thread outside render_frame and idle: {ms(sum(w for w, _ in outside)):.3f} ms/frame")
    stacks = Counter()
    for w, fr in outside:
        stacks[tuple(n for n, _ in fr[:12])] += w
    print("heaviest 15 stacks outside render_frame (leaf first, 12 frames):")
    for i, (st, w) in enumerate(stacks.most_common(15), 1):
        print(f"\n#{i} {ms(w):.3f} ms/frame")
        for n in st:
            print(f"    {n[:150]}")

    # Top-down: inclusive time per symbol under main, outside render_frame.
    incl = Counter()
    for w, fr in outside:
        for n in {n for n, _ in fr}:
            incl[n] += w
    print("\ntop-down inclusive outside render_frame, top 40 (ms/frame):")
    for n, w in incl.most_common(40):
        print(f"  {ms(w):8.3f}  {n[:150]}")


if __name__ == "__main__":
    main()
