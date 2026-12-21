"""공통 유틸리티: 설정 로딩, GAV, HTTP, 외부 명령 실행."""
from __future__ import annotations

import base64
import hashlib
import json
import logging
import os
import platform as _platform
import re
import shlex
import shutil
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request
from dataclasses import dataclass
from pathlib import Path

PKG_DIR = Path(__file__).resolve().parent
ROOT_DIR = PKG_DIR.parent
DEFAULT_REPOS_FILE = ROOT_DIR / "repos.json"

log = logging.getLogger("snk")

# 고정 버전: 플러그인 해석은 반드시 이 버전으로 수행해야 폐쇄망 검증과 수집 결과가 일치한다.
MAVEN_DEPENDENCY_PLUGIN = "org.apache.maven.plugins:maven-dependency-plugin:3.8.1"


class BundlerError(Exception):
    """사용자에게 메시지로 보여줄 오류."""


# --------------------------------------------------------------------------- GAV

def version_key(version: str):
    parts = re.split(r"[.\-_+]", version)
    return tuple((0, int(p), "") if p.isdigit() else (1, 0, p) for p in parts)


@dataclass(frozen=True, order=True)
class GAV:
    group: str
    artifact: str
    version: str

    def __str__(self) -> str:
        return f"{self.group}:{self.artifact}:{self.version}"

    @property
    def rel_dir(self) -> str:
        return f"{self.group.replace('.', '/')}/{self.artifact}/{self.version}"

    def file(self, ext: str = "jar", classifier: str | None = None) -> str:
        name = f"{self.artifact}-{self.version}"
        if classifier:
            name += f"-{classifier}"
        return f"{self.rel_dir}/{name}.{ext}"

    @classmethod
    def parse(cls, text: str) -> "GAV":
        parts = text.strip().split(":")
        if len(parts) != 3 or not all(p.strip() for p in parts):
            raise BundlerError(f"좌표 형식이 올바르지 않습니다 (group:artifact:version 이어야 함): {text!r}")
        return cls(*[p.strip() for p in parts])


# Maven 이 찍는 좌표의 type → (파일 확장자, 기본 classifier)
_MAVEN_TYPES = {"jar": ("jar", ""), "pom": ("pom", ""), "test-jar": ("jar", "tests"), "ejb-client": ("jar", "client"),
                "maven-plugin": ("jar", ""), "bundle": ("jar", ""), "ejb": ("jar", ""), "war": ("war", ""),
                "ear": ("ear", ""), "rar": ("rar", ""), "aar": ("aar", ""), "zip": ("zip", ""), "exe": ("exe", ""),
                "module": ("module", ""), "java-source": ("jar", "sources"), "javadoc": ("jar", "javadoc")}
_MAVEN_SCOPES = {"compile", "runtime", "test", "provided", "system", "import"}


def parse_coordinate(text: str) -> tuple[GAV, str | None]:
    """단일 좌표 → (GAV, 추가로 받을 파일의 저장소 경로 또는 None).

    받는 형식 (Maven 오류나 dependency:list 출력, Gradle 표기를 그대로 붙여 넣을 수 있게):
      g:a:v                       g:a:v:classifier[@ext]   (Gradle)
      g:a:type:v                  g:a:type:classifier:v    (Maven 이 찍는 형식, 끝에 :scope 가 붙어도 됨)
    classifier 나 jar 가 아닌 type 이 있으면 그 파일을 따로 받는다. 의존성은 같은 POM 을 쓰므로 GAV 로 해석한다.
    """
    raw = text.strip()
    body, at, ext = raw.partition("@")
    parts = [p.strip() for p in body.split(":")]
    if not all(parts) or (at and not ext.strip()):
        parts = []
    if len(parts) in (5, 6) and parts[-1] in _MAVEN_SCOPES:
        parts = parts[:-1]
    ftype, classifier = "", ""
    if len(parts) == 3:
        g, a, v = parts
    elif len(parts) == 4 and not ext and parts[2] in _MAVEN_TYPES:
        g, a, ftype, v = parts
    elif len(parts) == 4:
        g, a, v, classifier = parts
    elif len(parts) == 5 and not ext:
        g, a, ftype, classifier, v = parts
    else:
        raise BundlerError(f"좌표 형식이 올바르지 않습니다 (group:artifact:version 또는 "
                           f"group:artifact:type:classifier:version 이어야 함): {text!r}")
    gav = GAV(g, a, v)
    file_ext, default_cls = _MAVEN_TYPES.get(ftype, (ftype or "jar", ""))
    file_ext = ext.strip() or file_ext
    classifier = classifier or default_cls
    if not classifier and file_ext in ("jar", "pom"):
        return gav, None
    return gav, gav.file(file_ext, classifier or None)


