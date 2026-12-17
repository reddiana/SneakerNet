"""collect 서브커맨드: 입력 해석 → 수집 → 정규화 → 교차 해석 → 보강 → 반입용 디렉토리 출력."""
from __future__ import annotations

import contextlib
import csv
import re
import shutil
import tempfile
import xml.etree.ElementTree as ET
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from . import apt, docker, envinfo, gradle, maven, normalize, npm, pypi
from .common import (GAV, BundlerError, add_repositories, parse_coordinate, HttpClient, Ticker, host_platform_key, load_config, log,
                     select_platforms)
from .cache import Cache, MavenProxy, cached_maven_get, default_dir, maven_cached
from .enrich import Enricher, parse_pom_bytes
from .tools import Toolchain


# ----------------------------------------------------------------------- 입력 처리

def classify_input(path: Path) -> str:
    name = path.name.lower()
    if name.endswith((".gradle", ".gradle.kts")):
        return "gradle"
    if name.endswith((".xml", ".pom")):
        return "maven"
    if name.endswith(".json"):
        return "npm"
    if name.endswith(".txt"):
        return "pypi"
    raise BundlerError("입력 파일 형식을 알 수 없습니다 (pom.xml, build.gradle[.kts], package.json / package-lock.json, "
                       f"requirements.txt 중 하나여야 함): {path}")


def input_warnings(path: Path, kind: str, text: str) -> list[str]:
    """단독 파일 해석이 실패하거나 불완전해질 수 있는 패턴을 미리 알려준다."""
    warns = []
    if kind == "maven":
        if re.search(r"<relativePath>\s*[^<\s][^<]*</relativePath>", text):
            warns.append(f"{path.name}: <relativePath> 로 로컬 parent POM 을 참조합니다. 파일 하나만 입력하면 "
                         "parent 는 원격 저장소에서만 찾으므로 해석이 실패할 수 있습니다.")
        if "<modules>" in text:
            warns.append(f"{path.name}: 멀티모듈 pom 입니다. 하위 모듈은 수집되지 않습니다.")
    else:
        if re.search(r"\blibs\.[A-Za-z]", text) or "versionCatalogs" in text:
            warns.append(f"{path.name}: 버전 카탈로그(libs.versions.toml)를 사용합니다. "
                         "같은 위치의 gradle/libs.versions.toml 이 있으면 함께 복사해서 사용합니다.")
        if re.search(r"^\s*apply\s+from\s*:", text, re.M) or "rootProject.file(" in text:
            warns.append(f"{path.name}: 다른 파일을 참조하는 스크립트(apply from 등)입니다. 해석이 실패할 수 있습니다.")
    return warns


def prepare_maven_project(src: Path, dest: Path) -> Path:
    dest.mkdir(parents=True, exist_ok=True)
    pom = dest / "pom.xml"
    shutil.copy2(src, pom)
    return pom


def prepare_gradle_project(src: Path, dest: Path, warnings: list[str]) -> Path:
    dest.mkdir(parents=True, exist_ok=True)
    kts = src.name.lower().endswith(".kts")
    shutil.copy2(src, dest / ("build.gradle.kts" if kts else "build.gradle"))
    src_dir = src.parent
    settings_src = next((src_dir / n for n in ("settings.gradle", "settings.gradle.kts") if (src_dir / n).exists()), None)
    if settings_src and not re.search(r"\binclude\b", settings_src.read_text(encoding="utf-8", errors="replace")):
        shutil.copy2(settings_src, dest / settings_src.name)
    else:
        if settings_src:
            warnings.append(f"{settings_src.name} 에 하위 프로젝트(include)가 있어 사용하지 않고 단일 프로젝트로 해석합니다.")
        (dest / ("settings.gradle.kts" if kts else "settings.gradle")).write_text(
            "rootProject.name = 'bundler-input'\n" if not kts else 'rootProject.name = "bundler-input"\n',
            encoding="utf-8")
    if (src_dir / "gradle.properties").exists():
        shutil.copy2(src_dir / "gradle.properties", dest / "gradle.properties")
    gdir = src_dir / "gradle"
    if gdir.is_dir():
        for toml in gdir.glob("*.toml"):
            (dest / "gradle").mkdir(exist_ok=True)
            shutil.copy2(toml, dest / "gradle" / toml.name)
    return dest


def _copy_sample(proj: Path, out: Path, name: str) -> None:
    target = out / "_samples" / name
    shutil.copytree(proj, target, ignore=shutil.ignore_patterns(".gradle", "build", "target"), dirs_exist_ok=True)


