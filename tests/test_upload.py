"""upload 명령의 CLI 테스트 (Rust 판의 기준, ADR 0002).

반입 폴더를 collect 없이 직접 만들어 upload 만 시험한다. 그래서 SNEAKERNET_CLI_COMMANDS=upload 로
upload 만 옮긴 실행 파일에도 그대로 돌릴 수 있다. snk 를 import 하지 않는다 (Python 판을 지운 뒤에도 남는다).
"""
import base64
import hashlib
import json
import shutil
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

from helpers import FakeServer, add_artifact, jar_bytes, npm_tarball, run_cli, wheel_bytes, write  # noqa: E402

LIB = "com/example/lib/1.0/lib-1.0"


def put_paths(nexus: FakeServer) -> list[str]:
    return [p for m, p in nexus.requests if m == "PUT"]


class Base(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="nbt-up-"))
        self.addCleanup(shutil.rmtree, self.tmp, ignore_errors=True)
        self.bundle = self.tmp / "bundle"
        self.bundle.mkdir()
        self.report = self.tmp / "report.json"

    def upload(self, url: str, *extra, env=None) -> tuple[int, str]:
        return run_cli("upload", "--dir", self.bundle, "--url", url, "--report", self.report, *extra, env=env)

    def result(self) -> dict:
        return json.loads(self.report.read_text(encoding="utf-8"))

    def paths(self, state: str) -> list[str]:
        return sorted(r["path"] for r in self.result()[state])

    # ---- 반입 폴더 만들기

    def maven(self) -> None:
        b = self.bundle
        add_artifact(b, "com.example", "lib", "1.0")                       # pom, jar (+ .sha1)
        write(b, LIB + ".module", '{"formatVersion": "1.1"}')
        write(b, LIB + "-natives-linux.jar", jar_bytes("natives"))
        write(b, LIB + ".jar.asc", "signature")
        add_artifact(b, "com.example", "snap", "1.0-SNAPSHOT")              # 올리지 않는다
        write(b, "com/example/lib/maven-metadata-central.xml", "<metadata/>")   # Nexus 가 만든다
        write(b, "com/example/lib/1.0/_remote.repositories", "x")
        write(b, "com/example/lib/1.0/lib-1.0.jar.lastUpdated", "x")
        (b / "_artifacts.csv").write_text("x")
        write(b, "_samples/pom.xml", "<project/>")
        write(b, "_samples/a/b/c/pom.xml", "<project/>")                   # _ 로 시작하는 폴더 안은 깊어도 아님

    MAVEN_FILES = [f"{LIB}{ext}" for ext in (".jar", "-natives-linux.jar", ".pom", ".module", ".jar.asc")]

    def npm(self, name: str, version: str, readme: str = "") -> Path:
        path = self.bundle / "_npm" / name / f"{name.rsplit('/', 1)[-1]}-{version}.tgz"
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(npm_tarball(name, version, readme))
        return path

    def pypi(self) -> None:
        d = self.bundle / "_pypi"
        d.mkdir()
        (d / "demo-1.0-py3-none-any.whl").write_bytes(wheel_bytes("demo", "1.0"))
        (d / "demo-1.0.tar.gz").write_bytes(b"sdist")
        (d / "notes.txt").write_text("올리지 않는다")

    def apt(self, release: str = "jammy") -> None:
        d = self.bundle / "_apt"
        d.mkdir()
        for name in ("zip_3.0-12_amd64.deb", "libc6_2.35_amd64.deb"):
            (d / name).write_bytes(b"!<arch>\n" + name.encode())
        (d / "sneakernet-apt.json").write_text(json.dumps({"release": release, "architectures": ["amd64"]}))


