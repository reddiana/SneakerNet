//! Win32 호출을 감싼 것들. unsafe 는 되도록 이 파일과 창 프로시저에만 둔다.

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};


use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::Com::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::UI::Controls::Dialogs::*;
use windows_sys::Win32::UI::Controls::EM_REPLACESEL;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub use windows_sys::Win32::Foundation::{HWND, RECT};

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn from_wide(s: &[u16]) -> String {
    String::from_utf16_lossy(&s[..s.iter().position(|&c| c == 0).unwrap_or(s.len())])
}

/// 0xRRGGBB → COLORREF
pub const fn rgb(c: u32) -> u32 {
    (c >> 16) & 0xff | c & 0xff00 | (c & 0xff) << 16
}

pub fn send(hwnd: HWND, msg: u32, w: usize, l: isize) -> isize {
    // SAFETY: 포인터를 넘기는 곳은 호출이 끝날 때까지 살아 있는 버퍼를 쓴다 (이 파일의 함수들)
    unsafe { SendMessageW(hwnd, msg, w, l) }
}

pub fn text(hwnd: HWND) -> String {
    // SAFETY: 길이만큼 잡은 버퍼에 받는다
    unsafe {
        let mut buf = vec![0u16; GetWindowTextLengthW(hwnd) as usize + 1];
        GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        from_wide(&buf)
    }
}

pub fn set_text(hwnd: HWND, text: &str) {
    let text = wide(&text.replace("\r\n", "\n").replace('\n', "\r\n"));
    // SAFETY: 0 으로 끝나는 문자열
    unsafe { SetWindowTextW(hwnd, text.as_ptr()) };
}

pub fn checked(hwnd: HWND) -> bool {
    send(hwnd, BM_GETCHECK, 0, 0) == 1
}

pub fn enable(hwnd: HWND, on: bool) {
    // SAFETY: hwnd 는 이 프로그램이 만든 창
    unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow(hwnd, on as i32) };
}

pub fn show(hwnd: HWND, on: bool) {
    // SAFETY: 위와 같다
    unsafe { ShowWindow(hwnd, if on { SW_SHOWNA } else { SW_HIDE }) };
}

pub fn place(hwnd: HWND, x: i32, y: i32, w: i32, h: i32) {
    // SAFETY: 위와 같다
    unsafe { SetWindowPos(hwnd, null_mut(), x, y, w.max(0), h.max(0), SWP_NOZORDER | SWP_NOACTIVATE) };
}

pub fn client(hwnd: HWND) -> (i32, i32) {
    let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    // SAFETY: r 은 살아 있는 버퍼
    unsafe { GetClientRect(hwnd, &mut r) };
    (r.right, r.bottom)
}

pub fn create(class: &str, text: &str, style: u32, ex: u32, parent: HWND, id: usize) -> HWND {
    let (class, text) = (wide(class), wide(text));
    let style = style | WS_CHILD;
    // SAFETY: 문자열은 0 으로 끝나고 parent 는 살아 있는 창
    let hwnd = unsafe {
        let module = GetModuleHandleW(null());
        CreateWindowExW(ex, class.as_ptr(), text.as_ptr(), style, 0, 0, 0, 0, parent, id as HMENU, module, null())
    };
    assert!(!hwnd.is_null(), "창을 만들지 못했습니다: {}", String::from_utf16_lossy(&class));
    hwnd
}

/// 목록의 줄들과 고른 줄 지우기
pub fn list_items(list: HWND) -> Vec<String> {
    let count = send(list, LB_GETCOUNT, 0, 0).max(0) as usize;
    let item = |i: usize| {
        let mut buf = vec![0u16; send(list, LB_GETTEXTLEN, i, 0).max(0) as usize + 1];
        send(list, LB_GETTEXT, i, buf.as_mut_ptr() as isize);
        from_wide(&buf)
    };
    (0..count).map(item).collect()
}

pub fn list_add(list: HWND, item: &str) {
    send(list, LB_ADDSTRING, 0, wide(item).as_ptr() as isize);
}

pub fn list_remove_selected(list: HWND) {
    for i in (0..send(list, LB_GETCOUNT, 0, 0).max(0) as usize).rev() {
        if send(list, LB_GETSEL, i, 0) > 0 {
            send(list, LB_DELETESTRING, i, 0);
        }
    }
}

// ------------------------------------------------------------------------------ 글꼴과 크기

pub struct Look {
    pub dpi: i32,
    pub font: HFONT,
    pub bold: HFONT,
    pub mono: HFONT,
}

