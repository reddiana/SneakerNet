"""collect 명령의 동작 (가짜 mvn / gradle / npm, 가짜 저장소와 도구 배포처).

늘 별도 프로세스로 돌리고 프로그램의 내부 함수는 쓰지 않는다. 실제 Gradle 을 쓰는 것은 test_pipeline.py 에 있다.
"""
import base64
import csv
import hashlib
import io
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
import zipfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

from helpers import (CLI_EXE, FAKE_MVN, FakeServer, add_artifact, build_fake_repo, npm_tarball,  # noqa: E402
                     write_repos_config)

# 환경 변수로 실패를 흉내 내는 앞부분. 나머지는 helpers 의 FAKE_MVN 그대로다.
MVN_FAILURES = r'''
import os, sys
_a = sys.argv[1:]
if _a != ["-version"]:
    with open(os.environ["TOOL_LOG"], "a", encoding="utf-8") as _f:
        _f.write("mvn " + " ".join(_a) + "\n")
    if os.environ.get("FAKE_MVN_OS") and any(x.startswith("-Dos.name=") for x in _a):
        print("java.lang.NoClassDefFoundError: jdk/net/LinuxSocketOptions"); sys.exit(1)
    if os.environ.get("FAKE_MVN_PKIX") and not any("Windows-ROOT" in x for x in _a):
        print("PKIX path building failed"); sys.exit(1)
    if os.environ.get("FAKE_MVN_FAIL"):
        print(os.environ["FAKE_MVN_FAIL"]); sys.exit(1)
'''

FAKE_GRADLE = r'''
import os, re, shutil, sys
from pathlib import Path
args = sys.argv[1:]
if args == ["--version"]:
    print("Gradle 0.0.0"); sys.exit(0)
with open(os.environ["TOOL_LOG"], "a", encoding="utf-8") as f:
    f.write("gradle " + " ".join(args) + " JAVA_HOME=" + os.environ.get("JAVA_HOME", "") + "\n")
if os.environ.get("FAKE_NEW_JAVA") and Path(os.environ.get("JAVA_HOME", "")).name != "jdk-17":
    print("Unsupported class file major version 71"); sys.exit(1)
repo = Path(os.environ["FAKE_REPO_DIR"])
props = dict(a[2:].split("=", 1) for a in args if a.startswith("-D") and "=" in a)
proj = Path(args[args.index("-p") + 1])
home = Path(args[args.index("--gradle-user-home") + 1])
out = Path(props["bundler.out"])
text = next(p for p in (proj / "build.gradle", proj / "build.gradle.kts") if p.exists()).read_text(encoding="utf-8")
wanted = re.findall(r"add\('(c\d+)', (?:platform\()?'([^']+)'", text)
wanted = wanted or [("runtimeClasspath", c) for c in re.findall(r"""implementation\(?\s*['"]([^'"]+)['"]""", text)]
requested, selected, unresolved = [], [], []
def visit(cfg, coord):
    g, a, v = coord.split(":")
    d = repo / g.replace(".", "/") / a / v
    requested.append(coord)
    if not d.is_dir():
        unresolved.append(f"{coord} (::{cfg}) : Could not find {coord}.")
        return
    selected.append(coord)
    for f in d.iterdir():
        if f.name in (f"{a}-{v}.jar", f"{a}-{v}.pom"):
            t = home / "caches/modules-2/files-2.1" / g / a / v / "abc" / f.name
            t.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(f, t)
    pom = (d / f"{a}-{v}.pom").read_text(encoding="utf-8")
    for dep in re.findall(r"<dependency><groupId>([^<]+)</groupId><artifactId>([^<]+)</artifactId><version>([^<]+)</version></dependency>", pom):
        visit(cfg, ":".join(dep))
for cfg, coord in wanted:
    print(f"[bundler] resolving ::{cfg}")
    visit(cfg, coord)
for name, lines in (("requested", requested), ("direct", [c for _, c in wanted]), ("selected", selected), ("unresolved", unresolved)):
    (out / f"gradle-{name}.txt").write_text("".join(l + "\n" for l in lines), encoding="utf-8")
'''

FAKE_NPM = r'''
import base64, hashlib, json, os, sys
from pathlib import Path
args = sys.argv[1:]
if args == ["--version"]:
    print("0.0.0"); sys.exit(0)
if args[:2] == ["config", "get"]:
    print(os.environ.get("FAKE_NPM_PROXY", "null")); sys.exit(0)
with open(os.environ["TOOL_LOG"], "a", encoding="utf-8") as f:
    f.write("npm " + " ".join(args) + "\n")
if os.environ.get("FAKE_NPM_NETWORK") and "--no-proxy" not in args:
    print("npm error code ETIMEDOUT"); sys.exit(1)
registry = args[args.index("--registry") + 1]
packages = {"": {}}
for name, version in json.loads(Path("package.json").read_text(encoding="utf-8")).get("dependencies", {}).items():
    if name == "bad":
        print("npm error code ERESOLVE\nnpm error unable to resolve dependency tree\nother line"); sys.exit(1)
    f = Path(os.environ["FAKE_NPM_DIR"]) / f"{name}-{version}.tgz"
    packages["node_modules/" + name] = {"version": version, "resolved": f"{registry}files/{f.name}",
        "integrity": "sha512-" + base64.b64encode(hashlib.sha512(f.read_bytes()).digest()).decode()}
Path("package-lock.json").write_text(json.dumps({"lockfileVersion": 3, "packages": packages}), encoding="utf-8")
'''


