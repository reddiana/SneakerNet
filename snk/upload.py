"""upload 서브커맨드: 반입 디렉토리를 Nexus Repository 3 의 hosted 저장소에 올린다.

Maven 레이아웃 파일은 maven2 저장소에 HTTP PUT, _npm 은 npm publish 와 같은 방식(패키지 정보 + tgz 를 PUT),
_pypi 와 _apt 는 components API, _docker 는 레지스트리 API 로 올린다.

표준 라이브러리만 사용하므로 폐쇄망 PC 에 별도 설치가 필요 없다.
"""
from __future__ import annotations

import base64
import getpass
import hashlib
import json
import os
import re
import sys
import tarfile
import threading
import uuid
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from urllib.parse import quote

from . import apt, docker, envinfo
from .common import BundlerError, HttpClient, is_junk, log

_SKIP_RE = re.compile(r"does not allow updating|cannot be updated|already exists|pre-existing version|"
                      r"cannot publish over", re.I)


class FatalUploadError(BundlerError):
    """계속 진행해도 의미가 없는 오류 (인증 실패, 저장소 없음 등)."""


def list_files(root: Path) -> list[tuple[str, Path]]:
    files = []
    for f in sorted(root.rglob("*")):
        if not f.is_file() or is_junk(f.name) or f.name.startswith("."):
            continue
        rel = f.relative_to(root)
        if rel.parts[0].startswith("_") or len(rel.parts) < 4:  # _artifacts.csv, _samples 등은 업로드 대상 아님
            continue
        files.append((rel.as_posix(), f))
    return files


def priority(rel: str) -> int:
    """jar 등 실제 아티팩트 → pom → .module → 서명(.asc) 순으로 올린다."""
    name = rel.lower()
    if name.endswith(".pom"):
        return 1
    if name.endswith(".module"):
        return 2
    if name.endswith(".asc"):
        return 3
    return 0


def repo_problem(repos: list[dict], repo: str, fmt: str) -> str:
    """Nexus 의 저장소 목록에서 repo 가 올릴 수 있는 곳이 아닌 이유. 문제가 없으면 빈 문자열."""
    match = next((r for r in repos if r.get("name") == repo), None)
    if match is None:
        same = [r.get("name", "?") for r in repos if r.get("format") == fmt and r.get("type") == "hosted"]
        return f"Nexus 에 저장소 {repo!r} 가 없습니다. {fmt} hosted 저장소: {', '.join(same) or '없음'}"
    if match.get("format") != fmt or match.get("type") != "hosted":
        return (f"저장소 {repo!r} 는 {fmt} hosted 가 아닙니다 "
                f"(format={match.get('format')}, type={match.get('type')}).")
    return ""


Check = tuple[str, str]   # ("확인" | "확인 못함" | "실패", 설명)


def check_nexus(client: HttpClient, url: str, wanted: dict[str, str], user: str | None) -> list[Check]:
    """시험 실행: 아무것도 올리지 않고 접속, 로그인, 저장소를 확인한다. wanted: {저장소 이름: 형식}."""
    bad_login = ("실패", f"로그인: 계정 {user!r} 또는 비밀번호가 맞지 않습니다 (HTTP 401)." if user else
                 "로그인: Nexus 가 로그인을 요구합니다 (HTTP 401). 계정과 비밀번호를 넣으세요.")
    try:
        status, _ = client.get(f"{url}/service/rest/v1/status")
        if status == 401:
            return [("확인", f"Nexus 접속: {url}"), bad_login]
        if status != 200:
            return [("실패", f"Nexus 접속: HTTP {status} 응답입니다. Nexus 3 주소가 맞는지 확인하세요: {url}")]
        checks = [("확인", f"Nexus 접속: {url}")]
        status, body = client.get(f"{url}/service/rest/v1/repositories")
    except BundlerError as e:
        return [("실패", f"Nexus 접속: 연결하지 못했습니다. 주소, 네트워크, 프록시를 확인하세요. ({e})")]
    if status == 401:
        return checks + [bad_login]
    # Nexus 는 틀린 계정을 보내면 누구나 볼 수 있는 요청에도 401 을 돌려주므로, 401 이 아니면 로그인은 된 것이다.
    checks.append(("확인", f"로그인: 계정 {user!r}") if user else
                  ("확인 못함", "로그인: 계정 없이 접속했습니다. 업로드에 로그인이 필요한지는 알 수 없습니다."))
    repos = None
    if status == 200:
        try:
            repos = [r for r in json.loads(body.decode("utf-8")) if isinstance(r, dict)]
        except (ValueError, TypeError):
            return checks + [("실패", f"저장소 목록: Nexus 의 응답이 아닙니다. 주소를 확인하세요: {url}")]
    for repo, fmt in wanted.items():
        if repos is None:
            checks.append(("확인 못함", f"저장소 {repo!r}: 저장소 목록을 조회하지 못했습니다 (HTTP {status})."))
            continue
        problem = repo_problem(repos, repo, fmt)
        if problem:   # 이 계정에 보이지 않는 저장소는 목록에 없다
            checks.append(("실패", f"저장소: {problem} (이 계정에 볼 권한이 없어도 목록에 나오지 않습니다)"))
        else:
            checks.append(("확인", f"저장소 {repo!r}: {fmt} hosted"))
    return checks


