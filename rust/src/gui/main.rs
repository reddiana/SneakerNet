//! sneakernet.exe. 인자가 있으면 명령줄 프로그램(lib.rs)으로, 없으면 화면으로 동작한다 (ADR 0002).
//!
//! 화면은 Win32 표준 컨트롤이다. 일은 자기 자신을 인자와 함께 하위 프로세스로 띄워 시키고 출력을 그대로 보여 준다.
//! 화면의 글만 읽고 쓸 수 있도록 각 탭과 입력란에 설명을 붙인다.
// 콘솔용으로 만들면 더블클릭할 때 검은 창이 함께 뜬다
#![windows_subsystem = "windows"]

mod files;
mod page;
mod win;

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Stdio};
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};

use serde_json::{Map, Value};
use sneakernet::common::{Config, parse_coordinate, parse_repo_url};
use sneakernet::{proc, zip};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, LoadLibraryW};
use windows_sys::Win32::System::SystemServices::{SS_NOPREFIX, SS_RIGHT};
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use page::Page;
use win::*;

const HINT_COLOR: u32 = 0x5f6368;
const BAD: u32 = 0xb00020;
const WARN: u32 = 0x9a6700;
const COMMAND: u32 = 0x0550ae;
const KIND_BLUE: u32 = 0x0a58ca;
const STEP_GREEN: u32 = 0x1a7f37;

/// 최상위 탭: (종류, 탭 제목, 안내문). 종류는 upload --kinds 의 값과 같다.
const KINDS: [(&str, &str, &str); 5] = [
    ("maven", "Maven / Gradle", "Java libraries for Maven and Gradle builds (jar, pom). Nexus repository type: maven2 (hosted)."),
    ("npm", "npm", "JavaScript packages for npm. Nexus repository type: npm (hosted)."),
    ("pypi", "Python (pip)", "Python packages for pip. Nexus repository type: pypi (hosted)."),
    ("apt", "Ubuntu (apt)", "Ubuntu packages (.deb) for apt, for example the zip command. Nexus repository type: apt (hosted)."),
    ("docker", "Docker images", "Container images. They can be loaded with docker load, or uploaded to a Nexus repository of type docker (hosted)."),
];
const STEPS: [&str; 3] = ["Step 1: Download (PC with internet)", "Step 2: Upload to Nexus (air-gapped)", "Step 3: Check (optional)"];

/// (도구 이름, 화면 이름)
const TOOL_VERSIONS: [(&str, &str); 4] = [("jdk", "JDK"), ("maven", "Maven"), ("gradle", "Gradle"), ("node", "Node.js")];

// 단추의 번호. 1, 2 는 Enter / Esc (IDOK / IDCANCEL) 라 쓰지 않는다.
const ADD_FILE: usize = 100;
const REMOVE_FILE: usize = 101;
const ADVANCED: usize = 102;
const DOWNLOAD: usize = 103;
const MAKE_ZIP: usize = 104;
const OPEN_RESULT: usize = 105;
const OPEN_REPORT: usize = 106;
const UPLOAD: usize = 107;
const CHECK: usize = 108;
const STOP: usize = 109;
const CLEAR: usize = 110;
const PICK_OUT: usize = 111;
const PICK_BUNDLE: usize = 112;
const PICK_SAMPLES: usize = 113;
const PICK_MVN: usize = 114;
const PICK_GRADLE: usize = 115;

// ------------------------------------------------------------------------------ 함께 쓰는 값

/// 여러 탭에 나오는 칸 (Nexus 주소, 다운로드 폴더 등)은 한 곳을 고치면 모두 바뀐다.
#[derive(Default)]
struct Shared {
    edits: RefCell<BTreeMap<&'static str, Vec<HWND>>>,
    syncing: Cell<bool>,
}

impl Shared {
    fn add(&self, name: &'static str, edit: HWND) -> HWND {
        self.edits.borrow_mut().entry(name).or_default().push(edit);
        edit
    }

    fn all(&self, name: &str) -> Vec<HWND> {
        self.edits.borrow().get(name).cloned().unwrap_or_default()
    }

    fn get(&self, name: &str) -> String {
        self.all(name).first().map(|h| text(*h).trim().to_string()).unwrap_or_default()
    }

    fn set(&self, name: &str, value: &str) {
        self.syncing.set(true);
        for edit in self.all(name) {
            set_text(edit, value);
        }
        self.syncing.set(false);
    }

    fn on(&self, name: &str) -> bool {
        self.all(name).first().is_some_and(|h| checked(*h))
    }

    /// 사용자가 하나를 고쳤다: 같은 이름의 다른 칸에 옮기고 이름을 돌려준다.
    fn changed(&self, edit: HWND, check_box: bool) -> Option<&'static str> {
        if self.syncing.get() {
            return None;
        }
        let name = *self.edits.borrow().iter().find(|(_, all)| all.contains(&edit))?.0;
        self.syncing.set(true);
        for other in self.all(name).into_iter().filter(|h| *h != edit) {
            if check_box {
                send(other, BM_SETCHECK, checked(edit) as usize, 0);
            } else {
                set_text(other, &text(edit));
            }
        }
        self.syncing.set(false);
        Some(name)
    }
}

struct Kind {
    name: &'static str,
    intro: HWND,
    steps: HWND, // Step 탭 줄
    pages: Vec<Page>,
    inputs: HWND, // 파일 목록 (없으면 null)
    specs: HWND,
    platforms: Vec<(String, HWND)>,
}

enum Event {
    Line(String),
    Done(i32),
}

type Action = Box<dyn FnOnce(&App)>;

/// 하고 있는 일
struct Job {
    child: Option<Child>, // zip 만들기는 스레드라 없다
    cancel: Arc<AtomicBool>,
    success: String,
    on_success: Option<Action>,
    partial_ok: bool, // 종료 코드 2(일부만 실패, 나머지는 받음)도 끝난 것으로 본다 (collect)
    first_error: Option<String>,
}

struct App {
    hwnd: HWND,
    look: &'static Look,
    top: HWND,
    version: HWND,
    kind_tabs: HWND,
    kinds: Vec<Kind>,
    progress: HWND,
    status: HWND,
    stop: HWND,
    clear: HWND,
    log: HWND,
    run_buttons: Vec<HWND>,
    shared: Shared,
    auto_out: RefCell<String>,
    last_zip: RefCell<Option<PathBuf>>,
    job: RefCell<Option<Job>>,
    events: (Sender<Event>, Receiver<Event>),
}

thread_local! {
    static APP: OnceCell<App> = const { OnceCell::new() };
}

/// 창 프로시저에서 App 을 쓴다. 만드는 중이면 아무것도 하지 않는다.
fn with_app<R>(f: impl FnOnce(&App) -> R) -> Option<R> {
    APP.with(|a| a.get().map(f))
}

fn new_out() -> String {
    let (y, mo, d, h, mi, s) = now();
    downloads_dir().join(format!("sneakernet-{y}-{mo:02}-{d:02}_{h:02}{mi:02}{s:02}")).display().to_string()
}

fn tool_default(cfg: &Config, name: &str) -> String {
    let version = cfg.data.pointer(&format!("/tools/{name}/version")).and_then(Value::as_str);
    version.unwrap_or("").to_string()
}

// ------------------------------------------------------------------------------ 화면 만들기

struct Builder<'a> {
    cfg: &'a Config,
    saved: &'a Map<String, Value>,
    shared: &'a Shared,
    buttons: Vec<HWND>,
    release: String, // 기본 Ubuntu 릴리스
}