def script_tool(folder: Path, name: str, code: str, program: str = "") -> Path:
    """Python 스크립트를 부르는 <name>.cmd. program 은 zip 에 넣을 때의 파일 이름."""
    folder.mkdir(parents=True, exist_ok=True)
    script = folder / f"{name}.py"
    script.write_text(code, encoding="utf-8")
    if os.name != "nt":
        path = folder / name
        path.write_text(f'#!/bin/sh\nexec "{sys.executable}" "{script}" "$@"\n')
        path.chmod(0o755)
        return path
    path = folder / (program or f"{name}.cmd")
    path.write_text(f'@"{sys.executable}" "{script}" %*\r\n')
    return path


class Base(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="col-"))
        self.addCleanup(shutil.rmtree, self.tmp, ignore_errors=True)
        self.repo = build_fake_repo(self.tmp / "repo")
        self.tools = self.tmp / "tool folder"   # 빈칸이 든 경로
        self.mvn = script_tool(self.tools, "mvn", MVN_FAILURES + FAKE_MVN)
        self.gradle = script_tool(self.tools, "gradle", FAKE_GRADLE)
        self.npm = script_tool(self.tools, "npm", FAKE_NPM)
        self.log = self.tmp / "tool.log"
        self.log.write_text("")
        self.out, self.work = self.tmp / "out", self.tmp / "work"
        self.config = {}
        self.env = {"FAKE_REPO_DIR": str(self.repo), "FAKE_MVN_LOG": str(self.tmp / "mvn.log"),
                    "TOOL_LOG": str(self.log), "SNEAKERNET_TOOLS_DIR": str(self.tmp / "tools")}

    def write(self, rel: str, text: str = "") -> Path:
        path = self.tmp / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
        return path

    def run_cli(self, *argv, **env) -> tuple[int, str]:
        done = subprocess.run([CLI_EXE, *map(str, argv)], stdin=subprocess.DEVNULL, capture_output=True,
                              encoding="utf-8", errors="replace", timeout=120,
                              env={**os.environ, "PYTHONIOENCODING": "utf-8", **self.env, **env})
        return done.returncode, done.stdout + done.stderr

    def collect(self, *argv, srv=None, tools=True, **env) -> tuple[int, str]:
        """가짜 저장소를 띄우고 collect 를 돌린다."""
        with FakeServer(self.repo) as own:
            server = srv or own
            cfg_file = write_repos_config(self.tmp / "repos.json", server.url)
            cfg = {**json.loads(cfg_file.read_text(encoding="utf-8")), **self.config}
            cfg_file.write_text(json.dumps(cfg), encoding="utf-8")
            cmds = ["--mvn-cmd", self.mvn, "--gradle-cmd", self.gradle, "--npm-cmd", self.npm] if tools else []
            rc, text = self.run_cli("collect", "--out", self.out, "--repos-config", cfg_file, "--platforms",
                                    "linux-x86_64", "--no-proxy", "--work-dir", self.work, *cmds, *argv, **env)
            self.requests = [p for _, p in own.requests]
        return rc, text

    def files(self) -> list[str]:
        return sorted(f.relative_to(self.out).as_posix() for f in self.out.rglob("*") if f.is_file())

    def pom(self, deps: str, extra: str = "") -> Path:
        return self.write("app/pom.xml", '<project xmlns="http://maven.apache.org/POM/4.0.0"><modelVersion>4.0.0'
                          f"</modelVersion><groupId>my</groupId><artifactId>app</artifactId><version>1</version>\n{extra}"
                          f"<dependencies>\n{deps}\n</dependencies></project>\n")


def dep(g: str, a: str, v: str) -> str:
    return f"<dependency><groupId>{g}</groupId><artifactId>{a}</artifactId><version>{v}</version></dependency>"


