//! DNS actions: adapter/mode choices, address prompts, the elevated `--dns` helper and its arguments.
use super::*;
use super::win;

pub(crate) fn adapter_choices() -> Option<(Vec<String>, Option<usize>)> {
    let data = netdata::get()?;
    let list: Vec<(u128, String)> = data.adapters.iter().filter_map(|a| a.guid.map(|g| (g, a.name.clone()))).collect();
    if list.len() < 2 {
        return None;
    }
    let cur = selected().and_then(|g| list.iter().position(|(id, _)| *id == g));
    Some((list.into_iter().map(|(_, n)| n).collect(), cur))
}

pub(crate) fn select_adapter(i: usize) {
    let Some(data) = netdata::get() else { return };
    if let Some(g) = data.adapters.iter().filter_map(|a| a.guid).nth(i) {
        set_selected(g);
    }
}

pub(crate) fn mode_choices(v6: bool) -> Option<(Vec<String>, Option<usize>)> {
    let items = vec![
        t!("Автоматически (DHCP)", "Automatic (DHCP)", ar: "تلقائي (DHCP)", ja: "自動 (DHCP)", pt: "Automática (DHCP)", zh: "自动 (DHCP)", es: "Automática (DHCP)", de: "Automatisch (DHCP)", fr: "Automatique (DHCP)", tr: "Otomatik (DHCP)", tw: "自動 (DHCP)", uk: "Автоматично (DHCP)").into(),
        t!("Вручную", "Manual", ar: "يدوي", ja: "手動", pt: "Manual", zh: "手动", es: "Manual", de: "Manuell", fr: "Manuelle", tr: "Elle", tw: "手動", uk: "Вручну").into(),
    ];
    Some((items, Some(usize::from(is_manual(v6)))))
}

/// Choosing a mode: Manual asks for the preferred server first; Automatic clears the static lists.
pub(crate) unsafe fn choose_mode(hwnd: HWND, v6: bool, i: usize) {
    let v = view();
    if i == 0 && is_manual(v6) {
        apply(v.guid, &v.name, v6, None);
    } else if i == 1 && !is_manual(v6) {
        unsafe { open_prompt(hwnd, Prompt::Dns { guid: v.guid, name: v.name, v6, alt: false }) };
    }
}

pub(crate) unsafe fn edit_prompt(hwnd: HWND, v6: bool, alt: bool) {
    let v = view();
    let list = if v6 { &v.v6 } else { &v.v4 };
    let initial = if alt { list.get(1).cloned().unwrap_or_default() } else { list.first().cloned().unwrap_or_default() };
    unsafe { open_prompt_text(hwnd, Prompt::Dns { guid: v.guid, name: v.name, v6, alt }, &initial) };
}

/// An empty alternate clears it; an address must parse as an IP of that family.
pub(crate) fn valid_entry(s: &str, v6: bool, alt: bool) -> bool {
    let t = s.trim();
    if t.is_empty() {
        return alt;
    }
    t.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_ipv6() == v6)
}

pub(crate) fn entry_error(v6: bool) -> String {
    if v6 {
        t!("Введите корректный адрес IPv6 (например 2606:4700:4700::1111)", "Enter a valid IPv6 address (for example 2606:4700:4700::1111)", ar: "أدخل عنوان IPv6 صالحًا (مثل 2606:4700:4700::1111)", ja: "有効な IPv6 アドレスを入力してください (例: 2606:4700:4700::1111)", pt: "Digite um endereço IPv6 válido (por exemplo 2606:4700:4700::1111)", zh: "请输入有效的 IPv6 地址（例如 2606:4700:4700::1111）", es: "Escribe una dirección IPv6 válida (por ejemplo 2606:4700:4700::1111)", de: "Geben Sie eine gültige IPv6-Adresse ein (z. B. 2606:4700:4700::1111)", fr: "Saisissez une adresse IPv6 valide (par exemple 2606:4700:4700::1111)", tr: "Geçerli bir IPv6 adresi girin (ör. 2606:4700:4700::1111)", tw: "請輸入有效的 IPv6 位址（例如 2606:4700:4700::1111）", uk: "Введіть коректну адресу IPv6 (наприклад 2606:4700:4700::1111)").into()
    } else {
        t!("Введите корректный адрес IPv4 (например 1.1.1.1)", "Enter a valid IPv4 address (for example 1.1.1.1)", ar: "أدخل عنوان IPv4 صالحًا (مثل 1.1.1.1)", ja: "有効な IPv4 アドレスを入力してください (例: 1.1.1.1)", pt: "Digite um endereço IPv4 válido (por exemplo 1.1.1.1)", zh: "请输入有效的 IPv4 地址（例如 1.1.1.1）", es: "Escribe una dirección IPv4 válida (por ejemplo 1.1.1.1)", de: "Geben Sie eine gültige IPv4-Adresse ein (z. B. 1.1.1.1)", fr: "Saisissez une adresse IPv4 valide (par exemple 1.1.1.1)", tr: "Geçerli bir IPv4 adresi girin (ör. 1.1.1.1)", tw: "請輸入有效的 IPv4 位址（例如 1.1.1.1）", uk: "Введіть коректну адресу IPv4 (наприклад 1.1.1.1)").into()
    }
}

