#!/usr/bin/env python3
"""Write the license texts of everything that is built into Duckify.

Usage: scripts/third-party-notices.py <output.txt>

The list comes from Cargo.lock and the texts from the crates themselves, so a release
always has the notices of exactly what is in it. The file is the same for macOS,
Windows and Linux. Fails if a crate has no license text: then add one to packaging/licenses and
to MISSING below.
"""

import html
import json
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TEXTS = ROOT / "packaging" / "licenses"
TARGETS = [
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
    "x86_64-pc-windows-msvc",
    "aarch64-pc-windows-msvc",
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
]
LICENSE_FILE = re.compile(
    r"(un)?licen[cs]e|copying|copyright|notice|authors|patents|mpl-", re.IGNORECASE
)
SOURCE_CODE = {".rs", ".c", ".h", ".py", ".go", ".pl"}
# Not built into the app.
UNUSED_FOLDERS = {"tests", "test", "test_fonts", "benches", "examples", "fuzz", ".github"}

# Crates published without their license text. It is from their repository; block,
# dispatch and seahash have none there either, so theirs is the standard MIT text with
# the authors from Cargo.toml.
MISSING = {
    r"accesskit(_\w+)?": "accesskit.txt",
    r"block|dispatch": "block-dispatch.txt",
    r"dasp_sample": "dasp.txt",
    r"governor": "governor.txt",
    r"harfrust": "harfrust.txt",
    r"librespot-\w+": "librespot.txt",
    r"lyon_\w+": "lyon.txt",
    r"malloc_buf": "malloc_buf.txt",
    r"objc2(-[\w-]+)?|block2|dispatch2|objc-sys": "objc2.txt",
    r"pathfinder_\w+": "pathfinder.txt",
    r"profiling(-procmacros)?": "profiling.txt",
    r"seahash": "seahash.txt",
    r"spirv": "spirv.txt",
    r"svg_fmt": "svg_fmt.txt",
    r"symphonia(-[\w-]+)?": "symphonia.txt",
    r"taffy": "taffy.txt",
    r"zed-xim-\w+": "xim.txt",
}

INTRO = """\
Duckify: third-party notices

Duckify is free software under the GNU General Public License, version 3. Its text is
in the LICENSE file next to this one. The source code of Duckify, for every version, is
at https://github.com/duckify-dev/duckify

Duckify contains the software listed here, under the licenses that follow the list.
Where a license offers a choice, the texts of all the choices may be included. The
source code of each library is at the address next to it. That is also where to get the
source code of the libraries under the Mozilla Public License 2.0 (MPL-2.0).

Spotify Soloist is not part of this package. Duckify downloads it from Spotify when you
turn it on, and it comes with its own licenses.
"""


def run(*command):
    done = subprocess.run(command, cwd=ROOT, stdout=subprocess.PIPE, check=True)
    return done.stdout.decode("utf-8")


def is_third_party(package):
    """Without a source it is one of Duckify's own, or a changed copy in `vendor`."""
    return package["source"] or (ROOT / "vendor") in Path(package["manifest_path"]).parents


def shipped_crates():
    """What the app is built from on any of the targets, without build tools and tests."""
    crates = {}
    for target in TARGETS:
        data = json.loads(
            run("cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", target)
        )
        packages = {p["id"]: p for p in data["packages"]}
        nodes = {n["id"]: n for n in data["resolve"]["nodes"]}
        todo = [i for i, p in packages.items() if p["name"] == "duckify"]
        seen = set()
        while todo:
            crate = todo.pop()
            if crate in seen:
                continue
            seen.add(crate)
            for dep in nodes[crate]["deps"]:
                if any(kind["kind"] is None for kind in dep["dep_kinds"]):
                    todo.append(dep["pkg"])
        crates.update({i: packages[i] for i in seen if is_third_party(packages[i])})
    return sorted(crates.values(), key=lambda p: (p["name"], p["version"]))


def read(path):
    data = path.read_bytes()
    try:
        return data.decode("utf-8")
    except UnicodeDecodeError:
        return data.decode("latin-1")