class Inputs(Base):
    def test_nothing_or_wrong_input_stops_before_download(self):
        for argv, message in (
                ([], "받을 것이 없습니다"),
                (["--input", self.tmp / "none.xml"], "입력 파일이 없습니다"),
                (["--input", self.write("a.yaml")], "입력 파일 형식을 알 수 없습니다"),
                (["-c", "a:b"], "좌표 형식이 올바르지 않습니다"),
                (["--npm", "a b"], "npm 패키지 형식이 올바르지 않습니다"),
                (["--image", "Bad:1"], "Docker 이미지 형식이 올바르지 않습니다"),
                (["--apt", "Bad"], "Ubuntu 패키지 형식이 올바르지 않습니다"),
                (["--pypi", "x", "--python-versions", "3"], "Python 버전 형식이 올바르지 않습니다"),
                (["-c", "a:b:1", "--maven-repo", "host/x"], "Maven 저장소 주소가 올바르지 않습니다"),
                (["-c", "com.example:lib-a:1.0", "--maven-version", "latest"], "버전 형식이 올바르지 않습니다"),
                (["-c", "a:b:1", "--platforms", "plan9"], "알 수 없는 플랫폼")):
            with self.subTest(message):
                rc, text = self.collect(*argv)
                self.assertEqual(rc, 1, text)
                self.assertIn("오류: ", text)
                self.assertIn(message, text)
        self.assertEqual(self.log.read_text(), "")

    def test_bad_config(self):
        for content, message in ((None, "찾을 수 없습니다"), ("{", "JSON 오류"), ('{"repositories": []}', "비어 있습니다"),
                                 ('{"repositories": [{"id": "x"}]}', "id 와 url 이 필요합니다")):
            path = self.tmp / "none.json" if content is None else self.write("bad.json", content)
            rc, text = self.run_cli("collect", "-c", "a:b:1", "--out", self.out, "--repos-config", path)
            self.assertEqual(rc, 1, text)
            self.assertIn(message, text)

    def test_output_folder_must_be_empty_unless_forced(self):
        self.write("out/old.txt")
        rc, text = self.collect("-c", "com.example:lib-c:1.0")
        self.assertEqual(rc, 1, text)
        self.assertIn("출력 디렉토리가 비어 있지 않습니다", text)
        rc, text = self.collect("-c", "com.example:lib-c:1.0", "--force")
        self.assertEqual(rc, 0, text)
        self.assertNotIn("old.txt", self.files())

    def test_args_file(self):
        args = self.write("args.txt", "\n".join(["-c", "com.example:lib-c:1.0", "-c", "", "--no-cross"]) + "\n")
        rc, text = self.collect("--args-file", args)
        self.assertEqual(rc, 0, text)
        self.assertIn("com/example/lib-c/1.0/lib-c-1.0.jar", self.files())

    def test_unreachable_extra_repository(self):
        rc, text = self.collect("-c", "com.example:lib-c:1.0", "--maven-repo", "http://127.0.0.1:9/repo")
        self.assertEqual(rc, 1, text)
        self.assertIn("추가한 Maven 저장소에 접속할 수 없습니다: http://127.0.0.1:9/repo/", text)


    def test_environment_is_logged_at_start_and_after_a_failure(self):
        """복사한 로그만으로 버전과 환경을 알 수 있어야 한다."""
        rc, text = self.run_cli("collect", "-c", "bad", "-o", "unused")
        self.assertEqual(rc, 1)
        start, _, end = text.partition("---- 실행 환경")
        for part in (start, end):
            self.assertRegex(part, r"sneakernet \d+\.\d+\.\d+, 커밋 ")
            self.assertIn("OS: ", part)
        self.assertIn("명령: sneakernet collect -c bad", end)

    def test_password_is_not_in_the_log(self):
        for secret in (["--password", "S3CRET"], ["--pass=S3CRET"], ["-p", "S3CRET"], ["-pS3CRET"]):
            rc, text = self.run_cli("upload", "-d", "no-such-dir", "--url", "http://me:S3CRET@nexus", *secret)
            self.assertEqual(rc, 1, secret)
            self.assertIn("****", text)
            self.assertNotIn("S3CRET", text.partition("---- 실행 환경")[2], secret)


