#![allow(unsafe_op_in_unsafe_fn)]
//! The tiles at the top of Quick access: Home, the user's folders (Desktop, Downloads, Documents, Pictures, Videos),
//! OneDrive, This PC and the Recycle Bin, laid out as a grid that reflows with the pane's width. The folders and
//! OneDrive stay the fixed entries they were, only drawn as tiles; pinned folders remain the list below the grid.
use super::*;
use super::nav_pins::KNOWN_FOLDERS;
use std::path::Path;
use windows::Win32::UI::Shell::{FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Pictures, FOLDERID_Videos};

const PAD: i32 = 6; // logical px left and right of the tiles (also top and bottom)
const GAP: i32 = 4; // between two tiles
const MIN_TILE: i32 = 80; // narrower than this and the grid takes another column
const MAX_TILE: i32 = 92; // wider panes keep the columns close instead of stretching each tile

/// The pane's client width: the grid's column count follows it while the pane is dragged wider or narrower.
pub(crate) fn pane_w() -> i32 {
    let h = NAVWND.get() as HWND;
    let mut cr: RECT = unsafe { std::mem::zeroed() };
    if !h.is_null() { unsafe { GetClientRect(h, &mut cr) }; }
    if cr.right > 0 { cr.right } else { sc(nav_w_cur()) }
}

/// Columns of tiles that fit in `w`: at least 2, one more per `MIN_TILE` + `GAP`.
pub(crate) fn cols(w: i32) -> usize {
    (((w - sc(2 * PAD) + sc(GAP)) / (sc(MIN_TILE) + sc(GAP))).max(2)) as usize
}

fn tile_w(w: i32, c: usize) -> i32 { ((w - sc(2 * PAD) - (c as i32 - 1) * sc(GAP)) / c as i32).clamp(1, sc(MAX_TILE)) }
fn grid_left(w: i32, c: usize, tw: i32) -> i32 { ((w - (c as i32 * tw + (c as i32 - 1) * sc(GAP))) / 2).max(0) }

/// Height of the grid block with `n` tiles in `w`; zero without tiles.
pub(crate) fn block_h(w: i32, n: usize) -> i32 {
    if n == 0 { return 0; }
    let c = cols(w);
    let rows = n.div_ceil(c);
    sc(2 * PAD) + rows as i32 * sc(compact::cur().nav_tile) + (rows as i32 - 1) * sc(GAP)
}

fn tile_rect(w: i32, top: i32, g: usize, c: usize) -> RECT {
    let (tw, gap, th) = (tile_w(w, c), sc(GAP), sc(compact::cur().nav_tile));
    let left = grid_left(w, c, tw) + (g % c) as i32 * (tw + gap);
    let y = top + sc(PAD) + (g / c) as i32 * (th + gap);
    rc(left, y, left + tw, y + th)
}

/// The tile of a grid block under (x, y); `top` is the block's top edge in the pane.
pub(crate) fn tile_at(w: i32, top: i32, x: i32, y: i32, n: usize) -> Option<usize> {
    let c = cols(w);
    let (tw, gap, th) = (tile_w(w, c), sc(GAP), sc(compact::cur().nav_tile));
    let (rx, ry) = (x - grid_left(w, c, tw), y - top - sc(PAD));
    if rx < 0 || ry < 0 { return None; }
    let (col, row) = (rx / (tw + gap), ry / (th + gap));
    if col >= c as i32 || rx - col * (tw + gap) >= tw || ry - row * (th + gap) >= th { return None; }
    let g = row as usize * c + col as usize;
    (g < n).then_some(g)
}

/// Whether `p` is one of the folders the grid shows as a tile: its pin is left out of the list below.
pub(crate) fn is_grid_folder(p: &Path) -> bool {
    let home = env::var_os("USERPROFILE").and_then(|h| pins::normalize(Path::new(&h)));
    if home.as_deref().is_some_and(|h| pins::same_path(h, p)) || onedrive().is_some_and(|o| pins::same_path(&o, p)) { return true; }
    [&FOLDERID_Desktop, &FOLDERID_Downloads, &FOLDERID_Documents, &FOLDERID_Pictures, &FOLDERID_Videos].iter()
        .filter_map(|id| crate::sh::known_dir(id))
        .filter_map(|p| pins::normalize(&p))
        .any(|f| pins::same_path(&f, p))
}

fn tile(title: String, path: PathBuf, glyph: &'static str) -> NavItem {
    NavItem { title, path, glyph, cap: None, sec: None, tile: true }
}

