"""Regression checks for workspace generation: python tools/test_new.py."""
import importlib.util
from pathlib import Path
import shutil
import tempfile
import tomllib
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parent.parent
spec = importlib.util.spec_from_file_location("new_app", ROOT / "tools/new.py")
new_app = importlib.util.module_from_spec(spec)
spec.loader.exec_module(new_app)


class NewApplicationTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(dir=ROOT / "target", prefix="new-test-")
        self.root = Path(self.temporary.name)
        shutil.copytree(ROOT / "hello", self.root / "hello")
        self.manifest = self.root / "Cargo.toml"
        self.original = '[workspace]\nmembers = ["hello"]\nresolver = "3"\n'
        self.manifest.write_text(self.original, encoding="utf-8")

    def tearDown(self):
        self.temporary.cleanup()

    def unchanged(self):
        self.assertEqual(self.manifest.read_text(encoding="utf-8"), self.original)

    def test_copy_and_single_pass_renaming(self):
        (self.root / "hello/target").mkdir()
        (self.root / "hello/target/ignored").write_text("build artifact")
        destination = new_app.create(self.root, "hello_hello")
        code = (destination / "src/main.rs").read_text(encoding="utf-8")
        self.assertIn('"KitHello_hello"', code)
        self.assertIn('"HELLO_HELLO_INSTANCE"', code)
        self.assertEqual(tomllib.loads((destination / "Cargo.toml").read_text())["package"]["name"], "hello_hello")
        self.assertEqual(tomllib.loads(self.manifest.read_text())["workspace"]["members"], ["hello", "hello_hello"])
        self.assertFalse((destination / "target").exists())
        self.assertEqual((destination / "assets/icon.png").read_bytes(), (ROOT / "hello/assets/icon.png").read_bytes())
        self.assertEqual((self.root / "hello/src/main.rs").read_bytes(), (ROOT / "hello/src/main.rs").read_bytes())

    def test_invalid_names_and_existing_tree_are_preserved(self):
        for name in ["", "../escape", "a-b", "Upper", "a b"]:
            with self.assertRaises(ValueError):
                new_app.create(self.root, name)
        (self.root / "existing").mkdir()
        marker = self.root / "existing/keep"
        marker.write_text("keep")
        with self.assertRaises(ValueError):
            new_app.create(self.root, "existing")
        self.assertEqual(marker.read_text(), "keep")
        self.unchanged()

    def test_copy_failure_cleans_only_the_new_tree(self):
        with patch.object(new_app.shutil, "copytree", side_effect=OSError("copy failed")):
            with self.assertRaises(OSError):
                new_app.create(self.root, "failed")
        self.assertFalse((self.root / "failed").exists())
        self.assertTrue((self.root / "hello/src/main.rs").exists())
        self.unchanged()

    def test_manifest_failure_keeps_the_original_manifest(self):
        with patch.object(Path, "replace", side_effect=PermissionError("manifest locked")):
            with self.assertRaises(PermissionError):
                new_app.create(self.root, "failed")
        self.assertFalse((self.root / "failed").exists())
        self.assertFalse(list(self.root.glob(".kit-new-*")))
        self.unchanged()


if __name__ == "__main__":
    unittest.main()
