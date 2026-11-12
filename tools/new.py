"""Copy hello into a new workspace application: python tools/new.py my_clock."""
import argparse
from pathlib import Path
import re
import shutil
import tempfile
import tomllib


def create(root, name):
    root = root.resolve()
    if not re.fullmatch(r"[a-z0-9_]+", name):
        raise ValueError("name must contain only lowercase ASCII letters, digits and underscores")
    destination = root / name
    if destination.exists() or destination.is_symlink():
        raise ValueError(f"already exists: {destination}")
    manifest = root / "Cargo.toml"
    text = manifest.read_text(encoding="utf-8")
    members = tomllib.loads(text)["workspace"]["members"]
    if name in members:
        raise ValueError(f"already a workspace member: {name}")
    match = re.search(r"(?ms)^members\s*=\s*\[.*?\]", text)
    if not match:
        raise ValueError("workspace must have an explicit members array")
    title = name[0].upper() + name[1:]
    replacements = {"KitHello": "Kit" + title, "HELLO": name.upper(), "Hello": title, "hello": name}
    pattern = re.compile("KitHello|HELLO|Hello|hello")
    temporary = None
    destination.mkdir()
    try:
        shutil.copytree(root / "hello", destination, dirs_exist_ok=True, ignore=shutil.ignore_patterns("target"))
        for path in destination.rglob("*"):
            if path.is_file() and path.suffix in {".rs", ".toml", ".html", ".md"}:
                original = path.read_text(encoding="utf-8")
                path.write_text(pattern.sub(lambda m: replacements[m[0]], original), encoding="utf-8")
        updated = text[:match.start()] + "members = [" + ", ".join(f'"{m}"' for m in [*members, name]) + "]" + text[match.end():]
        with tempfile.NamedTemporaryFile(mode="w", encoding="utf-8", newline="\n", dir=root,
                                         prefix=".kit-new-", suffix=".toml", delete=False) as output:
            temporary = Path(output.name)
            output.write(updated)
        temporary.replace(manifest)
    except Exception:
        # Only remove the new direct child, never a caller-supplied or existing tree.
        if destination.exists() and destination.resolve().parent == root:
            shutil.rmtree(destination)
        raise
    finally:
        if temporary is not None:
            temporary.unlink(missing_ok=True)
    return destination


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("name")
    args = parser.parse_args()
    try:
        create(Path(__file__).resolve().parent.parent, args.name)
    except (OSError, ValueError, KeyError) as error:
        parser.error(str(error))
    print(f"Created {args.name}")
    print(f"cargo build --release -p {args.name}")
    print(f"python tools/verify/smoke.py target/release/{args.name}.exe --instance-env {args.name.upper()}_INSTANCE")


if __name__ == "__main__":
    main()
