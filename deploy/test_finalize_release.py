import importlib.util
import json
from pathlib import Path
import tempfile
import unittest

spec = importlib.util.spec_from_file_location("calc_finalize_release", Path(__file__).with_name("finalize-release.py"))
finalizer = importlib.util.module_from_spec(spec)
spec.loader.exec_module(finalizer)


class ReleaseManifestTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.release = Path(self.temporary.name) / "release"
        for name in finalizer.REQUIRED_FILES:
            self.write(name, b"fixture")
        for name in ("bin/calc", "bin/calc-api", "bin/calc-preflight"):
            self.write(name, b"\x7fELFfixture")
            (self.release / name).chmod(0o700)
        self.write("runner/lib/index.txt", b"dependency")

    def tearDown(self):
        self.temporary.cleanup()

    def write(self, name, data):
        path = self.release / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)

    def test_complete_inventory_and_service_readable_permissions(self):
        (self.release / "runner").chmod(0o700)
        (self.release / "build.txt").chmod(0o600)
        (self.release / "runner/alias").symlink_to("lib")
        result = finalizer.finalize(self.release)
        for name in ("deploy/calc-api.service", "runner/lib/index.txt", "build.txt"):
            self.assertEqual(result["files"][name], finalizer.digest(self.release / name))
        self.assertEqual(result["symlinks"], {"runner/alias": "lib"})
        self.assertNotIn("SHA256SUMS", result["files"])
        self.assertNotIn("release-manifest.json", result["files"])
        self.assertEqual((self.release / "runner").stat().st_mode & 0o777, 0o755)
        self.assertEqual((self.release / "build.txt").stat().st_mode & 0o777, 0o644)
        self.assertEqual((self.release / "bin/calc-api").stat().st_mode & 0o777, 0o755)
        self.assertEqual(json.loads((self.release / "release-manifest.json").read_text()), result)
        self.assertIn("  runner/lib/index.txt\n", (self.release / "SHA256SUMS").read_text())

    def test_refuses_incomplete_staging(self):
        (self.release / "bin/calc-preflight").unlink()
        with self.assertRaisesRegex(ValueError, "Missing regular release file"):
            finalizer.finalize(self.release)

    def test_refuses_hidden_environment(self):
        self.write("deploy/.env.production", b"secret-value-not-for-output")
        with self.assertRaisesRegex(ValueError, "Environment file") as failure:
            finalizer.finalize(self.release)
        self.assertNotIn("secret-value-not-for-output", str(failure.exception))

    def test_refuses_absolute_escaping_and_broken_links(self):
        link = self.release / "runner/unsafe"
        for target in ("/tmp", "../../..", "missing"):
            with self.subTest(target=target):
                link.symlink_to(target)
                with self.assertRaises((ValueError, FileNotFoundError)):
                    finalizer.finalize(self.release)
                link.unlink()

if __name__ == "__main__":
    unittest.main()
