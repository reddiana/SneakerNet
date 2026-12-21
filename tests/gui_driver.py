"""화면 프로그램(sneakernet.exe)을 창을 숨긴 채 띄워 창 메시지로 조작하고 읽는다 (Windows 전용, ctypes 만).

테스트(test_gui.py)와 사용 안내의 그림(tools/render_gui_screens.py)이 함께 쓴다.
"""
import ctypes
import os
import subprocess
import time
from ctypes import wintypes as wt
from pathlib import Path

from helpers import CLI_EXE

GUI_EXE = Path(CLI_EXE)

user32 = ctypes.WinDLL("user32", use_last_error=True)
kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
LRESULT = ctypes.c_ssize_t
user32.SendMessageW.argtypes = [wt.HWND, wt.UINT, ctypes.c_size_t, ctypes.c_ssize_t]
user32.SendMessageW.restype = LRESULT
user32.PostMessageW.argtypes = [wt.HWND, wt.UINT, ctypes.c_size_t, ctypes.c_ssize_t]
user32.GetWindowLongPtrW.argtypes = [wt.HWND, ctypes.c_int]
user32.GetWindowLongPtrW.restype = LRESULT
user32.GetParent.argtypes = [wt.HWND]
user32.GetParent.restype = wt.HWND
user32.GetWindow.argtypes = [wt.HWND, wt.UINT]
user32.GetWindow.restype = wt.HWND
user32.GetDlgItem.argtypes = [wt.HWND, ctypes.c_int]
user32.GetDlgItem.restype = wt.HWND
user32.SetWindowPos.argtypes = [wt.HWND, wt.HWND] + [ctypes.c_int] * 4 + [wt.UINT]
user32.GetWindowRect.argtypes = [wt.HWND, ctypes.POINTER(wt.RECT)]
user32.GetClientRect.argtypes = [wt.HWND, ctypes.POINTER(wt.RECT)]
user32.ClientToScreen.argtypes = [wt.HWND, ctypes.POINTER(wt.POINT)]
user32.IsWindowEnabled.argtypes = [wt.HWND]
user32.SetThreadDpiAwarenessContext.argtypes = [ctypes.c_void_p]
user32.SetThreadDpiAwarenessContext.restype = ctypes.c_void_p
user32.GetClassNameW.argtypes = [wt.HWND, wt.LPWSTR, ctypes.c_int]
user32.GetWindowThreadProcessId.argtypes = [wt.HWND, ctypes.POINTER(wt.DWORD)]
ENUM = ctypes.WINFUNCTYPE(wt.BOOL, wt.HWND, wt.LPARAM)
user32.EnumWindows.argtypes = [ENUM, wt.LPARAM]
user32.EnumChildWindows.argtypes = [wt.HWND, ENUM, wt.LPARAM]
kernel32.OpenProcess.restype = wt.HANDLE
kernel32.VirtualAllocEx.argtypes = [wt.HANDLE, ctypes.c_void_p, ctypes.c_size_t, wt.DWORD, wt.DWORD]
kernel32.VirtualAllocEx.restype = ctypes.c_void_p
kernel32.ReadProcessMemory.argtypes = [wt.HANDLE, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_size_t, ctypes.c_void_p]
kernel32.CloseHandle.argtypes = [wt.HANDLE]

WM_SETTEXT, WM_GETTEXT, WM_GETTEXTLENGTH, WM_CLOSE = 0x0C, 0x0D, 0x0E, 0x10
BM_CLICK, BM_GETCHECK = 0xF5, 0xF0
LB_ADDSTRING, LB_GETTEXT, LB_GETTEXTLEN, LB_GETCOUNT = 0x180, 0x189, 0x18A, 0x18B
TCM_GETCURSEL, TCM_GETITEMRECT, TCM_SETCURFOCUS = 0x130B, 0x130A, 0x1330
GWL_STYLE, WS_VISIBLE = -16, 0x10000000

KINDS = ["Maven / Gradle", "npm", "Python (pip)", "Ubuntu (apt)", "Docker images"]


def send(hwnd, msg, w=0, l=0) -> int:
    return user32.SendMessageW(hwnd, msg, w, l)


