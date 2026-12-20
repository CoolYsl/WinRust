//! The details pane on the right of the file list: the selected item's icon, name and details (type, size, location and
//! date modified), with a Properties button at the bottom, like Windows Explorer's details pane. Pictures and icons show
//! their own image fitted into a wide preview area (its width follows the pane) and their pixel size instead of the type
//! icon. Toggled from the toolbar (ui.rs `SIDE`); its state is remembered in %APPDATA%\rust-explorer\details-pane. The
//! left edge is a drag grip that resizes the pane like the navigation pane's splitter.
#![allow(unsafe_op_in_unsafe_fn)]
use super::*;
use super::ui::{pal, sc, ui_face};
use std::{cell::Cell, path::Path, sync::{Mutex, OnceLock, atomic::{AtomicU64, Ordering as Ord}, mpsc}};
use windows_sys::Win32::{Graphics::Gdi::*, UI::Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent}};

const PROP_KEY: i32 = 7100; // hover / press easing key of the Properties button
const GRIP_KEY: i32 = 7200; // hover easing key of the left-edge drag grip (its own window's hover map)
const WM_MOUSELEAVE: u32 = 0x02A3; // not exported under the enabled features
const TIMER_DRAG: usize = 1; // coalesces pointer moves into 8 ms layout steps while the grip is dragged
const WM_PREVIEW: u32 = WM_APP + 42; // preview worker -> the pane: a picture or icon preview is waiting in PREVIEW_DONE

const W_DIP: i32 = 300; // default pane width
const MIN_W_DIP: i32 = 220; // narrowest the pane gets before the window is too narrow to show it
const MAX_W_DIP: i32 = 480; // widest a drag can make it (same as the navigation pane)
const LIST_MIN_DIP: i32 = 220; // the file list keeps at least this much width
const GRIP_DIP: i32 = 6; // left-edge drag zone in DIP
const BTN_W_DIP: i32 = 120; // the Properties button keeps this width whatever the pane width is
const ICON_DIP: i32 = 48; // square of a type icon
const PIC_H_DIP: i32 = 168; // tallest the picture preview area gets (its width follows the pane)
const PIC_STEP_DIP: i32 = 32; // the preview width snaps to this so dragging the pane does not re-decode every pixel

/// One decoded preview: the picture fitted into `px`, and the picture's own pixel size (None if it could not be read).
struct Preview { seq: u64, path: PathBuf, px: i32, bmp: isize, dims: Option<(u32, u32)> }
/// What the picture area draws right now.
enum Shown { Pending, Failed, Image(isize) }
struct PreviewReq { seq: u64, hwnd: isize, path: PathBuf, px: i32 }

static PREVIEW_GEN: AtomicU64 = AtomicU64::new(0);
static PREVIEW_TX: OnceLock<mpsc::Sender<PreviewReq>> = OnceLock::new();
static PREVIEW_DONE: Mutex<Option<Preview>> = Mutex::new(None);

thread_local! {
    static WND: Cell<isize> = const { Cell::new(0) };
    static ENABLED: Cell<bool> = const { Cell::new(false) };
    static HOVER: Cell<bool> = const { Cell::new(false) }; // the pointer rests on the Properties button
    static GRIP_HOT: Cell<bool> = const { Cell::new(false) }; // the pointer rests on the left-edge grip
    static W_CUR: Cell<i32> = const { Cell::new(-1) }; // remembered width in DIP
    static DRAG: Cell<Option<(i32, i32)>> = const { Cell::new(None) }; // (screen x at drag start, pane width px at drag start)
    static PENDING: Cell<Option<i32>> = const { Cell::new(None) }; // DIP width asked for by the latest pointer move, laid out on the next tick
    static ICON: RefCell<Option<(i32, i32, isize)>> = const { RefCell::new(None) }; // (image index, px, HBITMAP) of the icon shown
    static PREVIEW: RefCell<Option<Preview>> = const { RefCell::new(None) }; // the picture preview on screen
    static PREVIEW_ASKED: RefCell<Option<(PathBuf, i32)>> = const { RefCell::new(None) }; // the (path, px) last requested
}

