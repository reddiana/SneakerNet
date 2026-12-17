"""npm 수집: package-lock.json 에 적힌 tarball 을 그대로 내려받는다.

lock 파일이 없으면(package.json 만 있거나 이름@버전만 받은 경우) npm 으로 lock 파일만 먼저 만든다. 설치는 하지 않는다.
"""
from __future__ import annotations

import base64
import hashlib
import json
import re
import shutil
import socket
import subprocess
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from typing import Callable
from urllib.parse import quote, urlsplit

from .cache import Cache
from .common import NO_WINDOW, BundlerError, HttpClient, log, log_tail, run_cmd, version_key

_SPEC_RE = re.compile(r"^(@[^/@\s]+/[^/@\s]+|[^/@\s]+)(?:@(\S+))?$")
_EXACT_RE = re.compile(r"^\d+\.\d+\.\d+[\w.+\-]*$")
_LOCK_NAMES = ("package-lock.json", "npm-shrinkwrap.json")


def parse_spec(text: str) -> tuple[str, str]:
    """'express@4.19.2', '@types/node@20.1.0', 'express' → (이름, 버전 또는 'latest')."""
    m = _SPEC_RE.match(text.strip())
    if not m:
        raise BundlerError(f"npm 패키지 형식이 올바르지 않습니다 (이름@버전 이어야 함): {text!r}")
    return m.group(1), m.group(2) or "latest"


def check_specs(specs: list[tuple[str, str]], registry: str, client: HttpClient) -> dict[tuple[str, str], str]:
    """직접 적은 패키지 중 저장소에 없는 것 → 설명('오류:' 로 시작하는 줄들)."""
    missing: dict[tuple[str, str], str] = {}
    for name, version in specs:
        try:
            code, body = client.request("GET", registry + quote(name, safe="@"),
                                        headers={"Accept": "application/vnd.npm.install-v1+json"})
        except BundlerError:
            return {}   # 저장소에 닿지 못하면 판단하지 않는다
        if code == 404:
            missing[(name, version)] = f"오류: 이런 npm 패키지는 없습니다: {name}\n오류:   이름의 철자를 확인하세요."
        elif code == 200 and _EXACT_RE.match(version):
            versions = list(json.loads(body.decode("utf-8")).get("versions") or {})
            if version not in versions:
                recent = sorted(versions, key=version_key)[-8:]
                missing[(name, version)] = (f"오류: 버전 {version} 은(는) 없습니다: {name}@{version}\n"
                                            f"오류:   {name} 의 최근 버전: {', '.join(recent)}")
    return missing


def spec_dependencies(specs: list[tuple[str, str]]) -> dict[str, str]:
    """package.json 의 dependencies. 같은 패키지의 다른 버전은 별칭(npm:이름@버전)으로 넣어 모두 받는다."""
    deps: dict[str, str] = {}
    for name, version in dict.fromkeys(specs):
        if name not in deps:
            deps[name] = version
        else:
            deps[f"{name}--sneakernet-{len(deps)}"] = f"npm:{name}@{version}"
    return deps


_NETWORK_RE = re.compile(r"ETIMEDOUT|ECONNREFUSED|ECONNRESET|EAI_AGAIN|ENOTFOUND")


def unreachable_proxies(npm: str, project: Path) -> list[str]:
    """npm 설정의 프록시 중 몇 초 안에 TCP 연결이 안 되는 것.

    닿지 않는 프록시가 설정돼 있으면 npm 은 요청마다 fetch-timeout(기본 5분) 씩 기다리며 재시도해서
    수십 분 동안 아무 출력 없이 멈춘 것처럼 보인다. 그래서 npm 을 돌리기 전에 먼저 확인한다.
    """
    bad = []
    for key in ("proxy", "https-proxy"):
        try:
            value = subprocess.run([npm, "config", "get", key], cwd=project, capture_output=True, text=True,
                                   timeout=60, stdin=subprocess.DEVNULL, creationflags=NO_WINDOW).stdout.strip()
        except (OSError, subprocess.SubprocessError):
            continue
        if not value or value in ("null", "undefined", "false"):
            continue
        parts = urlsplit(value if "://" in value else "http://" + value)
        try:
            with socket.create_connection((parts.hostname, parts.port or 80), timeout=5):
                pass
        except (OSError, ValueError):
            bad.append(value)
    return bad


