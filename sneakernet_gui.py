#!/usr/bin/env python3
"""sneakernet GUI (tkinter, 표준 라이브러리만 사용).

sneakernet.py 를 하위 프로세스로 실행하고 출력을 그대로 보여 준다.
화면의 글만 읽고 쓸 수 있도록 각 탭과 입력란에 설명을 붙인다.
"""
import glob
import json
import os
import queue
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import tkinter as tk
import zipfile
from pathlib import Path
from tkinter import filedialog, messagebox, ttk
from tkinter import font as tkfont

from snk import envinfo, pyruntime
from snk.common import BundlerError, parse_coordinate, parse_repo_url

HERE = Path(__file__).resolve().parent
CLI = HERE / "sneakernet.py"
HINT_COLOR = "#5f6368"
WRAP = 640


def _is_coordinate(text: str) -> bool:
    try:
        parse_coordinate(text)
        return True
    except BundlerError:
        return False


def load_platforms(kind: str = "maven") -> tuple[list[str], list[str]]:
    """대상 플랫폼 이름과 기본 선택. Docker 는 이미지가 있는 플랫폼(docker_platform)만, Ubuntu 는 apt_arch 가 있는 것만."""
    try:
        cfg = json.loads((HERE / "repos.json").read_text(encoding="utf-8"))
        names, defaults = list(cfg["platforms"]), list(cfg["default_platforms"])
        if kind == "docker":
            names = [n for n in names if cfg["platforms"][n].get("docker_platform")]
        if kind == "apt":
            names = [n for n in names if cfg["platforms"][n].get("apt_arch")]
        return names, [n for n in defaults if n in names] or names[:1]
    except (OSError, ValueError, KeyError, AttributeError):
        names = ["linux-x86_64"] if kind in ("docker", "apt") else ["linux-x86_64", "windows-x86_64"]
        return names, list(names)


# 최상위 탭: (종류, 탭 제목, 안내문). 종류는 upload --kinds 의 값과 같다.
KINDS = [
    ("maven", "Maven / Gradle", "Java libraries for Maven and Gradle builds (jar, pom). Nexus repository type: maven2 (hosted)."),
    ("npm", "npm", "JavaScript packages for npm. Nexus repository type: npm (hosted)."),
    ("pypi", "Python (pip)", "Python packages for pip. Nexus repository type: pypi (hosted)."),
    ("apt", "Ubuntu (apt)", "Ubuntu packages (.deb) for apt, for example the zip command. Nexus repository type: apt (hosted)."),
    ("docker", "Docker images", "Container images. They can be loaded with docker load, or uploaded to a Nexus repository "
                                "of type docker (hosted)."),
]


# (repos.json 의 tools 이름, 화면 이름)
TOOL_VERSIONS = [("jdk", "JDK"), ("maven", "Maven"), ("gradle", "Gradle"), ("node", "Node.js")]


def default_ubuntu_release() -> str:
    try:
        return json.loads((HERE / "repos.json").read_text(encoding="utf-8"))["apt"]["default_release"]
    except (OSError, ValueError, KeyError, TypeError):
        return "jammy"


def default_tool_version(name: str) -> str:
    try:
        return json.loads((HERE / "repos.json").read_text(encoding="utf-8"))["tools"][name]["version"]
    except (OSError, ValueError, KeyError, TypeError):
        return ""


def bundle_kind(folder: str) -> str:
    """다운로드 폴더에 들어 있는 종류 (반입용 zip 을 열었을 때 그 종류의 탭을 보여 주려고)."""
    root = Path(folder) if folder else None
    if not root or not root.is_dir():
        return "maven"
    for kind, sub, pattern in (("npm", "_npm", "*.tgz"), ("pypi", "_pypi", "*.*"), ("apt", "_apt", "*.deb"),
                              ("docker", "_docker", "*.tar")):
        if any((root / sub).rglob(pattern)):
            if not any(d.is_dir() and not d.name.startswith("_") for d in root.iterdir()):
                return kind
    return "maven"


SETTINGS = Path(os.environ.get("APPDATA") or Path.home() / ".config") / "sneakernet" / "settings.json"


def load_settings() -> dict:
    try:
        data = json.loads(SETTINGS.read_text(encoding="utf-8"))
        return data if isinstance(data, dict) else {}
    except (OSError, ValueError):
        return {}


def save_settings(values: dict) -> None:
    try:
        SETTINGS.parent.mkdir(parents=True, exist_ok=True)
        SETTINGS.write_text(json.dumps(values, indent=2), encoding="utf-8")
    except OSError:
        pass   # 저장하지 못해도 동작에는 지장이 없다


def cli_command(args: list[str]) -> tuple[list[str], Path | None]:
    """CLI 실행 명령과, 인자를 파일로 넘겼으면 그 파일 (끝나면 지운다).

    Windows 명령줄은 32767자까지라 좌표 수백 개를 인자로 넘기면 프로그램이 아예 시작되지 않는다
    (WinError 206). 길면 인자를 파일에 한 줄씩 적어 `--args-file` 로 넘긴다.
    """
    cmd = [sys.executable, str(CLI)] + args
    if len(subprocess.list2cmdline(cmd)) <= 8000:
        return cmd, None
    fd, name = tempfile.mkstemp(prefix="sneakernet-args-", suffix=".txt")
    with os.fdopen(fd, "w", encoding="utf-8") as fh:
        fh.write("\n".join(args) + "\n")
    return [sys.executable, str(CLI), "--args-file", name], Path(name)


def version_text() -> str:
    """화면에 보여 줄 버전: "0.1.2 (build 33e0d92, 2026-12-01)". 판은 버전 번호가 아니라 커밋으로 구분한다."""
    build = envinfo.build_id().replace(" + 커밋하지 않은 수정", " + local changes").replace("알 수 없음", "unknown")
    m = re.fullmatch(r"(\w+) \(([\d-]+)\)(.*)", build)
    build = f"{m.group(1)}, {m.group(2)}{m.group(3)}" if m else build
    return f"{envinfo.__version__} (build {build})"


def downloads_dir() -> Path:
    """사용자의 '다운로드' 폴더 (Windows 는 위치를 옮겼을 수 있어 레지스트리에서 읽는다)."""
    if os.name == "nt":
        try:
            import winreg
            with winreg.OpenKey(winreg.HKEY_CURRENT_USER,
                                r"Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders") as key:
                return Path(os.path.expandvars(winreg.QueryValueEx(key, "{374DE290-123F-4565-9164-39C4925E467B}")[0]))
        except OSError:
            pass
    return Path.home() / "Downloads"


def find_bundle() -> str:
    """프로그램 위치 주변(반입용 zip 을 푼 자리)에서 수집 결과 폴더를 찾는다."""
    for base in (HERE.parent, HERE, Path.cwd()):
        try:
            for d in sorted(base.iterdir()):
                if d.is_dir() and (d / "_artifacts.csv").is_file():
                    return str(d)
        except OSError:
            pass
    return ""


_TOOL_GLOBS = {
    "mvn": ("mvn.cmd", [r"{pf}\*maven*\bin", r"{pf}\*\*maven*\bin", r"{drive}\*maven*\bin", r"{drive}\*\*maven*\bin",
                        r"{pf}\JetBrains\*\plugins\maven\lib\maven3\bin", r"{home}\.m2\wrapper\dists\*\*\*\bin",
                        r"{drive}\ProgramData\chocolatey\lib\maven\*\bin"]),
    "gradle": ("gradle.bat", [r"{pf}\*gradle*\bin", r"{pf}\*\*gradle*\bin", r"{drive}\*gradle*\bin",
                              r"{drive}\*\*gradle*\bin", r"{home}\.gradle\wrapper\dists\*\*\*\bin",
                              r"{drive}\ProgramData\chocolatey\lib\gradle\tools\*\bin"]),
}