# ------------------------------------------------------------------------- 본 처리

def _tool(chain: Toolchain, name: str, override: str | None, required: bool, wanted: bool) -> str | None:
    """required: 없으면 오류. wanted: 자동 받기가 켜져 있으면 받아서라도 갖춘다."""
    needed = required or (wanted and chain.download)
    try:
        return chain.program(name, override, needed=needed)
    except BundlerError:
        if needed:
            raise
        return None


def describe_missing(coords: list[GAV], repos: list[dict], client: HttpClient, source: str = "") -> list[str]:
    """저장소에 없는 것이 확실한(모든 저장소가 404) 좌표마다 사람이 읽을 설명을 돌려준다."""
    missing = list(missing_coordinates(coords, repos, client, source).values())
    if missing:
        missing.append("오류: 찾아본 저장소: " + ", ".join(r["id"] for r in repos))
    return missing


def missing_files(rels: list[str], repos: list[dict], client: HttpClient) -> dict[str, str]:
    """저장소 어디에도 없는 것이 확실한 파일(저장소 경로) → 설명('오류:' 줄)."""
    def absent(rel: str) -> bool:
        return all(client.head(repo["url"] + rel) == 404 for repo in repos)

    try:
        with ThreadPoolExecutor(max_workers=8) as pool:
            flags = list(pool.map(absent, rels))
    except BundlerError:
        return {}
    return {rel: f"오류: 저장소에 {rel.rsplit('/', 1)[-1]} 파일이 없습니다 (classifier 나 type 철자를 확인하세요)"
            for rel, gone in zip(rels, flags) if gone}


def missing_coordinates(coords: list[GAV], repos: list[dict], client: HttpClient, source: str = "",
                        packaging: dict[GAV, str] | None = None, cache: Cache | None = None) -> dict[GAV, str]:
    """저장소에 없는 것이 확실한 좌표 → 설명('오류:' 로 시작하는 줄들).

    packaging 을 주면 POM 을 받아 읽어 좌표의 <packaging> 을 채운다. parent / BOM 처럼 jar 가 없는(pom) 좌표는
    Maven 에서 <type>pom</type>, Gradle 에서 platform() 으로 해석해야 하기 때문이다.
    """
    missing: dict[GAV, str] = {}
    ticker = Ticker("저장소에 있는지 확인: 좌표", len(coords)) if len(coords) > 20 else None
    if ticker:
        log.info("저장소에 있는지 확인: 좌표 %d개", len(coords))

    def absent(gav: GAV) -> bool:
        try:
            for repo in repos:   # 한 곳에라도 있으면 더 묻지 않는다
                url = repo["url"] + gav.file("pom")
                if packaging is None:
                    if (cache and maven_cached(cache, url)) or client.head(url) != 404:
                        return False
                    continue
                code, body = cached_maven_get(cache, client, url) if cache else client.get(url)
                if code == 200 and (info := parse_pom_bytes(body, url)):
                    packaging[gav] = info.packaging
                if code != 404:
                    return False
            return True
        finally:
            if ticker:
                ticker.step()

    try:
        with ThreadPoolExecutor(max_workers=8) as pool:
            flags = list(pool.map(absent, coords))
    except BundlerError:
        return {}   # 저장소에 닿지 못하면 판단하지 않는다
    for gav, gone in zip(coords, flags):
        if not gone:
            continue
        # 빌드 파일에서 이 좌표가 적힌 곳을 알려 준다 (artifact 이름이 있는 줄, 가능하면 버전도 가까이 있는 줄)
        lines = source.splitlines()
        hits = [i for i, line in enumerate(lines) if re.search(rf"(?<![\w.\-]){re.escape(gav.artifact)}(?![\w.\-])", line)]
        near = [i for i in hits if gav.version in "\n".join(lines[i:i + 3])]
        where = f" ({(near or hits)[0] + 1}번째 줄)" if hits else ""
        versions: list[str] = []
        for repo in repos:
            try:
                code, body = client.get(f"{repo['url']}{gav.group.replace('.', '/')}/{gav.artifact}/maven-metadata.xml")
            except BundlerError:
                continue
            if code == 200:
                versions += re.findall(r"<version>\s*([^<\s]+)\s*</version>", body.decode("utf-8", errors="replace"))
        if versions:
            recent = list(dict.fromkeys(versions))[-8:]   # 메타데이터에 적힌 순서(출시 순)
            missing[gav] = (f"오류: 버전 {gav.version} 은(는) 없습니다: {gav}{where}\n"
                            f"오류:   {gav.group}:{gav.artifact} 의 최근 버전: {', '.join(recent)}")
            # 1.8.3.redhat-7 처럼 빌드 번호만 다른 판이 있으면 그것도 보여 준다 (최근 버전 목록에는 잘 안 나온다)
            if (base := re.match(r"\d+(?:\.\d+)*", gav.version)) and "." in base.group():
                same = [v for v in dict.fromkeys(versions)
                        if v not in recent and re.match(rf"{re.escape(base.group())}(?![\d])", v)]
                if same:
                    missing[gav] += f"\n오류:   {base.group()} 의 다른 판: {', '.join(same[-8:])}"
        else:
            missing[gav] = (f"오류: 이런 라이브러리는 없습니다: {gav}{where}\n"
                            f"오류:   group 과 artifact 의 철자를 확인하세요.")
    return missing