def check_docker(registry, url: str, user: str | None) -> list[Check]:
    """시험 실행: 레지스트리의 /v2/ 에 접속해 주소와 로그인을 확인한다."""
    try:
        code, _, _ = registry.fetch("GET", f"{url}/v2/")
    except (BundlerError, ValueError) as e:
        return [("실패", f"Docker 레지스트리 접속: 연결하지 못했습니다. ({e})")]
    if code == 200:
        return [("확인", f"Docker 레지스트리 접속: {url}"),
                ("확인", f"Docker 로그인: 계정 {user!r}") if user else
                ("확인 못함", "Docker 로그인: 계정 없이 접속했습니다. 업로드에 로그인이 필요한지는 알 수 없습니다.")]
    if code in (401, 403):
        return [("확인", f"Docker 레지스트리 접속: {url}"),
                ("실패", f"Docker 로그인: HTTP {code}. 계정, 비밀번호, 저장소 권한을 확인하세요.")]
    return [("실패", f"Docker 레지스트리 접속: HTTP {code} 응답입니다. docker (hosted) 저장소의 HTTP 커넥터 주소"
                   f"(예: http://nexus:8082)인지 확인하세요: {url}")]


def report_checks(checks: list[Check]) -> int:
    print("\n시험 실행 점검 결과:")
    for state, text in checks:
        print(f"오류: {text}" if state == "실패" else f"  [{state}] {text}")
    failed = sum(state == "실패" for state, _ in checks)
    if failed:
        print(f"오류: 시험 실행에서 {failed}건이 실패했습니다. 아무것도 올리지 않았습니다.")
        return 1
    print("시험 실행 통과: 아무것도 올리지 않았습니다. 업로드 권한이 있는지는 실제로 올려 봐야 알 수 있습니다.")
    return 0


def apt_distribution(client: HttpClient, url: str, repo: str) -> str | None:
    """Nexus apt hosted 저장소의 distribution (예: jammy). 알 수 없으면 None."""
    try:
        status, body = client.get(f"{url}/service/rest/v1/repositories/apt/hosted/{quote(repo, safe='')}")
        if status == 200:
            return (json.loads(body.decode("utf-8")).get("apt") or {}).get("distribution") or None
    except (BundlerError, ValueError, AttributeError):
        pass
    return None


def apt_release_check(client: HttpClient, url: str, repo: str, release: str) -> Check:
    """폴더의 .deb 가 저장소의 Ubuntu 버전(distribution)용인지."""
    dist = apt_distribution(client, url, repo)
    if dist is None:
        return ("확인 못함", f"저장소 {repo!r} 의 Distribution 을 읽지 못했습니다. Nexus 에서 {release!r} 인지 확인하세요.")
    if release and dist != release:
        return ("실패", f"저장소 {repo!r} 의 Distribution 은 {dist!r} 인데, 받은 Ubuntu 패키지는 {release!r} 용입니다. "
                       f"Distribution 이 {release!r} 인 apt hosted 저장소에 올리세요 (Ubuntu 버전마다 저장소가 하나씩 필요합니다).")
    return ("확인", f"저장소 {repo!r} 의 Distribution: {dist}")


