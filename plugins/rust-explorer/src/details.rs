//! The details pane on the right of the file list: the selected item's icon, name and details (type, size, location and
//! date modified), with a Properties button at the bottom, like Windows Explorer's details pane. Toggled from the toolbar
//! (ui.rs `SIDE`); its state is remembered in %APPDATA%\rust-explorer\details-pane.
#![allow(unsafe_op_in_unsafe_fn)]
use super::*;
use super::ui::{pal, sc, ui_face};
use std::{cell::Cell, path::Path};
use windows_sys::Win32::{Graphics::Gdi::*, UI::Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent}};

const PROP_KEY: i32 = 7100; // hover / press easing key of the Properties button
const WM_MOUSELEAVE: u32 = 0x02A3; // not exported under the enabled features

const W_DIP: i32 = 300; // pane width
const MIN_W_DIP: i32 = 220; // narrowest the pane gets before the window is too narrow to show it
const LIST_MIN_DIP: i32 = 220; // the file list keeps at least this much width

thread_local! {
    static WND: Cell<isize> = const { Cell::new(0) };
    static ENABLED: Cell<bool> = const { Cell::new(false) };
    static HOVER: Cell<bool> = const { Cell::new(false) }; // the pointer rests on the Properties button
    static ICON: RefCell<Option<(i32, i32, isize)>> = const { RefCell::new(None) }; // (image index, px, HBITMAP) of the icon shown
}

fn marker() -> PathBuf { place_file().with_file_name("details-pane") }

/// Whether the details pane is switched on (the toolbar button's state).
pub(super) fn enabled() -> bool { ENABLED.with(|e| e.get()) }
/// The pane's window (null in the desktop process and unit tests).
pub(super) fn window() -> HWND { WND.with(|w| w.get() as HWND) }

/// `avail` pixels for the file list and the pane: the pane's width, or 0 while there is no room for both.
fn fit_width(avail: i32, want: i32, min: i32, list_min: i32) -> i32 {
    if avail < list_min + min { 0 } else { want.min(avail - list_min).max(min) }
}

/// Width the details pane takes from the client area, given the left navigation pane's width.
pub(super) fn pane_w(cw: i32, nw: i32) -> i32 {
    if !enabled() || desk() || WND.with(|w| w.get()) == 0 { return 0; }
    fit_width(cw - nw, sc(W_DIP), sc(MIN_W_DIP), sc(LIST_MIN_DIP))
}

pub(super) unsafe fn init(parent: HWND) {
    ENABLED.set(marker().exists());
    let inst = GetModuleHandleW(ptr::null());
    let h = CreateWindowExW(0, w("RxDetails").as_ptr(), ptr::null(), WS_CHILD | WS_VISIBLE, 0, 0, 0, 0, parent, 0 as _, inst, ptr::null());
    WND.with(|w| w.set(h as isize));
}

/// Shows or hides the pane, remembers the choice, and lays the window's children out again.
pub(super) unsafe fn toggle(h: HWND) {
    let on = !enabled();
    ENABLED.set(on);
    let m = marker();
    if on {
        if let Some(d) = m.parent() { let _ = fs::create_dir_all(d); }
        let _ = fs::write(&m, "");
    } else {
        let _ = fs::remove_file(&m);
    }
    let mut cr: RECT = std::mem::zeroed();
    GetClientRect(h, &mut cr);
    ui::layout_children(cr.right, cr.bottom);
    let chrome = ST.with_borrow(|st| st.tab);
    if !chrome.is_null() { InvalidateRect(chrome, ptr::null(), 0); } // the toolbar button lights up / goes dark
    refresh();
}

/// The selection, the listing or a folder size changed: repaint the details.
pub(super) fn refresh() {
    let h = window();
    if !h.is_null() && !desk() { unsafe { InvalidateRect(h, ptr::null(), 0); } }
}

