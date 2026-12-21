#!/usr/bin/env python3
"""화면을 SVG 그림으로 그린다 (사용 설명서 docs/user-guide 의 그림).

화면 캡처를 쓰지 않는다: 화면 프로그램을 숨겨서 띄워 컨트롤의 위치, 크기, 글자, 입력값을 읽어 SVG 로 다시 그린다.
그래서 실제 화면과 글꼴, 테두리 모양은 조금 다르지만 배치와 문구는 같다. 화면을 고치면 다시 빌드하고 실행한다.

    python tools/render_gui_screens.py [출력 폴더]     # 기본: docs/user-guide/images

예시 값(경로, Nexus 주소)은 아래 EXAMPLE 에서 넣는다. 이 PC 의 설정(settings.json)은 쓰지 않는다.
로그창 예시는 tools/screen_logs/*.log 에서 읽는다 (실제 실행 로그에서 사용자 경로만 바꾼 것).
"""
import re
import sys
import tempfile
import tkinter as tk
from pathlib import Path
from tkinter import font as tkfont
from xml.sax.saxutils import escape

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "tests"))
from gui_driver import KINDS, Control, Gui, user32, wt  # noqa: E402

import ctypes  # noqa: E402

LOGS = Path(__file__).resolve().parent / "screen_logs"
BG, HINT = "#f0f0f0", "#5f6368"
FONT_FAMILY = "'Segoe UI', 'Malgun Gothic', sans-serif"
MONO_FAMILY = "Consolas, 'D2Coding', monospace"
COLORS = ["#0a58ca", "#1a7f37"]   # 종류 탭, Step 탭
STEPS = ["Step 1: Download (PC with internet)", "Step 2: Upload to Nexus (air-gapped)", "Step 3: Check (optional)"]
MARK = "#e8590c"   # 번호 표시


def log_color(line: str) -> str:
    """로그창의 색 (rust/src/gui/main.rs 의 append 와 같은 규칙)."""
    if line.startswith("$ "):
        return "#0550ae"
    if line.startswith(("오류", "ERROR", "[문제]", "== Failed")) or "[실패]" in line:
        return "#b00020"
    return "#9a6700" if line.startswith(("WARNING", "[경고]")) else "#000"


