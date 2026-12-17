#!/usr/bin/env python3
"""sneakernet CLI.

  collect : pom.xml / build.gradle / 좌표의 종속성, npm / PyPI / Ubuntu(apt) 패키지, Docker 이미지를 하나의 디렉토리로 수집 (인터넷 되는 PC)
  upload  : 수집된 디렉토리를 Nexus 3 의 hosted 저장소(maven2, npm, pypi, apt, docker)에 업로드 (폐쇄망)
  verify  : 업로드된 Nexus 만으로 Maven/Gradle 이 해석되는지 확인 (폐쇄망)
"""
import argparse
import logging
import re
import sys
import traceback
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from snk import __version__, envinfo  # noqa: E402
from snk.common import BundlerError  # noqa: E402


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(prog="sneakernet", description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--version", action="version", version=f"sneakernet {__version__}")
    parser.add_argument("-v", "--verbose", action="store_true", help="자세한 로그 출력")
    sub = parser.add_subparsers(dest="command", required=True)

    c = sub.add_parser("collect", help="종속성 수집")
    c.add_argument("--input", "-i", action="append", metavar="FILE",
                   help="pom.xml, build.gradle[.kts], package.json / package-lock.json, requirements.txt "
                        "(여러 번 지정 가능, 확장자로 구분)")
    c.add_argument("--coordinate", "-c", action="append", metavar="G:A:V",
                   help="단일 종속성 좌표, 예: org.springframework:spring-core:6.1.0 (여러 번 지정 가능). "
                        "classifier 가 있는 파일은 Maven 형식 g:a:type:classifier:v 나 Gradle 형식 g:a:v:classifier[@ext]")
    c.add_argument("--maven-repo", action="append", metavar="URL",
                   help="기본 저장소(repos.json)에 없는 라이브러리를 찾을 Maven 저장소 주소 (여러 번 지정 가능, 로그인 없는 곳만)")
    c.add_argument("--npm", action="append", metavar="NAME@VERSION",
                   help="npm 패키지, 예: express@4.19.2 (여러 번 지정 가능)")
    c.add_argument("--pypi", action="append", metavar="NAME==VERSION",
                   help="Python 패키지, 예: requests==2.32.3 (여러 번 지정 가능)")
    c.add_argument("--python-versions", metavar="X.Y[,X.Y]",
                   help="Python 패키지를 쓸 Python 버전, 쉼표 구분 (기본: 이 Python 의 버전)")
    c.add_argument("--apt", action="append", metavar="NAME[=VERSION]",
                   help="Ubuntu 패키지, 예: zip 또는 zip=3.0-12ubuntu0.1 (여러 번 지정 가능). 종속성까지 모두 받는다")
    c.add_argument("--ubuntu-release", metavar="CODENAME",
                   help="Ubuntu 패키지를 쓸 Ubuntu 버전, 예: jammy 또는 22.04 (기본: repos.json 의 apt.default_release)")
    c.add_argument("--apt-recommends", action="store_true",
                   help="Ubuntu 패키지의 Recommends 도 받는다 (apt install 의 기본 동작과 같아짐)")
    c.add_argument("--image", action="append", metavar="NAME:TAG",
                   help="Docker 이미지, 예: nginx:1.27 또는 ghcr.io/org/app:1.0 (여러 번 지정 가능)")
    c.add_argument("--out", "-o", required=True, help="결과 디렉토리 (비어 있어야 함)")
    c.add_argument("--platforms", help="대상 플랫폼, 쉼표 구분 (기본: repos.json 의 default_platforms)")
    c.add_argument("--repos-config", help="저장소/플랫폼 설정 파일 (기본: repos.json)")
    c.add_argument("--mvn-cmd", help="mvn 실행 파일 경로")
    c.add_argument("--gradle-cmd", help="gradle 실행 파일 경로")
    c.add_argument("--npm-cmd", help="npm 실행 파일 경로 (package-lock.json 없이 npm 패키지를 받을 때만 필요)")
    c.add_argument("--jdk-version", metavar="N", help="자동으로 받아 쓸 JDK 주 버전, 예: 17 (설치된 JDK 보다 우선)")
    c.add_argument("--maven-version", metavar="X.Y.Z", help="자동으로 받아 쓸 Maven 버전 (설치된 mvn 보다 우선)")
    c.add_argument("--gradle-version", metavar="X.Y.Z", help="자동으로 받아 쓸 Gradle 버전 (설치된 gradle 보다 우선)")
    c.add_argument("--node-version", metavar="X.Y.Z", help="자동으로 받아 쓸 Node.js 버전 (설치된 npm 보다 우선)")
    c.add_argument("--no-tool-download", action="store_true",
                   help="없는 JDK / Maven / Gradle / Node.js 를 자동으로 받지 않음 (설치된 것만 사용)")
    c.add_argument("--maven-goals", help="추가로 실행할 Maven 목표, 예: 'verify -DskipTests' (테스트 provider 등 수집용)")
    c.add_argument("--no-cross", action="store_true", help="반대 도구용 교차 해석을 건너뜀 (빠르지만 덜 완전함)")
    c.add_argument("--no-losers", action="store_true", help="충돌로 탈락한 버전의 POM/jar 를 수집하지 않음")
    c.add_argument("--no-proxy", action="store_true", help="환경 변수의 HTTP 프록시를 무시")
    c.add_argument("--workers", type=int, default=8, help="보강 단계 동시 다운로드 수 (기본 8)")
    c.add_argument("--cache-dir", help="다운로드 캐시 위치 (기본 %%LOCALAPPDATA%%\\sneakernet\\cache). "
                                       "전에 받은 파일은 여기서 가져와 다시 받지 않는다")
    c.add_argument("--no-cache", action="store_true", help="다운로드 캐시를 쓰지 않음 (모두 새로 받고 캐시에 넣지도 않음)")
    c.add_argument("--work-dir", help="작업 디렉토리 지정 (지정하면 삭제하지 않고 로그를 남김)")
    c.add_argument("--keep-work", action="store_true", help="작업 디렉토리를 삭제하지 않음")
    c.add_argument("--force", action="store_true", help="출력 디렉토리가 비어 있지 않으면 삭제 후 다시 만듦")

    u = sub.add_parser("upload", help="Nexus 3 에 업로드")
    u.add_argument("--dir", "-d", required=True, help="collect 결과 디렉토리")
    u.add_argument("--url", required=True, help="Nexus 주소, 예: http://nexus:8081")
    u.add_argument("--repo", help="maven2 hosted 저장소 이름 (Maven / Gradle 라이브러리가 있을 때)")
    u.add_argument("--npm-repo", help="npm hosted 저장소 이름 (npm 패키지가 있을 때)")
    u.add_argument("--pypi-repo", help="pypi hosted 저장소 이름 (Python 패키지가 있을 때)")
    u.add_argument("--apt-repo", help="apt hosted 저장소 이름 (Ubuntu 패키지가 있을 때)")
    u.add_argument("--docker-url", help="docker hosted 저장소의 레지스트리 주소, 예: http://nexus:8082 (Docker 이미지가 있을 때)")
    u.add_argument("--kinds", help="올릴 종류만, 쉼표 구분: maven,npm,pypi,apt,docker (기본: 폴더에 있는 것 전부)")
    u.add_argument("--user", "-u", help="업로드 계정")
    u.add_argument("--password", "-p", help="비밀번호 (환경 변수 NEXUS_PASSWORD 또는 터미널 입력 권장)")
    u.add_argument("--workers", type=int, default=4, help="동시 업로드 수 (기본 4)")
    u.add_argument("--check-exists", action="store_true", help="올리기 전에 HEAD 로 존재 여부를 확인해 건너뜀")
    u.add_argument("--dry-run", action="store_true", help="시험 실행: 대상 파일을 세고 접속, 로그인, 저장소를 확인한 뒤 업로드하지 않음")
    u.add_argument("--no-proxy", action="store_true", help="환경 변수의 HTTP 프록시를 무시")
    u.add_argument("--report", default="upload-report.json", help="결과 보고서 경로 (기본: upload-report.json)")

    v = sub.add_parser("verify", help="Nexus 만으로 Maven/Gradle 이 해석되는지 검증")
    v.add_argument("--url", required=True)
    v.add_argument("--repo", required=True)
    v.add_argument("--samples", nargs="+", required=True, metavar="PATH",
                   help="샘플 프로젝트 디렉토리/파일. collect 결과의 <out>/_samples 를 그대로 줄 수 있음")
    v.add_argument("--user", "-u")
    v.add_argument("--password", "-p")
    v.add_argument("--tools", default="maven,gradle", help="검증할 도구 (기본: maven,gradle)")
    v.add_argument("--offline-build", action="store_true", help="Maven 은 해석 후 -o package -DskipTests 까지 수행")
    v.add_argument("--mvn-cmd")
    v.add_argument("--gradle-cmd")
    v.add_argument("--work-dir")
    return parser


ARGS_FILE = "--args-file"


def expand_args_file(argv: list[str]) -> list[str]:
    """`--args-file 파일` 을 그 파일의 줄(한 줄에 인자 하나)로 바꾼다.

    Windows 명령줄은 32767자까지라 좌표 수백 개를 인자로 넘기면 프로그램이 아예 시작되지 않는다 (GUI 가 이것을 쓴다).
    """
    out: list[str] = []
    it = iter(argv)
    for token in it:
        if token != ARGS_FILE:
            out.append(token)
            continue
        path = next(it, None)
        if path is None:
            raise SystemExit(f"오류: {ARGS_FILE} 뒤에 파일 경로가 필요합니다.")
        try:
            out += Path(path).read_text(encoding="utf-8").splitlines()
        except OSError as e:
            raise SystemExit(f"오류: 인자 파일을 읽지 못했습니다: {path}: {e}") from None
    return out


def _command_line(argv: list[str]) -> str:
    """로그를 남에게 보내도 되도록 비밀번호를 가린 명령줄."""
    shown, hide = [], False
    for token in argv:
        name, eq, _ = token.partition("=")
        if hide:
            token, hide = "****", False
        elif len(name) >= 4 and "--password".startswith(name):   # 줄여 쓴 --pass 도 argparse 가 받는다
            token, hide = (f"{name}=****", False) if eq else (token, True)
        elif token.startswith("-p"):
            token, hide = ("-p****", False) if len(token) > 2 else (token, True)
        shown.append(re.sub(r"(://)[^/@\s]+@", r"\1****@", token))   # 주소에 넣은 계정
    return " ".join(shown)


def _print_environment(argv: list[str]) -> None:
    """실패했을 때 끝에 다시 보여 준다. 로그의 뒷부분만 복사해 보내도 환경을 알 수 있게."""
    sys.stdout.flush()
    print("\n---- 실행 환경 (문제를 알릴 때는 여기까지 함께 복사해 주세요) ----", file=sys.stderr)
    for line in envinfo.lines():
        print(f"  {line}", file=sys.stderr)
    if len(argv) > 60:   # 좌표 수백 개를 다 찍으면 정작 필요한 부분이 묻힌다
        argv = argv[:40] + [f"... (인자 {len(argv) - 40}개 더)"]
    print(f"  명령: sneakernet {_command_line(argv)}", file=sys.stderr, flush=True)


def main(argv=None) -> int:
    argv = expand_args_file(sys.argv[1:] if argv is None else list(argv))
    args = build_parser().parse_args(argv)
    logging.basicConfig(level=logging.DEBUG if args.verbose else logging.INFO,
                        format="%(levelname)s %(message)s")
    envinfo.reset()
    envinfo.basic()
    try:
        rc = _dispatch(args)
    except BundlerError as e:
        print(f"오류: {e}", file=sys.stderr)
        rc = 1
    except KeyboardInterrupt:
        print("중단되었습니다.", file=sys.stderr)
        return 130
    except Exception:   # noqa: BLE001 - 예상하지 못한 오류도 환경 정보와 함께 보여 준다
        traceback.print_exc()
        rc = 1
    if rc:
        _print_environment(argv)
    return rc


def _dispatch(args) -> int:
    if args.command == "collect":
        from snk import collect
        return collect.run(args)
    if args.command == "upload":
        from snk import upload
        return upload.run(args)
    from snk import verify
    return verify.run(args)


if __name__ == "__main__":
    sys.exit(main())