impl Look {
    pub fn new() -> Look {
        // SAFETY: 크기를 적은 구조체를 넘긴다
        unsafe {
            let dpi = windows_sys::Win32::UI::HiDpi::GetDpiForSystem() as i32;
            let mut m: NONCLIENTMETRICSW = std::mem::zeroed();
            m.cbSize = size_of::<NONCLIENTMETRICSW>() as u32;
            SystemParametersInfoW(SPI_GETNONCLIENTMETRICS, m.cbSize, (&raw mut m).cast(), 0);
            let font = CreateFontIndirectW(&m.lfMessageFont);
            let mut bold = m.lfMessageFont;
            bold.lfWeight = FW_BOLD as i32;
            let mut mono = m.lfMessageFont;
            mono.lfHeight = -(10 * dpi / 72);
            mono.lfWeight = FW_NORMAL as i32;
            mono.lfFaceName = [0; 32];
            for (to, from) in mono.lfFaceName.iter_mut().zip("Consolas".encode_utf16()) {
                *to = from;
            }
            Look { dpi, font, bold: CreateFontIndirectW(&bold), mono: CreateFontIndirectW(&mono) }
        }
    }

    pub fn px(&self, n: i32) -> i32 {
        n * self.dpi / 96
    }

    /// 글의 크기. width 를 주면 그 너비에서 줄바꿈한 높이.
    pub fn measure(&self, text: &str, font: HFONT, width: Option<i32>) -> (i32, i32) {
        let mut t: Vec<u16> = text.encode_utf16().collect();
        let mut r = RECT { left: 0, top: 0, right: width.unwrap_or(0), bottom: 0 };
        let wrap = if width.is_some() { DT_WORDBREAK } else { 0 };
        // SAFETY: 화면 DC 를 얻어 글꼴을 되돌리고 놓는다
        unsafe {
            let dc = GetDC(null_mut());
            let old = SelectObject(dc, font);
            DrawTextW(dc, t.as_mut_ptr(), t.len() as i32, &mut r, DT_CALCRECT | DT_NOPREFIX | DT_EXPANDTABS | wrap);
            SelectObject(dc, old);
            ReleaseDC(null_mut(), dc);
        }
        (r.right, r.bottom)
    }
}

// ------------------------------------------------------------------------------ 로그창 (RichEdit)
// richedit.h 의 것 (windows-sys 에 없다)

pub const EM_EXLIMITTEXT: u32 = WM_USER + 53;
const EM_EXSETSEL: u32 = WM_USER + 55;
const EM_SETCHARFORMAT: u32 = WM_USER + 68;
const SCF_SELECTION: usize = 1;
const CFM_COLOR: u32 = 0x4000_0000;
const CFE_AUTOCOLOR: u32 = 0x4000_0000;

#[repr(C)]
struct CharRange {
    min: i32,
    max: i32,
}

#[repr(C)]
#[derive(Default)]
struct CharFormat {
    size: u32,
    mask: u32,
    effects: u32,
    height: i32,
    offset: i32,
    color: u32,
    charset: u8,
    pitch: u8,
    face: [u16; 32],
}

pub fn log_append(log: HWND, text: &str, color: Option<u32>) {
    let end = CharRange { min: -1, max: -1 };
    send(log, EM_EXSETSEL, 0, &raw const end as isize);
    let mut f = CharFormat { size: size_of::<CharFormat>() as u32, mask: CFM_COLOR, ..Default::default() };
    match color {
        Some(c) => f.color = rgb(c),
        None => f.effects = CFE_AUTOCOLOR,
    }
    send(log, EM_SETCHARFORMAT, SCF_SELECTION, &raw const f as isize);
    send(log, EM_REPLACESEL, 0, wide(text).as_ptr() as isize);
    send(log, WM_VSCROLL, SB_BOTTOM as usize, 0);
}

pub fn log_clear(log: HWND) {
    set_text(log, "");
}

// ------------------------------------------------------------------------------ 대화 상자

pub fn message(owner: HWND, text: &str, style: MESSAGEBOX_STYLE) -> i32 {
    // SAFETY: 0 으로 끝나는 문자열
    unsafe { MessageBoxW(owner, wide(text).as_ptr(), wide("sneakernet").as_ptr(), style) }
}

/// [("Build files", "*.xml;*.pom")] → 파일 대화 상자의 필터
fn filter(types: &[(&str, &str)]) -> Vec<u16> {
    types.iter().flat_map(|(name, pattern)| [wide(name), wide(pattern)]).flatten().chain([0]).collect()
}