/// A text field of the pane: (caption, value).
struct Field { cap: &'static str, val: String }

/// What the pane shows right now.
struct Info {
    path: PathBuf, // for the Properties button
    name: String,
    fields: Vec<Field>,
    icon: i32, // system image-list index; -1 = no icon
    can_props: bool,
}

fn type_label() -> &'static str { t!("Тип", "Type", ja: "種類", pt: "Tipo", zh: "类型", es: "Tipo", de: "Typ", tr: "Tür", tw: "類型", ko: "유형") }
fn size_label() -> &'static str { t!("Размер", "Size", ja: "サイズ", pt: "Tamanho", zh: "大小", es: "Tamaño", de: "Größe", fr: "Taille", tr: "Boyut", tw: "大小", ko: "크기") }
fn location_label() -> &'static str { t!("Расположение", "Location", ja: "場所", pt: "Local", zh: "位置", es: "Ubicación", de: "Speicherort", fr: "Emplacement", tr: "Konum", tw: "位置") }
fn modified_label() -> &'static str { t!("Дата изменения", "Date modified", ja: "更新日時", pt: "Data de modificação", zh: "修改日期", es: "Fecha de modificación", de: "Änderungsdatum", fr: "Date de modification", tr: "Değiştirilme tarihi", tw: "修改日期") }

/// "3 items selected" title when more than one row is selected.
fn selected_title(n: usize) -> String {
    tf!("Выбрано: {}", "{} items selected", ja: "{} 個の項目を選択", pt: "{} itens selecionados", zh: "已选择 {} 项", es: "{} elementos seleccionados", de: "{} Elemente ausgewählt", fr: "{} éléments sélectionnés", tr: "{} öğe seçildi", tw: "已選取 {} 個項目", n)
}

/// The folder that holds `path`, or "This PC" for a drive root (there is no parent folder above it).
fn location_of(path: &Path) -> String {
    path.parent().filter(|p| !p.as_os_str().is_empty()).map_or_else(|| pc_label().to_string(), |p| p.to_string_lossy().into_owned())
}

/// System image-list index of `path`; an item inside a .zip takes the archive's icon.
fn info_icon(path: &PathBuf, is_dir: bool) -> i32 {
    let idx = icon_of(path, is_dir);
    if idx >= 0 { idx } else { zipx::split_zip(path).map_or(-1, |(arc, _)| icon_of(&arc, false)) }
}

/// Reads the selection and the current folder into what the pane paints. Never call with ST borrowed.
fn snapshot() -> Info {
    let (list, dir, drive_view) = ST.with_borrow(|st| (st.list, st.dir.clone(), this_pc(&st.dir) && !ui::searching()));
    let mut sel: Vec<(String, bool, u64, u64, i32)> = vec![];
    let mut i = -1isize;
    loop {
        i = put(list, LVM_GETNEXTITEM, i as usize, LVNI_SELECTED as isize);
        if i < 0 { break; }
        let row = ST.with_borrow(|st| usize::try_from(i).ok().and_then(|k| st.rows.get(k)).filter(|r| !r.hdr).map(|r| (r.name.clone(), r.dir, r.size, r.time, r.icon)));
        if let Some(r) = row { sel.push(r); }
    }
    if drive_view {
        if sel.len() == 1 {
            let root = &sel[0].0;
            let (title, kind, cap) = ui::drive_info(root).unwrap_or_else(|| (root.clone(), "", None));
            let mut fields = vec![];
            if !kind.is_empty() { fields.push(Field { cap: type_label(), val: kind.to_string() }); }
            if let Some((_, total)) = cap { fields.push(Field { cap: size_label(), val: size_text(total) }); }
            fields.push(Field { cap: location_label(), val: pc_label().to_string() });
            return Info { path: PathBuf::from(root), name: title, fields, icon: if sel[0].4 >= 0 { sel[0].4 } else { info_icon(&PathBuf::from(root), true) }, can_props: true };
        }
        let name = if sel.is_empty() { pc_label().to_string() } else { selected_title(sel.len()) };
        return Info { path: PathBuf::from(THIS_PC), name, fields: vec![], icon: ui::stock_icon(SIID_DESKTOPPC), can_props: false };
    }
    if sel.len() == 1 {
        let (name, is_dir, size, time, icon) = &sel[0];
        let path = dir.join(name);
        let display = shown_name(name, false);
        let file = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or(display);
        let mut fields = vec![Field { cap: type_label(), val: type_text(name, *is_dir) }];
        if !*is_dir || *size > 0 { fields.push(Field { cap: size_label(), val: size_text(*size) }); }
        fields.push(Field { cap: location_label(), val: location_of(&path) });
        let date = date_text(*time);
        if !date.is_empty() { fields.push(Field { cap: modified_label(), val: date }); }
        return Info {
            path: path.clone(),
            name: file,
            fields,
            icon: if *icon >= 0 { *icon } else { info_icon(&path, *is_dir) },
            can_props: name != BIN && !in_zip() && !sh::is_portable(&dir),
        };
    }
    if sel.len() > 1 {
        let total: u64 = sel.iter().filter(|r| !r.1).map(|r| r.2).sum();
        let first = dir.join(&sel[0].0);
        let mut fields = vec![];
        if total > 0 { fields.push(Field { cap: size_label(), val: size_text(total) }); }
        return Info {
            path: dir,
            name: selected_title(sel.len()),
            fields,
            icon: if sel[0].4 >= 0 { sel[0].4 } else { info_icon(&first, sel[0].1) },
            can_props: false,
        };
    }
    // nothing selected: the current folder itself
    if this_pc(&dir) {
        return Info { path: dir, name: pc_label().to_string(), fields: vec![], icon: ui::stock_icon(SIID_DESKTOPPC), can_props: false };
    }
    let name = label(&dir);
    let zip_or_portable = in_zip() || sh::is_portable(&dir);
    let mut fields = vec![Field { cap: type_label(), val: type_text(&dir.to_string_lossy(), true) }];
    fields.push(Field { cap: location_label(), val: location_of(&dir) });
    if !zip_or_portable && !dir.to_string_lossy().starts_with(r"\\") {
        let date = fs::metadata(&dir).map(|m| date_text(m.last_write_time())).unwrap_or_default();
        if !date.is_empty() { fields.push(Field { cap: modified_label(), val: date }); }
    }
    Info { path: dir.clone(), name, fields, icon: info_icon(&dir, true), can_props: !zip_or_portable }
}

/// The built-in HBITMAP of image-list icon `icon` at `px` pixels (cached for the one shown, uncached in desk_icons).
unsafe fn icon_bmp(icon: i32, px: i32) -> HBITMAP {
    if icon < 0 { return ptr::null_mut(); }
    let hit = ICON.with_borrow(|c| c.as_ref().filter(|c| c.0 == icon && c.1 == px).map(|c| c.2));
    if let Some(b) = hit { return b as HBITMAP; }
    let b = desk_icons::icon_hbitmap(icon, px) as isize;
    ICON.with_borrow_mut(|c| {
        if let Some((_, _, old)) = c.take() { if old != 0 { DeleteObject(old as HGDIOBJ); } }
        *c = Some((icon, px, b));
    });
    b as HBITMAP
}

fn btn_rect(cr: RECT) -> RECT {
    let pad = sc(16);
    let bh = sc(32);
    let top = (cr.bottom - pad - bh).max(pad);
    RECT { left: pad, top, right: cr.right - pad, bottom: top + bh }
}

fn inside(r: &RECT, x: i32, y: i32) -> bool { x >= r.left && x < r.right && y >= r.top && y < r.bottom }

unsafe fn paint(h: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let wdc = BeginPaint(h, &mut ps);
    let mut cr: RECT = std::mem::zeroed();
    GetClientRect(h, &mut cr);
    if cr.right <= 0 || cr.bottom <= 0 { EndPaint(h, &ps); return; }
    ui::frame_begin();
    let (dc, bmp) = (CreateCompatibleDC(wdc), CreateCompatibleBitmap(wdc, cr.right, cr.bottom));
    let old = SelectObject(dc, bmp);
    let bg = CreateSolidBrush(pal().bg);
    FillRect(dc, &cr, bg);
    DeleteObject(bg);
    winrust_common::style::backdrop(dc, cr, sc(100) as f32 / 100.0);
    SetBkMode(dc, TRANSPARENT as i32);
    ui::fill(dc, RECT { left: 0, top: 0, right: 1, bottom: cr.bottom }, pal().line, 0); // hairline between list and pane

    let info = snapshot();
    let pad = sc(16);
    let right = (cr.right - pad).max(pad + 1);
    let btn = btn_rect(cr);
    let content_bottom = btn.top - sc(12);

    // the icon
    let px = sc(48);
    let ib = icon_bmp(info.icon, px);
    if !ib.is_null() {
        let src = CreateCompatibleDC(dc);
        let o = SelectObject(src, ib as _);
        AlphaBlend(dc, pad, pad, px, px, src, 0, 0, px, px, BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 });
        SelectObject(src, o);
        DeleteDC(src);
    }

