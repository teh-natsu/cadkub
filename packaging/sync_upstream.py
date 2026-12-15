"""Bring CADCraft changes into CadKub's naming after `git merge upstream/main`.

  python3 packaging/sync_upstream.py

1. Renames CADCraft to CadKub in file contents and paths (library crates keep their
   cadcraft-* names), leaving the credits to upstream alone: "based on CADCraft", "CADCraft
   contributors", links to the upstream repository and the like.
   Then runs `cargo fmt --all`, since the shorter name changes line lengths.
2. Lists ArtCraft branding that came in with the merge (Discord, getartcraft.com, logos, the
   upstream company) and exits with status 1 if there is any: remove it by hand, then run again.
3. Notes CADCRAFT_* names it left alone that are not known DXF keys: if one is an environment
   variable, add it to ENV_VARS below and run again.

Safe to run more than once.
"""
import os
import re
import subprocess
import sys

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), ".."))
SKIP_DIRS = {".git", "target", "contributors"}
# Upstream's copyright, our own hand-written notices and the sample drawings are never rewritten
# (paths from the root).
SKIP_FILES = {"LICENSE-MIT", "LICENSE-APACHE", "NOTICE", "README.md", "packaging/sync_upstream.py"}
SKIP_EXTENSIONS = {".dxf", ".dwg"}


def library_crates():
    """Crate folders, plus the planned crates named in xtask's layer table (cadcraft-testkit…)."""
    names = set(os.listdir(os.path.join(ROOT, "crates")))
    layers = os.path.join(ROOT, "xtask", "src", "layers.rs")
    if os.path.isfile(layers):
        names |= set(re.findall(r'\("([a-z0-9-]+)", Class::(?!Exempt)', open(layers, encoding="utf-8").read()))
    return sorted(names, key=len, reverse=True)


LIB_CRATES = library_crates()
LOWER = re.compile(r"cadcraft(?![-_](?:" + "|".join(c.replace("-", "[-_]") for c in LIB_CRATES) + r")\b)")

# Environment variables are CadKub's own: CADCRAFT_X becomes CADKUB_X. Every other CADCRAFT name
# is data shared with CADCraft (the DXF xdata application CADCRAFT, the CADCRAFT_CONSTRAINTS
# dictionary entry, CADCRAFT_* header variables) and stays, so drawings open in both apps.
ENV_VARS = ["BUILD_DATE", "BUILD_SHA", "VERSION", "CONTROL_PORT", "DXF_OUT", "MAINTAINER", "NO_NATIVE_MENU", "REQUIRE_WINRES",
            "CONFIG_DIR", "FONTALT", "FONTFALLBACK", "VSYNC", "WAYLAND", "LOCALE", "SYSTEM_CURSOR",
            "DRAFTING_SHOTS", "LISP_CORPUS", "MEASURE_SHOTS", "ALIAS_SHOTS", "HIGHLIGHT_SHOTS", "SELECTION_SHOTS",
            "CORPUS_DIR", "CORPUS_REPORT", "CORPUS_STRICT", "QUICKCALC_SHOT",
            "OPTIONS_SHOTS", "SHXPATH", "BUILD_CHANNEL", "BUILT_VERSION", "OVERRIDE_VERSION", "TITLEBAR", "X11", "GRAPHICS_FAULT", "TEST_UNSET", "STENCIL", "PROPERTIES_SHOTS", "CAP_HEIGHT", "DIMSTYLE_SHOTS", "BUILD_LABEL"]
# Upper-case spellings of renamed lower-case names, such as test font files (CADCRAFT-BESIDE for
# cadcraft-beside.shx); the LISP test built-in keeps its name.
UPPER_DASHED = re.compile(r"\bCADCRAFT-(?!TEST-PANIC\b)(?=[A-Z])")
UPPER_ENV = re.compile(r"\bCADCRAFT_(?=(?:" + "|".join(ENV_VARS) + r")\b)")
DXF_KEYS = {"CADCRAFT", "CADCRAFT_", "CADCRAFT_CONSTRAINTS", "CADCRAFT_LAYERP", "CADCRAFT_LAYISO", "CADCRAFT_LAYERSTATES", "CADCRAFT_PLOTSTYLES",
            "CADCRAFT_ANNOTATION", "CADCRAFT_HANDSEED", "CADCRAFT_MLEADERSTYLE", "CADCRAFT_DIMASO_MODE", "CADCRAFT_VPORT_CIRCLE_SIDES",
            # Header variable and xdata names (and craft-dxf's own tag-limit variable).
            "CADCRAFT_REVCLOUDMAXARCLEN", "CADCRAFT_UCSNAME", "CADCRAFT_TEST", "CADCRAFT_MAX_DXF_TAGS",
            # Names a LISP test reads with getenv to see an unset variable.
            "CADCRAFTLISPTESTVAR", "CADCRAFT_LISP_NEVER_SET_ANYWHERE"}

