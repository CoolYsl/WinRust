//! DNS servers on the Network page (after mobile hotspot, before VPN): per adapter manual IPv4/IPv6 servers or automatic
//! (DHCP), read through GetInterfaceDnsSettings; changes and clearing go through an elevated `--dns` helper.
use super::*;
use std::cell::{Cell, RefCell};

mod act;
mod win;
pub(crate) use act::{
    adapter_choices, choose_mode, edit_prompt, entry_error, flush, mode_choices, run_cli, save,
    select_adapter, valid_entry,
};

/// The selected adapter and its DNS lists, filled while the rows are built; value callbacks read it from here.
#[derive(Clone, Default)]
pub(super) struct View {
    pub(super) guid: u128,
    pub(super) name: String,
    pub(super) v4: Vec<String>,
    pub(super) v6: Vec<String>,
}

thread_local! {
    static SEL: Cell<Option<u128>> = const { Cell::new(None) };
    static VIEW: RefCell<Option<View>> = const { RefCell::new(None) };
}

pub(super) fn view() -> View {
    VIEW.with_borrow(|v| v.clone()).unwrap_or_default()
}

pub(super) fn selected() -> Option<u128> {
    SEL.get()
}

pub(super) fn set_selected(guid: u128) {
    SEL.set(Some(guid));
}

pub(super) fn is_manual(v6: bool) -> bool {
    let v = view();
    !(if v6 { v.v6 } else { v.v4 }).is_empty()
}

fn auto_label() -> String {
    t!("Автоматически (DHCP)", "Automatic (DHCP)", ar: "تلقائي (DHCP)", ja: "自動 (DHCP)", pt: "Automática (DHCP)", zh: "自动 (DHCP)", es: "Automática (DHCP)", de: "Automatisch (DHCP)", fr: "Automatique (DHCP)", tr: "Otomatik (DHCP)", tw: "自動 (DHCP)", uk: "Автоматично (DHCP)").into()
}

fn manual_label() -> String {
    t!("Вручную", "Manual", ar: "يدوي", ja: "手動", pt: "Manual", zh: "手动", es: "Manual", de: "Manuell", fr: "Manuelle", tr: "Elle", tw: "手動", uk: "Вручну").into()
}

fn not_set() -> String {
    t!("не задан", "not set", ar: "غير معيّن", ja: "未設定", pt: "não definido", zh: "未设置", es: "sin configurar", de: "nicht festgelegt", fr: "non défini", tr: "ayarlanmamış", tw: "未設定", uk: "не задано").into()
}

pub(crate) fn adapter_text() -> String {
    view().name
}

pub(crate) fn mode4_text() -> String {
    if is_manual(false) { manual_label() } else { auto_label() }
}

pub(crate) fn mode6_text() -> String {
    if is_manual(true) { manual_label() } else { auto_label() }
}

fn pref_text(v6: bool) -> String {
    let v = view();
    (if v6 { &v.v6 } else { &v.v4 }).first().cloned().unwrap_or_default()
}

fn alt_text(v6: bool) -> String {
    let v = view();
    (if v6 { &v.v6 } else { &v.v4 }).get(1).cloned().unwrap_or_else(not_set)
}

pub(crate) fn pref4_text() -> String {
    pref_text(false)
}

pub(crate) fn alt4_text() -> String {
    alt_text(false)
}

pub(crate) fn pref6_text() -> String {
    pref_text(true)
}

pub(crate) fn alt6_text() -> String {
    alt_text(true)
}

fn list_or_dash(v: &[String]) -> String {
    if v.is_empty() { "—".into() } else { v.join(", ") }
}

fn family(dns: &[String], want6: bool) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for s in dns {
        if let Ok(ip) = s.parse::<std::net::IpAddr>() {
            if ip.is_ipv6() == want6 {
                let t = ip.to_string();
                if !out.contains(&t) {
                    out.push(t);
                }
            }
        }
    }
    out
}

