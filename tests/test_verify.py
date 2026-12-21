"""verify 명령의 CLI 테스트 (Rust 판의 기준, ADR 0002).

mvn / gradle 은 가짜(FAKE_TOOL)라 빠르고, Maven / Gradle 이 설치돼 있지 않아도 된다. 실제 Gradle 로 하는 verify 는
test_pipeline 에 있다. snk 를 import 하지 않는다 (Python 판을 지운 뒤에도 남는다).

가짜 도구는 받은 인자, 설정 파일, 환경 변수를 tool.jsonl 에 한 줄씩 적고, FAKE_* 환경 변수대로 실패한다.
"""
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
import xml.etree.ElementTree as ET
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import helpers  # noqa: E402
from helpers import FakeServer  # noqa: E402

FAKE_TOOL = r'''
import json, os, sys
from pathlib import Path

name, args = sys.argv[1], sys.argv[2:]
if args in (["-version"], ["--version"]):
    print("Apache Maven 9.9.9 (fake)" if name == "mvn" else "\nGradle 9.9.9-fake\n")
    sys.exit(0)

def text(path):
    return Path(path).read_text(encoding="utf-8")

rec = {"tool": name, "args": args, "java_home": os.environ.get("JAVA_HOME", ""),
       "nexus": {k: v for k, v in os.environ.items() if k.startswith("BUNDLER_NEXUS_")}}
if name == "mvn":
    proj = Path(args[args.index("-f") + 1]).parent
    rec["settings"] = text(args[args.index("-s") + 1])
    rec["global_settings"] = text(args[args.index("-gs") + 1])
else:
    proj = Path(args[args.index("-p") + 1])
    rec["inits"] = [text(args[i + 1]) for i, a in enumerate(args) if a == "-I"]
rec["project"] = proj.name
rec["files"] = sorted(p.relative_to(proj).as_posix() for p in proj.rglob("*") if p.is_file())
log = Path(os.environ["FAKE_TOOL_LOG"])
first = not log.exists()
with open(log, "a", encoding="utf-8") as f:
    f.write(json.dumps(rec) + "\n")

trusted = "-Djavax.net.ssl.trustStoreType=Windows-ROOT" in args
if os.environ.get("FAKE_PKIX") and not trusted:
    print("PKIX path building failed: unable to find valid certification path")
    sys.exit(1)
if os.environ.get("FAKE_NEW_JAVA"):
    print("Unsupported class file major version 71")
    sys.exit(1)
fail = os.environ.get("FAKE_FAIL", "")          # 이 글자가 인자에 있으면 실패
if fail and any(fail in a for a in args):
    for i in range(1, 31):
        print(f"line {i:02d} 실패")
    sys.exit(7)
if name == "gradle" and os.environ.get("FAKE_UNRESOLVED"):
    out = Path(next(a.split("=", 1)[1] for a in args if a.startswith("-Dbundler.out=")))
    lines = [f"com.example:lib{i:02d}:1.0 (::runtimeClasspath) : 없음" for i in range(int(os.environ["FAKE_UNRESOLVED"]))]
    (out / "gradle-unresolved.txt").write_text("\n".join(lines) + "\n", encoding="utf-8")
'''


