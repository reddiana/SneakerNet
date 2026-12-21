//! Step 탭 하나의 내용: 라벨 + 입력란 + 회색 설명을 위에서 아래로 놓고, 창에 다 들어가지 않으면 세로로 스크롤한다.

use std::cell::{Cell, RefCell};
use std::ptr::null_mut;

use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::SystemServices::{SS_CENTERIMAGE, SS_NOPREFIX};
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::win::*;

pub const CLASS: &str = "SneakernetPage";
/// 회색 설명 표시 (GWLP_USERDATA)
pub const HINT: isize = 1;

enum Item {
    /// 페이지 전체 너비의 글
    Wide(HWND),
    /// 입력란 자리의 글 (줄바꿈)
    Note(HWND),
    /// 입력란, 높이, 오른쪽에 쌓는 단추들
    Field(HWND, i32, Vec<HWND>),
    /// 가로로 나란히 (너비, 남는 자리를 채우는가)
    Line(Vec<(HWND, i32, bool)>),
}

struct Row {
    label: Option<HWND>,
    item: Item,
    indent: i32,
    gap: i32, // 아래 여백
    advanced: bool,
}

pub struct Page {
    pub hwnd: HWND,
    look: &'static Look,
    rows: RefCell<Vec<Row>>,
    label_width: Cell<i32>,
    advanced: Cell<bool>, // 지금 만드는 행이 advanced options 안인가
    open: Cell<bool>,
    group: Cell<HWND>,
    offset: Cell<i32>,
    height: Cell<i32>,
}

impl Page {
    pub fn new(parent: HWND, look: &'static Look) -> Page {
        let style = WS_VSCROLL | WS_CLIPCHILDREN;
        Page {
            hwnd: create(CLASS, "", style, WS_EX_CONTROLPARENT, parent, 0),
            look,
            rows: RefCell::default(),
            label_width: Cell::new(0),
            advanced: Cell::new(false),
            open: Cell::new(false),
            group: Cell::new(null_mut()),
            offset: Cell::new(0),
            height: Cell::new(0),
        }
    }

    // ------------------------------------------------------------------ 만들기

    fn control(&self, class: &str, text: &str, style: u32, ex: u32, id: usize) -> HWND {
        let hwnd = create(class, text, style | WS_VISIBLE, ex, self.hwnd, id);
        send(hwnd, WM_SETFONT, self.look.font as usize, 0);
        hwnd
    }

    fn row(&self, label: Option<HWND>, item: Item, indent: i32, gap: i32) {
        self.rows.borrow_mut().push(Row { label, item, indent, gap, advanced: self.advanced.get() });
    }

    fn label(&self, text: &str) -> HWND {
        let (w, _) = self.look.measure(text, self.look.font, None);
        self.label_width.set(self.label_width.get().max(w));
        self.control("STATIC", text, SS_NOPREFIX, 0, 0)
    }

    pub fn text(&self, text: &str) {
        let hwnd = self.control("STATIC", text, SS_NOPREFIX, 0, 0);
        self.row(None, Item::Wide(hwnd), 0, 10);
    }