def make_lock(project: Path, npm: str, registry: str, logfile: Path, no_proxy: bool, warnings: list[str]) -> Path:
    cmd = [npm, "install", "--package-lock-only", "--ignore-scripts", "--no-audit", "--no-fund", "--registry", registry]
    direct = ["--no-proxy", "--no-https-proxy"]
    rc = run_cmd(cmd + (direct if no_proxy else []), logfile=logfile, cwd=project)
    if rc != 0 and not no_proxy and _NETWORK_RE.search(log_tail(logfile, 40)):
        # npm 설정(.npmrc)의 프록시가 지금 네트워크에서 닿지 않는 경우가 있어, 프록시 없이 한 번 더 해 본다.
        rc = run_cmd(cmd + direct, logfile=logfile, cwd=project)
        if rc == 0:
            warnings.append("npm 설정의 프록시로는 저장소에 연결되지 않아, 프록시 없이 다시 실행했습니다.")
    lock = project / "package-lock.json"
    if rc != 0 or not lock.is_file():
        raise BundlerError(f"npm 이 의존성을 해석하지 못했습니다 (로그: {logfile})\n{log_tail(logfile, 15)}")
    return lock


def lock_packages(lock: dict) -> tuple[list[dict], list[str]]:
    """lock 파일에서 내려받을 패키지 목록과, 저장소가 아닌 곳(git, 로컬 경로)을 가리켜 받지 못하는 항목 이름."""
    found, skipped = [], []

    def add(name: str, entry: dict) -> None:
        resolved = str(entry.get("resolved") or "")
        if resolved.startswith(("http://", "https://")):
            found.append({**entry, "name": name})
        elif resolved and not entry.get("link"):
            skipped.append(f"{name} ({resolved[:60]})")

    if isinstance(lock.get("packages"), dict):   # lockfileVersion 2, 3
        for key, entry in lock["packages"].items():
            if key:
                add(entry.get("name") or key.rsplit("node_modules/", 1)[-1], entry)
    else:                                        # lockfileVersion 1
        def walk(deps: dict | None) -> None:
            for name, entry in (deps or {}).items():
                add(name, entry)
                walk(entry.get("dependencies"))
        walk(lock.get("dependencies"))
    return found, skipped


def _match(values, tokens: set[str]) -> bool:
    if not values:
        return True
    values = [values] if isinstance(values, str) else values
    deny = {v[1:] for v in values if v.startswith("!")}
    allow = {v for v in values if not v.startswith("!")}
    return not (deny & tokens) and (not allow or bool(allow & tokens))


def wanted(entry: dict, platforms: list[dict]) -> bool:
    """패키지의 os / cpu 제한이 선택된 플랫폼 중 하나에 맞는가 (제한이 없으면 공통 패키지)."""
    return any(_match(entry.get("os"), set(p.get("os_tokens", []))) and _match(entry.get("cpu"), set(p.get("arch_tokens", [])))
               for p in platforms)


def _intact(data: bytes, integrity: str | None) -> bool:
    for item in (integrity or "").split():
        algo, _, digest = item.partition("-")
        if algo in ("sha512", "sha384", "sha256", "sha1"):
            return base64.b64encode(hashlib.new(algo, data).digest()).decode("ascii") == digest.split("?")[0]
    return True