fn marker() -> PathBuf { place_file().with_file_name("details-pane") }
fn width_file() -> PathBuf { place_file().with_file_name("details-pane-w") }

fn drop_bitmap(bmp: isize) { if bmp != 0 { unsafe { DeleteObject(bmp as HGDIOBJ); } } }

/// Pictures and .ico files show their own image in the pane instead of their type icon.
fn is_picture(p: &Path) -> bool {
    is_pic(p) || p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("ico"))
}

/// Width and height of the largest image in an ICO header; an entry stores 0 for 256.
fn ico_dims(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() < 6 || data[0] != 0 || data[1] != 0 || data[2] != 1 || data[3] != 0 { return None; }
    let n = usize::from(u16::from_le_bytes([data[4], data[5]]));
    let mut best: Option<(u32, u32)> = None;
    for i in 0..n {
        let o = 6 + i * 16;
        let Some(e) = data.get(o..o + 16) else { break };
        let (w, h) = (if e[0] == 0 { 256 } else { u32::from(e[0]) }, if e[1] == 0 { 256 } else { u32::from(e[1]) });
        if best.is_none_or(|(bw, bh)| w * h > bw * bh) { best = Some((w, h)); }
    }
    best
}

fn ico_file_dims(path: &Path) -> Option<(u32, u32)> {
    use std::io::Read;
    let mut head = [0u8; 6];
    let mut f = fs::File::open(path).ok()?;
    f.read_exact(&mut head).ok()?;
    let n = usize::from(u16::from_le_bytes([head[4], head[5]])).min(256);
    let mut buf = vec![0u8; 6 + n * 16];
    buf[..6].copy_from_slice(&head);
    let mut got = 6;
    while got < buf.len() {
        let k = f.read(&mut buf[got..]).ok()?;
        if k == 0 { break; }
        got += k;
    }
    buf.truncate(got);
    ico_dims(&buf)
}

/// The picture's own pixel size, from WIC (any picture Windows has a codec for).
fn wic_dims(path: &Path) -> Option<(u32, u32)> {
    use windows::core::HSTRING;
    use windows::Win32::{Foundation::GENERIC_READ, Graphics::Imaging::*, System::Com::*};
    unsafe {
        let f: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let dec = f.CreateDecoderFromFilename(&HSTRING::from(path.to_string_lossy().as_ref()), None, GENERIC_READ, WICDecodeMetadataCacheOnDemand).ok()?;
        let frame = dec.GetFrame(0).ok()?;
        let (mut w, mut h) = (0u32, 0u32);
        frame.GetSize(&mut w, &mut h).ok()?;
        (w > 0 && h > 0).then_some((w, h))
    }
}

fn picture_dims(path: &Path) -> Option<(u32, u32)> {
    if path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("ico")) {
        if let Some(d) = ico_file_dims(path) { return Some(d); }
    }
    wic_dims(path)
}

/// One background worker: shell image of the picture (its content, fitted to `px`) and its pixel size. Keeps the pane's
/// paint off any decoding, and skips requests a newer selection has already replaced.
fn preview_worker() -> &'static mpsc::Sender<PreviewReq> {
    PREVIEW_TX.get_or_init(|| {
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
        let (tx, rx) = mpsc::channel::<PreviewReq>();
        std::thread::spawn(move || {
            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            for req in rx {
                if req.seq != PREVIEW_GEN.load(Ord::Relaxed) { continue; }
                let bmp = sh::image(&req.path, req.px).unwrap_or(0);
                if req.seq != PREVIEW_GEN.load(Ord::Relaxed) { drop_bitmap(bmp); continue; }
                let dims = picture_dims(&req.path);
                let res = Preview { seq: req.seq, path: req.path, px: req.px, bmp, dims };
                match PREVIEW_DONE.lock() {
                    Ok(mut done) => { if let Some(old) = done.replace(res) { drop_bitmap(old.bmp); } }
                    Err(_) => { drop_bitmap(res.bmp); continue; }
                }
                if unsafe { PostMessageW(req.hwnd as HWND, WM_PREVIEW, req.seq as usize, 0) } == 0 {
                    if let Ok(mut done) = PREVIEW_DONE.lock() {
                        if let Some(old) = done.take() { drop_bitmap(old.bmp); }
                    }
                }
            }
        });
        tx
    })
}