def preflight(client: HttpClient, url: str, wanted: dict[str, str]) -> None:
    """wanted: {저장소 이름: 형식(maven2 / npm / pypi)}. 저장소가 있고 형식이 맞는 hosted 인지 확인한다."""
    status, _ = client.get(f"{url}/service/rest/v1/status")
    if status != 200:
        log.warning("Nexus 상태 확인 실패 (HTTP %s). 주소가 올바른지 확인하세요: %s", status, url)
    status, body = client.get(f"{url}/service/rest/v1/repositories")
    if status == 200:
        repos = json.loads(body.decode("utf-8"))
        for repo, fmt in wanted.items():
            problem = repo_problem(repos, repo, fmt)
            if problem:
                raise BundlerError(problem)
    elif status in (401, 403):
        log.warning("저장소 목록 조회 권한이 없어 사전 점검을 건너뜁니다 (HTTP %s).", status)
    else:
        log.warning("저장소 목록 조회 실패 (HTTP %s) - 사전 점검을 건너뜁니다.", status)


def put_file(client: HttpClient, base: str, rel: str, path: Path, check_exists: bool) -> tuple[str, str]:
    url = base + quote(rel, safe="/")
    if check_exists and client.head(url) == 200:
        return "skipped", "이미 존재"
    size = path.stat().st_size

    def factory():
        fh = open(path, "rb")
        return fh, size, fh.close

    status, body = client.request("PUT", url, body_factory=factory,
                                  headers={"Content-Type": "application/octet-stream"})
    if status in (200, 201, 204):
        return "uploaded", ""
    msg = body.decode("utf-8", errors="replace").strip().replace("\n", " ")[:200]
    if status == 400 and _SKIP_RE.search(msg):
        return "skipped", "재배포 금지 저장소에 이미 존재"
    if status in (401, 403):
        raise FatalUploadError(f"HTTP {status}: 인증/권한 오류입니다. 계정과 저장소의 업로드 권한(nx-repository-view-maven2-*-add/edit)을 확인하세요.")
    if status == 404:
        raise FatalUploadError(f"HTTP 404: 저장소 경로를 찾을 수 없습니다 ({url}).")
    return "failed", f"HTTP {status} {msg}"


def post_component(client: HttpClient, url: str, repo: str, fmt: str, path: Path) -> tuple[str, str]:
    """Python 배포 파일을 components API 로 올린다 (Nexus 가 파일 안의 이름과 버전을 읽는다)."""
    boundary = "----sneakernet" + uuid.uuid4().hex
    head = (f'--{boundary}\r\nContent-Disposition: form-data; name="{fmt}.asset"; filename="{path.name}"\r\n'
            "Content-Type: application/octet-stream\r\n\r\n").encode("utf-8")
    tail = f"\r\n--{boundary}--\r\n".encode("ascii")
    size = len(head) + path.stat().st_size + len(tail)

    def factory():
        fh = open(path, "rb")

        def parts():
            yield head
            while chunk := fh.read(1 << 20):
                yield chunk
            yield tail
        return parts(), size, fh.close

    status, body = client.request("POST", f"{url}/service/rest/v1/components?repository={quote(repo, safe='')}",
                                  body_factory=factory,
                                  headers={"Content-Type": f"multipart/form-data; boundary={boundary}"})
    if status in (200, 201, 204):
        return "uploaded", ""
    msg = body.decode("utf-8", errors="replace").strip().replace("\n", " ")[:200]
    if status == 400 and _SKIP_RE.search(msg):
        return "skipped", "재배포 금지 저장소에 이미 존재"
    if status in (401, 403):
        raise FatalUploadError(f"HTTP {status}: 인증/권한 오류입니다. 계정과 저장소 {repo!r} 의 업로드 권한을 확인하세요.")
    if status == 404:
        raise FatalUploadError(f"HTTP 404: 저장소 {repo!r} 를 찾을 수 없습니다.")
    return "failed", f"HTTP {status} {msg}"