# ------------------------------------------------------------------------ 설정

def load_config(path: str | Path | None = None) -> dict:
    cfg_path = Path(path) if path else DEFAULT_REPOS_FILE
    try:
        cfg = json.loads(cfg_path.read_text(encoding="utf-8"))
    except FileNotFoundError:
        raise BundlerError(f"저장소 설정 파일을 찾을 수 없습니다: {cfg_path}")
    except json.JSONDecodeError as e:
        raise BundlerError(f"저장소 설정 파일 JSON 오류 ({cfg_path}): {e}")
    repos = cfg.get("repositories") or []
    if not repos:
        raise BundlerError(f"설정 파일에 repositories 가 비어 있습니다: {cfg_path}")
    for r in repos:
        if not r.get("id") or not r.get("url"):
            raise BundlerError(f"repositories 항목에는 id 와 url 이 필요합니다: {r}")
        r["url"] = r["url"].rstrip("/") + "/"
    cfg.setdefault("platforms", {})
    cfg.setdefault("native_hints", [])
    cfg.setdefault("default_platforms", list(cfg["platforms"])[:1])
    return cfg


_REPO_URL_RE = re.compile(r"""https?://[^\s"'<>|^&?#@]+""", re.I)


def parse_repo_url(text: str) -> str:
    """사용자가 추가한 Maven 저장소 주소를 검사해 '/' 로 끝나게 돌려준다."""
    url = text.strip()
    if not _REPO_URL_RE.fullmatch(url):
        raise BundlerError(f"Maven 저장소 주소가 올바르지 않습니다: {url}\n"
                           "http:// 또는 https:// 로 시작하는 주소를 적으세요 (계정이 필요한 저장소는 지원하지 않습니다).")
    return url.rstrip("/") + "/"


def add_repositories(cfg: dict, urls: list[str] | None) -> list[dict]:
    """추가 저장소를 cfg["repositories"] 뒤에 붙인다 (기본 저장소를 먼저 찾는다). 새로 붙인 것만 돌려준다.

    "extra" 표시가 있는 저장소는 build.gradle 이 저장소를 따로 선언했어도 넣는다 (init-resolve.groovy).
    """
    repos = cfg["repositories"]
    known = {r["url"] for r in repos}
    added = []
    for text in urls or []:
        if not text.strip():
            continue
        url = parse_repo_url(text)
        if url in known:
            continue
        known.add(url)
        host = re.sub(r"[^A-Za-z0-9.\-]", "-", url.split("/")[2])
        added.append({"id": f"extra{len(added) + 1}-{host}", "url": url, "extra": True})
    repos += added
    return added


def select_platforms(cfg: dict, names: str | list[str] | None) -> list[dict]:
    if isinstance(names, str):
        names = [n.strip() for n in names.split(",") if n.strip()]
    names = names or cfg["default_platforms"]
    known = cfg["platforms"]
    result = []
    for n in names:
        if n not in known:
            raise BundlerError(f"알 수 없는 플랫폼 {n!r}. 사용 가능: {', '.join(known)}")
        result.append({"key": n, **known[n]})
    return result


def host_platform_key() -> str:
    os_name = {"linux": "linux", "win32": "windows", "darwin": "macos"}.get(sys.platform, sys.platform)
    machine = _platform.machine().lower()
    if machine in ("amd64", "x86_64"):
        arch = "x86_64"
    elif machine in ("arm64", "aarch64"):
        arch = "aarch64"
    else:
        arch = machine
    return f"{os_name}-{arch}"


# ----------------------------------------------------- 파일명 기반 플랫폼 필터

_ALL_OS_TOKENS = {"linux", "windows", "win", "win32", "win64", "macos", "osx", "mac", "darwin", "freebsd", "solaris"}
_ALL_ARCH_TOKENS = {"x86_64", "amd64", "x64", "aarch64", "aarch_64", "arm64", "x86", "i386", "i686",
                    "ppc64le", "ppc64", "s390x", "riscv64", "armv7", "arm"}