/// The preview of `path` at `px`: the bitmap on screen, a fresh request on its way, or a decode that failed. While a
/// request for another `px` is on its way, the picture already decoded is shown scaled until the new one arrives.
fn shown_preview(h: HWND, path: &PathBuf, px: i32) -> Shown {
    let cached = PREVIEW.with_borrow(|p| p.as_ref().filter(|p| &p.path == path && p.px == px).map(|p| p.bmp));
    if let Some(bmp) = cached { return if bmp != 0 { Shown::Image(bmp) } else { Shown::Failed }; }
    let asked = PREVIEW_ASKED.with_borrow(|a| a.as_ref().is_some_and(|(p, q)| p == path && *q == px));
    if !asked {
        PREVIEW_ASKED.with_borrow_mut(|a| *a = Some((path.clone(), px)));
        let seq = PREVIEW_GEN.fetch_add(1, Ord::Relaxed) + 1;
        let _ = preview_worker().send(PreviewReq { seq, hwnd: h as isize, path: path.clone(), px });
    }
    let old = PREVIEW.with_borrow(|p| p.as_ref().filter(|p| &p.path == path && p.bmp != 0).map(|p| p.bmp));
    match old {
        Some(bmp) => Shown::Image(bmp),
        None => Shown::Pending,
    }
}

/// The pixel size of the picture on screen, when its preview already arrived.
fn preview_dims(path: &Path) -> Option<(u32, u32)> {
    PREVIEW.with_borrow(|p| p.as_ref().filter(|p| p.path.as_path() == path).and_then(|p| p.dims))
}

/// The pane width in DIP, as loaded from the saved file or set by a drag.
fn w_cur() -> i32 {
    let w = W_CUR.get();
    if w >= 0 { return w; }
    let loaded = fs::read_to_string(width_file()).ok().and_then(|s| s.trim().parse::<i32>().ok()).unwrap_or(W_DIP).clamp(MIN_W_DIP, MAX_W_DIP);
    W_CUR.set(loaded);
    loaded
}

fn save_w() {
    let f = width_file();
    let _ = fs::create_dir_all(f.parent().unwrap_or(&f));
    let _ = fs::write(f, w_cur().to_string());
}

/// Whether the left edge is being dragged (the layout freezes the list while it is).
pub(super) fn dragging() -> bool { DRAG.with(|d| d.get().is_some()) }

/// `w` clamped to [min_px, max_px] and to what leaves the file list `list_min_px` of `avail` pixels.
fn clamp_pane_px(want_px: i32, avail_px: i32, min_px: i32, max_px: i32, list_min_px: i32) -> i32 {
    want_px.clamp(min_px, max_px.min(avail_px - list_min_px).max(min_px))
}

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
    fit_width(cw - nw, sc(w_cur()), sc(MIN_W_DIP), sc(LIST_MIN_DIP))
}

/// `x` (pane client) is on its left-edge drag grip.
fn on_grip(cr: &RECT, x: i32) -> bool { cr.right > 0 && x >= 0 && x < sc(GRIP_DIP) }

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
    pic: bool, // a picture or icon file: show its own image (and resolution) instead of the type icon
}

fn type_label() -> &'static str { t!("Тип", "Type", ja: "種類", pt: "Tipo", zh: "类型", es: "Tipo", de: "Typ", fr: "Type", tr: "Tür", tw: "類型", ko: "유형") }
fn size_label() -> &'static str { t!("Размер", "Size", ja: "サイズ", pt: "Tamanho", zh: "大小", es: "Tamaño", de: "Größe", fr: "Taille", tr: "Boyut", tw: "大小", ko: "크기") }
fn resolution_label() -> &'static str { t!("Разрешение", "Resolution", ja: "解像度", pt: "Resolução", zh: "分辨率", es: "Resolución", de: "Auflösung", fr: "Résolution", tr: "Çözünürlük", tw: "解析度", ko: "해상도") }
fn location_label() -> &'static str { t!("Расположение", "Location", ja: "場所", pt: "Local", zh: "位置", es: "Ubicación", de: "Speicherort", fr: "Emplacement", tr: "Konum", tw: "位置", ko: "위치") }
fn modified_label() -> &'static str { t!("Дата изменения", "Date modified", ja: "更新日時", pt: "Data de modificação", zh: "修改日期", es: "Fecha de modificación", de: "Änderungsdatum", fr: "Date de modification", tr: "Değiştirilme tarihi", tw: "修改日期", ko: "수정한 날짜") }

