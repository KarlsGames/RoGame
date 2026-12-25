"""檢查改過的 SVG：格式、重複 id、弄丟的 id、移動的關節、變大的畫布、不支援的內容。
用法：python check.py [比較的 git 版本，預設 HEAD]"""
import re, subprocess, sys
import xml.etree.ElementTree as ET
from pathlib import Path

ref = sys.argv[1] if len(sys.argv) > 1 else "HEAD"
git = lambda *a: subprocess.run(["git", *a], capture_output=True, encoding="utf-8")
root = Path(git("rev-parse", "--show-toplevel").stdout.strip())
BANNED = {"image", "text", "foreignObject", "script", "animate", "animateTransform"}


def read(svg):
    ids, pivots, bad = [], {}, set()
    top = ET.fromstring(svg)
    for e in top.iter():
        if not isinstance(e.tag, str):
            continue
        if e.tag.split("}")[-1] in BANNED:
            bad.add(e.tag.split("}")[-1])
        if "id" in e.attrib:
            ids.append(e.attrib["id"])
            if "data-pivot" in e.attrib:
                pivots[e.attrib["id"]] = e.attrib["data-pivot"]
    parts = [e.attrib["id"] for e in top.iter() if str(e.tag).endswith("}g") and "id" in e.attrib]
    return ids, set(parts), pivots, bad, top.attrib.get("viewBox")


failed = False
changed = git("-C", str(root), "diff", "--name-only", ref, "--", "assets/art").stdout.split("\n")
changed += git("-C", str(root), "ls-files", "-o", "--exclude-standard", "--", "assets/art").stdout.split("\n")
for name in sorted({n for n in changed if n.endswith(".svg")}):
    path, fails, notes = root / name, [], []
    if not path.exists():
        print(f"FAIL {name}: 檔案不見了")
        failed = True
        continue
    svg = path.read_text(encoding="utf-8")
    try:
        ids, parts, pivots, bad, box = read(svg)
    except ET.ParseError as e:
        print(f"FAIL {name}: XML 錯誤 {e}")
        failed = True
        continue
    dup = sorted({i for i in ids if ids.count(i) > 1})
    dangling = sorted(set(re.findall(r"url\(#([^)]+)\)", svg)) - set(ids))
    if dup: fails.append(f"重複 id {dup}")
    if dangling: fails.append(f"指到不存在的 id {dangling}")
    if bad: fails.append(f"不能用的元素 {sorted(bad)}")
    old = git("-C", str(root), "show", f"{ref}:{name}")
    if old.returncode == 0:
        _, oparts, opivots, _, obox = read(old.stdout)
        if oparts - parts: fails.append(f"弄丟零件 {sorted(oparts - parts)}")
        moved = [k for k in opivots if k in pivots and pivots[k] != opivots[k]]
        if moved: notes.append(f"關節移動了 {moved}，請重看全部姿勢")
        if obox != box: notes.append(f"畫布 {obox} -> {box}，請確認記憶體")
    print(("FAIL " if fails else "ok   ") + name + "".join("\n     " + m for m in fails + notes))
    failed |= bool(fails)
sys.exit(failed)
