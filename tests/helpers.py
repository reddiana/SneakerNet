"""테스트 보조: 가짜 Maven 저장소 생성, 가짜 Nexus/저장소 HTTP 서버, 가짜 Docker 레지스트리, 가짜 mvn."""
from __future__ import annotations

import contextlib
import gzip
import hashlib
import io
import json
import os
import re
import subprocess
import sys
import tarfile
import threading
import uuid
import zipfile
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

# Rust 로 옮기는 중 (ADR 0002): SNEAKERNET_CLI 에 실행 파일 경로를 주면 같은 테스트를 그 실행 파일로 돌린다.
# 비어 있으면 지금처럼 Python 의 sneakernet.main 을 같은 프로세스에서 부른다.
# 옮기는 동안에는 SNEAKERNET_CLI_COMMANDS 에 옮긴 명령만 적는다 (예: upload). 나머지(예: 반입 폴더를 만드는 collect)는 Python 으로.
CLI_EXE = os.environ.get("SNEAKERNET_CLI", "")
CLI_COMMANDS = {c.strip() for c in os.environ.get("SNEAKERNET_CLI_COMMANDS", "").split(",") if c.strip()}


def _uses_exe(args: list[str]) -> bool:
    return bool(CLI_EXE) and (not CLI_COMMANDS or bool(set(args[:1]) & CLI_COMMANDS))


def cli_command(command: str = "") -> list[str]:
    """CLI 를 별도 프로세스로 띄우는 명령."""
    return [CLI_EXE] if _uses_exe([command]) else [sys.executable, str(ROOT / "sneakernet.py")]


def run_cli(*argv, stderr: bool = True, env: dict[str, str] | None = None) -> tuple[int, str]:
    """CLI 를 실행하고 (종료 코드, 출력). stderr 가 참이면 표준 오류도 뒤에 붙인다.

    표준 입력은 터미널이 아니다 (GUI 에서 띄울 때와 같다). env 는 이번 실행에만 더할 환경 변수.
    """
    args = [str(a) for a in argv]
    if _uses_exe(args):
        done = subprocess.run([CLI_EXE, *args], capture_output=True, encoding="utf-8", errors="replace",
                              stdin=subprocess.DEVNULL, env={**os.environ, **(env or {})})
        return done.returncode, done.stdout + (done.stderr if stderr else "")
    import logging
    import sneakernet
    from unittest import mock
    logging.root.handlers.clear()   # 앞 실행의 출력 대상(StringIO)에 붙은 로그 처리기를 떼어, 이번 출력으로 받는다
    out, err = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err if stderr else io.StringIO()), \
            mock.patch.dict(os.environ, env or {}), mock.patch.object(sys, "stdin", io.StringIO()):
        rc = sneakernet.main(args)
    return rc, out.getvalue() + err.getvalue()


POM_NS = 'xmlns="http://maven.apache.org/POM/4.0.0"'


def jar_bytes(label: str) -> bytes:
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w") as z:
        z.writestr("META-INF/MANIFEST.MF", "Manifest-Version: 1.0\n")
        z.writestr("label.txt", label)
    return buf.getvalue()


def write(root: Path, rel: str, data: bytes | str) -> None:
    path = root / rel
    path.parent.mkdir(parents=True, exist_ok=True)
    if isinstance(data, str):
        data = data.encode("utf-8")
    path.write_bytes(data)
    (root / (rel + ".sha1")).write_text(hashlib.sha1(data).hexdigest(), encoding="ascii")


def pom(group, artifact, version, *, parent=None, packaging=None, deps=(), props=None, imports=()) -> str:
    parent_xml = ""
    if parent:
        parent_xml = (f"<parent><groupId>{parent[0]}</groupId><artifactId>{parent[1]}</artifactId>"
                      f"<version>{parent[2]}</version></parent>")
    props_xml = "".join(f"<{k}>{v}</{k}>" for k, v in (props or {}).items())
    deps_xml = "".join(f"<dependency><groupId>{g}</groupId><artifactId>{a}</artifactId><version>{v}</version></dependency>"
                       for g, a, v in deps)
    imports_xml = "".join(
        f"<dependency><groupId>{g}</groupId><artifactId>{a}</artifactId><version>{v}</version>"
        f"<type>pom</type><scope>import</scope></dependency>" for g, a, v in imports)
    dm = f"<dependencyManagement><dependencies>{imports_xml}</dependencies></dependencyManagement>" if imports else ""
    return (f'<?xml version="1.0"?><project {POM_NS}><modelVersion>4.0.0</modelVersion>{parent_xml}'
            f"<groupId>{group}</groupId><artifactId>{artifact}</artifactId><version>{version}</version>"
            f"{'<packaging>' + packaging + '</packaging>' if packaging else ''}"
            f"<properties>{props_xml}</properties>{dm}<dependencies>{deps_xml}</dependencies></project>")