class Control:
    def __init__(self, hwnd: int):
        self.hwnd = hwnd
        name = ctypes.create_unicode_buffer(64)
        user32.GetClassNameW(hwnd, name, 64)
        self.cls = name.value.lower()
        self.style = user32.GetWindowLongPtrW(hwnd, GWL_STYLE)

    @property
    def text(self) -> str:
        buf = ctypes.create_unicode_buffer(send(self.hwnd, WM_GETTEXTLENGTH) + 1)
        send(self.hwnd, WM_GETTEXT, len(buf), ctypes.addressof(buf))
        return buf.value.replace("\r\n", "\n").replace("\r", "\n")

    @text.setter
    def text(self, value: str) -> None:
        buf = ctypes.create_unicode_buffer(value.replace("\n", "\r\n"))
        send(self.hwnd, WM_SETTEXT, 0, ctypes.addressof(buf))

    @property
    def visible(self) -> bool:
        """자신과 부모(맨 위 창은 숨겨 두므로 빼고)가 보이는 상태인가."""
        hwnd = self.hwnd
        while hwnd and user32.GetParent(hwnd):
            if not user32.GetWindowLongPtrW(hwnd, GWL_STYLE) & WS_VISIBLE:
                return False
            hwnd = user32.GetParent(hwnd)
        return True

    @property
    def enabled(self) -> bool:
        return bool(user32.IsWindowEnabled(self.hwnd))

    @property
    def rect(self) -> tuple[int, int, int, int]:
        r = wt.RECT()
        user32.GetWindowRect(self.hwnd, ctypes.byref(r))
        return r.left, r.top, r.right, r.bottom

    @property
    def checked(self) -> bool:
        return send(self.hwnd, BM_GETCHECK) == 1

    def click(self) -> None:
        user32.PostMessageW(self.hwnd, BM_CLICK, 0, 0)   # 대화 상자가 뜨면 SendMessage 는 돌아오지 않는다
        time.sleep(0.05)

    def check(self, on: bool = True) -> None:
        if self.checked != on:
            send(self.hwnd, BM_CLICK)

    def add(self, item) -> None:
        buf = ctypes.create_unicode_buffer(str(item))
        send(self.hwnd, LB_ADDSTRING, 0, ctypes.addressof(buf))

    @property
    def items(self) -> list[str]:
        out = []
        for i in range(send(self.hwnd, LB_GETCOUNT)):
            buf = ctypes.create_unicode_buffer(send(self.hwnd, LB_GETTEXTLEN, i) + 1)
            send(self.hwnd, LB_GETTEXT, i, ctypes.addressof(buf))
            out.append(buf.value)
        return out