# Credits to upstream that must keep the CADCraft name, and the cadcraft prefix shared by the
# library crates.
PROTECTED = [
    "Based on CADCraft",
    "based on CADCraft",
    "CADCraft contributors",
    "CADCraft by the ArtCraft team",
    '"cadcraft-"',
    "`cadcraft-`",
    "cadcraft*",
    "cadcraft_ui*",
    # A test-only LISP built-in, defined in upper case (CADCRAFT-TEST-PANIC), which isn't renamed.
    "cadcraft-test-panic",
    # The marker of plot style table files (.json), shared with CADCraft.
    "cadcraftPlotStyleTable",
    # The DXF tag-limit error and its CADCRAFT_MAX_DXF_TAGS variable come from craft-libs' craft-dxf.
    "CADCraft reads (set CADCRAFT_MAX_DXF_TAGS",
    # Tests that the reserved xdata app and the DIMASO memory key match whatever the case.
    'is_reserved_xdata_app("cadcraft")',
    '"cadcraft_dimaso_mode"',
    # The LISP test sets this variable and reads it back as CADCRAFTLISPTESTVAR (case ignored).
    "CadCraftLispTestVar",
]
REPLACEMENTS = [
    (r"ai\.storyteller\.cadcraft", r"io\.github\.teh_natsu\.cadkub"),  # in regular expressions
    ("ai.storyteller.cadcraft", "io.github.teh_natsu.cadkub"),
    ("CADCRAFT SAMPLE", "CADKUB SAMPLE"),
    ("CADCraft", "CadKub"),
    ("CadCraft", "CadKub"),
    ("Cadcraft", "Cadkub"),
]

BRANDING = re.compile(r"discord|crafting apps by|getartcraft|artcraft[-_](mark|logo)|docs/brand|Learning Machines|storyteller\.ai|ai\.storyteller", re.I)
# docs/roadmap.md and docs/localization-parity.md are upstream's progress records (they mention
# where feedback came from and which menu items were translated).
BRANDING_ALLOWED_FILES = {"NOTICE", "README.md", "ROADMAP.md", "docs/roadmap.md", "docs/localization-parity.md", "LICENSE-MIT", "packaging/sync_upstream.py"}


def rename_text(text, protect=True):
    if protect:
        # A line that names ArtCraft is a credit to upstream ("based on CADCraft by the ArtCraft
        # team", in any language): leave it as it is. A mention of the ArtCraft Launcher (the agent
        # switch) is not a credit: its line is renamed like any other.
        return "".join(
            line if "ArtCraft" in line.replace("ArtCraft Launcher", "") else rename_text(line, protect=None)
            for line in text.splitlines(keepends=True)
        )
    masks = {}
    if protect is None:
        for i, phrase in enumerate(PROTECTED):
            token = f"\0KEEP{i}\0"
            masks[token] = phrase
            text = text.replace(phrase, token)
    text = text.replace("storytold/cadcraft", "teh-natsu/cadkub")
    for old, new in REPLACEMENTS:
        text = text.replace(old, new)
    text = UPPER_ENV.sub("CADKUB_", text)
    text = UPPER_DASHED.sub("CADKUB-", text)
    text = LOWER.sub("cadkub", text)
    for token, phrase in masks.items():
        text = text.replace(token, phrase)
    return text


def git(*args):
    return subprocess.run(["git", *args], cwd=ROOT, capture_output=True, text=True, encoding="utf-8", check=True).stdout


