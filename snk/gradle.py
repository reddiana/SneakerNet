"""Gradle 수집기: init script 로 모든 resolvable configuration 을 강제 해석한다."""
from __future__ import annotations

import os
import re
import shutil
from dataclasses import dataclass, field
from pathlib import Path

from .common import GAV, PKG_DIR, BundlerError, Progress, log, log_tail, run_java_cmd

INIT_RESOLVE = PKG_DIR / "init-resolve.groovy"
INIT_NEXUS = PKG_DIR / "init-nexus.groovy"
_SAFE_PART = re.compile(r"^[A-Za-z0-9_.\-]+$")


@dataclass
class GradleResult:
    ghome: Path
    requested: set[GAV] = field(default_factory=set)
    direct: set[GAV] = field(default_factory=set)
    selected: set[GAV] = field(default_factory=set)
    unresolved: list[str] = field(default_factory=list)
    failures: list[str] = field(default_factory=list)


def _read_gavs(path: Path) -> set[GAV]:
    result = set()
    if path.exists():
        for line in path.read_text(encoding="utf-8").splitlines():
            try:
                result.add(GAV.parse(line))
            except BundlerError:
                pass
    return result


def _read_lines(path: Path) -> list[str]:
    return path.read_text(encoding="utf-8").splitlines() if path.exists() else []


def gradle_command(gradle: str, project_dir: Path, ghome: Path, out_dir: Path, repos: list[dict],
                   platform: dict | None, host_key: str, init_scripts: list[Path] | None = None) -> list[str]:
    cmd = [gradle, "-p", str(project_dir)]
    for init in (init_scripts or [INIT_RESOLVE]):
        cmd += ["-I", str(init)]
    cmd += ["--gradle-user-home", str(ghome), "--console=plain", "--no-daemon", "--continue",
            f"-Dbundler.out={out_dir}"]
    for i, repo in enumerate(repos):
        cmd.append(f"-Dbundler.repo.{i}={repo['url']}")
    for i, repo in enumerate(r for r in repos if r.get("extra")):
        cmd.append(f"-Dbundler.extra.{i}={repo['url']}")
    if platform and platform["key"] != host_key:
        cmd += [f"-Dos.name={platform['os_name']}", f"-Dos.arch={platform['os_arch']}"]
    return cmd


def _run(project_dir: Path, work: Path, repos: list[dict], platform: dict | None, host_key: str,
         gradle: str, logdir: Path, tag: str, names: list[str] | None = None) -> GradleResult:
    ghome = work / "gradle-home"
    ghome.mkdir(parents=True, exist_ok=True)
    out_dir = work / "gradle-out" / tag
    shutil.rmtree(out_dir, ignore_errors=True)
    out_dir.mkdir(parents=True)
    logfile = logdir / f"gradle-{tag}.log"

    cmd = gradle_command(gradle, project_dir, ghome, out_dir, repos, platform, host_key) + ["bundlerResolveAll"]
    log.info("Gradle 해석 [%s]: %s", tag, project_dir)
    # init script 가 configuration 마다 "[bundler] resolving <경로>:<이름>" 을 찍는다 (좌표 모드는 c<번호>)
    progress = Progress(f"Gradle [{tag}]", [ghome / "caches" / "modules-2"],
                        r"\[bundler\] resolving :*c(\d+)\s*$" if names else None, names)
    rc = run_java_cmd(cmd, logfile=logfile, progress=progress)
    result = GradleResult(
        ghome=ghome,
        requested=_read_gavs(out_dir / "gradle-requested.txt"),
        direct=_read_gavs(out_dir / "gradle-direct.txt"),
        selected=_read_gavs(out_dir / "gradle-selected.txt"),
        unresolved=_read_lines(out_dir / "gradle-unresolved.txt"),
        failures=_read_lines(out_dir / "gradle-failures.txt"),
    )
    if rc != 0:
        raise BundlerError(f"gradle 실행 실패 (종료 코드 {rc}). 로그: {logfile}\n{log_tail(logfile)}")
    return result


def resolve_project(project_dir: Path, work: Path, repos: list[dict], platform: dict, host_key: str,
                    gradle: str, logdir: Path) -> GradleResult:
    result = _run(project_dir, work, repos, platform, host_key, gradle, logdir, f"project-{platform['key']}")
    if result.unresolved:
        unique: dict[str, str] = {}
        for line in result.unresolved:  # configuration 마다 같은 실패가 반복되므로 메시지 기준으로 합친다
            unique.setdefault(line.rsplit(" : ", 1)[-1], line)
        shown = "\n  ".join(unique.values())
        raise BundlerError(f"Gradle 이 해석하지 못한 의존성이 있습니다:\n  {shown}")
    for f in result.failures:
        log.warning("Gradle configuration 해석 경고: %s", f)
    return result