def add_artifact(root: Path, g, a, v, *, jar=True, **pom_kwargs) -> None:
    base = f"{g.replace('.', '/')}/{a}/{v}/{a}-{v}"
    write(root, base + ".pom", pom(g, a, v, **pom_kwargs))
    if jar:
        write(root, base + ".jar", jar_bytes(f"{g}:{a}:{v}"))


def build_fake_repo(root: Path) -> Path:
    """lib-a → lib-b:1.0, lib-c → lib-b:2.0 (버전 충돌), parent/BOM, .module, 네이티브 classifier 를 가진 저장소."""
    root.mkdir(parents=True, exist_ok=True)
    add_artifact(root, "com.example", "parent", "1.0", jar=False, packaging="pom", props={"bom.version": "1.0"})
    add_artifact(root, "com.example", "bom", "1.0", jar=False, packaging="pom")
    add_artifact(root, "com.example", "lib-b", "1.0", parent=("com.example", "parent", "1.0"))
    add_artifact(root, "com.example", "lib-b", "2.0", parent=("com.example", "parent", "1.0"))
    add_artifact(root, "com.example", "lib-a", "1.0", parent=("com.example", "parent", "1.0"),
                 deps=[("com.example", "lib-b", "1.0")], imports=[("com.example", "bom", "${bom.version}")])
    add_artifact(root, "com.example", "lib-c", "1.0", deps=[("com.example", "lib-b", "2.0")])

    b2 = "com/example/lib-b/2.0/lib-b-2.0"
    write(root, b2 + ".module", json.dumps({
        "formatVersion": "1.1",
        "variants": [
            {"name": "apiElements", "files": [{"name": "lib-b-2.0.jar", "url": "lib-b-2.0.jar"}]},
            {"name": "linuxNatives", "files": [{"name": "lib-b-2.0-natives-linux.jar", "url": "lib-b-2.0-natives-linux.jar"}]},
            {"name": "macNatives", "files": [{"name": "lib-b-2.0-natives-macos.jar", "url": "lib-b-2.0-natives-macos.jar"}]},
            {"name": "sourcesElements", "attributes": {"org.gradle.category": "documentation"},
             "files": [{"name": "lib-b-2.0-sources.jar", "url": "lib-b-2.0-sources.jar"}]},
        ]}))
    for suffix in ("-natives-linux", "-natives-macos", "-sources"):
        write(root, f"{b2}{suffix}.jar", jar_bytes(suffix))

    add_artifact(root, "io.netty", "netty-tcnative-boringssl-static", "2.0.0")
    for cls in ("linux-x86_64", "windows-x86_64", "osx-x86_64"):
        write(root, f"io/netty/netty-tcnative-boringssl-static/2.0.0/netty-tcnative-boringssl-static-2.0.0-{cls}.jar",
              jar_bytes(cls))
    return root