class Java(Base):
    def test_coordinates_report_and_csv(self):
        rc, text = self.collect("-c", "com.example:lib-a:1.0", "-c", " com.example:lib-c:1.0 ", "--no-cross")
        self.assertEqual(rc, 0, text)
        files = self.files()
        for rel in ("lib-a/1.0/lib-a-1.0.jar", "lib-b/1.0/lib-b-1.0.jar", "lib-b/2.0/lib-b-2.0.module",
                    "parent/1.0/parent-1.0.pom", "bom/1.0/bom-1.0.pom", "lib-b/2.0/lib-b-2.0-natives-linux.jar"):
            self.assertIn("com/example/" + rel, files)
        self.assertFalse([f for f in files if f.endswith((".sha1", ".lastUpdated", "_remote.repositories", ".part"))])
        self.assertNotIn("com/example/lib-b/2.0/lib-b-2.0-natives-macos.jar", files)

        rows = list(csv.reader(io.StringIO((self.out / "_artifacts.csv").read_text(encoding="utf-8"))))
        self.assertEqual(rows[0], ["path", "size", "origin"])
        by_path = {r[0]: r for r in rows[1:]}
        self.assertEqual(sorted(by_path), [f for f in files if not f.startswith("_")])
        self.assertEqual(by_path["com/example/lib-a/1.0/lib-a-1.0.jar"][1:],
                         [str((self.out / "com/example/lib-a/1.0/lib-a-1.0.jar").stat().st_size), "maven"])
        self.assertEqual(by_path["com/example/lib-b/2.0/lib-b-2.0.module"][2], "enrich:central")

        report = (self.out / "_report.txt").read_text(encoding="utf-8")
        self.assertTrue(report.startswith("플랫폼: linux-x86_64\n"), report)
        self.assertIn(f"아티팩트(GAV) 6개, 파일 {len(rows) - 1}개, ", report)
        self.assertRegex(report, r"보강으로 추가: artifact \d+, module 1, pom \d+")
        self.assertIn("\n[실행 환경]\nsneakernet ", report)
        self.assertIn("다운로드 캐시: 이전에 받은 파일 ", report)
        self.assertIn(f"출력 디렉토리: {self.out}", text)
        self.assertIn(f"작업 디렉토리(로그 포함): {self.work}", text)
        self.assertIn("INFO Maven 해석 [coords-linux-x86_64]: 좌표 2개", text)
        for name in ("maven-coords-linux-x86_64.log", "gradle-coords-linux-x86_64.log"):
            self.assertTrue((self.work / "logs" / name).read_text(encoding="utf-8").startswith("$ "))
        sample = self.out / "_samples/coordinates"
        self.assertIn("implementation 'com.example:lib-c:1.0'", (sample / "build.gradle").read_text(encoding="utf-8"))
        self.assertIn("<artifactId>lib-a</artifactId>", (sample / "pom.xml").read_text(encoding="utf-8"))
        self.assertEqual((sample / "settings.gradle").read_text(encoding="utf-8"), "rootProject.name = 'coordinates'\n")

    def test_tool_arguments(self):
        rc, text = self.collect("-c", "com.example:lib-a:1.0", "--no-cross", "--platforms", "linux-x86_64,macos-aarch64")
        self.assertEqual(rc, 0, text)
        calls = self.log.read_text(encoding="utf-8").splitlines()
        mvn = [c for c in calls if c.startswith("mvn ")]
        gradle = [c for c in calls if c.startswith("gradle ")]
        self.assertEqual((len(mvn), len(gradle)), (2, 2))
        for arg in ("-B -ntp -s ", " -gs ", f"-Dmaven.repo.local={self.work / 'm2'}", "-Dos.name=Mac OS X",
                    "-Dos.arch=aarch64", "-Dos.detected.name=osx", "-Dos.detected.classifier=osx-aarch_64", " -fae -f ",
                    "org.apache.maven.plugins:maven-dependency-plugin:3.8.1:go-offline"):
            self.assertIn(arg, mvn[1])
        for arg in (f"--gradle-user-home {self.work / 'gradle-home'} --console=plain --no-daemon --continue",
                    "-Dbundler.repo.0=http://127.0.0.1:", "-Dbundler.proxy=http://127.0.0.1:", "-Dos.name=Mac OS X",
                    " bundlerResolveAll"):
            self.assertIn(arg, gradle[1])
        settings = (self.work / "maven-settings/settings.xml").read_text(encoding="utf-8")
        self.assertIn("<id>central</id><url>http://127.0.0.1:", settings)   # 캐시 프록시 주소
        self.assertIn("<pluginRepository>", settings)
        self.assertIn("<snapshots><enabled>false</enabled></snapshots>", settings)

    def test_no_cache_uses_repository_directly(self):
        rc, text = self.collect("-c", "com.example:lib-c:1.0", "--no-cross", "--no-cache")
        self.assertEqual(rc, 0, text)
        self.assertNotIn("-Dbundler.proxy", self.log.read_text(encoding="utf-8"))
        self.assertNotIn("다운로드 캐시", text)

    def test_pom_input_cross_resolution_and_losers(self):
        extra = "   (com.example:lib-b:jar:2.0:compile - omitted for conflict with 1.0)"
        pom = self.pom(dep("com.example", "lib-a", "1.0"),
                       "<parent><relativePath>../x/pom.xml</relativePath></parent><modules></modules>")
        pom = pom.rename(pom.with_name("pom23.xml"))
        rc, text = self.collect("--input", pom, FAKE_TREE_EXTRA=extra)
        self.assertEqual(rc, 0, text)
        self.assertIn("com/example/lib-b/2.0/lib-b-2.0.jar", self.files())   # 탈락 버전
        self.assertIn("com/example/lib-b/1.0/lib-b-1.0.jar", self.files())
        self.assertIn("[경고] pom23.xml: <relativePath> 로 로컬 parent POM 을 참조합니다", text)
        self.assertIn("[경고] pom23.xml: 멀티모듈 pom 입니다", text)
        self.assertTrue((self.out / "_samples/00-app-maven/pom.xml").is_file())
        cross = (self.work / "gradle-coords-cross/build.gradle").read_text(encoding="utf-8")
        self.assertIn("'com.example:lib-a:1.0'", cross)
        self.assertIn("'com.example:lib-b:2.0'", cross)
        self.assertIn("-DoutputType=text", self.log.read_text(encoding="utf-8"))

    def test_no_losers_and_maven_goals(self):
        extra = "   (com.example:lib-b:jar:2.0:compile - omitted for conflict with 1.0)"
        rc, text = self.collect("--input", self.pom(dep("com.example", "lib-a", "1.0")), "--no-losers", "--no-cross",
                                "--maven-goals", "verify '-Dx=a b' -DskipTests", FAKE_TREE_EXTRA=extra)
        self.assertEqual(rc, 0, text)
        self.assertNotIn("com/example/lib-b/2.0/lib-b-2.0.pom", self.files())
        self.assertIn(" verify -Dx=a b -DskipTests\n", self.log.read_text(encoding="utf-8"))

    def test_missing_version_in_pom_is_explained(self):
        (self.repo / "com/example/lib-a/maven-metadata.xml").write_text(
            "<metadata><versioning><versions><version>1.0</version></versions></versioning></metadata>")
        pom = self.pom(dep("com.example", "lib-a", "9.9") + "\n" + dep("com.example", "lib-b", "${b.version}") + "\n"
                       + dep("com.example", "lib-c", "1.0"), "<properties><b.version>7.7</b.version></properties>\n")
        fail = ("[ERROR] Failed to execute goal x:y:1:go-offline (default-cli) on project app: "
                "Could not find artifact com.example:lib-a:jar:9.9 in central (http://x/)")
        rc, text = self.collect("--input", pom, FAKE_MVN_FAIL=fail)
        self.assertEqual(rc, 1, text)
        self.assertIn("pom.xml 이(가) 요구하는 좌표가 저장소에 없습니다", text)
        self.assertIn("오류: 버전 9.9 은(는) 없습니다: com.example:lib-a:9.9 (4번째 줄)", text)
        self.assertIn("오류:   com.example:lib-a 의 최근 버전: 1.0", text)
        self.assertIn("com.example:lib-b:7.7 (5번째 줄)", text)   # Maven 은 첫 실패만 알려 준다
        self.assertNotIn("lib-c:1.0 (", text)
        self.assertIn("오류: 찾아본 저장소: central", text)
        self.assertIn("오류: 전체 로그: ", text)

    def test_other_maven_failure_shows_log(self):
        rc, text = self.collect("--input", self.pom(dep("com.example", "lib-c", "1.0")), FAKE_MVN_FAIL="[ERROR] disk full")
        self.assertEqual(rc, 1, text)
        self.assertIn("mvn dependency:go-offline 실패 (종료 코드 1). 로그: ", text)
        self.assertIn("[ERROR] disk full", text)

    def test_coordinate_failure_keeps_the_rest(self):
        add_artifact(self.repo, "com.example", "broken", "1.0", deps=[("no.such", "dep", "1.0")])
        rc, text = self.collect("-c", "com.example:lib-c:1.0", "-c", "com.example:broken:1.0", "--no-cross")
        self.assertEqual(rc, 2, text)
        self.assertIn("[실패] 받지 못한 것 1개 (나머지는 받았습니다):", text)
        self.assertIn("오류: 해석하지 못했습니다: com.example:broken:1.0", text)
        self.assertIn("이런 라이브러리는 없습니다: no.such:dep:1.0", text)
        self.assertIn("오류:   Gradle [linux-x86_64]: Could not find no.such:dep:1.0. (로그: ", text)
        self.assertIn("com/example/lib-c/1.0/lib-c-1.0.jar", self.files())

    def test_missing_dependency_is_checked_in_every_repository(self):
        """도구는 저장소 하나만 적는다. 다른 저장소에도 없다는 것과 있는 버전을 직접 확인해 보여 준다."""
        add_artifact(self.repo, "com.example", "user", "1.0", deps=[("com.example", "lib-a", "7.7")])
        versions = ["1.0", "7.7.redhat-6", *(f"{n}.0" for n in range(2, 12))]
        self.write("repo/com/example/lib-a/maven-metadata.xml", "<metadata><versioning><versions>"
                   + "".join(f"<version>{v}</version>" for v in versions) + "</versions></versioning></metadata>")
        with FakeServer(self.repo) as srv:
            self.config = {"repositories": [{"id": i, "url": srv.url + "/"} for i in ("fake", "other")]}
            rc, text = self.collect("-c", "com.example:user:1.0", "-c", "com.example:lib-c:1.0", "--no-cross", srv=srv)
        self.assertEqual(rc, 2, text)
        self.assertIn("com.example:user:1.0 이(가) 요구하는 것이 설정된 저장소 어디에도 없습니다 (찾아본 저장소: fake, other)", text)
        self.assertIn("버전 7.7 은(는) 없습니다: com.example:lib-a:7.7", text)
        self.assertIn("최근 버전: 4.0, 5.0", text)
        self.assertIn("7.7 의 다른 판: 7.7.redhat-6", text)   # 최근 8개에 들지 못해도 같은 번호의 판은 보여 준다

    def test_native_files_of_the_target_systems(self):
        rc, text = self.collect("-c", "io.netty:netty-tcnative-boringssl-static:2.0.0", "-c", "com.example:lib-c:1.0",
                                "--no-cross", "--platforms", "linux-x86_64,windows-x86_64")
        self.assertEqual(rc, 0, text)
        files = self.files()
        base = "io/netty/netty-tcnative-boringssl-static/2.0.0/netty-tcnative-boringssl-static-2.0.0"
        for system, there in (("linux-x86_64", True), ("windows-x86_64", True), ("osx-x86_64", False)):
            self.assertEqual(f"{base}-{system}.jar" in files, there, system)
        self.assertNotIn("com/example/lib-b/2.0/lib-b-2.0-sources.jar", files)
        self.assertFalse([f for f in files if f.endswith((".sha1", ".part"))])
        parent = [p for p in self.requests if p.endswith("/parent-1.0.pom")]
        self.assertLessEqual(len(parent), 1)   # 여러 라이브러리가 함께 쓰는 파일도 한 번만 받는다

    def test_failed_reactor_module_is_named(self):
        fail = ("[ERROR] Failed to execute goal x:y:1:go-offline (default-cli) on project m1: "
                "Could not resolve q:z:3 -> [Help 1]")
        rc, text = self.collect("-c", "com.example:lib-c:1.0", "-c", "com.example:lib-a:1.0", "--no-cross", FAKE_MVN_FAIL=fail)
        self.assertEqual(rc, 2, text)
        self.assertIn("오류: 해석하지 못했습니다: com.example:lib-c:1.0", text)   # 정렬 순서로 m0 = lib-a, m1 = lib-c
        self.assertIn("오류:   Maven [linux-x86_64]: Could not resolve q:z:3 (로그: ", text)

    def test_bom_is_resolved_as_pom(self):
        rc, text = self.collect("-c", "com.example:bom:1.0", "-c", "com.example:lib-c:1.0", "--no-cross")
        self.assertEqual(rc, 0, text)
        reactor = self.work / "maven-reactor-coords-linux-x86_64"
        self.assertIn("<type>pom</type>", (reactor / "m0/pom.xml").read_text(encoding="utf-8"))
        self.assertNotIn("<type>pom</type>", (reactor / "m1/pom.xml").read_text(encoding="utf-8"))
        build = (self.work / "gradle-coords-coords-linux-x86_64/build.gradle").read_text(encoding="utf-8")
        self.assertIn("add('c0', platform('com.example:bom:1.0'))", build)
        self.assertIn("add('c1', 'com.example:lib-c:1.0')", build)
        self.assertIn("com/example/bom/1.0/bom-1.0.pom", self.files())

    def test_gradle_project_files_are_prepared(self):
        build = self.write("proj/build.gradle", "implementation 'com.example:lib-a:1.0'\nimplementation libs.foo\n"
                                                "apply from: 'x.gradle'\n")
        self.write("proj/settings.gradle", "include 'sub'\n")
        self.write("proj/gradle.properties", "a=1\n")
        self.write("proj/gradle/libs.versions.toml", "[versions]\n")
        rc, text = self.collect("--input", build)
        self.assertEqual(rc, 0, text)
        sample = self.out / "_samples/00-proj-gradle"
        self.assertEqual((sample / "settings.gradle").read_text(encoding="utf-8"), "rootProject.name = 'bundler-input'\n")
        self.assertTrue((sample / "gradle/libs.versions.toml").is_file() and (sample / "gradle.properties").is_file())
        for warning in ("버전 카탈로그", "apply from 등", "하위 프로젝트(include)"):
            self.assertIn(warning, text)
        self.assertIn("com/example/lib-a/1.0/lib-a-1.0.jar", self.files())
        self.assertIn("-fae", self.log.read_text(encoding="utf-8"))   # Maven 교차 해석

    def test_unresolved_gradle_dependency(self):
        build = self.write("proj/build.gradle.kts", 'implementation("no.such:thing:9.9")\n')
        rc, text = self.collect("--input", build)
        self.assertEqual(rc, 1, text)
        self.assertIn("build.gradle.kts 이(가) 요구하는 좌표가 저장소에 없습니다", text)
        self.assertIn("이런 라이브러리는 없습니다: no.such:thing:9.9 (1번째 줄)", text)

    def test_snapshots_are_left_out(self):
        add_artifact(self.repo, "com.example", "snap", "1.0-SNAPSHOT")
        add_artifact(self.repo, "com.example", "user", "1.0", deps=[("com.example", "snap", "1.0-SNAPSHOT")])
        rc, text = self.collect("-c", "com.example:user:1.0", "--no-cross")
        self.assertEqual(rc, 0, text)
        self.assertFalse([f for f in self.files() if "SNAPSHOT" in f])
        self.assertIn("[경고] SNAPSHOT 버전 ", text)

    def test_checksum_mismatch_is_a_warning(self):
        (self.repo / "com/example/lib-b/2.0/lib-b-2.0.module.sha1").write_text("0" * 40)
        rc, text = self.collect("-c", "com.example:lib-c:1.0", "--no-cross")
        self.assertEqual(rc, 0, text)
        self.assertNotIn("com/example/lib-b/2.0/lib-b-2.0.module", self.files())
        self.assertIn("[경고] com/example/lib-b/2.0/lib-b-2.0.module: 체크섬 불일치: ", text)

    def test_old_pom_with_html_entities(self):
        add_artifact(self.repo, "com.example", "old", "1.0", parent=("com.example", "parent", "1.0"))
        pom = self.repo / "com/example/old/1.0/old-1.0.pom"
        data = pom.read_text().replace("<modelVersion>", "<name>Laugst&oslash;l &amp; co</name><modelVersion>").encode()
        pom.write_bytes(data)
        Path(f"{pom}.sha1").write_text(hashlib.sha1(data).hexdigest())
        rc, text = self.collect("-c", "com.example:old:1.0", "--no-cross")
        self.assertEqual(rc, 0, text)
        self.assertNotIn("POM 파싱 실패", text)