    fn note(&self, text: &str, indent: i32, gap: i32) {
        let hwnd = self.control("STATIC", text, SS_NOPREFIX, 0, 0);
        // SAFETY: 방금 만든 창에 표시를 남긴다
        unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, HINT) };
        self.row(None, Item::Note(hwnd), indent, gap);
    }

    pub fn hint(&self, text: &str) {
        self.note(text, 0, 8);
    }

    fn edit(&self, value: &str, style: u32) -> HWND {
        let hwnd = self.control("EDIT", "", WS_TABSTOP | style, WS_EX_CLIENTEDGE, 0);
        send(hwnd, EM_SETLIMITTEXT, 0, 0); // 붙여 넣는 좌표가 수백 개일 수 있다
        set_text(hwnd, value);
        hwnd
    }

    pub fn button(&self, text: &str, id: usize) -> HWND {
        self.control("BUTTON", text, WS_TABSTOP | (BS_PUSHBUTTON | BS_NOTIFY) as u32, 0, id)
    }

    /// 라벨 + 한 줄 입력란 + 설명. browse 는 "Choose..." 단추의 번호.
    pub fn field(&self, label: &str, value: &str, hint: &str, browse: Option<usize>, password: bool) -> HWND {
        let label = self.label(label);
        let edit = self.edit(value, (ES_AUTOHSCROLL | if password { ES_PASSWORD } else { 0 }) as u32);
        let side = browse.map(|id| self.button("Choose...", id)).into_iter().collect();
        self.row(Some(label), Item::Field(edit, self.look.px(24), side), 0, 2);
        self.hint(hint);
        edit
    }

    /// 라벨 + 여러 줄 입력란 + 설명
    pub fn lines(&self, label: &str, value: &str, count: i32, hint: &str) -> HWND {
        let label = self.label(label);
        let style = (ES_MULTILINE | ES_WANTRETURN | ES_AUTOVSCROLL | ES_AUTOHSCROLL) as u32 | WS_VSCROLL;
        let edit = self.edit(value, style);
        send(edit, WM_SETFONT, self.look.mono as usize, 0);
        let (_, line) = self.look.measure("X", self.look.mono, None);
        self.row(Some(label), Item::Field(edit, line * count + self.look.px(8), Vec::new()), 0, 2);
        self.hint(hint);
        edit
    }

    /// 라벨 + 파일 목록 + Add / Remove 단추 + 설명
    pub fn files(&self, label: &str, hint: &str, add: usize, remove: usize) -> HWND {
        let label = self.label(label);
        let style = WS_TABSTOP | WS_VSCROLL | (LBS_EXTENDEDSEL | LBS_NOINTEGRALHEIGHT | LBS_NOTIFY) as u32;
        let list = self.control("LISTBOX", "", style, WS_EX_CLIENTEDGE, 0);
        let side = vec![self.button("Add file...", add), self.button("Remove", remove)];
        self.row(Some(label), Item::Field(list, self.look.px(56), side), 0, 2);
        self.hint(hint);
        list
    }

    fn check_box(&self, text: &str, on: bool) -> (HWND, i32) {
        let hwnd = self.control("BUTTON", text, WS_TABSTOP | (BS_AUTOCHECKBOX | BS_NOTIFY) as u32, 0, 0);
        send(hwnd, BM_SETCHECK, on as usize, 0);
        (hwnd, self.look.measure(text, self.look.font, None).0 + self.look.px(24))
    }

    pub fn check(&self, text: &str, on: bool, hint: &str) -> HWND {
        let (hwnd, width) = self.check_box(text, on);
        self.row(None, Item::Line(vec![(hwnd, width, false)]), 0, 2);
        if !hint.is_empty() {
            self.note(hint, 22, 5);
        }
        hwnd
    }

    /// 라벨 + 나란히 놓인 체크 상자들
    pub fn checks(&self, label: &str, items: &[(String, bool)], hint: &str) -> Vec<HWND> {
        let label = self.label(label);
        let boxes: Vec<(HWND, i32, bool)> =
            items.iter().map(|(text, on)| self.check_box(text, *on)).map(|(h, w)| (h, w, false)).collect();
        let found = boxes.iter().map(|b| b.0).collect();
        self.row(Some(label), Item::Line(boxes), 0, 2);
        self.hint(hint);
        found
    }

    fn button_width(&self, text: &str) -> i32 {
        (self.look.measure(text, self.look.font, None).0 + self.look.px(22)).max(self.look.px(80))
    }

    /// 나란히 놓인 단추들
    pub fn buttons(&self, items: &[(&str, usize)]) -> Vec<HWND> {
        let made: Vec<(HWND, i32, bool)> =
            items.iter().map(|(text, id)| (self.button(text, *id), self.button_width(text), false)).collect();
        let found = made.iter().map(|b| b.0).collect();
        self.row(None, Item::Line(made), 0, 4);
        found
    }

    /// 한 줄에 "글 [입력란]" 여러 개. 너비가 0 이면 남는 자리를 채운다. browse 는 줄 끝의 "Choose..." 단추.
    pub fn inline(&self, items: &[(&str, &str, i32)], browse: Option<usize>) -> Vec<HWND> {
        let mut line = Vec::new();
        let mut edits = Vec::new();
        for (text, value, width) in items {
            let label = self.control("STATIC", text, SS_NOPREFIX | SS_CENTERIMAGE, 0, 0);
            line.push((label, self.look.measure(text, self.look.font, None).0 + self.look.px(2), false));
            let edit = self.edit(value, ES_AUTOHSCROLL as u32);
            line.push((edit, self.look.px(*width), *width == 0));
            edits.push(edit);
        }
        line.extend(browse.map(|id| (self.button("Choose...", id), self.button_width("Choose..."), false)));
        self.row(None, Item::Line(line), 0, 3);
        edits
    }

    /// "Show advanced options" 단추. 이 뒤부터 end_advanced 까지 만든 행은 그 단추로 여닫는다.
    pub fn begin_advanced(&self, id: usize) {
        self.buttons(&[("Show advanced options", id)]);
        let title = "Advanced options (the defaults are fine for most cases)";
        self.group.set(self.control("BUTTON", title, BS_GROUPBOX as u32, WS_EX_TRANSPARENT, 0));
        self.advanced.set(true);
    }

    pub fn end_advanced(&self) {
        self.advanced.set(false);
    }

    // ------------------------------------------------------------------ 놓기

    /// button 은 여닫는 단추
    pub fn toggle_advanced(&self, button: HWND) {
        self.open.set(!self.open.get());
        set_text(button, if self.open.get() { "Hide advanced options" } else { "Show advanced options" });
    }

    /// 너비 width 에 맞춰 놓고 필요한 높이를 돌려준다.
    pub fn layout(&self, width: i32) -> i32 {
        let px = |n| self.look.px(n);
        let pad = px(12);
        let left = pad + self.label_width.get() + px(12);
        let side_width = px(92);
        let right = width - pad;
        let field_right = right - side_width - px(6);
        let line_height = px(24);
        let mut y = px(8) - self.offset.get();
        let mut frame: Option<(i32, i32)> = None; // advanced options 틀의 위, 아래 (0 이면 아직 끝나지 않음)
        let wrapped = |hwnd: HWND, x: i32, y: i32, max: i32| {
            let w = (right - x).min(max).max(px(120));
            let (_, h) = self.look.measure(&text(hwnd).replace("\r\n", "\n"), self.look.font, Some(w));
            place(hwnd, x, y, w, h);
            h
        };
        for row in self.rows.borrow().iter() {
            let hidden = row.advanced && !self.open.get();
            if row.advanced && !hidden && frame.is_none() {
                frame = Some((y, 0));
                y += px(24);
            }
            if let Some((_, bottom)) = frame.as_mut().filter(|_| !row.advanced)
                && *bottom == 0
            {
                *bottom = y; // 틀이 끝난 뒤의 첫 행
                y += px(8);
            }
            let inside = if row.advanced { px(12) } else { 0 };
            let x = left + inside + px(row.indent);
            let mut height = 0;
            if let Some(label) = row.label {
                let (_, h) = self.look.measure(&text(label).replace("\r\n", "\n"), self.look.font, Some(self.label_width.get()));
                place(label, pad, y + px(4), self.label_width.get() + px(4), h);
                height = h + px(4);
            }
            let set = |hwnd: HWND| {
                if row.advanced {
                    show(hwnd, !hidden);
                }
            };
            match &row.item {
                Item::Wide(hwnd) => height = height.max(wrapped(*hwnd, pad, y, px(860))),
                Item::Note(hwnd) => {
                    set(*hwnd);
                    if !hidden {
                        height = height.max(wrapped(*hwnd, x, y, px(720)));
                    }
                }
                Item::Field(hwnd, h, side) => {
                    place(*hwnd, x, y, field_right - x, *h);
                    for (i, b) in side.iter().enumerate() {
                        place(*b, field_right + px(6), y - px(1) + i as i32 * px(28), side_width, px(26));
                    }
                    height = height.max(*h).max(side.len() as i32 * px(28));
                }
                Item::Line(items) => {
                    let gap = px(8);
                    let fixed: i32 = items.iter().filter(|i| !i.2).map(|i| i.1 + gap).sum();
                    let stretch = (right - inside - x - fixed - gap).max(px(60));
                    let mut at = x;
                    for (hwnd, w, fill) in items {
                        set(*hwnd);
                        let w = if *fill { stretch } else { *w };
                        if !hidden {
                            place(*hwnd, at, y, w, line_height + px(1));
                        }
                        at += w + gap;
                    }
                    height = height.max(line_height + px(1));
                }
            }
            if !hidden {
                y += height + px(row.gap);
            }
        }
        if !self.group.get().is_null() {
            show(self.group.get(), self.open.get());
            if let Some((top, bottom)) = frame {
                place(self.group.get(), left, top, right - left, bottom - top);
            }
        }
        let total = y + self.offset.get() + px(6);
        self.height.set(total);
        total
    }

    /// 보이는 높이가 view 일 때 스크롤바를 맞춘다. 스크롤바가 생기면 너비가 줄어 다시 놓는다.
    pub fn fit(&self) {
        let (_, view) = client(self.hwnd);
        let limit = |height: i32| (height - view).max(0);
        for _ in 0..2 {
            let (width, _) = client(self.hwnd);
            let height = self.layout(width);
            if self.offset.get() > limit(height) {
                self.offset.set(limit(height));
                self.layout(width);
            }
            let info = SCROLLINFO {
                cbSize: size_of::<SCROLLINFO>() as u32,
                fMask: SIF_PAGE | SIF_RANGE | SIF_POS,
                nMin: 0,
                nMax: height - 1,
                nPage: view as u32,
                nPos: self.offset.get(),
                nTrackPos: 0,
            };
            // SAFETY: 살아 있는 창과 구조체
            unsafe { SetScrollInfo(self.hwnd, SB_VERT, &info, 1) };
            if client(self.hwnd).0 == width {
                break;
            }
        }
        // SAFETY: 위와 같다
        unsafe { RedrawWindow(self.hwnd, null_mut(), null_mut(), RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN) };
    }

    pub fn scroll_to(&self, offset: i32) {
        let (_, view) = client(self.hwnd);
        let offset = offset.clamp(0, (self.height.get() - view).max(0));
        let by = self.offset.replace(offset) - offset;
        if by == 0 {
            return;
        }
        // SAFETY: 살아 있는 창
        unsafe {
            ScrollWindowEx(self.hwnd, 0, by, null_mut(), null_mut(), null_mut(), null_mut(), SW_SCROLLCHILDREN | SW_INVALIDATE | SW_ERASE);
            SetScrollPos(self.hwnd, SB_VERT, offset, 1);
            UpdateWindow(self.hwnd);
        }
    }

    pub fn on_scroll(&self, code: i32) {
        let (step, view) = (self.look.px(40), client(self.hwnd).1);
        let now = self.offset.get();
        self.scroll_to(match code {
            SB_LINEUP => now - step,
            SB_LINEDOWN => now + step,
            SB_PAGEUP => now - view,
            SB_PAGEDOWN => now + view,
            SB_TOP => 0,
            SB_BOTTOM => i32::MAX / 2,
            SB_THUMBTRACK | SB_THUMBPOSITION => {
                // SAFETY: 구조체를 채워 준다
                unsafe {
                    let mut info: SCROLLINFO = std::mem::zeroed();
                    info.cbSize = size_of::<SCROLLINFO>() as u32;
                    info.fMask = SIF_TRACKPOS;
                    GetScrollInfo(self.hwnd, SB_VERT, &mut info);
                    info.nTrackPos
                }
            }
            _ => now,
        });
    }

    pub fn on_wheel(&self, delta: i32) {
        self.scroll_to(self.offset.get() - delta * self.look.px(80) / 120);
    }

    /// Tab 키로 옮겨 간 칸이 보이지 않으면 보이게 스크롤한다.
    pub fn reveal(&self, child: HWND) {
        let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        // SAFETY: 살아 있는 창과 버퍼
        unsafe {
            GetWindowRect(child, &mut r);
            MapWindowPoints(null_mut(), self.hwnd, (&raw mut r).cast(), 2);
        }
        let (_, view) = client(self.hwnd);
        let margin = self.look.px(12);
        if r.top < 0 {
            self.scroll_to(self.offset.get() + r.top - margin);
        } else if r.bottom > view {
            self.scroll_to(self.offset.get() + r.bottom - view + margin);
        }
    }
}