def crate_texts(package):
    folder = Path(package["manifest_path"]).parent
    files = [
        f
        for f in sorted(folder.rglob("*"))
        if LICENSE_FILE.match(f.name)
        and f.suffix.lower() not in SOURCE_CODE
        and not UNUSED_FOLDERS & set(f.relative_to(folder).parts[:-1])
        and f.is_file()
    ]
    if package["license_file"]:
        files.append(folder / package["license_file"])
    texts = [read(f) for f in files]
    # Only a list of authors is not a license.
    if not any(not f.name.lower().startswith("authors") for f in files):
        for names, text in MISSING.items():
            if re.fullmatch(names, package["name"]):
                texts.append(read(TEXTS / text))
                break
        else:
            return []
    return texts


def standard_library():
    """The Rust standard library, from the notices that come with the compiler."""
    docs = Path(run("rustc", "--print", "sysroot").strip()) / "share" / "doc" / "rust"
    page = docs / "COPYRIGHT-library.html"
    if not page.is_file():
        sys.exit(f"{page} is missing. Install Rust with rustup (https://rustup.rs).")
    in_tree, crates = read(page).split('<h2 id="out-of-tree-dependencies">')
    in_tree = in_tree.split('<h2 id="in-tree-files">')[1].split("</h2>", 1)[1]

    # Texts of the licenses that the standard library's own files name.
    licenses = [
        read(f) for f in sorted((docs / "licenses").glob("*.txt")) if f.stem in in_tree
    ]
    plain = html.unescape(re.sub(r"<[^>]+>", "", in_tree))
    lines = [" ".join(line.split()) for line in plain.splitlines()]
    copyright = "Copyright notices of the Rust standard library\n\n" + "\n".join(
        line for line in lines if line
    )
    entries = [("Rust standard library", "MIT OR Apache-2.0", "https://github.com/rust-lang/rust", [copyright, *licenses])]

    for part in crates.split("<h3>")[1:]:
        name = html.unescape(part.split("</h3>")[0]).lstrip("📦 ")
        name = re.sub(r"-(\d+\.)", r" \1", name, count=1)
        license = html.unescape(re.search(r"<b>License:</b>(.*?)</p>", part, re.S)[1]).strip()
        url = re.search(r'href="([^"]+)"', part)[1]
        texts = [html.unescape(t) for t in re.findall(r"<pre>(.*?)</pre>", part, re.S)]
        entries.append((f"{name} (in the Rust standard library)", license, url, texts))
    return entries


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    entries = []
    missing = []
    for package in shipped_crates():
        title = f"{package['name']} {package['version']}"
        texts = crate_texts(package)
        if not texts:
            missing.append(title)
        url = f"https://crates.io/crates/{package['name']}/{package['version']}"
        entries.append((title, package["license"] or "see its text below", url, texts))
    if missing:
        sys.exit("No license text for: " + ", ".join(missing) + "\n" + __doc__)
    entries.append(("Lucide icons", "ISC", "https://lucide.dev", [read(TEXTS / "lucide.txt")]))
    entries += standard_library()

    # Many have the same text. Each one is printed once, with everything that uses it.
    groups = {}
    for title, _, _, texts in entries:
        for text in texts:
            _, users = groups.setdefault(" ".join(text.split()), (text, []))
            if title not in users:
                users.append(title)

    line = "=" * 80
    out = [INTRO, line, "Software", line, ""]
    out += [f"{title}\n    {license}\n    {url}" for title, license, url, _ in entries]
    for text, users in groups.values():
        out += ["", line, "License text for: " + ", ".join(users), line, ""]
        out.append("\n".join(row.rstrip() for row in text.strip("\r\n").splitlines()))
    output = Path(sys.argv[1])
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_bytes(("\n".join(out) + "\n").encode("utf-8"))
    print(f"{output}: {len(entries)} components, {len(groups)} license texts")


if __name__ == "__main__":
    main()