impl Builder<'_> {
    fn saved(&self, key: &str, default: &str) -> String {
        self.saved.get(key).and_then(Value::as_str).unwrap_or(default).to_string()
    }

    fn field(&self, p: &Page, label: &str, name: &'static str, value: &str, hint: &str, browse: Option<usize>) -> HWND {
        self.shared.add(name, p.field(label, value, hint, browse, name == "password"))
    }

    fn check(&self, p: &Page, name: &'static str, text: &str, on: bool, hint: &str) {
        self.shared.add(name, p.check(text, on, hint));
    }

    fn repo_field(&self, p: &Page, kind: &str) {
        let (label, name, default, hint) = match kind {
            "maven" => ("Maven repository", "repo", "maven-hosted".to_string(),
                "Name of a repository of type \"maven2 (hosted)\" that already exists in Nexus."),
            "npm" => ("npm repository", "npm_repo", "npm-hosted".into(),
                "Name of a repository of type \"npm (hosted)\" that already exists in Nexus."),
            "pypi" => ("PyPI repository", "pypi_repo", "pypi-hosted".into(),
                "Name of a repository of type \"pypi (hosted)\" that already exists in Nexus."),
            "apt" => ("APT repository", "apt_repo", format!("apt-{}", self.release),
                "Name of a repository of type \"apt (hosted)\" that already exists in Nexus. Its Distribution must be the \
                 Ubuntu release chosen in Step 1 (for example jammy); each Ubuntu release needs its own repository, so a \
                 name like apt-jammy helps."),
            _ => ("Docker registry address", "docker_url", String::new(),
                "This is not the Nexus address above: it is the address of the HTTP connector of a \"docker (hosted)\" \
                 repository, for example http://nexus.mycompany.local:8082"),
        };
        self.field(p, label, name, &self.saved(name, &default), hint, None);
    }

    fn nexus_fields(&self, p: &Page, kind: &str) {
        self.field(p, "Nexus address", "url", &self.saved("url", "http://localhost:8081"),
            "Web address of your Nexus 3 server, for example http://nexus.mycompany.local:8081", None);
        self.field(p, "User name", "user", &self.saved("user", "admin"),
            "Nexus account that may use the repository below. Leave empty if no login is needed.", None);
        self.field(p, "Password", "password", "",
            "Never saved; type it each time. The other fields are remembered on this PC.", None);
        self.repo_field(p, kind);
    }

    fn version_fields(&self, p: &Page, names: &[&'static str]) {
        let tools: Vec<_> = TOOL_VERSIONS.iter().filter(|(n, _)| names.contains(n)).collect();
        let labels: Vec<String> = tools.iter().map(|(_, l)| format!("{l} version")).collect();
        let values: Vec<String> = tools.iter().map(|(n, _)| self.saved(&format!("{n}_version"), "")).collect();
        let items: Vec<(&str, &str, i32)> = labels.iter().zip(&values).map(|(l, v)| (l.as_str(), v.as_str(), 80)).collect();
        for ((name, _), edit) in tools.iter().zip(p.inline(&items, None)) {
            self.shared.add(name, edit);
        }
        let defaults: Vec<String> = tools.iter().map(|(n, l)| format!("{l} {}", tool_default(self.cfg, n))).collect();
        let what = if names == ["node"] {
            "Node.js is needed only for single packages or a package.json without a lock file. "
        } else {
            ""
        };
        p.hint(&format!(
            "{what}Normally leave empty: the tools installed on this PC are used, and a missing one is downloaded \
             automatically the first time ({}; no installation). Type a version to download and use exactly that one \
             instead, for example the Maven version used by the builds inside the air-gapped network.",
            defaults.join(", ")
        ));
    }

    fn collect_page(&mut self, p: &Page, kind: &str) -> (HWND, HWND, Vec<(String, HWND)>) {
        let what = match kind {
            "maven" => "libraries",
            "docker" => "images",
            _ => "packages",
        };
        let needs = if kind == "docker" { String::new() } else { format!(", including the {what} they need,") };
        p.text(&format!(
            "Do this on a PC that has internet access. It downloads the {what} you list here{needs} into a new folder. \
             Afterwards, carry the result to the air-gapped network and continue with Step 2."
        ));
        let optional = "Single packages\n(optional)";
        let (inputs, specs, systems);
        match kind {
            "maven" => {
                inputs = p.files("Project build files",
                    "The file that lists your project's libraries: pom.xml (Maven) or build.gradle / build.gradle.kts \
                     (Gradle). You can add several, and the file name can be anything (for example pom23.xml and pom26.xml).",
                    ADD_FILE, REMOVE_FILE);
                specs = p.lines("Single libraries\n(optional)", "", 3,
                    "Instead of (or in addition to) a build file, type libraries here, one per line, as \
                     group:artifact:version.  Example:  org.springframework:spring-core:6.1.14   A file with a classifier \
                     can be pasted as Maven prints it (group:artifact:type:classifier:version).");
                let repos = p.lines("Extra repositories\n(optional)", &self.saved("maven_repos", ""), 2,
                    "Only for libraries that are not in Maven Central, Google, the Gradle Plugin Portal or Red Hat (these \
                     are always searched). One Maven repository address per line, without login, for example  \
                     https://packages.confluent.io/maven/  . Remembered on this PC.");
                self.shared.add("maven_repos", repos);
                systems = "Operating systems the libraries will be used on. Some libraries ship a separate file per system \
                           (for example netty, JavaFX); only the ticked ones are downloaded.";
            }
            "npm" => {
                inputs = p.files("package.json files",
                    "Your project's package.json or package-lock.json. A package-lock.json is best: exactly the versions in \
                     it are downloaded. With only a package.json, npm works out the versions (Node.js is downloaded \
                     automatically if it is not installed).",
                    ADD_FILE, REMOVE_FILE);
                specs = p.lines(optional, "", 3,
                    "Instead of (or in addition to) a file, type npm packages here, one per line, as name@version.  \
                     Example:  express@4.19.2   or   @types/node@20.14.0");
                systems = "Operating systems the packages will be used on. Packages made for one system only (for example \
                           esbuild's binaries) are downloaded only for the ticked ones.";
            }
            "pypi" => {
                inputs = p.files("requirements files",
                    "Your project's requirements.txt (any name ending in .txt). The packages that those packages need are \
                     downloaded too. (Python is downloaded automatically if it is not installed.)",
                    ADD_FILE, REMOVE_FILE);
                specs = p.lines(optional, "", 3,
                    "Instead of (or in addition to) a file, type Python packages here, one per line, as name==version.  \
                     Example:  requests==2.32.3");
                let version = tool_default(self.cfg, "python").split('.').take(2).collect::<Vec<_>>().join(".");
                self.field(p, "Python versions", "python_versions", &self.saved("python_versions", &version),
                    "The Python version used where the packages will be installed, for example 3.11. Several: 3.11,3.12. \
                     Files are downloaded for exactly these versions and systems.", None);
                systems = "Operating systems the packages will be installed on. Files are downloaded for each ticked one.";
            }
            "apt" => {
                inputs = null_mut();
                specs = p.lines("Packages", "", 3,
                    "Ubuntu packages, one per line, as you would type them after  apt install .  Examples:  zip   unzip   \
                     zip=3.0-12ubuntu0.1\nEverything they need is downloaded too, including basic packages such as libc6 \
                     (apt simply skips the ones already installed). Neither Ubuntu nor apt is needed on this PC.");
                self.field(p, "Ubuntu version", "ubuntu_release", &self.saved("ubuntu_release", &self.release),
                    "The Ubuntu release where the packages will be installed: a code name such as jammy, or a number such as \
                     22.04 (22.04.4 works too). Run  lsb_release -cs  there to see it.", None);
                systems = "Processor of the Ubuntu PCs. linux-x86_64 is the usual one (amd64).";
            }
            _ => {
                inputs = null_mut();
                specs = p.lines("Images", "", 5,
                    "Docker images, one per line, as name:tag.  Examples:  nginx:1.27   bitnami/redis:7.2   \
                     ghcr.io/org/app:1.0\nDocker does not need to be installed. Each image is saved as a .tar file in the \
                     _docker folder that can be loaded directly with  docker load -i <file>.tar  . In Nexus the image keeps \
                     its name without the original registry address, for example nginx:1.27 or org/app:1.0.");
                systems = "Linux image variants to download. One .tar file is saved per image and ticked system.";
            }
        }
        let names = files::platforms(self.cfg, kind);
        let boxes = p.checks("Target systems", &names, systems);
        let platforms = names.into_iter().map(|n| n.0).zip(boxes).collect();

        self.check(p, "force", "Empty the folder first if it already contains files", false, "");
        if kind == "apt" {
            self.check(p, "apt_recommends", "Also download recommended packages", false,
                "Like a plain  apt install , which also installs the packages a package recommends. Without this only the \
                 required ones are downloaded, as with  apt install --no-install-recommends .");
        }
        p.begin_advanced(ADVANCED);
        let logs = "Saved next to the download folder as <folder>-work. Useful when something fails.";
        if kind == "maven" {
            self.check(p, "no_cross", "Faster but less complete: resolve with one build tool only", false,
                "Normally libraries are resolved with both Maven and Gradle, because the two tools can pick different \
                 versions. Tick this only if a single tool will ever use the Nexus repository.");
            self.check(p, "no_losers", "Do not download older versions that lost a version conflict", false,
                "Build tools still read the description file of a version they end up not using. Skipping them saves little \
                 space and can break builds.");
            self.check(p, "keep_logs", "Keep the Maven / Gradle logs", true, logs);
        } else {
            self.check(p, "keep_logs", "Keep the work files and logs", true, logs);
        }
        self.check(p, "verbose", "Show more detail in the progress log", false, "");
        if kind != "pypi" {
            // pip 은 자기 캐시를 쓴다
            self.check(p, "no_cache", "Download everything again (do not reuse earlier downloads)", false,
                "Files downloaded before are kept on this PC (%LOCALAPPDATA%\\sneakernet\\cache) and reused, so libraries \
                 needed again are not downloaded again. Tick this only if you suspect a damaged file. To free the space, \
                 delete that folder.");
        }
        match kind {
            "maven" => {
                self.version_fields(p, &["jdk", "maven", "gradle"]);
                self.shared.add("maven_goals", p.inline(&[("Extra Maven goals", "", 280)], None)[0]);
                p.hint("Only for Maven projects whose offline build later fails because test libraries are missing: type  \
                        verify  to run a real build here and capture them.");
            }
            "npm" => self.version_fields(p, &["node"]),
            _ => {}
        }
        self.shared.add("out", p.inline(&[("Download folder", "", 0)], Some(PICK_OUT))[0]);
        p.hint("Where the downloads are saved. A new folder in Downloads is used for every download unless you change this.");
        p.end_advanced();

        let made = p.buttons(&[
            ("Start download", DOWNLOAD),
            ("Create transfer zip...", MAKE_ZIP),
            ("Open result folder", OPEN_RESULT),
            ("Open summary report", OPEN_REPORT),
        ]);
        self.buttons.extend(&made[..2]);
        p.hint(if kind == "docker" {
            "\"Start download\" saves the .tar files in the _docker folder of a new folder inside your Downloads folder, and \
             opens it. To use the images with docker, just carry the .tar files and run  docker load -i <file>.tar  there. \
             To upload them to Nexus instead, press \"Create transfer zip...\": it asks where to save one zip file (for \
             example on a USB drive) with this program and the images."
        } else {
            "1) \"Start download\" saves everything above in a new folder inside your Downloads folder, and opens it.  \
             2) \"Create transfer zip...\" then asks where to save one zip file (for example on a USB drive) that contains \
             this program and the downloads. Carry that file."
        });
        (inputs, specs, platforms)
    }

    fn upload_page(&mut self, p: &Page, kind: &str) {
        let what = match kind {
            "maven" => "libraries, so that Maven and Gradle",
            "npm" => "packages, so that npm",
            "pypi" => "packages, so that pip",
            "apt" => "packages, so that apt",
            _ => "images, so that docker",
        };
        p.text(&format!(
            "Do this inside the air-gapped network, after copying the folder from Step 1. It uploads the {what} can download \
             them from Nexus. Nothing needs to be installed on this PC."
        ));
        self.field(p, "Downloaded folder", "bundle", "",
            "The folder that Step 1 created (it contains _report.txt). Filled in automatically when a \"bundle\" folder is \
             found next to this program.", Some(PICK_BUNDLE));
        self.nexus_fields(p, kind);
        if kind == "maven" {
            // --check-exists 는 Maven 파일에만 쓰인다
            self.check(p, "check_exists", "Skip files that are already in Nexus", false,
                "Asks Nexus about each file first. Slower to start, but avoids uploading the same file twice.");
        }
        let place = if kind == "docker" { "the registry address and the login" } else { "the login and the repository" };
        self.check(p, "dry_run", "Trial run: check only, upload nothing", false, &format!(
            "Counts the files, connects to the server and checks {place}. Whether this account is allowed to upload is only \
             known when you really upload."));
        self.buttons.extend(p.buttons(&[("Start upload", UPLOAD)]));
    }

    fn verify_page(&mut self, p: &Page) {
        p.text("Optional. Do this inside the air-gapped network after Step 2. It proves the upload is complete by resolving \
                the original project with Maven and Gradle, using only your Nexus server and an empty cache. Requires a JDK \
                plus mvn and/or gradle on this PC.");
        self.field(p, "Sample projects folder", "samples", "",
            "The _samples folder inside the downloaded folder. Filled in automatically when you choose the folder in Step 2.",
            Some(PICK_SAMPLES));
        self.nexus_fields(p, "maven");
        self.field(p, "Maven program", "mvn_cmd", &files::find_tool("mvn"),
            "The file mvn.cmd in the bin folder of your Maven installation. Filled in when it can be found. If it is empty \
             and Maven is installed, press Choose... and locate it. (Step 1 downloads Maven by itself when none is installed.)",
            Some(PICK_MVN));
        self.field(p, "Gradle program", "gradle_cmd", &files::find_tool("gradle"),
            "The file gradle.bat in the bin folder of your Gradle installation. Same as above.", Some(PICK_GRADLE));
        let boxes = p.checks("Check with", &[("Maven".into(), true), ("Gradle".into(), true)],
            "Untick a tool that is not installed on this PC.");
        self.shared.add("use_maven", boxes[0]);
        self.shared.add("use_gradle", boxes[1]);
        self.check(p, "offline_build", "Also run a complete offline Maven build (slower, more thorough)", false, "");
        self.buttons.extend(p.buttons(&[("Start check", CHECK)]));
    }
}