def file_matches_platforms(filename: str, platforms: list[dict]) -> bool:
    """파일명에 OS/CPU 토큰이 있으면 선택된 플랫폼에 해당할 때만 True. 토큰이 없으면 공통 파일로 본다."""
    stem = filename.lower().rsplit(".", 1)[0]
    tokens = set(re.split(r"[-.]", stem))
    os_found = tokens & _ALL_OS_TOKENS
    if os_found:
        wanted = {t for p in platforms for t in p.get("os_tokens", [])}
        if not (os_found & wanted):
            return False
    arch_found = tokens & _ALL_ARCH_TOKENS
    if arch_found:
        wanted = {t for p in platforms for t in p.get("arch_tokens", [])}
        if not (arch_found & wanted):
            return False
    return True


# --------------------------------------------------------------------- 파일 규칙

_JUNK_NAMES = {"_remote.repositories", "resolver-status.properties", ".DS_Store", "Thumbs.db"}
_JUNK_SUFFIXES = (".lastUpdated", ".part", ".tmp", ".sha1", ".md5", ".sha256", ".sha512")


def is_junk(name: str) -> bool:
    """Nexus 에 올리면 안 되거나 Nexus 가 스스로 만드는 파일."""
    return (name in _JUNK_NAMES or name.startswith("maven-metadata")
            or name.endswith(_JUNK_SUFFIXES))


def sha1_hex(data: bytes) -> str:
    return hashlib.sha1(data).hexdigest()


def _same_file_content(a: Path, b: Path) -> bool:
    try:
        return a.stat().st_size == b.stat().st_size and a.read_bytes() == b.read_bytes()
    except OSError:
        return False


def replace_file(tmp: Path, dest: Path, *, attempts: int = 5) -> None:
    """다 쓴 임시 파일 tmp 를 dest 로 옮긴다 (os.replace). 여러 스레드 / 프로세스가 같은 dest 를 쓸 때를 견딘다.

    Windows 에서는 다른 스레드가 같은 dest 를 막 옮기고 있거나 열어 두었으면 os.replace 가
    PermissionError(WinError 5) 로 실패한다. 그때 dest 가 이미 같은 내용이면 tmp 만 지우고 성공으로 치고,
    아니면 조금 기다렸다가 다시 시도한다. 끝내 안 되면 tmp 를 지우고 마지막 오류를 낸다.
    """
    for i in range(attempts):
        try:
            os.replace(tmp, dest)
            return
        except PermissionError:
            if _same_file_content(tmp, dest):
                tmp.unlink(missing_ok=True)
                return
            if i == attempts - 1:
                tmp.unlink(missing_ok=True)
                raise
            time.sleep(0.05 * (i + 1))


# -------------------------------------------------------------------------- HTTP

class HttpClient:
    """urllib 기반 HTTP 클라이언트. 5xx/네트워크 오류는 재시도하고, 그 외 상태 코드는 그대로 돌려준다."""

    def __init__(self, *, no_proxy: bool = False, user: str | None = None, password: str | None = None,
                 timeout: float = 60, retries: int = 3):
        handlers = [urllib.request.ProxyHandler({})] if no_proxy else []
        self.opener = urllib.request.build_opener(*handlers)
        self.timeout = timeout
        self.retries = retries
        self.auth_header = None
        self.server = ""   # 마지막 응답의 Server 헤더 (Nexus 는 여기에 버전을 담는다)
        if user is not None:
            token = base64.b64encode(f"{user}:{password or ''}".encode("utf-8")).decode("ascii")
            self.auth_header = f"Basic {token}"

    def request(self, method: str, url: str, *, data=None, headers: dict | None = None,
                body_factory=None) -> tuple[int, bytes]:
        """body_factory: 호출할 때마다 새 (본문, 길이) 를 돌려주는 함수(스트리밍 업로드 재시도용)."""
        last_exc: Exception | None = None
        for attempt in range(self.retries + 1):
            hdrs = {"User-Agent": "sneakernet/0.1"}
            if self.auth_header:
                hdrs["Authorization"] = self.auth_header
            if headers:
                hdrs.update(headers)
            body, closer = data, None
            if body_factory is not None:
                body, length, closer = body_factory()
                hdrs["Content-Length"] = str(length)
            req = urllib.request.Request(url, data=body, method=method, headers=hdrs)
            try:
                with self.opener.open(req, timeout=self.timeout) as resp:
                    self.server = resp.headers.get("Server") or ""
                    return resp.status, resp.read()
            except urllib.error.HTTPError as e:
                self.server = (e.headers.get("Server") if e.headers else "") or ""
                payload = e.read() if hasattr(e, "read") else b""
                if e.code >= 500 or e.code == 429:
                    last_exc = e
                else:
                    return e.code, payload
            except (urllib.error.URLError, TimeoutError, ConnectionError, OSError) as e:
                last_exc = e
            finally:
                if closer:
                    closer()
            if attempt < self.retries:
                time.sleep(min(2 ** attempt, 8))
        raise BundlerError(f"요청 실패 {method} {url}: {last_exc}")

    def get(self, url: str) -> tuple[int, bytes]:
        return self.request("GET", url)

    def head(self, url: str) -> int:
        return self.request("HEAD", url)[0]