class FakeServer:
    """로컬 디렉토리를 Maven 저장소 겸 (선택적으로) Nexus 처럼 서빙하는 HTTP 서버."""

    def __init__(self, root: Path, *, nexus_repo: str | None = None, allow_redeploy: bool = True,
                 auth: tuple[str, str] | None = None, other_repos: dict[str, str] | None = None,
                 apt_distributions: dict[str, str] | None = None, fail: dict[str, int] | None = None,
                 flaky: set[str] | None = None, repos_status: int = 200):
        self.root = root
        self.fail = dict(fail or {})        # 이 글자로 끝나는 경로의 PUT / POST 는 늘 이 상태 코드
        self.flaky = set(flaky or ())       # 이 글자로 끝나는 경로의 첫 PUT 은 503
        self.repos_status = repos_status    # 저장소 목록 조회의 응답 (403 이면 권한 없음)
        self.apt_distributions = apt_distributions or {}   # apt hosted 저장소 이름 → distribution
        self.nexus_repo = nexus_repo
        self.other_repos = other_repos or {}          # {저장소 이름: 형식} (npm, pypi)
        self.components: list[tuple[str, str, str]] = []   # components API 로 받은 (저장소, 필드, 파일 이름)
        self.npm_docs: dict[tuple[str, str], dict] = {}     # npm publish 로 받은 (저장소, 이름) → 패키지 정보
        self.npm_tags: list[tuple[str, str]] = []            # publish 마다 받은 (버전, 태그)
        self.allow_redeploy = allow_redeploy
        self.auth = auth
        self.put_log: list[str] = []
        self.requests: list[tuple[str, str]] = []
        outer = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *a):  # 조용히
                pass

            def _check_auth(self) -> bool:
                if not outer.auth:
                    return True
                import base64
                expected = "Basic " + base64.b64encode(f"{outer.auth[0]}:{outer.auth[1]}".encode()).decode()
                if self.headers.get("Authorization") == expected:
                    return True
                self.send_response(401)
                self.send_header("WWW-Authenticate", 'Basic realm="fake"')
                self.send_header("Content-Length", "0")
                self.end_headers()
                return False

            def _npm_name(self) -> tuple[str, str] | None:
                """npm 저장소의 패키지 정보 경로면 (저장소, 이름)."""
                from urllib.parse import unquote
                m = re.match(r"/repository/([^/]+)/(@[^/]+%2[fF][^/]+|[^@/][^/]*)$", self.path)
                if m and outer.other_repos.get(m.group(1)) == "npm":
                    return m.group(1), unquote(m.group(2))
                return None

            def _file_for(self) -> Path | None:
                path = self.path.split("?")[0]
                if outer.nexus_repo:
                    prefix = f"/repository/{outer.nexus_repo}/"
                    if not path.startswith(prefix):
                        return None
                    path = "/" + path[len(prefix):]
                return outer.root / path.lstrip("/")

            def _injected(self, name: str = "") -> bool:
                """시험용으로 정한 실패를 돌려줬으면 True."""
                key = name or self.path
                for end, status in outer.fail.items():
                    if key.endswith(end):
                        self._send(status, b"injected failure")
                        return True
                for end in list(outer.flaky):
                    if key.endswith(end):
                        outer.flaky.discard(end)
                        self._send(503, b"try again")
                        return True
                return False

            def _send(self, status: int, body: bytes = b"", ctype="application/octet-stream", head=False):
                self.send_response(status)
                self.send_header("Content-Type", ctype)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                if not head:
                    self.wfile.write(body)

            def do_GET(self, head=False):
                outer.requests.append((self.command, self.path))
                if not self._check_auth():
                    return
                if self.path.startswith("/service/rest/v1/status"):
                    return self._send(200, b"", head=head)
                m = re.match(r"/service/rest/v1/repositories/apt/hosted/([^/?]+)$", self.path)
                if m:
                    dist = outer.apt_distributions.get(m.group(1))
                    if dist is None:
                        return self._send(404, b"", head=head)
                    body = json.dumps({"name": m.group(1), "format": "apt", "apt": {"distribution": dist}}).encode()
                    return self._send(200, body, "application/json", head)
                if self.path.startswith("/service/rest/v1/repositories") and outer.repos_status != 200:
                    return self._send(outer.repos_status, b"forbidden", head=head)
                if self.path.startswith("/service/rest/v1/repositories"):
                    repos = [{"name": outer.nexus_repo or "none", "format": "maven2", "type": "hosted"}]
                    repos += [{"name": n, "format": f, "type": "hosted"} for n, f in outer.other_repos.items()]
                    body = json.dumps(repos).encode()
                    return self._send(200, body, "application/json", head)
                npm_key = self._npm_name()
                if npm_key:
                    doc = outer.npm_docs.get(npm_key)
                    if doc is None:
                        return self._send(404, b"not found", head=head)
                    return self._send(200, json.dumps(doc).encode(), "application/json", head)
                f = self._file_for()
                if f is not None and f.is_file():
                    return self._send(200, f.read_bytes(), head=head)
                if f is not None and (f / "index.html").is_file():   # PyPI simple 색인
                    return self._send(200, (f / "index.html").read_bytes(), "text/html", head)
                self._send(404, b"not found", head=head)

            def do_POST(self):
                outer.requests.append(("POST", self.path))
                data = self.rfile.read(int(self.headers.get("Content-Length", 0)))
                if not self._check_auth():
                    return
                m = re.match(r"/service/rest/v1/components\?repository=([^&]+)$", self.path)
                part = re.search(rb'name="([^"]+)"; filename="([^"]+)"', data)
                if not m or m.group(1) not in outer.other_repos or not part:
                    return self._send(404, b"no repo")
                if self._injected(part.group(2).decode()):
                    return
                item = (m.group(1), part.group(1).decode(), part.group(2).decode())
                if item in outer.components and not outer.allow_redeploy:
                    return self._send(400, b"Repository does not allow updating assets: " + m.group(1).encode())
                outer.components.append(item)
                self._send(204)

            def do_HEAD(self):
                self.do_GET(head=True)

            def do_PUT(self):
                outer.requests.append(("PUT", self.path))
                length = int(self.headers.get("Content-Length", 0))
                data = self.rfile.read(length)
                if not self._check_auth():
                    return
                if self._injected():
                    return
                npm_key = self._npm_name()
                if npm_key:   # npm publish: 패키지 정보 + base64 tgz 를 한 번에 받는다
                    import base64
                    body = json.loads(data)
                    (version, manifest), = body["versions"].items()
                    (fname, att), = body["_attachments"].items()
                    assert base64.b64decode(att["data"]) and manifest["dist"]["shasum"], "tgz 가 비었다"
                    doc = outer.npm_docs.setdefault(npm_key, {"name": npm_key[1], "versions": {}, "dist-tags": {}})
                    if version in doc["versions"]:
                        return self._send(403, b"cannot modify pre-existing version")
                    doc["versions"][version] = manifest
                    doc["dist-tags"].update(body["dist-tags"])
                    outer.npm_tags += [(version, t) for t in body["dist-tags"]]
                    outer.components.append((npm_key[0], "npm.publish", fname))
                    return self._send(201)
                f = self._file_for()
                if f is None:
                    return self._send(404, b"no repo")
                if f.exists() and not outer.allow_redeploy:
                    return self._send(400, b"Repository does not allow updating assets: " + (outer.nexus_repo or "").encode())
                f.parent.mkdir(parents=True, exist_ok=True)
                f.write_bytes(data)
                outer.put_log.append(self.path)
                self._send(201)

        self.httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.port = self.httpd.server_address[1]
        self.thread = threading.Thread(target=self.httpd.serve_forever, daemon=True)

    @property
    def url(self) -> str:
        return f"http://127.0.0.1:{self.port}"

    def __enter__(self):
        self.thread.start()
        return self

    def __exit__(self, *exc):
        self.httpd.shutdown()
        self.httpd.server_close()


