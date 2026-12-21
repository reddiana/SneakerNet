"""명령줄로 직접 실행할 때 (화면용 exe 라 콘솔이 저절로 생기지 않는다)."""
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

from helpers import CLI_EXE, run_cli  # noqa: E402

# 새 콘솔에서 돌며 exe 를 아무 연결 없이 띄우고, 콘솔 화면의 글을 파일에 적는다
IN_CONSOLE = """
import ctypes, subprocess, sys
from ctypes import wintypes as wt
rc = subprocess.run(sys.argv[2:], timeout=60).returncode
k = ctypes.WinDLL("kernel32")
k.CreateFileW.restype = wt.HANDLE
screen = wt.HANDLE(k.CreateFileW("CONOUT$", 0xC0000000, 3, None, 3, 0, None))
text, n = ctypes.create_unicode_buffer(8000), wt.DWORD()
k.ReadConsoleOutputCharacterW(screen, text, 7999, wt._COORD(0, 0), ctypes.byref(n))
open(sys.argv[1], "w", encoding="utf-8").write(f"{rc}\\n{text[:n.value]}")
"""


@unittest.skipUnless(os.name == "nt", "Windows 전용")
class ConsoleTest(unittest.TestCase):
    def in_console(self, *args) -> tuple[int, str]:
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "screen.txt"
            si = subprocess.STARTUPINFO(dwFlags=subprocess.STARTF_USESHOWWINDOW, wShowWindow=0)
            subprocess.run([sys.executable, "-c", IN_CONSOLE, str(out), CLI_EXE, *args], startupinfo=si, timeout=90,
                           creationflags=subprocess.CREATE_NEW_CONSOLE)
            rc, _, text = out.read_text(encoding="utf-8").partition("\n")
            return int(rc), text

    def test_output_is_shown_in_the_console(self):
        rc, text = self.in_console("--version")
        self.assertEqual(rc, 0)
        self.assertRegex(text, r"^sneakernet \d+\.\d+\.\d+")

    def test_errors_are_shown_in_the_console(self):
        rc, text = self.in_console("upload", "--dir", "no-such-dir", "--url", "http://127.0.0.1:1", "--repo", "r")
        self.assertEqual(rc, 1)
        self.assertIn("no-such-dir", text)
        self.assertIn("명령: sneakernet upload", text.replace("\0", ""))

    def test_batch_file_waits_and_can_save_the_output(self):
        with tempfile.TemporaryDirectory() as tmp:
            (Path(tmp) / "a.bat").write_text(f'@"{CLI_EXE}" collect --out x > log.txt 2>&1\n@echo rc=%errorlevel% >> log.txt\n')
            si = subprocess.STARTUPINFO(dwFlags=subprocess.STARTF_USESHOWWINDOW, wShowWindow=0)
            subprocess.run(["cmd", "/c", str(Path(tmp) / "a.bat")], cwd=tmp, startupinfo=si, timeout=60,
                           creationflags=subprocess.CREATE_NEW_CONSOLE)
            log = (Path(tmp) / "log.txt").read_text(encoding="utf-8")
        self.assertIn("오류: 받을 것이 없습니다", log)
        self.assertTrue(log.rstrip().endswith("rc=1"), log)

    def test_any_argument_means_command_line(self):
        """모르는 인자여도 창을 띄우지 않고 사용법을 알린다."""
        rc, text = run_cli("--nonsense")
        self.assertEqual(rc, 2)
        self.assertIn("usage: sneakernet ", text)


if __name__ == "__main__":
    unittest.main()
