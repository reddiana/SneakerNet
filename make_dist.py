#!/usr/bin/env python3
"""동료에게 나눠 줄 dist zip 을 만든다: 프로그램 + Python(pip 포함) + Start sneakernet.bat (ADR 0001).

    python make_dist.py [만들 zip 경로]     (기본: sneakernet-<버전>-dist.zip)

받은 사람은 압축을 풀고 bat 을 더블클릭하면 된다. 이 스크립트를 실행한 Python 이 zip 에 들어간다 (Windows 전용).
"""
import sys
import zipfile
from pathlib import Path

import sneakernet_gui
from snk import __version__, pyruntime

README = """\
sneakernet
==========

1. Extract this zip anywhere on a PC with internet access (64-bit Windows; Python is included).
2. Double-click "Start sneakernet.bat".
3. Choose what to download in a tab at the top, then follow Step 1.
   Tools that are missing on this PC (JDK, Maven, Gradle, Node.js) are downloaded automatically when needed.

  sneakernet\\    the program
  python\\        Python, used to run the program
"""


def write_dist_zip(dest: Path) -> int:
    entries = sneakernet_gui.program_files() + pyruntime.files(with_pip=True)
    with zipfile.ZipFile(dest, "w", zipfile.ZIP_DEFLATED) as z:
        z.writestr("READ ME FIRST.txt", README)
        z.writestr("Start sneakernet.bat", sneakernet_gui.start_bat(1))
        sneakernet_gui.write_build_id(z)
        for path, name in entries:
            z.write(path, name)
    return len(entries)


def main(argv: list[str]) -> int:
    dest = Path(argv[0] if argv else f"sneakernet-{__version__}-dist.zip").resolve()
    try:
        count = write_dist_zip(dest)
    except OSError as e:
        print(f"오류: dist zip 을 만들지 못했습니다: {e}", file=sys.stderr)
        return 1
    print(f"{dest}  (파일 {count}개, {dest.stat().st_size / 1048576:.1f} MiB)")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