/// "3 items selected" title when more than one row is selected.
fn selected_title(n: usize) -> String {
    tf!("Выбрано: {}", "{} items selected", ja: "{} 個の項目を選択", pt: "{} itens selecionados", zh: "已选择 {} 项", es: "{} elementos seleccionados", de: "{} Elemente ausgewählt", fr: "{} éléments sélectionnés", tr: "{} öğe seçildi", tw: "已選取 {} 個項目", ko: "{}개 항목 선택됨", n)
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
            return Info { path: PathBuf::from(root), name: title, fields, icon: if sel[0].4 >= 0 { sel[0].4 } else { info_icon(&PathBuf::from(root), true) }, can_props: true, pic: false };
        }
        let name = if sel.is_empty() { pc_label().to_string() } else { selected_title(sel.len()) };
        return Info { path: PathBuf::from(THIS_PC), name, fields: vec![], icon: ui::stock_icon(SIID_DESKTOPPC), can_props: false, pic: false };
    }
    if sel.len() == 1 {
        let (name, is_dir, size, time, icon) = &sel[0];
        let path = dir.join(name);
        let display = shown_name(name, false);
        let file = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or(display);
        // pictures and icons show their own image; never decode virtual (zip / portable) entries
        let pic = !*is_dir && !in_zip() && !sh::is_portable(&dir) && is_picture(&path);
        let mut fields = vec![Field { cap: type_label(), val: type_text(name, *is_dir) }];
        if pic {
            if let Some((w, h)) = preview_dims(&path) { fields.push(Field { cap: resolution_label(), val: format!("{w} × {h}") }); }
        }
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
            pic,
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
            pic: false,
        };
    }
    // nothing selected: the current folder itself
    if this_pc(&dir) {
        return Info { path: dir, name: pc_label().to_string(), fields: vec![], icon: ui::stock_icon(SIID_DESKTOPPC), can_props: false, pic: false };
    }
    let name = label(&dir);
    let zip_or_portable = in_zip() || sh::is_portable(&dir);
    let mut fields = vec![Field { cap: type_label(), val: type_text(&dir.to_string_lossy(), true) }];
    fields.push(Field { cap: location_label(), val: location_of(&dir) });
    if !zip_or_portable && !dir.to_string_lossy().starts_with(r"\\") {
        let date = fs::metadata(&dir).map(|m| date_text(m.last_write_time())).unwrap_or_default();
        if !date.is_empty() { fields.push(Field { cap: modified_label(), val: date }); }
    }
    Info { path: dir.clone(), name, fields, icon: info_icon(&dir, true), can_props: !zip_or_portable, pic: false }
}

/// The Properties button: a fixed-width button at the bottom left, whatever the pane width.
fn btn_rect(cr: RECT) -> RECT {
    let pad = sc(16);
    let bh = sc(32);
    let top = (cr.bottom - pad - bh).max(pad);
    let right = (pad + sc(BTN_W_DIP)).min(cr.right - pad);
    RECT { left: pad, top, right, bottom: top + bh }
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

/// Draws the item's type icon into the `px` square at (x, y).
unsafe fn paint_icon(dc: HDC, icon: i32, x: i32, y: i32, px: i32) {
    let ib = icon_bmp(icon, px);
    if ib.is_null() { return; }
    let src = CreateCompatibleDC(dc);
    let o = SelectObject(src, ib as _);
    AlphaBlend(dc, x, y, px, px, src, 0, 0, px, px, BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 });
    SelectObject(src, o);
    DeleteDC(src);
}