# ----------------------------------------------------------- 좌표 목록 해석

def synthetic_build(gavs: list[GAV], pom_only: set[GAV] | None = None) -> str:
    """좌표 하나당 configuration 하나 (서로 독립적으로 해석).

    configuration 에 java 런타임 클래스패스와 같은 속성을 준다. 속성이 없으면 Gradle 모듈 메타데이터에
    변형이 여럿인 라이브러리(guava 의 jre / android 등)에서 변형을 고르지 못해 해석이 실패한다.
    java-base 는 그 속성들의 호환/우선순위 규칙을 등록할 뿐 configuration 을 만들지 않는다.
    jar 가 없는 좌표(parent / BOM, pom_only)는 platform() 으로 넣는다. junit-bom 처럼 .module 에 platform 변형만
    있는 BOM 은 library 속성으로는 고를 변형이 없어 실패한다.
    """
    lines = ["// 자동 생성: 좌표 목록 해석용", "apply plugin: 'java-base'",
             "def jvmRuntime = { Configuration c ->",
             "    c.attributes {",
             "        attribute(Usage.USAGE_ATTRIBUTE, objects.named(Usage, Usage.JAVA_RUNTIME))",
             "        attribute(Category.CATEGORY_ATTRIBUTE, objects.named(Category, Category.LIBRARY))",
             "        attribute(LibraryElements.LIBRARY_ELEMENTS_ATTRIBUTE, objects.named(LibraryElements, LibraryElements.JAR))",
             "        attribute(Bundling.BUNDLING_ATTRIBUTE, objects.named(Bundling, Bundling.EXTERNAL))",
             "        attribute(TargetJvmEnvironment.TARGET_JVM_ENVIRONMENT_ATTRIBUTE,",
             "                  objects.named(TargetJvmEnvironment, TargetJvmEnvironment.STANDARD_JVM))",
             "    }",
             "}",
             "configurations {"]
    safe = [g for g in gavs if all(_SAFE_PART.match(p) for p in (g.group, g.artifact, g.version))]
    for i, _ in enumerate(safe):
        lines.append(f"    create('c{i}') {{ jvmRuntime(it) }}")
    lines += ["}", "dependencies {"]
    for i, g in enumerate(safe):
        dep = f"platform('{g}')" if g in (pom_only or set()) else f"'{g}'"
        lines.append(f"    add('c{i}', {dep})")
    lines.append("}")
    return "\n".join(lines) + "\n"


def single_build(gav: GAV) -> str:
    """단일 좌표 샘플/검증용 build.gradle."""
    return ("plugins { id 'java-library' }\nrepositories { mavenCentral() }\n"
            f"dependencies {{ implementation '{gav}' }}\n")


def resolve_coordinates(gavs: list[GAV], work: Path, repos: list[dict], platform: dict | None,
                        host_key: str, gradle: str, logdir: Path, tag: str,
                        pom_only: set[GAV] | None = None, strict: bool = False) -> GradleResult | None:
    """좌표 목록을 Gradle 로 해석한다. strict 가 아니면 실패해도 경고만 남긴다(교차 해석 단계)."""
    gavs = sorted(set(gavs))
    if not gavs:
        return None
    proj = work / f"gradle-coords-{tag}"
    shutil.rmtree(proj, ignore_errors=True)
    proj.mkdir(parents=True)
    (proj / "settings.gradle").write_text("rootProject.name = 'bundler-coords'\n", encoding="utf-8")
    (proj / "build.gradle").write_text(synthetic_build(gavs, pom_only), encoding="utf-8")
    try:
        names = [str(g) for g in gavs if all(_SAFE_PART.match(p) for p in (g.group, g.artifact, g.version))]
        result = _run(proj, work, repos, platform, host_key, gradle, logdir, tag, names)
    except BundlerError as e:
        if strict:
            raise
        log.warning("Gradle 좌표 해석 실패 [%s]: %s", tag, e)
        return None
    if not strict:
        for line in result.unresolved[:10]:
            log.warning("Gradle 해석 실패(교차 해석): %s", line)
    return result


_CONFIG_RE = re.compile(r"\(:*c(\d+)\) : (.*)$")


def failed_coordinates(result: GradleResult | None, gavs: list[GAV]) -> dict[GAV, str]:
    """좌표 목록 해석 결과의 unresolved 줄('... (::c<번호>) : 메시지')을 좌표별 첫 메시지로 바꾼다."""
    safe = [g for g in sorted(set(gavs)) if all(_SAFE_PART.match(p) for p in (g.group, g.artifact, g.version))]
    failed: dict[GAV, str] = {}
    for line in (result.unresolved if result else []):
        m = _CONFIG_RE.search(line)
        if m and int(m.group(1)) < len(safe):
            failed.setdefault(safe[int(m.group(1))], m.group(2).strip())
    return failed
