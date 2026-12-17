"""Ubuntu(apt) 수집: Ubuntu 저장소의 색인(Packages)을 읽어 패키지와 그 종속성(.deb)을 모두 받는다.

apt 나 dpkg 없이 Windows 에서도 돌도록 색인을 직접 해석한다. apt 처럼 같은 릴리스의 release / -updates / -security
포켓을 모두 보고 가장 높은 버전을 고른다. Pre-Depends 와 Depends 는 끝까지 따라가고(이미 설치돼 있을 기본 패키지도
받는다), Recommends 는 고른 경우에만 따라간다 (apt 는 저장소에 없는 Recommends 는 조용히 건너뛴다).

.deb 는 out/_apt 에 모으고, 어느 Ubuntu 릴리스용인지 _apt/sneakernet-apt.json 에 적는다
(Nexus 의 apt hosted 저장소는 릴리스(distribution) 하나만 담기 때문에 업로드할 때 맞는지 확인한다).
"""
from __future__ import annotations

import functools
import hashlib
import json
import lzma
import re
import urllib.request
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field
from pathlib import Path

from . import envinfo
from .cache import Cache
from .common import BundlerError, HttpClient, Ticker, log

INFO_FILE = "sneakernet-apt.json"

# 번호로 적어도 알아듣도록. 표에 없는 릴리스는 코드명으로 적으면 된다.
RELEASES = {"18.04": "bionic", "20.04": "focal", "22.04": "jammy", "24.04": "noble", "24.10": "oracular",
            "25.04": "plucky", "25.10": "questing", "26.04": "resolute"}

_SPEC_RE = re.compile(r"^([a-z0-9][a-z0-9+.\-]+)(?:=(\S+))?$")
_DEP_RE = re.compile(r"^([a-z0-9][a-z0-9+.\-]*)(?::[a-z0-9\-]+)?\s*(?:\(\s*(<<|<=|=|>=|>>|<|>)\s*([^)\s]+)\s*\))?")
_FIELDS = {"Package", "Version", "Architecture", "Depends", "Pre-Depends", "Recommends", "Provides", "Filename",
           "Size", "SHA256"}


# ------------------------------------------------------------------- 버전 비교 (dpkg 와 같은 규칙)

def _order(c: str) -> int:
    if not c or c.isdigit():
        return 0
    if c.isalpha():
        return ord(c)
    if c == "~":
        return -1
    return ord(c) + 256


def _verrevcmp(a: str, b: str) -> int:
    i = j = 0
    while i < len(a) or j < len(b):
        first_diff = 0
        while (i < len(a) and not a[i].isdigit()) or (j < len(b) and not b[j].isdigit()):
            ac = _order(a[i] if i < len(a) else "")
            bc = _order(b[j] if j < len(b) else "")
            if ac != bc:
                return ac - bc
            i += 1
            j += 1
        while i < len(a) and a[i] == "0":
            i += 1
        while j < len(b) and b[j] == "0":
            j += 1
        while i < len(a) and j < len(b) and a[i].isdigit() and b[j].isdigit():
            if not first_diff:
                first_diff = ord(a[i]) - ord(b[j])
            i += 1
            j += 1
        if i < len(a) and a[i].isdigit():
            return 1
        if j < len(b) and b[j].isdigit():
            return -1
        if first_diff:
            return first_diff
    return 0


def _split(version: str) -> tuple[int, str, str]:
    epoch, colon, rest = version.partition(":")
    if not colon:
        epoch, rest = "0", version
    upstream, dash, revision = rest.rpartition("-")
    if not dash:
        upstream, revision = rest, ""
    return int(epoch) if epoch.isdigit() else 0, upstream, revision


def compare_versions(a: str, b: str) -> int:
    """a 가 낮으면 음수, 같으면 0, 높으면 양수 (dpkg --compare-versions 와 같은 순서)."""
    ea, ua, ra = _split(a)
    eb, ub, rb = _split(b)
    if ea != eb:
        return ea - eb
    return _verrevcmp(ua, ub) or _verrevcmp(ra, rb)


version_sort_key = functools.cmp_to_key(compare_versions)


def satisfies(version: str, op: str | None, wanted: str | None) -> bool:
    if not op:
        return True
    c = compare_versions(version, wanted or "")
    return {"<<": c < 0, "<": c <= 0, "<=": c <= 0, "=": c == 0, ">=": c >= 0, ">": c >= 0, ">>": c > 0}[op]