class MavenUpload(Base):
    def test_files_reach_nexus_unchanged_in_order(self):
        self.maven()
        with FakeServer(self.tmp / "nx", nexus_repo="maven-hosted") as nexus:
            rc, text = self.upload(nexus.url, "--repo", "maven-hosted")
        self.assertEqual(rc, 0, text)
        self.assertEqual(sorted(p.split("/maven-hosted/", 1)[1] for p in nexus.put_log), sorted(self.MAVEN_FILES))
        for rel in self.MAVEN_FILES:
            self.assertEqual((self.tmp / "nx" / rel).read_bytes(), (self.bundle / rel).read_bytes(), rel)
        order = [p.rsplit("/", 1)[1] for p in nexus.put_log]
        rank = lambda n: 1 if n.endswith(".pom") else 2 if n.endswith(".module") else 3 if n.endswith(".asc") else 0  # noqa: E731
        self.assertEqual([rank(n) for n in order], sorted(rank(n) for n in order), order)   # jar → pom → module → asc
        self.assertEqual(self.paths("uploaded"), sorted(self.MAVEN_FILES))
        self.assertEqual(self.result()["skipped"], [])
        self.assertEqual(self.result()["failed"], [])
        self.assertTrue(all(set(r) == {"path", "detail"} for r in self.result()["uploaded"]))
        self.assertIn(f"업로드 대상: 5개 파일 (", text)
        self.assertIn(f"→ {nexus.url}/repository/maven-hosted/", text)
        self.assertIn(f"완료: 업로드 5, 건너뜀 0, 실패 0 (상세: {self.report})", text)
        self.assertIn("SNAPSHOT 은 올리지 않습니다: com/example/snap/1.0-SNAPSHOT/snap-1.0-SNAPSHOT.jar", text)

    def test_address_without_scheme_and_with_slash(self):
        self.maven()
        with FakeServer(self.tmp / "nx", nexus_repo="maven-hosted") as nexus:
            rc, text = self.upload(f"127.0.0.1:{nexus.port}/", "--repo", "maven-hosted")
        self.assertEqual(rc, 0, text)
        self.assertEqual(len(nexus.put_log), 5)
        self.assertFalse([p for p in nexus.put_log if "//" in p], nexus.put_log)

    def test_check_exists_skips_what_is_there(self):
        self.maven()
        write(self.tmp / "nx", LIB + ".jar", b"already")
        with FakeServer(self.tmp / "nx", nexus_repo="maven-hosted") as nexus:
            rc, text = self.upload(nexus.url, "--repo", "maven-hosted", "--check-exists")
            self.assertEqual(rc, 0, text)
            self.assertNotIn(f"/repository/maven-hosted/{LIB}.jar", put_paths(nexus))
            self.assertIn(("HEAD", f"/repository/maven-hosted/{LIB}.pom"), nexus.requests)
        self.assertEqual(self.result()["skipped"], [{"path": f"{LIB}.jar", "detail": "이미 존재"}])
        self.assertEqual(len(self.result()["uploaded"]), 4)
        self.assertEqual((self.tmp / "nx" / (LIB + ".jar")).read_bytes(), b"already")

    def test_redeploy_refused_counts_as_skipped(self):
        self.maven()
        with FakeServer(self.tmp / "nx", nexus_repo="maven-hosted", allow_redeploy=False) as nexus:
            self.assertEqual(self.upload(nexus.url, "--repo", "maven-hosted")[0], 0)
            rc, text = self.upload(nexus.url, "--repo", "maven-hosted")
        self.assertEqual(rc, 0, text)
        self.assertEqual(self.paths("skipped"), sorted(self.MAVEN_FILES))
        self.assertTrue(all(r["detail"] == "재배포 금지 저장소에 이미 존재" for r in self.result()["skipped"]))
        self.assertIn("완료: 업로드 0, 건너뜀 5, 실패 0", text)

    def test_server_errors_are_retried_then_reported(self):
        self.maven()
        with FakeServer(self.tmp / "nx", nexus_repo="maven-hosted", flaky={"lib-1.0.pom"},
                        fail={"lib-1.0.module": 500, "lib-1.0.jar.asc": 400}) as nexus:
            rc, text = self.upload(nexus.url, "--repo", "maven-hosted")
            tries = [p for m, p in nexus.requests if m == "PUT" and p.endswith(".module")]
        self.assertEqual(rc, 1, text)
        self.assertEqual(len(tries), 4)                                     # 처음 + 재시도 3번
        self.assertIn(f"{LIB}.pom", self.paths("uploaded"))                 # 503 한 번 뒤 성공
        failed = {r["path"]: r["detail"] for r in self.result()["failed"]}
        self.assertEqual(sorted(failed), [f"{LIB}.jar.asc", f"{LIB}.module"])
        self.assertTrue(failed[f"{LIB}.jar.asc"].startswith("HTTP 400 injected failure"), failed)
        # 재시도해도 안 되면 "요청 실패 <방법> <주소>: <이유>". 이유의 문구는 HTTP 라이브러리마다 다르다.
        self.assertTrue(failed[f"{LIB}.module"].startswith(f"요청 실패 PUT {nexus.url}/repository/maven-hosted/{LIB}.module: "))
        self.assertIn("500", failed[f"{LIB}.module"])
        self.assertIn(f"실패: {LIB}.jar.asc (HTTP 400 injected failure)", text)
        self.assertIn("완료: 업로드 3, 건너뜀 0, 실패 2", text)
        self.assertIn("---- 실행 환경", text)

    def test_auth_failure_stops_the_upload(self):
        self.maven()
        with FakeServer(self.tmp / "nx", nexus_repo="maven-hosted", auth=("admin", "pw")) as nexus:
            rc, text = self.upload(nexus.url, "--repo", "maven-hosted", "--user", "admin", "--password", "wrong")
        self.assertEqual(rc, 1, text)
        self.assertIn("오류: HTTP 401: 인증/권한 오류입니다.", text)
        self.assertEqual(nexus.put_log, [])
        self.assertEqual(self.result()["uploaded"], [])                     # 보고서는 남긴다
        self.assertNotIn("wrong", text.partition("---- 실행 환경")[2])

    def test_password_from_environment_or_error(self):
        self.maven()
        with FakeServer(self.tmp / "nx", nexus_repo="maven-hosted", auth=("admin", "pw")) as nexus:
            rc, text = self.upload(nexus.url, "--repo", "maven-hosted", "--user", "admin", env={"NEXUS_PASSWORD": "pw"})
            self.assertEqual(rc, 0, text)
            self.assertEqual(len(nexus.put_log), 5)
            rc, text = self.upload(nexus.url, "--repo", "maven-hosted", "--user", "admin", env={"NEXUS_PASSWORD": ""})
            self.assertEqual(rc, 1, text)                                   # 빈 비밀번호도 비밀번호다
            rc, text = run_cli("upload", "--dir", self.bundle, "--url", nexus.url, "--repo", "maven-hosted",
                               "--user", "admin", "--report", self.report)
        self.assertEqual(rc, 1, text)
        self.assertIn("오류: 비밀번호가 필요합니다 (--password, 환경 변수 NEXUS_PASSWORD, 또는 터미널 입력).", text)

    def test_repository_problems(self):
        self.maven()
        with FakeServer(self.tmp / "nx", nexus_repo="maven-hosted", other_repos={"npm-hosted": "npm"}) as nexus:
            rc, text = self.upload(nexus.url, "--repo", "npm-hosted")
            self.assertEqual(rc, 1, text)
            self.assertIn("오류: 저장소 'npm-hosted' 는 maven2 hosted 가 아닙니다 (format=npm, type=hosted).", text)
            rc, text = self.upload(nexus.url, "--repo", "nope")
            self.assertEqual(rc, 1, text)
            self.assertIn("오류: Nexus 에 저장소 'nope' 가 없습니다. maven2 hosted 저장소: maven-hosted", text)
            self.assertEqual(nexus.put_log, [])
        # 저장소 목록을 볼 권한이 없으면 점검을 건너뛰고 올려 본다. 경로가 없으면 첫 404 에서 멈춘다.
        with FakeServer(self.tmp / "nx2", nexus_repo="maven-hosted", repos_status=403) as nexus:
            rc, text = self.upload(nexus.url, "--repo", "nope")
            self.assertEqual(rc, 1, text)
            self.assertIn("사전 점검을 건너뜁니다 (HTTP 403)", text)
            self.assertIn("오류: HTTP 404: 저장소 경로를 찾을 수 없습니다", text)
            self.assertLessEqual(len(put_paths(nexus)), 4)                  # 동시에 보낸 것까지만

    def test_folder_and_option_errors(self):
        rc, text = run_cli("upload", "--dir", self.tmp / "no-such", "--url", "http://127.0.0.1:1", "--repo", "r")
        self.assertEqual(rc, 1)
        self.assertIn("오류: 디렉토리가 없습니다: ", text)
        rc, text = self.upload("http://127.0.0.1:1", "--repo", "r")
        self.assertEqual(rc, 1)
        self.assertIn("오류: 업로드할 파일이 없습니다: ", text)
        self.maven()
        rc, text = self.upload("http://127.0.0.1:1", "--repo", "r", "--kinds", "maven,rpm")
        self.assertEqual(rc, 1)
        self.assertIn("오류: 알 수 없는 종류: rpm (가능: maven, npm, pypi, apt, docker)", text)
        rc, text = self.upload("http://127.0.0.1:1", "--repo", "r", "--kinds", "npm")
        self.assertEqual(rc, 1)
        self.assertIn("오류: 이 폴더에는 올릴 npm 패키지 이(가) 없습니다: ", text)
        rc, text = self.upload("http://127.0.0.1:1")
        self.assertEqual(rc, 1)
        self.assertIn("오류:   Maven / Gradle 라이브러리 → --repo (GUI: Maven repository)", text)
        self.assertIn("---- 실행 환경", text)

    def test_connection_failure(self):
        self.maven()
        rc, text = self.upload("http://127.0.0.1:1", "--repo", "maven-hosted", "--dry-run")
        self.assertEqual(rc, 1, text)
        self.assertIn("오류: Nexus 접속: 연결하지 못했습니다.", text)
        self.assertIn("오류: 시험 실행에서 1건이 실패했습니다. 아무것도 올리지 않았습니다.", text)


