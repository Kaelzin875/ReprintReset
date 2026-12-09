// SPDX-License-Identifier: AGPL-3.0-or-later
//! Leitura (somente leitura) do registro do Windows: impressoras instaladas,
//! portas TCP/IP/WSD e adaptadores IPv4. Os parsers ficam em `discovery`
//! (testáveis fora do Windows); aqui só entra a chamada Win32 via FFI.

#![cfg(windows)]

use crate::discovery::{
    build_installed_printers, InstalledPrinter, RegistryPort, RegistryPrinter, WsdDevice,
};
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::net::Ipv4Addr;
use std::os::windows::ffi::{OsStrExt, OsStringExt};

type Hkey = isize;
const HKEY_LOCAL_MACHINE: Hkey = 0x8000_0002u32 as i32 as isize;
const KEY_READ: u32 = 0x0002_0019;
const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;
const REG_MULTI_SZ: u32 = 7;
const ERROR_SUCCESS: i32 = 0;
const ERROR_MORE_DATA: i32 = 234;

#[link(name = "advapi32")]
extern "system" {
    fn RegOpenKeyExW(
        key: Hkey,
        sub_key: *const u16,
        options: u32,
        access: u32,
        result: *mut Hkey,
    ) -> i32;
    fn RegEnumKeyExW(
        key: Hkey,
        index: u32,
        name: *mut u16,
        name_len: *mut u32,
        reserved: *mut u32,
        class: *mut u16,
        class_len: *mut u32,
        last_write: *mut u64,
    ) -> i32;
    fn RegEnumValueW(
        key: Hkey,
        index: u32,
        name: *mut u16,
        name_len: *mut u32,
        reserved: *mut u32,
        value_type: *mut u32,
        data: *mut u8,
        data_len: *mut u32,
    ) -> i32;
    fn RegCloseKey(key: Hkey) -> i32;
}

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

struct Key(Hkey);

impl Drop for Key {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe { RegCloseKey(self.0) };
        }
    }
}

fn open(parent: Hkey, path: &str) -> Option<Key> {
    let mut key: Hkey = 0;
    let rc = unsafe { RegOpenKeyExW(parent, wide(path).as_ptr(), 0, KEY_READ, &mut key) };
    if rc == ERROR_SUCCESS && key != 0 {
        Some(Key(key))
    } else {
        None
    }
}