class Retries(Base):
    def test_os_name_breaks_new_jdk(self):
        rc, text = self.collect("-c", "com.example:lib-a:1.0", "--no-cross", "--platforms", "macos-x86_64,macos-aarch64",
                                FAKE_MVN_OS="1")
        self.assertEqual(rc, 0, text)
        self.assertEqual(text.count("os.name 덮어쓰기가 동작하지 않아"), 1)
        calls = [c for c in self.log.read_text(encoding="utf-8").splitlines() if c.startswith("mvn ")]
        self.assertEqual(["-Dos.name=" in c for c in calls], [True, False, False])   # 확인된 뒤에는 처음부터 뺀다
        self.assertIn("-Dos.detected.arch=aarch_64", calls[2])

    @unittest.skipUnless(os.name == "nt", "Windows 인증서 저장소")
    def test_untrusted_certificate(self):
        rc, text = self.collect("-c", "com.example:lib-a:1.0", "--no-cross", FAKE_MVN_PKIX="1")
        self.assertEqual(rc, 0, text)
        self.assertIn("HTTPS 인증서를 믿지 못했습니다", text)
        calls = self.log.read_text(encoding="utf-8").splitlines()
        self.assertEqual(["trustStoreType=Windows-ROOT" in c for c in calls], [False, True, True])   # gradle 에도 이어 쓴다

    @unittest.skipUnless(os.name == "nt", "도구 자동 받기는 Windows 만")
    def test_jdk_too_new_for_gradle(self):
        site = self.tmp / "site"
        data = tool_zip("jdk-17.0.1+1", {"bin/java.exe": b"x"})
        with FakeServer(site) as srv:
            (site / "jdk/assets/latest/17").mkdir(parents=True)
            (site / "jdk.zip").write_bytes(data)
            (site / "jdk/assets/latest/17/hotspot").write_text(json.dumps([{"binary": {"package": {
                "link": srv.url + "/jdk.zip", "checksum": hashlib.sha256(data).hexdigest()}}}]))
            self.config = {"tools": {"jdk": {"version": "17", "url": srv.url + "/jdk"}}}
            rc, text = self.collect("-c", "com.example:lib-a:1.0", FAKE_NEW_JAVA="1")
        self.assertEqual(rc, 0, text)
        self.assertIn("이 Gradle 은 지금 JDK(Java 27)를 지원하지 않아", text)
        calls = [c for c in self.log.read_text(encoding="utf-8").splitlines() if c.startswith("gradle ")]
        self.assertTrue(calls[-1].endswith(f"JAVA_HOME={self.tmp / 'tools' / 'jdk-17'}"), calls)
        self.assertIn("자동으로 받아 둔 도구 사용: JDK (Eclipse Temurin) 17: ", text)