fn file_dialog(owner: HWND, title: &str, types: &[(&str, &str)], dir: Option<&Path>, name: &str, flags: u32, save: bool) -> Option<Vec<u16>> {
    let mut buf = vec![0u16; 65536];
    for (to, from) in buf.iter_mut().zip(name.encode_utf16()) {
        *to = from;
    }
    let (title, filter, ext) = (wide(title), filter(types), wide("zip"));
    let dir = dir.map(|d| wide(&d.display().to_string()));
    // SAFETY: 모든 버퍼가 호출이 끝날 때까지 살아 있다
    let ok = unsafe {
        let mut o: OPENFILENAMEW = std::mem::zeroed();
        o.lStructSize = size_of::<OPENFILENAMEW>() as u32;
        o.hwndOwner = owner;
        o.lpstrFilter = filter.as_ptr();
        o.lpstrFile = buf.as_mut_ptr();
        o.nMaxFile = buf.len() as u32;
        o.lpstrInitialDir = dir.as_ref().map_or(null(), |d| d.as_ptr());
        o.lpstrTitle = title.as_ptr();
        o.Flags = flags | OFN_EXPLORER | OFN_NOCHANGEDIR | OFN_HIDEREADONLY;
        if save {
            o.lpstrDefExt = ext.as_ptr();
            GetSaveFileNameW(&mut o) != 0
        } else {
            GetOpenFileNameW(&mut o) != 0
        }
    };
    ok.then_some(buf)
}

/// 고른 파일들. 여러 개면 버퍼에 폴더, 파일 이름들이 0 으로 나뉘어 들어 있다.
pub fn open_files(owner: HWND, title: &str, types: &[(&str, &str)], many: bool) -> Vec<String> {
    let flags = OFN_FILEMUSTEXIST | if many { OFN_ALLOWMULTISELECT } else { 0 };
    let Some(buf) = file_dialog(owner, title, types, None, "", flags, false) else { return Vec::new() };
    let mut parts = buf.split(|&c| c == 0).take_while(|p| !p.is_empty()).map(String::from_utf16_lossy);
    let first = parts.next().unwrap_or_default();
    let rest: Vec<String> = parts.map(|name| Path::new(&first).join(name).display().to_string()).collect();
    if rest.is_empty() { vec![first] } else { rest }
}

pub fn save_file(owner: HWND, title: &str, dir: &Path, name: &str) -> Option<PathBuf> {
    let types = [("Zip file", "*.zip")];
    file_dialog(owner, title, &types, Some(dir), name, OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST, true).map(|b| from_wide(&b).into())
}

/// 폴더 고르기 (탐색기 모양의 IFileOpenDialog). COM 인터페이스 정의가 windows-sys 에 없어 vtable 의 번호로 부른다.
pub fn pick_folder(owner: HWND, title: &str, start: Option<&Path>) -> Option<PathBuf> {
    const CLSID: windows_sys::core::GUID = windows_sys::core::GUID::from_u128(0xdc1c5a9c_e88a_4dde_a5a1_60f82a20aef7);
    const IID_DIALOG: windows_sys::core::GUID = windows_sys::core::GUID::from_u128(0xd57c7288_d4ad_4768_be02_9d969532d960);
    const IID_ITEM: windows_sys::core::GUID = windows_sys::core::GUID::from_u128(0x43826d1e_e718_42ee_bc55_a1e261c37bfe);
    type Object = *mut c_void;
    /// vtable 의 n 번째 함수
    unsafe fn method(object: Object, n: usize) -> *const c_void {
        // SAFETY: COM 개체의 첫 필드는 함수 포인터 표를 가리킨다
        unsafe { *(*(object as *const *const *const c_void)).add(n) }
    }
    type Release = unsafe extern "system" fn(Object) -> u32;
    type One = unsafe extern "system" fn(Object, *const c_void) -> i32;
    type Number = unsafe extern "system" fn(Object, u32) -> i32;
    type Name = unsafe extern "system" fn(Object, u32, *mut *mut u16) -> i32;
    // SAFETY: 번호와 형식은 shobjidl_core.h 의 IFileDialog / IShellItem 순서다. 받은 개체는 Release 로 놓는다.
    unsafe {
        let release = |o: Object| std::mem::transmute::<*const c_void, Release>(method(o, 2))(o);
        let mut dialog: Object = null_mut();
        if CoCreateInstance(&CLSID, null_mut(), CLSCTX_INPROC_SERVER, &IID_DIALOG, &mut dialog) < 0 {
            return None;
        }
        let call = |n: usize, arg: *const c_void| std::mem::transmute::<*const c_void, One>(method(dialog, n))(dialog, arg);
        std::mem::transmute::<*const c_void, Number>(method(dialog, 9))(dialog, FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM); // SetOptions
        let title = wide(title);
        call(17, title.as_ptr().cast()); // SetTitle
        if let Some(dir) = start.filter(|d| d.is_dir()) {
            let dir = wide(&dir.display().to_string());
            let mut item: Object = null_mut();
            if SHCreateItemFromParsingName(dir.as_ptr(), null_mut(), &IID_ITEM, &mut item) >= 0 {
                call(12, item); // SetFolder
                release(item);
            }
        }
        let mut picked = None;
        let mut item: Object = null_mut();
        // Show, GetResult
        if call(3, owner.cast_const()) >= 0 && call(20, (&raw mut item).cast()) >= 0 {
            let mut name: *mut u16 = null_mut();
            let get = std::mem::transmute::<*const c_void, Name>(method(item, 5)); // GetDisplayName
            if get(item, SIGDN_FILESYSPATH as u32, &mut name) >= 0 {
                picked = Some(PathBuf::from(take_string(name)));
            }
            release(item);
        }
        release(dialog);
        picked
    }
}

