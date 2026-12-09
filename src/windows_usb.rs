// SPDX-License-Identifier: AGPL-3.0-or-later
//! Acesso direto à impressora USB pelo driver padrão do Windows (usbprint.sys).
//! Só compila no Windows; nos outros sistemas o módulo nem entra no binário.

#![cfg(windows)]

use crate::d4::{D4CtrlChannel, RawDevice};
use crate::discovery::serial_from_parent_instance;
use std::ffi::OsStr;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::time::Duration;

type Handle = isize;
const INVALID_HANDLE_VALUE: Handle = -1;
const DIGCF_PRESENT: u32 = 0x02;
const DIGCF_DEVICEINTERFACE: u32 = 0x10;
const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const FILE_SHARE_READ: u32 = 1;
const FILE_SHARE_WRITE: u32 = 2;
const OPEN_EXISTING: u32 = 3;
const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
const ERROR_IO_PENDING: i32 = 997;
const ERROR_OPERATION_ABORTED: i32 = 995;
const WAIT_OBJECT_0: u32 = 0;
const IOCTL_USBPRINT_GET_1284_ID: u32 = 0x0022_0034;

#[repr(C)]
#[derive(Clone, Copy)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

// GUID_DEVINTERFACE_USBPRINT {28d78fad-5a12-11d1-ae5b-0000f803a8c2}
const USBPRINT_GUID: Guid = Guid {
    data1: 0x28d7_8fad,
    data2: 0x5a12,
    data3: 0x11d1,
    data4: [0xae, 0x5b, 0x00, 0x00, 0xf8, 0x03, 0xa8, 0xc2],
};

#[repr(C)]
struct SpDeviceInterfaceData {
    cb_size: u32,
    interface_class_guid: Guid,
    flags: u32,
    reserved: usize,
}

#[repr(C)]
struct SpDevInfoData {
    cb_size: u32,
    class_guid: Guid,
    dev_inst: u32,
    reserved: usize,
}

#[repr(C)]
struct Overlapped {
    internal: usize,
    internal_high: usize,
    offset: u32,
    offset_high: u32,
    event: Handle,
}

#[link(name = "setupapi")]
extern "system" {
    fn SetupDiGetClassDevsW(
        class_guid: *const Guid,
        enumerator: *const u16,
        hwnd_parent: Handle,
        flags: u32,
    ) -> Handle;
    fn SetupDiEnumDeviceInterfaces(
        set: Handle,
        dev_info: *mut std::ffi::c_void,
        guid: *const Guid,
        index: u32,
        data: *mut SpDeviceInterfaceData,
    ) -> i32;
    fn SetupDiGetDeviceInterfaceDetailW(
        set: Handle,
        data: *mut SpDeviceInterfaceData,
        detail: *mut u8,
        detail_size: u32,
        required_size: *mut u32,
        dev_info: *mut std::ffi::c_void,
    ) -> i32;
    fn SetupDiDestroyDeviceInfoList(set: Handle) -> i32;
}

#[link(name = "cfgmgr32")]
extern "system" {
    fn CM_Get_Parent(parent: *mut u32, dev_inst: u32, flags: u32) -> u32;
    fn CM_Get_Device_ID_Size(size: *mut u32, dev_inst: u32, flags: u32) -> u32;
    fn CM_Get_Device_IDW(dev_inst: u32, buffer: *mut u16, buffer_len: u32, flags: u32) -> u32;
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateFileW(
        name: *const u16,
        access: u32,
        share: u32,
        security: *mut std::ffi::c_void,
        disposition: u32,
        flags: u32,
        template: Handle,
    ) -> Handle;
    fn ReadFile(
        handle: Handle,
        buffer: *mut u8,
        len: u32,
        read: *mut u32,
        overlapped: *mut Overlapped,
    ) -> i32;
    fn WriteFile(
        handle: Handle,
        buffer: *const u8,
        len: u32,
        written: *mut u32,
        overlapped: *mut Overlapped,
    ) -> i32;
    fn DeviceIoControl(
        handle: Handle,
        code: u32,
        in_buffer: *mut std::ffi::c_void,
        in_size: u32,
        out_buffer: *mut u8,
        out_size: u32,
        returned: *mut u32,
        overlapped: *mut Overlapped,
    ) -> i32;
    fn GetOverlappedResult(
        handle: Handle,
        overlapped: *mut Overlapped,
        transferred: *mut u32,
        wait: i32,
    ) -> i32;
    fn CancelIoEx(handle: Handle, overlapped: *mut Overlapped) -> i32;
    fn CreateEventW(
        security: *mut std::ffi::c_void,
        manual_reset: i32,
        initial_state: i32,
        name: *const u16,
    ) -> Handle;
    fn WaitForSingleObject(handle: Handle, milliseconds: u32) -> u32;
    fn CloseHandle(handle: Handle) -> i32;
    fn GetLastError() -> i32;
}

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