def tool_zip(top: str, files: dict[str, bytes]) -> bytes:
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w", zipfile.ZIP_DEFLATED) as z:
        for name, data in files.items():
            z.writestr(f"{top}/{name}", data)
    return buf.getvalue()


@unittest.skipUnless(os.name == "nt", "도구 자동 받기는 Windows 만")
class ToolDownload(Base):
    def publish(self, version: str, checksum: str = "") -> None:
        wrapper = script_tool(self.tmp / "zipped", "mvn", MVN_FAILURES + FAKE_MVN).read_bytes()
        data = tool_zip(f"apache-maven-{version}", {"bin/mvn.cmd": wrapper, "lib/a/b.txt": b"x" * 1000})
        folder = self.tmp / "site/maven" / version
        folder.mkdir(parents=True)
        (folder / f"apache-maven-{version}-bin.zip").write_bytes(data)
        (folder / f"apache-maven-{version}-bin.zip.sha512").write_text(checksum or hashlib.sha512(data).hexdigest())

    def go(self, *argv):
        with FakeServer(self.tmp / "site") as srv:
            self.config = {"tools": {"maven": {"version": "3.9.16", "url": srv.url + "/maven"}}}
            result = self.collect("-c", "com.example:lib-a:1.0", "--no-cross", "--gradle-cmd", self.gradle, "--force",
                                  *argv, tools=False)
            return *result, [p for _, p in srv.requests]

    def test_chosen_version_is_downloaded_once(self):
        self.publish("3.8.8")
        rc, text, asked = self.go("--maven-version", "3.8.8")
        self.assertEqual(rc, 0, text)
        home = self.tmp / "tools/maven-3.8.8"
        self.assertTrue((home / "lib/a/b.txt").is_file())
        self.assertIn(f"자동으로 받아 둔 도구 사용: Maven 3.8.8: {home}", text)
        self.assertIn("지정한 버전을 받은 것", text)
        self.assertEqual([p.name for p in (self.tmp / "tools").iterdir()], ["maven-3.8.8"])
        rc, text, asked = self.go("--maven-version", "3.8.8")
        self.assertEqual((rc, asked), (0, []), text)

    def test_wrong_checksum_installs_nothing(self):
        self.publish("3.8.8", checksum="0" * 128)
        rc, text, _ = self.go("--maven-version", "3.8.8")
        self.assertEqual(rc, 1, text)
        self.assertIn("Maven 3.8.8 을(를) 자동으로 받지 못했습니다: 체크섬이 맞지 않습니다 (sha512)", text)
        self.assertEqual(list((self.tmp / "tools").iterdir()), [])

    def test_unknown_version(self):
        rc, text, _ = self.go("--maven-version", "1.2.3")
        self.assertEqual(rc, 1, text)
        self.assertIn("Maven 1.2.3 을(를) 자동으로 받지 못했습니다: HTTP 404", text)

    def test_explicit_program_wins_over_version(self):
        rc, text, asked = self.go("--maven-version", "3.8.8", "--mvn-cmd", self.mvn)
        self.assertEqual((rc, asked), (0, []), text)
        self.assertIn("지정한 실행 파일", text)

    def test_no_tool_download(self):
        path = os.pathsep.join([os.environ["SystemRoot"], str(Path(os.environ["SystemRoot"]) / "System32")])
        rc, text = self.collect("-c", "com.example:lib-a:1.0", "--no-tool-download", tools=False, PATH=path, Path=path)
        self.assertEqual(rc, 1, text)
        self.assertIn("--coordinate 는 mvn 또는 gradle 이 필요합니다", text)
        rc, text = self.collect("--input", self.pom(dep("com.example", "lib-a", "1.0")), "--force", "--no-tool-download",
                                tools=False, PATH=path, Path=path)
        self.assertEqual(rc, 1, text)
        self.assertIn("실행 파일 'mvn' 을(를) PATH 에서 찾을 수 없습니다", text)