# ------------------------------------------------------------------------------ 입력

def parse_spec(text: str) -> tuple[str, str | None]:
    """'zip' 또는 'zip=3.0-12build2' (apt install 과 같은 형식)."""
    m = _SPEC_RE.match(text.strip())
    if not m:
        raise BundlerError(f"Ubuntu 패키지 형식이 올바르지 않습니다 (예: zip 또는 zip=3.0-12build2): {text.strip()!r}")
    return m.group(1), m.group(2)


def release_codename(text: str | None, default: str) -> str:
    """'jammy', '22.04', '22.04.4' → 'jammy'."""
    value = (text or default).strip().lower()
    if re.fullmatch(r"\d+\.\d+(\.\d+)?", value):
        short = ".".join(value.split(".")[:2])
        if short not in RELEASES:
            raise BundlerError(f"Ubuntu {value} 의 코드명을 모릅니다. 코드명으로 적어 주세요 (예: jammy, noble). "
                               f"알고 있는 번호: {', '.join(RELEASES)}")
        return RELEASES[short]
    if not re.fullmatch(r"[a-z]+", value):
        raise BundlerError(f"Ubuntu 버전 형식이 올바르지 않습니다 (예: 22.04 또는 jammy): {value!r}")
    return value


def apt_settings(cfg: dict) -> dict:
    s = dict({"mirror": "https://archive.ubuntu.com/ubuntu/", "ports_mirror": "https://ports.ubuntu.com/ubuntu-ports/",
              "default_release": "jammy", "components": ["main", "restricted", "universe", "multiverse"],
              "pockets": ["", "-updates", "-security"]}, **cfg.get("apt", {}))
    for key in ("mirror", "ports_mirror"):
        s[key] = s[key].rstrip("/") + "/"
    return s


def mirror_for(arch: str, settings: dict) -> str:
    return settings["mirror"] if arch in ("amd64", "i386") else settings["ports_mirror"]


def target_arches(platforms: list[dict]) -> list[str]:
    return list(dict.fromkeys(p["apt_arch"] for p in platforms if p.get("apt_arch")))


# ------------------------------------------------------------------------------ 색인

@dataclass
class Package:
    name: str
    version: str
    arch: str
    filename: str
    size: int
    sha256: str
    mirror: str
    depends: str = ""
    pre_depends: str = ""
    recommends: str = ""
    provides: list[tuple[str, str | None]] = field(default_factory=list)

    def __str__(self) -> str:
        return f"{self.name}={self.version}"


def parse_relations(text: str) -> list[list[tuple[str, str | None, str | None]]]:
    """'a (>= 1) | b, c' → [[(a, '>=', '1'), (b, None, None)], [(c, None, None)]]."""
    groups = []
    for part in text.split(","):
        alts = []
        for alt in part.split("|"):
            m = _DEP_RE.match(alt.strip())
            if m:
                alts.append((m.group(1), m.group(2), m.group(3)))
        if alts:
            groups.append(alts)
    return groups


def parse_packages(text: str, mirror: str) -> list[Package]:
    """Packages 색인(deb822) → Package 목록."""
    found = []
    for stanza in text.split("\n\n"):
        fields: dict[str, str] = {}
        key = None
        for line in stanza.splitlines():
            if line[:1] in (" ", "\t"):
                if key in fields:
                    fields[key] += " " + line.strip()
                continue
            key, _, value = line.partition(":")
            if key in _FIELDS:
                fields[key] = value.strip()
            else:
                key = None
        if not {"Package", "Version", "Filename"} <= fields.keys():
            continue
        provides = [(n, v if op == "=" else None) for (n, op, v), *_ in parse_relations(fields.get("Provides", ""))]
        found.append(Package(fields["Package"], fields["Version"], fields.get("Architecture", ""), fields["Filename"],
                             int(fields.get("Size", "0") or 0), fields.get("SHA256", ""), mirror,
                             fields.get("Depends", ""), fields.get("Pre-Depends", ""), fields.get("Recommends", ""),
                             provides))
    return found