#[derive(Debug, Clone)]
pub struct UsbInfo {
    pub device_path: String,
    pub id1284: Option<String>,
    /// Serial lido do devnode pai/ancestral USB (iSerialNumber), quando houver.
    pub serial: Option<String>,
}

pub struct UsbPrintDevice {
    handle: Handle,
    pub device_path: String,
}

impl UsbPrintDevice {
    pub fn enumerate() -> Vec<UsbInfo> {
        let mut list = Vec::new();
        unsafe {
            let set = SetupDiGetClassDevsW(
                &USBPRINT_GUID,
                std::ptr::null(),
                0,
                DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
            );
            if set == INVALID_HANDLE_VALUE {
                return list;
            }
            for i in 0.. {
                let mut ifd = SpDeviceInterfaceData {
                    cb_size: std::mem::size_of::<SpDeviceInterfaceData>() as u32,
                    interface_class_guid: USBPRINT_GUID,
                    flags: 0,
                    reserved: 0,
                };
                if SetupDiEnumDeviceInterfaces(
                    set,
                    std::ptr::null_mut(),
                    &USBPRINT_GUID,
                    i,
                    &mut ifd,
                ) == 0
                {
                    break;
                }
                let mut dev_info = SpDevInfoData {
                    cb_size: std::mem::size_of::<SpDevInfoData>() as u32,
                    class_guid: USBPRINT_GUID,
                    dev_inst: 0,
                    reserved: 0,
                };
                let mut need: u32 = 0;
                SetupDiGetDeviceInterfaceDetailW(
                    set,
                    &mut ifd,
                    std::ptr::null_mut(),
                    0,
                    &mut need,
                    &mut dev_info as *mut SpDevInfoData as *mut std::ffi::c_void,
                );
                if need == 0 {
                    continue;
                }
                let mut buf = vec![0u8; need as usize];
                let cb_size: u32 = if std::mem::size_of::<usize>() == 8 {
                    8
                } else {
                    6
                };
                buf[..4].copy_from_slice(&cb_size.to_le_bytes());
                if SetupDiGetDeviceInterfaceDetailW(
                    set,
                    &mut ifd,
                    buf.as_mut_ptr(),
                    need,
                    std::ptr::null_mut(),
                    &mut dev_info as *mut SpDevInfoData as *mut std::ffi::c_void,
                ) == 0
                {
                    continue;
                }
                let path = read_utf16z(&buf[4..]);
                let serial = serial_from_ancestors(dev_info.dev_inst);
                let id = Self::open(&path).ok().and_then(|mut dev| dev.get_1284_id());
                list.push(UsbInfo {
                    device_path: path,
                    id1284: id,
                    serial,
                });
            }
            SetupDiDestroyDeviceInfoList(set);
        }
        list
    }

    pub fn open(path: &str) -> io::Result<Self> {
        let handle = unsafe {
            CreateFileW(
                wide(path).as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                0,
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            handle,
            device_path: path.to_string(),
        })
    }

    pub fn get_1284_id(&mut self) -> Option<String> {
        let mut buf = vec![0u8; 1024];
        let n = self.ioctl_1284(&mut buf, Duration::from_secs(2))?;
        if n < 2 {
            return None;
        }
        let len = n.min(((buf[0] as usize) << 8) | buf[1] as usize);
        if len < 2 {
            return None;
        }
        Some(
            String::from_utf8_lossy(&buf[2..len])
                .trim_end_matches('\0')
                .to_string(),
        )
    }

    fn ioctl_1284(&mut self, buf: &mut [u8], timeout: Duration) -> Option<usize> {
        let handle = self.handle;
        let len = buf.len() as u32;
        self.overlapped(buf, timeout, |ov, buffer| unsafe {
            DeviceIoControl(
                handle,
                IOCTL_USBPRINT_GET_1284_ID,
                std::ptr::null_mut(),
                0,
                buffer,
                len,
                std::ptr::null_mut(),
                ov,
            )
        })
        .ok()
        .flatten()
    }