def find_tool(name: str) -> str:
    """PATH 에 없더라도 흔한 설치 위치에서 mvn / gradle 을 찾아 본다. 못 찾으면 빈 문자열."""
    found = shutil.which(name)
    if found or os.name != "nt":
        return found or ""
    exe, patterns = _TOOL_GLOBS[name]
    for var in ("MAVEN_HOME", "M2_HOME") if name == "mvn" else ("GRADLE_HOME",):
        if os.environ.get(var) and (Path(os.environ[var]) / "bin" / exe).is_file():
            return str(Path(os.environ[var]) / "bin" / exe)
    places = {"pf": os.environ.get("ProgramFiles", r"C:\Program Files"), "home": str(Path.home()),
              "drive": os.environ.get("SystemDrive", "C:")}
    for pattern in patterns:
        hits = sorted(glob.glob(pattern.format(**places) + "\\" + exe))
        if hits:
            return hits[-1]
    return ""


PROGRAM_FILES = ["sneakernet.py", "sneakernet_gui.py", "repos.json", "README.md"]


def start_bat(step: int) -> str:
    """zip 맨 위의 Start sneakernet.bat: 동봉한 Python 이 실행되면 그것을, 아니면 PC 에 설치된 Python 을 쓴다."""
    args = f" --step {step}" if step != 1 else ""
    return "\r\n".join([
        "@echo off",
        'cd /d "%~dp0sneakernet"',
        'set "PYTHONHOME="',
        'set "PYTHONPATH="',
        'if not exist "..\\python\\pythonw.exe" goto installed',
        'set "PYTHONNOUSERSITE=1"',
        '"..\\python\\python.exe" -c "import tkinter; tkinter.Tcl()" >nul 2>&1',
        "if errorlevel 1 goto broken",
        f'start "" "..\\python\\pythonw.exe" sneakernet_gui.py{args}',
        "exit /b 0",
        ":broken",
        "echo The Python in this folder does not run on this PC. Trying the Python installed on this PC...",
        'set "PYTHONNOUSERSITE="',
        ":installed",
        f'where pythonw >nul 2>&1 && (start "" pythonw sneakernet_gui.py{args} & exit /b 0)',
        f"python sneakernet_gui.py{args}",
        "if errorlevel 1 (echo Could not start. Install Python 3, or make the zip again with Python included. & pause)",
        "",
    ])


_README = """\
sneakernet transfer package
===========================

1. Extract this zip anywhere on a PC inside the air-gapped network ({need}).
2. Double-click "Start sneakernet.bat"{manual}.
   It opens "Step 2: Upload to Nexus" in the tab of what this zip contains
   (Maven / Gradle, npm, Python, Ubuntu packages or Docker images).
3. Check that "Downloaded folder" is the "bundle" folder next to this file, fill in Nexus, press Start upload.
4. Maven / Gradle only, optional: "Step 3: Check" proves that Maven / Gradle can build using only Nexus.

  sneakernet\\    the program
{python_line}  bundle\\        the downloaded libraries, packages and Docker images
"""


def transfer_readme(with_python: bool) -> str:
    if with_python:
        return _README.format(need="64-bit Windows; Python is included", manual="",
                              python_line="  python\\        Python, used to run the program\n")
    return _README.format(need="Python 3 required",
                          manual="  (or run: python sneakernet\\sneakernet_gui.py)", python_line="")


def program_files() -> list[tuple[Path, str]]:
    """zip 에 넣을 프로그램 파일과 zip 안의 이름."""
    program = [(HERE / n, f"sneakernet/{n}") for n in PROGRAM_FILES if (HERE / n).is_file()]
    return program + [(p, "sneakernet/" + p.relative_to(HERE).as_posix()) for p in sorted((HERE / "snk").rglob("*"))
                      if p.is_file() and "__pycache__" not in p.parts and p.name != envinfo.BUILD_FILE]


def write_build_id(z: zipfile.ZipFile) -> None:
    """zip 에서 실행해도 로그에 어느 소스인지 나오게 커밋을 적어 넣는다."""
    z.writestr(f"sneakernet/snk/{envinfo.BUILD_FILE}", envinfo.build_id() + "\n")


def write_transfer_zip(bundle: Path, dest: Path, progress=lambda text: None, cancelled=lambda: False,
                       with_python: bool = False) -> int:
    """프로그램(sneakernet/)과 수집 결과(bundle/), 필요하면 Python(python/)을 zip 하나로 묶는다. 넣은 파일 수를 돌려준다."""
    program = program_files() + (pyruntime.files() if with_python else [])
    files = [(p, "bundle/" + p.relative_to(bundle).as_posix()) for p in sorted(bundle.rglob("*")) if p.is_file()]
    stored = (".jar", ".aar", ".war", ".zip", ".exe", ".tgz", ".gz", ".whl", ".deb")   # 이미 압축된 파일은 다시 압축하지 않는다
    packed = lambda name: name.endswith(stored) or "/_docker/" in name   # noqa: E731
    with zipfile.ZipFile(dest, "w", zipfile.ZIP_DEFLATED) as z:
        z.writestr("READ ME FIRST.txt", transfer_readme(with_python))
        z.writestr("Start sneakernet.bat", start_bat(2))
        write_build_id(z)
        for i, (path, name) in enumerate(program + files, 1):
            if cancelled():
                raise InterruptedError
            z.write(path, name, zipfile.ZIP_STORED if packed(name) else zipfile.ZIP_DEFLATED)
            if i % 200 == 0:
                progress(f"  {i} / {len(program) + len(files)} files\n")
    return len(program) + len(files)


