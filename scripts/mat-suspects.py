#!/usr/bin/env python3
"""Turn an Eclipse MAT Leak Suspects report into JSON expectations (feat-097).

Local tool (MAT is not part of the repo gates):

  ParseHeapDump.sh DUMP.hprof org.eclipse.mat.api:suspects      # → DUMP_Leak_Suspects.zip
  python3 -I scripts/mat-suspects.py DUMP_Leak_Suspects.zip > tests/fixtures/heap/<name>.mat-suspects.json

Per suspect: kind (object / class group / thread), subject, retained bytes and
share, the accumulation point (class, address, retained) and, for thread
suspects, the significant frames with their local variables. The cargo tests of
the Leak Suspects analysis (feat-099) compare against this file.
"""

import html
import json
import re
import sys
import zipfile


def text(fragment):
    t = html.unescape(re.sub(r"<[^>]+>", " ", fragment))
    return re.sub(r"\s+", " ", t).strip()


def num(s):
    return int(s.replace(",", ""))


def rows(page, heading):
    """Table rows that follow `heading` in a report page, as lists of cell texts."""
    at = page.find(heading)
    if at < 0:
        return []
    table = re.search(r"<table.*?</table>", page[at:], flags=re.S)
    if not table:
        return []
    out = []
    for r in re.findall(r"<tr[^>]*>(.*?)</tr>", table.group(0), flags=re.S):
        cells = [text(c) for c in re.findall(r"<t[dh][^>]*>(.*?)</t[dh]>", r, flags=re.S)]
        if any(cells):
            out.append(cells)
    return out


ADDR = re.compile(r"@ (0x[0-9a-f]+)")


def parse_suspect(page):
    desc = text(re.search(r"Description(.*?)(Keywords|Shortest Paths|Suspect Objects)", page, flags=re.S).group(1))
    s = {"description": desc}
    if m := re.search(r"The class (\S+) , loaded by (.+?) , occupies ([\d,]+) \(([\d.]+)%\) bytes", desc):
        s.update(kind="object", subject=f"class {m.group(1)}", loader=m.group(2), retained=num(m.group(3)), share=float(m.group(4)))
    elif m := re.search(r"The thread (\S+ @ \S+) (\S+) keeps local variables with total size ([\d,]+) \(([\d.]+)%\) bytes", desc):
        s.update(kind="thread", subject=m.group(1), thread=m.group(2), retained=num(m.group(3)), share=float(m.group(4)))
    elif m := re.search(r"([\d,]+) instances of (\S+) , loaded by (.+?) occupy ([\d,]+) \(([\d.]+)%\) bytes", desc):
        s.update(kind="class", subject=m.group(2), count=num(m.group(1)), loader=m.group(3), retained=num(m.group(4)), share=float(m.group(5)))
    elif m := re.search(r"One instance of (\S+) loaded by (.+?) occupies ([\d,]+) \(([\d.]+)%\) bytes", desc):
        s.update(kind="object", subject=m.group(1), loader=m.group(2), retained=num(m.group(3)), share=float(m.group(4)))
    if m := re.search(r"accumulated in one instance of (\S+) , loaded by (.+?) , which occupies ([\d,]+)", desc):
        acc = {"class": m.group(1), "retained": num(m.group(3))}
        path = rows(page, "Shortest Paths To the Accumulation Point")
        if len(path) > 1 and (a := ADDR.search(path[1][0])):
            acc["address"] = a.group(1)
        s["accumulation"] = acc
    if s.get("kind") == "thread":
        if a := ADDR.search(s["subject"]):
            s["address"] = a.group(1)
        frames = re.search(r"Significant stack frames and local variables(.*?)The stacktrace", desc)
        if frames:
            s["frames"] = [
                {"frame": f, "local": a, "retained": num(r)}
                for f, a, r in re.findall(r"(\S+\(.*?\)\S* \(\S+?\)) .*?@ (0x[0-9a-f]+) .*?retains ([\d,]+)", frames.group(1))
            ]
    return s


def main(path):
    with zipfile.ZipFile(path) as z:
        pages = {n: z.read(n).decode("utf-8") for n in z.namelist() if n.endswith(".html")}
    suspects = []
    for name, page in pages.items():
        # The suspect's own page is titled "Problem Suspect N"; its sub-pages
        # (stacks, details) only mention it in the breadcrumb.
        if m := re.search(r"<title>\s*Problem Suspect (\d+)\s*</title>", page):
            if name.startswith("pages/"):
                s = parse_suspect(page)
                s["number"] = int(m.group(1))
                suspects.append(s)
    suspects.sort(key=lambda s: s["number"])
    json.dump({"tool": "Eclipse MAT 1.17 Leak Suspects", "suspects": suspects}, sys.stdout, indent=2)
    sys.stdout.write("\n")


if __name__ == "__main__":
    main(sys.argv[1])