class Index:
    """한 아키텍처의 패키지 색인 (릴리스의 모든 포켓과 구성 요소를 합친 것)."""

    def __init__(self, release: str, arch: str):
        self.release = release
        self.arch = arch
        self.packages: dict[str, dict[str, Package]] = {}          # 이름 → 버전 → Package
        self.providers: dict[str, list[tuple[Package, str | None]]] = {}

    def add(self, packages: list[Package]) -> None:
        for p in packages:
            versions = self.packages.setdefault(p.name, {})
            if p.version in versions:
                continue   # -updates 와 -security 에 같은 버전이 함께 있다
            versions[p.version] = p
            for name, ver in p.provides:
                self.providers.setdefault(name, []).append((p, ver))

    def versions(self, name: str) -> list[str]:
        return sorted(self.packages.get(name, {}), key=version_sort_key)

    def candidates(self, name: str, op: str | None = None, ver: str | None = None) -> list[Package]:
        """이 이름(실제 패키지 또는 가상 패키지)과 버전 조건을 만족하는 것들, 좋은 것부터."""
        real = sorted((p for v, p in self.packages.get(name, {}).items() if satisfies(v, op, ver)),
                      key=lambda p: version_sort_key(p.version), reverse=True)
        provided = [p for p, pv in self.providers.get(name, [])
                    if not op or (pv is not None and satisfies(pv, op, ver))]
        newest: dict[str, Package] = {}   # 제공하는 패키지마다 가장 높은 버전 하나
        for p in provided:
            if p.name not in newest or compare_versions(p.version, newest[p.name].version) > 0:
                newest[p.name] = p
        return real + sorted(newest.values(), key=lambda p: p.name)


def _get(client: HttpClient, url: str) -> bytes:
    code, body = client.get(url)
    if code != 200:
        raise BundlerError(f"Ubuntu 저장소에서 받지 못했습니다 (HTTP {code}): {url}")
    return body


def load_index(client: HttpClient, settings: dict, release: str, arch: str, cache: Cache | None = None) -> Index:
    mirror = mirror_for(arch, settings)
    index = Index(release, arch)
    for pocket in settings["pockets"]:
        suite = release + pocket
        code, body = client.get(f"{mirror}dists/{suite}/Release")
        if code == 404:
            if not pocket:
                raise BundlerError(f"Ubuntu 저장소에 {release} 릴리스가 없습니다: {mirror}dists/{suite}/\n"
                                   "오류:   Ubuntu 버전(코드명)을 확인하세요. 지원이 끝난 릴리스는 old-releases.ubuntu.com 으로 "
                                   "옮겨지므로 repos.json 의 apt.mirror 를 바꿔야 합니다.")
            continue
        if code != 200:
            raise BundlerError(f"Ubuntu 저장소에서 받지 못했습니다 (HTTP {code}): {mirror}dists/{suite}/Release")
        release_text = body.decode("utf-8", errors="replace")
        sums = dict((m.group(3), (m.group(1), int(m.group(2)))) for m in
                    re.finditer(r"^ ([0-9a-f]{64})\s+(\d+)\s+(\S+)$",
                                release_text.split("SHA256:", 1)[-1], re.M))
        for comp in settings["components"]:
            rel = f"{comp}/binary-{arch}/Packages.xz"
            if rel not in sums:
                continue   # 이 포켓에 없는 구성 요소
            # 색인은 Release 에 적힌 SHA256 으로 찾는다 (Release 는 매번 새로 받으므로 색인이 바뀌면 다시 받는다)
            data = cache.read("apt", _sha_key(sums[rel][0])) if cache else None
            if data is None or hashlib.sha256(data).hexdigest() != sums[rel][0]:
                log.info("Ubuntu 색인 받는 중: %s %s (%.1f MiB)", suite, rel, sums[rel][1] / 1048576)
                data = _get(client, f"{mirror}dists/{suite}/{rel}")
                if hashlib.sha256(data).hexdigest() != sums[rel][0]:
                    raise BundlerError(f"Ubuntu 색인의 체크섬이 Release 와 다릅니다: {mirror}dists/{suite}/{rel}")
                if cache:
                    cache.put("apt", _sha_key(sums[rel][0]), data)
            else:
                log.info("Ubuntu 색인: %s %s (다운로드 캐시)", suite, rel)
            index.add(parse_packages(lzma.decompress(data).decode("utf-8", errors="replace"), mirror))
    log.info("Ubuntu %s %s 색인: 패키지 %d개", release, arch, len(index.packages))
    return index


