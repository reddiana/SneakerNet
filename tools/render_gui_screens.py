#!/usr/bin/env python3
"""GUI 화면을 SVG 그림으로 그린다 (사용 설명서 docs/user-guide 의 그림).

화면 캡처를 쓰지 않는다: GUI 를 띄워 위젯의 위치, 크기, 글자, 입력값을 읽어 SVG 로 다시 그린다.
그래서 실제 화면과 글꼴, 테두리 모양은 조금 다르지만 배치와 문구는 같다. GUI 를 고치면 다시 실행한다.

    python tools/render_gui_screens.py [출력 폴더]     # 기본: docs/user-guide/images

예시 값(경로, Nexus 주소)은 아래 SCREENS 에서 넣는다. 이 PC 의 설정(settings.json)은 쓰지 않는다.
로그창 예시는 tools/screen_logs/*.log 에서 읽는다 (실제 실행 로그에서 사용자 경로만 바꾼 것).
"""
import sys
import tkinter as tk
from pathlib import Path
from tkinter import font as tkfont
from xml.sax.saxutils import escape

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT))
import sneakernet_gui as gui  # noqa: E402

LOGS = Path(__file__).resolve().parent / "screen_logs"
BG = "#f0f0f0"
FONT_FAMILY = "'Segoe UI', 'Malgun Gothic', sans-serif"
MONO_FAMILY = "Consolas, 'D2Coding', monospace"
KIND_COLOR, STEP_COLOR = "#0a58ca", "#1a7f37"
LOG_COLORS = {"bad": "#b00020", "warn": "#9a6700", "cmd": "#0550ae"}
MARK = "#e8590c"   # 번호 표시


class Svg:
    def __init__(self, width: int, height: int):
        self.w, self.h = width, height
        self.parts: list[str] = []

    def rect(self, x, y, w, h, fill="none", stroke="none", rx=0, sw=1):
        self.parts.append(f'<rect x="{x + .5}" y="{y + .5}" width="{max(w - 1, 0)}" height="{max(h - 1, 0)}" '
                          f'rx="{rx}" fill="{fill}" stroke="{stroke}" stroke-width="{sw}"/>')

    def line(self, x1, y1, x2, y2, stroke="#c0c0c0"):
        self.parts.append(f'<line x1="{x1}" y1="{y1 + .5}" x2="{x2}" y2="{y2 + .5}" stroke="{stroke}"/>')

    def text(self, x, y, s, size, color="#000", bold=False, family=FONT_FAMILY, anchor="start"):
        if not s:
            return
        weight = ' font-weight="bold"' if bold else ""
        self.parts.append(f'<text x="{x}" y="{y}" font-family="{family}" font-size="{size}px" fill="{color}"'
                          f'{weight} text-anchor="{anchor}" xml:space="preserve">{escape(s)}</text>')

    def raw(self, s):
        self.parts.append(s)

    def dump(self) -> str:
        body = "\n".join(self.parts)
        return (f'<svg xmlns="http://www.w3.org/2000/svg" width="{self.w}" height="{self.h}" '
                f'viewBox="0 0 {self.w} {self.h}">\n{body}\n</svg>\n')