class Npm(Base):
    def setUp(self):
        super().setUp()
        self.site = self.tmp / "npm"
        (self.site / "files").mkdir(parents=True)
        self.env["FAKE_NPM_DIR"] = str(self.site / "files")
        for name, versions in {"left": ["1.0.0", "2.0.0"], "bad": ["1.0.0"]}.items():
            (self.site / name).write_text(json.dumps({"versions": {v: {} for v in versions}}))
            for v in versions:
                (self.site / f"files/{name}-{v}.tgz").write_bytes(npm_tarball(name, v))

    def go(self, *argv, **env):
        with FakeServer(self.site) as srv:
            self.config = {"npm_registry": srv.url}
            rc, text = self.collect(*argv, **env)
            self.asked = [p for _, p in srv.requests]
        return rc, text

    def tarballs(self) -> list[str]:
        return [f for f in self.files() if f.endswith(".tgz")]

    def test_each_package_is_resolved_alone(self):
        rc, text = self.go("--npm", "left@1.0.0", "--npm", "left@2.0.0", "--npm", "bad@1.0.0")
        self.assertEqual(rc, 2, text)
        self.assertEqual(self.tarballs(), ["_npm/left/left-1.0.0.tgz", "_npm/left/left-2.0.0.tgz"])
        self.assertIn("오류: npm 이 해석하지 못했습니다: bad@1.0.0", text)
        self.assertIn("오류:   code ERESOLVE / unable to resolve dependency tree (로그: ", text)
        sample = json.loads((self.out / "_samples/npm-packages/package.json").read_text(encoding="utf-8"))
        self.assertEqual(sample["dependencies"], {"left": "1.0.0", "left--sneakernet-1": "npm:left@2.0.0", "bad": "1.0.0"})
        self.assertIn("--package-lock-only --ignore-scripts --no-audit --no-fund --registry", self.log.read_text())
        self.assertIn("npm 패키지 2개", text)

    def test_second_run_uses_cache_and_checks_it(self):
        with FakeServer(self.site) as srv:   # 캐시는 주소별이라 같은 서버를 쓴다
            self.config = {"npm_registry": srv.url}
            self.assertEqual(self.collect("--npm", "left@1.0.0")[0], 0)
            srv.requests.clear()
            rc, text = self.collect("--npm", "left@1.0.0", "--force")
            asked = [p for _, p in srv.requests]
        self.assertEqual(rc, 0, text)
        self.assertEqual(self.tarballs(), ["_npm/left/left-1.0.0.tgz"])
        self.assertFalse([p for p in asked if p.endswith(".tgz")], asked)

    def test_package_json_without_and_with_lock(self):
        pkg = self.write("web/package.json", json.dumps({"name": "web", "dependencies": {"left": "2.0.0"}}))
        rc, text = self.go("--input", pkg)
        self.assertEqual(rc, 0, text)
        self.assertEqual(self.tarballs(), ["_npm/left/left-2.0.0.tgz"])
        self.assertFalse((pkg.parent / "package-lock.json").exists())   # 원본 폴더는 건드리지 않는다
        self.assertTrue((self.out / "_samples/npm-00/package-lock.json").is_file())
        data = (self.site / "files/left-1.0.0.tgz").read_bytes()
        with FakeServer(self.site) as srv:   # 옆에 lock 이 있으면 npm 을 돌리지 않는다
            self.log.write_text("")
            self.write("web/package-lock.json", json.dumps({"lockfileVersion": 1, "dependencies": {"left": {
                "version": "1.0.0", "resolved": f"{srv.url}/files/left-1.0.0.tgz",
                "integrity": "sha1-" + base64.b64encode(hashlib.sha1(data).digest()).decode()},
                "g": {"version": "git+ssh://x", "resolved": "git+ssh://git@h/x.git"}}}))
            rc, text = self.go("--input", pkg, "--force")
        self.assertEqual(rc, 0, text)
        self.assertEqual(self.tarballs(), ["_npm/left/left-1.0.0.tgz"])
        self.assertEqual(self.log.read_text(), "")
        self.assertIn("package.json: 저장소가 아닌 곳(git, 파일 경로)을 가리키는 npm 패키지 1개는 받지 않았습니다: g (git+ssh", text)

    def test_broken_json_and_empty_package(self):
        rc, text = self.go("--input", self.write("web/package.json", "{"))
        self.assertEqual(rc, 1, text)
        self.assertIn("JSON 파일을 읽을 수 없습니다", text)
        rc, text = self.go("--input", self.write("web/package.json", "{}"), "--force")
        self.assertEqual(rc, 0, text)
        self.assertIn("npm: 내려받을 패키지가 없습니다", text)

    def test_unreachable_proxy_in_npm_settings(self):
        args = ["--npm", "left@1.0.0", "--out", self.out]
        with FakeServer(self.site) as srv:
            cfg = write_repos_config(self.tmp / "repos.json", srv.url)
            cfg.write_text(json.dumps({**json.loads(cfg.read_text()), "npm_registry": srv.url}))
            args = ["collect", *args, "--repos-config", cfg, "--npm-cmd", self.npm, "--force", "--platforms", "linux-x86_64"]
            clean = {k: "" for k in ("HTTP_PROXY", "HTTPS_PROXY", "http_proxy", "https_proxy")}
            rc, text = self.run_cli(*args, FAKE_NPM_PROXY="http://127.0.0.1:9", **clean)
            self.assertEqual(rc, 0, text)
            self.assertIn("npm 설정의 프록시(http://127.0.0.1:9, http://127.0.0.1:9)에 연결되지 않아 프록시 없이 실행했습니다", text)
            self.assertIn("--no-proxy --no-https-proxy", self.log.read_text())
            self.log.write_text("")
            rc, text = self.run_cli(*args, FAKE_NPM_NETWORK="1", **clean)   # 확인은 됐지만 npm 이 네트워크 오류로 실패
            self.assertEqual(rc, 0, text)
            self.assertIn("프록시 없이 다시 실행했습니다", text)
            self.assertEqual(len(self.log.read_text().splitlines()), 2)