# ------------------------------------------------------------------------------ 해석

@dataclass
class Plan:
    release: str
    arches: list[str]
    packages: dict[str, Package] = field(default_factory=dict)    # Filename → Package
    missing: dict[str, str] = field(default_factory=dict)          # 적은 것 중 저장소에 없는 것 → '오류:' 줄들
    failed: dict[str, str] = field(default_factory=dict)           # 종속성을 채우지 못한 것 → '오류:' 줄들
    warnings: list[str] = field(default_factory=list)


def _describe_missing(index: Index, name: str, version: str | None) -> str:
    where = f"(Ubuntu {index.release}, {index.arch})"
    if name not in index.packages:
        providers = sorted({p.name for p, _ in index.providers.get(name, [])})
        if providers:
            return (f"오류: {name} 은(는) 여러 패키지가 제공하는 가상 패키지입니다 {where}\n"
                    f"오류:   이 중 하나를 적어 주세요: {', '.join(providers[:10])}")
        return f"오류: 이런 Ubuntu 패키지는 없습니다: {name} {where}\n오류:   이름의 철자를 확인하세요."
    return (f"오류: 버전 {version} 은(는) 없습니다: {name}={version} {where}\n"
            f"오류:   {name} 의 버전: {', '.join(index.versions(name)[-8:])}")


def resolve(index: Index, specs: list[tuple[str, str | None]], recommends: bool) -> tuple[
        dict[str, Package], dict[str, str], dict[str, str]]:
    """(받을 것 {Filename: Package}, 적은 것 중 없는 것, 종속성을 채우지 못한 것)."""
    chosen: dict[tuple[str, str], Package] = {}
    missing: dict[str, str] = {}
    failed: dict[str, list[str]] = {}

    def satisfied(name: str, op: str | None, ver: str | None) -> bool:
        for p in chosen.values():
            if p.name == name and satisfies(p.version, op, ver):
                return True
            if any(n == name and (not op or (pv is not None and satisfies(pv, op, ver))) for n, pv in p.provides):
                return True
        return False

    queue: list[tuple[Package, str]] = []

    def take(p: Package, root: str) -> None:
        if (p.name, p.version) not in chosen:
            chosen[(p.name, p.version)] = p
            queue.append((p, root))

    for name, version in specs:
        spec = f"{name}={version}" if version else name
        if version:
            pkg = index.packages.get(name, {}).get(version)
        else:
            cands = index.candidates(name)
            real = [c for c in cands if c.name == name]
            pkg = real[0] if real else (cands[0] if len({c.name for c in cands}) == 1 else None)
        if pkg is None:
            missing[spec] = _describe_missing(index, name, version)
        else:
            take(pkg, spec)

    while queue:
        pkg, root = queue.pop(0)
        relations = [(g, True) for g in parse_relations(pkg.pre_depends) + parse_relations(pkg.depends)]
        if recommends:
            relations += [(g, False) for g in parse_relations(pkg.recommends)]
        for alts, required in relations:
            if any(satisfied(*alt) for alt in alts):
                continue
            for alt in alts:
                cands = index.candidates(*alt)
                if cands:
                    take(cands[0], root)
                    break
            else:
                if required:
                    text = " | ".join(f"{n} ({op} {v})" if op else n for n, op, v in alts)
                    failed.setdefault(root, []).append(f"{pkg} 이(가) 요구하는 {text}")
    where = f"(Ubuntu {index.release}, {index.arch})"
    failed_text = {root: f"오류: 종속성을 모두 채우지 못했습니다: {root} {where}\n"
                         + "\n".join(f"오류:   저장소에 없습니다: {w}" for w in dict.fromkeys(whys))
                   for root, whys in failed.items()}
    return {p.filename: p for p in chosen.values()}, missing, failed_text