class Base(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="nbt vf-"))   # 경로에 빈칸이 있어도 되어야 한다
        self.addCleanup(shutil.rmtree, self.tmp, ignore_errors=True)
        self.log = self.tmp / "tool.jsonl"
        self.work = self.tmp / "work"
        self.samples = self.tmp / "samples"
        (self.tmp / "bin").mkdir()
        script = self.tmp / "bin" / "fake_tool.py"
        script.write_text(FAKE_TOOL, encoding="utf-8")
        self.cmds = {}
        for name in ("mvn", "gradle"):
            if os.name == "nt":
                path = self.tmp / "bin" / f"{name}.cmd"
                path.write_text(f'@"{sys.executable}" "%~dp0fake_tool.py" {name} %*\r\n')
            else:
                path = self.tmp / "bin" / name
                path.write_text(f'#!/bin/sh\nexec "{sys.executable}" "{script}" {name} "$@"\n')
                path.chmod(0o755)
            self.cmds[name] = path

    def write(self, rel: str, text: str = "x") -> Path:
        path = self.samples / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
        return path

    def verify(self, *extra, url="http://127.0.0.1:1", samples=None, env=None, cmds=True, work=True) -> tuple[int, str]:
        # 늘 따로 띄운다 (Python 판은 한 번 정한 인증서 설정을 프로세스 안에 기억한다)
        args = ["verify", "--url", url, "--repo", "maven-hosted", "--samples", *(samples or [self.samples])]
        if work:
            args += ["--work-dir", self.work]
        if cmds:
            args += ["--mvn-cmd", self.cmds["mvn"], "--gradle-cmd", self.cmds["gradle"]]
        full = {**os.environ, "PYTHONIOENCODING": "utf-8", "PYTHONUTF8": "1", "FAKE_TOOL_LOG": str(self.log), **(env or {})}
        done = subprocess.run([*helpers.cli_command("verify"), *map(str, args), *map(str, extra)], env=full, timeout=100,
                              stdin=subprocess.DEVNULL, capture_output=True, encoding="utf-8", errors="replace")
        return done.returncode, done.stdout + done.stderr

    def calls(self) -> list[dict]:
        return [json.loads(line) for line in self.log.read_text(encoding="utf-8").splitlines()] if self.log.exists() else []


class Samples(Base):
    def test_folder_of_projects(self):
        self.write("b-gradle/build.gradle", "// g")
        self.write("b-gradle/src/Main.java")
        self.write("b-gradle/build/old.txt")          # 빌드 결과와 캐시는 복사하지 않는다
        self.write("b-gradle/sub/.gradle/x.bin")
        self.write("a-maven/pom.xml", "<project/>")
        self.write("a-maven/target/old.jar")
        self.write("c-both/pom.xml", "<project/>")
        self.write("c-both/build.gradle.kts", "// k")
        self.write("notes/readme.txt")                # 프로젝트가 아니다
        rc, text = self.verify()
        self.assertEqual(rc, 0, text)
        self.assertEqual([(c["tool"], c["project"]) for c in self.calls()],
                         [("mvn", "00-a-maven"), ("gradle", "01-b-gradle"), ("mvn", "02-c-both"), ("gradle", "02-c-both")])
        self.assertEqual(self.calls()[0]["files"], ["pom.xml"])
        self.assertEqual(self.calls()[1]["files"], ["build.gradle", "src/Main.java"])
        self.assertTrue((self.samples / "b-gradle/build/old.txt").exists())
        for line in ("검증 Maven: 00-a-maven", "검증 Gradle: 01-b-gradle",
                     "검증 대상 Nexus: http://127.0.0.1:1/repository/maven-hosted/",
                     "  [OK] 00-a-maven (maven)", "  [OK] 02-c-both (gradle)", "결과: 4/4 성공"):
            self.assertIn(line, text)
        self.assertIn("mvn: Apache Maven 9.9.9 (fake) (", text)
        self.assertIn("gradle: Gradle 9.9.9-fake (", text)

    def test_single_files_and_one_project(self):
        files = [self.write("lib-1.0.pom", "<project/>"), self.write("app.gradle", "// g"), self.write("app.gradle.kts", "// k")]
        self.write("proj/pom.xml", "<project/>")
        rc, text = self.verify(samples=[*files, self.samples / "proj"])
        self.assertEqual(rc, 0, text)
        self.assertEqual([(c["tool"], c["project"], c["files"]) for c in self.calls()], [
            ("mvn", "00-lib-1.0", ["pom.xml"]),
            ("gradle", "01-app", ["build.gradle", "settings.gradle"]),
            ("gradle", "02-app.gradle", ["build.gradle.kts", "settings.gradle"]),
            ("mvn", "03-proj", ["pom.xml"])])

    def test_nothing_to_check(self):
        self.write("notes/readme.txt")
        rc, text = self.verify()
        self.assertEqual(rc, 1, text)
        self.assertIn("오류: 샘플을 찾을 수 없습니다 (pom.xml 또는 build.gradle 이 있는 디렉토리/파일이어야 함): ", text)
        self.assertIn("---- 실행 환경", text)
        rc, text = self.verify(samples=[self.tmp / "no-such"])
        self.assertEqual(rc, 1, text)
        self.assertIn("오류: 샘플을 찾을 수 없습니다", text)
        self.write("p/pom.xml", "<project/>")
        rc, text = self.verify("--tools", "gradle")
        self.assertEqual(rc, 1, text)
        self.assertIn("오류: 검증할 대상이 없습니다 (선택한 도구에 맞는 샘플이 없음).", text)
        self.assertEqual(self.calls(), [])