/// COM 이 준 문자열을 읽고 놓는다.
unsafe fn take_string(p: *mut u16) -> String {
    // SAFETY: p 는 0 으로 끝나는 문자열이고 CoTaskMemFree 로 놓아야 한다
    unsafe {
        let len = (0..).take_while(|&i| *p.add(i) != 0).count();
        let text = String::from_utf16_lossy(std::slice::from_raw_parts(p, len));
        CoTaskMemFree(p.cast());
        text
    }
}

/// 사용자의 '다운로드' 폴더 (위치를 옮겼을 수 있어 Windows 에 묻는다).
pub fn downloads_dir() -> PathBuf {
    let mut p: *mut u16 = null_mut();
    // SAFETY: 성공하면 p 에 문자열이 들어온다
    unsafe {
        if SHGetKnownFolderPath(&FOLDERID_Downloads, 0, null_mut(), &mut p) >= 0 && !p.is_null() {
            return take_string(p).into();
        }
    }
    PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default()).join("Downloads")
}

/// 폴더나 파일을 기본 프로그램으로 연다.
pub fn open(path: &Path) {
    let (verb, path) = (wide("open"), wide(&path.display().to_string()));
    // SAFETY: 0 으로 끝나는 문자열
    unsafe { ShellExecuteW(null_mut(), verb.as_ptr(), path.as_ptr(), null(), null(), SW_SHOWNORMAL) };
}

/// (연, 월, 일, 시, 분, 초)
pub fn now() -> (u16, u16, u16, u16, u16, u16) {
    // SAFETY: 구조체를 채워 준다
    let t = unsafe {
        let mut t = std::mem::zeroed();
        GetLocalTime(&mut t);
        t
    };
    (t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}

/// 화면용 exe 는 PowerShell 등에서 실행해도 콘솔이 없어 출력이 사라진다. 부른 쪽의 콘솔에 붙는다.
/// 파이프나 파일로 연결된 것(화면이 띄운 경우, 출력을 저장하는 경우)은 그대로 쓴다.
pub fn use_parent_console() {
    use std::os::windows::io::IntoRawHandle;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::Console::*;
    let wanted = [(STD_INPUT_HANDLE, "CONIN$"), (STD_OUTPUT_HANDLE, "CONOUT$"), (STD_ERROR_HANDLE, "CONOUT$")];
    // SAFETY: 표준 핸들을 읽고 바꾼다. 다른 스레드가 생기기 전에 부른다
    unsafe {
        let before = wanted.map(|(id, name)| (id, name, GetStdHandle(id)));
        let missing = |h: HANDLE| matches!(h as isize, 0 | -1);
        if !before.iter().any(|b| missing(b.2)) || AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
            return;
        }
        for (id, name, handle) in before {
            if !missing(handle) {
                SetStdHandle(id, handle); // AttachConsole 이 파일로 연결된 것까지 콘솔로 바꿔 놓는다
            } else if let Ok(console) = std::fs::OpenOptions::new().read(true).write(true).open(name) {
                SetStdHandle(id, console.into_raw_handle() as _);
            }
        }
    }
}
