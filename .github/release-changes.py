"""Print the titles of a release's CHANGELOG entries, for the file published beside it.

A release's file (holon-update-check.txt, legacy-installers.yml) is sections, each opened by a
line `holon-<name> <format>`: first `holon-step-shapes 1`, its holon's `holon version --steps`
as it is; then `holon-changes 1`, written by this script: one line `- <title>` for each entry
of that release's section of CHANGELOG.md (the bold words an entry opens with, its lines joined),
in order. `holon update --check` prints them.

usage: python3 release-changes.py CHANGELOG.md VERSION >> holon-update-check.txt

The section is the one headed `## VERSION`, up to the next `## `. With no such section, or no
entry in it, it prints the header alone and says so on stderr: the release goes on, and the
check says the file names no changes. Exits 1 only when the changelog can't be read.
"""
import re
import sys

path, version = sys.argv[1], sys.argv[2].removeprefix("v")
try:
    lines = open(path, encoding="utf-8").read().splitlines()
except OSError as e:
    print(f"release-changes: can't read {path}: {e}", file=sys.stderr)
    sys.exit(1)

section = None
for i, line in enumerate(lines):
    if line.strip() == f"## {version}":
        section = []
        for rest in lines[i + 1:]:
            if rest.startswith("## "):
                break
            section.append(rest)
        break

titles = []
if section is not None:
    i = 0
    while i < len(section):
        line = section[i]
        i += 1
        if not line.startswith("- **"):
            continue
        text = line[4:]
        # A title can run over lines: join them until its closing **.
        while "**" not in text and i < len(section) and section[i].startswith("  "):
            text += " " + section[i].strip()
            i += 1
        if "**" in text:
            titles.append(re.sub(r"\s+", " ", text[: text.index("**")]).strip())

print("holon-changes 1")
for title in titles:
    print(f"- {title}")
if section is None:
    print(f"release-changes: {path} has no section `## {version}`: the file names no changes", file=sys.stderr)
elif not titles:
    print(f"release-changes: {path}'s section `## {version}` has no entry: the file names no changes", file=sys.stderr)
