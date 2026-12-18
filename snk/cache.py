"""다운로드 캐시: 한 번 받은 파일을 %LOCALAPPDATA%\\sneakernet\\cache 에 두고 다음 실행부터 다시 받지 않는다.

반입 폴더에는 이번 실행에 필요한 것만 들어가야 하므로 캐시를 Maven 로컬 저장소나 Gradle 캐시로 직접 쓰지 않는다.
mvn / gradle 은 `MavenProxy` (127.0.0.1 의 작은 HTTP 서버)를 저장소로 보고, 프록시가 캐시에 있는 파일은 디스크에서 주고
없는 것만 원래 저장소에서 받아 캐시에 넣는다. 그 밖의 다운로드(보강, npm tarball, Docker 블롭, Ubuntu .deb)는
각 모듈이 `Cache` 를 직접 쓴다.

바뀌지 않는 파일만 넣는다: Maven 은 maven-metadata 와 SNAPSHOT 을 빼고, 나머지는 내용의 해시(digest)로 찾는다.
"""
from __future__ import annotations

import os
import shutil
import threading
import time
import urllib.parse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from .common import BundlerError, HttpClient, log, replace_file


def default_dir() -> Path:
    if os.environ.get("SNEAKERNET_CACHE_DIR"):
        return Path(os.environ["SNEAKERNET_CACHE_DIR"])
    return Path(os.environ.get("LOCALAPPDATA") or Path.home() / "AppData" / "Local") / "sneakernet" / "cache"


def _safe_parts(text: str) -> list[str] | None:
    parts = [urllib.parse.unquote(p) for p in text.split("/") if p]
    if not parts or any(p in (".", "..") or any(c in p for c in '\\:*?"<>|') for p in parts):
        return None
    return parts


def maven_cacheable(url: str) -> bool:
    """바뀌지 않는 Maven 저장소 파일인가 (메타데이터, SNAPSHOT, 디렉토리 목록은 매번 새로 받는다)."""
    u = urllib.parse.urlsplit(url)
    name = u.path.rsplit("/", 1)[-1]
    return (u.scheme in ("http", "https") and not u.query and "." in name and "maven-metadata" not in name
            and "SNAPSHOT" not in u.path and not name.endswith(".lastUpdated"))


class Cache:
    """namespace/key 로 파일을 찾는 캐시. root 가 None 이면 아무것도 하지 않는다 (--no-cache)."""

    def __init__(self, root: Path | None):
        self.root = Path(root) if root else None
        self.lock = threading.Lock()
        self.hits = self.hit_bytes = self.stored = self.stored_bytes = 0

    @property
    def enabled(self) -> bool:
        return self.root is not None

    def path(self, namespace: str, key: str) -> Path | None:
        """key 는 '/' 로 나눈 상대 경로. 이상한 key 는 None (캐시하지 않는다)."""
        parts = _safe_parts(key) if self.root else None
        return self.root.joinpath(namespace, *parts) if parts else None

    def url_key(self, url: str) -> str:
        u = urllib.parse.urlsplit(url)
        return f"{u.netloc.replace(':', '_')}/{u.path}"

    def get(self, namespace: str, key: str) -> Path | None:
        p = self.path(namespace, key)
        if p is None or not p.is_file():
            return None
        with self.lock:
            self.hits += 1
            self.hit_bytes += p.stat().st_size
        return p

    def read(self, namespace: str, key: str) -> bytes | None:
        p = self.get(namespace, key)
        try:
            return p.read_bytes() if p else None
        except OSError:
            return None

    MISSING_DAYS = 30   # 저장소에 없던 파일은 이 기간이 지나면 다시 묻는다

    def known_missing(self, key: str) -> bool:
        """얼마 전 모든 저장소에 없다고 확인한 Maven 파일인가 (보강 단계가 매번 같은 것을 묻지 않도록)."""
        p = self.path("missing", key)
        try:
            return bool(p) and time.time() - p.stat().st_mtime < self.MISSING_DAYS * 86400
        except OSError:
            return False

    def mark_missing(self, key: str) -> None:
        self.put("missing", key, b"")

    def note(self, what: str, path: Path) -> None:
        """캐시를 직접 쓰는 곳(Docker 블롭)의 적중("hit") / 저장("stored")을 센다."""
        try:
            size = path.stat().st_size
        except OSError:
            return
        with self.lock:
            if what == "hit":
                self.hits += 1
                self.hit_bytes += size
            else:
                self.stored += 1
                self.stored_bytes += size

    def _commit(self, tmp: Path, dest: Path) -> None:
        size = tmp.stat().st_size
        replace_file(tmp, dest)   # 다른 스레드 / 다른 실행이 같은 파일을 넣고 있어도 견딘다
        if dest.is_relative_to(self.root / "missing"):
            return
        with self.lock:
            self.stored += 1
            self.stored_bytes += size

    def put(self, namespace: str, key: str, data: bytes) -> None:
        dest = self.path(namespace, key)
        if dest is None:
            return
        try:
            dest.parent.mkdir(parents=True, exist_ok=True)
            tmp = dest.with_name(f".{dest.name}.{threading.get_ident()}.part")
            tmp.write_bytes(data)
            self._commit(tmp, dest)
        except OSError as e:   # 캐시에 못 넣어도 받은 것은 쓴다
            log.debug("캐시에 넣지 못했습니다: %s (%s)", dest, e)

    def put_file(self, namespace: str, key: str, src: Path) -> None:
        dest = self.path(namespace, key)
        if dest is None or dest.is_file():
            return
        try:
            dest.parent.mkdir(parents=True, exist_ok=True)
            tmp = dest.with_name(f".{dest.name}.{threading.get_ident()}.part")
            shutil.copyfile(src, tmp)
            self._commit(tmp, dest)
        except OSError as e:
            log.debug("캐시에 넣지 못했습니다: %s (%s)", dest, e)

    def copy_to(self, namespace: str, key: str, target: Path) -> bool:
        """캐시에 있으면 target 으로 복사하고 True."""
        p = self.get(namespace, key)
        if p is None:
            return False
        target.parent.mkdir(parents=True, exist_ok=True)
        tmp = target.with_name(f".{target.name}.{threading.get_ident()}.part")
        try:   # 임시 파일에 복사한 뒤 옮긴다 (target 을 반쯤 쓴 채로 남기거나 다른 스레드와 겹쳐 쓰지 않게)
            shutil.copyfile(p, tmp)
            replace_file(tmp, target)
        except OSError:
            tmp.unlink(missing_ok=True)
            return False
        return True

    def summary(self) -> str | None:
        if not self.root:
            return None
        mib = lambda n: f"{n / 1048576:.1f} MiB"   # noqa: E731
        return (f"다운로드 캐시: 이전에 받은 파일 {self.hits}개({mib(self.hit_bytes)})는 다시 받지 않았고, "
                f"새로 받은 {self.stored}개({mib(self.stored_bytes)})를 넣었습니다 ({self.root})")