fn subkey_names(key: &Key) -> Vec<String> {
    let mut names = Vec::new();
    for index in 0..1024u32 {
        let mut buf = vec![0u16; 512];
        let mut len = buf.len() as u32;
        let rc = unsafe {
            RegEnumKeyExW(
                key.0,
                index,
                buf.as_mut_ptr(),
                &mut len,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if rc != ERROR_SUCCESS {
            break;
        }
        names.push(
            std::ffi::OsString::from_wide(&buf[..len as usize])
                .to_string_lossy()
                .to_string(),
        );
    }
    names
}

fn string_values(key: &Key) -> BTreeMap<String, String> {
    let mut values = BTreeMap::new();
    for index in 0..512u32 {
        let mut name_buf = vec![0u16; 512];
        let mut name_len = name_buf.len() as u32;
        let mut value_type: u32 = 0;
        let mut data_len: u32 = 0;
        let rc = unsafe {
            RegEnumValueW(
                key.0,
                index,
                name_buf.as_mut_ptr(),
                &mut name_len,
                std::ptr::null_mut(),
                &mut value_type,
                std::ptr::null_mut(),
                &mut data_len,
            )
        };
        if rc != ERROR_SUCCESS && rc != ERROR_MORE_DATA {
            break;
        }
        if !matches!(value_type, REG_SZ | REG_EXPAND_SZ | REG_MULTI_SZ) || data_len == 0 {
            continue;
        }
        let name = std::ffi::OsString::from_wide(&name_buf[..name_len as usize])
            .to_string_lossy()
            .to_string();
        let mut data = vec![0u8; data_len as usize + 2];
        let mut data_len2 = data.len() as u32;
        let mut name_len2 = name_buf.len() as u32;
        let rc = unsafe {
            RegEnumValueW(
                key.0,
                index,
                name_buf.as_mut_ptr(),
                &mut name_len2,
                std::ptr::null_mut(),
                &mut value_type,
                data.as_mut_ptr(),
                &mut data_len2,
            )
        };
        if rc != ERROR_SUCCESS {
            continue;
        }
        let units: Vec<u16> = data[..data_len2 as usize]
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(u16::from_le_bytes)
            .collect();
        // REG_MULTI_SZ: fica a primeira cadeia não vazia.
        let text = std::ffi::OsString::from_wide(&units)
            .to_string_lossy()
            .split('\0')
            .find(|s| !s.trim().is_empty())
            .unwrap_or("")
            .trim()
            .to_string();
        if !name.is_empty() && !text.is_empty() {
            values.insert(name, text);
        }
    }
    values
}

fn get_ci(values: &BTreeMap<String, String>, key: &str) -> String {
    values
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v.clone())
        .unwrap_or_default()
}

/// Impressoras instaladas no Windows (registro), já com IP/host extraído
/// das portas TCP/IP e dos dispositivos WSD quando disponível.
pub fn installed_printers() -> Vec<InstalledPrinter> {
    let print_root = r"SYSTEM\CurrentControlSet\Control\Print";
    let mut printers = Vec::new();
    if let Some(key) = open(HKEY_LOCAL_MACHINE, &format!(r"{print_root}\Printers")) {
        for name in subkey_names(&key) {
            if let Some(sub) = open(key.0, &name) {
                let values = string_values(&sub);
                printers.push(RegistryPrinter {
                    name,
                    driver: get_ci(&values, "Driver"),
                    port: get_ci(&values, "Port"),
                });
            }
        }
    }

    let mut ports = Vec::new();
    if let Some(monitors) = open(HKEY_LOCAL_MACHINE, &format!(r"{print_root}\Monitors")) {
        for monitor in subkey_names(&monitors) {
            let Some(ports_key) = open(monitors.0, &format!(r"{monitor}\Ports")) else {
                continue;
            };
            for port_name in subkey_names(&ports_key) {
                if let Some(sub) = open(ports_key.0, &port_name) {
                    ports.push(RegistryPort {
                        monitor: monitor.clone(),
                        name: port_name,
                        values: string_values(&sub),
                    });
                }
            }
        }
    }

    let mut wsd_devices = Vec::new();
    if let Some(key) = open(
        HKEY_LOCAL_MACHINE,
        r"SYSTEM\CurrentControlSet\Enum\SWD\DAFWSDProvider",
    ) {
        for name in subkey_names(&key) {
            if let Some(sub) = open(key.0, &name) {
                let values = string_values(&sub);
                wsd_devices.push(WsdDevice {
                    name: {
                        let friendly = get_ci(&values, "FriendlyName");
                        if friendly.is_empty() {
                            name.clone()
                        } else {
                            friendly
                        }
                    },
                    location: {
                        let loc = get_ci(&values, "LocationInformation");
                        if loc.is_empty() {
                            get_ci(&values, "Location")
                        } else {
                            loc
                        }
                    },
                    instance_id: {
                        let inst = get_ci(&values, "DeviceInstanceId");
                        if inst.is_empty() {
                            name
                        } else {
                            inst
                        }
                    },
                });
            }
        }
    }

    build_installed_printers(&printers, &ports, &wsd_devices)
}

// ---------------------------------------------------------- adaptadores IPv4

#[repr(C)]
#[derive(Clone, Copy)]
struct MibIpAddrRow {
    addr: u32,
    index: u32,
    mask: u32,
    bcast_addr: u32,
    reasm_size: u32,
    unused1: u16,
    unused2: u16,
}

#[link(name = "iphlpapi")]
extern "system" {
    fn GetIpAddrTable(table: *mut u8, size: *mut u32, order: i32) -> u32;
}

/// (IP, máscara) de cada adaptador IPv4, via GetIpAddrTable.
pub fn adapter_ipv4_masks() -> Vec<(Ipv4Addr, Ipv4Addr)> {
    let mut size: u32 = 0;
    let _ = unsafe { GetIpAddrTable(std::ptr::null_mut(), &mut size, 0) };
    if size == 0 {
        return Vec::new();
    }
    let mut buf = vec![0u8; size as usize];
    if unsafe { GetIpAddrTable(buf.as_mut_ptr(), &mut size, 0) } != 0 {
        return Vec::new();
    }
    if buf.len() < 4 {
        return Vec::new();
    }
    let count = u32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
    let row_size = std::mem::size_of::<MibIpAddrRow>();
    let mut out = Vec::new();
    for i in 0..count {
        let start = 4 + i * row_size;
        if start + row_size > buf.len() {
            break;
        }
        let row =
            unsafe { std::ptr::read_unaligned(buf.as_ptr().add(start) as *const MibIpAddrRow) };
        // dwAddr/dwMask vêm em ordem de rede.
        let ip = Ipv4Addr::from(row.addr.to_be());
        let mask = Ipv4Addr::from(row.mask.to_be());
        out.push((ip, mask));
    }
    out
}
