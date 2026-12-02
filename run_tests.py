"""테스트를 여러 프로세스로 나눠 동시에 돌린다 (표준 라이브러리만).

    python run_tests.py                 # 전체
    python run_tests.py -j 4            # 동시에 4개
    python run_tests.py test_unit       # 이름에 이 글자가 든 테스트만 (모듈, 클래스, 메서드)

테스트 메서드 하나가 프로세스 하나다. 실제 Gradle 을 띄우는 끝에서 끝까지 테스트가 시간을 거의 다 써서,
메서드 단위로 나눠야 고르게 퍼진다. 테스트는 빈 포트와 각자의 임시 폴더를 써서 서로 부딪히지 않는다.
"""
from __future__ import annotations

import argparse
import os
import subprocess
import sys
import time
import unittest
from concurrent.futures import ThreadPoolExecutor, as_completed
from pathlib import Path

HERE = Path(__file__).resolve().parent


def test_ids(suite: unittest.TestSuite) -> list[str]:
    ids = []
    for t in suite:
        if isinstance(t, unittest.TestSuite):
            ids += test_ids(t)
        else:
            ids.append(t.id())
    return ids


def main() -> int:
    ap = argparse.ArgumentParser(description="테스트를 동시에 돌린다")
    ap.add_argument("filters", nargs="*", help="테스트 이름에 들어 있어야 할 글자 (여러 개면 하나라도)")
    ap.add_argument("-j", "--jobs", type=int, default=min(8, os.cpu_count() or 2), help="동시에 돌릴 수 (기본 8)")
    args = ap.parse_args()

    suite = unittest.defaultTestLoader.discover(str(HERE / "tests"), top_level_dir=str(HERE))
    ids = test_ids(suite)
    broken = [i for i in ids if i.startswith("unittest.loader.")]   # 불러오지 못한 모듈
    if broken:
        print("테스트를 불러오지 못했습니다:", *broken, sep="\n  ")
        return 1
    if args.filters:
        ids = [i for i in ids if any(f in i for f in args.filters)]
    if not ids:
        print("고른 테스트가 없습니다.")
        return 1

    # 실제 mvn / gradle 을 띄우는 느린 테스트(100초 안팎)를 먼저 시작해야 끝나는 시각이 당겨진다
    ids.sort(key=lambda i: "EndToEnd" not in i)
    print(f"테스트 {len(ids)}개를 {args.jobs}개씩 동시에 돌립니다.", flush=True)
    start = time.monotonic()

    def run(test_id: str) -> tuple[str, int, float, str]:
        t0 = time.monotonic()
        p = subprocess.run([sys.executable, "-m", "unittest", test_id], cwd=HERE, capture_output=True,
                           text=True, encoding="utf-8", errors="replace")
        return test_id, p.returncode, time.monotonic() - t0, p.stdout + p.stderr

    results = []
    with ThreadPoolExecutor(max_workers=args.jobs) as pool:
        for fut in as_completed([pool.submit(run, i) for i in ids]):
            test_id, rc, secs, output = fut.result()
            results.append((test_id, rc, secs, output))
            mark = "실패" if rc else ("건너뜀" if "OK (skipped=" in output else "통과")
            print(f"[{len(results)}/{len(ids)}] {mark} {secs:5.1f}초  {test_id}", flush=True)

    failed = [r for r in results if r[1]]
    for test_id, _, _, output in failed:
        print(f"\n{'=' * 70}\n실패: {test_id}\n{'=' * 70}\n{output}")
    slow = sorted(results, key=lambda r: -r[2])[:5]
    print("\n오래 걸린 것: " + ", ".join(f"{r[0].rsplit('.', 1)[-1]} {r[2]:.0f}초" for r in slow))
    total = time.monotonic() - start
    print(f"{len(ids)}개 중 실패 {len(failed)}개, {total / 60:.1f}분 ({total:.0f}초)")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
