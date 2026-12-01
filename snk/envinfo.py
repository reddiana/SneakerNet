"""로그만 받아도 원인을 좁힐 수 있게 실행 환경과 도구 버전을 남긴다.

실행할 때마다 로그 앞부분에 찍고, 실패하면 끝에 한 번 더 모아 찍는다 (오류 부분만 복사해 보내는 경우를 위해).
버전을 알아내지 못해도 실행은 계속한다.
"""
from __future__ import annotations

import logging
import os
import platform
import re
import shutil
import subprocess
import sys
from pathlib import Path

from . import __version__
from .common import BundlerError

log = logging.getLogger("snk")

ROOT = Path(__file__).resolve().parent.parent
BUILD_FILE = "build.txt"   # zip 을 만들 때 snk/ 에 넣는, 어느 소스로 만들었는지 (zip 에는 .git 이 없다)

_COLOR_RE = re.compile("\x1b\\[[0-9;]*m")   # Windows 의 Maven 은 색 코드를 섞어 찍을 수 있다
_lines: list[str] = []

# 도구마다 버전을 묻는 인자와, 출력에서 남길 줄
_VERSION_CMDS = {
    "mvn": (["-version"], re.compile(r"^(Apache Maven |Java version:)")),
    "gradle": (["--version"], re.compile(r"^(Gradle |(Launcher |Daemon )?JVM:)")),
    "npm": (["--version"], re.compile(r"^\d")),
    "node": (["--version"], re.compile(r"^v?\d")),
    "java": (["-version"], re.compile(r"\S")),
}


def note(text: str) -> None:
    """한 줄을 로그에 찍고, 끝에 다시 보여 줄 목록에도 넣는다. 같은 줄은 한 번만."""
    if text not in _lines:
        _lines.append(text)
        log.info("%s", text)


def lines() -> list[str]:
    return list(_lines)


def reset() -> None:
    _lines.clear()


def _output(cmd: list[str], cwd: Path | None = None) -> tuple[int, str]:
    # GUI(pythonw)에서 불러도 콘솔 창이 번쩍이지 않게 한다
    flags = subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0
    done = subprocess.run(cmd, capture_output=True, text=True, errors="replace", timeout=120, cwd=cwd,
                          stdin=subprocess.DEVNULL, creationflags=flags)
    return done.returncode, (done.stdout + "\n" + done.stderr).strip()


def build_id(root: Path = ROOT) -> str:
    """이 프로그램의 소스 커밋. git 작업 폴더면 git 에게 묻고, zip 이면 만들 때 적어 둔 것을 읽는다."""
    git = shutil.which("git")
    if (root / ".git").exists() and git:
        try:
            rc, head = _output([git, "-C", str(root), "log", "-1", "--format=%h (%cs)"])
            if rc == 0:
                _, changed = _output([git, "-C", str(root), "status", "--porcelain", "--untracked-files=no"])
                return head + (" + 커밋하지 않은 수정" if changed else "")
        except (OSError, subprocess.SubprocessError):
            pass
    try:
        return (root / "snk" / BUILD_FILE).read_text(encoding="utf-8").strip() or "알 수 없음"
    except OSError:
        return "알 수 없음"


def _python() -> str:
    bundled = Path(sys.base_prefix).resolve() == (ROOT.parent / "python").resolve()
    bits = "64비트" if sys.maxsize > 2 ** 32 else "32비트"
    return (f"Python {platform.python_version()} {bits} ({'zip 에 동봉된 것' if bundled else '설치된 것'}: "
            f"{sys.executable})")


def basic() -> None:
    """도구를 고르기 전에 알 수 있는 것."""
    note(f"sneakernet {__version__}, 커밋 {build_id()}")
    note(f"OS: {platform.system()} {platform.release()} ({platform.version()}, {platform.machine()})")
    note(_python())


def tool(name: str, path: str, how: str = "") -> None:
    """mvn / gradle / npm / node / java 의 버전. 실행하지 못하면 그 이유가 단서이므로 그대로 남긴다."""
    args, wanted = _VERSION_CMDS[name]
    where = f"{path}{f', {how}' if how else ''}"
    try:
        rc, text = _output([str(path), *args])
        text = _COLOR_RE.sub("", text)
    except (OSError, subprocess.SubprocessError) as e:
        note(f"{name}: 버전을 확인하지 못했습니다: {e} ({where})")
        return
    found = [line.strip() for line in text.splitlines() if wanted.search(line.strip())]
    if rc == 0 and found:
        # java 는 첫 두 줄(버전, 배포판), 나머지는 맞는 줄 모두
        shown = " | ".join(found[:2] if name == "java" else found[:4])
        note(f"{name}: {shown} ({where})")
    else:
        tail = " | ".join([line.strip() for line in text.splitlines() if line.strip()][-5:])
        note(f"{name}: 버전을 확인하지 못했습니다 (종료 코드 {rc}): {tail} ({where})")


def node_for(npm: str) -> None:
    """npm 이 쓸 node: npm 과 같은 폴더의 것, 없으면 PATH 의 것."""
    beside = Path(npm).with_name("node.exe" if os.name == "nt" else "node")
    node = str(beside) if beside.is_file() else shutil.which("node")
    if node:
        tool("node", node)
    else:
        note(f"node: 찾지 못했습니다 (npm: {npm})")


def nexus(client, url: str) -> None:
    """Nexus 는 Server 응답 헤더에 버전을 담는다 (앞에 프록시가 있으면 프록시 이름이 나온다)."""
    try:
        status, _ = client.get(f"{url.rstrip('/')}/service/rest/v1/status")
    except BundlerError as e:
        note(f"Nexus: 상태를 확인하지 못했습니다: {e}")
        return
    note(f"Nexus: 상태 확인 HTTP {status}, 서버 {client.server or '(Server 헤더 없음)'} ({url})")


def pip() -> None:
    try:
        from importlib.metadata import version
        note(f"pip {version('pip')}")
    except Exception as e:   # noqa: BLE001 - 버전을 몰라도 실행은 계속한다
        note(f"pip: 버전을 확인하지 못했습니다: {e}")