# ----------------------------------------------------------- npm: npm publish 와 같은 방식

# 이미 올라가 있는 더 높은 버전을 latest 에서 밀어내지 않도록, 낮은 버전은 이 태그로 올린다
# (npm publish --tag 와 같다. 레지스트리는 dist-tags 가 하나는 있어야 받는다).
NPM_OLDER_TAG = "sneakernet-older"


def npm_manifest(path: Path) -> tuple[dict, str]:
    """tgz 안의 package.json 과 README 내용. package.json 이 없으면 BundlerError."""
    try:
        with tarfile.open(path, "r:gz") as tar:
            members = [m for m in tar.getmembers() if m.isfile() and m.name.count("/") == 1]
            pkg_m = next((m for m in members if m.name.endswith("/package.json")), None)
            if pkg_m is None:
                raise BundlerError(f"tgz 안에 package.json 이 없습니다: {path.name}")
            pkg = json.loads(tar.extractfile(pkg_m).read().decode("utf-8-sig"))
            readme_m = next((m for m in members if m.name.split("/", 1)[1].lower().startswith("readme")), None)
            readme = tar.extractfile(readme_m).read()[:65536].decode("utf-8", errors="replace") if readme_m else ""
    except (tarfile.TarError, OSError, ValueError, UnicodeDecodeError) as e:
        raise BundlerError(f"npm tgz 를 읽지 못했습니다 {path.name}: {e}") from None
    if not pkg.get("name") or not pkg.get("version"):
        raise BundlerError(f"package.json 에 name / version 이 없습니다: {path.name}")
    return pkg, readme


def semver_key(version: str) -> tuple:
    """정식 버전이 같은 번호의 prerelease 보다 높다. 숫자 식별자는 숫자로, 나머지는 글자로 비교한다."""
    core, _, pre = version.split("+", 1)[0].partition("-")
    nums = tuple(int(x) if x.isdigit() else 0 for x in (core.split(".") + ["0", "0"])[:3])
    if not pre:
        return nums + (1,)
    ids = tuple((0, int(x), "") if x.isdigit() else (1, 0, x) for x in pre.split("."))
    return nums + (0,) + ids


def npm_packument_url(url: str, repo: str, name: str) -> str:
    return f"{url}/repository/{quote(repo, safe='')}/{quote(name, safe='@/').replace('/', '%2f')}"


