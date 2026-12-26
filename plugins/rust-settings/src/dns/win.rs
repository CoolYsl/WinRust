//! Per-adapter DNS through GetInterfaceDnsSettings / SetInterfaceDnsSettings (iphlpapi, Windows 10 2004+) and a cache flush.
use windows_sys::Win32::{
    NetworkManagement::IpHelper::*,
    System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW},
};

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn guid(v: u128) -> windows_sys::core::GUID {
    windows_sys::core::GUID::from_u128(v)
}

fn text(p: *const u16) -> Vec<String> {
    if p.is_null() {
        return vec![];
    }
    let len = (0..4096).take_while(|&i| unsafe { *p.add(i) } != 0).count();
    let s = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(p, len) });
    s.split(|c: char| c == ',' || c.is_whitespace()).map(str::trim).filter(|x| !x.is_empty()).map(String::from).collect()
}

/// The static servers configured on `iface` (profile-level first, then adapter-level); empty means automatic (DHCP).
pub(super) fn static_servers(iface: u128, v6: bool) -> Vec<String> {
    let mut s = DNS_INTERFACE_SETTINGS {
        Version: DNS_INTERFACE_SETTINGS_VERSION1,
        Flags: if v6 { DNS_SETTING_IPV6 as u64 } else { 0 },
        ..Default::default()
    };
    let rc = unsafe { GetInterfaceDnsSettings(guid(iface), &mut s) };
    if rc != 0 {
        return vec![];
    }
    let (mut list, mut fallback) = (text(s.ProfileNameServer), text(s.NameServer));
    if list.is_empty() {
        std::mem::swap(&mut list, &mut fallback);
    }
    unsafe { FreeInterfaceDnsSettings(&mut s) };
    list.retain(|x| x.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_ipv6() == v6));
    list
}

/// Sets static servers for the adapter/profile pair (`Some`), or clears them back to automatic (`None`).
/// Returns 0 on success, otherwise the Win32 error code.
pub(super) fn set_servers(iface: u128, v6: bool, servers: Option<&[String]>) -> u32 {
    let flags = DNS_SETTING_NAMESERVER | DNS_SETTING_PROFILE_NAMESERVER | if v6 { DNS_SETTING_IPV6 } else { 0 };
    let mut s = DNS_INTERFACE_SETTINGS { Version: DNS_INTERFACE_SETTINGS_VERSION1, Flags: flags as u64, ..Default::default() };
    if let Some(v) = servers {
        let joined = v.join(",");
        let (mut ns, mut prof) = (wide(&joined), wide(&joined));
        s.NameServer = ns.as_mut_ptr();
        s.ProfileNameServer = prof.as_mut_ptr();
        return unsafe { SetInterfaceDnsSettings(guid(iface), &s) };
    }
    // automatic: clear both lists; a driver that refuses empty strings is given NULL pointers
    let (mut ns, mut prof) = (wide(""), wide(""));
    s.NameServer = ns.as_mut_ptr();
    s.ProfileNameServer = prof.as_mut_ptr();
    let rc = unsafe { SetInterfaceDnsSettings(guid(iface), &s) };
    if rc == 0 {
        return 0;
    }
    s.NameServer = std::ptr::null_mut();
    s.ProfileNameServer = std::ptr::null_mut();
    let rc2 = unsafe { SetInterfaceDnsSettings(guid(iface), &s) };
    if rc2 == 0 { 0 } else { rc }
}

/// Drops the resolver cache (DnsFlushResolverCache of dnsapi.dll).
pub(super) fn flush_cache() -> bool {
    unsafe {
        let name = wide("dnsapi.dll");
        let mut lib = GetModuleHandleW(name.as_ptr());
        if lib.is_null() {
            lib = LoadLibraryW(name.as_ptr());
        }
        if lib.is_null() {
            return false;
        }
        let Some(f) = GetProcAddress(lib, c"DnsFlushResolverCache".as_ptr() as *const u8) else { return false };
        f() != 0
    }
}
