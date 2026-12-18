"""다운로드 캐시: Maven 프록시, 보강, Ubuntu, Docker 가 두 번째 실행에서 다시 받지 않는지."""
import os
import shutil
import sys
import tempfile
import threading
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
from snk.common import GAV, HttpClient, load_config, replace_file, select_platforms  # noqa: E402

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


def run_together(n: int, fn) -> list[BaseException]:
    """스레드 n 개가 Barrier 로 함께 출발해 fn(i) 를 부른다. 난 예외들을 돌려준다."""
    barrier = threading.Barrier(n)
    errors: list[BaseException] = []

    def go(i):
        barrier.wait()
        try:
            fn(i)
        except BaseException as e:   # noqa: BLE001
            errors.append(e)

    threads = [threading.Thread(target=go, args=(i,)) for i in range(n)]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    return errors


class ParallelWriteTests(Base):
    """같은 파일을 여러 스레드가 동시에 쓸 때 (Windows 의 os.replace 가 WinError 5 로 실패하던 경쟁)."""

    def test_replace_file_when_dest_is_held_open(self):
        dest = self.tmp / "a.pom"
        dest.write_bytes(b"same")
        tmp = self.tmp / ".a.pom.1.part"
        tmp.write_bytes(b"same")
        with open(dest, "rb"):   # Windows 에서는 열려 있는 파일 위로 os.replace 할 수 없다
            replace_file(tmp, dest)
        self.assertEqual(dest.read_bytes(), b"same")
        self.assertFalse(tmp.exists())

    @unittest.skipUnless(os.name == "nt", "열린 파일 위로 옮기지 못하는 것은 Windows 뿐")
    def test_replace_file_different_content_still_fails(self):
        dest = self.tmp / "a.pom"
        dest.write_bytes(b"old")
        tmp = self.tmp / ".a.pom.1.part"
        tmp.write_bytes(b"new")
        with open(dest, "rb"), self.assertRaises(PermissionError):
            replace_file(tmp, dest, attempts=2)
        self.assertEqual(dest.read_bytes(), b"old")
        self.assertFalse(tmp.exists())

    def test_replace_file_from_many_threads_while_reading(self):
        dest = self.tmp / "parent.pom"
        data = b"<project/>" * 2000
        stop = threading.Event()

        def reader():   # 보강의 parse_pom 처럼 다른 스레드가 같은 파일을 계속 읽는다
            while not stop.is_set():
                try:
                    dest.read_bytes()
                except OSError:
                    pass

        r = threading.Thread(target=reader)
        r.start()
        try:
            for rnd in range(30):
                def write(i):
                    tmp = self.tmp / f".parent.pom.{rnd}.{i}.part"
                    tmp.write_bytes(data)
                    replace_file(tmp, dest)
                self.assertEqual(run_together(12, write), [])
        finally:
            stop.set()
            r.join()
        self.assertEqual(dest.read_bytes(), data)
        self.assertEqual(list(self.tmp.glob("*.part")), [])

    def test_cache_put_and_copy_to_from_many_threads(self):
        key = self.cache.url_key("https://repo.example/com/example/parent/1.0/parent-1.0.pom")
        data = b"<project>parent</project>" * 500
        self.assertEqual(run_together(16, lambda i: self.cache.put("maven", key, data)), [])
        self.assertEqual(self.cache.read("maven", key), data)
        target = self.tmp / "stage" / "parent-1.0.pom"
        results = []
        self.assertEqual(run_together(16, lambda i: results.append(self.cache.copy_to("maven", key, target))), [])
        self.assertEqual(results, [True] * 16)
        self.assertEqual(target.read_bytes(), data)
        self.assertEqual([p for p in self.tmp.rglob("*.part")], [])

    def test_enrich_same_file_from_many_threads(self):
        repo = build_fake_repo(self.tmp / "repo")
        cfg = load_config()
        rel = "com/example/parent/1.0/parent-1.0.pom"
        for use_cache in (False, True):   # 처음엔 저장소에서, 두 번째는 캐시에서
            stage = self.tmp / f"stage-{use_cache}"
            with FakeServer(repo) as srv:
                e = enrich.Enricher(stage, [{"id": "fake", "url": srv.url + "/"}], HttpClient(retries=0),
                                    select_platforms(cfg, None), cfg["native_hints"], {}, workers=16,
                                    cache=self.cache if use_cache else None)
                results = []
                self.assertEqual(run_together(16, lambda i: results.append(e.fetch(rel, "pom"))), [])
                asked = [p for _, p in srv.requests]
            self.assertEqual(results, [True] * 16)
            self.assertEqual(asked.count("/" + rel), 1)   # 한 스레드만 받고 나머지는 기다렸다가 그것을 쓴다
            self.assertEqual((stage / rel).read_bytes(), (repo / rel).read_bytes())
            self.assertEqual(e.problems, [])
            self.assertEqual(list(stage.rglob("*.part")), [])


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