# ------------------------------------------------------------------- 외부 명령

def find_tool(name: str, override: str | None = None) -> str:
    cmd = override or name
    found = shutil.which(cmd)
    if not found:
        raise BundlerError(f"실행 파일 '{cmd}' 을(를) PATH 에서 찾을 수 없습니다. "
                           f"설치하거나 --{name}-cmd 로 경로를 지정하세요.")
    return found


class Progress:
    """mvn / gradle 이 도는 동안 로그와 받은 파일 크기를 보고 진행 상황을 알려 준다.

    pattern 의 첫 그룹은 지금 해석 중인 항목의 번호(names 의 순번)다. names 가 없으면 받은 크기와 경과 시간만 보여 준다.
    """

    def __init__(self, label: str, dirs: list[Path], pattern: str | None = None, names: list[str] | None = None):
        self.label, self.dirs, self.names = label, dirs, names or []
        self.rx = re.compile(pattern, re.M) if pattern else None
        self.seen: set[int] = set()
        self.current: int | None = None
        self.start = time.monotonic()
        self.base = self._size()   # 이전 단계에서 이미 받은 것은 빼고 센다

    def _size(self) -> int:
        total = 0
        for d in self.dirs:
            for f in d.rglob("*") if d.exists() else ():
                try:
                    total += f.stat().st_size if f.is_file() else 0
                except OSError:
                    pass
        return total

    def feed(self, text: str) -> bool:
        """새로 늘어난 로그를 읽는다. 해석 중인 항목이 바뀌었으면 True."""
        changed = False
        for m in self.rx.finditer(text) if self.rx else ():
            i = int(m.group(1))
            if i != self.current:
                self.current, changed = i, True
                self.seen.add(i)
        return changed

    def message(self) -> str:
        secs = int(time.monotonic() - self.start)
        tail = f"받은 크기 {(self._size() - self.base) / 1024 / 1024:.1f} MiB, {secs // 60}분 {secs % 60:02d}초"
        if self.names and self.current is not None:
            done = max(len(self.seen) - 1, 0)
            name = self.names[self.current] if self.current < len(self.names) else f"#{self.current}"
            return f"{self.label} 좌표 {done}/{len(self.names)} 완료, 지금: {name} ({tail})"
        return f"{self.label} 진행 중 ({tail})"

    def restart(self) -> None:
        """같은 명령을 다시 돌릴 때 (받은 크기는 이어서 센다)."""
        self.seen.clear()
        self.current = None

    def finish(self, rc: int) -> None:
        size = (self._size() - self.base) / 1024 / 1024
        if rc == 0:
            log.info("%s 끝 (받은 크기 %.1f MiB)", self.label, size)
        else:
            log.info("%s 끝, 일부 실패 (종료 코드 %d, 받은 크기 %.1f MiB)", self.label, rc, size)


class Ticker:
    """오래 걸리는 반복 작업이 멈춘 것처럼 보이지 않도록, 일정 간격마다 "label k/N 완료 (경과 시간)" 을 INFO 로 찍는다.

    여러 스레드에서 step() 을 불러도 된다. total 은 하는 도중 늘어날 수 있다 (보강처럼 새로 찾은 것이 붙는 경우).
    """

    def __init__(self, label: str, total: int, every: float = 10.0):
        self.label, self.total, self.every = label, total, every
        self.done = 0
        self.start = self.last = time.monotonic()
        self.lock = threading.Lock()

    def step(self, n: int = 1) -> None:
        with self.lock:
            self.done += n
            now = time.monotonic()
            if now - self.last >= self.every:
                self.last = now
                log.info("%s", self.message())

    def add(self, n: int) -> None:
        with self.lock:
            self.total += n

    def message(self) -> str:
        secs = int(time.monotonic() - self.start)
        return f"{self.label} {self.done}/{self.total} 완료 ({secs // 60}분 {secs % 60:02d}초)"


