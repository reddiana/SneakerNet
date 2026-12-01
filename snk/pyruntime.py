"""zip 에 동봉할 Python: 지금 실행 중인 Windows Python 설치 폴더에서 필요한 파일만 고른다 (ADR 0001).

동봉한 Python 으로 실행 중이면 그 폴더가 다시 원본이 되므로, 받은 사람이 만드는 반입 zip 에도 같은 Python 이 들어간다.
"""
import os
import sys
from pathlib import Path

ZIP_DIR = "python"   # zip 안에서의 위치 (Start sneakernet.bat 옆)

# 실행에 필요한 파일이 들어 있는 폴더. 그 밖의 폴더(Doc, include, libs, Scripts 등)는 넣지 않는다.
_TREES = ("DLLs", "Lib", "tcl")
_SKIP_DIRS = {"__pycache__", "test", "tests", "idlelib", "turtledemo", "site-packages", "nmake", "ensurepip"}
_SKIP_SUFFIXES = (".pdb", ".lib", ".pyc", ".sh")
_SKIP_PREFIXES = ("_test",)   # DLLs/_testcapi.pyd 등 CPython 시험용 모듈
# 설치 폴더 바로 아래에서 넣는 .exe / .txt. GitHub Actions 의 Python 폴더에는 설치 프로그램(python-3.x.y-amd64.exe, 약 30MB)도
# 들어 있어, 확장자로만 고르면 zip 이 두 배가 됐다 (2026-12-01, v0.2.0 release zip 46.6 MiB).
_ROOT_FILES = {"python.exe", "pythonw.exe", "license.txt"}
_REQUIRED = ("python.exe", "pythonw.exe", "vcruntime140.dll", "Lib/os.py", "Lib/tkinter/__init__.py",
             "DLLs/_tkinter.pyd")


def home() -> Path:
    return Path(sys.base_prefix)   # venv 안에서 실행해도 원래 설치 폴더


def problem(root: Path | None = None) -> str:
    """이 폴더의 Python 을 동봉할 수 없는 이유. 동봉할 수 있으면 빈 문자열."""
    root = root or home()
    if os.name != "nt":
        return "bundling Python works only on Windows"
    missing = [n for n in _REQUIRED if not (root / n).is_file()]
    if missing:
        return f"the Python in {root} cannot be copied (missing {', '.join(missing)})"
    return ""


def _walk(top: Path, skip: set[str]):
    for folder, dirs, names in os.walk(top):
        dirs[:] = sorted(d for d in dirs if d.lower() not in skip)
        for name in sorted(names):
            if not name.lower().endswith(_SKIP_SUFFIXES) and not name.startswith(_SKIP_PREFIXES):
                yield Path(folder) / name


def files(with_pip: bool = False, root: Path | None = None) -> list[tuple[Path, str]]:
    """(원본 파일, zip 안의 이름) 목록. site-packages 는 with_pip 일 때 pip 만 넣는다."""
    root = root or home()
    reason = problem(root)
    if reason:
        raise OSError(reason)
    picked = [p for p in sorted(root.iterdir())
              if p.is_file() and (p.suffix.lower() == ".dll" or p.name.lower() in _ROOT_FILES)]
    for tree in _TREES:
        picked += _walk(root / tree, _SKIP_DIRS)
    if with_pip:
        site = root / "Lib" / "site-packages"
        packages = [site / "pip", *sorted(site.glob("pip-*.dist-info"))]
        if not (site / "pip" / "__init__.py").is_file():
            raise OSError(f"pip is not installed in {site}")
        for package in packages:
            picked += _walk(package, {"__pycache__"})
    return [(p, f"{ZIP_DIR}/{p.relative_to(root).as_posix()}") for p in picked]