/// The DNS block of the Network page for the selected adapter (the first connected one until the user picks another).
pub(crate) fn rows(adapters: &[net::Adapter]) -> Vec<Row> {
    let head = Row::Header("DNS".into());
    let usable: Vec<&net::Adapter> = adapters.iter().filter(|a| a.guid.is_some()).collect();
    let sel = SEL.get().and_then(|g| usable.iter().copied().find(|a| a.guid == Some(g))).or_else(|| usable.first().copied());
    let Some(sel) = sel else {
        VIEW.with_borrow_mut(|v| *v = None);
        return vec![head, Row::Info(t!("DNS-серверы", "DNS servers", ar: "خوادم DNS", ja: "DNS サーバー", pt: "Servidores DNS", zh: "DNS 服务器", es: "Servidores DNS", de: "DNS-Server", fr: "Serveurs DNS", tr: "DNS sunucuları", tw: "DNS 伺服器", uk: "DNS-сервери").into(), t!("сетевой адаптер не найден", "no network adapter", ar: "لم يُعثر على محوّل شبكة", ja: "ネットワーク アダプターが見つかりません", pt: "nenhum adaptador de rede", zh: "未找到网络适配器", es: "no se encontró un adaptador de red", de: "kein Netzwerkadapter gefunden", fr: "aucun adaptateur réseau", tr: "ağ bağdaştırıcısı bulunamadı", tw: "找不到網路介面卡", uk: "мережевий адаптер не знайдено").into())];
    };
    let guid = sel.guid.unwrap_or_default();
    SEL.set(Some(guid));
    let v4 = win::static_servers(guid, false);
    let v6 = win::static_servers(guid, true);
    let eff4 = family(&sel.dns, false);
    let eff6 = family(&sel.dns, true);
    VIEW.with_borrow_mut(|v| *v = Some(View { guid, name: sel.name.clone(), v4: v4.clone(), v6: v6.clone() }));
    let mut out = vec![head];
    let adapter = t!("Сетевой адаптер", "Network adapter", ar: "محوّل الشبكة", ja: "ネットワーク アダプター", pt: "Adaptador de rede", zh: "网络适配器", es: "Adaptador de red", de: "Netzwerkadapter", fr: "Adaptateur réseau", tr: "Ağ bağdaştırıcısı", tw: "網路介面卡", uk: "Мережевий адаптер").to_string();
    if usable.len() > 1 {
        out.push(Row::Cycle(adapter, adapter_text, Op::DnsAdapter));
    } else {
        out.push(Row::Info(adapter, sel.name.clone()));
    }
    let mode4 = t!("Назначение DNS (IPv4)", "IPv4 DNS assignment", ar: "تعيين DNS (IPv4)", ja: "IPv4 DNS の割り当て", pt: "Atribuição de DNS (IPv4)", zh: "IPv4 DNS 分配", es: "Asignación de DNS (IPv4)", de: "DNS-Zuweisung (IPv4)", fr: "Attribution DNS (IPv4)", tr: "IPv4 DNS ataması", tw: "IPv4 DNS 指派", uk: "Призначення DNS (IPv4)").to_string();
    out.push(Row::Cycle(mode4, mode4_text, Op::DnsMode4));
    if v4.is_empty() {
        let label = t!("DNS-серверы (IPv4)", "DNS servers (IPv4)", ar: "خوادم DNS (IPv4)", ja: "DNS サーバー (IPv4)", pt: "Servidores DNS (IPv4)", zh: "DNS 服务器 (IPv4)", es: "Servidores DNS (IPv4)", de: "DNS-Server (IPv4)", fr: "Serveurs DNS (IPv4)", tr: "DNS sunucuları (IPv4)", tw: "DNS 伺服器 (IPv4)", uk: "DNS-сервери (IPv4)").to_string();
        out.push(Row::Info(label, list_or_dash(&eff4)));
    } else {
        let pref = t!("Предпочитаемый DNS (IPv4)", "Preferred DNS (IPv4)", ar: "خادم DNS المفضل (IPv4)", ja: "優先 DNS (IPv4)", pt: "DNS preferencial (IPv4)", zh: "首选 DNS (IPv4)", es: "DNS preferido (IPv4)", de: "Bevorzugter DNS (IPv4)", fr: "DNS préféré (IPv4)", tr: "Tercih edilen DNS (IPv4)", tw: "慣用 DNS (IPv4)", uk: "Бажаний DNS (IPv4)").to_string();
        let alt = t!("Альтернативный DNS (IPv4)", "Alternate DNS (IPv4)", ar: "خادم DNS البديل (IPv4)", ja: "代替 DNS (IPv4)", pt: "DNS alternativo (IPv4)", zh: "备用 DNS (IPv4)", es: "DNS alternativo (IPv4)", de: "Alternativer DNS (IPv4)", fr: "DNS auxiliaire (IPv4)", tr: "Alternatif DNS (IPv4)", tw: "備用 DNS (IPv4)", uk: "Альтернативний DNS (IPv4)").to_string();
        out.push(Row::Cycle(pref, pref4_text, Op::DnsAddr { v6: false, alt: false }));
        out.push(Row::Cycle(alt, alt4_text, Op::DnsAddr { v6: false, alt: true }));
    }
    let mode6 = t!("Назначение DNS (IPv6)", "IPv6 DNS assignment", ar: "تعيين DNS (IPv6)", ja: "IPv6 DNS の割り当て", pt: "Atribuição de DNS (IPv6)", zh: "IPv6 DNS 分配", es: "Asignación de DNS (IPv6)", de: "DNS-Zuweisung (IPv6)", fr: "Attribution DNS (IPv6)", tr: "IPv6 DNS ataması", tw: "IPv6 DNS 指派", uk: "Призначення DNS (IPv6)").to_string();
    out.push(Row::Cycle(mode6, mode6_text, Op::DnsMode6));
    if v6.is_empty() {
        let label = t!("DNS-серверы (IPv6)", "DNS servers (IPv6)", ar: "خوادم DNS (IPv6)", ja: "DNS サーバー (IPv6)", pt: "Servidores DNS (IPv6)", zh: "DNS 服务器 (IPv6)", es: "Servidores DNS (IPv6)", de: "DNS-Server (IPv6)", fr: "Serveurs DNS (IPv6)", tr: "DNS sunucuları (IPv6)", tw: "DNS 伺服器 (IPv6)", uk: "DNS-сервери (IPv6)").to_string();
        out.push(Row::Info(label, list_or_dash(&eff6)));
    } else {
        let pref = t!("Предпочитаемый DNS (IPv6)", "Preferred DNS (IPv6)", ar: "خادم DNS المفضل (IPv6)", ja: "優先 DNS (IPv6)", pt: "DNS preferencial (IPv6)", zh: "首选 DNS (IPv6)", es: "DNS preferido (IPv6)", de: "Bevorzugter DNS (IPv6)", fr: "DNS préféré (IPv6)", tr: "Tercih edilen DNS (IPv6)", tw: "慣用 DNS (IPv6)", uk: "Бажаний DNS (IPv6)").to_string();
        let alt = t!("Альтернативный DNS (IPv6)", "Alternate DNS (IPv6)", ar: "خادم DNS البديل (IPv6)", ja: "代替 DNS (IPv6)", pt: "DNS alternativo (IPv6)", zh: "备用 DNS (IPv6)", es: "DNS alternativo (IPv6)", de: "Alternativer DNS (IPv6)", fr: "DNS auxiliaire (IPv6)", tr: "Alternatif DNS (IPv6)", tw: "備用 DNS (IPv6)", uk: "Альтернативний DNS (IPv6)").to_string();
        out.push(Row::Cycle(pref, pref6_text, Op::DnsAddr { v6: true, alt: false }));
        out.push(Row::Cycle(alt, alt6_text, Op::DnsAddr { v6: true, alt: true }));
    }
    out.push(Row::Item(t!("Очистить кэш DNS", "Flush DNS cache", ar: "مسح ذاكرة DNS المؤقتة", ja: "DNS キャッシュをクリア", pt: "Limpar cache DNS", zh: "刷新 DNS 缓存", es: "Vaciar caché de DNS", de: "DNS-Cache leeren", fr: "Vider le cache DNS", tr: "DNS önbelleğini temizle", tw: "清除 DNS 快取", uk: "Очистити кеш DNS").into(), String::new(), Cmd::DnsFlush));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn family_separates_and_deduplicates_addresses() {
        let dns = ["192.168.31.1", "8.8.8.8", "192.168.31.1", "fe80::1", "2001:4860:4860::8888", "bad"].map(String::from);
        assert_eq!(family(&dns, false), ["192.168.31.1", "8.8.8.8"]);
        assert_eq!(family(&dns, true), ["fe80::1", "2001:4860:4860::8888"]);
    }
}