# Maven / Gradle 이 "찾지 못했다"고 남기는 문장들. 프로젝트 자신의 좌표나 플러그인 goal 은 잡지 않도록 문장별로 맞춘다.
_NOT_FOUND_RES = [re.compile(p) for p in (
    r"Could not find artifact ([\w.\-]+(?::[\w.\-]+){2,4})",
    r"([\w.\-]+(?::[\w.\-]+){2,4}) \(absent\)",
    r"([\w.\-]+(?::[\w.\-]+){2,4}) was not found in ",
    r"Plugin ([\w.\-]+(?::[\w.\-]+){2}) or one of its dependencies could not be resolved",
    r"Could not find ([\w.\-]+:[\w.\-]+:[\w.\-]+)",
)]


def not_found_gavs(text: str) -> list[GAV]:
    """Maven/Gradle 출력에서 찾지 못했다는 좌표를 뽑는다 (group:artifact[:type[:classifier]]:version)."""
    found: list[GAV] = []
    for rx in _NOT_FOUND_RES:
        for token in rx.findall(text):
            parts = token.rstrip(".").split(":")
            gav = GAV(parts[0], parts[1], parts[-1])
            if gav not in found:
                found.append(gav)
    return found


def missing_dependencies(gav: GAV, whys: list[str], repos: list[dict], client: HttpClient) -> list[str]:
    """좌표 해석이 실패한 이유에 나온 "찾지 못한" 좌표 중 저장소에 정말 없는 것을 설명하는 줄들.

    Maven 은 오류에 저장소 하나(central 등)만 적어 다른 저장소는 안 본 것처럼 보이므로, 모든 저장소에 직접 물어본다.
    """
    suspects = [g for g in not_found_gavs("\n".join(whys)) if g != gav]
    missing = missing_coordinates(suspects, repos, client)
    if not missing:
        return []
    lines = [f"오류:   {gav} 이(가) 요구하는 것이 설정된 저장소 어디에도 없습니다 "
             f"(찾아본 저장소: {', '.join(r['id'] for r in repos)}):"]
    for text in missing.values():
        lines += ["오류:     " + line.removeprefix("오류:").strip() for line in text.splitlines()]
    return lines


def explain_failure(error: BundlerError, path: Path, logfile: Path, repos: list[dict], client: HttpClient) -> BundlerError:
    """빌드 파일 해석 실패가 저장소에 없는 좌표 때문이면 그 사실을 앞세운 오류로 바꾼다."""
    try:
        log_text = logfile.read_text(encoding="utf-8", errors="replace")
    except OSError:
        log_text = ""
    source = path.read_text(encoding="utf-8", errors="replace")
    suspects = not_found_gavs(f"{error}\n{log_text}")
    # Maven 은 첫 번째 실패만 알려 주므로, 파일에 버전까지 적힌 좌표도 함께 확인해 한 번에 모두 보여 준다.
    suspects += [g for g in pom_literal_gavs(source) if g not in suspects]
    missing = describe_missing(suspects, repos, client, source)
    if not missing:
        return error
    if any("없습니다:" in m and "번째 줄)" not in m.splitlines()[0] for m in missing):
        missing.append("오류: 줄 번호가 없는 좌표는 이 파일에 직접 적힌 것이 아니라 다른 라이브러리가 요구하는 것입니다.")
    return BundlerError(f"{path.name} 이(가) 요구하는 좌표가 저장소에 없습니다: {path}\n" + "\n".join(missing)
                        + f"\n오류: 전체 로그: {logfile}")


