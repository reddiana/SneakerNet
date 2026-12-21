"""화면 프로그램 테스트: 창을 숨겨서 띄우고 창 메시지로 칸을 채우고 단추를 누른다 (gui_driver.py).

zip 을 푼 것과 같은 구조(Start sneakernet.exe + sneakernet/sneakernet.exe)로 복사해 가짜 저장소 / Nexus 를 상대로 돌린다.
"""
import json
import os
import shutil
import sys
import tempfile
import time
import unittest
import zipfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

from helpers import FakeServer, add_artifact, npm_tarball, write, write_repos_config  # noqa: E402

if os.name == "nt":
    from gui_driver import GUI_EXE, KINDS, Gui


@unittest.skipUnless(os.name == "nt" and GUI_EXE.is_file(), "화면 프로그램이 빌드되어 있지 않다 (cargo build --release)")
class GuiTest(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="gui-"))
        self.addCleanup(shutil.rmtree, self.tmp, ignore_errors=True)
        self.home = self.tmp / "program"
        (self.home / "sneakernet").mkdir(parents=True)
        self.exe = self.home / "Start sneakernet.exe"
        shutil.copy(GUI_EXE, self.exe)
        shutil.copy(GUI_EXE.with_name("sneakernet.exe"), self.home / "sneakernet" / "sneakernet.exe")
        self.appdata = self.tmp / "appdata"
        self.saved = self.appdata / "sneakernet" / "settings.json"

    def gui(self, *args, **env) -> Gui:
        g = Gui(self.appdata, *args, exe=self.exe, env={"HTTP_PROXY": "", "HTTPS_PROXY": "", **env})
        self.addCleanup(g.__exit__)
        return g

    def settings(self, **values) -> None:
        self.saved.parent.mkdir(parents=True, exist_ok=True)
        self.saved.write_text(json.dumps(values), encoding="utf-8")

    def bundle(self, name: str = "bundle") -> Path:
        root = self.home / name
        add_artifact(root, "com.example", "lib", "1.0")
        write(root, "_artifacts.csv", "path,size,origin\r\n")
        write(root, "_samples/00-app-maven/pom.xml", "<project/>")
        return root

    # ------------------------------------------------------------------ 화면

    def test_every_tab_has_its_fields(self):
        names = {"Maven / Gradle": "Maven repository", "npm": "npm repository", "Python (pip)": "PyPI repository",
                 "Ubuntu (apt)": "APT repository", "Docker images": "Docker registry address"}
        first = {"Maven / Gradle": "Single libraries", "Ubuntu (apt)": "Packages", "Docker images": "Images"}
        with self.gui() as g:
            self.assertEqual(g.selected(), ("Maven / Gradle", 1))
            self.assertTrue(g.find("static", "Version "))
            for kind in KINDS:
                g.open(kind, 1)
                self.assertTrue(g.field(first.get(kind, "Single packages")).enabled)
                self.assertTrue(g.button("Start download").enabled)
                self.assertIsNone(g.find("button", "Start upload"))
                self.assertTrue(g.button("linux-x86_64").checked)
                self.assertEqual(g.find("button", "windows-x86_64") is None, kind in ("Ubuntu (apt)", "Docker images"))
                g.open(kind, 2)
                self.assertTrue(g.field(names[kind]).enabled)
                self.assertEqual(g.find("button", "Skip files") is not None, kind == "Maven / Gradle")
            g.open("Maven / Gradle", 3)
            self.assertTrue(g.button("Start check").enabled)

    def test_advanced_options_open_and_scroll_in_a_small_window(self):
        with self.gui() as g:
            g.resize(900, 700)
            self.assertIsNone(g.find("button", "Keep the Maven"))
            log = next(c for c in g.controls() if c.cls == "richedit50w")
            g.button("Show advanced options").click()
            time.sleep(0.2)
            self.assertTrue(g.button("Keep the Maven / Gradle logs").checked)
            self.assertGreaterEqual(log.rect[3] - log.rect[1], 100)   # 로그창은 8줄을 지킨다
            start = g.button("Start download")
            page = g.controls()[[c.hwnd for c in g.controls()].index(start.hwnd)]
            self.assertGreater(page.rect[1], log.rect[1])   # 창 밖(스크롤해야 보이는 곳)
            g.button("Hide advanced options").click()
            time.sleep(0.2)
            self.assertIsNone(g.find("button", "Keep the Maven"))

    def test_settings_are_remembered_without_the_password(self):
        self.settings(url="http://nexus.old:1", apt_repo="apt-noble", jdk_version="21", maven_repos="https://a/x/\nhttps://b/")
        with self.gui() as g:
            g.open("Ubuntu (apt)", 2)
            self.assertEqual((g.field("Nexus address").text, g.field("APT repository").text), ("http://nexus.old:1", "apt-noble"))
            g.field("Nexus address").text = "http://nexus.new:2"
            g.field("Password").text = "secret-pw"
            g.open("npm", 2)
            self.assertEqual(g.field("Nexus address").text, "http://nexus.new:2")   # 같은 칸은 모든 탭에서 함께 바뀐다
        text = self.saved.read_text(encoding="utf-8")
        values = json.loads(text)
        self.assertEqual((values["url"], values["jdk_version"]), ("http://nexus.new:2", "21"))
        self.assertEqual(values["maven_repos"], "https://a/x/\nhttps://b/")
        self.assertNotIn("secret-pw", text)

    def test_wrong_input_is_explained(self):
        with self.gui() as g:
            g.button("Start download").click()
            self.assertIn("Nothing to download yet", g.message())
            g.field("Single libraries").text = "junit:junit:4.13.2\njunit 4.13"
            g.button("Start download").click()
            self.assertIn("not in the form group:artifact:version (or group:artifact:type:classifier:version):\n\njunit 4.13", g.message())
            g.field("Single libraries").text = "junit:junit:4.13.2"
            g.field("Extra repositories").text = "ftp://x"
            g.button("Start download").click()
            self.assertIn("is not a repository address:\n\nftp://x", g.message())
            g.field("Extra repositories").text = ""
            for system in ("linux-x86_64", "windows-x86_64"):
                g.button(system).check(False)
            g.button("Start download").click()
            self.assertIn("Tick at least one target system", g.message())
            g.open("Docker images", 1).button("Start download").click()
            self.assertIn("Type at least one image", g.message())
            g.open("Maven / Gradle", 2).button("Start upload").click()
            self.assertIn("Choose the folder that Step 1 created", g.message())
            g.field("Downloaded folder").text = str(self.tmp)
            g.button("Start upload").click()
            self.assertIn("Type the password", g.message())
            g.open("Docker images", 2).button("Start upload").click()
            self.assertIn("Fill in the Docker registry address", g.message())
            self.assertEqual(g.log, "")

    # ------------------------------------------------------------------ 실행

    def test_download_then_upload(self):
        site = self.tmp / "site"
        site.mkdir()
        (site / "left-1.0.0.tgz").write_bytes(npm_tarball("left", "1.0.0"))
        out = self.tmp / "한글 폴더" / "down"
        with FakeServer(site) as srv, FakeServer(self.tmp / "nexus", nexus_repo="maven-hosted", other_repos={"npm-hosted": "npm"},
                                                    auth=("admin", "pw&^ 1")) as nexus:
            write_repos_config(self.home / "sneakernet" / "repos.json", srv.url)
            lock = self.tmp / "package-lock.json"
            lock.write_text(json.dumps({"lockfileVersion": 3, "packages": {
                "": {}, "node_modules/left": {"version": "1.0.0", "resolved": srv.url + "/left-1.0.0.tgz"}}}))
            with self.gui() as g:
                g.open("npm", 1)
                g.field("package.json files").add(lock)
                g.button("Show advanced options").click()
                g.field("Download folder").text = str(out)
                g.button("Start download").click()
                log = g.finish()
                self.assertIn("npm 패키지 1개", log)
                self.assertIn(f"== Download finished: {out}", log)
                self.assertTrue(g.status.startswith("Download finished: "))
                self.assertTrue((out / "_npm" / "left" / "left-1.0.0.tgz").is_file())
                self.assertTrue(Path(f"{out}-work").is_dir())

                g.open("npm", 2)
                self.assertEqual(g.field("Downloaded folder").text, str(out))   # Step 1 의 폴더가 채워진다
                g.field("Nexus address").text = nexus.url.split("/repository")[0].rstrip("/")
                g.field("Password").text = "wrong"
                g.button("Clear log").click()
                g.button("Start upload").click()
                self.assertIn("== Failed (exit code", g.finish())
                self.assertTrue(g.status.startswith("Failed."))
                g.field("Password").text = "pw&^ 1"
                g.button("Clear log").click()
                time.sleep(0.1)
                g.button("Start upload").click()
                log = g.finish()
                self.assertIn("== Upload finished. Details are in ", log)
                self.assertNotIn("pw&^", log)
                self.assertTrue(Path(f"{out}-upload-npm-report.json").is_file())
        self.assertTrue(any(m == "PUT" and p.endswith("/left") for m, p in nexus.requests), nexus.requests)

    def test_hundreds_of_lines_and_failure(self):
        """명령줄 한도(32767자)를 넘는 입력도 전달되고, 모두 없는 것이면 실패로 보여 준다."""
        (self.tmp / "empty").mkdir()
        with FakeServer(self.tmp / "empty") as srv:
            write_repos_config(self.home / "sneakernet" / "repos.json", srv.url)
            with self.gui() as g:
                g.field("Single libraries").text = "\n".join(f"com.example.some.long.group:artifact-{i}:1.0.{i}" for i in range(900))
                g.button("Show advanced options").click()
                g.field("Download folder").text = str(self.tmp / "down")
                g.button("Start download").click()
                log = g.finish()
        self.assertIn("more arguments)", log)
        self.assertIn("오류: 이런 라이브러리는 없습니다: com.example.some.long.group:artifact-899:1.0.899", log)
        self.assertIn("== Failed (exit code 1) ==", log)

    def test_transfer_folder_opens_step_2(self):
        bundle = self.bundle()
        with FakeServer(self.tmp / "nexus", nexus_repo="maven-hosted", auth=("admin", "pw")) as nexus, self.gui() as g:
            self.assertEqual(g.selected(), ("Maven / Gradle", 2))
            self.assertEqual(Path(g.field("Downloaded folder").text), bundle)
            g.field("Nexus address").text = nexus.url.split("/repository")[0].rstrip("/")
            g.field("Password").text = "pw"
            g.button("Trial run").check()
            g.button("Start upload").click()
            self.assertIn("== Trial run passed. Nothing was uploaded.", g.finish())
            self.assertFalse([p for m, p in nexus.requests if m == "PUT"])
            g.open("Maven / Gradle", 3)
            self.assertEqual(Path(g.field("Sample projects folder").text), bundle / "_samples")

    def test_transfer_zip_starts_at_step_2(self):
        """다운로드 폴더 → 반입 zip → 푼 곳에서 실행. 파일 / 폴더 선택 창도 실제로 띄운다 (화면에 잠깐 보인다)."""
        pom = self.tmp / "pom.xml"
        pom.write_text("<project/>")
        down = self.tmp / "sneakernet-x"
        shutil.copytree(self.bundle(), down)
        shutil.rmtree(self.home / "bundle")
        (down / "_report.txt").write_text("x")
        dest = self.tmp / "usb" / "t.zip"
        dest.parent.mkdir()
        with self.gui() as g:
            g.button("Add file...").click()
            g.choose(pom)
            self.assertEqual(g.field("Project build files").items, [str(pom)])
            g.open("Maven / Gradle", 2).button("Choose...").click()
            g.choose(down)
            self.assertEqual(Path(g.field("Downloaded folder").text), down)
            g.open("Maven / Gradle", 1).button("Create transfer zip...").click()   # 이번에 받은 것이 없으니 폴더를 먼저 묻는다
            self.assertIn("finished download", g.choose(down))
            self.assertIn("transfer zip", g.choose(dest))
            self.assertIn("== Finished. Carry this file to the air-gapped network: ", g.finish())
        self.assertEqual(json.loads(self.saved.read_text(encoding="utf-8"))["zip_dir"], str(dest.parent))
        opened = self.tmp / "opened"
        with zipfile.ZipFile(dest) as z:
            z.extractall(opened)
        self.assertEqual(sorted(p.name for p in opened.iterdir()), ["READ ME FIRST.txt", "Start sneakernet.exe", "bundle", "sneakernet"])
        self.assertEqual((opened / "bundle/com/example/lib/1.0/lib-1.0.jar").read_bytes(), (down / "com/example/lib/1.0/lib-1.0.jar").read_bytes())
        self.exe = opened / "Start sneakernet.exe"
        with self.gui() as g:
            self.assertEqual(g.selected(), ("Maven / Gradle", 2))
            self.assertEqual(Path(g.field("Downloaded folder").text), opened / "bundle")

    def test_docker_bundle_opens_its_tab(self):
        write(self.home / "bundle", "_artifacts.csv", "")
        write(self.home / "bundle", "_docker/nginx_1_linux-amd64.tar", b"tar")
        with self.gui() as g:
            self.assertEqual(g.selected(), ("Docker images", 2))
        with self.gui("--step", "1") as g:
            self.assertEqual(g.selected()[1], 1)

    def test_stop(self):
        """하던 일을 멈추면 실패로 끝나고 다시 시작할 수 있다."""
        import socket
        with socket.create_server(("127.0.0.1", 0)) as silent:   # 받기만 하고 대답하지 않는 서버
            write_repos_config(self.home / "sneakernet" / "repos.json", f"http://127.0.0.1:{silent.getsockname()[1]}/")
            with self.gui() as g:
                g.field("Single libraries").text = "g:a:1"
                g.button("Start download").click()
                time.sleep(1)
                self.assertFalse(g.button("Start download").enabled)
                self.assertTrue(g.status.startswith("Running..."))
                g.button("Stop").click()
                self.assertIn("== Failed (exit code", g.finish(15))
                self.assertTrue(g.button("Start download").enabled)


if __name__ == "__main__":
    unittest.main()