/// Draws a preview bitmap (the picture's content) fitted and centered in the `bw` × `bh` box at (x, y), scaled down
/// if needed.
unsafe fn paint_image(dc: HDC, bmp: HBITMAP, x: i32, y: i32, bw: i32, bh: i32) {
    let mut bm: BITMAP = std::mem::zeroed();
    if GetObjectW(bmp as _, size_of::<BITMAP>() as i32, &mut bm as *mut _ as _) == 0 || bm.bmWidth <= 0 || bm.bmHeight <= 0 { return; }
    let (w, h) = (bm.bmWidth, bm.bmHeight);
    let s = (bw as f32 / w as f32).min(bh as f32 / h as f32).min(1.0);
    let (dw, dh) = (((w as f32 * s).round() as i32).max(1), ((h as f32 * s).round() as i32).max(1));
    let src = CreateCompatibleDC(dc);
    let o = SelectObject(src, bmp as _);
    AlphaBlend(dc, x + (bw - dw) / 2, y + (bh - dh) / 2, dw, dh, src, 0, 0, w, h, BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 });
    SelectObject(src, o);
    DeleteDC(src);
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
    // hairline between list and pane: thicker and lit in the accent while the grip is hovered or dragged (like the nav splitter)
    let grip = ui::hover_amt(GRIP_KEY, GRIP_HOT.get() || dragging());
    let gw = if grip > 0.05 { sc(2).max(2) } else { 1 };
    ui::fill(dc, RECT { left: 0, top: 0, right: gw, bottom: cr.bottom }, ui::mix(pal().line, pal().accent, grip), 0);

    let info = snapshot();
    let pad = sc(16);
    let right = (cr.right - pad).max(pad + 1);
    let btn = btn_rect(cr);
    let content_bottom = btn.top - sc(12);

    // pictures and .ico files fill a wide preview area: its width follows the pane in 32 DIP steps, its height is
    // capped and narrows with it; other files show their 48 DIP type icon
    let icon_px = sc(ICON_DIP);
    let avail = (cr.right - pad * 2).max(1);
    let step = sc(PIC_STEP_DIP).max(1);
    let pic_w = (avail / step).max(1) * step;
    let pic_w = if pic_w > avail { avail } else { pic_w };
    let pic_h = (pic_w * 3 / 4).min(sc(PIC_H_DIP));
    let area_h = if info.pic {
        let px = pic_w.max(pic_h);
        match shown_preview(h, &info.path, px) {
            Shown::Image(b) => { paint_image(dc, b as HBITMAP, pad, pad, pic_w, pic_h); pic_h }
            Shown::Failed => { paint_icon(dc, info.icon, pad, pad, icon_px); icon_px }
            Shown::Pending => pic_h,
        }
    } else {
        paint_icon(dc, info.icon, pad, pad, icon_px);
        icon_px
    };

    let (f_name, f_cap, f_val) = (ui::font(15, 600, ui_face()) as HFONT, ui::font(11, 400, ui_face()) as HFONT, ui::font(13, 400, ui_face()) as HFONT);
    // the name, wrapped, under the picture / icon
    let mut y = pad + area_h + sc(12);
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

/// The width (DIP) a drag of the left edge to cursor `cur_x` asks for: it starts from the pane width `start_w` at the
/// press, grows as the pointer moves left, and stays inside the pane's limits and the file list's minimum width.
unsafe fn dragged_width(h: HWND, start_w: i32, start_x: i32, cur_x: i32) -> i32 {
    let mut pr: RECT = std::mem::zeroed();
    GetClientRect(GetParent(h), &mut pr);
    let nav = ui::nav_window() as HWND;
    let mut nw = 0;
    if !nav.is_null() {
        let mut nr: RECT = std::mem::zeroed();
        GetWindowRect(nav, &mut nr);
        nw = (nr.right - nr.left).max(0);
    }
    let want_px = start_w + (start_x - cur_x);
    let avail = (pr.right - nw - ui::list_margin()).max(0);
    let px = clamp_pane_px(want_px, avail, sc(MIN_W_DIP), sc(MAX_W_DIP), sc(LIST_MIN_DIP));
    ((px as f32 / ui::scale().max(0.01)).round() as i32).clamp(MIN_W_DIP, MAX_W_DIP)
}

