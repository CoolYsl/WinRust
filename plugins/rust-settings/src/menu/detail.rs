//! What the Right-click menu page knows about a handler besides its name: the module it lives in (InprocServer32,
//! LocalServer32 or a packaged COM server with PackageId), the file version information (company, product, description),
//! the installed program it belongs to (matched against the Uninstall keys), and its known function (see `known.rs`).

use super::{bare_clsid, expand_env, installed::program_of, known};
use crate::sys;
use std::{path::Path, ptr::null_mut};
use windows_sys::Win32::System::Registry::*;

/// One line of an expanded handler. `Folder` is the install folder: its row gets the button that shows `target` in Explorer.
#[derive(Clone)]
pub enum Detail {
    Info(String, String),
    Folder { label: String, dir: String, target: String },
}

/// What the page keeps about one CLSID between rebuilds of the rows.
#[derive(Clone)]
pub(super) struct Facts {
    pub name: String,
    pub clsid: String,
    pub key: String,
    /// DisplayName of the installed program whose folder contains the module; empty when none matches.
    pub program: String,
    pub company: String,
    /// Chinese function description from `known.rs`; empty when the CLSID is not listed there.
    pub feature: String,
    pub path: String,
    pub dir: String,
    pub kind: &'static str,
    /// The raw command (LocalServer32) or package name (PackageId) when there is no module path.
    pub raw: String,
    pub package: String,
    pub file_exists: bool,
    pub description: String,
    pub version: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Inproc,
    LocalServer,
    Package,
    None,
}

#[derive(Clone)]
struct Module {
    kind: Kind,
    /// The DLL or EXE the handler lives in; empty when it is only a package or a bare command.
    path: String,
    package: String,
    raw: String,
}

#[derive(Clone, Default)]
struct VersionInfo {
    description: String,
    product: String,
    company: String,
    version: String,
}

impl VersionInfo {
    /// FileDescription (else ProductName) when it is a usable short label — the rule the old `dll_label` used.
    fn label(&self) -> Option<&str> {
        [self.description.as_str(), self.product.as_str()].into_iter().map(str::trim).find(|s| !s.is_empty() && s.len() <= 64 && !s.contains('<') && !s.starts_with("TODO") && *s != "FileDescription")
    }
}

/// Whether `path` is inside the Windows folder (its own modules keep their registry key name as the title).
pub(super) fn is_system_path(path: &str) -> bool {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    under_root(path, &root)
}

fn under_root(path: &str, root: &str) -> bool {
    let (p, root) = (path.replace('/', "\\").to_ascii_lowercase(), root.replace('/', "\\").trim_end_matches('\\').to_ascii_lowercase());
    p == root || p.starts_with(&format!("{root}\\"))
}