/// Saves an address from the prompt, keeping the other slot's server.
pub(crate) fn save(guid: u128, name: &str, v6: bool, alt: bool, text: &str) {
    let cur = win::static_servers(guid, v6);
    let s = text.trim();
    let mut list: Vec<String> = vec![];
    if alt {
        if let Some(p) = cur.first() {
            list.push(p.clone());
        }
        if !s.is_empty() {
            list.push(s.to_string());
        }
    } else {
        list.push(s.to_string());
        if let Some(a) = cur.get(1) {
            list.push(a.clone());
        }
    }
    if !list.is_empty() {
        apply(guid, name, v6, Some(list));
    }
}

/// Applies static servers (or Automatic, `None`) in an elevated helper so UAC asks the user.
fn apply(guid: u128, name: &str, v6: bool, servers: Option<Vec<String>>) {
    let clean: Option<Vec<String>> = servers.map(|v| v.into_iter().map(|s| s.trim().to_string()).filter(|s| valid_entry(s, v6, false)).take(2).collect());
    let servers = clean.filter(|v| !v.is_empty());
    let name = name.to_string();
    std::thread::spawn(move || {
        let mut args: Vec<String> = vec!["--dns".into(), format!("{guid:032x}"), if v6 { "6" } else { "4" }.into()];
        match &servers {
            Some(v) => {
                args.push("set".into());
                args.extend(v.iter().cloned());
            }
            None => args.push("auto".into()),
        }
        let msg = match run_elevated(&args) {
            Ok(0) => match &servers {
                Some(v) => tf!("DNS «{}»: {}", "DNS \"{}\": {}", ar: "DNS «{}»: {}", ja: "DNS「{}」: {}", pt: "DNS \"{}\": {}", zh: "DNS“{}”：{}", es: "DNS «{}»: {}", de: "DNS „{}“: {}", fr: "DNS « {} » : {}", tr: "DNS \"{}\": {}", tw: "DNS「{}」：{}", uk: "DNS «{}»: {}", name, v.join(", ")),
                None => tf!("DNS «{}»: автоматически (DHCP)", "DNS \"{}\": automatic (DHCP)", ar: "DNS «{}»: تلقائي (DHCP)", ja: "DNS「{}」: 自動 (DHCP)", pt: "DNS \"{}\": automática (DHCP)", zh: "DNS“{}”：自动 (DHCP)", es: "DNS «{}»: automática (DHCP)", de: "DNS „{}“: automatisch (DHCP)", fr: "DNS « {} » : automatique (DHCP)", tr: "DNS \"{}\": otomatik (DHCP)", tw: "DNS「{}」：自動 (DHCP)", uk: "DNS «{}»: автоматично (DHCP)", name),
            },
            Ok(code) => tf!("Не удалось изменить DNS «{}» (код {})", "Could not change DNS for \"{}\" (error {})", ar: "تعذّر تغيير DNS لـ\"{}\" (الخطأ {})", ja: "「{}」の DNS を変更できませんでした (エラー {})", pt: "Não foi possível alterar o DNS de \"{}\" (erro {})", zh: "无法更改“{}”的 DNS（错误 {}）", es: "No se pudo cambiar el DNS de «{}» (error {})", de: "DNS für „{}“ konnte nicht geändert werden (Fehler {})", fr: "Impossible de modifier le DNS de « {} » (erreur {})", tr: "\"{}\" DNS ayarları değiştirilemedi (hata {})", tw: "無法變更「{}」的 DNS（錯誤 {}）", uk: "Не вдалося змінити DNS для «{}» (код {})", name, code),
            Err(true) => t!("Отменено", "Cancelled", ar: "أُلغي", ja: "キャンセルされました", pt: "Cancelado", zh: "已取消", es: "Cancelado", de: "Abgebrochen", fr: "Annulé", tr: "İptal edildi", tw: "已取消", uk: "Скасовано").into(),
            Err(false) => t!("Не удалось запустить смену DNS-серверов", "Could not start changing DNS servers", ar: "تعذّر بدء تغيير خوادم DNS", ja: "DNS サーバーの変更を開始できませんでした", pt: "Não foi possível iniciar a alteração dos servidores DNS", zh: "无法启动 DNS 服务器更改", es: "No se pudo iniciar el cambio de servidores DNS", de: "Ändern der DNS-Server konnte nicht gestartet werden", fr: "Impossible de démarrer la modification des serveurs DNS", tr: "DNS sunucularını değiştirme başlatılamadı", tw: "無法開始變更 DNS 伺服器", uk: "Не вдалося запустити зміну DNS-серверів").into(),
        };
        note(msg);
    });
}