class Tools(Base):
    def test_missing_tool(self):
        self.write("p/pom.xml", "<project/>")
        rc, text = self.verify("--mvn-cmd", self.tmp / "none" / "mvn.cmd")
        self.assertEqual(rc, 1, text)
        self.assertIn(f"오류: 실행 파일 '{self.tmp / 'none' / 'mvn.cmd'}' 을(를) PATH 에서 찾을 수 없습니다. "
                      "설치하거나 --mvn-cmd 로 경로를 지정하세요.", text)

    def test_tool_from_path_and_only_the_chosen_one(self):
        self.write("p/pom.xml", "<project/>")
        self.write("p/build.gradle")
        (self.cmds["gradle"]).unlink()                 # 고르지 않은 도구는 없어도 된다
        if os.name == "nt":
            (self.tmp / "bin" / "mvn").write_text("#!/bin/sh\n")   # 실제 Maven 처럼 확장자 없는 셸 스크립트도 있다
        rc, text = self.verify("--tools", "maven", cmds=False,
                               env={"PATH": str(self.tmp / "bin") + os.pathsep + os.environ["PATH"]})
        self.assertEqual(rc, 0, text)
        self.assertEqual([c["tool"] for c in self.calls()], ["mvn"])
        self.assertIn("결과: 1/1 성공", text)