def npm_tarball(name: str, version: str, readme: str = "") -> bytes:
    buf = io.BytesIO()
    files = {"package/package.json": json.dumps({"name": name, "version": version}).encode()}
    if readme:
        files["package/README.md"] = readme.encode("utf-8")
    with tarfile.open(fileobj=buf, mode="w:gz") as tar:
        for path, data in files.items():
            info = tarfile.TarInfo(path)
            info.size = len(data)
            tar.addfile(info, io.BytesIO(data))
    return buf.getvalue()


def wheel_bytes(name: str, version: str, requires=()) -> bytes:
    info = f"{name}-{version}.dist-info"
    meta = f"Metadata-Version: 2.1\nName: {name}\nVersion: {version}\n" + "".join(f"Requires-Dist: {r}\n" for r in requires)
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w") as z:
        z.writestr(f"{name}/__init__.py", "")
        z.writestr(f"{info}/METADATA", meta)
        z.writestr(f"{info}/WHEEL", "Wheel-Version: 1.0\nGenerator: test\nRoot-Is-Purelib: true\nTag: py3-none-any\n")
        z.writestr(f"{info}/RECORD", "")
    return buf.getvalue()


def build_fake_pypi(root: Path, wheels: dict[str, tuple[str, tuple]]) -> None:
    """root/simple/<이름>/ 에 색인과 wheel 을 만든다. wheels: {이름: (버전, 의존성들)}."""
    for name, (version, requires) in wheels.items():
        d = root / "simple" / name
        d.mkdir(parents=True, exist_ok=True)
        filename = f"{name}-{version}-py3-none-any.whl"
        (d / filename).write_bytes(wheel_bytes(name, version, requires))
        (d / "index.html").write_text(f'<html><body><a href="{filename}">{filename}</a></body></html>', encoding="utf-8")