class NpmUpload(Base):
    def test_versions_tags_and_scoped_name(self):
        for v in ("2.0.0", "1.0.0", "3.0.0-rc.1"):
            self.npm("@scope/pkg", v, readme="# 읽어 보세요")
        with FakeServer(self.tmp / "nx", other_repos={"npm-hosted": "npm"}) as nexus:
            rc, text = self.upload(nexus.url, "--npm-repo", "npm-hosted")
            self.assertEqual(rc, 0, text)
            # 낮은 버전부터 올리고, prerelease 는 정식 latest 를 밀어내지 않는다
            self.assertEqual(nexus.npm_tags, [("1.0.0", "latest"), ("2.0.0", "latest"), ("3.0.0-rc.1", "sneakernet-older")])
            self.assertTrue(all(p == "/repository/npm-hosted/@scope%2fpkg" for p in put_paths(nexus)), put_paths(nexus))
            doc = nexus.npm_docs[("npm-hosted", "@scope/pkg")]
            data = (self.bundle / "_npm/@scope/pkg/pkg-2.0.0.tgz").read_bytes()
            dist = doc["versions"]["2.0.0"]["dist"]
            self.assertEqual(dist["shasum"], hashlib.sha1(data).hexdigest())
            self.assertEqual(dist["integrity"], "sha512-" + base64.b64encode(hashlib.sha512(data).digest()).decode())
            self.assertEqual(dist["tarball"], f"{nexus.url}/repository/npm-hosted/@scope/pkg/-/pkg-2.0.0.tgz")
            self.assertEqual(doc["versions"]["2.0.0"]["_id"], "@scope/pkg@2.0.0")
            self.assertEqual(doc["versions"]["2.0.0"]["readme"], "# 읽어 보세요")
            self.assertIn(("npm-hosted", "npm.publish", "@scope/pkg-2.0.0.tgz"), nexus.components)

            # 이미 있는 버전은 건너뛰고, latest(2.0.0) 보다 낮은 새 버전은 다른 태그로
            self.npm("@scope/pkg", "1.5.0")
            rc, text = self.upload(nexus.url, "--npm-repo", "npm-hosted")
            self.assertEqual(rc, 0, text)
            self.assertEqual(nexus.npm_tags[-1], ("1.5.0", "sneakernet-older"))
            self.assertEqual(doc["dist-tags"]["latest"], "2.0.0")
        self.assertEqual(self.paths("uploaded"), ["_npm/@scope/pkg/pkg-1.5.0.tgz"])
        self.assertEqual(len(self.result()["skipped"]), 3)
        self.assertTrue(all(r["detail"] == "이미 존재" for r in self.result()["skipped"]))

    def test_broken_tgz_fails_alone(self):
        self.npm("left", "1.0.0")
        bad = self.bundle / "_npm/broken/broken-1.0.0.tgz"
        bad.parent.mkdir(parents=True)
        bad.write_bytes(b"not a tgz")
        with FakeServer(self.tmp / "nx", other_repos={"npm-hosted": "npm"}) as nexus:
            rc, text = self.upload(nexus.url, "--npm-repo", "npm-hosted")
        self.assertEqual(rc, 1, text)
        self.assertEqual(self.paths("uploaded"), ["_npm/left/left-1.0.0.tgz"])
        failed = self.result()["failed"]
        self.assertEqual([r["path"] for r in failed], ["_npm/broken/broken-1.0.0.tgz"])
        self.assertIn("npm tgz 를 읽지 못했습니다 broken-1.0.0.tgz", failed[0]["detail"])