fn tab_strip(parent: HWND, look: &Look, titles: &[&str]) -> HWND {
    let style = TCS_OWNERDRAWFIXED | TCS_FOCUSNEVER;
    let tabs = create("SysTabControl32", "", WS_VISIBLE | WS_CLIPSIBLINGS | style, 0, parent, 0);
    send(tabs, WM_SETFONT, look.bold as usize, 0); // 굵은 글씨의 너비로 자리를 잡는다
    send(tabs, TCM_SETPADDING, 0, (look.px(16) | look.px(5) << 16) as isize);
    for (i, title) in titles.iter().enumerate() {
        let mut text = wide(title);
        // SAFETY: 0 으로 채운 구조체에 필요한 필드만 넣는다
        let mut item: TCITEMW = unsafe { std::mem::zeroed() };
        item.mask = TCIF_TEXT;
        item.pszText = text.as_mut_ptr();
        send(tabs, TCM_INSERTITEMW, i, &raw const item as isize);
    }
    tabs
}

impl App {
    fn build(hwnd: HWND, look: &'static Look) -> App {
        let cfg = files::config();
        let saved = files::load_settings();
        let shared = Shared::default();
        let label = |text: &str, hint: bool, align: u32| {
            let h = create("STATIC", text, WS_VISIBLE | SS_NOPREFIX | align, 0, hwnd, 0);
            send(h, WM_SETFONT, look.font as usize, 0);
            if hint {
                // SAFETY: 방금 만든 창
                unsafe { SetWindowLongPtrW(h, GWLP_USERDATA, page::HINT) };
            }
            h
        };
        let top = label(
            "First choose what you want to bring into the air-gapped network, then follow its steps from left to right.",
            false,
            0,
        );
        let version = label(&format!("Version {}", files::version_text()), true, SS_RIGHT);
        let kind_tabs = tab_strip(hwnd, look, &KINDS.map(|k| k.1));

        let release = cfg.data.pointer("/apt/default_release").and_then(Value::as_str).unwrap_or("jammy").to_string();
        let mut b = Builder { cfg: &cfg, saved: &saved, shared: &shared, buttons: Vec::new(), release };
        let mut kinds = Vec::new();
        for (name, _, intro) in KINDS {
            let intro = label(intro, true, 0);
            let count = if name == "maven" { 3 } else { 2 }; // verify 는 Maven / Gradle 만 한다
            let steps = tab_strip(hwnd, look, &STEPS[..count]);
            let pages: Vec<Page> = (0..count).map(|_| Page::new(hwnd, look)).collect();
            let (inputs, specs, platforms) = b.collect_page(&pages[0], name);
            b.upload_page(&pages[1], name);
            if name == "maven" {
                b.verify_page(&pages[2]);
            }
            kinds.push(Kind { name, intro, steps, pages, inputs, specs, platforms });
        }
        let run_buttons = b.buttons;

        let button = |text: &str, id: usize| {
            let h = create("BUTTON", text, WS_VISIBLE | WS_TABSTOP, 0, hwnd, id);
            send(h, WM_SETFONT, look.font as usize, 0);
            h
        };
        let progress = label("Progress:", false, 0);
        let status = label("Ready. Choose a tab above, fill in a step and press its Start button.", false, 0);
        let (clear, stop) = (button("Clear log", CLEAR), button("Stop", STOP));
        enable(stop, false);
        let style = (ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL | ES_NOHIDESEL) as u32 | WS_VSCROLL | WS_VISIBLE | WS_TABSTOP;
        let log = create("RICHEDIT50W", "", style, WS_EX_CLIENTEDGE, hwnd, 0);
        send(log, WM_SETFONT, look.mono as usize, 0);
        send(log, EM_EXLIMITTEXT, 0, 0x7fff_fffe);

        let auto_out = new_out();
        shared.set("out", &auto_out);
        App {
            hwnd,
            look,
            top,
            version,
            kind_tabs,
            kinds,
            progress,
            status,
            stop,
            clear,
            log,
            run_buttons,
            shared,
            auto_out: RefCell::new(auto_out),
            last_zip: RefCell::default(),
            job: RefCell::default(),
            events: channel(),
        }
    }