# GUI 의 CLI 는 콘솔 없는 pythonw 라서, 그냥 띄운 mvn / gradle / npm 은 각자 새 콘솔 창(Windows 11 은 Windows Terminal)을 연다.
# 그 창이 닫히면 그 프로그램은 0xC000013A(3221225786, Ctrl+C 종료)로 죽는다 (2026-12-16, Gradle 이 출력 없이 이 코드로 실패).
# 그래서 자식 프로그램은 창 없는 콘솔에서 돌린다.
NO_WINDOW = subprocess.CREATE_NO_WINDOW if sys.platform == "win32" else 0


def run_cmd(cmd: list[str], *, logfile: Path, cwd: Path | None = None, env: dict | None = None,
            progress: Progress | None = None) -> int:
    logfile.parent.mkdir(parents=True, exist_ok=True)
    with open(logfile, "ab") as f:
        f.write(("$ " + " ".join(shlex.quote(str(c)) for c in cmd) + "\n").encode("utf-8"))
        f.flush()
        start = f.tell()
        proc = subprocess.Popen([str(c) for c in cmd], cwd=cwd, env=env, stdin=subprocess.DEVNULL, stdout=f,
                                stderr=subprocess.STDOUT, creationflags=NO_WINDOW)
    if progress is None:
        return proc.wait()
    pos, pending, last = start, "", time.monotonic()
    while True:
        try:
            rc = proc.wait(timeout=3)
        except subprocess.TimeoutExpired:
            rc = None
        try:
            with open(logfile, "rb") as f:
                f.seek(pos)
                chunk = f.read()
                pos += len(chunk)
        except OSError:
            chunk = b""
        text = pending + chunk.decode("utf-8", errors="replace")
        text, _, pending = text.rpartition("\n")   # 끝나지 않은 줄은 다음에 읽는다
        changed = progress.feed(text)
        if rc is not None:
            progress.finish(rc)
            return rc
        if changed or time.monotonic() - last >= 15:
            log.info("%s", progress.message())
            last = time.monotonic()


def log_tail(path: Path, lines: int = 25) -> str:
    try:
        text = path.read_text(encoding="utf-8", errors="replace")
    except OSError:
        return ""
    return "\n".join(text.splitlines()[-lines:])


# 회사 SSL 검사(프록시가 인증서를 다시 서명)가 있으면 Python(Windows 인증서 저장소)은 되는데 Java(자체 cacerts)는
# "PKIX path building failed" 로 실패한다. 그때는 JVM 이 Windows 인증서 저장소를 쓰게 해 다시 실행한다.
WINDOWS_TRUST_ARG = "-Djavax.net.ssl.trustStoreType=Windows-ROOT"
_PKIX_RE = re.compile(r"PKIX path building failed|unable to find valid certification path")
_use_windows_trust = False   # 한 번 확인되면 이후 실행에서는 처음부터 넣는다.


def run_java_cmd(cmd: list[str], *, logfile: Path, env: dict | None = None,
                 progress: Progress | None = None) -> int:
    """mvn / gradle 실행. Windows 에서 인증서 오류(PKIX)로 실패하면 Windows 인증서 저장소로 한 번 더 실행한다."""
    global _use_windows_trust

    def with_trust(c: list[str]) -> list[str]:
        return [c[0], WINDOWS_TRUST_ARG, *c[1:]] if _use_windows_trust else list(c)

    try:
        start = logfile.stat().st_size
    except OSError:
        start = 0
    rc = run_cmd(with_trust(cmd), logfile=logfile, env=env, progress=progress)
    if rc == 0 or _use_windows_trust or sys.platform != "win32":
        return rc
    try:
        with open(logfile, "rb") as f:
            f.seek(start)
            text = f.read().decode("utf-8", errors="replace")
    except OSError:
        return rc
    if not _PKIX_RE.search(text):
        return rc
    log.warning("Java 가 저장소의 HTTPS 인증서를 믿지 못했습니다 (회사 SSL 검사 인증서로 보입니다). "
                "Windows 인증서 저장소를 쓰도록 해서 다시 실행합니다.")
    _use_windows_trust = True
    if progress:
        progress.restart()
    return run_cmd(with_trust(cmd), logfile=logfile, env=env, progress=progress)