def publish_npm_package(client: HttpClient, url: str, repo: str, name: str,
                        items: list[tuple[str, Path, dict, str]]) -> list[tuple[str, str, str]]:
    """한 패키지의 여러 버전을 낮은 버전부터 차례로 올린다. [(rel, 상태, 설명)].

    npm publish 처럼 패키지 정보(JSON)와 tgz(base64)를 한 번에 PUT 해서 Nexus 가 메타데이터를 바로 갱신하게 한다.
    (components API 로 올리면 Nexus 의 메타데이터 작업을 따로 돌려야 했다, 2026-12-01 보고.)
    이미 있는 버전은 올리지 않는다.
    """
    doc_url = npm_packument_url(url, repo, name)
    status, body = client.get(doc_url)
    if status in (401, 403):
        raise FatalUploadError(f"HTTP {status}: 인증/권한 오류입니다. 계정과 저장소 {repo!r} 의 권한을 확인하세요.")
    existing: dict = {}
    latest = ""
    if status == 200:
        try:
            doc = json.loads(body.decode("utf-8"))
            existing = doc.get("versions") or {}
            latest = (doc.get("dist-tags") or {}).get("latest", "")
        except ValueError:
            pass
    out = []
    base_name = name.rsplit("/", 1)[-1]
    for rel, path, pkg, readme in sorted(items, key=lambda it: semver_key(it[2]["version"])):
        version = pkg["version"]
        if version in existing:
            out.append((rel, "skipped", "이미 존재"))
            continue
        is_pre = "-" in version.split("+", 1)[0]
        latest_is_pre = "-" in latest.split("+", 1)[0]
        if not latest or (latest_is_pre and not is_pre) or (
                is_pre == latest_is_pre and semver_key(version) > semver_key(latest)):
            tag = "latest"
        else:
            tag = NPM_OLDER_TAG
        data = path.read_bytes()
        b64 = base64.b64encode(data).decode("ascii")
        manifest = dict(pkg)
        manifest.update({
            "_id": f"{name}@{version}",
            "dist": {"shasum": hashlib.sha1(data).hexdigest(),
                     "integrity": "sha512-" + base64.b64encode(hashlib.sha512(data).digest()).decode("ascii"),
                     "tarball": f"{url}/repository/{repo}/{name}/-/{base_name}-{version}.tgz"},
        })
        if readme:
            manifest.setdefault("readme", readme)
        payload = {"_id": name, "name": name, "description": pkg.get("description", ""),
                   "dist-tags": {tag: version}, "versions": {version: manifest},
                   "_attachments": {f"{name}-{version}.tgz": {"content_type": "application/octet-stream",
                                                              "data": b64, "length": len(data)}}}
        if readme:
            payload["readme"] = readme
        raw = json.dumps(payload).encode("utf-8")
        status, resp = client.request("PUT", doc_url, data=raw,
                                      headers={"Content-Type": "application/json", "npm-command": "publish"})
        msg = resp.decode("utf-8", errors="replace").strip().replace("\n", " ")[:200]
        if status in (200, 201, 204):
            out.append((rel, "uploaded", ""))
            existing[version] = True
            if tag == "latest":
                latest = version
        elif status in (400, 403, 409) and _SKIP_RE.search(msg):
            out.append((rel, "skipped", "재배포 금지 저장소에 이미 존재"))
        elif status in (401, 403):
            raise FatalUploadError(f"HTTP {status}: 인증/권한 오류입니다. 계정과 저장소 {repo!r} 의 업로드 권한을 확인하세요.")
        elif status == 404:
            raise FatalUploadError(f"HTTP 404: 저장소 {repo!r} 를 찾을 수 없습니다.")
        else:
            out.append((rel, "failed", f"HTTP {status} {msg}"))
    return out


KINDS = {"maven": "Maven / Gradle 라이브러리", "npm": "npm 패키지", "pypi": "Python 패키지", "apt": "Ubuntu 패키지",
         "docker": "Docker 이미지"}