    fn kind(&self) -> &Kind {
        &self.kinds[send(self.kind_tabs, TCM_GETCURSEL, 0, 0).max(0) as usize]
    }

    fn page(&self) -> &Page {
        let kind = self.kind();
        &kind.pages[send(kind.steps, TCM_GETCURSEL, 0, 0).max(0) as usize]
    }

    /// 고른 탭의 것만 보이고 모두 다시 놓는다.
    fn layout(&self) {
        let px = |n| self.look.px(n);
        let (width, height) = client(self.hwnd);
        let pad = px(10);
        let inner = width - 2 * pad;
        let current = self.kind();
        let page = self.page();
        for kind in &self.kinds {
            let on = std::ptr::eq(kind, current);
            show(kind.intro, on);
            show(kind.steps, on);
            for p in kind.pages.iter().filter(|p| !std::ptr::eq(*p, page)) {
                show(p.hwnd, false);
            }
        }
        let version_width = self.look.measure(&text(self.version), self.look.font, None).0 + px(4);
        let top_width = inner - version_width - px(12);
        let (_, top_height) = self.look.measure(&text(self.top), self.look.font, Some(top_width));
        let mut y = px(8);
        place(self.top, pad, y, top_width, top_height);
        place(self.version, width - pad - version_width, y, version_width, px(18));
        y += top_height.max(px(18)) + px(8);
        let strip = |tabs: HWND, y: i32| {
            // SAFETY: 구조체를 채워 준다
            let mut r: RECT = unsafe { std::mem::zeroed() };
            send(tabs, TCM_GETITEMRECT, 0, &raw mut r as isize);
            let h = r.bottom + px(2);
            place(tabs, pad, y, inner, h);
            h
        };
        y += strip(self.kind_tabs, y) + px(8);
        let (_, h) = self.look.measure(&text(current.intro), self.look.font, Some(inner));
        place(current.intro, pad, y, inner, h);
        y += h + px(8);
        y += strip(current.steps, y);

        // 로그창이 최소 8줄을 먼저 차지하고, 남는 높이도 갖는다. Step 탭은 다 들어가지 않으면 스크롤된다.
        let bar = px(28);
        let (_, line) = self.look.measure("X", self.look.mono, None);
        let below = bar + px(12) + line * 8 + px(8) + pad;
        let room = (height - y - below).max(px(80));
        let mut wanted = page.layout(inner);
        if wanted > room {
            wanted = room;
        }
        place(page.hwnd, pad, y, inner, wanted);
        page.fit();
        show(page.hwnd, true);
        y += wanted + px(8);

        let (stop_width, clear_width) = (px(80), px(90));
        let label_width = self.look.measure("Progress:", self.look.font, None).0 + px(6);
        place(self.progress, pad, y + px(5), label_width, px(20));
        let status_width = inner - label_width - stop_width - clear_width - px(16);
        place(self.status, pad + label_width, y + px(5), status_width, px(20));
        place(self.clear, width - pad - stop_width - px(6) - clear_width, y, clear_width, px(26));
        place(self.stop, width - pad - stop_width, y, stop_width, px(26));
        y += bar + px(4);
        place(self.log, pad, y, inner, height - y - pad);
        // SAFETY: 살아 있는 창
        unsafe { RedrawWindow(self.hwnd, null(), null_mut(), RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN) };
    }