def plan(specs: list[str], release: str, platforms: list[dict], settings: dict, client: HttpClient,
         recommends: bool, cache: Cache | None = None) -> Plan:
    """색인을 받아 받을 .deb 목록을 정한다 (아직 받지 않는다)."""
    parsed = [parse_spec(s) for s in specs]
    arches = target_arches(platforms)
    if not arches:
        raise BundlerError("Ubuntu 패키지: 선택한 대상 시스템 중 Ubuntu 용(linux-x86_64, linux-aarch64)이 없습니다.")
    envinfo.note(f"Ubuntu 저장소: {release}, {', '.join(arches)} ({', '.join(dict.fromkeys(mirror_for(a, settings) for a in arches))})")
    result = Plan(release, arches)
    per_arch_missing: dict[str, list[str]] = {}
    for arch in arches:
        index = load_index(client, settings, release, arch, cache)
        packages, missing, failed = resolve(index, parsed, recommends)
        result.packages.update(packages)
        for spec, text in missing.items():
            per_arch_missing.setdefault(spec, []).append(text)
        for spec, text in failed.items():
            result.failed.setdefault(spec, text)
    for spec, texts in per_arch_missing.items():
        if len(texts) == len(arches):   # 어느 아키텍처에도 없다
            result.missing[spec] = texts[0]
        else:
            result.warnings.append(f"Ubuntu 패키지 {spec} 은(는) 일부 아키텍처에만 있습니다: " + " / ".join(
                t.splitlines()[0].removeprefix("오류: ") for t in texts))
    return result


# --------------------------------------------------------------------------- 다운로드

def _sha_key(sha256: str) -> str:
    return f"sha256/{sha256[:2]}/{sha256}"


def _download(client: HttpClient, pkg: Package, target: Path, cache: Cache | None = None) -> None:
    url = pkg.mirror + pkg.filename
    if cache and pkg.sha256 and cache.copy_to("apt", _sha_key(pkg.sha256), target):
        return
    for attempt in range(3):
        digest = hashlib.sha256()
        try:
            req = urllib.request.Request(url, headers={"User-Agent": "sneakernet/0.1"})
            with client.opener.open(req, timeout=client.timeout) as resp, open(target, "wb") as fh:
                while chunk := resp.read(1 << 20):
                    digest.update(chunk)
                    fh.write(chunk)
        except OSError as e:
            if attempt == 2:
                raise BundlerError(f"받지 못했습니다: {url}: {e}") from None
            continue
        if pkg.sha256 and digest.hexdigest() != pkg.sha256:
            target.unlink(missing_ok=True)
            if attempt == 2:
                raise BundlerError(f"체크섬이 색인과 다릅니다: {url}")
            continue
        if cache and pkg.sha256:
            cache.put_file("apt", _sha_key(pkg.sha256), target)
        return


def collect(the_plan: Plan, out: Path, client: HttpClient, workers: int,
            cache: Cache | None = None) -> tuple[int, list[str]]:
    """out/_apt 에 .deb 를 받는다. (파일 수, 문제) 를 돌려준다."""
    dest = out / "_apt"
    dest.mkdir(parents=True, exist_ok=True)
    packages = sorted(the_plan.packages.values(), key=lambda p: p.filename)
    total = sum(p.size for p in packages)
    log.info("Ubuntu 패키지 %d개 받는 중 (%.1f MiB)", len(packages), total / 1048576)
    ticker = Ticker("Ubuntu 패키지 받기", len(packages))
    problems: list[str] = []

    def fetch(pkg: Package) -> None:
        try:
            _download(client, pkg, dest / pkg.filename.rsplit("/", 1)[-1], cache)
        except BundlerError as e:
            problems.append(str(e))
        finally:
            ticker.step()

    with ThreadPoolExecutor(max_workers=max(1, workers)) as pool:
        list(pool.map(fetch, packages))
    (dest / INFO_FILE).write_text(json.dumps({
        "release": the_plan.release, "architectures": the_plan.arches,
        "packages": [f"{p.name}={p.version} ({p.arch})" for p in packages]}, ensure_ascii=False, indent=2),
        encoding="utf-8")
    return sum(1 for f in dest.glob("*.deb")), problems


def bundle_release(bundle: Path) -> str:
    """업로드할 폴더의 .deb 가 어느 Ubuntu 릴리스용인지 (모르면 빈 문자열)."""
    try:
        return json.loads((bundle / "_apt" / INFO_FILE).read_text(encoding="utf-8")).get("release", "")
    except (OSError, ValueError, AttributeError):
        return ""


def sources_line(url: str, repo: str, release: str) -> str:
    return f"deb {url}/repository/{repo}/ {release} main"
