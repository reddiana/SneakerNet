"""다운로드 캐시: Gradle(프록시)과 Docker 가 두 번째 실행에서 다시 받지 않는지. npm, Ubuntu 는 test_collect, test_apt 에 있다."""
import shutil
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
sys.path.insert(0, str(HERE))

from helpers import FakeRegistry, FakeServer, build_fake_repo, write_repos_config  # noqa: E402
from test_packages import run_cli  # noqa: E402

JAR = "com/example/lib-a/1.0/lib-a-1.0.jar"


class Base(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="cache-"))
        self.addCleanup(shutil.rmtree, self.tmp, ignore_errors=True)


@unittest.skipUnless(shutil.which("gradle"), "gradle 이 필요합니다")
class GradleCacheTests(Base):
    def test_repository_declared_in_build_goes_through_cache(self):
        repo = build_fake_repo(self.tmp / "repo")
        with FakeServer(repo) as srv:
            proj = self.tmp / "app"
            proj.mkdir()
            (proj / "build.gradle").write_text(
                "plugins { id 'java-library' }\n"
                f"repositories {{ maven {{ url = '{srv.url}/'; allowInsecureProtocol = true }} }}\n"
                "dependencies { implementation 'com.example:lib-a:1.0' }\n")
            (proj / "settings.gradle").write_text("rootProject.name = 'app'\n")
            cfg = write_repos_config(self.tmp / "repos.json", srv.url)
            args = ["collect", "--input", proj / "build.gradle", "--repos-config", cfg, "--platforms", "linux-x86_64",
                    "--no-cross", "--no-proxy", "--cache-dir", self.tmp / "cache"]
            rc, text = run_cli(*args, "--out", self.tmp / "o1")
            self.assertEqual(rc, 0, text)
            self.assertIn("/" + JAR, [p for _, p in srv.requests])
            srv.requests.clear()
            rc, text = run_cli(*args, "--out", self.tmp / "o2")
            self.assertEqual(rc, 0, text)
            asked = [p for _, p in srv.requests]
        self.assertTrue((self.tmp / "o2" / JAR).is_file(), text)
        # 저장소에 있는 파일은 다시 받지 않는다 (없는 파일을 묻는 404 는 캐시하지 않으므로 다시 묻는다)
        self.assertFalse([p for p in asked if (repo / p.lstrip("/")).is_file() and "maven-metadata" not in p], asked)


class DockerCacheTests(Base):
    def test_second_pull_reuses_blobs(self):
        with FakeRegistry() as hub:
            hub.add_image("app", "1", archs=("amd64",))
            args = ["collect", "--image", f"{hub.host}/app:1", "--platforms", "linux-x86_64", "--no-proxy",
                    "--cache-dir", self.tmp / "cache"]
            rc, text = run_cli(*args, "--out", self.tmp / "o1")
            self.assertEqual(rc, 0, text)
            first = (self.tmp / "o1/_docker/app_1_linux-amd64.tar").read_bytes()
            hub.blobs.clear()   # 레지스트리에 블롭이 없어도 캐시로 만든다
            rc, text = run_cli(*args, "--out", self.tmp / "o2")
            self.assertEqual(rc, 0, text)
            self.assertIn("이전에 받은 파일", text)
            self.assertEqual(len((self.tmp / "o2/_docker/app_1_linux-amd64.tar").read_bytes()), len(first))
            rc, text = run_cli(*args, "--out", self.tmp / "o3", "--no-cache")
            self.assertNotEqual(rc, 0, text)   # 캐시를 끄면 다시 받으려 한다


if __name__ == "__main__":
    unittest.main()