    fn draw_tab(&self, d: &DRAWITEMSTRUCT) {
        let mut buf = [0u16; 128];
        // SAFETY: DC 와 사각형은 시스템이 준 것이고, 글은 buf 에 받는다
        unsafe {
            let mut item: TCITEMW = std::mem::zeroed();
            item.mask = TCIF_TEXT;
            item.pszText = buf.as_mut_ptr();
            item.cchTextMax = buf.len() as i32;
            send(d.hwndItem, TCM_GETITEMW, d.itemID as usize, &raw mut item as isize);
            let on = d.itemState & ODS_SELECTED != 0;
            let color = if d.hwndItem == self.kind_tabs { KIND_BLUE } else { STEP_GREEN };
            let brush = CreateSolidBrush(rgb(if on { color } else { 0xe4e4e4 }));
            FillRect(d.hDC, &d.rcItem, brush);
            DeleteObject(brush);
            SetBkMode(d.hDC, TRANSPARENT as i32);
            SetTextColor(d.hDC, rgb(if on { 0xffffff } else { 0x555555 }));
            let old = SelectObject(d.hDC, if on { self.look.bold } else { self.look.font });
            let mut r = d.rcItem;
            DrawTextW(d.hDC, buf.as_ptr(), -1, &mut r, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
            SelectObject(d.hDC, old);
        }
    }

    // -------------------------------------------------------------------------- 동작

    fn need(&self, message: &str) {
        win::message(self.hwnd, message, MB_OK | MB_ICONWARNING);
    }

    fn append(&self, text: &str) {
        let starts = |list: &[&str]| list.iter().any(|s| text.starts_with(s));
        let color = if starts(&["$ "]) {
            Some(COMMAND)
        } else if starts(&["오류", "ERROR", "[문제]", "== Failed"]) || text.contains("[실패]") {
            if text.starts_with("오류")
                && let Some(job) = self.job.borrow_mut().as_mut()
            {
                job.first_error.get_or_insert(text.trim().to_string()); // 실패했을 때 상태 줄에도 보여 준다
            }
            Some(BAD)
        } else if starts(&["WARNING", "[경고]"]) {
            Some(WARN)
        } else {
            None
        };
        log_append(self.log, text, color);
    }

    fn save_settings(&self) {
        let mut values = Map::new();
        for name in ["url", "repo", "user", "npm_repo", "pypi_repo", "docker_url", "apt_repo", "ubuntu_release", "python_versions"] {
            values.insert(name.into(), self.shared.get(name).into());
        }
        values.insert("zip_dir".into(), self.zip_dir().display().to_string().into());
        values.insert("maven_repos".into(), self.shared.get("maven_repos").replace("\r\n", "\n").into());
        for (name, _) in TOOL_VERSIONS {
            values.insert(format!("{name}_version"), self.shared.get(name).into());
        }
        files::save_settings(values);
    }

    /// 지난번에 zip 을 저장한 폴더
    fn zip_dir(&self) -> PathBuf {
        if let Some(dir) = self.last_zip.borrow().as_ref().and_then(|z| z.parent()) {
            return dir.to_path_buf();
        }
        let saved = files::load_settings().get("zip_dir").and_then(Value::as_str).unwrap_or("").to_string();
        if saved.is_empty() { downloads_dir() } else { saved.into() }
    }

    fn run_collect(&self) {
        let kind = self.kind();
        let lines = |hwnd: HWND| -> Vec<String> {
            text(hwnd).lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_string).collect()
        };
        let inputs = if kind.inputs.is_null() { Vec::new() } else { list_items(kind.inputs) };
        let specs = lines(kind.specs);
        let platforms: Vec<&str> = kind.platforms.iter().filter(|(_, h)| checked(*h)).map(|(n, _)| n.as_str()).collect();
        if inputs.is_empty() && specs.is_empty() {
            return self.need(&format!("Nothing to download yet.\n\n{}", match kind.name {
                "docker" => "Type at least one image in the box.",
                "apt" => "Type at least one package in the box.",
                _ => "Add a file with \"Add file...\" or type a line in the box.",
            }));
        }
        let maven = kind.name == "maven";
        if let Some(bad) = specs.iter().find(|c| maven && parse_coordinate(c).is_err()) {
            return self.need(&format!(
                "This line is not in the form group:artifact:version (or group:artifact:type:classifier:version):\n\n{bad}\n\n\
                 Examples:\norg.springframework:spring-core:6.1.14\n\
                 io.netty:netty-resolver-dns-native-macos:jar:osx-x86_64:4.1.141.Final"
            ));
        }
        let repos = self.shared.get("maven_repos");
        let repos: Vec<&str> = repos.lines().map(str::trim).filter(|l| maven && !l.is_empty()).collect();
        if let Some(bad) = repos.iter().find(|u| parse_repo_url(u).is_err()) {
            return self.need(&format!(
                "This line in \"Extra repositories\" is not a repository address:\n\n{bad}\n\nIt must start with http:// or \
                 https:// and cannot contain a user name or password.\n\nExample:\nhttps://packages.confluent.io/maven/"
            ));
        }
        let mut out = self.shared.get("out");
        if out == *self.auto_out.borrow() && Path::new(&out).exists() {
            out = new_out(); // 자동으로 정한 폴더는 매번 새로 만든다
            self.set_auto_out(&out);
        }
        if out.is_empty() {
            return self.need("Choose the download folder (under \"Show advanced options\").");
        }
        if platforms.is_empty() {
            return self.need("Tick at least one target system.");
        }
        let mut args: Vec<String> = Vec::new();
        if self.shared.on("verbose") {
            args.push("-v".into());
        }
        args.push("collect".into());
        let mut add = |flag: &str, value: &str| args.extend([flag.to_string(), value.to_string()]);
        add("--out", &out);
        add("--platforms", &platforms.join(","));
        inputs.iter().for_each(|p| add("--input", p));
        let flag = match kind.name {
            "maven" => "--coordinate",
            "docker" => "--image",
            "npm" => "--npm",
            "pypi" => "--pypi",
            _ => "--apt",
        };
        specs.iter().for_each(|s| add(flag, s));
        repos.iter().for_each(|u| add("--maven-repo", u));
        let mut given = |flag: &str, value: String| {
            if !value.is_empty() {
                add(flag, &value);
            }
        };
        match kind.name {
            "pypi" => given("--python-versions", self.shared.get("python_versions").replace(' ', "")),
            "apt" => given("--ubuntu-release", self.shared.get("ubuntu_release")),
            "maven" => given("--maven-goals", self.shared.get("maven_goals")),
            _ => {}
        }
        if self.shared.on("keep_logs") {
            // 로그는 결과 폴더 옆에 둔다 (안에 두면 업로드 대상이 된다)
            given("--work-dir", format!("{}-work", out.trim_end_matches(['\\', '/'])));
        }
        let tools: &[&str] = match kind.name {
            "maven" => &["jdk", "maven", "gradle"],
            "npm" => &["node"],
            _ => &[],
        };
        for name in tools {
            given(&format!("--{name}-version"), self.shared.get(name));
        }
        if maven {
            self.tool_args(true).chunks(2).for_each(|c| given(&c[0], c[1].clone()));
        }
        let flags = [
            ("--force", "force", true),
            ("--no-cache", "no_cache", true),
            ("--no-cross", "no_cross", maven),
            ("--no-losers", "no_losers", maven),
            ("--apt-recommends", "apt_recommends", kind.name == "apt"),
        ];
        args.extend(flags.iter().filter(|(_, name, ok)| *ok && self.shared.on(name)).map(|f| f.0.to_string()));
        self.save_settings();
        // Docker 이미지는 zip 없이 tar 를 그대로 가져가면 된다
        let folder = if kind.name == "docker" { Path::new(&out).join("_docker") } else { PathBuf::from(&out) };
        let done = if kind.name == "docker" {
            format!(
                "Download finished: {}  Carry the .tar files and run  docker load -i <file>.tar  (or press \"Create transfer \
                 zip...\" to upload them to Nexus).",
                folder.display()
            )
        } else {
            format!("Download finished: {out}  Next: press \"Create transfer zip...\".")
        };
        let finish = move |app: &App| {
            app.set_bundle(&out);
            open_folder(&folder);
        };
        self.start(args, Some(Box::new(finish)), done, true);
    }