class Renderer:
    def __init__(self, app: Gui):
        self.app = app
        self.parts: list[str] = []
        root = tk.Tk()
        root.withdraw()
        self.font = tkfont.nametofont("TkDefaultFont")
        self.bold = tkfont.Font(family=self.font.actual("family"), size=self.font.actual("size"), weight="bold")
        self.mono = tkfont.Font(family="Consolas", size=10)
        self.scale = float(root.tk.call("tk", "scaling"))
        r, p = wt.RECT(), wt.POINT(0, 0)
        user32.GetClientRect(app.hwnd, ctypes.byref(r))
        user32.ClientToScreen(app.hwnd, ctypes.byref(p))
        self.origin, self.w, self.h = (p.x, p.y), r.right, r.bottom
        self.log = None

    def rect(self, x, y, w, h, fill="none", stroke="none", rx=0, sw=1):
        self.parts.append(f'<rect x="{x + .5}" y="{y + .5}" width="{max(w - 1, 0)}" height="{max(h - 1, 0)}" '
                          f'rx="{rx}" fill="{fill}" stroke="{stroke}" stroke-width="{sw}"/>')

    def text(self, x, y, s, f, color="#000", anchor="start"):
        """y 는 줄의 위쪽."""
        if not s:
            return
        family = MONO_FAMILY if f is self.mono else FONT_FAMILY
        weight = ' font-weight="bold"' if f is self.bold else ""
        size = round(abs(f.actual("size")) * self.scale, 2)
        self.parts.append(f'<text x="{x}" y="{round(y + f.metrics("ascent"))}" font-family="{family}" font-size="{size}px" '
                          f'fill="{color}"{weight} text-anchor="{anchor}" xml:space="preserve">{escape(s)}</text>')

    def middle(self, x, y, h, s, f, color="#000", anchor="start"):
        self.text(x, y + (h - f.metrics("linespace")) / 2, s, f, color, anchor)

    def wrap(self, text: str, width: int) -> list[str]:
        out = []
        for para in text.split("\n"):
            line = ""
            for word in para.split(" "):
                longer = word if not line else line + " " + word
                if line and self.font.measure(longer) > width + 2:
                    out.append(line)
                    line = word
                else:
                    line = longer
            out.append(line)
        return out

    def pos(self, c: Control) -> tuple[int, int, int, int]:
        left, top, right, bottom = c.rect
        return left - self.origin[0], top - self.origin[1], right - left, bottom - top

    def render(self) -> str:
        self.rect(0, 0, self.w, self.h, fill=BG)
        strip = 0
        for c in self.app.controls():
            x, y, w, h = self.pos(c)
            line = self.font.metrics("linespace")
            if c.cls == "static":
                color = HINT if user32.GetWindowLongPtrW(c.hwnd, -21) == 1 else "#000"
                if c.style & 0x200:   # SS_CENTERIMAGE
                    self.middle(x, y, h, c.text, self.font, color)
                else:
                    for i, s in enumerate(self.wrap(c.text, w)):
                        right = c.style & 0x1F == 2   # SS_RIGHT
                        self.text(x + w * right, y + i * line, s, self.font, color, "end" if right else "start")
            elif c.cls == "button" and c.style & 0xF == 7:   # 틀
                self.rect(x, y + line / 2, w, h - line / 2, stroke="#d5dfe5", rx=2)
                self.rect(x + 6, y, self.font.measure(c.text) + 6, line, fill=BG)
                self.text(x + 9, y, c.text, self.font)
            elif c.cls == "button" and c.style & 0xF == 3:   # 체크 상자
                by = y + (h - 13) / 2
                self.rect(x + 1, by, 13, 13, fill="#fff", stroke="#333")
                if c.checked:
                    self.parts.append(f'<path d="M{x + 4} {by + 7} l3 3 l5 -7" fill="none" stroke="#000" stroke-width="1.6"/>')
                self.middle(x + 19, y, h, c.text, self.font)
            elif c.cls == "button":
                self.rect(x, y, w, h, fill="#fdfdfd", stroke="#adadad", rx=2)
                self.middle(x + w / 2, y, h, c.text, self.font, "#000" if c.enabled else "#a0a0a0", "middle")
            elif c.cls == "systabcontrol32":
                titles = KINDS if strip == 0 else STEPS[:3 if self.app.selected()[0] == KINDS[0] else 2]
                current = [KINDS.index(self.app.selected()[0]), self.app.selected()[1] - 1][strip]
                for i, (a, b, c2, d) in enumerate(self.app.tab_rects(c, len(titles))):
                    on = i == current
                    self.rect(x + a, y + b, c2 - a, d - b, fill=COLORS[strip] if on else "#e4e4e4", stroke="#c4c4c4")
                    self.middle(x + (a + c2) / 2, y + b, d - b, titles[i], self.bold if on else self.font,
                                "#fff" if on else "#555", "middle")
                strip += 1
            elif c.cls == "listbox":
                self.rect(x, y, w, h, fill="#fff", stroke="#7a7a7a")
                for i, item in enumerate(c.items):
                    self.text(x + 5, y + 2 + i * line, item, self.font)
            elif c.cls == "edit":
                self.rect(x, y, w, h, fill="#fff", stroke="#7a7a7a")
                value = "********" if c.style & 0x20 else c.text
                self.parts.append(f'<clipPath id="c{c.hwnd}"><rect x="{x}" y="{y}" width="{w - 4}" height="{h}"/></clipPath>'
                                  f'<g clip-path="url(#c{c.hwnd})">')
                if c.style & 4:   # 여러 줄
                    for i, s in enumerate(value.split("\n")):
                        self.text(x + 5, y + 3 + i * self.mono.metrics("linespace"), s, self.mono)
                else:
                    self.middle(x + 5, y, h, value, self.font)
                self.parts.append("</g>")
            elif c.cls == "richedit50w":
                self.rect(x, y, w, h, fill="#fff", stroke="#7a7a7a")
                cols, ls = (w - 40) // self.mono.measure("0"), self.mono.metrics("linespace")
                rows = [(s[i:i + cols], log_color(s)) for s in (self.log or "").splitlines() for i in range(0, max(len(s), 1), cols)]
                for i, (s, color) in enumerate(rows[-max((h - 6) // ls, 1):]):   # 끝을 보여 준다
                    self.text(x + 5, y + 3 + i * ls, s, self.mono, color)
        return ""

    def mark(self, c: Control, number: int):
        """컨트롤 옆에 번호 동그라미와 테두리."""
        x, y, w, h = self.pos(c)
        self.rect(x - 3, y - 3, w + 6, h + 6, stroke=MARK, rx=4, sw=2)
        self.parts.append(f'<circle cx="{x - 4}" cy="{y - 4}" r="11" fill="{MARK}"/>')
        self.middle(x - 4, y - 15, 22, str(number), self.bold, "#fff", "middle")

    def dump(self) -> str:
        body = "\n".join(self.parts)
        return (f'<svg xmlns="http://www.w3.org/2000/svg" width="{self.w}" height="{self.h}" '
                f'viewBox="0 0 {self.w} {self.h}">\n{body}\n</svg>\n')


# ---------------------------------------------------------------- 예시 화면

OUT = r"C:\Users\me\Downloads\sneakernet-2026-12-04_101500"
BUNDLE = r"D:\sneakernet-2026-12-04_101500-transfer\bundle"
SETTINGS = """{"url": "http://nexus.mycompany.local:8081", "user": "deployer", "python_versions": "3.11",
"docker_url": "http://nexus.mycompany.local:8082"}"""


def step1(kind, specs="", files=(), log=None, marks=()):
    def prepare(g: Gui):
        g.open(kind, 1)
        label = {"Maven / Gradle": "Single libraries", "Ubuntu (apt)": "Packages", "Docker images": "Images"}.get(kind, "Single packages")
        g.field(label).text = specs
        for f in files:
            g.field("Project build files" if kind == KINDS[0] else "package.json files").add(f)
        found = {"specs": g.field(label), "log": next(c for c in g.controls() if c.cls == "richedit50w")}
        return [found.get(m) or m(g) for m in marks], log
    return prepare


def step2(kind, marks, trial=False):
    def prepare(g: Gui):
        g.open(kind, 2)
        g.field("Downloaded folder").text = BUNDLE
        g.field("Password").text = "secret12"
        if trial:
            g.button("Trial run").check()
        return [m(g) for m in marks], None
    return prepare


def field(label):
    return lambda g: g.field(label)


def button(text):
    return lambda g: g.button(text)


def overview(g: Gui):
    g.open(KINDS[0], 1)
    log = next(c for c in g.controls() if c.cls == "richedit50w")
    return [*g.tabs(), log, g.find("static", "Version ")], None


def advanced(g: Gui):
    g.open(KINDS[0], 1)
    g.button("Show advanced options").click()
    return [g.button("Advanced options")], None


def step3(g: Gui):
    g.open(KINDS[0], 3)
    g.field("Sample projects folder").text = BUNDLE + r"\_samples"
    g.field("Password").text = "secret12"
    g.field("Maven program").text = r"C:\Program Files\apache-maven-3.9.16\bin\mvn.cmd"
    g.field("Gradle program").text = r"C:\Program Files\gradle-9.8.0\bin\gradle.bat"
    return [g.field("Sample projects folder"), g.field("Maven program"), g.button("Maven"), g.button("Start check")], None


SCREENS = {
    "00-overview": overview,
    "10-maven-step1": step1(KINDS[0], "org.springframework:spring-core:6.1.14\ncom.google.guava:guava:33.3.1-jre",
                            [r"C:\work\my-service\pom.xml"],
                            marks=[button("Add file..."), "specs", button("linux-x86_64"), button("Start download"),
                                   button("Create transfer zip..."), button("Open summary report")]),
    "11-maven-step1-advanced": advanced,
    "12-maven-step2": step2(KINDS[0], [field("Downloaded folder"), field("Nexus address"), field("Password"),
                                       field("Maven repository"), button("Trial run"), button("Start upload")], trial=True),
    "13-maven-step3": step3,
    "20-npm-step1": step1(KINDS[1], "express@4.19.2\n@types/node@20.14.0", [r"C:\work\my-web\package-lock.json"],
                          marks=[button("Add file..."), "specs"]),
    "21-npm-step2": step2(KINDS[1], [field("npm repository")]),
    "30-python-step1": step1(KINDS[2], "requests==2.32.3", log="pypi", marks=["specs", field("Python versions"), "log"]),
    "31-python-step2": step2(KINDS[2], [field("PyPI repository")]),
    "40-ubuntu-step1": step1(KINDS[3], "zip", log="apt", marks=["specs", field("Ubuntu version"), "log"]),
    "41-ubuntu-step2": step2(KINDS[3], [field("APT repository")]),
    "50-docker-step1": step1(KINDS[4], "nginx:1.27\nbitnami/redis:7.2", marks=["specs", button("Start download")]),
    "51-docker-step2": step2(KINDS[4], [field("Docker registry address")]),
}


def main() -> None:
    out = Path(sys.argv[1]) if len(sys.argv) > 1 else ROOT / "docs" / "user-guide" / "images"
    out.mkdir(parents=True, exist_ok=True)
    for name, prepare in SCREENS.items():
        with tempfile.TemporaryDirectory() as tmp:
            appdata = Path(tmp)
            (appdata / "sneakernet").mkdir()
            (appdata / "sneakernet" / "settings.json").write_text(SETTINGS, encoding="utf-8")   # 이 PC 의 설정 대신
            with Gui(appdata) as g:
                marks, log = prepare(g)
                if "step1" in name and "advanced" not in name:   # 고급 옵션은 닫혀 있으니 폴더를 바꿔도 보이지 않는다
                    pass
                elif "advanced" in name:
                    g.field("Download folder").text = OUT
                # 탭이 스크롤되지 않고 다 보이고, 로그가 있으면 로그창이 넓게
                g.resize(916, 2400)
                r = Renderer(g)
                box = next(c for c in g.controls() if c.cls == "richedit50w")
                spare = r.pos(box)[3] - (240 if log else 130)
                g.resize(916, 2400 - spare)
                r = Renderer(g)
                if log:
                    r.log = (LOGS / f"{log}.log").read_text(encoding="utf-8")
                    done = f'Download finished: {OUT}  Next: press "Create transfer zip...".'
                    status = g.controls()
                    status[next(i for i, c in enumerate(status) if c.text == "Progress:") + 1].text = done
                r.render()
                for number, c in enumerate(marks, 1):
                    r.mark(c, number)
                svg = re.sub(r"\(build [^)]*\)", "(build 1a2b3c4, 2026-12-21)", r.dump())
                (out / f"{name}.svg").write_text(svg, encoding="utf-8", newline="\n")
        print(out / f"{name}.svg", flush=True)


if __name__ == "__main__":
    main()