class PypiAndAptUpload(Base):
    def test_pypi_files_then_skip(self):
        self.pypi()
        with FakeServer(self.tmp / "nx", other_repos={"pypi-hosted": "pypi"}, allow_redeploy=False) as nexus:
            rc, text = self.upload(nexus.url, "--pypi-repo", "pypi-hosted")
            self.assertEqual(rc, 0, text)
            self.assertEqual(sorted(nexus.components), [("pypi-hosted", "pypi.asset", "demo-1.0-py3-none-any.whl"),
                                                        ("pypi-hosted", "pypi.asset", "demo-1.0.tar.gz")])
            self.assertIn("업로드 대상: Python 패키지 파일 2개", text)
            rc, text = self.upload(nexus.url, "--pypi-repo", "pypi-hosted")
        self.assertEqual(rc, 0, text)
        self.assertEqual(self.paths("skipped"), ["_pypi/demo-1.0-py3-none-any.whl", "_pypi/demo-1.0.tar.gz"])

    def test_apt_when_distribution_cannot_be_read(self):
        self.apt()
        with FakeServer(self.tmp / "nx", other_repos={"apt-hosted": "apt"}) as nexus:
            rc, text = self.upload(nexus.url, "--apt-repo", "apt-hosted")
            self.assertEqual(rc, 0, text)
            self.assertIn("저장소 'apt-hosted' 의 Distribution 을 읽지 못했습니다. Nexus 에서 'jammy' 인지 확인하세요.", text)
            self.assertEqual(sorted(c[2] for c in nexus.components), ["libc6_2.35_amd64.deb", "zip_3.0-12_amd64.deb"])
            self.assertIn("업로드 대상: Ubuntu 패키지 2개 (", text)
            self.assertIn("Ubuntu jammy) → ", text)
            rc, text = self.upload(nexus.url, "--apt-repo", "apt-hosted", "--dry-run")
            self.assertEqual(rc, 0, text)
            self.assertIn("  [확인 못함] 저장소 'apt-hosted' 의 Distribution 을 읽지 못했습니다.", text)