def run(args) -> int:
    root = Path(args.dir).resolve()
    if not root.is_dir():
        raise BundlerError(f"디렉토리가 없습니다: {root}")
    password = args.password or os.environ.get("NEXUS_PASSWORD")
    if args.user and password is None:
        if not sys.stdin.isatty():
            raise BundlerError("비밀번호가 필요합니다 (--password, 환경 변수 NEXUS_PASSWORD, 또는 터미널 입력).")
        password = getpass.getpass(f"{args.user} 비밀번호: ")

    url = args.url.rstrip("/")
    if "://" not in url:
        url = "http://" + url
    client = HttpClient(no_proxy=args.no_proxy, user=args.user, password=password)

    files = []
    for rel, path in list_files(root):
        if "-SNAPSHOT/" in rel:
            log.warning("SNAPSHOT 은 올리지 않습니다: %s", rel)
            continue
        files.append((rel, path))
    npm_files = sorted((root / "_npm").rglob("*.tgz"))
    pypi_files = sorted(f for f in (root / "_pypi").glob("*") if f.name.endswith((".whl", ".tar.gz", ".zip")))
    apt_files = sorted((root / "_apt").glob("*.deb"))
    apt_repo = getattr(args, "apt_repo", None)
    images = docker.load_images(root)
    if getattr(args, "kinds", None):   # GUI 는 종류별 탭에서 그 종류만 올린다
        kinds = {k.strip().lower() for k in args.kinds.split(",") if k.strip()}
        unknown = kinds - set(KINDS)
        if unknown:
            raise BundlerError(f"알 수 없는 종류: {', '.join(sorted(unknown))} (가능: {', '.join(KINDS)})")
        files, npm_files, pypi_files, apt_files, images = (
            found if kind in kinds else [] for kind, found in zip(KINDS, (files, npm_files, pypi_files, apt_files, images)))
        if not (files or npm_files or pypi_files or apt_files or images):
            wanted = " / ".join(KINDS[k] for k in KINDS if k in kinds)
            raise BundlerError(f"이 폴더에는 올릴 {wanted} 이(가) 없습니다: {root}\n"
                               "오류: Step 1 에서 이 종류를 받은 폴더인지 확인하세요.")
    if not (files or npm_files or pypi_files or apt_files or images):
        raise BundlerError(f"업로드할 파일이 없습니다: {root}")

    # 폴더에 들어 있는 종류마다 올릴 곳이 정해져 있어야 한다
    missing = [text for have, target, text in (
        (files, args.repo, "Maven / Gradle 라이브러리 → --repo (GUI: Maven repository)"),
        (npm_files, args.npm_repo, "npm 패키지 → --npm-repo (GUI: npm repository)"),
        (pypi_files, args.pypi_repo, "Python 패키지 → --pypi-repo (GUI: PyPI repository)"),
        (apt_files, apt_repo, "Ubuntu 패키지 → --apt-repo (GUI: APT repository)"),
        (images, args.docker_url, "Docker 이미지 → --docker-url (GUI: Docker registry address)")) if have and not target]
    if missing:
        raise BundlerError("이 폴더에 들어 있는 것 중 올릴 곳이 지정되지 않은 것이 있습니다.\n"
                           + "\n".join(f"오류:   {m}" for m in missing))

    mib = lambda paths: sum(p.stat().st_size for p in paths) / 1024 / 1024   # noqa: E731
    docker_url = (args.docker_url or "").rstrip("/")
    if docker_url and "://" not in docker_url:
        docker_url = "http://" + docker_url
    base = f"{url}/repository/{args.repo}/"
    if files:
        print(f"업로드 대상: {len(files)}개 파일 ({mib([p for _, p in files]):.1f} MiB) → {base}")
    if npm_files:
        print(f"업로드 대상: npm 패키지 {len(npm_files)}개 ({mib(npm_files):.1f} MiB) → {url}/repository/{args.npm_repo}/")
    if pypi_files:
        print(f"업로드 대상: Python 패키지 파일 {len(pypi_files)}개 ({mib(pypi_files):.1f} MiB) → {url}/repository/{args.pypi_repo}/")
    release = apt.bundle_release(root)
    if apt_files:
        print(f"업로드 대상: Ubuntu 패키지 {len(apt_files)}개 ({mib(apt_files):.1f} MiB, Ubuntu {release or '?'}) "
              f"→ {url}/repository/{apt_repo}/")
    if images:
        print(f"업로드 대상: Docker 이미지 {len(images)}개 → {docker_url}")
    targets = {repo: fmt for have, repo, fmt in (
        (files, args.repo, "maven2"), (npm_files, args.npm_repo, "npm"), (pypi_files, args.pypi_repo, "pypi"),
        (apt_files, apt_repo, "apt")) if have}
    quick = HttpClient(no_proxy=args.no_proxy, user=args.user, password=password, timeout=20, retries=0)
    if targets or not args.dry_run:
        envinfo.nexus(quick, url)
    if args.dry_run:
        checks = check_nexus(quick, url, targets, args.user) if targets else []
        if apt_files and not any(state == "실패" for state, _ in checks):
            checks.append(apt_release_check(quick, url, apt_repo, release))
        if images:
            registry = docker.Registry(no_proxy=args.no_proxy, user=args.user, password=password,
                                       timeout=20, retries=0)
            checks += check_docker(registry, docker_url, args.user)
        return report_checks(checks)

    if targets:
        preflight(client, url, targets)
    if apt_files:
        state, text = apt_release_check(client, url, apt_repo, release)
        if state == "실패":
            raise BundlerError(text)
        if state == "확인 못함":
            log.warning("%s", text)

    results: dict[str, list] = {"uploaded": [], "skipped": [], "failed": []}
    lock = threading.Lock()
    stop = threading.Event()
    done = [0]
    components = [(p.relative_to(root).as_posix(), p) for p in pypi_files + apt_files]
    # npm 은 패키지마다 한 작업으로 묶는다 (한 패키지의 버전들을 낮은 것부터 차례로 올려야 latest 가 맞다)
    npm_groups: dict[str, list] = {}
    for p in npm_files:
        rel = p.relative_to(root).as_posix()
        try:
            pkg, readme = npm_manifest(p)
        except BundlerError as e:
            results["failed"].append({"path": rel, "detail": str(e)})
            log.error("실패: %s (%s)", rel, e)
            continue
        npm_groups.setdefault(pkg["name"], []).append((rel, p, pkg, readme))
    total = len(files) + len(components) + len(npm_files)

    def record(rel: str, state: str, detail: str) -> None:
        with lock:
            results[state].append({"path": rel, "detail": detail})
            done[0] += 1
            if state == "failed":
                log.error("실패: %s (%s)", rel, detail)
            if done[0] % 200 == 0:
                print(f"  진행 {done[0]}/{total}")

    def work(item):
        rel, path = item
        if stop.is_set():
            return
        try:
            if rel.startswith("_npm/"):
                try:
                    outcome = publish_npm_package(client, url, args.npm_repo, rel[len("_npm/"):], path)
                except BundlerError as e:
                    if isinstance(e, FatalUploadError):
                        raise
                    outcome = [(r, "failed", str(e)) for r, *_ in path]
                for r, state, detail in outcome:
                    record(r, state, detail)
                return
            if rel.startswith("_pypi/"):
                state, detail = post_component(client, url, args.pypi_repo, "pypi", path)
            elif rel.startswith("_apt/"):
                state, detail = post_component(client, url, apt_repo, "apt", path)
            else:
                state, detail = put_file(client, base, rel, path, args.check_exists)
        except FatalUploadError as e:
            stop.set()
            raise e
        except BundlerError as e:
            state, detail = "failed", str(e)
        record(rel, state, detail)

    phases: dict[int, list] = {}
    for item in files:
        phases.setdefault(priority(item[0]), []).append(item)
    if components or npm_groups:
        phases[9] = components + [(f"_npm/{name}", items) for name, items in sorted(npm_groups.items())]
    fatal = None
    with ThreadPoolExecutor(max_workers=args.workers) as pool:
        for prio in sorted(phases):
            futures = [pool.submit(work, item) for item in phases[prio]]
            for fut in futures:
                try:
                    fut.result()
                except FatalUploadError as e:
                    fatal = fatal or e
            if fatal:
                break

    pulls: list[str] = []
    if images and not fatal:
        try:
            registry = docker.Registry(no_proxy=args.no_proxy, user=args.user, password=password)
            pulls = docker.push(root, docker_url, registry, results)
        except BundlerError as e:
            fatal = FatalUploadError(f"Docker 이미지 업로드 실패: {e}")

    report_path = Path(args.report)
    report_path.write_text(json.dumps(results, ensure_ascii=False, indent=2), encoding="utf-8")
    print(f"완료: 업로드 {len(results['uploaded'])}, 건너뜀 {len(results['skipped'])}, 실패 {len(results['failed'])} "
          f"(상세: {report_path})")
    for name in pulls:
        print(f"  docker pull {name}")
    if apt_files and not fatal:
        print("\nUbuntu PC 에서 이 저장소를 쓰려면 (처음 한 번, 자세한 것은 README 의 \"Ubuntu (apt)\"):\n"
              "  1) Nexus 저장소의 서명 공개키를 /usr/share/keyrings/nexus-apt.gpg 로 둔다 (gpg --dearmor)\n"
              f"  2) echo \"deb [signed-by=/usr/share/keyrings/nexus-apt.gpg] {url}/repository/{apt_repo}/ "
              f"{release or '<Ubuntu 코드명>'} main\" | sudo tee /etc/apt/sources.list.d/nexus.list\n"
              "  3) sudo apt update  그리고  sudo apt install <패키지>")
    if fatal:
        raise fatal
    return 1 if results["failed"] else 0