class Gui:
    """with Gui(appdata=...) as g: 화면을 띄우고 끝나면 닫는다."""

    def __init__(self, appdata: Path, *args: str, exe: Path = GUI_EXE, env: dict | None = None):
        si = subprocess.STARTUPINFO()
        si.dwFlags = subprocess.STARTF_USESHOWWINDOW
        si.wShowWindow = 0   # SW_HIDE: 테스트가 사용자의 화면을 가리지 않게
        # 끝난 뒤 폴더를 여는 탐색기도 띄우지 않는다
        full = {**os.environ, "APPDATA": str(appdata), "SNEAKERNET_NO_EXPLORER": "1", **(env or {})}
        self.proc = subprocess.Popen([str(exe), *args], env=full, startupinfo=si)
        try:
            self.hwnd = self._wait(lambda: self._window("SneakernetMain"), 20, "창이 뜨지 않았습니다")
            self._wait(lambda: self.find("button", "Clear log"), 20, "화면이 만들어지지 않았습니다")
        except AssertionError:
            self.proc.kill()   # with 에 들어가기 전이라 __exit__ 이 불리지 않는다
            raise
        time.sleep(0.2)

    def __enter__(self) -> "Gui":
        return self

    def __exit__(self, *_exc) -> None:
        if self.proc.poll() is None:
            user32.PostMessageW(self.hwnd, WM_CLOSE, 0, 0)
            try:
                self._wait(lambda: not user32.IsWindow(self.hwnd), 10, "창이 닫히지 않았습니다")
                # 파일 선택 창을 띄웠던 프로세스는 창이 닫힌 뒤에도 정리에 10초 넘게 걸리기도 한다 (2026-12-21 측정)
                self.proc.wait(60)
            finally:
                if self.proc.poll() is None:
                    subprocess.run(["taskkill", "/PID", str(self.proc.pid), "/T", "/F"], capture_output=True)
        self.proc.wait(10)

    def _wait(self, check, seconds: float, message: str):
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            found = check()
            if found:
                return found
            time.sleep(0.05)
        raise AssertionError(message)

    def _window(self, cls: str) -> int | None:
        found = []

        def each(hwnd, _):
            pid = wt.DWORD()
            user32.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
            if pid.value == self.proc.pid and Control(hwnd).cls == cls.lower():
                found.append(hwnd)
            return True
        user32.EnumWindows(ENUM(each), 0)
        return found[0] if found else None

    # ------------------------------------------------------------------ 찾기

    def controls(self) -> list[Control]:
        """보이는 탭의 컨트롤, 만든 순서로."""
        found = []

        def each(hwnd, _):
            found.append(hwnd)
            return True
        user32.EnumChildWindows(self.hwnd, ENUM(each), 0)
        return [c for c in map(Control, found) if c.visible]

    def find(self, cls: str, text: str) -> Control | None:
        return next((c for c in self.controls() if c.cls == cls and c.text.startswith(text)), None)

    def button(self, text: str) -> Control:
        """단추를 누른 결과로 나타나는 것일 수 있어 잠깐 기다려 찾는다."""
        return self._wait(lambda: self.find("button", text), 5, f"단추가 없습니다: {text}")

    def field(self, label: str) -> Control:
        """이 라벨 바로 다음에 만든 입력란 / 목록 (단추를 누른 결과로 나타나는 것일 수 있어 잠깐 기다린다)."""
        def look():
            controls = self.controls()
            for i, c in enumerate(controls):
                if c.cls == "static" and c.text.startswith(label):
                    return next((x for x in controls[i + 1:] if x.cls in ("edit", "listbox")), None)
        return self._wait(look, 5, f"입력란이 없습니다: {label}")

    def tabs(self) -> list[Control]:
        """[종류 탭 줄, Step 탭 줄]"""
        return [c for c in self.controls() if c.cls == "systabcontrol32"]

    def open(self, kind: str, step: int = 1) -> "Gui":
        send(self.tabs()[0].hwnd, TCM_SETCURFOCUS, KINDS.index(kind))
        send(self.tabs()[1].hwnd, TCM_SETCURFOCUS, step - 1)
        return self

    def selected(self) -> tuple[str, int]:
        kind, step = (send(t.hwnd, TCM_GETCURSEL) for t in self.tabs())
        return KINDS[kind], step + 1

    def tab_rects(self, tabs: Control, count: int) -> list[tuple[int, int, int, int]]:
        """탭의 자리 (tabs 의 왼쪽 위 기준). 다른 프로세스라 그쪽 메모리에 받아 읽어 온다."""
        process = kernel32.OpenProcess(0x38, False, self.proc.pid)
        remote = kernel32.VirtualAllocEx(process, None, 4096, 0x3000, 4)
        # 창의 위치는 배율 100% 로 바꾼 값이 오지만(이 Python 은 DPI 를 모르는 프로그램이다), 메시지의 값은 그대로 온다
        old = user32.SetThreadDpiAwarenessContext(ctypes.c_void_p(-2))
        scale = user32.GetDpiForSystem() / 96
        user32.SetThreadDpiAwarenessContext(ctypes.c_void_p(old))
        rects = []
        for i in range(count):
            send(tabs.hwnd, TCM_GETITEMRECT, i, remote)
            r = wt.RECT()
            kernel32.ReadProcessMemory(process, remote, ctypes.byref(r), ctypes.sizeof(r), None)
            rects.append(tuple(round(v / scale) for v in (r.left, r.top, r.right, r.bottom)))
        kernel32.CloseHandle(process)
        return rects

    @property
    def log(self) -> str:
        return next(c for c in self.controls() if c.cls == "richedit50w").text

    @property
    def status(self) -> str:
        controls = self.controls()
        at = next(i for i, c in enumerate(controls) if c.cls == "static" and c.text == "Progress:")
        return controls[at + 1].text

    def resize(self, width: int, height: int) -> None:
        user32.SetWindowPos(self.hwnd, None, 0, 0, width, height, 0x16)   # NOMOVE | NOZORDER | NOACTIVATE

    # ------------------------------------------------------------------ 기다리기

    def finish(self, seconds: float = 90) -> str:
        """하던 일이 끝날 때까지 기다리고 로그를 돌려준다."""
        self._wait(lambda: not self.button("Stop").enabled and self.log.rstrip().endswith("=="), seconds,
                   "일이 끝나지 않았습니다")
        return self.log

    def message(self, seconds: float = 10) -> str:
        """떠 있는 알림 상자의 글을 읽고 닫는다."""
        box = self._wait(lambda: self._window("#32770"), seconds, "알림 상자가 뜨지 않았습니다")
        text = self._wait(lambda: Control(user32.GetDlgItem(box, 0xFFFF)).text, seconds, "알림 상자에 글이 없습니다")
        user32.PostMessageW(box, WM_CLOSE, 0, 0)
        self._wait(lambda: not self._window("#32770"), seconds, "알림 상자가 닫히지 않았습니다")
        return text

    def choose(self, path: Path | str, seconds: float = 15) -> str:
        """떠 있는 파일 / 폴더 선택 창에 경로를 적고 확인을 누른다. 창의 제목을 돌려준다."""
        box = self._wait(lambda: self._window("#32770"), seconds, "선택 창이 뜨지 않았습니다")
        title = Control(box).text
        end = time.monotonic() + 45
        while time.monotonic() < end:   # 창이 폴더를 다 읽기 전에 누른 것은 무시되므로 닫힐 때까지 다시 누른다
            time.sleep(1.5)
            if self._window("#32770") != box:
                break
            found = []
            user32.EnumChildWindows(box, ENUM(lambda hwnd, _: found.append(hwnd) or True), 0)
            edit = next((c for c in map(Control, found) if c.cls == "edit" and c.visible), None)   # 파일 이름 칸
            if edit:
                edit.text = str(path)
                Control(user32.GetDlgItem(box, 1)).click()
        self._wait(lambda: self._window("#32770") != box, seconds, "선택 창이 닫히지 않았습니다")
        return title
