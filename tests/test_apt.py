"""Ubuntu(apt) 패키지 수집과 업로드 (가짜 Ubuntu 저장소, 가짜 Nexus)."""
import json
import shutil
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
sys.path.insert(0, str(HERE))

from helpers import FakeServer, build_fake_ubuntu, write_repos_config  # noqa: E402
from test_packages import run_cli  # noqa: E402
from snk import apt  # noqa: E402
from snk.common import BundlerError  # noqa: E402


class UnitTests(unittest.TestCase):
    def test_compare_versions_like_dpkg(self):
        order = ["1.0~rc1", "1.0", "1.0-1", "1.0-1ubuntu0.1", "1.0-1ubuntu1", "1.0a", "1.2.9", "1.2.10", "1:0.1"]
        for low, high in zip(order, order[1:]):
            self.assertLess(apt.compare_versions(low, high), 0, (low, high))
            self.assertGreater(apt.compare_versions(high, low), 0, (high, low))
        self.assertEqual(apt.compare_versions("0:1.0-0", "1.0"), 0)
        self.assertTrue(apt.satisfies("2.35-0ubuntu3.8", ">=", "2.34"))
        self.assertFalse(apt.satisfies("2.0", "<<", "2"))

    def test_release_and_spec(self):
        self.assertEqual(apt.release_codename("22.04.4", "noble"), "jammy")
        self.assertEqual(apt.release_codename(None, "jammy"), "jammy")
        self.assertEqual(apt.release_codename("Noble", "jammy"), "noble")
        with self.assertRaises(BundlerError):
            apt.release_codename("21.99", "jammy")
        self.assertEqual(apt.parse_spec("zip=3.0-12ubuntu0.1"), ("zip", "3.0-12ubuntu0.1"))
        with self.assertRaises(BundlerError):
            apt.parse_spec("zip unzip")

    def test_parse_relations(self):
        self.assertEqual(apt.parse_relations("libc6 (>= 2.34), awk | mawk:any, perl:any (>= 5)"),
                         [[("libc6", ">=", "2.34")], [("awk", None, None), ("mawk", None, None)],
                          [("perl", ">=", "5")]])


