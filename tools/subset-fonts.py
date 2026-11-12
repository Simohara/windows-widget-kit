"""Cuts embedded fonts down to the characters an application's interface shows.

Run it again after changing any interface text:

    python tools/subset-fonts.py <app>  (needs fonttools)

It reads the full fonts in design/fonts and the application's fonts.toml, and writes to app/assets.
With fonts.toml sources, the character list is the string table's three columns and all holiday
names, plus printable ASCII. Other applications retain the source-code scan.
Applications using only system fonts need no fonts.toml.

- MiSans (one variable font, its weight axis cut to fonts.toml's `weights`, which costs far less than a
  file per weight): all of them except the number characters below. It must not hold those: text set
  in MiSans gets them from JetBrains Mono through font fallback.
- JetBrains Mono NL (Regular, Medium): printable ASCII and whatever else of the list it has.

The test `embedded_fonts_hold_every_character_of_the_interface_text` (niuma/src/renderer_tests.rs, run by
tools/check.sh) fails when a subset is stale.
"""
import argparse
import json
import pathlib
import re
import sys
import tomllib

from fontTools import subset
from fontTools.otlLib.builder import buildStatTable
from fontTools.ttLib import TTFont, newTable
from fontTools.ttLib.tables._f_v_a_r import NamedInstance
from fontTools.varLib import instancer

ROOT = pathlib.Path(__file__).resolve().parent.parent
SOURCE = ROOT / "design/fonts"


def interface_chars(app, sources=()):
    """Same rule as `interface_chars` in niuma/src/renderer_tests.rs."""
    chars = set(map(chr, range(0x20, 0x7F)))
    if sources:
        for source in sources:
            path = app / source
            code = path.read_text(encoding="utf-8")
            if path.suffix == ".json":
                for day in json.loads(code)["days"]:
                    chars.update(day["name"])
            else:
                table = code.split("const STRINGS:", 1)[1].split("#[cfg(test)]", 1)[0]
                for literal in re.findall(r'"(?:\\.|[^"\\])*"', table):
                    chars.update(json.loads(literal))
        return chars
    for path in sorted((app / "src").rglob("*.rs")):
        code = path.read_text(encoding="utf-8").split("#[cfg(test)]\nmod ")[0]
        for line in code.splitlines():
            chars.update(c for c in line.split("//")[0] if ord(c) > 0x7F)
    return chars


def reweigh(font, weights):
    """Cuts a variable font's weight axis to `weights` and renumbers it. `weights` maps each weight the
    program asks for to the font's own axis value (MiSans calls its Regular 330, not 400). DirectWrite
    takes the axis value as the weight, and finds a named instance at each asked weight afterwards."""
    asked = sorted(weights)
    own = [weights[weight] for weight in asked]
    names = {instance.coordinates["wght"]: instance.subfamilyNameID for instance in font["fvar"].instances}
    # The lightest weight becomes the default master; the others stay as deltas from it.
    instancer.instantiateVariableFont(font, {"wght": (own[0], own[0], own[-1])}, inplace=True)
    axis = font["fvar"].axes[0]
    axis.minValue = axis.defaultValue = asked[0]
    axis.maxValue = asked[-1]
    # avar bends the renumbered axis so that a middle weight still lands on its own place between the ends.
    font["avar"] = newTable("avar")
    font["avar"].segments = {
        "wght": {-1.0: -1.0} | {(a - asked[0]) / (asked[-1] - asked[0]): (o - own[0]) / (own[-1] - own[0]) for a, o in zip(asked, own)}
    }
    font["fvar"].instances = []
    for a, o in zip(asked, own):
        instance = NamedInstance()
        instance.coordinates, instance.subfamilyNameID = {"wght": a}, names[o]
        font["fvar"].instances.append(instance)
    font["OS/2"].usWeightClass = asked[0]
    styles = [dict(value=a, name=font["name"].getDebugName(names[o]), flags=0x2 if a == asked[0] else 0) for a, o in zip(asked, own)]
    buildStatTable(font, [dict(tag="wght", name="Weight", values=styles)])
    # The family is "MiSans", as the separate weight files called it.
    for record in font["name"].names:
        if record.nameID in (1, 4, 6, 16):
            record.string = record.toUnicode().replace(" VF", "").replace("VF", "")


def cut(name, keep, out, weights=None):
    """Writes the subset of `name` holding `keep`; returns the characters the font does not have.
    A variable font keeps only the `weights` range (lightest, heaviest) of its weight axis."""
    font = TTFont(SOURCE / name, recalcTimestamp=False)  # the same bytes on every run
    have = set(map(chr, font.getBestCmap()))
    options = subset.Options()
    options.name_IDs = ["*"]  # DirectWrite groups the weights into one family by these
    options.name_languages = [0x409]
    options.layout_features = ["*"]
    options.notdef_outline = True
    subsetter = subset.Subsetter(options)
    subsetter.populate(unicodes=sorted(ord(c) for c in keep & have))
    subsetter.subset(font)
    if weights:
        reweigh(font, weights)
    font.save(out / name)
    print(f"{name}: {len(keep & have)} characters, {(out / name).stat().st_size} bytes")
    return keep - have


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("app", type=pathlib.Path)
    app = parser.parse_args().app.resolve()
    if not (app / "src").is_dir():
        parser.error(f"application source directory does not exist: {app / 'src'}")
    if not (app / "fonts.toml").is_file():
        print(f"{app.name}: no fonts.toml; nothing to subset")
        return 0
    with (app / "fonts.toml").open("rb") as source:
        fonts = tomllib.load(source)
    chars = interface_chars(app, fonts.get("sources", []))
    fallback = set(fonts.get("fallback_chars", ""))
    out = app / "assets"
    out.mkdir(exist_ok=True)
    missing = set()
    for name in fonts.get("text", []):
        missing |= cut(name, chars - fallback, out, {int(asked): own for asked, own in fonts.get("weights", {}).items()})
    for name in fonts.get("fallback", []):
        missing |= cut(name, chars, out) & (fallback | set(map(chr, range(0x20, 0x7F))))
    if missing:
        print("not in the fonts, would fall back silently:", " ".join(sorted(missing)))
        return 1
    # Record actual coverage, not the requested list: every text weight and its numeric fallback.
    def common(names):
        coverage = []
        for name in names:
            with TTFont(out / name) as font:
                coverage.append(set(map(chr, font.getBestCmap())))
        return set.intersection(*coverage) if coverage else set()

    coverage = common(fonts.get("text", [])) | (fallback & common(fonts.get("fallback", [])))
    (out / "interface-chars.txt").write_text("".join(sorted(coverage)), encoding="utf-8")
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, ValueError) as error:
        print(f"font subset failed: {error}", file=sys.stderr)
        sys.exit(1)
