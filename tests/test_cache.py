"""다운로드 캐시: Maven 프록시, 보강, Ubuntu, Docker 가 두 번째 실행에서 다시 받지 않는지."""
import shutil
import sys
import tempfile
import unittest
import urllib.request
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
sys.path.insert(0, str(HERE))

from helpers import FakeRegistry, FakeServer, build_fake_repo, write_repos_config  # noqa: E402
from test_packages import run_cli  # noqa: E402
from snk import enrich  # noqa: E402
from snk.cache import Cache, MavenProxy, maven_cacheable  # noqa: E402
from snk.common import GAV, HttpClient, load_config, select_platforms  # noqa: E402

JAR = "com/example/lib-a/1.0/lib-a-1.0.jar"


class Base(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="cache-"))
        self.addCleanup(shutil.rmtree, self.tmp, ignore_errors=True)
        self.cache = Cache(self.tmp / "cache")


class ProxyTests(Base):
    def test_cacheable(self):
        self.assertTrue(maven_cacheable("https://repo1/maven2/" + JAR))
        self.assertFalse(maven_cacheable("https://repo1/maven2/com/example/lib-a/maven-metadata.xml"))
        self.assertFalse(maven_cacheable("https://repo1/maven2/com/example/lib-a/1.0-SNAPSHOT/lib-a-1.0-SNAPSHOT.jar"))
        self.assertFalse(maven_cacheable("https://repo1/maven2/com/example/lib-a/"))

    def test_second_request_comes_from_cache(self):
        repo = build_fake_repo(self.tmp / "repo")
        (repo / "com/example/lib-a/maven-metadata.xml").write_text("<metadata/>")
        with FakeServer(repo) as srv, MavenProxy(self.cache, HttpClient(retries=0)) as proxy:
            base = proxy.url(srv.url + "/")
            self.assertTrue(base.startswith(proxy.base + "http/127.0.0.1"))
            get = lambda rel, method="GET": urllib.request.urlopen(  # noqa: E731
                urllib.request.Request(base + rel, method=method), timeout=10)
            first = get(JAR).read()
            self.assertEqual(first, (repo / JAR).read_bytes())
            with get(JAR, "HEAD") as resp:
                self.assertEqual(int(resp.headers["Content-Length"]), len(first))
            self.assertEqual(get(JAR).read(), first)
            get("com/example/lib-a/maven-metadata.xml").read()
            get("com/example/lib-a/maven-metadata.xml").read()
            with self.assertRaises(urllib.error.HTTPError) as cm:
                get("com/example/nope/1.0/nope-1.0.pom")
            self.assertEqual(cm.exception.code, 404)
            asked = [p for _, p in srv.requests]
        self.assertEqual(asked.count("/" + JAR), 1)                                   # 한 번만 받았다
        self.assertEqual(asked.count("/com/example/lib-a/maven-metadata.xml"), 2)    # 메타데이터는 매번
        self.assertIn(srv.url + "/" + JAR, proxy.unmap(f"Could not find in x ({base}{JAR})"))

    def test_enricher_uses_cache_without_network(self):
        repo = build_fake_repo(self.tmp / "repo")
        cfg = load_config()
        platforms = select_platforms(cfg, None)
        seeds = {GAV("com.example", "lib-a", "1.0")}

        def run(url: str, stage: Path):
            return enrich.Enricher(stage, [{"id": "fake", "url": url}], HttpClient(retries=0), platforms,
                                   cfg["native_hints"], {}, workers=2, cache=self.cache).run(set(seeds))

        with FakeServer(repo) as srv:
            url = srv.url + "/"
            run(url, self.tmp / "s1")
        self.assertGreater(self.cache.stored, 0)
        e = run(url, self.tmp / "s2")   # 서버가 없어도 캐시로 같은 결과
        files = lambda d: sorted(f.relative_to(d).as_posix() for f in d.rglob("*") if f.is_file())  # noqa: E731
        self.assertEqual(files(self.tmp / "s2"), files(self.tmp / "s1"))
        self.assertIn(JAR, files(self.tmp / "s2"))
        self.assertEqual(e.problems, [])
        self.assertGreater(self.cache.hits, 0)
        missing = list((self.tmp / "cache" / "missing").rglob("*"))
        self.assertTrue([m for m in missing if m.is_file()])   # 저장소에 없던 파일(.module 등)은 기억해 다시 묻지 않는다
        self.assertFalse(e.warnings, e.warnings)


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
