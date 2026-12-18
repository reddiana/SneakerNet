"""도구 자동 받기(snk/tools.py)와 Python 동봉(snk/pyruntime.py). 배포처는 로컬 HTTP 서버로 흉내 낸다."""
import functools
import hashlib
import http.server
import io
import os
import platform
import snk
import subprocess
import sys
import tempfile
import threading
import unittest
import zipfile
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import helpers  # noqa: E402
from snk import common, envinfo, pyruntime, tools  # noqa: E402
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


class EnvironmentLogTest(unittest.TestCase):
    """복사한 로그만으로 환경을 알 수 있어야 한다."""

    def run_cli(self, *args):
        done = subprocess.run([*helpers.cli_command(args[0]), *args], capture_output=True,
                              encoding="utf-8", env=dict(os.environ, PYTHONIOENCODING="utf-8"))
        return done.returncode, done.stdout, done.stderr

    def test_versions_at_start_and_again_after_a_failure(self):
        rc, _, log = self.run_cli("collect", "-c", "bad", "-o", "unused")
        self.assertEqual(rc, 1)
        start, _, end = log.partition("---- 실행 환경")
        for part in (start, end):
            for needed in (f"sneakernet {snk.__version__}, 커밋 ", "OS: ", f"Python {platform.python_version()} "):
                self.assertIn(needed, part)
        self.assertIn("명령: sneakernet collect -c bad", end)

    def test_password_is_not_in_the_log(self):
        for secret in (["--password", "S3CRET"], ["--pass=S3CRET"], ["-p", "S3CRET"], ["-pS3CRET"]):
            rc, out, log = self.run_cli("upload", "-d", "no-such-dir", "--url", "http://me:S3CRET@nexus", *secret)
            self.assertEqual(rc, 1, secret)
            self.assertIn("****", log)
            self.assertNotIn("S3CRET", out + log.partition("---- 실행 환경")[2], secret)

    def test_tool_that_cannot_run_is_reported(self):
        envinfo.reset()
        self.addCleanup(envinfo.reset)
        envinfo.tool("mvn", str(Path("no-such-folder") / "mvn.cmd"))
        self.assertIn("mvn: 버전을 확인하지 못했습니다", envinfo.lines()[0])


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

    def test_leaves_out_installer_and_test_files(self):
        # GitHub Actions 의 Python 폴더처럼 설치 프로그램 등이 섞인 폴더
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for name in (*pyruntime._REQUIRED, "python313.dll", "LICENSE.txt", "NEWS.txt", "python3.exe",
                         "python-3.13.17-amd64.exe", "DLLs/_testcapi.pyd", "DLLs/_ssl.pyd",
                         "Lib/ensurepip/__init__.py", "Lib/json/__init__.py"):
                (root / name).parent.mkdir(parents=True, exist_ok=True)
                (root / name).write_text("")
            names = {name for _, name in pyruntime.files(root=root)}
        for kept in ("python/python313.dll", "python/LICENSE.txt", "python/DLLs/_ssl.pyd", "python/Lib/json/__init__.py"):
            self.assertIn(kept, names)
        for left_out in ("python/NEWS.txt", "python/python3.exe", "python/python-3.13.17-amd64.exe",
                         "python/DLLs/_testcapi.pyd", "python/Lib/ensurepip/__init__.py"):
            self.assertNotIn(left_out, names)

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
                self.assertEqual(names.count("sneakernet/snk/build.txt"), 1)
                self.assertEqual("Python is included" in readme, with_python)
                self.assertIn("..\\python\\pythonw.exe", bat)
                self.assertIn("--step 2", bat)


if __name__ == "__main__":
    unittest.main()


