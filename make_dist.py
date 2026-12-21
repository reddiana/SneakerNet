#!/usr/bin/env python3
"""동료에게 나눠 줄 dist zip 을 만든다. 먼저 `cargo build --release` 로 빌드한다 (rust 폴더에서).

    python make_dist.py [만들 zip 경로] [--exe-dir 실행 파일 폴더]     (기본: sneakernet-<버전>-dist.zip)

받은 사람은 압축을 풀고 Start sneakernet.exe 를 더블클릭하면 된다. 설치할 것은 없다.
"""
import argparse
import subprocess
import sys
import tomllib
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent
README = """\
sneakernet
==========

1. Extract this zip anywhere on a PC with internet access (64-bit Windows; nothing needs to be installed).
2. Double-click "Start sneakernet.exe".
3. Choose what to download in a tab at the top, then follow Step 1.
   Tools that are missing on this PC (JDK, Maven, Gradle, Node.js, Python) are downloaded automatically when needed.

  sneakernet\\    the program that does the work (it can also be used from a command prompt)
"""


def main() -> int:
    version = tomllib.loads((ROOT / "rust/Cargo.toml").read_text(encoding="utf-8"))["package"]["version"]
    ap = argparse.ArgumentParser(description="dist zip 을 만든다")
    ap.add_argument("dest", nargs="?", default=f"sneakernet-{version}-dist.zip")
    ap.add_argument("--exe-dir", type=Path, default=ROOT / "rust/target/release")
    args = ap.parse_args()
    gui, cli = args.exe_dir / "sneakernet-gui.exe", args.exe_dir / "sneakernet.exe"
    try:
        shown = subprocess.run([str(cli), "--version"], capture_output=True, encoding="utf-8").stdout.split()
        if version not in shown:
            print(f"오류: 실행 파일의 버전이 {version} 이 아닙니다. 다시 빌드하세요: {cli}", file=sys.stderr)
            return 1
        with zipfile.ZipFile(args.dest, "w", zipfile.ZIP_DEFLATED) as z:
            z.writestr("READ ME FIRST.txt", README.replace("\n", "\r\n"))
            z.write(gui, "Start sneakernet.exe")
            z.write(cli, "sneakernet/sneakernet.exe")
    except OSError as e:
        print(f"오류: dist zip 을 만들지 못했습니다: {e}", file=sys.stderr)
        return 1
    print(f"{Path(args.dest).resolve()}  ({Path(args.dest).stat().st_size / 1048576:.1f} MiB)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