    let (f_name, f_cap, f_val) = (ui::font(15, 600, ui_face()) as HFONT, ui::font(11, 400, ui_face()) as HFONT, ui::font(13, 400, ui_face()) as HFONT);
    // the name, wrapped, under the icon
    let mut y = pad + px + sc(12);
    let wide = w(&info.name);
    SelectObject(dc, f_name);
    let mut nr = RECT { left: pad, top: 0, right, bottom: 0 };
    DrawTextW(dc, wide.as_ptr(), -1, &mut nr, DT_CALCRECT | DT_LEFT | DT_NOPREFIX | DT_WORDBREAK);
    let name_h = (nr.bottom - nr.top).max(0).min(sc(66)).min((content_bottom - y).max(0));
    if name_h > 0 {
        let mut r = RECT { left: pad, top: y, right, bottom: y + name_h };
        SetTextColor(dc, pal().text);
        DrawTextW(dc, wide.as_ptr(), -1, &mut r, DT_LEFT | DT_NOPREFIX | DT_WORDBREAK);
        y += name_h + sc(14);
    }

    // captions and values, one field per two lines
    for f in &info.fields {
        if y + sc(16) + sc(19) > content_bottom { break; }
        SelectObject(dc, f_cap);
        ui::text(dc, f.cap, RECT { left: pad, top: y, right, bottom: y + sc(16) }, pal().dim, DT_LEFT);
        y += sc(16);
        SelectObject(dc, f_val);
        ui::text(dc, &f.val, RECT { left: pad, top: y, right, bottom: y + sc(19) }, pal().text, DT_LEFT);
        y += sc(19) + sc(9);
    }