# ------------------------------------------------------------------ Maven 저장소 프록시

def cached_maven_get(cache: Cache, client: HttpClient, url: str) -> tuple[int, bytes]:
    """Maven 저장소 GET. 바뀌지 않는 파일은 캐시에서 주고, 새로 받은 200 응답은 캐시에 넣는다."""
    cacheable = cache.enabled and maven_cacheable(url)
    if cacheable and (data := cache.read("maven", cache.url_key(url))) is not None:
        return 200, data
    code, data = client.get(url)
    if cacheable and code == 200:
        cache.put("maven", cache.url_key(url), data)
    return code, data


def maven_cached(cache: Cache, url: str) -> bool:
    p = cache.path("maven", cache.url_key(url)) if maven_cacheable(url) else None
    return bool(p and p.is_file())


class MavenProxy:
    """mvn / gradle 이 저장소 대신 보는 HTTP 서버. /<scheme>/<host>/<path> → <scheme>://<host>/<path>.

    with 문으로 쓴다. `url(원래 주소)` 가 프록시를 거치는 주소를 준다.
    """

    def __init__(self, cache: Cache, client: HttpClient):
        self.cache, self.client = cache, client
        proxy = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, fmt, *args):   # 요청마다 찍지 않는다
                pass

            def _upstream(self) -> str | None:
                scheme, _, rest = self.path.lstrip("/").partition("/")
                if scheme not in ("http", "https") or not rest:
                    return None
                return f"{scheme}://{rest}"

            def _send(self, code: int, body: bytes, head_only: bool, length: int | None = None) -> None:
                self.send_response(code)
                self.send_header("Content-Type", "application/octet-stream")
                self.send_header("Content-Length", str(len(body) if length is None else length))
                self.end_headers()
                if not head_only:
                    self.wfile.write(body)

            def _handle(self, head_only: bool) -> None:
                url = self._upstream()
                if url is None:
                    return self._send(404, b"", head_only)
                cacheable = proxy.cache.enabled and maven_cacheable(url)
                p = proxy.cache.get("maven", proxy.cache.url_key(url)) if cacheable else None
                if p is not None:
                    try:
                        if head_only:
                            return self._send(200, b"", True, p.stat().st_size)
                        return self._send(200, p.read_bytes(), False)
                    except OSError:
                        pass
                try:   # HEAD 도 GET 으로 받는다 (길이를 알려 주려고. 곧 GET 할 파일이라 캐시에 넣어 둔다)
                    code, body = proxy.client.get(url)
                except BundlerError as e:
                    log.debug("프록시가 받지 못했습니다: %s", e)
                    return self._send(502, str(e).encode("utf-8", errors="replace"), head_only)
                if code == 200 and cacheable:
                    proxy.cache.put("maven", proxy.cache.url_key(url), body)
                self._send(code, body, head_only)

            def do_GET(self):
                self._handle(False)

            def do_HEAD(self):
                self._handle(True)

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.server.daemon_threads = True
        self.base = f"http://127.0.0.1:{self.server.server_address[1]}/"
        self.thread = threading.Thread(target=self.server.serve_forever, name="sneakernet-cache-proxy", daemon=True)

    def __enter__(self) -> "MavenProxy":
        self.thread.start()
        log.info("다운로드 캐시 사용: %s", self.cache.root)
        return self

    def __exit__(self, *exc) -> None:
        self.server.shutdown()
        self.server.server_close()

    def url(self, url: str) -> str:
        u = urllib.parse.urlsplit(url)
        if u.scheme not in ("http", "https") or url.startswith(self.base):
            return url
        return f"{self.base}{u.scheme}/{url.split('://', 1)[1]}"

    def repos(self, repos: list[dict]) -> list[dict]:
        return [{**r, "url": self.url(r["url"])} for r in repos]

    def unmap(self, text: str) -> str:
        """로그에 찍힌 프록시 주소를 원래 저장소 주소로 되돌린다."""
        return text.replace(self.base + "https/", "https://").replace(self.base + "http/", "http://")
