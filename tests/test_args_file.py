"""좌표 수백 개: Windows 명령줄 한도(32767자)를 넘으면 GUI 가 인자를 파일로 넘긴다 (2026-12-01, 581개에서 먹통)."""
import subprocess
import sys
import unittest

import sneakernet
import sneakernet_gui


class ArgsFileTest(unittest.TestCase):
    def test_many_coordinates_go_through_a_file(self):
        coords = [f"org.example.group{i}:some-artifact-name:1.2.{i}" for i in range(600)]
        args = ["collect", "--out", r"C:\some dir\out"] + [x for c in coords for x in ("--coordinate", c)]
        cmd, path = sneakernet_gui.cli_command(args)
        try:
            self.assertIsNotNone(path)
            self.assertLess(len(subprocess.list2cmdline(cmd)), 1000)
            parsed = sneakernet.build_parser().parse_args(sneakernet.expand_args_file(cmd[2:]))
            self.assertEqual(parsed.coordinate, coords)
            self.assertEqual(parsed.out, r"C:\some dir\out")
        finally:
            path.unlink(missing_ok=True)

    def test_short_command_is_passed_directly(self):
        cmd, path = sneakernet_gui.cli_command(["collect", "--coordinate", "junit:junit:4.13.2"])
        self.assertIsNone(path)
        self.assertEqual(cmd[2:], ["collect", "--coordinate", "junit:junit:4.13.2"])

    def test_cli_starts_with_args_file(self):
        """실제로 프로세스를 띄워 --args-file 을 읽는지 (받을 것이 없다는 오류까지 가면 인자를 읽은 것이다)."""
        cmd, path = sneakernet_gui.cli_command(["collect", "--out", "x"] + ["--platforms", "linux-x86_64"] * 2000)
        try:
            res = subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8", errors="replace",
                                 cwd=sneakernet_gui.HERE, timeout=120)
        finally:
            path.unlink(missing_ok=True)
        self.assertEqual(res.returncode, 1, res.stderr)
        self.assertIn("받을 것이 없습니다", res.stderr)


if __name__ == "__main__":
    unittest.main()