class MixedUpload(Base):
    def test_every_kind_goes_to_its_repository(self):
        self.maven()
        self.npm("left", "1.0.0")
        self.pypi()
        self.apt()
        repos = {"npm-hosted": "npm", "pypi-hosted": "pypi", "apt-hosted": "apt"}
        targets = ["--repo", "maven-hosted", "--npm-repo", "npm-hosted", "--pypi-repo", "pypi-hosted",
                   "--apt-repo", "apt-hosted"]
        with FakeServer(self.tmp / "nx", nexus_repo="maven-hosted", other_repos=repos,
                        apt_distributions={"apt-hosted": "jammy"}, auth=("admin", "pw")) as nexus:
            login = ["--user", "admin", "--password", "pw"]
            rc, text = self.upload(nexus.url, *targets, *login, "--dry-run")
            self.assertEqual(rc, 0, text)
            for line in ("  [확인] Nexus 접속: ", "  [확인] 로그인: 계정 'admin'", "  [확인] 저장소 'maven-hosted': maven2 hosted",
                         "  [확인] 저장소 'npm-hosted': npm hosted", "  [확인] 저장소 'pypi-hosted': pypi hosted",
                         "  [확인] 저장소 'apt-hosted': apt hosted", "  [확인] 저장소 'apt-hosted' 의 Distribution: jammy",
                         "시험 실행 통과: 아무것도 올리지 않았습니다."):
                self.assertIn(line, text)
            self.assertEqual(put_paths(nexus), [])
            self.assertFalse([p for m, p in nexus.requests if m == "POST"])

            rc, text = self.upload(nexus.url, *targets, *login)
            self.assertEqual(rc, 0, text)
            self.assertEqual(len(nexus.put_log), 5)
            self.assertEqual(sorted(c[:2] for c in nexus.components),
                             [("apt-hosted", "apt.asset")] * 2 + [("npm-hosted", "npm.publish")]
                             + [("pypi-hosted", "pypi.asset")] * 2)
            self.assertIn("완료: 업로드 10, 건너뜀 0, 실패 0", text)
            self.assertIn(f"deb [signed-by=/usr/share/keyrings/nexus-apt.gpg] {nexus.url}/repository/apt-hosted/ jammy main",
                          text)

            # 종류를 고르면 그 종류만 올리고 다른 대상은 묻지 않는다
            nexus.requests.clear()
            rc, text = self.upload(nexus.url, "--pypi-repo", "pypi-hosted", *login, "--kinds", "pypi")
            self.assertEqual(rc, 0, text)
            self.assertNotIn("npm", text)
            self.assertEqual(put_paths(nexus), [])

    def test_missing_targets_are_listed_together(self):
        self.maven()
        self.npm("left", "1.0.0")
        self.pypi()
        self.apt()
        (self.bundle / "_docker").mkdir()
        (self.bundle / "_docker/images.json").write_text(json.dumps(
            [{"name": "app", "tag": "1", "manifests": [{"digest": "sha256:0", "mediaType": "x", "platform": {}}]}]))
        rc, text = self.upload("http://127.0.0.1:1", "--repo", "maven-hosted")
        self.assertEqual(rc, 1)
        self.assertIn("오류: 이 폴더에 들어 있는 것 중 올릴 곳이 지정되지 않은 것이 있습니다.\n"
                      "오류:   npm 패키지 → --npm-repo (GUI: npm repository)\n"
                      "오류:   Python 패키지 → --pypi-repo (GUI: PyPI repository)\n"
                      "오류:   Ubuntu 패키지 → --apt-repo (GUI: APT repository)\n"
                      "오류:   Docker 이미지 → --docker-url (GUI: Docker registry address)", text)

    def test_docker_bundle_in_old_format(self):
        (self.bundle / "_docker").mkdir()
        (self.bundle / "_docker/images.json").write_text(json.dumps(
            [{"name": "app", "tag": "1", "manifests": [{"digest": "sha256:0", "mediaType": "x", "platform": {}}]}]))
        with FakeServer(self.tmp / "nx") as rest:
            rc, text = self.upload(rest.url, "--docker-url", "127.0.0.1:1", "--no-proxy")
        self.assertEqual(rc, 1, text)
        self.assertIn("오류: Docker 이미지 업로드 실패: ", text)
        self.assertIn("이전 형식(blobs 폴더)으로 받은 Docker 이미지입니다. 이미지를 다시 받으세요.", text)


if __name__ == "__main__":
    unittest.main()