def build_fake_ubuntu(root: Path, suites: dict[str, list[dict]], arch: str = "amd64", corrupt: str = "") -> None:
    """root/ubuntu 아래에 Ubuntu 저장소 흉내. suites: {'jammy': [패키지 필드 dict, ...], 'jammy-updates': [...]}.

    .deb 는 내용만 다른 가짜 바이트다 (수집은 .deb 를 열지 않는다). corrupt 로 이름을 주면 그 .deb 만 색인과 다르게 둔다.
    """
    import hashlib
    import lzma
    base = root / "ubuntu"
    for suite, pkgs in suites.items():
        stanzas = []
        for fields in pkgs:
            name, version = fields["Package"], fields["Version"]
            pkg_arch = fields.get("Architecture", arch)
            rel = f"pool/main/{name[0]}/{name}/{name}_{version.split(':')[-1]}_{pkg_arch}.deb"
            data = f"deb {name} {version}".encode()
            write(base, rel, data + (b"x" if name == corrupt else b""))
            entry = {"Architecture": pkg_arch, **fields, "Filename": rel, "Size": str(len(data)),
                     "SHA256": hashlib.sha256(data).hexdigest()}
            stanzas.append("\n".join(f"{k}: {v}" for k, v in entry.items()))
        packed = lzma.compress(("\n\n".join(stanzas) + "\n").encode())
        index_rel = f"main/binary-{arch}/Packages.xz"
        write(base, f"dists/{suite}/{index_rel}", packed)
        write(base, f"dists/{suite}/Release",
              f"Suite: {suite}\nSHA256:\n {hashlib.sha256(packed).hexdigest()} {len(packed):>16} {index_rel}\n")


def layer_tar(name: str, data: bytes) -> bytes:
    """파일 하나를 담은 (압축하지 않은) 레이어 tar."""
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w", format=tarfile.USTAR_FORMAT) as tf:
        info = tarfile.TarInfo(name)
        info.size = len(data)
        tf.addfile(info, io.BytesIO(data))
    return buf.getvalue()


def check_docker_archive(path: Path) -> list[str]:
    """docker load 가 하는 검사를 그대로 해 본다. 실패하면 AssertionError, 성공하면 RepoTags 를 돌려준다.

    - 옛 방식(manifest.json): Config 와 Layers 파일이 있고, 레이어를 풀었을 때의 sha256 이 설정의 rootfs.diff_ids 와 같아야 한다.
    - containerd 방식(oci-layout + index.json): index → 매니페스트 → 설정/레이어 블롭이 모두 있고 내용이 digest 와 같아야 한다.
    """
    with tarfile.open(path) as tf:
        files = {m.name: tf.extractfile(m).read() for m in tf.getmembers() if m.isfile()}
    blob = lambda digest: files["blobs/" + digest.replace(":", "/")]   # noqa: E731

    def same(digest: str, data: bytes) -> None:
        assert digest == "sha256:" + hashlib.sha256(data).hexdigest(), f"digest mismatch {digest}"

    assert json.loads(files["oci-layout"])["imageLayoutVersion"] == "1.0.0"
    for desc in json.loads(files["index.json"])["manifests"]:
        same(desc["digest"], blob(desc["digest"]))
        assert desc["size"] == len(blob(desc["digest"]))
        manifest = json.loads(blob(desc["digest"]))
        for d in [manifest["config"]] + manifest["layers"]:
            same(d["digest"], blob(d["digest"]))
    (legacy,) = json.loads(files["manifest.json"])
    config = json.loads(files[legacy["Config"]])
    diff_ids = config["rootfs"]["diff_ids"]
    assert len(diff_ids) == len(legacy["Layers"]), "layer count"
    for name, diff_id in zip(legacy["Layers"], diff_ids):
        data = files[name]
        raw = gzip.decompress(data) if data[:2] == b"\x1f\x8b" else data
        same(diff_id, raw)
        tarfile.open(fileobj=io.BytesIO(raw)).getmembers()   # 레이어가 tar 인지
    return legacy["RepoTags"]