def pom_literal_gavs(source: str) -> list[GAV]:
    """pom.xml 본문에 groupId/artifactId/version 이 나란히 적힌 좌표 (버전의 ${속성} 은 같은 파일의 값으로 바꾼다)."""
    try:
        root = ET.fromstring(source.encode("utf-8"))
    except ET.ParseError:
        return []
    name = lambda el: el.tag.rsplit("}", 1)[-1]   # noqa: E731
    props = {name(p): (p.text or "").strip() for el in root if name(el) == "properties" for p in el}
    found: list[GAV] = []
    for el in root.iter():   # 프로젝트 자신의 좌표는 빼고 parent / dependency / plugin / extension 만 본다
        if name(el) not in ("parent", "dependency", "plugin", "extension"):
            continue
        part = {name(c): (c.text or "").strip() for c in el}
        g = part.get("groupId") or ("org.apache.maven.plugins" if name(el) == "plugin" else "")
        a = part.get("artifactId", "")
        v = re.sub(r"\$\{([\w.\-]+)\}", lambda m: props.get(m.group(1), m.group(0)), part.get("version", ""))
        if g and a and v and "${" not in f"{g}{a}{v}" and not v.endswith("-SNAPSHOT") and not re.search(r"[\[\(,]", v):
            if GAV(g, a, v) not in found:
                found.append(GAV(g, a, v))
    return found