@unittest.skipUnless(os.name == "nt", "Windows 인증서 저장소는 Windows 에서만")
class WindowsTrustRetryTest(unittest.TestCase):
    """Java 가 PKIX 오류로 실패하면 Windows 인증서 저장소 옵션을 넣어 다시 실행한다."""

    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(lambda: __import__("shutil").rmtree(self.tmp, ignore_errors=True))
        patcher = mock.patch.object(common, "_use_windows_trust", False)
        patcher.start()
        self.addCleanup(patcher.stop)
        self.calls = self.tmp / "calls.txt"

    def fake(self, failure: str) -> str:
        bat = self.tmp / "fakejava.cmd"
        bat.write_text("@echo off\r\n"
                       f'echo %* >> "{self.calls}"\r\n'
                       'echo %* | findstr /C:"trustStoreType=Windows-ROOT" >nul && exit /b 0\r\n'
                       f"echo {failure}\r\nexit /b 1\r\n", encoding="ascii")
        return str(bat)

    def test_retries_with_windows_trust_on_pkix(self):
        cmd = [self.fake("PKIX path building failed: unable to find valid certification path"), "go"]
        self.assertEqual(common.run_java_cmd(cmd, logfile=self.tmp / "a.log"), 0)
        lines = self.calls.read_text().splitlines()
        self.assertEqual(len(lines), 2)
        self.assertNotIn("Windows-ROOT", lines[0])
        self.assertIn("Windows-ROOT", lines[1])
        # 이후 실행은 처음부터 넣는다
        common.run_java_cmd(cmd, logfile=self.tmp / "b.log")
        self.assertIn("Windows-ROOT", self.calls.read_text().splitlines()[2])

    def test_other_failure_is_not_retried(self):
        cmd = [self.fake("Could not find artifact"), "go"]
        self.assertEqual(common.run_java_cmd(cmd, logfile=self.tmp / "a.log"), 1)
        self.assertEqual(len(self.calls.read_text().splitlines()), 1)


class GradleJavaFallbackTest(unittest.TestCase):
    """Gradle 이 지원하지 않는 새 JDK 면 fallback_java 의 JDK 로 다시 실행한다 (2026-12-14, Gradle 9.1 + JDK 27)."""

    def setUp(self):
        from snk import gradle
        self.gradle = gradle
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.tmp = Path(tmp.name)
        self.good = self.tmp / "jdk-17"
        (self.good / "bin").mkdir(parents=True)
        # JAVA_HOME 이 jdk-17 일 때만 성공하는 가짜 gradle
        self.script = self.tmp / "fake_gradle.py"
        self.script.write_text(
            "import os, sys\n"
            "print('JAVA_HOME=' + os.environ.get('JAVA_HOME', ''))\n"
            "if os.path.basename(os.environ.get('JAVA_HOME', '')) == 'jdk-17': sys.exit(0)\n"
            "print(\"BUG! exception in phase 'semantic analysis' Unsupported class file major version 71\")\n"
            "sys.exit(1)\n", encoding="utf-8")
        self.cmd = [sys.executable, str(self.script)]
        self.calls = 0
        for name, value in (("fallback_java", self.fallback), ("_java_home", None)):
            patcher = mock.patch.object(gradle, name, value)
            patcher.start()
            self.addCleanup(patcher.stop)

    def fallback(self):
        self.calls += 1
        return self.good

    def test_retries_with_fallback_jdk_and_keeps_it(self):
        log = self.tmp / "g.log"
        with mock.patch.dict(os.environ, {"JAVA_HOME": str(self.tmp / "jdk-27")}):
            self.assertEqual(self.gradle.run_gradle_cmd(self.cmd, logfile=log), 0)
            self.assertEqual(self.gradle.run_gradle_cmd(self.cmd, logfile=log), 0)
        self.assertEqual(self.calls, 1)
        text = log.read_text(encoding="utf-8")
        self.assertEqual(text.count("major version 71"), 1)   # 두 번째 실행은 처음부터 jdk-17

    def test_no_fallback_keeps_failure(self):
        log = self.tmp / "g.log"
        with mock.patch.object(self.gradle, "fallback_java", None), \
                mock.patch.dict(os.environ, {"JAVA_HOME": str(self.tmp / "jdk-27")}), \
                self.assertLogs("snk", "WARNING") as logs:
            self.assertEqual(self.gradle.run_gradle_cmd(self.cmd, logfile=log), 1)
        self.assertIn("Java 27", "\n".join(logs.output))

    def test_other_failure_does_not_switch(self):
        log = self.tmp / "g.log"
        script = self.tmp / "fail.py"
        script.write_text("import sys; print('Could not resolve'); sys.exit(1)\n", encoding="utf-8")
        self.assertEqual(self.gradle.run_gradle_cmd([sys.executable, str(script)], logfile=log), 1)
        self.assertEqual(self.calls, 0)