    /// mvn / gradle 실행 파일 인자. 버전을 지정한 도구는 경로를 넘기지 않는다 (경로가 버전보다 우선하므로).
    fn tool_args(&self, versions: bool) -> Vec<String> {
        let mut args = Vec::new();
        for (name, flag, field) in [("maven", "--mvn-cmd", "mvn_cmd"), ("gradle", "--gradle-cmd", "gradle_cmd")] {
            let path = self.shared.get(field);
            if !path.is_empty() && !(versions && !self.shared.get(name).is_empty()) {
                args.extend([flag.to_string(), path]);
            }
        }
        args
    }

    fn set_auto_out(&self, out: &str) {
        *self.auto_out.borrow_mut() = out.into();
        self.shared.set("out", out);
    }

    fn set_bundle(&self, folder: &str) {
        self.shared.set("bundle", folder);
        self.suggest_samples();
    }

    fn suggest_samples(&self) {
        let bundle = self.shared.get("bundle");
        let samples = Path::new(&bundle).join("_samples");
        if !bundle.is_empty() && samples.is_dir() {
            self.shared.set("samples", &samples.display().to_string());
        }
    }

    fn open_report(&self) {
        let report = Path::new(&self.shared.get("out")).join("_report.txt");
        if report.is_file() {
            win::open(&report);
        } else {
            let text = "There is no report yet. It is created when a download finishes.";
            win::message(self.hwnd, text, MB_OK | MB_ICONINFORMATION);
        }
    }

    fn open_result(&self) {
        let out = PathBuf::from(self.shared.get("out"));
        let mut places: Vec<PathBuf> = self.last_zip.borrow().iter().cloned().collect();
        places.extend(out.parent().map(Path::to_path_buf));
        places.insert(places.len().saturating_sub(1), out);
        match places.iter().find(|p| !p.as_os_str().is_empty() && p.exists()) {
            Some(p) if explorer_allowed() => {
                // 탐색기에서 zip(없으면 폴더)을 선택한 채로 연다
                let _ = Command::new("explorer").raw_arg(format!("/select,\"{}\"", p.display())).spawn();
            }
            Some(_) => {}
            None => {
                win::message(self.hwnd, "Nothing has been downloaded yet.", MB_OK | MB_ICONINFORMATION);
            }
        }
    }

    /// 끝난 다운로드를 반입용 zip 으로 묶는다. 이번 실행에서 받은 것이 없으면 이전 다운로드 폴더를 고르게 한다.
    fn make_zip(&self) {
        let finished = |folder: &Path| !folder.as_os_str().is_empty() && folder.join("_report.txt").is_file();
        let mut bundle = PathBuf::from(self.shared.get("out"));
        if !finished(&bundle) {
            let title = "Choose the folder of a finished download (sneakernet-...)";
            let Some(picked) = pick_folder(self.hwnd, title, Some(&downloads_dir())) else { return };
            if !finished(&picked) {
                return self.need(
                    "That folder is not a finished download (it has no _report.txt).\n\nChoose a folder named \
                     sneakernet-<date>_<time>, not the one ending in -work.",
                );
            }
            self.set_auto_out(&picked.display().to_string()); // 다음 Start download 는 다시 새 폴더에 받는다
            bundle = picked;
        }
        let start = Some(self.zip_dir()).filter(|d| d.is_dir()).unwrap_or_else(downloads_dir);
        let name = format!("{}-transfer.zip", sneakernet::common::file_name(&bundle));
        let title = "Save the transfer zip as (for example on your USB drive)";
        let Some(dest) = save_file(self.hwnd, title, &start, &name) else { return };
        let real = |p: &Path| std::fs::canonicalize(p).unwrap_or(p.to_path_buf());
        if dest.parent().is_some_and(|d| real(d).starts_with(real(&bundle))) {
            return self.need("Save the zip file outside the download folder, otherwise it would be uploaded to Nexus too.");
        }
        self.write_zip(bundle, dest);
    }

    fn write_zip(&self, bundle: PathBuf, dest: PathBuf) {
        *self.last_zip.borrow_mut() = Some(dest.clone()); // 다음에는 같은 곳에서 시작한다
        self.save_settings();
        let cancel = Arc::new(AtomicBool::new(false));
        self.append(&format!("$ creating {}\n", dest.display()));
        self.busy(Job {
            child: None,
            cancel: cancel.clone(),
            success: format!("Finished. Carry this file to the air-gapped network: {}", dest.display()),
            on_success: Some(Box::new(App::open_result)),
            partial_ok: false,
            first_error: None,
        });
        let events = self.events.0.clone();
        std::thread::spawn(move || {
            let line = |text: String| drop(events.send(Event::Line(text)));
            let time = zip::dos_time(now());
            let stopped = || cancel.load(Ordering::Relaxed);
            let made = files::write_transfer_zip(&files::this_exe(), &bundle, &dest, time, line, stopped);
            let rc = match made {
                Ok(count) => {
                    let size = dest.metadata().map(|m| m.len()).unwrap_or(0) as f64 / 1048576.0;
                    line(format!("  {count} files, {size:.1} MiB\n"));
                    0
                }
                Err(e) => {
                    let _ = std::fs::remove_file(&dest);
                    line(format!("ERROR {e}\n"));
                    1
                }
            };
            let _ = events.send(Event::Done(rc));
        });
    }

    fn nexus_args(&self, kind: &str) -> Option<Vec<String>> {
        let (flag, name, label) = match kind {
            "maven" => ("--repo", "repo", "Maven repository"),
            "npm" => ("--npm-repo", "npm_repo", "npm repository"),
            "pypi" => ("--pypi-repo", "pypi_repo", "PyPI repository"),
            "apt" => ("--apt-repo", "apt_repo", "APT repository"),
            _ => ("--docker-url", "docker_url", "Docker registry address"),
        };
        let (url, repo, user) = (self.shared.get("url"), self.shared.get(name), self.shared.get("user"));
        if url.is_empty() {
            self.need("Fill in the Nexus address.");
            return None;
        }
        if repo.is_empty() {
            self.need(&format!("Fill in the {label}."));
            return None;
        }
        self.save_settings();
        let mut args = vec!["--url".to_string(), url, flag.into(), repo];
        if !user.is_empty() {
            if self.password().is_empty() {
                self.need("Type the password for the Nexus user, or clear the user name if no login is needed.");
                return None;
            }
            args.extend(["--user".to_string(), user]);
        }
        Some(args)
    }

    /// 비밀번호는 앞뒤 빈칸도 그대로 쓴다
    fn password(&self) -> String {
        self.shared.all("password").first().map(|h| text(*h)).unwrap_or_default()
    }

    fn run_upload(&self) {
        let kind = self.kind().name;
        let bundle = self.shared.get("bundle");
        if bundle.is_empty() {
            return self.need("Choose the folder that Step 1 created (\"Downloaded folder\").");
        }
        let Some(nexus) = self.nexus_args(kind) else { return };
        let report = format!("{}-upload-{kind}-report.json", bundle.trim_end_matches(['\\', '/']));
        let mut args = ["upload", "--dir", &bundle, "--kinds", kind, "--report", &report].map(String::from).to_vec();
        args.extend(nexus);
        if kind == "maven" && self.shared.on("check_exists") {
            args.push("--check-exists".into());
        }
        let done = if self.shared.on("dry_run") {
            args.push("--dry-run".into());
            "Trial run passed. Nothing was uploaded. Untick \"Trial run\" and press Start upload to upload.".to_string()
        } else {
            let next = if kind == "maven" { " You can now run Step 3 to check it." } else { "" };
            format!("Upload finished. Details are in {report}.{next}")
        };
        self.start(args, None, done, false);
    }