def _collect_java(args, cfg: dict, platforms: list[dict], host: str, inputs: list[Path], kinds: list[str],
                  coords: list[GAV], out: Path, work: Path, checker: HttpClient, warnings: list[str],
                  failed: dict[str, str], chain: Toolchain, pom_only: set[GAV] | None = None,
                  cache: Cache | None = None, proxy: MavenProxy | None = None):
    """Maven / Gradle 입력과 단일 좌표를 해석해 stage 에 모으고 보강한다. (stage, origins, enricher) 를 돌려준다.

    proxy 가 있으면 mvn / gradle 은 저장소 대신 그 주소를 본다 (다운로드 캐시). 직접 확인과 보강은 원래 주소로 한다.
    """
    repos = cfg["repositories"]
    tool_repos = proxy.repos(repos) if proxy else repos
    unmap = proxy.unmap if proxy else (lambda text: text)
    gradle.proxy_base = proxy.base if proxy else None
    logdir = work / "logs"
    stage = work / "stage"
    stage.mkdir()
    cross = not args.no_cross
    both = cross or bool(coords)   # 교차 해석과 좌표 해석에는 두 도구가 다 필요하다
    chain.use_java()
    gradle.fallback_java = chain.gradle_java
    mvn = _tool(chain, "mvn", args.mvn_cmd, required="maven" in kinds, wanted=both)
    grd = _tool(chain, "gradle", args.gradle_cmd, required="gradle" in kinds, wanted=both)
    if coords and not (mvn or grd):
        raise BundlerError("--coordinate 는 mvn 또는 gradle 이 필요합니다.")

    origins: dict[str, str] = {}
    snapshots: set[str] = set()
    maven_losers: set[GAV] = set()
    gradle_requested: set[GAV] = set()
    gradle_selected: set[GAV] = set()
    roots_for_gradle: set[GAV] = set()   # Maven 입력 → Gradle 소비자를 위해 Gradle 로 교차 해석
    roots_for_maven: set[GAV] = set()    # Gradle 입력 → Maven 소비자를 위해 Maven 으로 교차 해석

    def import_all() -> None:
        log.info("받은 파일을 반입 폴더 구조로 모으는 중")
        for ghome_or_m2, fn in ((work / "m2", normalize.import_maven_local),
                                (work / "gradle-home", normalize.import_gradle_cache)):
            _, snaps = fn(ghome_or_m2, stage, origins)
            snapshots.update(snaps)

    # ---- 1) 입력 파일별 1차 해석 (입력한 도구로, 플랫폼마다 한 번씩)
    for idx, (path, kind) in enumerate(zip(inputs, kinds)):
        text = path.read_text(encoding="utf-8", errors="replace")
        warnings.extend(input_warnings(path, kind, text))
        proj = work / "projects" / str(idx)
        if kind == "maven":
            pom = prepare_maven_project(path, proj)
            _copy_sample(proj, out, f"{idx:02d}-{path.parent.name or 'maven'}-maven")
            for plat in platforms:
                try:
                    res = maven.resolve_project(pom, work, tool_repos, plat, host, mvn, args.maven_goals, logdir)
                except BundlerError as e:
                    raise explain_failure(BundlerError(unmap(str(e))), path, logdir / f"maven-{plat['key']}.log", repos, checker) from None
                maven_losers |= res.losers
                roots_for_gradle |= res.direct | res.losers
        else:
            prepare_gradle_project(path, proj, warnings)
            _copy_sample(proj, out, f"{idx:02d}-{path.parent.name or 'gradle'}-gradle")
            for plat in platforms:
                try:
                    gres = gradle.resolve_project(proj, work, tool_repos, plat, host, grd, logdir)
                except BundlerError as e:
                    raise explain_failure(BundlerError(unmap(str(e))), path, logdir / f"gradle-project-{plat['key']}.log", repos, checker) from None
                gradle_requested |= gres.requested
                gradle_selected |= gres.selected
                roots_for_maven |= gres.direct
    import_all()

    # ---- 2) 단일 좌표: 두 도구가 각자 해석
    if coords:
        sample = out / "_samples" / "coordinates"
        sample.mkdir(parents=True, exist_ok=True)
        (sample / "pom.xml").write_text(maven.synthetic_pom(coords), encoding="utf-8")
        (sample / "build.gradle").write_text(gradle.single_build(coords[0]) if len(coords) == 1 else
                                             "plugins { id 'java-library' }\nrepositories { mavenCentral() }\ndependencies {\n"
                                             + "".join(f"    implementation '{c}'\n" for c in coords) + "}\n",
                                             encoding="utf-8")
        (sample / "settings.gradle").write_text("rootProject.name = 'coordinates'\n", encoding="utf-8")
        if not (mvn and grd):
            warnings.append("mvn 또는 gradle 이 없어 좌표를 한 가지 도구로만 해석했습니다. 반대 도구용 메타데이터는 보강 단계에서만 채워집니다.")
        # 좌표 하나가 실패해도 나머지는 받는다. 실패한 좌표는 도구와 이유를 붙여 끝에 모아 보여 준다.
        reasons: dict[GAV, list[str]] = {}
        for plat in platforms:
            tag = f"coords-{plat['key']}"
            if mvn:
                for gav, why in maven.resolve_coordinates(coords, work, tool_repos, plat, host, mvn, logdir, tag,
                                                          pom_only=pom_only, strict=True).items():
                    reasons.setdefault(gav, []).append(f"Maven [{plat['key']}]: {unmap(why)} (로그: {logdir / f'maven-{tag}.log'})")
            if grd:
                gres = gradle.resolve_coordinates(coords, work, tool_repos, plat, host, grd, logdir, tag,
                                                  pom_only=pom_only, strict=True)
                for gav, why in gradle.failed_coordinates(gres, coords).items():
                    reasons.setdefault(gav, []).append(f"Gradle [{plat['key']}]: {unmap(why)} (로그: {logdir / f'gradle-{tag}.log'})")
        for gav, whys in sorted(reasons.items()):
            failed[str(gav)] = (f"오류: 해석하지 못했습니다: {gav}\n"
                                + "".join(f"{m}\n" for m in missing_dependencies(gav, whys, repos, checker))
                                + "\n".join(f"오류:   {w}" for w in dict.fromkeys(whys)))
        import_all()

    # ---- 3) 교차 해석: 입력하지 않은 쪽 도구로 직접 의존성과 탈락 버전을 해석
    if cross:
        gradle_losers = gradle_requested - gradle_selected
        roots_for_maven |= gradle_losers
        have = normalize.scan_gavs(stage)
        no_jar = {g for g in have if not any(f.endswith((".jar", ".aar", ".war")) for f in have[g])}
        if roots_for_gradle:
            if grd:
                gradle.resolve_coordinates(sorted(roots_for_gradle), work, tool_repos, None, host, grd, logdir, "cross",
                                           pom_only=roots_for_gradle & no_jar)
            else:
                warnings.append("gradle 이 없어 Gradle 소비자용 교차 해석을 건너뛰었습니다.")
        if roots_for_maven:
            if mvn:
                maven.resolve_coordinates(sorted(roots_for_maven), work, tool_repos, None, host, mvn, logdir, "cross",
                                          pom_only=roots_for_maven & no_jar)
            else:
                warnings.append("mvn 이 없어 Maven 소비자용 교차 해석을 건너뛰었습니다.")
        import_all()
    gradle_losers_all = gradle_requested - gradle_selected

    normalize.remove_junk(stage)

    # ---- 4) 보강: POM/parent/BOM, .module, 대표 아티팩트, 네이티브, 탈락 버전
    seeds = set(normalize.scan_gavs(stage))
    if not args.no_losers:
        seeds |= maven_losers | gradle_losers_all
    seeds = {g for g in seeds if not g.version.endswith("-SNAPSHOT")}
    client = HttpClient(no_proxy=args.no_proxy)
    log.info("보강 시작: GAV %d개", len(seeds))
    enricher = Enricher(stage, repos, client, platforms, cfg["native_hints"], origins,
                        with_sources=False, workers=args.workers, cache=cache).run(seeds)

    if snapshots:
        warnings.append(f"SNAPSHOT 버전 {len(snapshots)}개는 반입 대상에서 제외했습니다: " + ", ".join(sorted(snapshots)[:5]))
    normalize.remove_junk(stage)
    return stage, origins, enricher


