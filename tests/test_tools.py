"""도구 자동 받기(snk/tools.py)와 Python 동봉(snk/pyruntime.py). 배포처는 로컬 HTTP 서버로 흉내 낸다."""
import functools
import hashlib
import http.server
import io
import os
import tempfile
import threading
import unittest
import zipfile
from pathlib import Path
from unittest import mock

from snk import pyruntime, tools
from snk.common import BundlerError


def tool_zip(top: str, program: str) -> bytes:
    data = io.BytesIO()
    with zipfile.ZipFile(data, "w") as z:
        z.writestr(f"{top}/{program}", "fake")
    return data.getvalue()


class _Quiet(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *args):
        pass


class ToolchainTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.tmp = Path(tmp.name)
        self.site = self.tmp / "site"
        self.site.mkdir()
        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0),
                                                 functools.partial(_Quiet, directory=str(self.site)))
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        self.url = f"http://127.0.0.1:{server.server_address[1]}"
        self.cfg = {"tools": {name: {"url": f"{self.url}/{name}"} for name in tools.DEFAULTS}}
        self.publish("maven", "3.9.16")
        self.publish("maven", "3.8.8")

    def publish(self, tool: str, version: str, checksum: str | None = None):
        if tool == "maven":
            path = self.site / "maven" / version / f"apache-maven-{version}-bin.zip"
            data, suffix, algorithm = tool_zip(f"apache-maven-{version}", "bin/mvn.cmd"), ".sha512", "sha512"
        elif tool == "gradle":
            path = self.site / "gradle" / f"gradle-{version}-bin.zip"
            data, suffix, algorithm = tool_zip(f"gradle-{version}", "bin/gradle.bat"), ".sha256", "sha256"
        else:
            path = self.site / "node" / f"v{version}" / f"node-v{version}-win-x64.zip"
            data, suffix, algorithm = tool_zip(f"node-v{version}-win-x64", "npm.cmd"), None, "sha256"
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
        digest = checksum or hashlib.new(algorithm, data).hexdigest()
        if suffix:
            Path(str(path) + suffix).write_text(digest)
        else:
            (path.parent / "SHASUMS256.txt").write_text(f"{digest}  {path.name}\n")

    def chain(self, versions=None, download=True):
        chain = tools.Toolchain(self.cfg, versions, download=download, no_proxy=True, root=self.tmp / "tools")
        chain.download = download   # 이 테스트는 Windows 가 아니어도 돈다
        return chain

    def test_downloads_each_tool_and_reuses_it(self):
        self.publish("gradle", "9.8.0")
        self.publish("node", "26.14.0")
        chain = self.chain()
        for tool, version, program in (("maven", "3.9.16", "bin/mvn.cmd"), ("gradle", "9.8.0", "bin/gradle.bat"),
                                       ("node", "26.14.0", "npm.cmd")):
            home = chain.ensure(tool, version)
            self.assertTrue((home / program).is_file())
        for path in self.site.rglob("*.zip"):
            path.unlink()   # 두 번째에는 받지 않는다
        self.assertTrue(self.chain().ensure("maven", "3.9.16").is_dir())
        self.assertEqual(sorted(p.name for p in (self.tmp / "tools").iterdir()),
                         ["gradle-9.8.0", "maven-3.9.16", "node-26.14.0"])

    def test_checksum_mismatch_installs_nothing(self):
        self.publish("maven", "3.9.9", checksum="0" * 128)
        with self.assertRaisesRegex(BundlerError, "체크섬"):
            self.chain().ensure("maven", "3.9.9")
        self.assertEqual(list((self.tmp / "tools").iterdir()), [])

    def test_unknown_version(self):
        with self.assertRaisesRegex(BundlerError, "자동으로 받지 못했습니다"):
            self.chain().ensure("maven", "1.2.3")

    def test_order_explicit_then_version_then_installed_then_default(self):
        with mock.patch("shutil.which", side_effect=lambda cmd: f"/installed/{cmd}"):
            self.assertEqual(self.chain({"maven": "3.8.8"}).program("mvn", "my-mvn"), "/installed/my-mvn")
            self.assertIn("maven-3.8.8", self.chain({"maven": "3.8.8"}).program("mvn"))
            self.assertEqual(self.chain().program("mvn"), "/installed/mvn")
        with mock.patch("shutil.which", return_value=None):
            self.assertIn("maven-3.9.16", self.chain().program("mvn"))
            self.assertIsNone(self.chain().program("mvn", needed=False))
            with self.assertRaisesRegex(BundlerError, "PATH"):
                self.chain(download=False).program("mvn")

    def test_version_must_look_like_a_version(self):
        for bad in ("../x", "3.9.16/..", "latest"):
            with self.assertRaises(BundlerError):
                self.chain({"maven": bad})
        with self.assertRaises(BundlerError):
            self.chain({"jdk": "17.0.1"})


@unittest.skipIf(pyruntime.problem(), "동봉할 수 있는 Windows Python 이 아니다")
class PythonBundleTest(unittest.TestCase):
    def test_files_to_bundle(self):
        names = [name for _, name in pyruntime.files()]
        for needed in ("python/python.exe", "python/pythonw.exe", "python/Lib/tkinter/__init__.py",
                       "python/DLLs/_tkinter.pyd"):
            self.assertIn(needed, names)
        for unwanted in ("site-packages", "__pycache__", "/test/", "python/Doc/"):
            self.assertFalse([n for n in names if unwanted in n], unwanted)
        with_pip = [name for _, name in pyruntime.files(with_pip=True)]
        packages = {n.split("site-packages/")[1].split("/")[0] for n in with_pip if "site-packages/" in n}
        self.assertTrue(all(p == "pip" or p.startswith("pip-") for p in packages), packages)

    def test_transfer_zip_with_and_without_python(self):
        import sneakernet_gui
        with tempfile.TemporaryDirectory() as tmp:
            bundle = Path(tmp) / "bundle"
            bundle.mkdir()
            (bundle / "_artifacts.csv").write_text("path,size,origin\n")
            for with_python in (True, False):
                dest = Path(tmp) / f"{with_python}.zip"
                sneakernet_gui.write_transfer_zip(bundle, dest, with_python=with_python)
                with zipfile.ZipFile(dest) as z:
                    names = z.namelist()
                    readme = z.read("READ ME FIRST.txt").decode()
                    bat = z.read("Start sneakernet.bat").decode()
                self.assertEqual("python/python.exe" in names, with_python)
                self.assertIn("sneakernet/snk/tools.py", names)
                self.assertEqual("Python is included" in readme, with_python)
                self.assertIn("..\\python\\pythonw.exe", bat)
                self.assertIn("--step 2", bat)


if __name__ == "__main__":
    unittest.main()