class FakeRegistry:
    """메모리에 이미지를 담는 Docker 레지스트리 (v2 API 중 받기/올리기에 쓰는 부분만)."""

    def __init__(self, auth: tuple[str, str] | None = None):
        self.blobs: dict[str, bytes] = {}
        self.manifests: dict[tuple[str, str], tuple[str, bytes]] = {}
        self.auth = auth
        outer = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *a):
                pass

            def _send(self, status: int, body: bytes = b"", headers: dict | None = None):
                self.send_response(status)
                for k, v in (headers or {}).items():
                    self.send_header(k, v)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                if self.command != "HEAD":
                    self.wfile.write(body)

            def _route(self):
                data = self.rfile.read(int(self.headers.get("Content-Length", 0)))
                if outer.auth:
                    import base64
                    if self.headers.get("Authorization") != "Basic " + base64.b64encode(":".join(outer.auth).encode()).decode():
                        return self._send(401, b"", {"WWW-Authenticate": 'Basic realm="fake"'})
                path, _, query = self.path.partition("?")
                if path == "/v2/":
                    return self._send(200, b"{}")
                m = re.fullmatch(r"/v2/(.+)/(manifests|blobs)/(.+)", path)
                if not m:
                    return self._send(404)
                name, kind, ref = m.groups()
                if self.command in ("GET", "HEAD"):
                    if kind == "manifests" and (name, ref) in outer.manifests:
                        media, body = outer.manifests[(name, ref)]
                        return self._send(200, body, {"Content-Type": media})
                    if kind == "blobs" and ref in outer.blobs:
                        return self._send(200, outer.blobs[ref])
                    return self._send(404)
                if self.command == "POST" and kind == "blobs" and ref == "uploads/":
                    return self._send(202, b"", {"Location": f"/v2/{name}/blobs/uploads/{uuid.uuid4().hex}"})
                if self.command == "PUT" and kind == "blobs":
                    digest = dict(p.split("=", 1) for p in query.split("&"))["digest"].replace("%3A", ":")
                    if "sha256:" + hashlib.sha256(data).hexdigest() != digest:
                        return self._send(400, b"digest mismatch")
                    outer.blobs[digest] = data
                    return self._send(201)
                if self.command == "PUT" and kind == "manifests":
                    doc = json.loads(data)
                    needed = [d["digest"] for d in [doc.get("config", {})] + doc.get("layers", []) if d.get("digest")]
                    if any(d not in outer.blobs for d in needed):
                        return self._send(400, b"blob unknown")
                    if any((name, e["digest"]) not in outer.manifests for e in doc.get("manifests", [])):
                        return self._send(400, b"manifest unknown")
                    media = self.headers.get("Content-Type")
                    outer.manifests[(name, ref)] = (media, data)
                    outer.manifests[(name, "sha256:" + hashlib.sha256(data).hexdigest())] = (media, data)
                    return self._send(201)
                self._send(405)

            do_GET = do_HEAD = do_POST = do_PUT = _route

        self.httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.port = self.httpd.server_address[1]
        self.thread = threading.Thread(target=self.httpd.serve_forever, daemon=True)

    @property
    def host(self) -> str:
        return f"127.0.0.1:{self.port}"

    def add_image(self, name: str, tag: str, archs=("amd64", "arm64")) -> dict[str, str]:
        """플랫폼별 이미지와 그 목록(index)을 넣는다. {arch: 매니페스트 digest} 를 돌려준다."""
        def blob(data: bytes) -> dict:
            digest = "sha256:" + hashlib.sha256(data).hexdigest()
            self.blobs[digest] = data
            return {"digest": digest, "size": len(data)}

        digests, entries = {}, []
        media = "application/vnd.oci.image.manifest.v1+json"
        for arch in archs:
            layers = [layer_tar(f"etc/{arch}", arch.encode()), layer_tar("etc/shared", b"shared")]
            config = json.dumps({"os": "linux", "architecture": arch, "rootfs": {
                "type": "layers", "diff_ids": ["sha256:" + hashlib.sha256(raw).hexdigest() for raw in layers]}}).encode()
            manifest = json.dumps({
                "schemaVersion": 2, "mediaType": media,
                "config": {"mediaType": "application/vnd.oci.image.config.v1+json", **blob(config)},
                "layers": [{"mediaType": "application/vnd.oci.image.layer.v1.tar+gzip", **blob(gzip.compress(raw, mtime=0))}
                           for raw in layers],
            }).encode()
            digest = "sha256:" + hashlib.sha256(manifest).hexdigest()
            self.manifests[(name, digest)] = (media, manifest)
            digests[arch] = digest
            entries.append({"mediaType": media, "digest": digest, "size": len(manifest),
                            "platform": {"os": "linux", "architecture": arch}})
        index_media = "application/vnd.oci.image.index.v1+json"
        index = json.dumps({"schemaVersion": 2, "mediaType": index_media, "manifests": entries}).encode()
        self.manifests[(name, tag)] = (index_media, index)
        return digests

    def __enter__(self):
        self.thread.start()
        return self

    def __exit__(self, *exc):
        self.httpd.shutdown()
        self.httpd.server_close()