/// Entry point of the elevated helper: `rust-settings.exe --dns <guid> <4|6> auto|set <server>...`.
pub(crate) fn run_cli(args: &[String]) -> i32 {
    let Some((guid, v6, servers)) = parse_args(args) else { return 2 };
    let rc = win::set_servers(guid, v6, servers.as_deref());
    if rc == 0 { 0 } else { rc as i32 }
}

fn parse_args(args: &[String]) -> Option<(u128, bool, Option<Vec<String>>)> {
    let (g, fam) = (args.first()?, args.get(1)?.as_str());
    let h: String = g.chars().filter(|c| *c != '-' && *c != '{' && *c != '}').collect();
    if h.len() != 32 || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let guid = u128::from_str_radix(&h, 16).ok()?;
    let v6 = match fam {
        "4" => false,
        "6" => true,
        _ => return None,
    };
    match args.get(2).map(String::as_str)? {
        "auto" if args.len() == 3 => Some((guid, v6, None)),
        "set" if (4..=5).contains(&args.len()) => {
            let v: Vec<String> = args[3..].iter().map(|s| s.trim().to_string()).collect();
            if v.is_empty() || v.len() > 2 || !v.iter().all(|s| valid_entry(s, v6, false)) {
                return None;
            }
            Some((guid, v6, Some(v)))
        }
        _ => None,
    }
}

/// Runs this exe elevated with `args`; `Ok(code)` from the helper, `Err(true)` when UAC was cancelled, `Err(false)` otherwise.
fn run_elevated(args: &[String]) -> Result<u32, bool> {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, ERROR_CANCELLED, GetLastError},
        System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject},
        UI::{Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW}, WindowsAndMessaging::SW_HIDE},
    };
    let me = std::env::current_exe().map_err(|_| false)?;
    let width = crate::sys::wide;
    let params = args.join(" ");
    let (verb, exe, params) = (width("runas"), width(&me.to_string_lossy()), width(&params));
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS;
    info.lpVerb = verb.as_ptr();
    info.lpFile = exe.as_ptr();
    info.lpParameters = params.as_ptr();
    info.nShow = SW_HIDE;
    unsafe {
        if ShellExecuteExW(&mut info) == 0 {
            return Err(GetLastError() == ERROR_CANCELLED);
        }
        if info.hProcess.is_null() {
            return Err(false);
        }
        WaitForSingleObject(info.hProcess, INFINITE);
        let mut code = 1u32;
        GetExitCodeProcess(info.hProcess, &mut code);
        CloseHandle(info.hProcess);
        Ok(code)
    }
}

pub(crate) fn flush() -> bool {
    win::flush_cache()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_accept_only_their_family_and_allow_an_empty_alternate() {
        assert!(valid_entry("8.8.8.8", false, false));
        assert!(valid_entry(" 1.1.1.1 ", false, true));
        assert!(!valid_entry("2606:4700:4700::1111", false, false));
        assert!(!valid_entry("", false, false));
        assert!(valid_entry("", false, true));
        assert!(valid_entry("2606:4700:4700::1111", true, false));
        assert!(!valid_entry("8.8.8.8", true, false));
        assert!(!valid_entry("nonsense", true, true));
    }

    #[test]
    fn helper_arguments_are_strict() {
        let a = |xs: &[&str]| xs.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let g = "7705412b0ecb437896440bbfd36ea616";
        assert_eq!(parse_args(&a(&[g, "4", "auto"])), Some((0x7705412b0ecb437896440bbfd36ea616, false, None)));
        assert_eq!(parse_args(&a(&["{7705412B-0ECB-4378-9644-0BBFD36EA616}", "6", "set", "2606:4700:4700::1111"])), Some((0x7705412b0ecb437896440bbfd36ea616, true, Some(vec!["2606:4700:4700::1111".into()]))));
        assert_eq!(parse_args(&a(&[g, "4", "set", "1.1.1.1", "8.8.8.8"])).map(|x| x.2), Some(Some(vec!["1.1.1.1".into(), "8.8.8.8".into()])));
        assert_eq!(parse_args(&a(&[g, "4", "set"])), None);
        assert_eq!(parse_args(&a(&[g, "4", "set", "1.1.1.1", "1.0.0.1", "9.9.9.9"])), None);
        assert_eq!(parse_args(&a(&[g, "4", "set", "2606:4700:4700::1111"])), None);
        assert_eq!(parse_args(&a(&["bad", "4", "auto"])), None);
        assert_eq!(parse_args(&a(&[g, "5", "auto"])), None);
        assert_eq!(parse_args(&a(&[g, "4", "maybe"])), None);
    }
}