class App(tk.Tk):
    def __init__(self, step: int = 1):
        super().__init__()
        self.version_text = version_text()
        self.title(f"sneakernet {self.version_text} - bring Maven / Gradle, npm, Python, Ubuntu packages and Docker images "
                   "into an air-gapped Nexus")
        self.geometry("900x920")
        self.minsize(760, 600)
        self.proc: subprocess.Popen | None = None
        self.lines: queue.Queue = queue.Queue()
        self.on_success = None
        self.first_error: str | None = None
        self.cancel = threading.Event()  # 반입용 zip 만들기 중단
        self.last_zip: Path | None = None

        # upload / verify 가 함께 쓰는 Nexus 접속 정보
        saved = load_settings()
        self.url = tk.StringVar(value=saved.get("url", "http://localhost:8081"))
        self.repo = tk.StringVar(value=saved.get("repo", "maven-hosted"))
        self.user = tk.StringVar(value=saved.get("user", "admin"))
        self.password = tk.StringVar()   # 비밀번호는 저장하지 않는다
        self.npm_repo = tk.StringVar(value=saved.get("npm_repo", "npm-hosted"))
        self.pypi_repo = tk.StringVar(value=saved.get("pypi_repo", "pypi-hosted"))
        self.docker_url = tk.StringVar(value=saved.get("docker_url", ""))
        self.apt_repo = tk.StringVar(value=saved.get("apt_repo", f"apt-{default_ubuntu_release()}"))
        self.ubuntu_release = tk.StringVar(value=saved.get("ubuntu_release", default_ubuntu_release()))
        self.apt_recommends = tk.BooleanVar()
        self.python_versions = tk.StringVar(
            value=saved.get("python_versions", f"{sys.version_info.major}.{sys.version_info.minor}"))
        self.zip_dir = tk.StringVar(value=saved.get("zip_dir", str(downloads_dir())))
        self.bundle = tk.StringVar()
        self.samples = tk.StringVar()
        self.bundle.trace_add("write", self._suggest_samples)
        self.mvn_cmd = tk.StringVar(value=find_tool("mvn"))
        self.gradle_cmd = tk.StringVar(value=find_tool("gradle"))

        # 다운로드 결과/옵션은 종류 탭끼리 함께 쓴다 (입력과 대상 플랫폼은 종류마다 따로)
        self.auto_out = self._new_out()
        self.out = tk.StringVar(value=self.auto_out)
        self.force = tk.BooleanVar()
        self.no_cross = tk.BooleanVar()
        self.no_losers = tk.BooleanVar()
        self.keep_logs = tk.BooleanVar(value=True)
        self.verbose = tk.BooleanVar()
        self.no_cache = tk.BooleanVar()
        self.maven_goals = tk.StringVar()
        # 자동으로 받아 쓸 도구 버전 (비우면 설치된 것, 없으면 기본 버전)
        self.tool_versions = {name: tk.StringVar(value=saved.get(f"{name}_version", ""))
                              for name, _ in TOOL_VERSIONS}
        self.check_exists = tk.BooleanVar()
        self.dry_run = tk.BooleanVar()
        self.saved_maven_repos = saved.get("maven_repos", "")
        self.inputs: dict[str, tk.Listbox] = {}
        self.specs: dict[str, tk.Text] = {}
        self.platforms: dict[str, dict[str, tk.BooleanVar]] = {}

        top = ttk.Frame(self)
        top.pack(fill="x", padx=12, pady=(8, 2))
        # 문제를 알려 줄 때 어느 판인지 바로 말할 수 있게 눈에 띄는 곳에 둔다 (버전 번호만으로는 구분되지 않아 커밋도)
        ttk.Label(top, text=f"Version {self.version_text}", foreground=HINT_COLOR).pack(side="right", anchor="n")
        ttk.Label(top, text="First choose what you want to bring into the air-gapped network, then follow its steps "
                            "from left to right.", wraplength=WRAP, justify="left").pack(side="left", anchor="w")
        self._tab_styles()
        kinds = ttk.Notebook(self, style="Kind.TNotebook")
        self.run_buttons: list[ttk.Button] = []
        self.kind_tabs: dict[str, tuple[ttk.Frame, ttk.Notebook]] = {}
        for kind, title, intro in KINDS:
            page = ttk.Frame(kinds, padding=(6, 6, 6, 0))
            kinds.add(page, text=f"  {title}  ")
            ttk.Label(page, text=intro, foreground=HINT_COLOR, wraplength=WRAP + 200, justify="left").pack(
                anchor="w", pady=(0, 6))
            steps = ttk.Notebook(page, style="Step.TNotebook")
            steps.pack(fill="x")
            steps.add(self._collect_tab(steps, kind).page, text="  Step 1: Download (PC with internet)  ")
            steps.add(self._upload_tab(steps, kind).page, text="  Step 2: Upload to Nexus (air-gapped)  ")
            if kind == "maven":   # verify 는 Maven / Gradle 만 한다
                steps.add(self._verify_tab(steps).page, text="  Step 3: Check (optional)  ")
            self.kind_tabs[kind] = (page, steps)

        # 로그창과 진행 줄을 먼저 아래에 놓는다. 창이 작으면 pack 은 나중에 놓은 탭 쪽을 줄이고, 탭은 스크롤된다
        # (2026-12-14, advanced options 를 펼치면 창 밖으로 나가 설정할 수 없었다). 남는 높이는 로그창이 갖는다.
        box = ttk.Frame(self)
        box.pack(side="bottom", fill="both", expand=True, padx=8, pady=8)
        bar = ttk.Frame(self)
        bar.pack(side="bottom", fill="x", padx=8)
        kinds.pack(fill="x", padx=8, pady=(2, 4))
        ttk.Label(bar, text="Progress:").pack(side="left")
        self.status = ttk.Label(bar, text="Ready. Choose a tab above, fill in a step and press its Start button.")
        self.status.pack(side="left", padx=4)
        self.stop_button = ttk.Button(bar, text="Stop", command=self.stop, state="disabled")
        self.stop_button.pack(side="right")
        ttk.Button(bar, text="Clear log", command=lambda: self._set_log("")).pack(side="right", padx=4)

        self.log = tk.Text(box, wrap="char", state="disabled", font=("Consolas", 10), height=8)
        ys = ttk.Scrollbar(box, orient="vertical", command=self.log.yview)
        self.log.configure(yscrollcommand=ys.set)
        self.log.tag_configure("bad", foreground="#b00020")
        self.log.tag_configure("warn", foreground="#9a6700")
        self.log.tag_configure("cmd", foreground="#0550ae")
        ys.pack(side="right", fill="y")
        self.log.pack(side="left", fill="both", expand=True)

        self.bundle.set(find_bundle())
        if step > 1:   # 반입용 zip 의 bat: 들어 있는 종류의 탭에서 Step 2 를 연다
            page, steps = self.kind_tabs[bundle_kind(self.bundle.get())]
            kinds.select(page)
            steps.select(min(step, len(steps.tabs())) - 1)
        self.protocol("WM_DELETE_WINDOW", self._close)
        self.after(100, self._drain)

    # ------------------------------------------------------------------ 위젯 보조

    def _tab(self, tabs, intro: str) -> ttk.Frame:
        """Step 탭의 내용 틀. 창에 다 들어가지 않으면 세로로 스크롤된다. 탭에 넣을 것은 f.page 다."""
        page = ttk.Frame(tabs)
        canvas = tk.Canvas(page, highlightthickness=0, borderwidth=0)
        bar = ttk.Scrollbar(page, orient="vertical", command=canvas.yview)
        canvas.configure(yscrollcommand=bar.set)
        canvas.pack(side="left", fill="both", expand=True)
        f = ttk.Frame(canvas, padding=8)
        item = canvas.create_window(0, 0, window=f, anchor="nw")

        def fit(_event=None) -> None:
            # 내용 높이만큼 요청한다. 창이 작아 그만큼 받지 못하면 스크롤바를 보인다
            canvas.configure(width=f.winfo_reqwidth(), height=f.winfo_reqheight(),
                             scrollregion=(0, 0, 0, f.winfo_reqheight()))
            if canvas.winfo_height() > 1 and f.winfo_reqheight() > canvas.winfo_height() + 1:
                if not bar.winfo_ismapped():
                    bar.pack(side="right", fill="y", before=canvas)
            elif bar.winfo_ismapped():
                bar.pack_forget()
                canvas.yview_moveto(0)

        def resize(event) -> None:
            canvas.itemconfigure(item, width=event.width)
            fit()

        f.bind("<Configure>", fit)
        canvas.bind("<Configure>", resize)
        page.bind("<Enter>", lambda _e: self._wheel_target(canvas, bar))
        f.page = page
        f.columnconfigure(1, weight=1)
        ttk.Label(f, text=intro, wraplength=WRAP + 200, justify="left").grid(
            row=0, column=0, columnspan=3, sticky="w", padx=6, pady=(0, 8))
        return f

    def _wheel_target(self, canvas: tk.Canvas, bar: ttk.Scrollbar) -> None:
        """마우스 휠이 마우스가 있는 Step 탭을 스크롤하게 한다 (목록과 입력란은 자기 것을 스크롤한다)."""
        def wheel(event) -> None:
            if bar.winfo_ismapped() and not isinstance(event.widget, (tk.Text, tk.Listbox)):
                canvas.yview_scroll(-1 if event.delta > 0 else 1, "units")
        self.bind_all("<MouseWheel>", wheel)

    def _label(self, parent, row: int, text: str) -> None:
        ttk.Label(parent, text=text).grid(row=row, column=0, sticky="nw", padx=6, pady=4)

    def _hint(self, parent, row: int, text: str) -> int:
        ttk.Label(parent, text=text, foreground=HINT_COLOR, wraplength=WRAP, justify="left").grid(
            row=row, column=1, columnspan=2, sticky="w", pady=(0, 6))
        return row + 1

    def _field(self, parent, row: int, label: str, var: tk.StringVar, hint: str, browse=None, show=None) -> int:
        """라벨 + 입력란 + 설명 한 묶음. 다음에 쓸 행 번호를 돌려준다."""
        self._label(parent, row, label)
        ttk.Entry(parent, textvariable=var, show=show or "").grid(row=row, column=1, sticky="ew", pady=3)
        if browse:
            ttk.Button(parent, text="Choose...", command=browse).grid(row=row, column=2, padx=6)
        return self._hint(parent, row + 1, hint)

    def _check(self, parent, text: str, var: tk.BooleanVar, hint: str | None = None) -> None:
        ttk.Checkbutton(parent, text=text, variable=var).pack(anchor="w")
        if hint:
            ttk.Label(parent, text=hint, foreground=HINT_COLOR, wraplength=WRAP - 24, justify="left").pack(
                anchor="w", padx=(22, 0), pady=(0, 4))

    def _pick_dir(self, var: tk.StringVar, title: str):
        def pick():
            d = filedialog.askdirectory(title=title, initialdir=var.get() or None)
            if d:
                var.set(str(Path(d)))
        return pick

    def _run_button(self, parent, text: str, command) -> ttk.Button:
        b = ttk.Button(parent, text=text, command=command)
        self.run_buttons.append(b)
        return b

    def _pick_tool(self, var: tk.StringVar, name: str):
        def pick():
            p = filedialog.askopenfilename(
                title=f"Find {name} in the bin folder of its installation",
                filetypes=[(name, f"{name}.cmd {name}.bat {name}"), ("All files", "*.*")])
            if p:
                var.set(str(Path(p)))
        return pick

    def _tool_fields(self, parent, row: int) -> int:
        row = self._field(parent, row, "Maven program", self.mvn_cmd,
                          "The file mvn.cmd in the bin folder of your Maven installation. Filled in when it can be "
                          "found. If it is empty and Maven is installed, press Choose... and locate it. (Step 1 "
                          "downloads Maven by itself when none is installed.)",
                          self._pick_tool(self.mvn_cmd, "mvn"))
        return self._field(parent, row, "Gradle program", self.gradle_cmd,
                           "The file gradle.bat in the bin folder of your Gradle installation. Same as above.",
                           self._pick_tool(self.gradle_cmd, "gradle"))

    def _version_fields(self, parent, names: list[str]) -> None:
        box = ttk.Frame(parent)
        box.pack(fill="x", pady=(4, 0))
        labels = dict(TOOL_VERSIONS)
        for name in names:
            ttk.Label(box, text=f"{labels[name]} version").pack(side="left")
            ttk.Entry(box, textvariable=self.tool_versions[name], width=10).pack(side="left", padx=(4, 12))
        defaults = ", ".join(f"{labels[n]} {default_tool_version(n)}" for n in names)
        what = ("Node.js is needed only for single packages or a package.json without a lock file. "
                if names == ["node"] else "")
        ttk.Label(parent, foreground=HINT_COLOR, wraplength=WRAP - 24, justify="left",
                  text=f"{what}Normally leave empty: the tools installed on this PC are used, and a missing one is "
                       f"downloaded automatically the first time ({defaults}; Windows only, no installation). Type a "
                       "version to download and use exactly that one instead, for example the Maven version used by "
                       "the builds inside the air-gapped network.").pack(anchor="w")

    def _tool_args(self, versions: dict[str, str] | None = None) -> list[str]:
        """mvn / gradle 실행 파일 인자. 버전을 지정한 도구는 경로를 넘기지 않는다 (경로가 버전보다 우선하므로)."""
        versions = versions or {}
        args = []
        for name, flag, var in (("maven", "--mvn-cmd", self.mvn_cmd), ("gradle", "--gradle-cmd", self.gradle_cmd)):
            if var.get().strip() and not versions.get(name):
                args += [flag, var.get().strip()]
        return args

    def _repo_field(self, parent, row: int, kind: str) -> int:
        """종류에 맞는 Nexus 저장소 입력란 하나."""
        if kind == "maven":
            return self._field(parent, row, "Maven repository", self.repo,
                               "Name of a repository of type \"maven2 (hosted)\" that already exists in Nexus.")
        if kind == "npm":
            return self._field(parent, row, "npm repository", self.npm_repo,
                               "Name of a repository of type \"npm (hosted)\" that already exists in Nexus.")
        if kind == "pypi":
            return self._field(parent, row, "PyPI repository", self.pypi_repo,
                               "Name of a repository of type \"pypi (hosted)\" that already exists in Nexus.")
        if kind == "apt":
            return self._field(parent, row, "APT repository", self.apt_repo,
                               "Name of a repository of type \"apt (hosted)\" that already exists in Nexus. Its "
                               "Distribution must be the Ubuntu release chosen in Step 1 (for example jammy); "
                               "each Ubuntu release needs its own repository, so a name like apt-jammy helps.")
        return self._field(parent, row, "Docker registry address", self.docker_url,
                           "This is not the Nexus address above: it is the address of the HTTP connector of a "
                           "\"docker (hosted)\" repository, for example http://nexus.mycompany.local:8082")

    def _nexus_fields(self, parent, row: int, kind: str) -> int:
        row = self._field(parent, row, "Nexus address", self.url,
                          "Web address of your Nexus 3 server, for example http://nexus.mycompany.local:8081")
        row = self._field(parent, row, "User name", self.user,
                          "Nexus account that may use the repository below. Leave empty if no login is needed.")
        row = self._field(parent, row, "Password", self.password,
                          "Never saved; type it each time. The other fields are remembered on this PC.", show="*")
        return self._repo_field(parent, row, kind)

    def _sources(self, parent, row: int, kind: str, text_label: str, text_hint: str, files_label: str | None = None,
                 files_hint: str = "", filetypes=None) -> int:
        """(파일 목록) + 한 줄에 하나씩 적는 입력란. 다음 행 번호를 돌려준다."""
        if files_label:
            self._label(parent, row, files_label)
            box = tk.Listbox(parent, height=3, selectmode="extended")
            box.grid(row=row, column=1, sticky="ew", pady=3)
            side = ttk.Frame(parent)
            side.grid(row=row, column=2, sticky="n", padx=6, pady=3)
            ttk.Button(side, text="Add file...", command=lambda: self._add_inputs(box, files_label, filetypes)).pack(fill="x")
            ttk.Button(side, text="Remove", command=lambda: self._remove_inputs(box)).pack(fill="x", pady=2)
            self.inputs[kind] = box
            row = self._hint(parent, row + 1, files_hint)
        self._label(parent, row, text_label)
        text = tk.Text(parent, height=5 if kind == "docker" else 3, font=("Consolas", 10))
        text.grid(row=row, column=1, sticky="ew", pady=3)
        self.specs[kind] = text
        return self._hint(parent, row + 1, text_hint)

    def _repo_urls(self, parent, row: int) -> int:
        """기본 저장소 말고 더 찾아볼 Maven 저장소 (한 줄에 하나). 다음 행 번호를 돌려준다."""
        self._label(parent, row, "Extra repositories\n(optional)")
        self.maven_repos = tk.Text(parent, height=2, font=("Consolas", 10))
        self.maven_repos.grid(row=row, column=1, sticky="ew", pady=3)
        self.maven_repos.insert("1.0", self.saved_maven_repos)
        return self._hint(parent, row + 1,
                          "Only for libraries that are not in Maven Central, Google, the Gradle Plugin Portal or Red Hat "
                          "(these are always searched). One Maven repository address per line, without login, for "
                          "example  https://packages.confluent.io/maven/  . Remembered on this PC.")

    def _advanced(self, parent, row: int, button_parent) -> ttk.LabelFrame:
        """'Show advanced options' 단추와 그 단추로 여닫는 틀. 틀은 row 행에 놓인다."""
        frame = ttk.LabelFrame(parent, text="Advanced options (the defaults are fine for most cases)", padding=6)

        def toggle() -> None:
            if frame.winfo_ismapped():
                frame.grid_remove()
                button.configure(text="Show advanced options")
            else:
                frame.grid(row=row, column=1, columnspan=2, sticky="ew", pady=4)
                button.configure(text="Hide advanced options")
        button = ttk.Button(button_parent, text="Show advanced options", command=toggle)
        button.pack(anchor="w", pady=(4, 2))
        return frame

    def _tab_styles(self) -> None:
        """고른 탭이 잘 보이도록 칠한다. Windows 기본 테마의 탭은 바탕색을 바꿀 수 없어 'default' 테마의 탭 모양을 빌려 쓴다.
        종류 탭(Kind)은 파랑, 그 안의 Step 탭은 초록."""
        style = ttk.Style(self)
        if "plain.tab" not in style.element_names():
            style.element_create("plain.tab", "from", "default")
        layout = [("plain.tab", {"sticky": "nswe", "children": [
            ("Notebook.padding", {"side": "top", "sticky": "nswe", "children": [
                ("Notebook.label", {"side": "top", "sticky": ""})]})]})]
        base = tkfont.nametofont("TkDefaultFont").actual()
        normal = (base["family"], abs(base["size"]) or 9)
        bold = (*normal, "bold")
        for name, color, hover in (("Kind", "#0a58ca", "#cfe0fa"), ("Step", "#1a7f37", "#d3f0dc")):
            style.layout(f"{name}.TNotebook.Tab", layout)
            style.configure(f"{name}.TNotebook.Tab", padding=(12, 5), background="#e4e4e4", foreground="#555555",
                            font=normal, borderwidth=1)
            style.map(f"{name}.TNotebook.Tab",
                      background=[("selected", color), ("active", hover)],
                      foreground=[("selected", "white"), ("active", "black")],
                      font=[("selected", bold)])

    def _collect_tab(self, tabs, kind: str) -> ttk.Frame:
        what = {"maven": "libraries", "npm": "packages", "pypi": "packages", "apt": "packages", "docker": "images"}[kind]
        f = self._tab(tabs, f"Do this on a PC that has internet access. It downloads the {what} you list here"
                            + ("" if kind == "docker" else f", including the {what} they need,")
                            + " into a new folder. Afterwards, carry the result to the air-gapped network and continue "
                              "with Step 2.")
        if kind == "maven":
            row = self._sources(
                f, 1, kind, "Single libraries\n(optional)",
                "Instead of (or in addition to) a build file, type libraries here, one per line, "
                "as group:artifact:version.  Example:  org.springframework:spring-core:6.1.14   "
                "A file with a classifier can be pasted as Maven prints it (group:artifact:type:classifier:version).",
                "Project build files",
                "The file that lists your project's libraries: pom.xml (Maven) or build.gradle / build.gradle.kts "
                "(Gradle). You can add several, and the file name can be anything (for example pom23.xml and pom26.xml).",
                [("Build files", "*.xml *.pom *.gradle *.gradle.kts"), ("All files", "*.*")])
            row = self._repo_urls(f, row)
            systems = ("Operating systems the libraries will be used on. Some libraries ship a separate file per "
                       "system (for example netty, JavaFX); only the ticked ones are downloaded.")
        elif kind == "npm":
            row = self._sources(
                f, 1, kind, "Single packages\n(optional)",
                "Instead of (or in addition to) a file, type npm packages here, one per line, as name@version.  "
                "Example:  express@4.19.2   or   @types/node@20.14.0",
                "package.json files",
                "Your project's package.json or package-lock.json. A package-lock.json is best: exactly the versions "
                "in it are downloaded. With only a package.json, npm works out the versions (Node.js is downloaded automatically if it is not installed).",
                [("npm files", "*.json"), ("All files", "*.*")])
            systems = ("Operating systems the packages will be used on. Packages made for one system only "
                       "(for example esbuild's binaries) are downloaded only for the ticked ones.")
        elif kind == "pypi":
            row = self._sources(
                f, 1, kind, "Single packages\n(optional)",
                "Instead of (or in addition to) a file, type Python packages here, one per line, as name==version.  "
                "Example:  requests==2.32.3",
                "requirements files",
                "Your project's requirements.txt (any name ending in .txt). The packages that those packages need are "
                "downloaded too.",
                [("Requirements files", "*.txt"), ("All files", "*.*")])
            row = self._field(f, row, "Python versions", self.python_versions,
                              "The Python version used where the packages will be installed, for example 3.11. "
                              "Several: 3.11,3.12. Files are downloaded for exactly these versions and systems.")
            systems = "Operating systems the packages will be installed on. Files are downloaded for each ticked one."
        elif kind == "apt":
            row = self._sources(
                f, 1, kind, "Packages",
                "Ubuntu packages, one per line, as you would type them after  apt install .  Examples:  zip   unzip   "
                "zip=3.0-12ubuntu0.1\nEverything they need is downloaded too, including basic packages such as libc6 "
                "(apt simply skips the ones already installed). Neither Ubuntu nor apt is needed on this PC.")
            row = self._field(f, row, "Ubuntu version", self.ubuntu_release,
                              "The Ubuntu release where the packages will be installed: a code name such as jammy, or "
                              "a number such as 22.04 (22.04.4 works too). Run  lsb_release -cs  there to see it.")
            systems = "Processor of the Ubuntu PCs. linux-x86_64 is the usual one (amd64)."
        else:
            row = self._sources(
                f, 1, kind, "Images",
                "Docker images, one per line, as name:tag.  Examples:  nginx:1.27   bitnami/redis:7.2   "
                "ghcr.io/org/app:1.0\nDocker does not need to be installed. Each image is saved as a .tar file in the "
                "_docker folder that can be loaded directly with  docker load -i <file>.tar  . In Nexus the image "
                "keeps its name without the original registry address, for example nginx:1.27 or org/app:1.0.")
            systems = "Linux image variants to download. One .tar file is saved per image and ticked system."

        self._label(f, row, "Target systems")
        names, defaults = load_platforms(kind)
        self.platforms[kind] = {n: tk.BooleanVar(value=n in defaults) for n in names}
        pf = ttk.Frame(f)
        pf.grid(row=row, column=1, columnspan=2, sticky="w")
        for n, v in self.platforms[kind].items():
            ttk.Checkbutton(pf, text=n, variable=v).pack(side="left", padx=(0, 10))
        row = self._hint(f, row + 1, systems)

        of = ttk.Frame(f)
        of.grid(row=row, column=1, columnspan=2, sticky="w")
        self._check(of, "Empty the folder first if it already contains files", self.force)
        if kind == "apt":
            self._check(of, "Also download recommended packages", self.apt_recommends,
                        "Like a plain  apt install , which also installs the packages a package recommends. Without "
                        "this only the required ones are downloaded, as with  apt install --no-install-recommends .")
        adv = self._advanced(f, row + 1, of)
        if kind == "maven":
            self._check(adv, "Faster but less complete: resolve with one build tool only", self.no_cross,
                        "Normally libraries are resolved with both Maven and Gradle, because the two tools can pick "
                        "different versions. Tick this only if a single tool will ever use the Nexus repository.")
            self._check(adv, "Do not download older versions that lost a version conflict", self.no_losers,
                        "Build tools still read the description file of a version they end up not using. "
                        "Skipping them saves little space and can break builds.")
            self._check(adv, "Keep the Maven / Gradle logs", self.keep_logs,
                        "Saved next to the download folder as <folder>-work. Useful when something fails.")
        else:
            self._check(adv, "Keep the work files and logs", self.keep_logs,
                        "Saved next to the download folder as <folder>-work. Useful when something fails.")
        self._check(adv, "Show more detail in the progress log", self.verbose)
        if kind != "pypi":   # pip 은 자기 캐시를 쓴다
            self._check(adv, "Download everything again (do not reuse earlier downloads)", self.no_cache,
                        "Files downloaded before are kept on this PC (%LOCALAPPDATA%\\sneakernet\\cache) and reused, "
                        "so libraries needed again are not downloaded again. Tick this only if you suspect a damaged "
                        "file. To free the space, delete that folder.")
        if kind in ("maven", "npm"):
            self._version_fields(adv, ["jdk", "maven", "gradle"] if kind == "maven" else ["node"])
        if kind == "maven":
            mg = ttk.Frame(adv)
            mg.pack(fill="x", pady=(4, 0))
            ttk.Label(mg, text="Extra Maven goals").pack(side="left")
            ttk.Entry(mg, textvariable=self.maven_goals, width=40).pack(side="left", padx=6)
            ttk.Label(adv, foreground=HINT_COLOR, wraplength=WRAP - 24, justify="left",
                      text="Only for Maven projects whose offline build later fails because test libraries are "
                           "missing: type  verify  to run a real build here and capture them.").pack(anchor="w")
        df = ttk.Frame(adv)
        df.pack(fill="x", pady=(8, 0))
        ttk.Label(df, text="Download folder").pack(side="left")
        ttk.Entry(df, textvariable=self.out).pack(side="left", fill="x", expand=True, padx=6)
        ttk.Button(df, text="Choose...", command=self._pick_dir(self.out, "Folder to download into")).pack(side="left")
        ttk.Label(adv, foreground=HINT_COLOR, wraplength=WRAP - 24, justify="left",
                  text="Where the downloads are saved. A new folder in Downloads is used for every download "
                       "unless you change this.").pack(anchor="w")

        bf = ttk.Frame(f)
        bf.grid(row=row + 2, column=1, columnspan=2, sticky="w", pady=(8, 2))
        self._run_button(bf, "Start download", lambda: self.run_collect(kind)).pack(side="left")
        self._run_button(bf, "Create transfer zip...", self.zip_download).pack(side="left", padx=(6, 0))
        ttk.Button(bf, text="Open result folder", command=self._open_result).pack(side="left", padx=6)
        ttk.Button(bf, text="Open summary report", command=self._open_report).pack(side="left")
        if kind == "docker":
            hint = ("\"Start download\" saves the .tar files in the _docker folder of a new folder inside your Downloads "
                    "folder, and opens it. To use the images with docker, just carry the .tar files and run  "
                    "docker load -i <file>.tar  there. To upload them to Nexus instead, press \"Create transfer zip...\": "
                    "it asks where to save one zip file (for example on a USB drive) with this program and the images.")
        else:
            hint = ("1) \"Start download\" saves everything above in a new folder inside your Downloads folder, and "
                    "opens it.  2) \"Create transfer zip...\" then asks where to save one zip file (for example on a "
                    "USB drive) that contains this program and the downloads. Carry that file.")
        self._hint(f, row + 3, hint)
        return f

    def _upload_tab(self, tabs, kind: str) -> ttk.Frame:
        what = {"maven": "libraries, so that Maven and Gradle", "npm": "packages, so that npm",
                "pypi": "packages, so that pip", "apt": "packages, so that apt", "docker": "images, so that docker"}[kind]
        f = self._tab(tabs, "Do this inside the air-gapped network, after copying the folder from Step 1. "
                            f"It uploads the {what} can download them from Nexus. Only Python is needed on this PC.")
        row = self._field(f, 1, "Downloaded folder", self.bundle,
                          "The folder that Step 1 created (it contains _report.txt). Filled in automatically when "
                          "a \"bundle\" folder is found next to this program.",
                          self._pick_dir(self.bundle, "Folder created by Step 1"))
        row = self._nexus_fields(f, row, kind)
        of = ttk.Frame(f)
        of.grid(row=row, column=1, columnspan=2, sticky="w")
        if kind == "maven":   # --check-exists 는 Maven 파일에만 쓰인다
            self._check(of, "Skip files that are already in Nexus", self.check_exists,
                        "Asks Nexus about each file first. Slower to start, but avoids uploading the same file twice.")
        where = "the registry address and the login" if kind == "docker" else "the login and the repository"
        self._check(of, "Trial run: check only, upload nothing", self.dry_run,
                    f"Counts the files, connects to the server and checks {where}. Whether this account is allowed "
                    "to upload is only known when you really upload.")
        self._run_button(f, "Start upload", lambda: self.run_upload(kind)).grid(
            row=row + 1, column=1, sticky="w", pady=(8, 2))
        return f

    def _verify_tab(self, tabs) -> ttk.Frame:
        f = self._tab(tabs, "Optional. Do this inside the air-gapped network after Step 2. It proves the upload is "
                            "complete by resolving the original project with Maven and Gradle, using only your Nexus "
                            "server and an empty cache. Requires a JDK plus mvn and/or gradle on this PC.")
        row = self._field(f, 1, "Sample projects folder", self.samples,
                          "The _samples folder inside the downloaded folder. Filled in automatically when you choose "
                          "the folder in Step 2.", self._pick_dir(self.samples, "The _samples folder"))
        row = self._nexus_fields(f, row, "maven")
        row = self._tool_fields(f, row)
        self.use_maven = tk.BooleanVar(value=True)
        self.use_gradle = tk.BooleanVar(value=True)
        self.offline_build = tk.BooleanVar()
        self._label(f, row, "Check with")
        of = ttk.Frame(f)
        of.grid(row=row, column=1, columnspan=2, sticky="w")
        tf = ttk.Frame(of)
        tf.pack(anchor="w")
        ttk.Checkbutton(tf, text="Maven", variable=self.use_maven).pack(side="left", padx=(0, 10))
        ttk.Checkbutton(tf, text="Gradle", variable=self.use_gradle).pack(side="left")
        ttk.Label(of, text="Untick a tool that is not installed on this PC.", foreground=HINT_COLOR).pack(
            anchor="w", pady=(0, 4))
        self._check(of, "Also run a complete offline Maven build (slower, more thorough)", self.offline_build)
        self._run_button(f, "Start check", self.run_verify).grid(row=row + 1, column=1, sticky="w", pady=(8, 2))
        return f

    # ------------------------------------------------------------------ 동작

    def _suggest_samples(self, *_):
        samples = Path(self.bundle.get().strip() or ".") / "_samples"
        if self.bundle.get().strip() and samples.is_dir():
            self.samples.set(str(samples))

    def _add_inputs(self, box: tk.Listbox, label: str, filetypes) -> None:
        for p in filedialog.askopenfilenames(title=f"Choose {label}", filetypes=filetypes):
            box.insert("end", str(Path(p)))

    def _remove_inputs(self, box: tk.Listbox) -> None:
        for i in reversed(box.curselection()):
            box.delete(i)

    def _open_report(self) -> None:
        report = Path(self.out.get()) / "_report.txt" if self.out.get() else None
        if not report or not report.is_file():
            messagebox.showinfo("sneakernet", "There is no report yet. It is created when a download finishes.")
        elif os.name == "nt":
            os.startfile(report)  # noqa: S606
        else:
            self._set_log(report.read_text(encoding="utf-8", errors="replace"))

    def run_collect(self, kind: str) -> None:
        lines = lambda text: [c.strip() for c in text.get("1.0", "end").splitlines() if c.strip()]   # noqa: E731
        inputs = list(self.inputs[kind].get(0, "end")) if kind in self.inputs else []
        specs = lines(self.specs[kind])
        out = self.out.get().strip()
        platforms = [n for n, v in self.platforms[kind].items() if v.get()]
        if not (inputs or specs):
            return self._need("Nothing to download yet.\n\n" + ("Type at least one image in the box." if kind == "docker" else
                              "Type at least one package in the box." if kind == "apt"
                              else "Add a file with \"Add file...\" or type a line in the box."))
        bad = [c for c in specs if not _is_coordinate(c)] if kind == "maven" else []
        if bad:
            return self._need("This line is not in the form group:artifact:version "
                              "(or group:artifact:type:classifier:version):\n\n" + bad[0] +
                              "\n\nExamples:\norg.springframework:spring-core:6.1.14\n"
                              "io.netty:netty-resolver-dns-native-macos:jar:osx-x86_64:4.1.141.Final")
        repos = lines(self.maven_repos) if kind == "maven" else []
        for url in repos:
            try:
                parse_repo_url(url)
            except BundlerError:
                return self._need("This line in \"Extra repositories\" is not a repository address:\n\n" + url +
                                  "\n\nIt must start with http:// or https:// and cannot contain a user name or "
                                  "password.\n\nExample:\nhttps://packages.confluent.io/maven/")
        if out == self.auto_out and Path(out).exists():   # 자동으로 정한 폴더는 매번 새로 만든다
            out = self.auto_out = self._new_out()
            self.out.set(out)
        if not out:
            return self._need("Choose the download folder (under \"Show advanced options\").")
        if not platforms:
            return self._need("Tick at least one target system.")
        args = ["-v"] if self.verbose.get() else []
        args += ["collect", "--out", out, "--platforms", ",".join(platforms)]
        for p in inputs:
            args += ["--input", p]
        flag = {"maven": "--coordinate", "npm": "--npm", "pypi": "--pypi", "apt": "--apt", "docker": "--image"}[kind]
        for value in specs:
            args += [flag, value]
        if kind == "pypi" and self.python_versions.get().strip():
            args += ["--python-versions", self.python_versions.get().replace(" ", "")]
            self._save_settings()
        if kind == "apt":
            if self.ubuntu_release.get().strip():
                args += ["--ubuntu-release", self.ubuntu_release.get().strip()]
            if self.apt_recommends.get():
                args.append("--apt-recommends")
            self._save_settings()
        for url in repos:
            args += ["--maven-repo", url]
        if kind == "maven" and self.maven_goals.get().strip():
            args += ["--maven-goals", self.maven_goals.get().strip()]
        if self.keep_logs.get():
            # 로그는 결과 디렉토리 옆에 둔다 (결과 디렉토리 안에 두면 업로드 대상이 된다).
            args += ["--work-dir", out.rstrip("\\/") + "-work"]
        options = [("--force", self.force), ("--no-cache", self.no_cache)]
        if kind == "maven":
            options += [("--no-cross", self.no_cross), ("--no-losers", self.no_losers)]
        args += [flag for flag, var in options if var.get()]
        names = {"maven": ["jdk", "maven", "gradle"], "npm": ["node"]}.get(kind, [])
        versions = {n: self.tool_versions[n].get().strip() for n in names if self.tool_versions[n].get().strip()}
        for name, version in versions.items():
            args += [f"--{name}-version", version]
        if names:
            self._save_settings()
        if kind == "maven":
            args += self._tool_args(versions)
        if kind == "docker":   # Docker 이미지는 zip 없이 tar 를 그대로 가져가면 된다
            folder = Path(out) / "_docker"
            text = (f"Download finished: {folder}  Carry the .tar files and run  docker load -i <file>.tar  "
                    "(or press \"Create transfer zip...\" to upload them to Nexus).")
        else:
            folder = Path(out)
            text = f"Download finished: {out}  Next: press \"Create transfer zip...\"."

        def done() -> None:
            self.bundle.set(out)
            self._open_folder(folder)

        self._start(args, done, text, partial_ok=True)

    def _open_folder(self, folder: Path) -> None:
        if os.name == "nt" and folder.is_dir():
            os.startfile(folder)  # noqa: S606
        else:
            self._append(f"Result: {folder}\n")

    @staticmethod
    def _new_out() -> str:
        return str(downloads_dir() / time.strftime("sneakernet-%Y-%m-%d_%H%M%S"))

    def _open_result(self) -> None:
        out = self.out.get().strip()
        places = [self.last_zip] + ([Path(out), Path(out).parent] if out else [])
        target = next((p for p in places if p and p.exists()), None)
        if target is None:
            messagebox.showinfo("sneakernet", "Nothing has been downloaded yet.")
        elif os.name == "nt":   # 탐색기에서 zip(없으면 폴더)을 선택한 채로 연다
            subprocess.Popen(["explorer", "/select,", str(target)])
        else:
            self._append(f"Result: {target}\n")

    def zip_download(self) -> None:
        """끝난 다운로드를 반입용 zip 으로 묶는다. 이번 실행에서 받은 것이 없으면 이전 다운로드 폴더를 고르게 한다."""
        folder = self.out.get().strip()
        if not folder or not (Path(folder) / "_report.txt").is_file():
            folder = filedialog.askdirectory(
                title="Choose the folder of a finished download (sneakernet-...)", initialdir=str(downloads_dir()))
            if not folder:
                return
            if not (Path(folder) / "_report.txt").is_file():
                return self._need("That folder is not a finished download (it has no _report.txt).\n\n"
                                  "Choose a folder named sneakernet-<date>_<time>, not the one ending in -work.")
            self.auto_out = str(Path(folder))   # 다음 Start download 는 다시 새 폴더에 받는다
            self.out.set(self.auto_out)
        bundle = Path(self.out.get().strip())
        with_python = self._ask_python()
        if with_python is None:
            return
        start = self.zip_dir.get().strip()
        dest = filedialog.asksaveasfilename(
            title="Save the transfer zip as (for example on your USB drive)",
            initialdir=start if start and Path(start).is_dir() else str(downloads_dir()),
            initialfile=bundle.name + "-transfer.zip", defaultextension=".zip", filetypes=[("Zip file", "*.zip")])
        if not dest:
            return
        dest = Path(dest)
        if bundle.resolve() in dest.resolve().parents:
            return self._need("Save the zip file outside the download folder, otherwise it would be uploaded to Nexus too.")
        self.zip_dir.set(str(dest.parent))   # 다음에는 같은 곳에서 시작한다
        self._save_settings()
        self.make_package(bundle, dest, with_python)

    def _ask_python(self) -> bool | None:
        """반입 zip 에 Python 을 넣을지 묻는다. 취소하면 None."""
        reason = pyruntime.problem()
        if reason:
            self._append(f"WARNING Python is not included in the zip: {reason}. "
                         "The air-gapped PC needs Python 3 installed.\n")
            return False
        return messagebox.askyesnocancel(
            "Include Python in the zip?",
            "Include Python in the zip?\n\n"
            "Yes: choose this if the air-gapped PC may not have Python. The zip gets about 20 MB bigger. "
            "The included Python runs on 64-bit Windows only.\n\n"
            "No: only if you know that Python 3 is installed on that PC.", default="yes")

    def make_package(self, bundle: Path, dest: Path, with_python: bool = False) -> None:
        self.last_zip = dest
        self.cancel.clear()
        self.on_success = self._open_result   # 만든 zip 을 탐색기에서 보여 준다
        self.success_text = f"Finished. Carry this file to the air-gapped network: {dest}"
        self._append(f"$ creating {dest}\n")
        self._busy(True)

        def work():
            try:
                count = write_transfer_zip(bundle, dest, self.lines.put, self.cancel.is_set, with_python)
                self.lines.put(f"  {count} files, {dest.stat().st_size / 1048576:.1f} MiB\n")
                self.lines.put(0)
            except (OSError, InterruptedError) as e:
                dest.unlink(missing_ok=True)
                self.lines.put("ERROR " + ("stopped" if isinstance(e, InterruptedError) else str(e)) + "\n")
                self.lines.put(1)
        threading.Thread(target=work, daemon=True).start()

    def _save_settings(self) -> None:
        save_settings({"url": self.url.get().strip(), "repo": self.repo.get().strip(), "user": self.user.get().strip(),
                       "npm_repo": self.npm_repo.get().strip(), "pypi_repo": self.pypi_repo.get().strip(),
                       "docker_url": self.docker_url.get().strip(), "apt_repo": self.apt_repo.get().strip(),
                       "ubuntu_release": self.ubuntu_release.get().strip(), "python_versions": self.python_versions.get().strip(),
                       "zip_dir": self.zip_dir.get().strip(),
                       "maven_repos": self.maven_repos.get("1.0", "end").strip(),
                       **{f"{name}_version": var.get().strip() for name, var in self.tool_versions.items()}})

    def _nexus_args(self, kind: str) -> list[str] | None:
        flag, var, label = {"maven": ("--repo", self.repo, "Maven repository"),
                            "npm": ("--npm-repo", self.npm_repo, "npm repository"),
                            "pypi": ("--pypi-repo", self.pypi_repo, "PyPI repository"),
                            "apt": ("--apt-repo", self.apt_repo, "APT repository"),
                            "docker": ("--docker-url", self.docker_url, "Docker registry address")}[kind]
        if not self.url.get().strip():
            self._need("Fill in the Nexus address.")
            return None
        if not var.get().strip():
            self._need(f"Fill in the {label}.")
            return None
        self._save_settings()
        args = ["--url", self.url.get().strip(), flag, var.get().strip()]
        if self.user.get().strip():
            if not self.password.get():
                self._need("Type the password for the Nexus user, or clear the user name if no login is needed.")
                return None
            args += ["--user", self.user.get().strip()]
        return args

    def run_upload(self, kind: str) -> None:
        bundle = self.bundle.get().strip()
        if not bundle:
            return self._need("Choose the folder that Step 1 created (\"Downloaded folder\").")
        nexus = self._nexus_args(kind)
        if nexus is None:
            return
        report = Path(bundle.rstrip("\\/") + f"-upload-{kind}-report.json")
        args = ["upload", "--dir", bundle, "--kinds", kind, "--report", str(report)] + nexus
        if kind == "maven" and self.check_exists.get():
            args.append("--check-exists")
        if self.dry_run.get():
            args.append("--dry-run")
        if self.dry_run.get():
            text = "Trial run passed. Nothing was uploaded. Untick \"Trial run\" and press Start upload to upload."
        else:
            text = f"Upload finished. Details are in {report}."
            text += " You can now run Step 3 to check it." if kind == "maven" else ""
        self._start(args, None, text)

    def run_verify(self) -> None:
        samples = self.samples.get().strip()
        tools = [n for n, v in (("maven", self.use_maven), ("gradle", self.use_gradle)) if v.get()]
        if not samples:
            return self._need("Choose the _samples folder (it is inside the folder that Step 1 created).")
        if not tools:
            return self._need("Tick Maven, Gradle, or both.")
        nexus = self._nexus_args("maven")
        if nexus is None:
            return
        args = ["verify", "--samples", samples, "--tools", ",".join(tools)] + nexus + self._tool_args()
        if self.offline_build.get():
            args.append("--offline-build")
        self._start(args, None, "Check passed: builds can get everything they need from Nexus.")

    def _need(self, message: str) -> None:
        messagebox.showwarning("sneakernet", message)

    def _start(self, args: list[str], on_success=None, success_text: str = "Finished.", partial_ok: bool = False) -> None:
        """partial_ok: 종료 코드 2(일부만 실패, 나머지는 받음)도 끝난 것으로 보고 on_success 를 부른다 (collect)."""
        if self.proc:
            return
        env = dict(os.environ, PYTHONIOENCODING="utf-8", PYTHONUNBUFFERED="1")
        if self.password.get():
            env["NEXUS_PASSWORD"] = self.password.get()   # 명령줄에 비밀번호가 남지 않게 환경 변수로 넘긴다
        shown = args if len(args) <= 60 else args[:40] + [f"... ({len(args) - 40} more arguments)"]
        self._append("$ sneakernet " + " ".join(shown) + "\n")
        flags = subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0
        cmd, args_file = cli_command(args)
        try:
            self.proc = subprocess.Popen(cmd, cwd=HERE, env=env,
                                         stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                         encoding="utf-8", errors="replace", creationflags=flags)
        except OSError as e:   # 창 없는 GUI 라 여기서 알리지 않으면 아무 반응이 없는 것처럼 보인다
            if args_file:
                args_file.unlink(missing_ok=True)
            self._append(f"ERROR Could not start the program: {e}\n")
            self.status.configure(text="Failed to start. See the red line in the log below.")
            return
        self.on_success = on_success
        self.success_text = success_text
        self.partial_ok = partial_ok
        self._busy(True)
        threading.Thread(target=self._pump, args=(self.proc, args_file), daemon=True).start()

    def _pump(self, proc: subprocess.Popen, args_file: Path | None = None) -> None:
        for line in proc.stdout:
            self.lines.put(line)
        rc = proc.wait()
        if args_file:
            args_file.unlink(missing_ok=True)
        self.lines.put(rc)

    def _drain(self) -> None:
        try:
            while True:
                item = self.lines.get_nowait()
                if isinstance(item, int):
                    self._finished(item)
                else:
                    self._append(item)
        except queue.Empty:
            pass
        self.after(100, self._drain)

    def _finished(self, rc: int) -> None:
        self.proc = None
        self._busy(False)
        if rc == 0:
            self.status.configure(text=self.success_text)
            self._append(f"== {self.success_text} ==\n\n")
            if self.on_success:
                self.on_success()
        elif rc == 2 and self.partial_ok:
            self.status.configure(text="Finished, but some items could not be downloaded. See the red lines in the log.")
            self._append("== Finished with some failures (red lines above). Everything else was downloaded. ==\n\n")
            if self.on_success:
                self.on_success()
        else:
            self.status.configure(text="Failed. See the red lines in the log below."
                                  + (f"  ({self.first_error})" if self.first_error else ""))
            self._append(f"== Failed (exit code {rc}) ==\n\n")

    def stop(self) -> None:
        self.cancel.set()
        if not self.proc:
            return
        if os.name == "nt":   # mvn / gradle 자식 프로세스까지 함께 끝낸다
            subprocess.run(["taskkill", "/PID", str(self.proc.pid), "/T", "/F"], capture_output=True,
                           creationflags=subprocess.CREATE_NO_WINDOW)
        else:
            self.proc.terminate()

    def _busy(self, busy: bool) -> None:
        for b in self.run_buttons:
            b.configure(state="disabled" if busy else "normal")
        self.stop_button.configure(state="normal" if busy else "disabled")
        if busy:
            self.first_error = None
            self.status.configure(text="Running... this can take several minutes.")

    def _append(self, text: str) -> None:
        tag = ()
        if text.startswith("$ "):
            tag = ("cmd",)
        elif text.startswith(("오류", "ERROR", "[문제]", "== Failed")) or "[실패]" in text:
            tag = ("bad",)
            if self.first_error is None and text.startswith("오류"):
                self.first_error = text.strip()   # 실패했을 때 상태 줄에도 보여 준다
        elif text.startswith(("WARNING", "[경고]")):
            tag = ("warn",)
        self.log.configure(state="normal")
        self.log.insert("end", text, tag)
        self.log.see("end")
        self.log.configure(state="disabled")

    def _set_log(self, text: str) -> None:
        self.log.configure(state="normal")
        self.log.delete("1.0", "end")
        self.log.insert("end", text)
        self.log.configure(state="disabled")

    def _close(self) -> None:
        if self.proc and not messagebox.askyesno("sneakernet", "A task is still running. Stop it and close?"):
            return
        self.stop()
        self._save_settings()
        self.destroy()


if __name__ == "__main__":
    # 반입용 zip 의 bat 은 "--step 2" 로 실행해 업로드 탭부터 연다.
    args = sys.argv[1:]
    App(int(args[1]) if len(args) == 2 and args[0] == "--step" and args[1].isdigit() else 1).mainloop()