class Pypi(Base):
    def test_no_wheel_for_target(self):
        from helpers import build_fake_pypi
        root = self.tmp / "pypi"
        build_fake_pypi(root, {"demo": ("1.0", ("gone",))})
        with FakeServer(root) as srv:
            self.config = {"pypi_index": srv.url + "/simple/"}
            rc, text = self.collect("--pypi", "demo==1.0", "--python-versions", "3.12")
        self.assertEqual(rc, 1, text)
        self.assertIn("오류: 받을 수 없습니다: gone  (대상: linux-x86_64, Python 3.12)", text)
        self.assertIn("오류: 전체 로그: ", text)

    def test_versions_and_platforms(self):
        from helpers import build_fake_pypi
        root = self.tmp / "pypi"
        build_fake_pypi(root, {"demo": ("1.0", ('onlynew; python_version >= "3.12"', 'win; os_name == "nt"')),
                               "onlynew": ("1.0", ()), "win": ("1.0", ())})
        with FakeServer(root) as srv:
            self.config = {"pypi_index": srv.url + "/simple/"}
            rc, text = self.collect("--pypi", "demo", "--python-versions", "3.11, 3.12", "--platforms",
                                    "linux-x86_64,windows-x86_64")
        self.assertEqual(rc, 0, text)
        self.assertEqual([f for f in self.files() if f.startswith("_pypi/")],
                         [f"_pypi/{n}-1.0-py3-none-any.whl" for n in ("demo", "onlynew", "win")])
        self.assertIn("PyPI 파일 3개 (Python 3.11, 3.12)", text)
        self.assertEqual(sorted(p.name for p in (self.work / "logs").iterdir()),
                         [f"pip-{p}-x86_64-py3.{v}.log" for p in ("linux", "windows") for v in (11, 12)])


if __name__ == "__main__":
    unittest.main()
