"""수집에 필요한 JDK / Maven / Gradle / Node.js 를 찾고, 없으면 공식 배포처에서 받는다 (ADR 0001, Windows x64 전용).

쓰는 도구는 명시한 실행 파일(--mvn-cmd 등) → 지정한 버전(--maven-version 등) → 설치된 도구 → 기본 버전 순서로 정한다.
받은 zip 은 배포처가 알려 주는 체크섬과 맞을 때만 %LOCALAPPDATA%\\sneakernet\\tools 에 푼다 (설치, 관리자 권한 없음).
"""
import hashlib
import json
import logging
import os
import re
import shutil
import subprocess
import tempfile
import time
import urllib.parse
import urllib.request
import zipfile
from pathlib import Path

from . import envinfo
from .common import NO_WINDOW, BundlerError, HttpClient, host_platform_key
from .common import find_tool as find_program

log = logging.getLogger("sneakernet")

MIN_JAVA = 17   # Gradle 9 가 요구한다

# repos.json 의 "tools" 로 바꿀 수 있다 (사내 미러, 기본 버전).
DEFAULTS = {
    "jdk": {"version": "17", "url": "https://api.adoptium.net/v3"},   # Eclipse Temurin
    "maven": {"version": "3.9.16", "url": "https://repo.maven.apache.org/maven2/org/apache/maven/apache-maven"},
    "gradle": {"version": "9.8.0", "url": "https://services.gradle.org/distributions"},
    "node": {"version": "26.14.0", "url": "https://nodejs.org/dist"},
}
TITLES = {"jdk": "JDK (Eclipse Temurin)", "maven": "Maven", "gradle": "Gradle", "node": "Node.js"}
# 푼 폴더에서 반드시 있어야 하는 실행 파일
_PROGRAMS = {"jdk": "bin/java.exe", "maven": "bin/mvn.cmd", "gradle": "bin/gradle.bat", "node": "npm.cmd"}
_VERSION_RE = {"jdk": re.compile(r"\d{1,3}"),
               "other": re.compile(r"\d+(\.\d+){1,3}(-[A-Za-z0-9]+(\.[A-Za-z0-9]+)*)?")}


def tools_dir() -> Path:
    if os.environ.get("SNEAKERNET_TOOLS_DIR"):
        return Path(os.environ["SNEAKERNET_TOOLS_DIR"])
    return Path(os.environ.get("LOCALAPPDATA") or Path.home() / "AppData" / "Local") / "sneakernet" / "tools"


def java_info(java: Path | str) -> tuple[int, Path] | None:
    """(주 버전, java.home). 실행할 수 없으면 None."""
    try:
        done = subprocess.run([str(java), "-XshowSettings:properties", "-version"], capture_output=True,
                              text=True, errors="replace", timeout=60, stdin=subprocess.DEVNULL,
                              creationflags=NO_WINDOW)
    except (OSError, subprocess.SubprocessError):
        return None
    text = done.stderr + done.stdout
    version = re.search(r"^\s*java\.specification\.version = (?:1\.)?(\d+)", text, re.M)
    home = re.search(r"^\s*java\.home = (.+?)\s*$", text, re.M)
    if done.returncode != 0 or not version or not home:
        return None
    return int(version.group(1)), Path(home.group(1))


def installed_java() -> Path | None:
    """설치된 JDK 중 버전이 맞는 것의 폴더 (JAVA_HOME 먼저, 그다음 PATH)."""
    candidates = []
    if os.environ.get("JAVA_HOME"):
        candidates.append(Path(os.environ["JAVA_HOME"].strip('"')) / "bin" / ("java.exe" if os.name == "nt" else "java"))
    if shutil.which("java"):
        candidates.append(Path(shutil.which("java")))
    for java in candidates:
        info = java_info(java)
        if not info:
            envinfo.note(f"설치된 Java 는 실행할 수 없어 쓰지 않습니다: {java}")
        elif info[0] < MIN_JAVA:
            envinfo.note(f"설치된 Java {info[0]} 은(는) {MIN_JAVA} 미만이라 쓰지 않습니다: {info[1]}")
        elif not any((info[1] / "bin" / n).is_file() for n in ("javac.exe", "javac")):
            envinfo.note(f"설치된 Java {info[0]} 은(는) javac 가 없는 JRE 라 쓰지 않습니다: {info[1]}")
        else:
            return info[1]
    return None