class AptTests(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="apt-"))
        self.addCleanup(shutil.rmtree, self.tmp, ignore_errors=True)
        self.out = self.tmp / "out"
        build_fake_ubuntu(self.tmp / "mirror", {
            "jammy": [
                {"Package": "zip", "Version": "3.0-12build2", "Depends": "libc6 (>= 2.34), libbz2-1.0",
                 "Recommends": "unzip"},
                {"Package": "unzip", "Version": "6.0-26"},
                {"Package": "libc6", "Version": "2.35-0ubuntu3", "Depends": "libgcc-s1, libcrypt1 (>= 1:4.4.10)"},
                {"Package": "libgcc-s1", "Version": "12.3.0-1"},
                {"Package": "libcrypt1", "Version": "1:4.4.27-1"},
                {"Package": "libbz2-1.0", "Version": "1.0.8-5build1"},
                {"Package": "mailer", "Version": "1.0", "Depends": "mail-transport-agent"},
                {"Package": "postfix", "Version": "3.6.4", "Provides": "mail-transport-agent"},
                {"Package": "oldy", "Version": "1.0", "Pre-Depends": "libold (<< 2)"},
                {"Package": "libold", "Version": "1.5"},
                {"Package": "libold", "Version": "2.1"},
                {"Package": "broken", "Version": "1.0", "Depends": "nothere (>= 1) | alsonot, libbz2-1.0"},
                {"Package": "docs", "Version": "1.0", "Architecture": "all"},
            ],
            "jammy-updates": [
                {"Package": "zip", "Version": "3.0-12ubuntu0.1", "Depends": "libc6 (>= 2.34), libbz2-1.0",
                 "Recommends": "unzip"},
                {"Package": "libc6", "Version": "2.35-0ubuntu3.8", "Depends": "libgcc-s1, libcrypt1 (>= 1:4.4.10)"},
            ],
        })

    def _config(self, srv) -> Path:
        cfg = json.loads(write_repos_config(self.tmp / "repos.json", srv.url).read_text())
        cfg["apt"] = {"mirror": srv.url + "/ubuntu/", "default_release": "jammy", "components": ["main"],
                      "pockets": ["", "-updates", "-security"]}   # -security 는 없다 (건너뛴다)
        (self.tmp / "repos.json").write_text(json.dumps(cfg))
        return self.tmp / "repos.json"

    def _collect(self, srv, *specs, extra=()):
        argv = ["collect", "--out", self.out, "--repos-config", self._config(srv), "--no-proxy",
                "--ubuntu-release", "22.04.4", *extra]
        for s in specs:
            argv += ["--apt", s]
        return run_cli(*argv)

    def debs(self) -> list[str]:
        return sorted(f.name for f in (self.out / "_apt").glob("*.deb"))

    def test_second_collect_uses_download_cache(self):
        cache = ["--cache-dir", self.tmp / "cache"]
        with FakeServer(self.tmp / "mirror") as srv:
            rc, text = self._collect(srv, "zip", extra=cache)
            self.assertEqual(rc, 0, text)
            first = self.debs()
            shutil.rmtree(self.out)
            srv.requests.clear()
            rc, text = self._collect(srv, "zip", extra=cache)
            self.assertEqual(rc, 0, text)
            asked = [p for _, p in srv.requests]
        self.assertEqual(self.debs(), first)
        self.assertFalse([p for p in asked if p.endswith((".deb", ".xz"))], asked)   # Release 만 다시 받는다
        self.assertIn("이전에 받은 파일", text)

    def test_collect_with_dependencies_then_upload(self):
        with FakeServer(self.tmp / "mirror") as srv:
            rc, text = self._collect(srv, "zip", "mailer", "oldy", "docs")
        self.assertEqual(rc, 0, text)
        # 가장 높은 버전(-updates), 종속성 끝까지, Provides 로 채운 가상 패키지, 버전 조건에 맞는 낮은 버전, all 패키지
        self.assertEqual(self.debs(), [
            "docs_1.0_all.deb", "libbz2-1.0_1.0.8-5build1_amd64.deb", "libc6_2.35-0ubuntu3.8_amd64.deb",
            "libcrypt1_4.4.27-1_amd64.deb", "libgcc-s1_12.3.0-1_amd64.deb", "libold_1.5_amd64.deb",
            "mailer_1.0_amd64.deb", "oldy_1.0_amd64.deb", "postfix_3.6.4_amd64.deb", "zip_3.0-12ubuntu0.1_amd64.deb"])
        self.assertNotIn("unzip", " ".join(self.debs()))   # Recommends 는 고르지 않으면 받지 않는다
        info = json.loads((self.out / "_apt" / apt.INFO_FILE).read_text(encoding="utf-8"))
        self.assertEqual((info["release"], info["architectures"]), ("jammy", ["amd64"]))
        self.assertIn("Ubuntu 패키지 10개 (Ubuntu jammy, amd64)", text)

        with FakeServer(self.tmp / "nx", nexus_repo="maven-hosted", other_repos={"apt-hosted": "apt"},
                        apt_distributions={"apt-hosted": "jammy"}) as nexus:
            rc, text = run_cli("upload", "--dir", self.out, "--url", nexus.url, "--apt-repo", "apt-hosted",
                               "--dry-run", "--report", self.tmp / "r.json")
            self.assertEqual(rc, 0, text)
            self.assertIn("Distribution: jammy", text)
            self.assertEqual(nexus.components, [])
            rc, text = run_cli("upload", "--dir", self.out, "--url", nexus.url, "--apt-repo", "apt-hosted",
                               "--kinds", "apt", "--report", self.tmp / "r.json")
            self.assertEqual(rc, 0, text)
            self.assertEqual(sorted(c[2] for c in nexus.components), self.debs())
            self.assertTrue(all(c[:2] == ("apt-hosted", "apt.asset") for c in nexus.components))
            self.assertIn(f"deb [signed-by=/usr/share/keyrings/nexus-apt.gpg] {nexus.url}/repository/apt-hosted/ "
                          "jammy main", text)

    def test_recommends_on_request(self):
        with FakeServer(self.tmp / "mirror") as srv:
            rc, text = self._collect(srv, "zip", extra=["--apt-recommends"])
        self.assertEqual(rc, 0, text)
        self.assertIn("unzip_6.0-26_amd64.deb", self.debs())

    def test_missing_and_unresolvable(self):
        with FakeServer(self.tmp / "mirror") as srv:
            rc, text = self._collect(srv, "nosuch", "zip=9.9", "mail-transport-agent", "broken")
        self.assertEqual(rc, 2, text)   # 적은 것 중 일부가 실패해도 나머지는 받는다
        self.assertIn("오류: 이런 Ubuntu 패키지는 없습니다: nosuch (Ubuntu jammy, amd64)", text)
        self.assertIn("오류: 버전 9.9 은(는) 없습니다: zip=9.9", text)
        self.assertIn("3.0-12build2, 3.0-12ubuntu0.1", text)
        self.assertIn("오류: 종속성을 모두 채우지 못했습니다: broken", text)
        self.assertIn("nothere (>= 1) | alsonot", text)
        # 가상 패키지를 제공하는 것이 하나뿐이면 그것을 받는다
        self.assertIn("postfix_3.6.4_amd64.deb", self.debs())
        self.assertIn("broken_1.0_amd64.deb", self.debs())

    def test_all_missing_downloads_nothing(self):
        with FakeServer(self.tmp / "mirror") as srv:
            rc, text = self._collect(srv, "nosuch")
        self.assertEqual(rc, 1, text)
        self.assertIn("적은 것이 모두 저장소에 없어", text)
        self.assertFalse(self.out.exists())

    def test_unknown_release(self):
        with FakeServer(self.tmp / "mirror") as srv:
            rc, text = self._collect(srv, "zip", extra=["--ubuntu-release", "noble"])
        self.assertEqual(rc, 1, text)
        self.assertIn("noble 릴리스가 없습니다", text)

    def test_checksum_mismatch_is_a_problem(self):
        shutil.rmtree(self.tmp / "mirror")
        build_fake_ubuntu(self.tmp / "mirror", {"jammy": [{"Package": "zip", "Version": "3.0"}]}, corrupt="zip")
        with FakeServer(self.tmp / "mirror") as srv:
            rc, text = self._collect(srv, "zip")
        self.assertEqual(rc, 2, text)
        self.assertIn("체크섬이 색인과 다릅니다", text)
        self.assertEqual(self.debs(), [])

    def test_upload_refuses_other_distribution(self):
        with FakeServer(self.tmp / "mirror") as srv:
            self.assertEqual(self._collect(srv, "docs")[0], 0)
        with FakeServer(self.tmp / "nx", other_repos={"apt-hosted": "apt"},
                        apt_distributions={"apt-hosted": "noble"}) as nexus:
            rc, text = run_cli("upload", "--dir", self.out, "--url", nexus.url, "--apt-repo", "apt-hosted",
                               "--report", self.tmp / "r.json")
            self.assertEqual(rc, 1, text)
            self.assertIn("Distribution 은 'noble' 인데, 받은 Ubuntu 패키지는 'jammy' 용입니다", text)
            self.assertEqual(nexus.components, [])
            rc, text = run_cli("upload", "--dir", self.out, "--url", nexus.url, "--report", self.tmp / "r.json")
            self.assertEqual(rc, 1, text)
            self.assertIn("--apt-repo", text)


if __name__ == "__main__":
    unittest.main()
