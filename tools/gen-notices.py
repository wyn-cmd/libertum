#!/usr/bin/env python3
# Writes the licence texts shown in Settings > About (crates/libertum-app/assets/notices/).
#
# Run from the repository root after any change to Cargo.lock
#
#     python3 tools/gen-notices.py
#
# The list of libraries comes from `cargo metadata` and the licence texts are copied from the
# repository (LICENSE, the bundled dictionaries and icons) and from the MPL-2.0 crate sources in
# the cargo registry. A test in crates/libertum-app (about.rs) fails when Cargo.lock has a library
# this list does not name, which is the reminder to run this again.
import collections
import json
import pathlib
import re
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
OUT = ROOT / "crates/libertum-app/assets/notices"
ASSETS = ROOT / "crates/libertum-app/assets"

meta = json.loads(
    subprocess.run(
        ["cargo", "metadata", "--format-version", "1", "--locked"],
        cwd=ROOT, check=True, capture_output=True, text=True,
    ).stdout
)
workspace = set(meta["workspace_members"])
packages = [p for p in meta["packages"] if p["id"] not in workspace]


def write(name, text):
    OUT.mkdir(parents=True, exist_ok=True)
    (OUT / name).write_text(text.rstrip() + "\n", encoding="utf-8")


def licence_of(package):
    return (package.get("license") or "see the crate").replace("/", " OR ")


# 1. Libertum itself.
write("libertum.txt", (ROOT / "LICENSE").read_text(encoding="utf-8"))

# 2. The full list of libraries.
rows = sorted({(p["name"], p["version"], licence_of(p)) for p in packages})
lines = [
    "Libraries Libertum is built from (%d)." % len(rows),
    "",
    "Where a library offers a choice (for example MIT OR Apache-2.0), Libertum uses it under the",
    "permissive option. The list includes libraries used only to build or test Libertum.",
    "",
]
lines += ["%s %s - %s" % row for row in rows]
write("libraries.txt", "\n".join(lines))

# 3. The Mozilla Public Licence 2.0 text, from a crate that carries it.
mpl_packages = sorted((p for p in packages if p.get("license") == "MPL-2.0"), key=lambda p: p["name"])
spellbook = next(p for p in mpl_packages if p["name"] == "spellbook")
mpl_text = (pathlib.Path(spellbook["manifest_path"]).parent / "LICENSE").read_text(encoding="utf-8")
if "Mozilla Public License Version 2.0" not in mpl_text:
    sys.exit("the spellbook LICENSE file is not the MPL-2.0 text")
mpl_list = sorted({(p["name"], p["version"], p.get("repository") or "") for p in mpl_packages})
write(
    "mpl-2.0.txt",
    "These libraries are under the Mozilla Public License 2.0. Libertum uses them unmodified.\n"
    "Their source code is available from the addresses below, and the licence text follows.\n\n"
    + "\n".join("%s %s  %s" % row for row in mpl_list)
    + "\n\n"
    + mpl_text,
)

# 3b. Bundled dictionaries, with the notice each one comes with.
parts = [
    "The spelling dictionaries built into Libertum, each with the notice it comes with.\n"
    "The Ukrainian dictionary is under the Mozilla Public License 1.1, whose text is in its notice.\n"
]
for code, name in (("en_GB", "English (British)"), ("en_US", "English (American)"),
                   ("ru_RU", "Russian"), ("uk_UA", "Ukrainian")):
    notice = (ASSETS / ("dictionaries/LICENSE_%s.txt" % code)).read_text(encoding="utf-8")
    parts.append("=" * 72 + "\n%s (%s)\n" % (name, code) + "=" * 72 + "\n" + notice)
write("dictionaries.txt", "\n".join(parts))

# 4. Counts by licence, the data and icons that carry their own notice, and the rest.
counts = collections.Counter(licence_of(p) for p in packages)
summary = "\n".join("%4d  %s" % (n, name) for name, n in counts.most_common())
icons = (ASSETS / "icons/LICENSE").read_text(encoding="utf-8").strip()
write(
    "third-party.txt",
    """Libertum is free software under the MIT licence (see Libertum). It is built from %d open-source
libraries, all of them under licences that allow this, listed in full under All libraries.

Where a library offers a choice of licence (for example MIT OR Apache-2.0), Libertum uses it under
the permissive option.

Libraries by licence
%s

Mozilla Public License 2.0
%d of these libraries (the spelling engine and the audio decoders among them) are under the MPL-2.0.
Libertum uses them unmodified. Their source and the licence text are under Mozilla Public License.

Spelling dictionaries
English (British and American), Russian and Ukrainian dictionaries are built in, each under its own
licence. Their notices are under Dictionaries.

Hyphenation patterns
English (US): Copyright (C) 1990, 2004, 2005 Gerard D.C. Kuiken. Copying and distribution of the
patterns, with or without modification, are permitted in any medium without royalty provided the
copyright notice and this notice are preserved.

Ukrainian: Copyright (C) 1998-2001 Maksym Polyakov. Used under the MIT licence.

QR codes
qrcodegen, Copyright (c) Project Nayuki, MIT licence. https://www.nayuki.io/page/qr-code-generator-library

Word boundaries for Chinese and Japanese
ICU4X data and code, under the Unicode-3.0 licence. Copyright (c) Unicode, Inc.

Icons
%s
"""
    % (len(rows), summary, len(mpl_packages), icons),
)
print("wrote", OUT, "-", len(rows), "libraries,", len(mpl_packages), "under the MPL-2.0")