class Toolchain:
    def __init__(self, cfg: dict, versions: dict[str, str | None] | None = None, *, download: bool = True,
                 no_proxy: bool = False, root: Path | None = None):
        self.config = {name: {**base, **(cfg.get("tools", {}).get(name) or {})} for name, base in DEFAULTS.items()}
        self.versions = {k: v.strip() for k, v in (versions or {}).items() if v and v.strip()}
        for name, version in self.versions.items():
            if not _VERSION_RE["jdk" if name == "jdk" else "other"].fullmatch(version):
                example = "17" if name == "jdk" else self.config[name]["version"]
                raise BundlerError(f"{TITLES[name]} 버전 형식이 올바르지 않습니다: {version!r} (예: {example})")
        self.download = download and host_platform_key() == "windows-x86_64"
        self.no_proxy = no_proxy
        self.root = root or tools_dir()
        self.used: list[str] = []   # 보고서에 남길, 자동으로 받아 쓴 도구
        self._java_ready = False

    # ------------------------------------------------------------ 고르기

    def program(self, name: str, override: str | None = None, *, needed: bool = True) -> str | None:
        """mvn / gradle / npm 실행 파일. needed 가 아니면 이미 있는 것만 찾고 받지 않는다. 고른 것의 버전을 로그에 남긴다."""
        path, how = self._choose(name, override, needed)
        if path:
            envinfo.tool(name, path, how)
            if name == "npm":
                envinfo.node_for(path)
        return path

    def _choose(self, name: str, override: str | None, needed: bool) -> tuple[str | None, str]:
        tool = {"mvn": "maven", "gradle": "gradle", "npm": "node"}[name]
        if override:
            return find_program(name, override) if needed else shutil.which(override), "지정한 실행 파일"
        if self.download and needed and tool in self.versions:
            return self._managed(tool, self.versions[tool]), "지정한 버전을 받은 것"
        found = shutil.which(name)
        if found:
            return found, "PATH 에 있는 것"
        if not needed:
            return None, ""
        if self.download:
            return self._managed(tool, self.config[tool]["version"]), "자동으로 받은 기본 버전"
        return find_program(name), ""   # 없다는 오류를 낸다

    def use_java(self) -> None:
        """mvn / gradle 이 쓸 JDK 를 정해 이 프로세스의 JAVA_HOME 과 PATH 에 넣는다 (하위 프로세스가 물려받는다)."""
        if self._java_ready or not self.download:
            return
        home = None if "jdk" in self.versions else installed_java()
        if home is None:
            home = self.ensure("jdk", self.versions.get("jdk") or self.config["jdk"]["version"])
        os.environ["JAVA_HOME"] = str(home)
        os.environ["PATH"] = str(home / "bin") + os.pathsep + os.environ.get("PATH", "")
        envinfo.tool("java", str(home / "bin" / ("java.exe" if os.name == "nt" else "java")), "mvn / gradle 이 쓰는 JDK")
        self._java_ready = True

    def gradle_java(self) -> Path | None:
        """Gradle 이 지금 JDK 를 지원하지 않을 때 쓸 JDK (기본 버전, 없으면 받는다). 받을 수 없으면 None."""
        if not self.download:
            return None
        home = self.ensure("jdk", self.config["jdk"]["version"])
        envinfo.tool("java", str(home / "bin" / ("java.exe" if os.name == "nt" else "java")), "gradle 이 쓰는 JDK")
        return home

    def _managed(self, tool: str, version: str) -> str:
        home = self.ensure(tool, version)
        if tool == "node":   # npm.cmd 와 npm 의 스크립트가 같은 폴더의 node.exe 를 쓰게 한다
            os.environ["PATH"] = str(home) + os.pathsep + os.environ.get("PATH", "")
        return str(home / _PROGRAMS[tool])

    # ------------------------------------------------------------ 받기

    def ensure(self, tool: str, version: str) -> Path:
        """받아 둔 도구의 폴더. 없으면 받아서 체크섬을 확인하고 푼다."""
        target = self.root / f"{tool}-{version}"
        if not (target / _PROGRAMS[tool]).is_file():
            try:
                self._install(tool, version, target)
            except (OSError, zipfile.BadZipFile, ValueError, KeyError, IndexError, TypeError) as e:
                raise BundlerError(self._failure(tool, version, str(e)))
            except BundlerError as e:
                raise BundlerError(self._failure(tool, version, str(e)))
        self.used.append(f"{TITLES[tool]} {version}: {target}")
        return target

    def _failure(self, tool: str, version: str, why: str) -> str:
        return (f"{TITLES[tool]} {version} 을(를) 자동으로 받지 못했습니다: {why}\n"
                "인터넷 연결, 프록시, 버전 번호를 확인하세요. 회사에서 배포처를 막았다면 직접 설치한 뒤 다시 실행하세요.")

    def _text(self, url: str) -> str:
        status, body = HttpClient(no_proxy=self.no_proxy, timeout=60, retries=2).get(url)
        if status != 200:
            raise BundlerError(f"HTTP {status}: {url}")
        return body.decode("utf-8", errors="replace")

    def source(self, tool: str, version: str) -> tuple[str, str, str]:
        """(zip 주소, 체크섬 알고리즘, 체크섬)."""
        base = self.config[tool]["url"].rstrip("/")
        if tool == "jdk":
            query = urllib.parse.urlencode({"architecture": "x64", "image_type": "jdk", "os": "windows",
                                            "vendor": "eclipse"})
            assets = json.loads(self._text(f"{base}/assets/latest/{version}/hotspot?{query}"))
            if not assets:
                raise BundlerError(f"Temurin 에 JDK {version} 이 없습니다.")
            package = assets[0]["binary"]["package"]
            return package["link"], "sha256", package["checksum"]
        if tool == "maven":
            url = f"{base}/{version}/apache-maven-{version}-bin.zip"
            return url, "sha512", self._text(url + ".sha512").split()[0]
        if tool == "gradle":
            url = f"{base}/gradle-{version}-bin.zip"
            return url, "sha256", self._text(url + ".sha256").split()[0]
        name = f"node-v{version}-win-x64.zip"
        for line in self._text(f"{base}/v{version}/SHASUMS256.txt").splitlines():
            parts = line.split()
            if len(parts) == 2 and parts[1] == name:
                return f"{base}/v{version}/{name}", "sha256", parts[0]
        raise BundlerError(f"SHASUMS256.txt 에 {name} 이 없습니다.")

    def _install(self, tool: str, version: str, target: Path) -> None:
        log.info("%s %s 이(가) 필요해서 받습니다 (처음 한 번).", TITLES[tool], version)
        url, algorithm, expected = self.source(tool, version)
        self.root.mkdir(parents=True, exist_ok=True)
        # 확인과 압축 풀기가 끝난 것만 target 이 된다. 중간에 멈추면 임시 폴더만 남는다.
        with tempfile.TemporaryDirectory(prefix=".dl-", dir=self.root, ignore_cleanup_errors=True) as tmp:
            archive = Path(tmp) / "tool.zip"
            actual = self._fetch(url, archive, algorithm, f"{TITLES[tool]} {version}")
            if actual.lower() != expected.strip().lower():
                raise BundlerError(f"체크섬이 맞지 않습니다 ({algorithm}): {url}")
            unpacked = Path(tmp) / "x"
            log.info("%s %s: 압축을 푸는 중", TITLES[tool], version)
            with zipfile.ZipFile(archive) as z:
                z.extractall(unpacked)
            tops = [p for p in unpacked.iterdir() if p.is_dir() and (p / _PROGRAMS[tool]).is_file()]
            if len(tops) != 1:
                raise BundlerError(f"받은 zip 에 {_PROGRAMS[tool]} 이 없습니다: {url}")
            if target.exists():
                shutil.rmtree(target)
            for attempt in range(5):   # 백신이 방금 푼 파일을 잡고 있으면 이름 바꾸기가 잠시 실패한다
                try:
                    tops[0].rename(target)
                    break
                except OSError:
                    if attempt == 4:
                        raise
                    time.sleep(2)
        log.info("%s %s: 준비됨 (%s)", TITLES[tool], version, target)

    def _fetch(self, url: str, dest: Path, algorithm: str, label: str) -> str:
        handlers = [urllib.request.ProxyHandler({})] if self.no_proxy else []
        opener = urllib.request.build_opener(*handlers)
        request = urllib.request.Request(url, headers={"User-Agent": "sneakernet/0.1"})
        for attempt in range(3):
            digest, done, shown = hashlib.new(algorithm), 0, 0
            try:
                with opener.open(request, timeout=60) as response, open(dest, "wb") as out:
                    total = int(response.headers.get("Content-Length") or 0)
                    while chunk := response.read(1 << 18):
                        out.write(chunk)
                        digest.update(chunk)
                        done += len(chunk)
                        step = done * 10 // total if total else done // (20 << 20)
                        if step > shown:
                            shown = step
                            size = f"{done / 1048576:.0f}" + (f" / {total / 1048576:.0f}" if total else "")
                            log.info("%s: %s MiB 받음", label, size)
                if total and done != total:
                    raise OSError(f"받다가 끊겼습니다 ({done} / {total} bytes)")
                return digest.hexdigest()
            except OSError as e:   # urllib 의 HTTPError, URLError 도 OSError 다
                if attempt == 2 or getattr(e, "code", 0) == 404:
                    raise BundlerError(f"{e}: {url}")
                time.sleep(2)
        raise AssertionError("unreachable")