def collect(inputs: list[Path], specs: list[tuple[str, str]], out: Path, work: Path, registry: str,
            platforms: list[dict], locate_npm: Callable[[], str], client: HttpClient, workers: int,
            no_proxy: bool = False, cache: Cache | None = None) -> tuple[int, list[str], list[str], dict[str, str]]:
    """out/_npm 에 tarball 을 모은다. (파일 수, 경고, 문제, 받지 못한 패키지 → 설명) 을 돌려준다.

    이름@버전으로 적은 패키지는 하나씩 따로 해석한다. 한 package.json 에 모으면 같은 패키지의 다른 메이저 버전끼리
    peer 의존성이 충돌하고(@babel/... 7 과 8 이 각자 다른 @babel/core 를 요구), 하나가 실패하면 전부 실패한다.
    """
    dest = out / "_npm"
    warnings: list[str] = []
    problems: list[str] = []
    failed: dict[str, str] = {}
    locks: list[tuple[str, Path]] = []
    npm = None

    def npm_tool(probe_dir: Path) -> str:
        nonlocal npm, no_proxy
        if npm is None:
            npm = locate_npm()
            if not no_proxy and (bad := unreachable_proxies(npm, probe_dir)):
                warnings.append(f"npm 설정의 프록시({', '.join(bad)})에 연결되지 않아 프록시 없이 실행했습니다.")
                log.info("npm 설정의 프록시(%s)에 연결되지 않아 프록시 없이 실행합니다.", ", ".join(bad))
                no_proxy = True
        return npm

    for idx, path in enumerate(inputs):
        try:
            doc = json.loads(path.read_text(encoding="utf-8-sig"))
        except ValueError as e:
            raise BundlerError(f"JSON 파일을 읽을 수 없습니다: {path} ({e})")
        sample = out / "_samples" / f"npm-{idx:02d}"
        sample.mkdir(parents=True, exist_ok=True)
        if "lockfileVersion" in doc:
            lock = path
        else:
            lock = next((path.parent / n for n in _LOCK_NAMES if (path.parent / n).is_file()), None)
            shutil.copy2(path, sample / "package.json")
            if lock is None:
                proj = work / "npm" / str(idx)
                proj.mkdir(parents=True, exist_ok=True)
                shutil.copy2(path, proj / "package.json")
                log.info("npm 해석: %s", path.name)
                lock = make_lock(proj, npm_tool(proj), registry, work / "logs" / f"npm-{idx}.log", no_proxy, warnings)
        shutil.copy2(lock, sample / "package-lock.json")
        locks.append((path.name, lock))

    if specs:
        sample = out / "_samples" / "npm-packages"
        sample.mkdir(parents=True, exist_ok=True)
        (sample / "package.json").write_text(json.dumps(
            {"name": "sneakernet-packages", "version": "1.0.0", "private": True,
             "dependencies": spec_dependencies(specs)}, indent=2), encoding="utf-8")
        specs = list(dict.fromkeys(specs))
        npm_tool(sample)
        done = [0]

        def resolve(i: int) -> tuple[str, Path | None, str]:
            name, version = specs[i]
            label = f"{name}@{version}"
            proj = work / "npm" / f"spec-{i}"
            proj.mkdir(parents=True, exist_ok=True)
            (proj / "package.json").write_text(json.dumps(
                {"name": f"sneakernet-spec-{i}", "version": "1.0.0", "private": True,
                 "dependencies": {name: version}}, indent=2), encoding="utf-8")
            logfile = work / "logs" / f"npm-spec-{i}.log"
            try:
                lock, why = make_lock(proj, npm, registry, logfile, no_proxy, warnings), ""
            except BundlerError:
                lines = [ln[len("npm error "):].strip() for ln in log_tail(logfile, 60).splitlines()
                         if ln.startswith("npm error ") and ln[len("npm error "):].strip()]
                lock, why = None, (" / ".join(lines[:4]) or "원인을 알 수 없습니다") + f" (로그: {logfile})"
            done[0] += 1
            log.info("npm 해석 [%d/%d] %s %s", done[0], len(specs), label, "완료" if lock else "실패")
            return label, lock, why

        log.info("npm 해석: 패키지 %d개 (하나씩 따로, 동시에 %d개)", len(specs), min(4, len(specs)))
        with ThreadPoolExecutor(max_workers=min(4, len(specs))) as pool:
            for label, lock, why in pool.map(resolve, range(len(specs))):
                if lock:
                    locks.append((label, lock))
                else:
                    failed[label] = f"오류: npm 이 해석하지 못했습니다: {label}\n오류:   {why}"

    jobs: dict[str, dict] = {}
    for label, lock in locks:
        packages, skipped = lock_packages(json.loads(lock.read_text(encoding="utf-8-sig")))
        if skipped:
            warnings.append(f"{label}: 저장소가 아닌 곳(git, 파일 경로)을 가리키는 npm 패키지 {len(skipped)}개는 받지 않았습니다: "
                            + ", ".join(skipped[:5]))
        for entry in packages:
            if wanted(entry, platforms):
                jobs.setdefault(entry["resolved"], entry)
    if not jobs:
        if not failed:
            warnings.append("npm: 내려받을 패키지가 없습니다 (의존성이 없는 package.json 입니다).")
        return 0, warnings, problems, failed

    def fetch(entry: dict) -> str | None:
        url = entry["resolved"]
        target = dest / entry["name"] / Path(urlsplit(url).path).name
        key = cache.url_key(url) if cache and entry.get("integrity") and not urlsplit(url).query else None
        body = cache.read("npm", key) if key else None   # tarball 은 integrity 로 같은 것인지 확인한다
        if body is not None and _intact(body, entry.get("integrity")):
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(body)
            return None
        try:
            code, body = client.get(url)
        except BundlerError as e:
            return f"npm {entry['name']}@{entry.get('version')}: {e}"
        if code != 200:
            return f"npm {entry['name']}@{entry.get('version')}: HTTP {code} ({url})"
        if not _intact(body, entry.get("integrity")):
            return f"npm {entry['name']}@{entry.get('version')}: 체크섬이 맞지 않습니다 ({url})"
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(body)
        if key:
            cache.put("npm", key, body)
        return None

    log.info("npm 다운로드: 파일 %d개", len(jobs))
    step = max(1, len(jobs) // 10)
    with ThreadPoolExecutor(max_workers=workers) as pool:
        for n, problem in enumerate(pool.map(fetch, jobs.values()), 1):
            if problem:
                problems.append(problem)
            if n % step == 0 or n == len(jobs):
                size = sum(f.stat().st_size for f in dest.rglob("*") if f.is_file()) if dest.exists() else 0
                log.info("npm 다운로드 [%d/%d] %.1f MiB", n, len(jobs), size / 1024 / 1024)
    return len(jobs) - len(problems), warnings, problems, failed