    fn run_verify(&self) {
        let samples = self.shared.get("samples");
        let tools: Vec<&str> =
            [("maven", "use_maven"), ("gradle", "use_gradle")].iter().filter(|(_, n)| self.shared.on(n)).map(|t| t.0).collect();
        if samples.is_empty() {
            return self.need("Choose the _samples folder (it is inside the folder that Step 1 created).");
        }
        if tools.is_empty() {
            return self.need("Tick Maven, Gradle, or both.");
        }
        let Some(nexus) = self.nexus_args("maven") else { return };
        let mut args = ["verify", "--samples", &samples, "--tools", &tools.join(",")].map(String::from).to_vec();
        args.extend(nexus);
        args.extend(self.tool_args(false));
        if self.shared.on("offline_build") {
            args.push("--offline-build".into());
        }
        self.start(args, None, "Check passed: builds can get everything they need from Nexus.".into(), false);
    }

    fn start(&self, args: Vec<String>, on_success: Option<Action>, success: String, partial_ok: bool) {
        if self.job.borrow().is_some() {
            return;
        }
        let mut shown = args.clone();
        if shown.len() > 60 {
            shown.truncate(40);
            shown.push(format!("... ({} more arguments)", args.len() - 40));
        }
        self.append(&format!("$ sneakernet {}\n", shown.join(" ")));
        match self.spawn(args) {
            Ok(child) => self.busy(Job {
                child: Some(child),
                cancel: Arc::default(),
                success,
                on_success,
                partial_ok,
                first_error: None,
            }),
            Err(e) => {
                // 창만 있는 프로그램이라 여기서 알리지 않으면 아무 반응이 없는 것처럼 보인다
                self.append(&format!("ERROR Could not start {}: {e}\n", files::this_exe().display()));
                set_text(self.status, "Failed to start. See the red line in the log below.");
            }
        }
    }

    fn spawn(&self, args: Vec<String>) -> std::io::Result<Child> {
        let mut command = proc::command(files::this_exe());
        // Windows 명령줄은 32767자까지라 좌표 수백 개를 인자로 넘기면 시작되지 않는다. 길면 파일에 한 줄씩 적어 넘긴다.
        let mut args_file = None;
        if args.iter().map(|a| a.len() + 3).sum::<usize>() > 8000 {
            let path = std::env::temp_dir().join(format!("sneakernet-args-{}.txt", std::process::id()));
            std::fs::File::create(&path)?.write_all((args.join("\n") + "\n").as_bytes())?;
            command.arg("--args-file").arg(&path);
            args_file = Some(path);
        } else {
            command.args(&args);
        }
        if !self.password().is_empty() {
            command.env("NEXUS_PASSWORD", self.password()); // 명령줄에 비밀번호가 남지 않게 환경 변수로 넘긴다
        }
        let (output, input) = std::io::pipe()?;
        command.stdin(Stdio::null()).stdout(input.try_clone()?).stderr(input);
        let child = command.spawn();
        drop(command); // 이쪽의 쓰는 끝을 닫아야 자식이 끝났을 때 읽기도 끝난다
        let events = self.events.0.clone();
        std::thread::spawn(move || {
            let mut output = BufReader::new(output);
            let mut line = Vec::new();
            while output.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
                let _ = events.send(Event::Line(String::from_utf8_lossy(&line).replace("\r\n", "\n")));
                line.clear();
            }
            if let Some(path) = args_file {
                let _ = std::fs::remove_file(path);
            }
            let _ = events.send(Event::Done(i32::MIN)); // 종료 코드는 창 쪽이 Child 에서 읽는다
        });
        child
    }

    /// 100ms 마다: 쌓인 출력을 로그창에 옮긴다.
    fn drain(&self) {
        while let Ok(event) = self.events.1.try_recv() {
            match event {
                Event::Line(text) => self.append(&text),
                Event::Done(rc) => self.finished(rc),
            }
        }
    }

    fn finished(&self, rc: i32) {
        let Some(mut job) = self.job.borrow_mut().take() else { return };
        let rc = match job.child.as_mut().map(Child::wait) {
            Some(Ok(status)) => proc::exit_code(&status),
            Some(Err(_)) => -1,
            None => rc,
        };
        self.set_busy(false);
        if rc == 0 || (rc == 2 && job.partial_ok) {
            if rc == 0 {
                set_text(self.status, &job.success);
                self.append(&format!("== {} ==\n\n", job.success));
            } else {
                set_text(self.status, "Finished, but some items could not be downloaded. See the red lines in the log.");
                self.append("== Finished with some failures (red lines above). Everything else was downloaded. ==\n\n");
            }
            if let Some(action) = job.on_success {
                action(self);
            }
        } else {
            let why = job.first_error.map(|e| format!("  ({e})")).unwrap_or_default();
            set_text(self.status, &format!("Failed. See the red lines in the log below.{why}"));
            self.append(&format!("== Failed (exit code {rc}) ==\n\n"));
        }
    }

    fn busy(&self, job: Job) {
        *self.job.borrow_mut() = Some(job);
        self.set_busy(true);
        set_text(self.status, "Running... this can take several minutes.");
    }

    fn set_busy(&self, busy: bool) {
        self.run_buttons.iter().for_each(|b| enable(*b, !busy));
        enable(self.stop, busy);
    }

    fn stop_job(&self) {
        let Some(job) = &*self.job.borrow() else { return };
        job.cancel.store(true, Ordering::Relaxed);
        if let Some(child) = &job.child {
            // mvn / gradle 자식 프로세스까지 함께 끝낸다
            let _ = proc::command("taskkill").args(["/PID", &child.id().to_string(), "/T", "/F"]).output();
        }
    }

    fn close(&self) {
        if self.job.borrow().is_some()
            && win::message(self.hwnd, "A task is still running. Stop it and close?", MB_YESNO | MB_ICONQUESTION) != IDYES
        {
            return;
        }
        self.stop_job();
        self.save_settings();
        // SAFETY: 이 스레드가 만든 창
        unsafe { DestroyWindow(self.hwnd) };
    }

    fn pick_into(&self, name: &str, title: &str) {
        let start = PathBuf::from(self.shared.get(name));
        if let Some(d) = pick_folder(self.hwnd, title, Some(&start)) {
            self.shared.set(name, &d.display().to_string());
            if name == "bundle" {
                self.suggest_samples();
            }
        }
    }

    fn pick_tool(&self, field: &str, name: &str) {
        let pattern = format!("{name}.cmd;{name}.bat;{name}.exe");
        let types = [(name, pattern.as_str()), ("All files", "*.*")];
        let title = format!("Find {name} in the bin folder of its installation");
        if let Some(p) = open_files(self.hwnd, &title, &types, false).first() {
            self.shared.set(field, p);
        }
    }

    fn add_inputs(&self) {
        let kind = self.kind();
        let (label, types) = match kind.name {
            "maven" => ("Project build files", ("Build files", "*.xml;*.pom;*.gradle;*.gradle.kts")),
            "npm" => ("package.json files", ("npm files", "*.json")),
            _ => ("requirements files", ("Requirements files", "*.txt")),
        };
        for p in open_files(self.hwnd, &format!("Choose {label}"), &[types, ("All files", "*.*")], true) {
            list_add(kind.inputs, &p);
        }
    }

    fn command(&self, id: usize, code: u32, control: HWND) {
        match code {
            EN_CHANGE => {
                if self.shared.changed(control, false) == Some("bundle") {
                    self.suggest_samples();
                }
                return;
            }
            EN_SETFOCUS | BN_SETFOCUS | LBN_SETFOCUS => return self.page().reveal(control),
            BN_CLICKED => {}
            _ => return,
        }
        match id {
            ADD_FILE => self.add_inputs(),
            REMOVE_FILE => list_remove_selected(self.kind().inputs),
            ADVANCED => {
                self.page().toggle_advanced(control);
                self.layout();
            }
            DOWNLOAD => self.run_collect(),
            MAKE_ZIP => self.make_zip(),
            OPEN_RESULT => self.open_result(),
            OPEN_REPORT => self.open_report(),
            UPLOAD => self.run_upload(),
            CHECK => self.run_verify(),
            STOP => self.stop_job(),
            CLEAR => log_clear(self.log),
            PICK_OUT => self.pick_into("out", "Folder to download into"),
            PICK_BUNDLE => self.pick_into("bundle", "Folder created by Step 1"),
            PICK_SAMPLES => self.pick_into("samples", "The _samples folder"),
            PICK_MVN => self.pick_tool("mvn_cmd", "mvn"),
            PICK_GRADLE => self.pick_tool("gradle_cmd", "gradle"),
            _ => drop(self.shared.changed(control, true)), // 체크 상자
        }
    }
}