def check_extra_repositories(added: list[dict], client: HttpClient) -> None:
    """추가한 저장소에 접속되는지 먼저 본다. 주소를 잘못 적으면 그 저장소의 것만 '없는 라이브러리'로 나오기 때문이다.

    저장소 첫 주소는 404 / 403 을 주는 곳이 많아 응답 코드는 보지 않고, 접속 자체가 안 될 때만 멈춘다.
    """
    for repo in added:
        try:
            client.head(repo["url"])
        except BundlerError as e:
            raise BundlerError(f"추가한 Maven 저장소에 접속할 수 없습니다: {repo['url']}\n오류: {e}") from None


def run(args) -> int:
    cfg = load_config(args.repos_config)
    added = add_repositories(cfg, getattr(args, "maven_repo", None))
    repos = cfg["repositories"]
    platforms = select_platforms(cfg, args.platforms)
    host = host_platform_key()

    inputs = [Path(p).resolve() for p in (args.input or [])]
    coord_entries = [(c.strip(), *parse_coordinate(c)) for c in (args.coordinate or []) if c.strip()]
    coords = list(dict.fromkeys(gav for _, gav, _ in coord_entries))
    npm_specs = [npm.parse_spec(s) for s in (args.npm or [])]
    pypi_specs = [s.strip() for s in (args.pypi or []) if s.strip()]
    images = [docker.parse_ref(s) for s in (args.image or [])]
    apt_specs = list(dict.fromkeys(s.strip() for s in (getattr(args, "apt", None) or []) if s.strip()))
    for s in apt_specs:
        apt.parse_spec(s)   # 형식 오류는 아무것도 받기 전에
    if not (inputs or coords or npm_specs or pypi_specs or images or apt_specs):
        raise BundlerError("받을 것이 없습니다. --input (pom.xml / build.gradle / package.json / requirements.txt), "
                           "--coordinate (group:artifact:version), --npm (이름@버전), --pypi (이름==버전), "
                           "--apt (Ubuntu 패키지), --image (이름:태그) 중 하나가 필요합니다.")
    for p in inputs:
        if not p.is_file():
            raise BundlerError(f"입력 파일이 없습니다: {p}")
    kinds = [classify_input(p) for p in inputs]
    by_kind = lambda *wanted: [p for p, k in zip(inputs, kinds) if k in wanted]   # noqa: E731
    npm_registry = cfg.get("npm_registry", "https://registry.npmjs.org/").rstrip("/") + "/"
    pypi_index = cfg.get("pypi_index", "https://pypi.org/simple/").rstrip("/") + "/"
    python_versions = pypi.parse_versions(args.python_versions)

    # 직접 적은 것이 저장소에 있는지 먼저 확인한다. 없는 것은 빼고 나머지를 받는다 (모두 없으면 받지 않고 끝낸다).
    checker = HttpClient(no_proxy=args.no_proxy, timeout=20, retries=1)
    cache = Cache(None if getattr(args, "no_cache", False) else (getattr(args, "cache_dir", None) or default_dir()))
    if coords or by_kind("maven", "gradle"):
        check_extra_repositories(added, checker)
    failed: dict[str, str] = {}   # 받지 못한 것 → 설명('오류:' 줄들). 끝에 모아 보여 준다.
    apt_plan = None
    if apt_specs:   # 색인을 받아 종속성까지 정해 둔다 (저장소에 없는 것은 아래에서 함께 뺀다)
        apt_cfg = apt.apt_settings(cfg)
        apt_plan = apt.plan(apt_specs, apt.release_codename(getattr(args, "ubuntu_release", None), apt_cfg["default_release"]),
                            platforms, apt_cfg, HttpClient(no_proxy=args.no_proxy),
                            bool(getattr(args, "apt_recommends", False)), cache=cache)
    coord_packaging: dict[GAV, str] = {}
    checks = [(missing_coordinates(coords, repos, checker, packaging=coord_packaging, cache=cache), "찾아본 저장소: " + ", ".join(r["id"] for r in repos)),
              (npm.check_specs(npm_specs, npm_registry, checker), f"찾아본 npm 저장소: {npm_registry}"),
              (pypi.check_specs(pypi_specs, pypi_index, checker), f"찾아본 PyPI 색인: {pypi_index}"),
              (docker.check_refs(images, args.no_proxy), ""),
              (apt_plan.missing if apt_plan else {}, "")]
    absent = [text for missing, _ in checks for text in missing.values()]
    absent += [f"오류: {where}" for missing, where in checks if missing and where]
    coords = [c for c in coords if c not in checks[0][0]]
    # classifier / type 을 적은 좌표는 그 파일도 저장소에 있어야 한다
    coord_files = {rel: text for text, gav, rel in coord_entries if rel and gav in coords}
    for rel, why in missing_files(list(coord_files), repos, checker).items():
        text = coord_files.pop(rel)
        checks[0][0][text] = why = f"오류: {text} - {why.removeprefix('오류: ')}"
        absent.insert(0, why)
        if f"오류: {checks[0][1]}" not in absent:
            absent.append(f"오류: {checks[0][1]}")
    asked_plain = {gav for _, gav, rel in coord_entries if not rel}
    coords = [c for c in coords if c in asked_plain or any(r.startswith(c.rel_dir + "/") for r in coord_files)]
    npm_specs = [s for s in npm_specs if s not in checks[1][0]]
    pypi_specs = [s for s in pypi_specs if s not in checks[2][0]]
    images = [r for r in images if r not in checks[3][0]]
    apt_specs = [s for s in apt_specs if s not in checks[4][0]]
    if absent and not (inputs or coords or npm_specs or pypi_specs or images or apt_specs):
        raise BundlerError("적은 것이 모두 저장소에 없어 다운로드를 시작하지 않았습니다.\n" + "\n".join(absent))
    for missing, _ in checks:
        failed.update({str(k): v for k, v in missing.items()})
    if absent:
        log.warning("저장소에 없는 %d개는 빼고 받습니다 (끝에 다시 보여 줍니다).", len(failed))

    out = Path(args.out).resolve()
    if out.exists() and any(out.iterdir()):
        if not args.force:
            raise BundlerError(f"출력 디렉토리가 비어 있지 않습니다: {out}  (--force 로 삭제 후 다시 만들 수 있습니다)")
        shutil.rmtree(out)
    out.mkdir(parents=True, exist_ok=True)

    keep_work = bool(args.keep_work or args.work_dir)
    work = Path(args.work_dir).resolve() if args.work_dir else Path(tempfile.mkdtemp(prefix="snk-"))
    if args.work_dir and work.exists():
        shutil.rmtree(work)
    work.mkdir(parents=True, exist_ok=True)

    warnings: list[str] = []
    problems: list[str] = []
    report = [f"플랫폼: {', '.join(p['key'] for p in platforms)}"]
    report += [f"추가한 Maven 저장소: {r['id']} = {r['url']}" for r in added]
    rows = []
    client = HttpClient(no_proxy=args.no_proxy)
    chain = Toolchain(cfg, {"jdk": args.jdk_version, "maven": args.maven_version, "gradle": args.gradle_version,
                            "node": args.node_version},
                      download=not args.no_tool_download, no_proxy=args.no_proxy)

    # ---- Maven / Gradle
    java_inputs = by_kind("maven", "gradle")
    if java_inputs or coords:
        proxy = MavenProxy(cache, HttpClient(no_proxy=args.no_proxy)) if cache.enabled else None
        with proxy or contextlib.nullcontext():
            stage, origins, enricher = _collect_java(args, cfg, platforms, host, java_inputs,
                                                     [k for k in kinds if k in ("maven", "gradle")], coords, out, work,
                                                     checker, warnings, failed, chain,
                                                     pom_only={g for g, p in coord_packaging.items() if p == "pom"},
                                                     cache=cache, proxy=proxy)
        for rel, text in coord_files.items():   # 좌표에 적은 classifier / type 파일
            if not enricher.fetch(rel, "classifier"):
                failed[text] = f"오류: {text} - {rel.rsplit('/', 1)[-1]} 를 받지 못했습니다"
        shutil.copytree(stage, out, dirs_exist_ok=True)
        for f in sorted(stage.rglob("*")):
            if f.is_file():
                rel = f.relative_to(stage).as_posix()
                rows.append((rel, f.stat().st_size, origins.get(rel, "resolver")))
        report.append(f"아티팩트(GAV) {len(normalize.scan_gavs(out))}개, 파일 {len(rows)}개, "
                      f"{sum(r[1] for r in rows) / 1024 / 1024:.1f} MiB")
        report.append("보강으로 추가: " + (", ".join(f"{k} {v}" for k, v in sorted(enricher.counts.items())) or "없음"))
        warnings += enricher.warnings[:50]
        problems += enricher.problems

    # ---- npm / PyPI / Docker: 각자 _npm, _pypi, _docker 에 모은다 ('_' 로 시작해 Maven 업로드 대상과 섞이지 않는다)
    def section(name: str, label: str) -> None:
        files = [f for f in sorted((out / name).rglob("*")) if f.is_file()]
        rows.extend((f.relative_to(out).as_posix(), f.stat().st_size, name[1:]) for f in files)
        report.append(f"{label}, {sum(f.stat().st_size for f in files) / 1024 / 1024:.1f} MiB")

    if by_kind("npm") or npm_specs:
        count, warns, probs, npm_failed = npm.collect(by_kind("npm"), npm_specs, out, work, npm_registry, platforms,
                                                      lambda: chain.program("npm", args.npm_cmd), client,
                                                      args.workers, args.no_proxy, cache=cache)
        failed.update(npm_failed)
        warnings += warns
        problems += probs
        section("_npm", f"npm 패키지 {count}개")
    if by_kind("pypi") or pypi_specs:
        count, warns, probs = pypi.collect(by_kind("pypi"), pypi_specs, out, work, pypi_index, platforms,
                                           python_versions, args.no_proxy)
        warnings += warns
        problems += probs
        section("_pypi", f"PyPI 파일 {count}개 (Python {', '.join(python_versions)})")
    if apt_plan and apt_specs:
        failed.update(apt_plan.failed)
        warnings += apt_plan.warnings
        count, probs = apt.collect(apt_plan, out, HttpClient(no_proxy=args.no_proxy), args.workers, cache=cache)
        problems += probs
        section("_apt", f"Ubuntu 패키지 {count}개 (Ubuntu {apt_plan.release}, {', '.join(apt_plan.arches)})")
    if images:
        count, warns = docker.collect(images, out, work, platforms, args.no_proxy, args.workers, cache=cache)
        warnings += warns
        section("_docker", f"Docker 이미지 {count}개 ({', '.join(docker.wanted_platforms(platforms))})")

    # ---- 출력
    with open(out / "_artifacts.csv", "w", newline="", encoding="utf-8") as fh:
        w = csv.writer(fh)
        w.writerow(["path", "size", "origin"])
        w.writerows(rows)
    report += [f"자동으로 받아 둔 도구 사용: {t}" for t in dict.fromkeys(chain.used)]
    if cache.summary():
        report.append(cache.summary())
    report += [f"[경고] {w}" for w in warnings]
    report += [f"[문제] {p}" for p in problems]
    if failed:
        report.append(f"[실패] 받지 못한 것 {len(failed)}개 (나머지는 받았습니다):")
        report += [line for text in failed.values() for line in text.splitlines()]
    # 파일에는 실행 환경도 남긴다 (화면에는 앞부분에, 실패하면 끝에도 찍힌다)
    (out / "_report.txt").write_text("\n".join(report + ["", "[실행 환경]", *envinfo.lines()]) + "\n",
                                     encoding="utf-8")

    print("\n".join(report))
    print(f"\n출력 디렉토리: {out}")
    if not keep_work:
        shutil.rmtree(work, ignore_errors=True)
    else:
        print(f"작업 디렉토리(로그 포함): {work}")
    if failed:
        print(f"\n오류: 받지 못한 것이 {len(failed)}개 있습니다. 위의 [실패] 아래 '오류:' 줄을 확인하세요. "
              "나머지는 출력 디렉토리에 받았습니다. (종료 코드 2)")
        return 2
    if problems:
        print(f"\n문제 {len(problems)}건이 있습니다. 위 [문제] 항목을 확인하세요. (종료 코드 2)")
        return 2
    return 0