class Maven(Base):
    def setUp(self):
        super().setUp()
        self.write("p/pom.xml", "<project/>")

    def test_command_settings_and_login(self):
        with FakeServer(self.tmp / "nx", nexus_repo="maven-hosted", auth=("a&b", "p<w")) as nexus:
            rc, text = self.verify("--tools", "maven", "--user", "a&b", "--password", "p<w", url=nexus.url + "/")
        self.assertEqual(rc, 0, text)
        self.assertIn("Nexus: 상태 확인 HTTP 200", text)
        call, = self.calls()
        args = call["args"]
        self.assertEqual(args[-1], "org.apache.maven.plugins:maven-dependency-plugin:3.8.1:go-offline")
        self.assertTrue({"-B", "-ntp"} <= set(args), args)
        self.assertIn(f"-Dmaven.repo.local={self.work / 'verify-m2-00-p'}", args)
        self.assertNotIn("p<w", " ".join(args))
        root = ET.fromstring(call["settings"].encode())
        self.assertEqual(root.findtext("mirrors/mirror/mirrorOf"), "*")
        self.assertEqual(root.findtext("mirrors/mirror/url"), nexus.url + "/repository/maven-hosted/")
        self.assertEqual(root.findtext("mirrors/mirror/id"), root.findtext("servers/server/id"))
        self.assertEqual((root.findtext("servers/server/username"), root.findtext("servers/server/password")), ("a&b", "p<w"))
        self.assertEqual(len(ET.fromstring(call["global_settings"].encode())), 0)   # PC 의 전역 설정을 쓰지 않는다
        self.assertNotIn("p<w", text)

    def test_password_from_environment_and_no_login(self):
        self.verify("--tools", "maven", "--user", "me", env={"NEXUS_PASSWORD": "pw"})
        shutil.rmtree(self.work)
        self.verify("--tools", "maven")
        with_login, without = (ET.fromstring(c["settings"].encode()) for c in self.calls())
        self.assertEqual(with_login.findtext("servers/server/password"), "pw")
        self.assertIsNone(without.find("servers"))

    def test_old_local_repository_is_emptied(self):
        old = self.work / "verify-m2-00-p" / "old.jar"
        old.parent.mkdir(parents=True)
        old.write_text("x")
        self.assertEqual(self.verify("--tools", "maven")[0], 0)
        self.assertFalse(old.exists())

    def test_failure_shows_the_end_of_the_log(self):
        self.write("q/build.gradle")
        rc, text = self.verify(env={"FAKE_FAIL": ":go-offline"})
        self.assertEqual(rc, 1, text)
        log = self.work / "logs" / "verify-maven-00-p.log"
        self.assertIn(f"  [실패] 00-p (maven)\n    의존성/플러그인 해석 실패 (로그: {log})\n    line 16 실패\n", text)
        self.assertIn("    line 30 실패\n  [OK] 01-q (gradle)\n", text)
        self.assertNotIn("line 15", text)
        self.assertIn("결과: 1/2 성공", text)
        self.assertIn("---- 실행 환경", text)
        self.assertTrue(log.read_text(encoding="utf-8").startswith("$ "))

    def test_offline_build(self):
        rc, text = self.verify("--tools", "maven", "--offline-build")
        self.assertEqual(rc, 0, text)
        self.assertEqual(self.calls()[1]["args"][-3:], ["-o", "package", "-DskipTests"])
        rc, text = self.verify("--tools", "maven", "--offline-build", env={"FAKE_FAIL": "package"}, samples=[self.samples / "p"],
                               work=False)
        self.assertEqual(rc, 1, text)
        self.assertIn("오프라인 빌드 실패 (로그: ", text)

    @unittest.skipUnless(os.name == "nt", "Windows 인증서 저장소")
    def test_certificate_error_is_retried_with_the_windows_store(self):
        self.write("q/pom.xml", "<project/>")
        rc, text = self.verify("--tools", "maven", env={"FAKE_PKIX": "1"})
        self.assertEqual(rc, 0, text)
        self.assertIn("Windows 인증서 저장소를 쓰도록 해서 다시 실행합니다.", text)
        trusted = ["-Djavax.net.ssl.trustStoreType=Windows-ROOT" in c["args"] for c in self.calls()]
        self.assertEqual(trusted, [False, True, True])     # 두 번째 프로젝트는 처음부터 넣는다