/// 테스트는 사용자의 화면에 탐색기 창을 띄우지 않는다. 탐색기를 여는 곳은 모두 이것을 본다.
fn explorer_allowed() -> bool {
    std::env::var_os("SNEAKERNET_NO_EXPLORER").is_none()
}

fn open_folder(folder: &Path) {
    if folder.is_dir() && explorer_allowed() {
        win::open(folder);
    }
}

// ------------------------------------------------------------------------------ 창

/// 글자색: 회색 설명은 GWLP_USERDATA 로 표시해 둔다
unsafe fn paint_static(dc: WPARAM, control: LPARAM) -> LRESULT {
    // SAFETY: 시스템이 준 DC 와 창
    unsafe {
        SetBkMode(dc as HDC, TRANSPARENT as i32);
        if GetWindowLongPtrW(control as HWND, GWLP_USERDATA) == page::HINT {
            SetTextColor(dc as HDC, rgb(HINT_COLOR));
        }
        GetSysColorBrush(COLOR_BTNFACE) as LRESULT
    }
}

unsafe extern "system" fn main_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: 메시지마다 정해진 형식의 인자를 시스템이 준다
    unsafe {
        match msg {
            WM_COMMAND => drop(with_app(|a| a.command(w & 0xffff, (w >> 16) as u32 & 0xffff, l as HWND))),
            WM_SIZE if w as u32 != SIZE_MINIMIZED => drop(with_app(App::layout)),
            WM_TIMER => drop(with_app(App::drain)),
            WM_NOTIFY if (*(l as *const NMHDR)).code == TCN_SELCHANGE => drop(with_app(App::layout)),
            WM_DRAWITEM => drop(with_app(|a| a.draw_tab(&*(l as *const DRAWITEMSTRUCT)))),
            WM_CTLCOLORSTATIC => return paint_static(w, l),
            WM_GETMINMAXINFO => {
                let dpi = windows_sys::Win32::UI::HiDpi::GetDpiForSystem() as i32;
                let limits = &mut *(l as *mut MINMAXINFO);
                limits.ptMinTrackSize = POINT { x: 760 * dpi / 96, y: 600 * dpi / 96 };
                limits.ptMaxTrackSize.y = 10000; // 사용 안내의 그림을 그릴 때 화면보다 큰 창으로 전체를 보인다
            }
            WM_CLOSE => drop(with_app(App::close)),
            WM_QUERYENDSESSION => return 1,
            WM_DESTROY => PostQuitMessage(0),
            _ => return DefWindowProcW(hwnd, msg, w, l),
        }
        0
    }
}

unsafe extern "system" fn page_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let with_page = |f: &dyn Fn(&Page)| {
        with_app(|a| a.kinds.iter().flat_map(|k| &k.pages).find(|p| p.hwnd == hwnd).map(f));
    };
    // SAFETY: 위와 같다
    unsafe {
        match msg {
            WM_VSCROLL => with_page(&|p| p.on_scroll((w & 0xffff) as i32)),
            WM_MOUSEWHEEL => with_page(&|p| p.on_wheel((w >> 16) as i16 as i32)),
            WM_COMMAND => return SendMessageW(GetParent(hwnd), msg, w, l),
            WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => return paint_static(w, l),
            _ => return DefWindowProcW(hwnd, msg, w, l),
        }
        0
    }
}

fn register(class: &str, proc: WNDPROC) {
    let class = wide(class);
    // SAFETY: 이름은 호출하는 동안 살아 있다 (시스템이 복사한다)
    unsafe {
        let mut c: WNDCLASSW = std::mem::zeroed();
        c.lpfnWndProc = proc;
        c.hInstance = GetModuleHandleW(null());
        c.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        c.hIcon = LoadIconW(null_mut(), IDI_APPLICATION);
        c.hbrBackground = (COLOR_BTNFACE + 1) as usize as HBRUSH;
        c.lpszClassName = class.as_ptr();
        RegisterClassW(&c);
    }
}

fn main() -> ExitCode {
    if std::env::args_os().len() > 1 {
        win::use_parent_console();
        return sneakernet::cli_main();
    }
    show_window();
    ExitCode::SUCCESS
}

fn show_window() {
    // 수집 결과가 옆에 있으면(반입 zip) Step 2 부터 연다
    let bundle = files::find_bundle(&files::here());
    let step = if bundle.is_some() { 2 } else { 1 };

    register("SneakernetMain", Some(main_proc));
    register(page::CLASS, Some(page_proc));
    // SAFETY: 창을 만들고 메시지를 돌리는 표준 순서
    unsafe {
        CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
        LoadLibraryW(wide("Msftedit.dll").as_ptr());
        InitCommonControlsEx(&INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_STANDARD_CLASSES | ICC_TAB_CLASSES,
        });
        let look: &'static Look = Box::leak(Box::new(Look::new()));
        let mut area: RECT = std::mem::zeroed();
        SystemParametersInfoW(SPI_GETWORKAREA, 0, (&raw mut area).cast(), 0);
        let width = look.px(900).min(area.right - area.left);
        let height = look.px(920).min(area.bottom - area.top);
        let title = wide(&format!(
            "sneakernet {} - bring Maven / Gradle, npm, Python, Ubuntu packages and Docker images into an air-gapped Nexus",
            files::version_text()
        ));
        let hwnd = CreateWindowExW(
            WS_EX_CONTROLPARENT,
            wide("SneakernetMain").as_ptr(),
            title.as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            area.left + (area.right - area.left - width) / 2,
            area.top + (area.bottom - area.top - height) / 2,
            width,
            height,
            null_mut(),
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        );
        let app = App::build(hwnd, look);
        if let Some(folder) = &bundle {
            app.set_bundle(&folder.display().to_string());
        }
        if step > 1 {
            // 들어 있는 종류의 탭에서 그 Step 을 연다
            let wanted = bundle.as_deref().map(files::bundle_kind).unwrap_or("maven");
            let index = app.kinds.iter().position(|k| k.name == wanted).unwrap_or(0);
            send(app.kind_tabs, TCM_SETCURSEL, index, 0);
            let kind = &app.kinds[index];
            send(kind.steps, TCM_SETCURSEL, step.min(kind.pages.len()) - 1, 0);
        }
        APP.with(|a| drop(a.set(app)));
        with_app(App::layout);
        SetTimer(hwnd, 1, 100, None);
        ShowWindow(hwnd, SW_SHOWDEFAULT);
        let mut m: MSG = std::mem::zeroed();
        while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
            if IsDialogMessageW(hwnd, &m) == 0 {
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
    }
}