    /// Operação OVERLAPPED com tempo limite; devolve bytes transferidos ou None em timeout.
    fn overlapped<F>(
        &mut self,
        buffer: &mut [u8],
        timeout: Duration,
        start: F,
    ) -> io::Result<Option<usize>>
    where
        F: FnOnce(*mut Overlapped, *mut u8) -> i32,
    {
        unsafe {
            let event = CreateEventW(std::ptr::null_mut(), 1, 0, std::ptr::null());
            if event == 0 {
                return Err(io::Error::last_os_error());
            }
            let mut ov = Box::new(Overlapped {
                internal: 0,
                internal_high: 0,
                offset: 0,
                offset_high: 0,
                event,
            });
            let result = (|| {
                let ok = start(&mut *ov, buffer.as_mut_ptr());
                if ok == 0 {
                    let err = GetLastError();
                    if err != ERROR_IO_PENDING {
                        return Err(io::Error::from_raw_os_error(err));
                    }
                    let waited = WaitForSingleObject(event, timeout.as_millis() as u32);
                    if waited != WAIT_OBJECT_0 {
                        CancelIoEx(self.handle, &mut *ov);
                        let mut n: u32 = 0;
                        GetOverlappedResult(self.handle, &mut *ov, &mut n, 1);
                        return Ok(None);
                    }
                }
                let mut n: u32 = 0;
                if GetOverlappedResult(self.handle, &mut *ov, &mut n, 0) == 0 {
                    let err = GetLastError();
                    if err == ERROR_OPERATION_ABORTED {
                        return Ok(None);
                    }
                    return Err(io::Error::from_raw_os_error(err));
                }
                Ok(Some(n as usize))
            })();
            CloseHandle(event);
            result
        }
    }
}

/// Sobe do devnode da interface usbprint para os ancestrais USB. Em aparelho
/// composto, o pai imediato pode ser a interface (MI_00, instância gerada) e
/// o serial fica no dispositivo USB acima dela; por isso tenta alguns níveis
/// e rejeita instâncias geradas pelo Windows.
fn serial_from_ancestors(dev_inst: u32) -> Option<String> {
    let mut current = dev_inst;
    for _ in 0..6 {
        let mut parent: u32 = 0;
        if unsafe { CM_Get_Parent(&mut parent, current, 0) } != 0 || parent == 0 {
            return None;
        }
        if let Some(instance_id) = device_instance_id(parent) {
            if let Some(serial) = serial_from_parent_instance(&instance_id) {
                return Some(serial);
            }
        }
        current = parent;
    }
    None
}

fn device_instance_id(dev_inst: u32) -> Option<String> {
    unsafe {
        let mut size: u32 = 0;
        if CM_Get_Device_ID_Size(&mut size, dev_inst, 0) != 0 || size == 0 {
            return None;
        }
        // O tamanho retornado não inclui o NUL final.
        let mut buf = vec![0u16; size as usize + 1];
        if CM_Get_Device_IDW(dev_inst, buf.as_mut_ptr(), buf.len() as u32, 0) != 0 {
            return None;
        }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..len]))
    }
}

fn read_utf16z(bytes: &[u8]) -> String {
    let mut units = Vec::new();
    for pair in bytes.as_chunks::<2>().0 {
        let unit = u16::from_le_bytes([pair[0], pair[1]]);
        if unit == 0 {
            break;
        }
        units.push(unit);
    }
    String::from_utf16_lossy(&units)
}

impl RawDevice for UsbPrintDevice {
    fn write(&mut self, data: &[u8], timeout: Duration) -> io::Result<()> {
        let mut buf = data.to_vec();
        let handle = self.handle;
        let len = buf.len() as u32;
        let n = self
            .overlapped(&mut buf, timeout, |ov, buffer| unsafe {
                WriteFile(handle, buffer, len, std::ptr::null_mut(), ov)
            })?
            .unwrap_or(0);
        if n != data.len() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("USB: escrita incompleta ({n} de {} bytes)", data.len()),
            ));
        }
        Ok(())
    }

    fn read(&mut self, timeout: Duration) -> Vec<u8> {
        let mut buf = vec![0u8; 4096];
        let handle = self.handle;
        let len = buf.len() as u32;
        match self.overlapped(&mut buf, timeout, |ov, buffer| unsafe {
            ReadFile(handle, buffer, len, std::ptr::null_mut(), ov)
        }) {
            Ok(Some(n)) => {
                buf.truncate(n.min(buf.len()));
                buf
            }
            _ => Vec::new(),
        }
    }
}

impl Drop for UsbPrintDevice {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.handle);
        }
    }
}

/// Canal EPSON-CTRL sobre USB/D4 no Windows.
pub type UsbCtrlChannel = D4CtrlChannel<UsbPrintDevice>;

pub fn open_usb_ctrl(
    device_path: &str,
    log: impl FnMut(String) + 'static,
) -> io::Result<UsbCtrlChannel> {
    let dev = UsbPrintDevice::open(device_path)?;
    D4CtrlChannel::new(dev, log)
}