def write_repos_config(path: Path, repo_url: str) -> Path:
    cfg = json.loads((Path(__file__).resolve().parent.parent / "repos.json").read_text(encoding="utf-8"))
    cfg["repositories"] = [{"id": "central", "url": repo_url + "/"}]
    path.write_text(json.dumps(cfg), encoding="utf-8")
    return path


FAKE_MVN = r'''#!/usr/bin/env python3
"""테스트용 가짜 mvn: 명령 구성을 검사하고, go-offline/tree 동작을 흉내 낸다."""
import os, re, shutil, sys
from pathlib import Path

args = sys.argv[1:]
if args == ["-version"]:
    print("Apache Maven 0.0.0 (fake)")
    sys.exit(0)
repo_src = Path(os.environ["FAKE_REPO_DIR"])
log = Path(os.environ["FAKE_MVN_LOG"])
with open(log, "a") as f:
    f.write(" ".join(args) + "\n")

m2 = next((Path(a.split("=", 1)[1]) for a in args if a.startswith("-Dmaven.repo.local=")), None)
pom = Path(args[args.index("-f") + 1])
goal = args[-1] if not args[-1].startswith("-") else next(a for a in args if ":" in a and not a.startswith("-"))
for a in args:
    if a.endswith(":go-offline") or a.endswith(":tree"):
        goal = a
assert "-s" in args and "-gs" in args and m2 is not None

def deps_of(pom_path):
    text = Path(pom_path).read_text()
    return re.findall(r"<dependency><groupId>([^<]+)</groupId><artifactId>([^<]+)</artifactId><version>([^<]+)</version>", text)

def rel(g, a, v, ext): return f"{g.replace('.', '/')}/{a}/{v}/{a}-{v}.{ext}"

def copy(g, a, v, seen):
    if (g, a, v) in seen: return
    seen.add((g, a, v))
    for ext in ("pom", "jar"):
        src = repo_src / rel(g, a, v, ext)
        if src.exists():
            dst = m2 / rel(g, a, v, ext)
            dst.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(src, dst)
            (dst.parent / "_remote.repositories").write_text("x")
            (dst.parent / (dst.name + ".lastUpdated")).write_text("x")
    pom_src = repo_src / rel(g, a, v, "pom")
    if pom_src.exists():
        text = pom_src.read_text()
        m = re.search(r"<parent><groupId>([^<]+)</groupId><artifactId>([^<]+)</artifactId><version>([^<]+)</version>", text)
        if m: copy(*m.groups(), seen)
        for d in deps_of(pom_src): copy(*d, seen)

if goal.endswith(":go-offline"):
    poms = [pom]
    text = pom.read_text()
    for mod in re.findall(r"<module>([^<]+)</module>", text):
        poms.append(pom.parent / mod / "pom.xml")
    seen = set()
    for p in poms:
        for d in deps_of(p): copy(*d, seen)
    (m2 / "org/apache/maven/plugins").mkdir(parents=True, exist_ok=True)
    sys.exit(0)

if goal.endswith(":tree"):
    out = Path(next(a.split("=", 1)[1] for a in args if a.startswith("-DoutputFile=")))
    lines = ["bundler.tmp:input:jar:1"]
    deps = deps_of(pom)
    for i, (g, a, v) in enumerate(deps):
        lines.append(("\\- " if i == len(deps) - 1 else "+- ") + f"{g}:{a}:jar:{v}:compile")
    extra = os.environ.get("FAKE_TREE_EXTRA")
    if extra: lines.append(extra)
    out.write_text("\n".join(lines) + "\n")
    sys.exit(0)

sys.exit(0)
'''