    // the Properties button at the bottom: a bordered button, filled on hover, lit in the accent on click
    SelectObject(dc, f_val);
    let on = HOVER.get() && info.can_props;
    let (t, p) = if info.can_props { (ui::hover_amt(PROP_KEY, on), ui::press_amt(PROP_KEY)) } else { (0.0, 0.0) };
    let edge = if info.can_props { pal().line } else { ui::mix(pal().line, pal().bg, 0.4) };
    ui::fill(dc, btn, ui::mix(edge, pal().text, 0.18 * t), sc(8));
    let inner = RECT { left: btn.left + 1, top: btn.top + 1, right: btn.right - 1, bottom: btn.bottom - 1 };
    let base = if info.can_props { ui::mix(ui::mix(ui::pill(), pal().hover, t), pal().accent, 0.35 * p) } else { ui::mix(ui::pill(), pal().bg, 0.3) };
    ui::fill(dc, inner, base, sc(7));
    ui::text(dc, properties_label(), btn, if info.can_props { pal().text } else { ui::off() }, DT_CENTER);

    BitBlt(wdc, 0, 0, cr.right, cr.bottom, dc, 0, 0, SRCCOPY);
    for f in [f_name, f_cap, f_val] { DeleteObject(f); }
    SelectObject(dc, old);
    DeleteObject(bmp);
    DeleteDC(dc);
    ui::frame_end(h);
    EndPaint(h, &ps);
}

pub(super) unsafe extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let (x, y) = ((lp & 0xFFFF) as i16 as i32, ((lp >> 16) & 0xFFFF) as i16 as i32);
    match m {
        WM_PAINT => { paint(h); 0 }
        WM_ERASEBKGND => 1,
        WM_SIZE => { InvalidateRect(h, ptr::null(), 0); 0 }
        WM_TIMER if wp == 4 => { InvalidateRect(h, ptr::null(), 0); 0 }
        WM_MOUSEMOVE => {
            let mut cr: RECT = std::mem::zeroed();
            GetClientRect(h, &mut cr);
            let over = inside(&btn_rect(cr), x, y);
            let mut tme = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
            TrackMouseEvent(&mut tme);
            if HOVER.replace(over) != over { InvalidateRect(h, ptr::null(), 0); }
            0
        }
        WM_MOUSELEAVE => {
            if HOVER.replace(false) { InvalidateRect(h, ptr::null(), 0); }
            0
        }
        WM_LBUTTONDOWN => {
            let mut cr: RECT = std::mem::zeroed();
            GetClientRect(h, &mut cr);
            if inside(&btn_rect(cr), x, y) {
                let info = snapshot();
                if info.can_props {
                    ui::press(PROP_KEY);
                    InvalidateRect(h, ptr::null(), 0);
                    UpdateWindow(h);
                    properties(&info.path);
                }
            }
            0
        }
        WM_DESTROY => {
            ICON.with_borrow_mut(|c| { if let Some((_, _, old)) = c.take() { if old != 0 { DeleteObject(old as HGDIOBJ); } } });
            0
        }
        _ => DefWindowProcW(h, m, wp, lp),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn pane_width_never_squeezes_the_list_below_its_minimum() {
        assert_eq!(fit_width(900, 300, 220, 220), 300); // room for the full pane
        assert_eq!(fit_width(600, 300, 220, 220), 300);
        assert_eq!(fit_width(500, 300, 220, 220), 280); // shrinks to leave the list 220
        assert_eq!(fit_width(440, 300, 220, 220), 220); // narrowest pane
        assert_eq!(fit_width(439, 300, 220, 220), 0); // no room for both: hidden
    }

    #[test]
    fn location_is_the_parent_folder_or_this_pc() {
        assert_eq!(location_of(Path::new(r"C:\Users\me\notes.txt")), r"C:\Users\me");
        assert_eq!(location_of(Path::new(r"C:\Windows")), r"C:\");
        assert_eq!(location_of(Path::new(r"C:\")), "Этот компьютер"); // unit tests read Russian
    }
}