def rebrand():
    edited = []
    for dirpath, dirnames, filenames in os.walk(ROOT):
        dirnames[:] = [d for d in dirnames if d not in SKIP_DIRS]
        for name in filenames:
            path = os.path.join(dirpath, name)
            if os.path.relpath(path, ROOT).replace(os.sep, "/") in SKIP_FILES or os.path.splitext(name)[1].lower() in SKIP_EXTENSIONS:
                continue
            raw = open(path, "rb").read()
            if b"\0" in raw:
                continue
            try:
                text = raw.decode("utf-8")
            except UnicodeDecodeError:
                continue
            new = rename_text(text)
            if new != text:
                open(path, "wb").write(new.encode("utf-8"))
                edited.append(os.path.relpath(path, ROOT).replace(os.sep, "/"))
    moves = {}
    for rel in git("ls-files").split("\n"):
        if not rel or rel.startswith("contributors/") or os.path.splitext(rel)[1].lower() in SKIP_EXTENSIONS:
            continue
        parts = rel.split("/")
        for i in range(len(parts)):
            new = rename_text(parts[i], protect=False)
            if new != parts[i]:
                moves["/".join(parts[: i + 1])] = "/".join(parts[:i] + [new])
    for old in sorted(moves, key=lambda p: p.count("/"), reverse=True):
        target = os.path.join(ROOT, moves[old])
        if os.path.isdir(target) and os.path.isdir(os.path.join(ROOT, old)):
            # The folder already exists under the new name: move the files one by one.
            for f in git("ls-files", old).split("\n"):
                if f:
                    os.makedirs(os.path.dirname(os.path.join(ROOT, moves[old] + f[len(old):])), exist_ok=True)
                    git("mv", f, moves[old] + f[len(old):])
        elif os.path.exists(os.path.join(ROOT, old)):
            git("mv", old, moves[old])
    return edited, moves


def tracked_text():
    for rel in git("ls-files").split("\n"):
        if not rel or rel.startswith("contributors/") or os.path.splitext(rel)[1].lower() in SKIP_EXTENSIONS:
            continue
        try:
            yield rel, open(os.path.join(ROOT, rel), encoding="utf-8").read()
        except (UnicodeDecodeError, OSError):
            continue


# Interface strings that only upstream shows (the ArtCraft Discord item and About links): their
# translations are dropped from the catalogs, so no ArtCraft text ships in CadKub.
DROP_STRINGS = {
    "Join the ArtCraft Discord…",
    "Join us on Discord",
    "One of the Crafting Apps by the ArtCraft team and community.",
}


def drop_upstream_strings():
    dropped = []
    folder = os.path.join(ROOT, "crates", "ui-egui", "src", "i18n")
    if not os.path.isdir(folder):
        return dropped
    for name in sorted(os.listdir(folder)):
        if not name.endswith(".tsv"):
            continue
        path = os.path.join(folder, name)
        raw = open(path, encoding="utf-8", newline="").read()
        lines = raw.split(chr(10))
        kept = [l for l in lines if l.rstrip(chr(13)).split(chr(9))[1:2] not in ([d] for d in DROP_STRINGS)]
        if len(kept) != len(lines):
            open(path, "w", encoding="utf-8", newline="").write(chr(10).join(kept))
            dropped.append(f"{name} ({len(lines) - len(kept)})")
    return dropped


def branding_left():
    found = []
    for rel, text in tracked_text():
        if rel in BRANDING_ALLOWED_FILES:
            continue
        for n, line in enumerate(text.splitlines(), 1):
            if BRANDING.search(line):
                found.append(f"{rel}:{n}: {line.strip()[:140]}")
    return found


def unknown_upper_names():
    found = set()
    for rel, text in tracked_text():
        if rel == "packaging/sync_upstream.py":
            continue
        for name in re.findall(r"\bCADCRAFT\w*", text):
            if name not in DXF_KEYS:
                found.add(f"{name} ({rel})")
    return sorted(found)


def main():
    edited, moves = rebrand()
    dropped = drop_upstream_strings()
    # The new names change line lengths: let rustfmt rewrap (skipped when Rust isn't installed).
    try:
        subprocess.run(["cargo", "fmt", "--all"], cwd=ROOT, check=True)
    except (OSError, subprocess.CalledProcessError) as e:
        print(f"cargo fmt skipped: {e}")
    print(f"renamed text in {len(edited)} files, moved {len(moves)} paths")
    if dropped:
        print("dropped upstream-only strings from: " + ", ".join(dropped))
    for f in edited:
        print(f"  edited  {f}")
    for old, new in moves.items():
        print(f"  moved   {old} -> {new}")
    unknown = unknown_upper_names()
    if unknown:
        print("\nCADCRAFT names left as they are (DXF data stays CADCRAFT; an environment variable goes in ENV_VARS):")
        for name in unknown:
            print(f"  {name}")
    left = branding_left()
    if left:
        print(f"\nArtCraft branding to remove by hand ({len(left)}):")
        for line in left:
            print(f"  {line}")
        sys.exit(1)
    print("no ArtCraft branding left")


if __name__ == "__main__":
    main()