pub(super) fn read(root: HKEY, key: &str, name: &str) -> Option<String> {
    sys::string_long(root, key, name).or_else(|| sys::string(root, key, name)).map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// The executable of a LocalServer32 command line: the quoted path, the word ending in `.exe`/`.com`/`.scr`, or the first word.
pub(super) fn exe_of_command(cmd: &str) -> Option<String> {
    let c = cmd.trim();
    if c.is_empty() { return None; }
    let exe = if let Some(rest) = c.strip_prefix('"') {
        &rest[..rest.find('"')?]
    } else {
        let low = c.to_ascii_lowercase();
        let mut cut: Option<usize> = None;
        for ext in [".exe", ".com", ".scr"] {
            if let Some(pos) = low.find(ext) {
                let end = pos + ext.len();
                if end == c.len() || c.as_bytes().get(end).is_some_and(|b| b.is_ascii_whitespace()) {
                    cut = Some(cut.map_or(end, |old| old.min(end)));
                }
            }
        }
        match cut {
            Some(end) => &c[..end],
            None => c.split_whitespace().next()?,
        }
    };
    let exe = expand_env(exe.trim().trim_matches('"'));
    (exe.contains(['\\', '/', ':'])).then_some(exe)
}

fn module_of(clsid: &str) -> Module {
    let id = bare_clsid(clsid);
    let class = format!(r"CLSID\{id}");
    let inproc = read(HKEY_CLASSES_ROOT, &format!(r"{class}\InprocServer32"), "").map(|s| s.trim_matches('"').trim().to_string()).filter(|s| !s.is_empty());
    if let Some(raw) = inproc {
        let path = expand_env(&raw);
        return Module { kind: Kind::Inproc, path, package: String::new(), raw };
    }
    // packaged / sparse COM servers: PackageId can be a value of the CLSID key, its PackageId subkey or InprocServer32
    let pkg = read(HKEY_CLASSES_ROOT, &class, "PackageId")
        .or_else(|| read(HKEY_CLASSES_ROOT, &format!(r"{class}\PackageId"), ""))
        .or_else(|| read(HKEY_CLASSES_ROOT, &format!(r"{class}\InprocServer32"), "PackageId"));
    let local = read(HKEY_CLASSES_ROOT, &format!(r"{class}\LocalServer32"), "");
    if let Some(package) = pkg {
        return Module { kind: Kind::Package, path: String::new(), package, raw: local.unwrap_or_default() };
    }
    if let Some(raw) = local {
        let path = exe_of_command(&raw).unwrap_or_default();
        return Module { kind: Kind::LocalServer, path, package: String::new(), raw };
    }
    Module { kind: Kind::None, path: String::new(), package: String::new(), raw: String::new() }
}

/// File version information of a module (company, product, description, version).
fn version_info(path: &str) -> VersionInfo {
    use windows_sys::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
    unsafe {
        let w = sys::wide(path);
        let size = GetFileVersionInfoSizeW(w.as_ptr(), null_mut());
        if size == 0 { return VersionInfo::default(); }
        let mut buf = vec![0u8; size as usize];
        if GetFileVersionInfoW(w.as_ptr(), 0, size, buf.as_mut_ptr() as _) == 0 { return VersionInfo::default(); }
        let mut langs: Vec<(u16, u16)> = vec![];
        let (mut p, mut n) = (null_mut(), 0u32);
        if VerQueryValueW(buf.as_ptr() as _, sys::wide(r"\VarFileInfo\Translation").as_ptr(), &mut p, &mut n) != 0 && n >= 4 {
            let pairs = std::slice::from_raw_parts(p as *const u16, (n / 2) as usize);
            for pair in pairs.chunks_exact(2) { langs.push((pair[0], pair[1])); }
        }
        langs.push((0x0409, 0x04B0)); // en-US Unicode, then en-US Windows-1252
        langs.push((0x0409, 0x04E4));
        let field = |keys: &[&str]| -> String {
            for &(lang, cp) in &langs {
                for key in keys {
                    let q = sys::wide(&format!(r"\StringFileInfo\{lang:04x}{cp:04x}\{key}"));
                    let (mut v, mut vn) = (null_mut(), 0u32);
                    if VerQueryValueW(buf.as_ptr() as _, q.as_ptr(), &mut v, &mut vn) != 0 && vn > 1 {
                        let s = String::from_utf16_lossy(std::slice::from_raw_parts(v as *const u16, vn as usize - 1)).trim().to_string();
                        if !s.is_empty() { return s; }
                    }
                }
            }
            String::new()
        };
        VersionInfo { description: field(&["FileDescription"]), product: field(&["ProductName"]), company: field(&["CompanyName"]), version: field(&["FileVersion", "ProductVersion"]) }
    }
}

// ── public surface ─────────────────────────────────────────────────────────────────────────────────────────────

pub(super) fn facts(key: &str, clsid: &str) -> Facts {
    let m = module_of(clsid);
    let file_exists = !m.path.is_empty() && Path::new(&m.path).is_file();
    let ver = if file_exists { version_info(&m.path) } else { VersionInfo::default() };
    let program = if file_exists && !is_system_path(&m.path) { program_of(&m.path).unwrap_or_default() } else { String::new() };
    let name = super::display_name(key, clsid, &m.path, ver.label(), &program);
    let dir = if m.path.is_empty() { String::new() } else { Path::new(&m.path).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default() };
    let kind = match m.kind {
        Kind::Inproc => "InprocServer32",
        Kind::LocalServer => "LocalServer32",
        Kind::Package => "PackageId",
        Kind::None => "",
    };
    Facts {
        name,
        clsid: clsid.to_string(),
        key: key.to_string(),
        program,
        company: ver.company.clone(),
        feature: known::describe(clsid).unwrap_or("").to_string(),
        path: m.path,
        dir,
        kind,
        raw: m.raw,
        package: m.package,
        file_exists,
        description: ver.description,
        version: ver.version,
    }
}

/// The line under the row title: belonging program, module path and CLSID, joined with " · ".
pub(super) fn subtitle(f: &Facts) -> String {
    let module = if !f.path.is_empty() { f.path.as_str() } else if !f.package.is_empty() { f.package.as_str() } else { f.raw.as_str() };
    let mut parts: Vec<&str> = vec![];
    if !f.program.is_empty() { parts.push(&f.program); }
    if !module.is_empty() { parts.push(module); }
    parts.push(&f.clsid);
    parts.join(" · ")
}

/// The lines shown when the row is expanded.
pub(super) fn details(f: &Facts, roots: &[&str]) -> Vec<Detail> {
    let dash = || "—".to_string();
    let mut out = vec![
        Detail::Info(t!("Программа", "Program", ar: "البرنامج", ja: "プログラム", pt: "Programa", zh: "所属程序", es: "Programa", de: "Programm", fr: "Programme", tr: "Program", tw: "所屬程式", uk: "Програма").into(), if f.program.is_empty() { dash() } else { f.program.clone() }),
        Detail::Info(t!("Компания", "Company", ar: "الشركة", ja: "会社", pt: "Empresa", zh: "所属公司", es: "Empresa", de: "Unternehmen", fr: "Société", tr: "Şirket", tw: "所屬公司", uk: "Компанія").into(), if f.company.is_empty() { dash() } else { f.company.clone() }),
        Detail::Info(t!("Назначение", "Function", ar: "الوظيفة", ja: "機能", pt: "Função", zh: "功能", es: "Función", de: "Funktion", fr: "Fonction", tr: "İşlev", tw: "功能", uk: "Призначення").into(), if f.feature.is_empty() {
            t!("нет описания (добавьте в menu/known.rs)", "no description yet (add it to menu/known.rs)", ar: "لا يوجد وصف (أضفه في menu/known.rs)", ja: "説明未登録（menu/known.rs に追加できます）", pt: "sem descrição (adicione em menu/known.rs)", zh: "未收录说明（可在 menu/known.rs 添加）", es: "sin descripción (añádela en menu/known.rs)", de: "keine Beschreibung (in menu/known.rs ergänzen)", fr: "pas encore de description (à ajouter dans menu/known.rs)", tr: "açıklama yok (menu/known.rs dosyasına ekleyin)", tw: "尚未收錄說明（可在 menu/known.rs 新增）", uk: "немає опису (додайте в menu/known.rs)").into()
        } else { f.feature.clone() }),
    ];
    let dir_label = t!("Папка установки", "Install folder", ar: "مجلد التثبيت", ja: "インストール フォルダー", pt: "Pasta de instalação", zh: "安装目录", es: "Carpeta de instalación", de: "Installationsordner", fr: "Dossier d’installation", tr: "Kurulum klasörü", tw: "安裝目錄", uk: "Папка встановлення").to_string();
    if !f.dir.is_empty() && f.file_exists {
        out.push(Detail::Folder { label: dir_label, dir: f.dir.clone(), target: f.path.clone() });
    } else {
        out.push(Detail::Info(dir_label, if f.dir.is_empty() { dash() } else { f.dir.clone() }));
    }
    if !f.path.is_empty() {
        out.push(Detail::Info(t!("Файл", "File", ar: "الملف", ja: "ファイル", pt: "Arquivo", zh: "文件", es: "Archivo", de: "Datei", fr: "Fichier", tr: "Dosya", tw: "檔案", uk: "Файл").into(), f.path.clone()));
    } else if !f.package.is_empty() || !f.raw.is_empty() {
        let server = if !f.package.is_empty() { f.package.clone() } else { f.raw.clone() };
        out.push(Detail::Info(t!("Сервер / пакет", "Server / package", ar: "الخادم / الحزمة", ja: "サーバー / パッケージ", pt: "Servidor / pacote", zh: "程序 / 包", es: "Servidor / paquete", de: "Server / Paket", fr: "Serveur / package", tr: "Sunucu / paket", tw: "程式 / 套件", uk: "Сервер / пакет").into(), server));
    }
    if !f.version.is_empty() {
        out.push(Detail::Info(t!("Версия", "Version", ar: "الإصدار", ja: "バージョン", pt: "Versão", zh: "版本", es: "Versión", de: "Version", fr: "Version", tr: "Sürüm", tw: "版本", uk: "Версія").into(), f.version.clone()));
    }
    if !f.description.is_empty() && f.description != f.name {
        out.push(Detail::Info(t!("Описание", "Description", ar: "الوصف", ja: "説明", pt: "Descrição", zh: "描述", es: "Descripción", de: "Beschreibung", fr: "Description", tr: "Açıklama", tw: "描述", uk: "Опис").into(), f.description.clone()));
    }
    out.push(Detail::Info(t!("Способ загрузки", "Loaded as", ar: "طريقة التحميل", ja: "読み込み方式", pt: "Carregado como", zh: "加载方式", es: "Cargado como", de: "Geladen als", fr: "Chargé en tant que", tr: "Yükleme biçimi", tw: "載入方式", uk: "Спосіб завантаження").into(), if f.kind.is_empty() { dash() } else { f.kind.to_string() }));
    out.push(Detail::Info(t!("Где зарегистрирован", "Registered under", ar: "مكان التسجيل", ja: "登録場所", pt: "Registrado em", zh: "注册位置", es: "Registrado en", de: "Registriert unter", fr: "Enregistré sous", tr: "Kayıtlı olduğu yer", tw: "註冊位置", uk: "Де зареєстровано").into(), if roots.is_empty() { dash() } else { roots.join(", ") }));
    out.push(Detail::Info(t!("Ключ реестра", "Registry key", ar: "مفتاح التسجيل", ja: "レジストリ キー", pt: "Chave do registro", zh: "注册表键", es: "Clave del registro", de: "Registrierungsschlüssel", fr: "Clé de registre", tr: "Kayıt defteri anahtarı", tw: "登錄機碼", uk: "Ключ реєстру").into(), if f.key.is_empty() { dash() } else { f.key.clone() }));
    out.push(Detail::Info("CLSID".into(), f.clsid.clone()));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_paths_are_recognised_by_folder_boundary() {
        assert!(under_root(r"C:\Windows\System32\shell32.dll", r"C:\Windows"));
        assert!(under_root(r"c:/windows/system32/a.dll", r"C:\Windows\"));
        assert!(!under_root(r"C:\WindowsApps\app.dll", r"C:\Windows"));
        assert!(!under_root(r"D:\Program Files\7-Zip\7-zip.dll", r"C:\Windows"));
    }

    #[test]
    fn local_server_commands_yield_their_executable() {
        assert_eq!(exe_of_command(r#""C:\Program Files\App\app.exe" /Embedding"#).as_deref(), Some(r"C:\Program Files\App\app.exe"));
        assert_eq!(exe_of_command(r"C:\Program Files\App\app.exe /Embedding").as_deref(), Some(r"C:\Program Files\App\app.exe"));
        assert_eq!(exe_of_command(r"C:\Windows\System32\svchost.exe -k netsvcs -p").as_deref(), Some(r"C:\Windows\System32\svchost.exe"));
        assert_eq!(exe_of_command(r"C:\Apps\srv.com -x").as_deref(), Some(r"C:\Apps\srv.com"));
        assert_eq!(exe_of_command("sshsrv"), None, "a bare COM service name is no module");
        assert_eq!(exe_of_command(""), None);
    }

    #[test]
    fn version_labels_match_the_old_usability_rule() {
        let v = |d: &str, p: &str| VersionInfo { description: d.into(), product: p.into(), ..Default::default() };
        assert_eq!(v("7-Zip Shell Extension", "7-Zip").label(), Some("7-Zip Shell Extension"));
        assert_eq!(v("", "WinRAR").label(), Some("WinRAR"));
        assert_eq!(v("<no description>", "TODO: fill in").label(), None);
        assert_eq!(v(&"x".repeat(65), "Product").label(), Some("Product"));
    }
}