/// Ends a drag: stops the clock, lays the pane out at the final width under the pointer and saves it.
unsafe fn finish_drag(h: HWND, start_x: i32, start_w: i32) {
    KillTimer(h, TIMER_DRAG);
    ui::timer_precise(false);
    let mut pt: POINT = std::mem::zeroed();
    GetCursorPos(&mut pt);
    let dip = dragged_width(h, start_w, start_x, pt.x);
    PENDING.set(None);
    if W_CUR.replace(dip) != dip { ui::relayout_pane(h); }
    save_w();
    InvalidateRect(h, ptr::null(), 0);
}

pub(super) unsafe extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let (x, y) = ((lp & 0xFFFF) as i16 as i32, ((lp >> 16) & 0xFFFF) as i16 as i32);
    match m {
        WM_PAINT => { paint(h); 0 }
        WM_ERASEBKGND => 1,
        WM_SIZE => { InvalidateRect(h, ptr::null(), 0); 0 }
        WM_TIMER if wp == TIMER_DRAG => {
            if let Some(dip) = PENDING.take() {
                if W_CUR.get() != dip { W_CUR.set(dip); ui::relayout_pane(h); }
            }
            0
        }
        WM_TIMER if wp == 4 => { InvalidateRect(h, ptr::null(), 0); 0 }
        // the preview worker finished: keep it when its (path, px) is still the one on screen
        WM_PREVIEW => {
            let res = PREVIEW_DONE.lock().ok().and_then(|mut d| d.take());
            if let Some(res) = res {
                if res.seq == PREVIEW_GEN.load(Ord::Relaxed) {
                    let old = PREVIEW.with_borrow_mut(|p| p.replace(res));
                    if let Some(old) = old { drop_bitmap(old.bmp); }
                    InvalidateRect(h, ptr::null(), 0);
                } else {
                    drop_bitmap(res.bmp);
                }
            }
            0
        }
        WM_MOUSEMOVE => {
            if let Some((start_x, start_w)) = DRAG.get() {
                let mut pt: POINT = std::mem::zeroed();
                GetCursorPos(&mut pt);
                let dip = dragged_width(h, start_w, start_x, pt.x);
                // only remember the width: the 8 ms timer lays out and repaints the list and the pane together, so a flood of
                // pointer messages cannot starve the paint of the pane on the right
                if W_CUR.get() != dip { PENDING.set(Some(dip)); }
                return 0;
            }
            let mut cr: RECT = std::mem::zeroed();
            GetClientRect(h, &mut cr);
            let over = inside(&btn_rect(cr), x, y);
            let grip = on_grip(&cr, x);
            let mut tme = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
            TrackMouseEvent(&mut tme);
            if HOVER.replace(over) != over || GRIP_HOT.replace(grip) != grip { InvalidateRect(h, ptr::null(), 0); }
            0
        }
        WM_MOUSELEAVE => {
            if HOVER.replace(false) | GRIP_HOT.replace(false) { InvalidateRect(h, ptr::null(), 0); }
            0
        }
        WM_SETCURSOR => {
            if (lp & 0xFFFF) as u32 == HTCLIENT {
                let mut pt: POINT = std::mem::zeroed();
                GetCursorPos(&mut pt);
                ScreenToClient(h, &mut pt);
                let mut cr: RECT = std::mem::zeroed();
                GetClientRect(h, &mut cr);
                if DRAG.get().is_some() || on_grip(&cr, pt.x) {
                    SetCursor(LoadCursorW(ptr::null_mut(), IDC_SIZEWE));
                    return 1;
                }
            }
            DefWindowProcW(h, m, wp, lp)
        }
        WM_LBUTTONDOWN => {
            let mut cr: RECT = std::mem::zeroed();
            GetClientRect(h, &mut cr);
            if on_grip(&cr, x) {
                let mut pt: POINT = std::mem::zeroed();
                GetCursorPos(&mut pt);
                DRAG.set(Some((pt.x, cr.right)));
                PENDING.set(None);
                ui::timer_precise(true);
                SetTimer(h, TIMER_DRAG, 8, None);
                SetCapture(h);
                SetCursor(LoadCursorW(ptr::null_mut(), IDC_SIZEWE));
                InvalidateRect(h, ptr::null(), 0);
            } else if inside(&btn_rect(cr), x, y) {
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
        WM_LBUTTONUP => {
            if let Some((start_x, start_w)) = DRAG.take() {
                ReleaseCapture();
                finish_drag(h, start_x, start_w);
            }
            0
        }
        // the capture went elsewhere (Alt+Tab, a popup): the drag ends at the last width
        WM_CAPTURECHANGED => {
            if let Some((start_x, start_w)) = DRAG.take() {
                finish_drag(h, start_x, start_w);
            }
            0
        }
        WM_DESTROY => {
            if DRAG.take().is_some() {
                KillTimer(h, TIMER_DRAG);
                ui::timer_precise(false);
            }
            PENDING.set(None);
            PREVIEW_GEN.fetch_add(1, Ord::Relaxed); // a decode still on its way is stale now
            PREVIEW_ASKED.with_borrow_mut(|a| *a = None);
            if let Some(old) = PREVIEW.with_borrow_mut(|p| p.take()) { drop_bitmap(old.bmp); }
            if let Ok(mut d) = PREVIEW_DONE.lock() { if let Some(old) = d.take() { drop_bitmap(old.bmp); } }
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
    fn dragged_width_stays_between_the_limits_and_leaves_the_list_its_minimum() {
        assert_eq!(clamp_pane_px(300, 1200, 220, 480, 220), 300); // within limits
        assert_eq!(clamp_pane_px(50, 1200, 220, 480, 220), 220); // never below the minimum
        assert_eq!(clamp_pane_px(900, 1200, 220, 480, 220), 480); // never above the maximum
        assert_eq!(clamp_pane_px(480, 650, 220, 480, 220), 430); // the file list keeps 220
        assert_eq!(clamp_pane_px(300, 440, 220, 480, 220), 220); // narrowest pane
        assert_eq!(clamp_pane_px(300, 430, 220, 480, 220), 220); // no room: still the minimum, fit_width hides it
    }

    #[test]
    fn location_is_the_parent_folder_or_this_pc() {
        assert_eq!(location_of(Path::new(r"C:\Users\me\notes.txt")), r"C:\Users\me");
        assert_eq!(location_of(Path::new(r"C:\Windows")), r"C:\");
        assert_eq!(location_of(Path::new(r"C:\")), "Этот компьютер"); // unit tests read Russian
    }

    #[test]
    fn icons_and_pictures_are_the_ones_with_their_own_image() {
        assert!(is_picture(Path::new("photo.JPG")) && is_picture(Path::new("a.png")) && is_picture(Path::new("app.ico")));
        assert!(!is_picture(Path::new("notes.txt")) && !is_picture(Path::new("folder")));
    }

    #[test]
    fn icon_resolution_is_the_largest_entry() {
        // ICONDIR (type 1, 2 entries): 16x16, then 0x0 stored for 256x256
        let mut d = vec![0u8, 0, 1, 0, 2, 0];
        d.extend([16, 16, 0, 0, 1, 0, 32, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        d.extend([0, 0, 0, 0, 1, 0, 32, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(ico_dims(&d), Some((256, 256)));
        assert_eq!(ico_dims(&d[..22]), Some((16, 16))); // only the first entry is there
        assert_eq!(ico_dims(&d[..10]), None); // header cut before its first entry
        assert_eq!(ico_dims(&[0, 0, 2, 0, 1, 0]), None); // not an icon
    }

    #[test]
    fn properties_button_keeps_a_fixed_width() {
        let wide = btn_rect(RECT { left: 0, top: 0, right: sc(400), bottom: sc(600) });
        let narrow = btn_rect(RECT { left: 0, top: 0, right: sc(220), bottom: sc(600) });
        assert_eq!((wide.right - wide.left, narrow.right - narrow.left), (sc(BTN_W_DIP), sc(BTN_W_DIP)));
    }
}