/// The grid's tiles, in their fixed order: Home, Desktop, Downloads, Documents, Pictures, Videos, OneDrive,
/// This PC and the Recycle Bin. OneDrive only while it is not unpinned from Quick access.
pub(crate) fn grid_items() -> Vec<NavItem> {
    let home = PathBuf::from(env::var_os("USERPROFILE").unwrap_or_default());
    let mut v = vec![tile(t!("Главная", "Home", ar: "الرئيسية", ja: "ホーム", pt: "Início", zh: "主页", es: "Inicio", de: "Start", fr: "Accueil", tr: "Ana sayfa", tw: "首頁", ko: "홈", uk: "Головна").into(), home, "\u{E80F}")];
    KNOWN_FOLDERS.with(|cell| {
        let folders = cell.get_or_init(pins::known_folders);
        for id in [&FOLDERID_Desktop, &FOLDERID_Downloads, &FOLDERID_Documents, &FOLDERID_Pictures, &FOLDERID_Videos] {
            let Some(path) = crate::sh::known_dir(id).and_then(|p| pins::normalize(&p)).filter(|p| p.is_dir()) else { continue };
            let known = folders.iter().find(|f| pins::same_path(&f.path, &path));
            let (title, glyph) = match known {
                Some(f) => (f.label.to_string(), f.glyph),
                None => (path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned(), "\u{E718}"),
            };
            v.push(tile(title, path, glyph));
        }
    });
    if let Some(p) = onedrive().filter(|_| !onedrive_hidden()) { v.push(tile("OneDrive".into(), p, ONEDRIVE_GLYPH)); }
    v.push(tile(pc_label().into(), THIS_PC.into(), "\u{E7F4}"));
    v.push(tile(t!("Корзина", "Recycle Bin", ar: "سلة المحذوفات", ja: "ごみ箱", pt: "Lixeira", zh: "回收站", es: "Papelera de reciclaje", de: "Papierkorb", fr: "Corbeille", tr: "Geri Dönüşüm Kutusu", tw: "資源回收筒", ko: "휴지통", uk: "Кошик").into(), PathBuf::from(crate::BIN), "\u{E74D}"));
    v
}

/// Paints a run of tiles starting at pane height `top`; their item indices in the pane's list are `base + g`.
pub(crate) unsafe fn paint(dc: HDC, items: &[NavItem], top: i32, w: i32, base: usize, hot: i32, here: Option<usize>, list_below: bool) {
    let (f_icon, f_txt) = (kept_font(if compact::on() { 19 } else { 22 }, 400, winrust_common::style::icon_face()) as HFONT, kept_font(12, 400, ui_face()) as HFONT);
    let c = cols(w);
    for (g, it) in items.iter().enumerate() {
        let i = base + g;
        let r = tile_rect(w, top, g, c);
        let (th, ta) = (hv(5000 + i as i32, hot == i as i32), hv(6000 + i as i32, here == Some(i)));
        let p = press_t(5000 + i as i32);
        if th.max(ta) > 0.01 || p > 0.0 {
            fill(dc, r, mix(mix(mix(pal().bg, pal().hover, th), pal().active, ta), pal().accent, 0.3 * p), sc(8));
        }
        let ink = mix(mix(pal().dim, pal().text, th), pal().accent, ta);
        let label = rc(r.left + sc(2), r.bottom - sc(20), r.right - sc(2), r.bottom - sc(4));
        SelectObject(dc, f_icon);
        text(dc, it.glyph, rc(r.left + sc(2), r.top + sc(4), r.right - sc(2), label.top), ink, DT_CENTER);
        SelectObject(dc, f_txt);
        text(dc, &it.title, label, ink, DT_CENTER);
    }
    if list_below {
        let y = top + block_h(w, items.len());
        fill(dc, rc(sc(16), y, w - sc(16), y + sc(1).max(1)), pal().line, 0); // hairline between the tiles and the list below
    }
}

#[cfg(test)]
mod tests {
    use super::{block_h, cols, tile_at, tile_w};

    #[test]
    fn tiles_reflow_with_the_pane_width() {
        assert_eq!(cols(140), 2); // narrowest pane: still 2 columns
        assert_eq!(cols(232), 2); // default width
        assert_eq!(cols(300), 3);
        assert_eq!(cols(400), 4);
        assert_eq!(cols(480), 5);
        assert_eq!(tile_w(232, 2), 92); // capped: the two columns sit closer than the full half width
        assert_eq!(tile_w(140, 2), (140 - 12 - 4) / 2); // the narrowest pane still fills its width
        assert_eq!(block_h(232, 8), 12 + 4 * 64 + 3 * 4);
        assert_eq!(block_h(232, 9), 12 + 5 * 64 + 4 * 4);
        assert_eq!(block_h(300, 9), 12 + 3 * 64 + 2 * 4);
        assert_eq!(block_h(232, 0), 0);
    }

    #[test]
    fn a_tile_hit_is_inside_its_cell_but_not_in_the_gap() {
        let w = 232; // 2 columns: tile 92 wide (capped), gap 4, row starts at x = 22
        assert_eq!(tile_at(w, 0, 22, 6, 9), Some(0));
        assert_eq!(tile_at(w, 0, 22 + 92 + 4 + 1, 6, 9), Some(1));
        assert_eq!(tile_at(w, 0, 22 + 92, 6, 9), None); // in the gap between the two columns
        assert_eq!(tile_at(w, 0, 22, 6 + 64, 9), None); // in the gap between two rows
        assert_eq!(tile_at(w, 0, 22, 6 + 64 + 4, 9), Some(2));
        assert_eq!(tile_at(w, 0, 22, 6 + 3 * 68, 7), Some(6)); // the last, shorter row keeps its first cell
        assert_eq!(tile_at(w, 0, 22 + 92 + 4, 6 + 3 * 68, 7), None); // and has no second tile
    }
}