class Renderer:
    def __init__(self, app: gui.App):
        self.app = app
        self.px_per_pt = float(app.tk.call("tk", "scaling"))
        self.fonts: dict[str, tkfont.Font] = {}

    def font(self, spec) -> tkfont.Font:
        key = str(spec)
        if key not in self.fonts:
            try:
                self.fonts[key] = tkfont.nametofont(spec) if isinstance(spec, str) and " " not in spec \
                    else tkfont.Font(root=self.app, font=spec)
            except tk.TclError:
                self.fonts[key] = tkfont.Font(root=self.app, font=spec)
        return self.fonts[key]

    def size(self, f: tkfont.Font) -> float:
        pt = f.actual("size")
        return round(-pt if pt < 0 else pt * self.px_per_pt, 2)

    def wrap(self, text: str, f: tkfont.Font, width: int) -> list[str]:
        out = []
        for para in text.split("\n"):
            if width <= 0 or f.measure(para) <= width:
                out.append(para)
                continue
            line = ""
            for word in para.split(" "):
                cand = word if not line else line + " " + word
                if f.measure(cand) <= width or not line:
                    line = cand
                else:
                    out.append(line)
                    line = word
            out.append(line)
        return out

    def pos(self, w) -> tuple[int, int, int, int]:
        return (w.winfo_rootx() - self.app.winfo_rootx(), w.winfo_rooty() - self.app.winfo_rooty(),
                w.winfo_width(), w.winfo_height())

    def lines(self, svg, x, y, h, lines, f, color, bold=False, anchor="start", family=FONT_FAMILY):
        ls = f.metrics("linespace")
        top = y + (h - ls * len(lines)) / 2
        for i, s in enumerate(lines):
            svg.text(x, round(top + i * ls + f.metrics("ascent")), s, self.size(f), color, bold, family, anchor)

    def render(self) -> str:
        app = self.app
        app.update()
        svg = Svg(app.winfo_width(), app.winfo_height())
        svg.rect(0, 0, svg.w, svg.h, fill=BG)
        self.walk(svg, app)
        return svg

    def walk(self, svg, w):
        for child in w.winfo_children():
            if not child.winfo_viewable():
                continue
            self.draw(svg, child)
            self.walk(svg, child)

    def style(self, w, opt):
        try:
            v = str(w.cget(opt))
        except tk.TclError:
            v = ""
        return v

    def draw(self, svg, w):
        cls = w.winfo_class()
        x, y, wd, ht = self.pos(w)
        default = self.font("TkDefaultFont")
        if cls == "TLabel":
            f = self.font(self.style(w, "font")) if self.style(w, "font") else default
            color = self.style(w, "foreground") or "#000"
            wrapl = int(float(self.style(w, "wraplength") or 0))
            self.lines(svg, x, y, ht, self.wrap(self.style(w, "text"), f, wrapl), f, color)
        elif cls == "TButton":
            disabled = "disabled" in w.state()
            svg.rect(x, y, wd, ht, fill="#fdfdfd", stroke="#adadad", rx=2)
            self.lines(svg, x + wd / 2, y, ht, [self.style(w, "text")], default,
                       "#a0a0a0" if disabled else "#000", anchor="middle")
        elif cls == "TEntry":
            svg.rect(x, y, wd, ht, fill="#fff", stroke="#7a7a7a")
            value = w.get()
            if self.style(w, "show"):
                value = "*" * len(value)
            svg.raw(f'<clipPath id="c{id(w)}"><rect x="{x}" y="{y}" width="{wd - 4}" height="{ht}"/></clipPath>')
            svg.raw(f'<g clip-path="url(#c{id(w)})">')
            self.lines(svg, x + 4, y, ht, [value], default, "#000")
            svg.raw("</g>")
        elif cls == "TCheckbutton":
            on = bool(w.getvar(self.style(w, "variable")))
            bx, by = x + 2, y + (ht - 13) / 2
            svg.rect(bx, by, 13, 13, fill="#fff", stroke="#333")
            if on:
                svg.raw(f'<path d="M{bx + 3} {by + 7} l3 3 l5 -7" fill="none" stroke="#000" stroke-width="1.6"/>')
            self.lines(svg, x + 21, y, ht, [self.style(w, "text")], default, "#000")
        elif cls == "TLabelframe":
            label = self.style(w, "text")
            f = default
            top = y + f.metrics("linespace") / 2
            svg.rect(x, top, wd, ht - (top - y), stroke="#d5dfe5", rx=2)
            tw = f.measure(label)
            svg.rect(x + 6, y, tw + 6, f.metrics("linespace"), fill=BG)
            self.lines(svg, x + 9, y, f.metrics("linespace"), [label], f, "#000")
        elif cls == "TNotebook":
            self.notebook(svg, w, x, y, wd, ht)
        elif cls == "Listbox":
            svg.rect(x, y, wd, ht, fill="#fff", stroke="#7a7a7a")
            f = self.font(self.style(w, "font"))
            for i, item in enumerate(w.get(0, "end")):
                ls = f.metrics("linespace") + 1
                svg.text(x + 4, y + 3 + i * ls + f.metrics("ascent"), item, self.size(f))
        elif cls == "Text":
            self.textbox(svg, w, x, y, wd, ht)
        elif cls == "TScrollbar":
            svg.rect(x, y, wd, ht, fill="#f0f0f0", stroke="#d0d0d0")
            svg.rect(x + 3, y + 18, wd - 6, max(ht // 4, 20), fill="#c1c1c1", rx=3)

    def notebook(self, svg, nb, x, y, wd, ht):
        tabs = nb.tabs()
        page = nb.nametowidget(nb.select())
        header = page.winfo_rooty() - nb.winfo_rooty() - 2   # 탭 줄 높이 (페이지 테두리 2 픽셀)
        # 탭마다 x 범위 (Tk 에 물어 본다)
        ranges: dict[int, list[int]] = {}
        probe = max(header // 2, 3)
        for px in range(0, wd):
            try:
                i = nb.index(f"@{px},{probe}")
            except tk.TclError:
                continue
            if isinstance(i, int) and 0 <= i < len(tabs):
                ranges.setdefault(i, [px, px])[1] = px
        svg.rect(x, y + header - 1, wd, ht - header + 1, fill=BG, stroke="#b6bcc6")
        style = str(nb.cget("style"))
        color = KIND_COLOR if style.startswith("Kind") else STEP_COLOR
        selected = nb.index("current")
        base = self.font("TkDefaultFont")
        bold = tkfont.Font(root=self.app, family=base.actual("family"), size=base.actual("size"), weight="bold")
        for i, (a, b) in sorted(ranges.items()):
            sel = i == selected
            svg.rect(x + a, y + (0 if sel else 2), b - a + 1, header - (0 if sel else 2),
                     fill=color if sel else "#e4e4e4", stroke=color if sel else "#c4c4c4")
            label = nb.tab(i, "text").strip()
            self.lines(svg, x + (a + b) / 2, y + (0 if sel else 2), header - (0 if sel else 2), [label],
                       bold if sel else base, "#fff" if sel else "#555", bold=sel, anchor="middle")

    def textbox(self, svg, w, x, y, wd, ht):
        svg.rect(x, y, wd, ht, fill="#fff", stroke="#7a7a7a")
        f = self.font(self.style(w, "font"))
        ls = f.metrics("linespace")
        char_w = f.measure("0")
        cols = max((wd - 8) // char_w, 10)
        rows: list[tuple[str, str]] = []
        last = int(w.index("end-1c").split(".")[0])
        for n in range(1, last + 1):
            s = w.get(f"{n}.0", f"{n}.end")
            tags = [t for t in w.tag_names(f"{n}.0") if t in LOG_COLORS]
            color = LOG_COLORS[tags[0]] if tags else "#000"
            if not s:
                rows.append(("", color))
            for i in range(0, len(s), cols):   # wrap="char"
                rows.append((s[i:i + cols], color))
        fit = max(int((ht - 6) // ls), 1)
        if w is self.app.log:
            rows = rows[-fit:] if len(rows) > fit else rows   # 로그창은 끝을 보여 준다
        for i, (s, color) in enumerate(rows[:fit]):
            svg.text(x + 4, y + 3 + i * ls + f.metrics("ascent"), s, self.size(f), color, family=MONO_FAMILY)

    def mark(self, svg, w, number: int):
        """위젯 옆에 번호 동그라미와 테두리."""
        x, y, wd, ht = self.pos(w)
        svg.rect(x - 3, y - 3, wd + 6, ht + 6, stroke=MARK, rx=4, sw=2)
        cx, cy = x - 4, y - 4   # 왼쪽 위 모서리 (옆 위젯을 가리지 않게)
        svg.raw(f'<circle cx="{cx}" cy="{cy}" r="11" fill="{MARK}"/>')
        svg.text(cx, cy + 4.5, str(number), 13, "#fff", True, anchor="middle")


# ---------------------------------------------------------------- 예시 화면

EXAMPLE = {
    "url": "http://nexus.mycompany.local:8081",
    "user": "deployer",
    "password": "secret12",
    "out": r"C:\Users\me\Downloads\sneakernet-2026-12-04_101500",
    "bundle": r"D:\sneakernet-2026-12-04_101500-transfer\bundle",
    "samples": r"D:\sneakernet-2026-12-04_101500-transfer\bundle\_samples",
    "docker_url": "http://nexus.mycompany.local:8082",
}


def find(widget, text: str, cls: str | None = None):
    """보이는 위젯 중 글자가 text 로 시작하는 것."""
    for child in widget.winfo_children():
        if child.winfo_viewable():
            try:
                t = str(child.cget("text")).strip()
            except tk.TclError:
                t = ""
            if t.startswith(text) and (cls is None or child.winfo_class() == cls):
                return child
            hit = find(child, text, cls)
            if hit is not None:
                return hit
    return None


def find_after_label(app, label: str, cls: str):
    """grid 에서 라벨과 같은 행에 있는 입력 위젯 (cls)."""
    lab = find(app, label, "TLabel")
    if lab is None:
        return None
    row = lab.grid_info().get("row")
    for sib in lab.master.grid_slaves(row=row):
        if sib.winfo_class() == cls:
            return sib
    return None


def reset(app: gui.App) -> None:
    app.url.set(EXAMPLE["url"])
    app.user.set(EXAMPLE["user"])
    app.password.set("")
    app.repo.set("maven-hosted")
    app.npm_repo.set("npm-hosted")
    app.pypi_repo.set("pypi-hosted")
    app.apt_repo.set("apt-jammy")
    app.docker_url.set(EXAMPLE["docker_url"])
    app.ubuntu_release.set("jammy")
    app.python_versions.set("3.11")
    app.out.set(EXAMPLE["out"])
    app.bundle.set("")
    app.samples.set("")
    app.mvn_cmd.set(r"C:\Program Files\apache-maven-3.9.16\bin\mvn.cmd")
    app.gradle_cmd.set(r"C:\Program Files\gradle-9.8.0\bin\gradle.bat")
    for var in (app.force, app.dry_run, app.check_exists, app.apt_recommends):
        var.set(False)
    for name in app.tool_versions:
        app.tool_versions[name].set("")
    for box in app.inputs.values():
        box.delete(0, "end")
    for text in app.specs.values():
        text.delete("1.0", "end")
    app.maven_repos.delete("1.0", "end")
    app._set_log("")
    app.status.configure(text="Ready. Choose a tab above, fill in a step and press its Start button.")
    adv = find(app, "Hide advanced options", "TButton")
    while adv is not None:
        adv.invoke()
        app.update()
        adv = find(app, "Hide advanced options", "TButton")


def show(app: gui.App, kind: str, step: int) -> None:
    page, steps = app.kind_tabs[kind]
    page.master.select(page)
    steps.select(step - 1)
    app.update()


def log(app: gui.App, name: str, status: str) -> None:
    text = (LOGS / f"{name}.log").read_text(encoding="utf-8")
    app._set_log("")
    for line in text.splitlines(keepends=True):
        app._append(line)
    app.status.configure(text=status)


def specs(app, kind, text):
    app.specs[kind].insert("1.0", text)


def screens(app: gui.App, r: Renderer):
    """(파일 이름, 준비 함수, 번호 표시 [(위젯 찾기, 번호)])"""
    def maven1():
        show(app, "maven", 1)
        app.inputs["maven"].insert("end", r"C:\work\my-service\pom.xml")
        specs(app, "maven", "org.springframework:spring-core:6.1.14\ncom.google.guava:guava:33.3.1-jre")
        return [(lambda: find(app, "Add file...", "TButton"), 1), (lambda: app.specs["maven"], 2),
                (lambda: find(app, "linux-x86_64", "TCheckbutton").master, 3),
                (lambda: find(app, "Start download", "TButton"), 4),
                (lambda: find(app, "Create transfer zip...", "TButton"), 5),
                (lambda: find(app, "Open summary report", "TButton"), 6)]

    def overview():
        show(app, "maven", 1)
        kinds = app.kind_tabs["maven"][0].master
        return [(lambda: kinds, 1), (lambda: app.kind_tabs["maven"][1], 2),
                (lambda: app.log, 3), (lambda: app.version_label, 4)]

    def maven1_adv():
        show(app, "maven", 1)
        find(app, "Show advanced options", "TButton").invoke()
        app.update()
        return [(lambda: find(app, "Advanced options", "TLabelframe"), 1)]

    def maven2():
        show(app, "maven", 2)
        app.bundle.set(EXAMPLE["bundle"])
        app.password.set(EXAMPLE["password"])
        app.dry_run.set(True)
        return [(lambda: find_after_label(app, "Downloaded folder", "TEntry"), 1),
                (lambda: find_after_label(app, "Nexus address", "TEntry"), 2),
                (lambda: find_after_label(app, "Password", "TEntry"), 3),
                (lambda: find_after_label(app, "Maven repository", "TEntry"), 4),
                (lambda: find(app, "Trial run", "TCheckbutton"), 5),
                (lambda: find(app, "Start upload", "TButton"), 6)]

    def maven3():
        show(app, "maven", 3)
        app.samples.set(EXAMPLE["samples"])
        app.password.set(EXAMPLE["password"])
        return [(lambda: find_after_label(app, "Sample projects folder", "TEntry"), 1),
                (lambda: find_after_label(app, "Maven program", "TEntry"), 2),
                (lambda: find(app, "Maven", "TCheckbutton").master, 3),
                (lambda: find(app, "Start check", "TButton"), 4)]

    def npm1():
        show(app, "npm", 1)
        app.inputs["npm"].insert("end", r"C:\work\my-web\package-lock.json")
        specs(app, "npm", "express@4.19.2\n@types/node@20.14.0")
        return [(lambda: find(app, "Add file...", "TButton"), 1), (lambda: app.specs["npm"], 2)]

    def pypi1():
        show(app, "pypi", 1)
        specs(app, "pypi", "requests==2.32.3")
        log(app, "pypi", "Download finished: " + EXAMPLE["out"] + "  Next: press \"Create transfer zip...\".")
        return [(lambda: app.specs["pypi"], 1), (lambda: find_after_label(app, "Python versions", "TEntry"), 2),
                (lambda: app.log, 3)]

    def apt1():
        show(app, "apt", 1)
        specs(app, "apt", "zip")
        log(app, "apt", "Download finished: " + EXAMPLE["out"] + "  Next: press \"Create transfer zip...\".")
        return [(lambda: app.specs["apt"], 1), (lambda: find_after_label(app, "Ubuntu version", "TEntry"), 2),
                (lambda: app.log, 3)]

    def docker1():
        show(app, "docker", 1)
        specs(app, "docker", "nginx:1.27\nbitnami/redis:7.2")
        return [(lambda: app.specs["docker"], 1), (lambda: find(app, "Start download", "TButton"), 2)]

    def upload(kind, label):
        def prepare():
            show(app, kind, 2)
            app.bundle.set(EXAMPLE["bundle"])
            app.password.set(EXAMPLE["password"])
            return [(lambda: find_after_label(app, label, "TEntry"), 1)]
        return prepare

    return [
        ("00-overview", overview), ("10-maven-step1", maven1), ("11-maven-step1-advanced", maven1_adv),
        ("12-maven-step2", maven2), ("13-maven-step3", maven3),
        ("20-npm-step1", npm1), ("21-npm-step2", upload("npm", "npm repository")),
        ("30-python-step1", pypi1), ("31-python-step2", upload("pypi", "PyPI repository")),
        ("40-ubuntu-step1", apt1), ("41-ubuntu-step2", upload("apt", "APT repository")),
        ("50-docker-step1", docker1), ("51-docker-step2", upload("docker", "Docker registry address")),
    ]


def main() -> None:
    out = Path(sys.argv[1]) if len(sys.argv) > 1 else ROOT / "docs" / "user-guide" / "images"
    out.mkdir(parents=True, exist_ok=True)
    gui.load_settings = lambda: {}   # 이 PC 의 설정(Nexus 주소 등)이 그림에 나오지 않게
    gui.find_tool = lambda name: ""
    gui.find_bundle = lambda: ""
    app = gui.App()
    app.geometry("900x920+20+20")
    app.maxsize(4000, 4000)   # 탭이 스크롤되지 않고 다 보이도록 화면보다 큰 창도 허용한다
    app.update()
    app.version_label = find(app, "Version ", "TLabel")
    r = Renderer(app)
    for name, prepare in screens(app, r):
        reset(app)
        marks = prepare()
        app.update()
        extra = 160 if app.log.get("1.0", "end").strip() else 40   # 로그가 있으면 로그창을 넓게
        app.geometry(f"900x{app.winfo_reqheight() + extra}")
        app.update()
        svg = r.render()
        for get, number in marks:
            w = get()
            if w is None:
                raise SystemExit(f"{name}: 번호 {number} 의 위젯을 찾지 못했다")
            r.mark(svg, w, number)
        (out / f"{name}.svg").write_text(svg.dump(), encoding="utf-8")
        print(out / f"{name}.svg")
    app.destroy()


if __name__ == "__main__":
    main()