class Gradle(Base):
    def setUp(self):
        super().setUp()
        self.write("p/build.gradle", "// g")

    def test_command_and_login(self):
        rc, text = self.verify("--tools", "gradle", "--user", "me", "--password", "비밀 1")
        self.assertEqual(rc, 0, text)
        call, = self.calls()
        args = call["args"]
        self.assertEqual(args[-1], "bundlerResolveAll")
        for arg in ("--no-daemon", "--continue", "--console=plain",
                    f"-Dbundler.out={self.work / 'gradle-out' / 'verify-00-p'}",
                    "-Dbundler.repo.0=http://127.0.0.1:1/repository/maven-hosted/",
                    f"-Dmaven.repo.local={self.work / 'verify-gradle-m2-00-p'}"):
            self.assertIn(arg, args)
        self.assertEqual(args[args.index("--gradle-user-home") + 1], str(self.work / "verify-gradle-home-00-p"))
        self.assertEqual(call["nexus"], {"BUNDLER_NEXUS_URL": "http://127.0.0.1:1/repository/maven-hosted/",
                                         "BUNDLER_NEXUS_USER": "me", "BUNDLER_NEXUS_PASSWORD": "비밀 1"})
        self.assertEqual(len(call["inits"]), 2)
        self.assertIn("bundlerResolveAll", call["inits"][0])
        self.assertIn("BUNDLER_NEXUS_URL", call["inits"][1])

    def test_failures(self):
        rc, text = self.verify("--tools", "gradle", env={"FAKE_FAIL": "bundlerResolveAll"})
        self.assertEqual(rc, 1, text)
        self.assertIn("Gradle 실행 실패 (로그: ", text)
        self.assertIn("    line 30 실패", text)
        shutil.rmtree(self.work)
        rc, text = self.verify("--tools", "gradle", env={"FAKE_UNRESOLVED": "25"})
        self.assertEqual(rc, 1, text)
        self.assertIn("    해석하지 못한 의존성:\n      com.example:lib00:1.0 (::runtimeClasspath) : 없음\n", text)
        self.assertIn("lib19", text)
        self.assertNotIn("lib20", text)                    # 앞의 20개만

    def test_java_too_new_for_gradle(self):
        rc, text = self.verify("--tools", "gradle", env={"FAKE_NEW_JAVA": "1"})
        self.assertEqual(rc, 1, text)
        self.assertIn("이 Gradle 은 지금 JDK(Java 27)를 지원하지 않습니다. 더 새 Gradle 을 쓰거나 JDK 17 을 지정하세요.", text)
        self.assertEqual(len(self.calls()), 1)


class WorkFolder(Base):
    def test_temporary_folder_is_removed(self):
        self.write("p/pom.xml", "<project/>")
        temp = self.tmp / "temp"
        temp.mkdir()
        env = {"TEMP": str(temp), "TMP": str(temp), "TMPDIR": str(temp)}
        rc, text = self.verify("--tools", "maven", work=False, env=env)
        self.assertEqual(rc, 0, text)
        self.assertEqual(list(temp.iterdir()), [])         # settings.xml 에 비밀번호가 들어 있어 남기면 안 된다


@unittest.skipUnless(helpers._uses_exe(["verify"]), "Rust 판에서 고친 것 (Python 판은 오류로 죽거나 입력을 기다리며 멈춘다)")
class RustOnly(Base):
    def test_same_work_folder_twice(self):
        self.write("p/pom.xml", "<project/>")
        self.write("p/old.txt")
        self.assertEqual(self.verify("--tools", "maven")[0], 0)
        (self.samples / "p/old.txt").unlink()
        rc, text = self.verify("--tools", "maven")
        self.assertEqual(rc, 0, text)
        self.assertEqual(self.calls()[1]["files"], ["pom.xml"])

    def test_address_without_scheme(self):
        self.write("p/pom.xml", "<project/>")
        rc, text = self.verify("--tools", "maven", url="127.0.0.1:1")
        self.assertEqual(rc, 0, text)
        self.assertIn("검증 대상 Nexus: http://127.0.0.1:1/repository/maven-hosted/", text)

    def test_user_without_password(self):
        self.write("p/pom.xml", "<project/>")
        rc, text = self.verify("--tools", "maven", "--user", "me", env={"NEXUS_PASSWORD": ""})
        self.assertEqual(rc, 0, text)                      # 빈 비밀번호도 비밀번호다
        env = {k: v for k, v in os.environ.items() if k != "NEXUS_PASSWORD"}
        done = subprocess.run([*helpers.cli_command("verify"), "verify", "--url", "http://127.0.0.1:1", "--repo", "r",
                               "--samples", str(self.samples), "--user", "me"], env=env, stdin=subprocess.DEVNULL,
                              capture_output=True, encoding="utf-8", timeout=60)
        self.assertEqual(done.returncode, 1)
        self.assertIn("오류: 비밀번호가 필요합니다", done.stderr)


if __name__ == "__main__":
    unittest.main()
