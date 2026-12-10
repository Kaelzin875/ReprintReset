// SPDX-License-Identifier: AGPL-3.0-or-later
//! Interface gráfica antiga do Windows (Win32 via FFI), mantida como
//! alternativa (`gui-win32`); a padrão sem argumentos é a egui (`egui_gui`).
//! As duas compartilham o backend (`gui_backend`), o estado (`gui_state`) e
//! as operações (`app_ops`/`service`).

#![cfg(windows)]

use crate::app_ops::{append_log_file, clock_hms, data_folder, now_parts, timestamp};
use crate::gui_backend::{
    check_latest_now, install_release_now, open_file_dialog, probe_ip, run_head_worker,
    search_devices, Event, TargetIo,
};
use crate::gui_state::{
    counter_situation, ink_levels_guide_text, model_support_text, parse_ip, parse_u32_field,
    power_checklist_text, read_key, strength_info, translate_desc, validate_cleaning_plan,
    CleaningPlan, GuiState,
};
use crate::logo_data::LOGO_BMP;
use crate::maintenance::{CleaningGroup, CleaningStrength};
use crate::modeldb::{self, CounterCell};
use crate::os_store::{
    self, Customer, DeviceKind, NewDevice, NewServiceOrder, OrderStatus, Printer,
};
use crate::service::{self, DeviceEntry, OperationResult};
use crate::update::{self, AutoUpdateDecision, AutoUpdateSchedule, Release, RestartDecision};
use std::ffi::OsStr;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Instant;

type Hwnd = isize;
type Wparam = usize;
type Lparam = isize;
type Lresult = isize;

const WS_OVERLAPPEDWINDOW: u32 = 0x00CF_0000; // redimensionável/maximizável
const WS_CHILD: u32 = 0x4000_0000;
const WS_VISIBLE: u32 = 0x1000_0000;
const WS_BORDER: u32 = 0x0080_0000;
const WS_VSCROLL: u32 = 0x0020_0000;
const WS_TABSTOP: u32 = 0x0001_0000;
const WS_GROUP: u32 = 0x0002_0000;
const BS_OWNERDRAW: u32 = 0x0B;
const BS_AUTOCHECKBOX: u32 = 3;
const BS_AUTORADIOBUTTON: u32 = 9;
const SS_LEFT: u32 = 0;
const SS_RIGHT: u32 = 2;
const ES_LEFT: u32 = 0;
const ES_MULTILINE: u32 = 4;
const ES_AUTOVSCROLL: u32 = 0x40;
const ES_READONLY: u32 = 0x800;
const ES_NUMBER: u32 = 0x2000;
const ES_PASSWORD: u32 = 0x0020;
const ES_AUTOHSCROLL: u32 = 0x0080;
const CBS_DROPDOWN: u32 = 2;
const CBS_DROPDOWNLIST: u32 = 3;
const CBS_AUTOHSCROLL: u32 = 0x40;
const LVS_REPORT: u32 = 1;
const LVS_SINGLESEL: u32 = 4;
const LVS_SHOWSELALWAYS: u32 = 8;
const PBS_SMOOTH: u32 = 1;
const TCS_FIXEDWIDTH: u32 = 0x0400;
const TCS_BUTTONS: u32 = 0x0100;
const TCS_FLATBUTTONS: u32 = 0x0008;
const TCS_HOTTRACK: u32 = 0x0040;
const TCS_OWNERDRAWFIXED: u32 = 0x2000;
const SW_SHOW: i32 = 5;
const SW_HIDE: i32 = 0;
const WM_DESTROY: u32 = 2;
const WM_SIZE: u32 = 0x0005;
const WM_GETMINMAXINFO: u32 = 0x0024;
const WM_CLOSE: u32 = 16;
const WM_COMMAND: u32 = 0x0111;
const WM_NOTIFY: u32 = 0x004E;
const WM_TIMER: u32 = 0x0113;
const WM_PAINT: u32 = 0x000F;
const WM_ERASEBKGND: u32 = 0x0014;
const WM_CTLCOLORSTATIC: u32 = 0x0138;
const WM_CTLCOLORBTN: u32 = 0x0135;
const WM_CTLCOLOREDIT: u32 = 0x0133;
const WM_CTLCOLORLISTBOX: u32 = 0x0134;
const WM_DRAWITEM: u32 = 0x002B;
const WM_MOUSEMOVE: u32 = 0x0200;
const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_SETCURSOR: u32 = 0x0020;
const GWLP_WNDPROC: i32 = -4;
const ODS_SELECTED: u32 = 0x0001;
const ODS_DISABLED: u32 = 0x0004;
const ODS_FOCUS: u32 = 0x0010;
const ODS_HOTLIGHT: u32 = 0x0040;
const DT_CENTER: u32 = 0x0001;
const DT_VCENTER: u32 = 0x0004;
const DT_SINGLELINE: u32 = 0x0020;
const DT_END_ELLIPSIS: u32 = 0x8000;
const WM_SETICON: u32 = 0x0080;
const PBM_SETBARCOLOR: u32 = 0x0409;
// Tema Reprint: somente cores da logo aprovada (preto, azul vivo #1965D2,
// branco) e cinzas azulados derivados dela (COLORREF 0x00BBGGRR).
const COLOR_BLACK: u32 = 0x0000_0000; // preto da logo (cabeçalho)
const COLOR_VIVID_BLUE: u32 = 0x00D2_6519; // azul vivo da logo (destaques)
const COLOR_LIGHT_BG: u32 = 0x00F8_F3EE; // cinza azulado bem claro derivado
const COLOR_INK_BLUE: u32 = 0x003B_2310; // azul-preto derivado para textos
const COLOR_WHITE: u32 = 0x00FF_FFFF;
const COLOR_BLUE_HOVER: u32 = 0x00E4_782B; // azul vivo clareado (derivado)
const COLOR_BLUE_PRESSED: u32 = 0x00A8_4F0F; // azul vivo escurecido (derivado)
const COLOR_BORDER: u32 = 0x00EACFB9; // borda azulada suave derivada
const COLOR_CARD_BORDER: u32 = 0x00E3_D5C8; // borda dos cartões derivada
const COLOR_SHADOW: u32 = 0x00F0E4D9; // sombra suave azulada derivada
const COLOR_SECONDARY_HOVER: u32 = 0x00FC_F2EA; // fundo azulado bem claro
const COLOR_SECONDARY_PRESSED: u32 = 0x00F8_E6D6;
const COLOR_DISABLED_BG: u32 = 0x00F2_E6DC;
const COLOR_DISABLED_TEXT: u32 = 0x00A3_8C7A;
const WM_SETFONT: u32 = 0x0030;
const WM_GETTEXT: u32 = 0x000D;
const WM_GETTEXTLENGTH: u32 = 0x000E;
const BM_GETCHECK: u32 = 0x00F0;
const BM_SETCHECK: u32 = 0x00F1;
const CB_ADDSTRING: u32 = 0x0143;
const CB_GETCURSEL: u32 = 0x0147;
const CB_SETCURSEL: u32 = 0x014E;
const CB_RESETCONTENT: u32 = 0x014B;
const CBN_SELCHANGE: u32 = 1;
const EN_CHANGE: u32 = 0x0300;
const EM_SETSEL: u32 = 0x00B1;
const EM_REPLACESEL: u32 = 0x00C2;
const PBM_SETPOS: u32 = 0x0402;
const PBM_SETRANGE32: u32 = 0x0406;
const TCM_INSERTITEMW: u32 = 0x133E;
const TCM_GETCURSEL: u32 = 0x130B;
const TCM_GETITEMW: u32 = 0x133C;
const TCM_SETITEMSIZE: u32 = 0x1329;
const TCN_SELCHANGE: i32 = -551;
const LVM_INSERTCOLUMNW: u32 = 0x1061;
const LVM_INSERTITEMW: u32 = 0x104D;
const LVM_SETITEMTEXTW: u32 = 0x1074;
const LVM_DELETEALLITEMS: u32 = 0x1009;
const LVM_SETEXTENDEDLISTVIEWSTYLE: u32 = 0x1036;
const LVS_EX_FULLROWSELECT: isize = 0x20;
const LVM_SETBKCOLOR: u32 = 0x1001;
const LVM_SETTEXTCOLOR: u32 = 0x1024;
const LVM_SETTEXTBKCOLOR: u32 = 0x1026;
const LVM_GETHEADER: u32 = 0x101F;
const PBM_SETBKCOLOR: u32 = 0x2001;
const EM_SETMARGINS: u32 = 0x00D3;
const GWLP_USERDATA: i32 = -21;
const IDOK: i32 = 1;
const IDYES: i32 = 6;
const MB_OK: u32 = 0;
const MB_OKCANCEL: u32 = 1;
const MB_YESNO: u32 = 4;
const MB_ICONERROR: u32 = 0x10;
const MB_ICONQUESTION: u32 = 0x20;
const MB_ICONWARNING: u32 = 0x30;
const MB_ICONINFORMATION: u32 = 0x40;
const MB_DEFBUTTON2: u32 = 0x100;
const ICC_TAB_CLASSES: u32 = 8;
const ICC_PROGRESS_CLASS: u32 = 0x20;
const ICC_LISTVIEW_CLASSES: u32 = 1;

const ID_USB: i32 = 101;
const ID_NET: i32 = 102;
const ID_SEARCH: i32 = 103;
const ID_DEVICE: i32 = 104;
const ID_IP: i32 = 105;
const ID_USE_IP: i32 = 106;
const ID_MODEL: i32 = 107;
const ID_UPDATE: i32 = 108;
const ID_TABS: i32 = 109;
const ID_HELP: i32 = 110;
const ID_ABOUT: i32 = 111;
const ID_READ: i32 = 201;
const ID_RESET: i32 = 202;
const ID_SAVE: i32 = 203;
const ID_RESTORE: i32 = 204;
const ID_FOLDER: i32 = 205;
const ID_DUMP: i32 = 206;
const ID_INK: i32 = 207;
const ID_NOZZLE: i32 = 301;
const ID_STRENGTH: i32 = 302;
const ID_GROUP: i32 = 303;
const ID_CLEAN: i32 = 304;
const ID_COUNT: i32 = 305;
const ID_MIN: i32 = 306;
const ID_MAX: i32 = 307;
const ID_NOZZLE_AFTER: i32 = 308;
const ID_AUTO: i32 = 309;
const ID_STOP: i32 = 310;
const ID_OS_OPEN: i32 = 401;
const ID_OS_SAVE: i32 = 402;
const ID_OS_REGISTER: i32 = 403;
const ID_OS_CLEAR: i32 = 404;
const ID_OS_SEARCH: i32 = 405;
const ID_OS_HISTORY: i32 = 406;
const ID_OS_LIST: i32 = 407;
const ID_OS_EXPORT_FINANCE: i32 = 408;
const ID_OS_UPDATE_FINANCE: i32 = 409;
const ID_NOTIFY_TOGGLE: i32 = 311;
const ID_NOTIFY_TEST: i32 = 312;
const ID_NOTIFY_SAVE: i32 = 313;

#[repr(C)]
struct WndClassW {
    style: u32,
    wnd_proc: Option<extern "system" fn(Hwnd, u32, Wparam, Lparam) -> Lresult>,
    cls_extra: i32,
    wnd_extra: i32,
    instance: isize,
    icon: isize,
    cursor: isize,
    background: isize,
    menu_name: *const u16,
    class_name: *const u16,
}

#[repr(C)]
struct Msg {
    hwnd: Hwnd,
    message: u32,
    wparam: Wparam,
    lparam: Lparam,
    time: u32,
    pt_x: i32,
    pt_y: i32,
}

#[repr(C)]
struct InitCommonControlsEx {
    size: u32,
    icc: u32,
}

#[repr(C)]
struct TcItemW {
    mask: u32,
    state: u32,
    state_mask: u32,
    text: *mut u16,
    text_max: i32,
    image: i32,
    lparam: Lparam,
}

#[repr(C)]
struct LvColumnW {
    mask: u32,
    fmt: i32,
    cx: i32,
    text: *mut u16,
    text_max: i32,
    sub_item: i32,
    image: i32,
    order: i32,
}

#[repr(C)]
struct LvItemW {
    mask: u32,
    item: i32,
    sub_item: i32,
    state: u32,
    state_mask: u32,
    text: *mut u16,
    text_max: i32,
    image: i32,
    lparam: Lparam,
    indent: i32,
    group_id: i32,
    columns: u32,
    columns_ptr: *mut u32,
    col_fmt: *mut i32,
    group: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
struct PaintStruct {
    hdc: isize,
    erase: i32,
    paint: Rect,
    restore: i32,
    inc_update: i32,
    reserved: [u8; 32],
}

#[repr(C)]
struct BitmapInfoHeader {
    size: u32,
    width: i32,
    height: i32,
    planes: u16,
    bit_count: u16,
    compression: u32,
    size_image: u32,
    x_pels: i32,
    y_pels: i32,
    clr_used: u32,
    clr_important: u32,
}

#[repr(C)]
struct IconInfo {
    is_icon: i32,
    hot_x: u32,
    hot_y: u32,
    mask: isize,
    color: isize,
}

#[repr(C)]
struct DrawItemStruct {
    ctl_type: u32,
    ctl_id: u32,
    item_id: u32,
    item_action: u32,
    item_state: u32,
    hwnd_item: Hwnd,
    hdc: isize,
    rc_item: Rect,
    item_data: usize,
}

#[repr(C)]
struct TrackMouseEventStruct {
    size: u32,
    flags: u32,
    hwnd_track: Hwnd,
    hover_time: u32,
}

#[repr(C)]
struct NmHdr {
    hwnd_from: Hwnd,
    id_from: usize,
    // NMHDR.code é UINT de 32 bits; ler como isize pegava o padding e a
    // comparação com TCN_SELCHANGE (-551) nunca batia, travando as abas.
    code: i32,
}

#[link(name = "user32")]
extern "system" {
    fn RegisterClassW(wc: *const WndClassW) -> u16;
    fn CreateWindowExW(
        ex_style: u32,
        class_name: *const u16,
        window_name: *const u16,
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parent: Hwnd,
        menu: isize,
        instance: isize,
        param: *mut std::ffi::c_void,
    ) -> Hwnd;
    fn DefWindowProcW(hwnd: Hwnd, msg: u32, wparam: Wparam, lparam: Lparam) -> Lresult;
    fn ShowWindow(hwnd: Hwnd, cmd: i32) -> i32;
    fn UpdateWindow(hwnd: Hwnd) -> i32;
    fn DestroyWindow(hwnd: Hwnd) -> i32;
    fn PostQuitMessage(code: i32);
    fn GetMessageW(msg: *mut Msg, hwnd: Hwnd, min: u32, max: u32) -> i32;
    fn TranslateMessage(msg: *const Msg) -> i32;
    fn DispatchMessageW(msg: *const Msg) -> Lresult;
    fn SendMessageW(hwnd: Hwnd, msg: u32, wparam: Wparam, lparam: Lparam) -> Lresult;
    fn SetWindowTextW(hwnd: Hwnd, text: *const u16) -> i32;
    fn EnableWindow(hwnd: Hwnd, enable: i32) -> i32;
    fn SetWindowLongPtrW(hwnd: Hwnd, index: i32, value: isize) -> isize;
    fn GetWindowLongPtrW(hwnd: Hwnd, index: i32) -> isize;
    fn MessageBoxW(hwnd: Hwnd, text: *const u16, caption: *const u16, kind: u32) -> i32;
    fn SetTimer(hwnd: Hwnd, id: usize, elapse: u32, proc: *mut std::ffi::c_void) -> usize;
    fn LoadCursorW(instance: isize, name: *const u16) -> isize;
    fn SetCursor(cursor: isize) -> isize;
    fn GetConsoleWindow() -> Hwnd;
    fn MoveWindow(hwnd: Hwnd, x: i32, y: i32, w: i32, h: i32, repaint: i32) -> i32;
    #[cfg(not(feature = "win7"))]
    fn SetProcessDpiAwarenessContext(context: isize) -> i32;
    fn SetProcessDPIAware() -> i32;
    fn BeginPaint(hwnd: Hwnd, paint: *mut PaintStruct) -> isize;
    fn EndPaint(hwnd: Hwnd, paint: *const PaintStruct) -> i32;
    fn FillRect(hdc: isize, rect: *const Rect, brush: isize) -> i32;
    fn GetClientRect(hwnd: Hwnd, rect: *mut Rect) -> i32;
    fn InvalidateRect(hwnd: Hwnd, rect: *const Rect, erase: i32) -> i32;
    fn CreateIconIndirect(info: *mut IconInfo) -> isize;
    fn CallWindowProcW(
        proc: isize,
        hwnd: Hwnd,
        msg: u32,
        wparam: Wparam,
        lparam: Lparam,
    ) -> Lresult;
    fn TrackMouseEvent(event: *mut TrackMouseEventStruct) -> i32;
    fn IsWindowEnabled(hwnd: Hwnd) -> i32;
    fn DrawTextW(hdc: isize, text: *const u16, count: i32, rect: *mut Rect, format: u32) -> i32;
    fn DrawFocusRect(hdc: isize, rect: *const Rect) -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleW(name: *const u16) -> isize;
    fn GetConsoleProcessList(list: *mut u32, count: u32) -> u32;
}

#[link(name = "gdi32")]
extern "system" {
    fn CreateFontW(
        height: i32,
        width: i32,
        escapement: i32,
        orientation: i32,
        weight: i32,
        italic: u32,
        underline: u32,
        strikeout: u32,
        charset: u32,
        out_precision: u32,
        clip_precision: u32,
        quality: u32,
        pitch_family: u32,
        face: *const u16,
    ) -> isize;
    fn CreateSolidBrush(color: u32) -> isize;
    fn DeleteObject(object: isize) -> i32;
    fn SetBkMode(hdc: isize, mode: i32) -> i32;
    fn SetTextColor(hdc: isize, color: u32) -> u32;
    fn SetStretchBltMode(hdc: isize, mode: i32) -> i32;
    #[allow(clippy::too_many_arguments)]
    fn StretchDIBits(
        hdc: isize,
        x_dest: i32,
        y_dest: i32,
        w_dest: i32,
        h_dest: i32,
        x_src: i32,
        y_src: i32,
        w_src: i32,
        h_src: i32,
        bits: *const u8,
        info: *const BitmapInfoHeader,
        usage: u32,
        rop: u32,
    ) -> i32;
    fn CreateBitmap(width: i32, height: i32, planes: u32, bit_count: u32, bits: *const u8)
        -> isize;
    fn CreatePen(style: i32, width: i32, color: u32) -> isize;
    fn SelectObject(hdc: isize, object: isize) -> isize;
    fn RoundRect(
        hdc: isize,
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
        width: i32,
        height: i32,
    ) -> i32;
}

#[link(name = "comctl32")]
extern "system" {
    fn InitCommonControlsEx(icc: *const InitCommonControlsEx) -> i32;
}

#[link(name = "uxtheme")]
extern "system" {
    fn SetWindowTheme(hwnd: Hwnd, sub_app: *const u16, sub_id_list: *const u16) -> i32;
}

#[link(name = "shell32")]
extern "system" {
    fn ShellExecuteW(
        hwnd: Hwnd,
        operation: *const u16,
        file: *const u16,
        params: *const u16,
        dir: *const u16,
        show: i32,
    ) -> isize;
}

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

fn set_text(hwnd: Hwnd, text: &str) {
    unsafe { SetWindowTextW(hwnd, wide(text).as_ptr()) };
}

fn get_text(hwnd: Hwnd) -> String {
    unsafe {
        let len = SendMessageW(hwnd, WM_GETTEXTLENGTH, 0, 0);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; len as usize + 1];
        let copied = SendMessageW(hwnd, WM_GETTEXT, buf.len(), buf.as_mut_ptr() as Lparam);
        if copied <= 0 {
            return String::new();
        }
        std::ffi::OsString::from_wide(&buf[..copied as usize])
            .to_string_lossy()
            .to_string()
    }
}

fn combo_add(hwnd: Hwnd, text: &str) {
    unsafe { SendMessageW(hwnd, CB_ADDSTRING, 0, wide(text).as_ptr() as Lparam) };
}

fn combo_sel(hwnd: Hwnd) -> i32 {
    unsafe { SendMessageW(hwnd, CB_GETCURSEL, 0, 0) as i32 }
}

fn combo_set_sel(hwnd: Hwnd, index: i32) {
    unsafe { SendMessageW(hwnd, CB_SETCURSEL, index as Wparam, 0) };
}

fn checked(hwnd: Hwnd) -> bool {
    unsafe { SendMessageW(hwnd, BM_GETCHECK, 0, 0) == 1 }
}

fn set_checked(hwnd: Hwnd, value: bool) {
    unsafe { SendMessageW(hwnd, BM_SETCHECK, value as Wparam, 0) };
}

fn enable(hwnd: Hwnd, value: bool) {
    unsafe { EnableWindow(hwnd, value as i32) };
}

fn show(hwnd: Hwnd, value: bool) {
    unsafe { ShowWindow(hwnd, if value { SW_SHOW } else { SW_HIDE }) };
}

fn msgbox(hwnd: Hwnd, text: &str, title: &str, kind: u32) -> i32 {
    unsafe { MessageBoxW(hwnd, wide(text).as_ptr(), wide(title).as_ptr(), kind) }
}

fn brush(color: u32) -> isize {
    unsafe { CreateSolidBrush(color) }
}

fn fill(hdc: isize, rect: Rect, color: u32) {
    unsafe {
        let b = CreateSolidBrush(color);
        FillRect(hdc, &rect, b);
        DeleteObject(b);
    }
}

fn draw_logo(hdc: isize, x: i32, y: i32, size: i32) {
    // BMP 128x128 24bpp embutido; cabeçalho de 54 bytes.
    if LOGO_BMP.len() < 54 {
        return;
    }
    let offset =
        u32::from_le_bytes([LOGO_BMP[10], LOGO_BMP[11], LOGO_BMP[12], LOGO_BMP[13]]) as usize;
    let info = BitmapInfoHeader {
        size: 40,
        width: 128,
        height: 128,
        planes: 1,
        bit_count: 24,
        compression: 0,
        size_image: 0,
        x_pels: 0,
        y_pels: 0,
        clr_used: 0,
        clr_important: 0,
    };
    unsafe {
        SetStretchBltMode(hdc, 4); // HALFTONE
        StretchDIBits(
            hdc,
            x,
            y,
            size,
            size,
            0,
            0,
            128,
            128,
            LOGO_BMP[offset..].as_ptr(),
            &info,
            0,
            0x00CC_0020, // SRCCOPY
        );
    }
}

/// Escala uniforme do desenho-base (980x742) para a área útil atual.
/// Escalar igual nos dois eixos e centralizar evita corte à direita/embaixo
/// em telas de notebook (1366x768 maximizado) e distorção dos controles.
fn layout_transform(width: i32, height: i32) -> (f64, i32) {
    let scale = (width as f64 / 980.0)
        .min(height as f64 / 742.0)
        .clamp(0.5, 1.15);
    let offset_x = ((width as f64 - 980.0 * scale) / 2.0).round() as i32;
    (scale, offset_x.max(0))
}

fn scaled_rect(scale: f64, offset_x: i32, x: i32, y: i32, w: i32, h: i32) -> Rect {
    Rect {
        left: offset_x + (x as f64 * scale).round() as i32,
        top: (y as f64 * scale).round() as i32,
        right: offset_x + ((x + w) as f64 * scale).round() as i32,
        bottom: ((y + h) as f64 * scale).round() as i32,
    }
}

/// Retângulo arredondado preenchido com borda (cartões, botões e abas).
fn draw_rounded(hdc: isize, rect: Rect, radius: i32, fill_color: u32, border: u32, width: i32) {
    unsafe {
        let brush = CreateSolidBrush(fill_color);
        let pen = CreatePen(0, width, border); // PS_SOLID
        let old_brush = SelectObject(hdc, brush);
        let old_pen = SelectObject(hdc, pen);
        RoundRect(
            hdc,
            rect.left,
            rect.top,
            rect.right,
            rect.bottom,
            radius * 2,
            radius * 2,
        );
        SelectObject(hdc, old_brush);
        SelectObject(hdc, old_pen);
        DeleteObject(brush);
        DeleteObject(pen);
    }
}

fn draw_card(hdc: isize, scale: f64, offset_x: i32, x: i32, y: i32, w: i32, h: i32) {
    let radius = (10.0 * scale).round() as i32;
    let mut shadow = scaled_rect(scale, offset_x, x, y, w, h);
    shadow.top += 2;
    shadow.bottom += 2;
    draw_rounded(hdc, shadow, radius, COLOR_SHADOW, COLOR_SHADOW, 1);
    let card = scaled_rect(scale, offset_x, x, y, w, h);
    draw_rounded(hdc, card, radius, COLOR_WHITE, COLOR_CARD_BORDER, 1);
}

fn draw_centered_text(hdc: isize, rect: Rect, text: &str, color: u32) {
    unsafe {
        let f = font(-14, 600, "Segoe UI");
        let old = SelectObject(hdc, f);
        SetBkMode(hdc, 1); // TRANSPARENT
        SetTextColor(hdc, color);
        let mut r = rect;
        r.left += 6;
        r.right -= 6;
        DrawTextW(
            hdc,
            wide(text).as_ptr(),
            -1,
            &mut r,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );
        SelectObject(hdc, old);
        DeleteObject(f);
    }
}

static ORIGINAL_BUTTON_PROC: AtomicIsize = AtomicIsize::new(0);
static HOVER_BUTTON: AtomicIsize = AtomicIsize::new(0);

/// Subclasse dos botões owner-draw só para hover (cursor de mão + repintura);
/// clique/teclado continuam no procedimento original do Windows.
extern "system" fn button_proc(hwnd: Hwnd, msg: u32, wparam: Wparam, lparam: Lparam) -> Lresult {
    unsafe {
        match msg {
            WM_MOUSEMOVE => {
                if HOVER_BUTTON.swap(hwnd, Ordering::Relaxed) != hwnd {
                    let mut event = TrackMouseEventStruct {
                        size: std::mem::size_of::<TrackMouseEventStruct>() as u32,
                        flags: 0x2, // TME_LEAVE
                        hwnd_track: hwnd,
                        hover_time: 0,
                    };
                    TrackMouseEvent(&mut event);
                    InvalidateRect(hwnd, std::ptr::null(), 0);
                }
            }
            WM_MOUSELEAVE => {
                if HOVER_BUTTON.swap(0, Ordering::Relaxed) == hwnd {
                    InvalidateRect(hwnd, std::ptr::null(), 0);
                }
            }
            WM_SETCURSOR if IsWindowEnabled(hwnd) != 0 => {
                SetCursor(LoadCursorW(0, 32649 as *const u16)); // IDC_HAND
                return 1;
            }
            _ => {}
        }
        CallWindowProcW(
            ORIGINAL_BUTTON_PROC.load(Ordering::Relaxed),
            hwnd,
            msg,
            wparam,
            lparam,
        )
    }
}

fn subclass_button(hwnd: Hwnd) {
    unsafe {
        let original = SetWindowLongPtrW(hwnd, GWLP_WNDPROC, button_proc as *const () as isize);
        if original != 0 && ORIGINAL_BUTTON_PROC.load(Ordering::Relaxed) == 0 {
            ORIGINAL_BUTTON_PROC.store(original, Ordering::Relaxed);
        }
    }
}

fn paint_window(hwnd: Hwnd) {
    unsafe {
        let mut ps = PaintStruct {
            hdc: 0,
            erase: 0,
            paint: Rect::default(),
            restore: 0,
            inc_update: 0,
            reserved: [0; 32],
        };
        let hdc = BeginPaint(hwnd, &mut ps);
        if hdc == 0 {
            return;
        }
        let mut client = Rect::default();
        GetClientRect(hwnd, &mut client);
        let width = (client.right - client.left).max(1);
        let height = (client.bottom - client.top).max(1);
        let (scale, offset_x) = layout_transform(width, height);
        let header_h = (64.0 * scale).round() as i32;
        fill(hdc, client, COLOR_LIGHT_BG);
        fill(
            hdc,
            Rect {
                left: 0,
                top: 0,
                right: width,
                bottom: header_h,
            },
            COLOR_BLACK,
        );
        // Faixa azul vivo (cor da logo) logo abaixo do cabeçalho preto.
        let strip_h = (5.0 * scale).round().max(3.0) as i32;
        fill(
            hdc,
            Rect {
                left: 0,
                top: header_h,
                right: width,
                bottom: header_h + strip_h,
            },
            COLOR_VIVID_BLUE,
        );
        // Cartões brancos: estado, impressora/modelo e conteúdo das abas.
        draw_card(hdc, scale, offset_x, 12, 72, 956, 80);
        draw_card(hdc, scale, offset_x, 12, 158, 956, 126);
        draw_card(hdc, scale, offset_x, 12, 328, 956, 366);
        // Barra de destaque azul ao lado do título do cartão da impressora.
        let accent = scaled_rect(scale, offset_x, 24, 166, 4, 18);
        fill(hdc, accent, COLOR_VIVID_BLUE);
        let logo_size = (52.0 * scale).round() as i32;
        draw_logo(
            hdc,
            offset_x + (12.0 * scale).round() as i32,
            ((header_h - logo_size) / 2).max(2),
            logo_size,
        );
        EndPaint(hwnd, &ps);
    }
}

fn create_logo_icon() -> isize {
    // Ícone 32x32 amostrado do BMP embutido (linhas BMP são de baixo para cima).
    const SIZE: usize = 32;
    if LOGO_BMP.len() < 54 + 128 * 128 * 3 {
        return 0;
    }
    let offset =
        u32::from_le_bytes([LOGO_BMP[10], LOGO_BMP[11], LOGO_BMP[12], LOGO_BMP[13]]) as usize;
    let mut color = vec![0u8; SIZE * SIZE * 4];
    for y in 0..SIZE {
        let src_y = 127 - (y * 128 / SIZE);
        for x in 0..SIZE {
            let src_x = x * 128 / SIZE;
            let src = offset + (src_y * 128 + src_x) * 3;
            let dst = (y * SIZE + x) * 4;
            color[dst] = LOGO_BMP[src];
            color[dst + 1] = LOGO_BMP[src + 1];
            color[dst + 2] = LOGO_BMP[src + 2];
            color[dst + 3] = 255;
        }
    }
    let mask = [0u8; SIZE * SIZE / 8];
    unsafe {
        let color_bmp = CreateBitmap(SIZE as i32, SIZE as i32, 1, 32, color.as_ptr());
        let mask_bmp = CreateBitmap(SIZE as i32, SIZE as i32, 1, 1, mask.as_ptr());
        if color_bmp == 0 || mask_bmp == 0 {
            return 0;
        }
        let mut info = IconInfo {
            is_icon: 1,
            hot_x: 0,
            hot_y: 0,
            mask: mask_bmp,
            color: color_bmp,
        };
        let icon = CreateIconIndirect(&mut info);
        DeleteObject(color_bmp);
        DeleteObject(mask_bmp);
        icon
    }
}

#[derive(Default)]
struct Controls {
    title: Hwnd,
    subtitle: Hwnd,
    headline: Hwnd,
    next: Hwnd,
    steps: Hwnd,
    progress: Hwnd,
    status: Hwnd,
    printer_label: Hwnd,
    rb_usb: Hwnd,
    rb_net: Hwnd,
    search: Hwnd,
    device: Hwnd,
    ip_label: Hwnd,
    ip: Hwnd,
    use_ip: Hwnd,
    detected: Hwnd,
    serial: Hwnd,
    model: Hwnd,
    support: Hwnd,
    update: Hwnd,
    help: Hwnd,
    about: Hwnd,
    tabs: Hwnd,
    counters: Hwnd,
    read: Hwnd,
    reset: Hwnd,
    save: Hwnd,
    restore: Hwnd,
    folder: Hwnd,
    dump: Hwnd,
    ink: Hwnd,
    nozzle: Hwnd,
    strength: Hwnd,
    group: Hwnd,
    strength_info: Hwnd,
    clean: Hwnd,
    count: Hwnd,
    min: Hwnd,
    max: Hwnd,
    nozzle_after: Hwnd,
    auto: Hwnd,
    stop: Hwnd,
    auto_status: Hwnd,
    notify_toggle: Hwnd,
    notify_test: Hwnd,
    notify_save: Hwnd,
    notify_token: Hwnd,
    notify_chat_id: Hwnd,
    notify_message: Hwnd,
    os_open: Hwnd,
    os_customer_label: Hwnd,
    os_customer: Hwnd,
    os_phone: Hwnd,
    os_kind: Hwnd,
    os_code: Hwnd,
    os_serial: Hwnd,
    os_description: Hwnd,
    os_defect: Hwnd,
    os_service: Hwnd,
    os_value: Hwnd,
    os_paid: Hwnd,
    os_due_date: Hwnd,
    os_status: Hwnd,
    os_notes: Hwnd,
    os_save: Hwnd,
    os_register: Hwnd,
    os_clear: Hwnd,
    os_date: Hwnd,
    os_stats: Hwnd,
    os_search_text: Hwnd,
    os_search: Hwnd,
    os_results: Hwnd,
    os_history: Hwnd,
    os_list: Hwnd,
    os_finance_number: Hwnd,
    os_finance_paid: Hwnd,
    os_finance_due: Hwnd,
    os_finance_update: Hwnd,
    os_export_finance: Hwnd,
    log: Hwnd,
    pads_group: Vec<Hwnd>,
    head_group: Vec<Hwnd>,
    os_group: Vec<Hwnd>,
    all: Vec<Hwnd>,
}

struct App {
    hwnd: Hwnd,
    c: Controls,
    state: GuiState,
    devices: Vec<DeviceEntry>,
    last_cells: Option<Vec<CounterCell>>,
    tx: mpsc::Sender<Event>,
    rx: mpsc::Receiver<Event>,
    cancel: Arc<AtomicBool>,
    cancellable: bool,
    close_after_done: bool,
    progress_tick: usize,
    /// Retângulos originais dos controles para redimensionar proporcional.
    layout: Vec<(Hwnd, i32, i32, i32, i32)>,
    deep_brush: isize,
    light_brush: isize,
    white_brush: isize,
    primary_buttons: Vec<Hwnd>,
    header_buttons: Vec<Hwnd>,
    // atualização automática (ao abrir e a cada 15 minutos, sem confirmar)
    opened_at: Instant,
    update_schedule: AutoUpdateSchedule,
    pending_auto_update: Option<Release>,
    /// Tag instalada aguardando ficar ocioso para reiniciar sozinho.
    installed_update: Option<String>,
    update_restart_blocked: bool,
    /// Evita reentrada do timer durante diálogos modais (MessageBox).
    polling: bool,
}

// ---------------------------------------------------------------- transporte

// ---------------------------------------------------------------- janela

#[allow(clippy::too_many_arguments)]
fn create(
    parent: Hwnd,
    class: &str,
    text: &str,
    style: u32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    id: i32,
) -> Hwnd {
    let ex_style = if matches!(class, "EDIT" | "COMBOBOX" | "SysListView32") {
        0x0000_0200 // WS_EX_CLIENTEDGE: borda limpa de campo
    } else {
        0
    };
    unsafe {
        CreateWindowExW(
            ex_style,
            wide(class).as_ptr(),
            wide(text).as_ptr(),
            WS_CHILD | WS_VISIBLE | style,
            x,
            y,
            w,
            h,
            parent,
            id as isize,
            GetModuleHandleW(std::ptr::null()),
            std::ptr::null_mut(),
        )
    }
}

fn font(height: i32, weight: i32, face: &str) -> isize {
    unsafe {
        CreateFontW(
            height,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            1, // DEFAULT_CHARSET
            0,
            0,
            5, // CLEARTYPE_QUALITY
            0,
            wide(face).as_ptr(),
        )
    }
}

impl App {
    fn create_controls(&mut self) {
        let p = self.hwnd;
        let mut all: Vec<Hwnd> = Vec::new();
        let mut layout: Vec<(Hwnd, i32, i32, i32, i32)> = Vec::new();
        let mut mk = |class: &str, text: &str, style: u32, x, y, w, h, id| {
            let hwnd = create(p, class, text, style, x, y, w, h, id);
            all.push(hwnd);
            layout.push((hwnd, x, y, w, h));
            hwnd
        };
        let title = mk("STATIC", "Reprint", SS_LEFT, 76, 6, 300, 32, 0);
        self.c.title = title;
        self.c.subtitle = mk(
            "STATIC",
            "Reprint Reset — almofadas e cabeça de impressão Epson",
            SS_LEFT,
            76,
            38,
            620,
            20,
            0,
        );
        self.c.headline = mk("STATIC", "", SS_LEFT, 24, 78, 632, 28, 0);
        self.c.steps = mk("STATIC", "", SS_RIGHT, 664, 82, 292, 22, 0);
        self.c.next = mk("STATIC", "", SS_LEFT, 24, 106, 932, 30, 0);
        self.c.progress = mk("msctls_progress32", "", PBS_SMOOTH, 24, 140, 932, 8, 0);
        unsafe {
            SendMessageW(self.c.progress, PBM_SETRANGE32, 0, 100);
        }
        self.c.printer_label = mk(
            "STATIC",
            "Impressora e modelo",
            SS_LEFT,
            36,
            164,
            320,
            22,
            0,
        );
        self.c.rb_usb = mk(
            "BUTTON",
            "USB",
            BS_AUTORADIOBUTTON | WS_GROUP | WS_TABSTOP,
            28,
            182,
            70,
            24,
            ID_USB,
        );
        self.c.rb_net = mk(
            "BUTTON",
            "Rede (Wi-Fi / cabo)",
            BS_AUTORADIOBUTTON | WS_TABSTOP,
            104,
            182,
            180,
            24,
            ID_NET,
        );
        set_checked(self.c.rb_usb, true);
        self.c.search = mk(
            "BUTTON",
            "Procurar impressoras",
            BS_OWNERDRAW | WS_TABSTOP,
            292,
            178,
            190,
            30,
            ID_SEARCH,
        );
        self.c.device = mk(
            "COMBOBOX",
            "",
            CBS_DROPDOWNLIST | WS_VSCROLL | WS_TABSTOP,
            492,
            178,
            300,
            240,
            ID_DEVICE,
        );
        self.c.update = mk(
            "BUTTON",
            "Buscar atualização",
            BS_OWNERDRAW | WS_TABSTOP,
            802,
            178,
            150,
            30,
            ID_UPDATE,
        );
        self.c.ip_label = mk("STATIC", "IP manual:", SS_LEFT, 28, 218, 80, 22, 0);
        self.c.ip = mk(
            "EDIT",
            "",
            ES_LEFT | WS_BORDER | WS_TABSTOP,
            112,
            214,
            140,
            26,
            ID_IP,
        );
        self.c.use_ip = mk(
            "BUTTON",
            "Usar este IP",
            BS_OWNERDRAW | WS_TABSTOP,
            260,
            212,
            120,
            30,
            ID_USE_IP,
        );
        self.c.detected = mk("STATIC", "Detectado: —", SS_LEFT, 400, 218, 390, 22, 0);
        self.c.os_open = mk(
            "BUTTON",
            "Cadastrar cliente/OS",
            BS_OWNERDRAW | WS_TABSTOP,
            802,
            212,
            150,
            30,
            ID_OS_OPEN,
        );
        mk("STATIC", "Modelo usado:", SS_LEFT, 28, 252, 110, 22, 0);
        self.c.model = mk(
            "COMBOBOX",
            "",
            CBS_DROPDOWN | CBS_AUTOHSCROLL | WS_VSCROLL | WS_TABSTOP,
            142,
            248,
            200,
            300,
            ID_MODEL,
        );
        for name in modeldb::all_model_names() {
            combo_add(self.c.model, name);
        }
        self.c.support = mk("STATIC", "", SS_LEFT, 354, 252, 300, 22, 0);
        self.c.serial = mk("STATIC", "Nº de série: —", SS_LEFT, 664, 252, 288, 22, 0);

        self.c.help = mk(
            "BUTTON",
            "Como usar",
            BS_OWNERDRAW | WS_TABSTOP,
            772,
            16,
            90,
            30,
            ID_HELP,
        );
        self.c.about = mk(
            "BUTTON",
            "Sobre",
            BS_OWNERDRAW | WS_TABSTOP,
            870,
            16,
            82,
            30,
            ID_ABOUT,
        );
        self.c.tabs = mk(
            "SysTabControl32",
            "",
            WS_TABSTOP
                | TCS_BUTTONS
                | TCS_FLATBUTTONS
                | TCS_HOTTRACK
                | TCS_FIXEDWIDTH
                | TCS_OWNERDRAWFIXED,
            12,
            288,
            956,
            40,
            ID_TABS,
        );
        for (i, label) in [
            "Almofadas (reset do contador)",
            "Cabeça de impressão",
            "OS (ordens de serviço)",
            "Registro (detalhes)",
        ]
        .iter()
        .enumerate()
        {
            let mut text = wide(label);
            let item = TcItemW {
                mask: 1, // TCIF_TEXT
                state: 0,
                state_mask: 0,
                text: text.as_mut_ptr(),
                text_max: 0,
                image: -1,
                lparam: 0,
            };
            unsafe {
                SendMessageW(self.c.tabs, TCM_INSERTITEMW, i, &item as *const _ as Lparam);
            }
        }

        unsafe {
            // 4 abas de 239 = 956 (largura do cartão), sem sobra cinza.
            SendMessageW(self.c.tabs, TCM_SETITEMSIZE, 0, (40 << 16) | 239);
        }

        // Aba Almofadas
        self.c.counters = mk(
            "SysListView32",
            "",
            LVS_REPORT | LVS_SINGLESEL | LVS_SHOWSELALWAYS | WS_BORDER | WS_TABSTOP,
            24,
            332,
            640,
            340,
            0,
        );
        unsafe {
            SendMessageW(
                self.c.counters,
                LVM_SETEXTENDEDLISTVIEWSTYLE,
                0,
                LVS_EX_FULLROWSELECT,
            );
        }
        for (i, (label, width)) in [
            ("Contador", 250),
            ("Valor atual", 100),
            ("Vai virar", 90),
            ("Situação", 120),
            ("Endereço", 80),
        ]
        .iter()
        .enumerate()
        {
            let mut text = wide(label);
            let col = LvColumnW {
                mask: 1 | 2 | 4, // LVCF_TEXT | LVCF_WIDTH | LVCF_SUBITEM
                fmt: 0,
                cx: *width,
                text: text.as_mut_ptr(),
                text_max: 0,
                sub_item: i as i32,
                image: 0,
                order: 0,
            };
            unsafe {
                SendMessageW(
                    self.c.counters,
                    LVM_INSERTCOLUMNW,
                    i,
                    &col as *const _ as Lparam,
                );
            }
        }
        self.c.read = mk(
            "BUTTON",
            "1) Ler contadores",
            BS_OWNERDRAW | WS_TABSTOP,
            684,
            332,
            268,
            36,
            ID_READ,
        );
        self.c.reset = mk(
            "BUTTON",
            "2) Zerar contadores",
            BS_OWNERDRAW | WS_TABSTOP,
            684,
            376,
            268,
            36,
            ID_RESET,
        );
        self.c.save = mk(
            "BUTTON",
            "Salvar leitura",
            BS_OWNERDRAW | WS_TABSTOP,
            684,
            428,
            268,
            32,
            ID_SAVE,
        );
        self.c.restore = mk(
            "BUTTON",
            "Restaurar backup...",
            BS_OWNERDRAW | WS_TABSTOP,
            684,
            468,
            268,
            32,
            ID_RESTORE,
        );
        self.c.dump = mk(
            "BUTTON",
            "Salvar dump da EEPROM",
            BS_OWNERDRAW | WS_TABSTOP,
            684,
            508,
            268,
            32,
            ID_DUMP,
        );
        self.c.ink = mk(
            "BUTTON",
            "Resetar níveis de tinta...",
            BS_OWNERDRAW | WS_TABSTOP,
            684,
            548,
            268,
            32,
            ID_INK,
        );
        self.c.folder = mk(
            "BUTTON",
            "Abrir pasta de backups",
            BS_OWNERDRAW | WS_TABSTOP,
            684,
            588,
            268,
            32,
            ID_FOLDER,
        );
        self.c.pads_group = vec![
            self.c.counters,
            self.c.read,
            self.c.reset,
            self.c.save,
            self.c.restore,
            self.c.dump,
            self.c.ink,
            self.c.folder,
        ];

        // Aba Cabeça
        self.c.nozzle = mk(
            "BUTTON",
            "Imprimir teste de bicos",
            BS_OWNERDRAW | WS_TABSTOP,
            24,
            332,
            230,
            34,
            ID_NOZZLE,
        );
        let lbl_strength = mk("STATIC", "Força da limpeza:", SS_LEFT, 24, 386, 140, 22, 0);
        self.c.strength = mk(
            "COMBOBOX",
            "",
            CBS_DROPDOWNLIST | WS_VSCROLL | WS_TABSTOP,
            168,
            382,
            260,
            140,
            ID_STRENGTH,
        );
        for label in [
            "Fraca (limpeza comum)",
            "Média (power cleaning)",
            "Forte (power; 2ª só após conferir)",
        ] {
            combo_add(self.c.strength, label);
        }
        combo_set_sel(self.c.strength, 0);
        let lbl_group = mk("STATIC", "Limpar:", SS_LEFT, 444, 386, 60, 22, 0);
        self.c.group = mk(
            "COMBOBOX",
            "",
            CBS_DROPDOWNLIST | WS_VSCROLL | WS_TABSTOP,
            508,
            382,
            280,
            140,
            ID_GROUP,
        );
        for label in [
            "Todas as cores",
            "Só o preto",
            "Coloridas (ciano+magenta+amarelo)",
        ] {
            combo_add(self.c.group, label);
        }
        combo_set_sel(self.c.group, 0);
        self.c.clean = mk(
            "BUTTON",
            "Limpar cabeça (1 vez)",
            BS_OWNERDRAW | WS_TABSTOP,
            802,
            380,
            150,
            34,
            ID_CLEAN,
        );
        self.c.strength_info = mk("STATIC", "", SS_LEFT, 24, 418, 928, 32, 0);
        let lbl_auto = mk(
            "STATIC",
            "Limpezas automáticas:",
            SS_LEFT,
            24,
            458,
            170,
            22,
            0,
        );
        self.c.count = mk(
            "EDIT",
            "3",
            ES_LEFT | ES_NUMBER | WS_BORDER | WS_TABSTOP,
            198,
            454,
            52,
            26,
            ID_COUNT,
        );
        let lbl_times = mk(
            "STATIC",
            "vezes, com intervalo entre",
            SS_LEFT,
            258,
            458,
            190,
            22,
            0,
        );
        self.c.min = mk(
            "EDIT",
            "90",
            ES_LEFT | ES_NUMBER | WS_BORDER | WS_TABSTOP,
            452,
            454,
            58,
            26,
            ID_MIN,
        );
        let lbl_and = mk("STATIC", "e", SS_LEFT, 518, 458, 18, 22, 0);
        self.c.max = mk(
            "EDIT",
            "120",
            ES_LEFT | ES_NUMBER | WS_BORDER | WS_TABSTOP,
            542,
            454,
            58,
            26,
            ID_MAX,
        );
        let lbl_secs = mk("STATIC", "segundos", SS_LEFT, 608, 458, 80, 22, 0);
        self.c.nozzle_after = mk(
            "BUTTON",
            "imprimir teste de bicos no final",
            BS_AUTOCHECKBOX | WS_TABSTOP,
            24,
            490,
            320,
            26,
            ID_NOZZLE_AFTER,
        );
        set_checked(self.c.nozzle_after, true);
        self.c.auto = mk(
            "BUTTON",
            "Iniciar limpezas automáticas",
            BS_OWNERDRAW | WS_TABSTOP,
            24,
            522,
            280,
            34,
            ID_AUTO,
        );
        self.c.stop = mk(
            "BUTTON",
            "Parar",
            BS_OWNERDRAW | WS_TABSTOP,
            316,
            522,
            110,
            34,
            ID_STOP,
        );
        self.c.auto_status = mk("STATIC", "", SS_LEFT, 24, 560, 928, 30, 0);
        self.c.notify_toggle = mk(
            "BUTTON",
            "Notificar no Telegram ao terminar a limpeza",
            BS_AUTOCHECKBOX | WS_TABSTOP,
            24,
            594,
            380,
            28,
            ID_NOTIFY_TOGGLE,
        );
        self.c.notify_save = mk(
            "BUTTON",
            "Salvar notificação",
            BS_OWNERDRAW | WS_TABSTOP,
            412,
            592,
            170,
            32,
            ID_NOTIFY_SAVE,
        );
        self.c.notify_test = mk(
            "BUTTON",
            "Testar notificação",
            BS_OWNERDRAW | WS_TABSTOP,
            590,
            592,
            170,
            32,
            ID_NOTIFY_TEST,
        );
        let lbl_token = mk("STATIC", "Token do bot:", SS_LEFT, 24, 634, 104, 22, 0);
        self.c.notify_token = mk(
            "EDIT",
            "",
            ES_LEFT | ES_PASSWORD | ES_AUTOHSCROLL | WS_BORDER | WS_TABSTOP,
            132,
            630,
            330,
            26,
            0,
        );
        let lbl_chat = mk("STATIC", "Chat ID:", SS_LEFT, 474, 634, 62, 22, 0);
        self.c.notify_chat_id = mk(
            "EDIT",
            "",
            ES_LEFT | ES_AUTOHSCROLL | WS_BORDER | WS_TABSTOP,
            540,
            630,
            220,
            26,
            0,
        );
        let lbl_message = mk("STATIC", "Mensagem:", SS_LEFT, 24, 666, 104, 22, 0);
        self.c.notify_message = mk(
            "EDIT",
            "",
            ES_LEFT | ES_AUTOHSCROLL | WS_BORDER | WS_TABSTOP,
            132,
            662,
            820,
            26,
            0,
        );
        // Preenche com a configuração local já salva (token mascarado).
        if let Some(config) = crate::notify::load_config(&data_folder()) {
            set_checked(self.c.notify_toggle, config.enabled);
            set_text(self.c.notify_token, &config.telegram_token);
            set_text(self.c.notify_chat_id, &config.telegram_chat_id);
            set_text(
                self.c.notify_message,
                if config.telegram_message.trim().is_empty() {
                    crate::notify::DEFAULT_TELEGRAM_MESSAGE
                } else {
                    &config.telegram_message
                },
            );
        } else {
            set_text(
                self.c.notify_message,
                crate::notify::DEFAULT_TELEGRAM_MESSAGE,
            );
        }
        self.c.head_group = vec![
            self.c.nozzle,
            lbl_strength,
            self.c.strength,
            lbl_group,
            self.c.group,
            self.c.clean,
            self.c.strength_info,
            lbl_auto,
            self.c.count,
            lbl_times,
            self.c.min,
            lbl_and,
            self.c.max,
            lbl_secs,
            self.c.nozzle_after,
            self.c.auto,
            self.c.stop,
            self.c.auto_status,
            self.c.notify_toggle,
            self.c.notify_save,
            self.c.notify_test,
            lbl_token,
            self.c.notify_token,
            lbl_chat,
            self.c.notify_chat_id,
            lbl_message,
            self.c.notify_message,
        ];

        // Aba OS (ordens de serviço) — banco local privado, sem nuvem.
        self.c.os_customer_label = mk("STATIC", "Nome do cliente:", SS_LEFT, 24, 334, 118, 22, 0);
        self.c.os_customer = mk(
            "EDIT",
            "",
            ES_LEFT | WS_BORDER | WS_TABSTOP,
            146,
            330,
            308,
            28,
            0,
        );
        let lbl_os_phone = mk("STATIC", "Telefone:", SS_LEFT, 24, 364, 118, 22, 0);
        self.c.os_phone = mk(
            "EDIT",
            "",
            ES_LEFT | WS_BORDER | WS_TABSTOP,
            146,
            360,
            308,
            26,
            0,
        );
        let lbl_os_kind = mk("STATIC", "Dispositivo:", SS_LEFT, 24, 394, 118, 22, 0);
        self.c.os_kind = mk(
            "COMBOBOX",
            "",
            CBS_DROPDOWNLIST | WS_VSCROLL | WS_TABSTOP,
            146,
            390,
            140,
            120,
            0,
        );
        for label in ["Impressora", "Computador", "Outro"] {
            combo_add(self.c.os_kind, label);
        }
        combo_set_sel(self.c.os_kind, 0);
        self.c.os_code = mk(
            "EDIT",
            "",
            ES_LEFT | WS_BORDER | WS_TABSTOP,
            292,
            390,
            162,
            26,
            0,
        );
        let lbl_os_serial = mk("STATIC", "Nº de série:", SS_LEFT, 24, 424, 118, 22, 0);
        self.c.os_serial = mk(
            "EDIT",
            "",
            ES_LEFT | WS_BORDER | WS_TABSTOP,
            146,
            420,
            308,
            26,
            0,
        );
        let lbl_os_desc = mk("STATIC", "Modelo/descrição:", SS_LEFT, 24, 454, 118, 22, 0);
        self.c.os_description = mk(
            "EDIT",
            "",
            ES_LEFT | WS_BORDER | WS_TABSTOP,
            146,
            450,
            308,
            26,
            0,
        );
        let lbl_os_defect = mk("STATIC", "Defeito relatado:", SS_LEFT, 24, 484, 118, 22, 0);
        self.c.os_defect = mk(
            "EDIT",
            "",
            ES_LEFT | WS_BORDER | WS_TABSTOP,
            146,
            480,
            308,
            26,
            0,
        );
        let lbl_os_service = mk("STATIC", "Serviço feito:", SS_LEFT, 24, 514, 118, 22, 0);
        self.c.os_service = mk(
            "EDIT",
            "",
            ES_LEFT | WS_BORDER | WS_TABSTOP,
            146,
            510,
            308,
            26,
            0,
        );
        let lbl_os_value = mk("STATIC", "Valor / status:", SS_LEFT, 24, 544, 118, 22, 0);
        self.c.os_value = mk(
            "EDIT",
            "",
            ES_LEFT | WS_BORDER | WS_TABSTOP,
            146,
            540,
            120,
            26,
            0,
        );
        self.c.os_status = mk(
            "COMBOBOX",
            "",
            CBS_DROPDOWNLIST | WS_VSCROLL | WS_TABSTOP,
            272,
            540,
            182,
            120,
            0,
        );
        for label in ["Aberta", "Concluída", "Entregue"] {
            combo_add(self.c.os_status, label);
        }
        combo_set_sel(self.c.os_status, 0);
        let lbl_os_paid = mk("STATIC", "Pago / cobrar em:", SS_LEFT, 24, 574, 118, 22, 0);
        self.c.os_paid = mk(
            "EDIT",
            "",
            ES_LEFT | WS_BORDER | WS_TABSTOP,
            146,
            570,
            120,
            26,
            0,
        );
        self.c.os_due_date = mk(
            "EDIT",
            "",
            ES_LEFT | WS_BORDER | WS_TABSTOP,
            272,
            570,
            182,
            26,
            0,
        );
        let lbl_os_notes = mk("STATIC", "Observações:", SS_LEFT, 24, 604, 118, 22, 0);
        self.c.os_notes = mk(
            "EDIT",
            "",
            ES_LEFT | ES_MULTILINE | ES_AUTOVSCROLL | WS_VSCROLL | WS_BORDER | WS_TABSTOP,
            146,
            600,
            308,
            28,
            0,
        );
        self.c.os_save = mk(
            "BUTTON",
            "Salvar OS",
            BS_OWNERDRAW | WS_TABSTOP,
            24,
            632,
            140,
            32,
            ID_OS_SAVE,
        );
        self.c.os_register = mk(
            "BUTTON",
            "Cadastrar cliente/dispositivo",
            BS_OWNERDRAW | WS_TABSTOP,
            170,
            632,
            190,
            32,
            ID_OS_REGISTER,
        );
        self.c.os_clear = mk(
            "BUTTON",
            "Limpar",
            BS_OWNERDRAW | WS_TABSTOP,
            366,
            632,
            88,
            32,
            ID_OS_CLEAR,
        );
        self.c.os_date = mk("STATIC", "", SS_LEFT, 478, 332, 474, 22, 0);
        self.c.os_stats = mk("STATIC", "", SS_LEFT, 478, 356, 474, 36, 0);
        let lbl_os_search = mk("STATIC", "Buscar:", SS_LEFT, 478, 400, 60, 22, 0);
        self.c.os_search_text = mk(
            "EDIT",
            "",
            ES_LEFT | WS_BORDER | WS_TABSTOP,
            540,
            396,
            282,
            26,
            0,
        );
        self.c.os_search = mk(
            "BUTTON",
            "Buscar",
            BS_OWNERDRAW | WS_TABSTOP,
            828,
            394,
            124,
            30,
            ID_OS_SEARCH,
        );
        self.c.os_results = mk(
            "EDIT",
            "",
            ES_LEFT | ES_MULTILINE | ES_AUTOVSCROLL | ES_READONLY | WS_VSCROLL | WS_BORDER,
            478,
            430,
            474,
            196,
            0,
        );
        self.c.os_history = mk(
            "BUTTON",
            "Histórico do dispositivo",
            BS_OWNERDRAW | WS_TABSTOP,
            478,
            632,
            220,
            32,
            ID_OS_HISTORY,
        );
        self.c.os_list = mk(
            "BUTTON",
            "Listar todas",
            BS_OWNERDRAW | WS_TABSTOP,
            704,
            632,
            150,
            32,
            ID_OS_LIST,
        );
        // Linha financeira: atualizar cobrança de OS salva + exportar arquivo
        // para o espaço de finanças no celular.
        let lbl_os_finance = mk(
            "STATIC",
            "Atualizar cobrança:",
            SS_LEFT,
            24,
            672,
            128,
            22,
            0,
        );
        self.c.os_finance_number = mk(
            "EDIT",
            "",
            ES_LEFT | WS_BORDER | WS_TABSTOP,
            156,
            668,
            60,
            26,
            0,
        );
        let lbl_os_finance_paid = mk("STATIC", "Pago:", SS_LEFT, 224, 672, 42, 22, 0);
        self.c.os_finance_paid = mk(
            "EDIT",
            "",
            ES_LEFT | WS_BORDER | WS_TABSTOP,
            270,
            668,
            100,
            26,
            0,
        );
        let lbl_os_finance_due = mk("STATIC", "Cobrar em:", SS_LEFT, 378, 672, 76, 22, 0);
        self.c.os_finance_due = mk(
            "EDIT",
            "",
            ES_LEFT | WS_BORDER | WS_TABSTOP,
            458,
            668,
            110,
            26,
            0,
        );
        self.c.os_finance_update = mk(
            "BUTTON",
            "Atualizar cobrança",
            BS_OWNERDRAW | WS_TABSTOP,
            576,
            668,
            150,
            28,
            ID_OS_UPDATE_FINANCE,
        );
        self.c.os_export_finance = mk(
            "BUTTON",
            "Exportar finanças",
            BS_OWNERDRAW | WS_TABSTOP,
            734,
            668,
            218,
            28,
            ID_OS_EXPORT_FINANCE,
        );
        self.c.os_group = vec![
            self.c.os_customer_label,
            self.c.os_customer,
            lbl_os_phone,
            self.c.os_phone,
            lbl_os_kind,
            self.c.os_kind,
            self.c.os_code,
            lbl_os_serial,
            self.c.os_serial,
            lbl_os_desc,
            self.c.os_description,
            lbl_os_defect,
            self.c.os_defect,
            lbl_os_service,
            self.c.os_service,
            lbl_os_value,
            self.c.os_value,
            self.c.os_status,
            lbl_os_paid,
            self.c.os_paid,
            self.c.os_due_date,
            lbl_os_notes,
            self.c.os_notes,
            self.c.os_save,
            self.c.os_register,
            self.c.os_clear,
            self.c.os_date,
            self.c.os_stats,
            lbl_os_search,
            self.c.os_search_text,
            self.c.os_search,
            self.c.os_results,
            self.c.os_history,
            self.c.os_list,
            lbl_os_finance,
            self.c.os_finance_number,
            lbl_os_finance_paid,
            self.c.os_finance_paid,
            lbl_os_finance_due,
            self.c.os_finance_due,
            self.c.os_finance_update,
            self.c.os_export_finance,
        ];

        // Aba Registro
        self.c.log = mk(
            "EDIT",
            "",
            ES_LEFT | ES_MULTILINE | ES_AUTOVSCROLL | ES_READONLY | WS_VSCROLL | WS_BORDER,
            24,
            332,
            928,
            340,
            0,
        );
        self.c.status = mk("STATIC", "Pronto.", SS_LEFT, 16, 708, 944, 22, 0);

        self.c.all = all;
        self.layout = layout;
        let normal = font(-14, 400, "Segoe UI");
        for hwnd in &self.c.all {
            unsafe { SendMessageW(*hwnd, WM_SETFONT, normal as Wparam, 1) };
        }
        let title_font = font(-27, 700, "Segoe UI");
        unsafe { SendMessageW(title, WM_SETFONT, title_font as Wparam, 1) };
        let subtitle_font = font(-13, 400, "Segoe UI");
        unsafe { SendMessageW(self.c.subtitle, WM_SETFONT, subtitle_font as Wparam, 1) };
        let tab_font = font(-14, 600, "Segoe UI");
        unsafe { SendMessageW(self.c.tabs, WM_SETFONT, tab_font as Wparam, 1) };
        // Botões owner-draw: primários azuis, secundários brancos e os do
        // cabeçalho com contorno branco; todos com hover via subclasse.
        self.primary_buttons = vec![
            self.c.search,
            self.c.use_ip,
            self.c.os_open,
            self.c.read,
            self.c.reset,
            self.c.nozzle,
            self.c.clean,
            self.c.auto,
            self.c.os_save,
            self.c.os_register,
            self.c.os_search,
            self.c.os_finance_update,
            self.c.notify_save,
        ];
        self.header_buttons = vec![self.c.help, self.c.about];
        let button_font = font(-14, 600, "Segoe UI");
        for hwnd in [
            self.c.search,
            self.c.use_ip,
            self.c.update,
            self.c.os_open,
            self.c.help,
            self.c.about,
            self.c.read,
            self.c.reset,
            self.c.save,
            self.c.restore,
            self.c.dump,
            self.c.ink,
            self.c.folder,
            self.c.nozzle,
            self.c.clean,
            self.c.auto,
            self.c.stop,
            self.c.notify_save,
            self.c.notify_test,
            self.c.os_save,
            self.c.os_register,
            self.c.os_clear,
            self.c.os_search,
            self.c.os_history,
            self.c.os_list,
            self.c.os_finance_update,
            self.c.os_export_finance,
        ] {
            unsafe { SendMessageW(hwnd, WM_SETFONT, button_font as Wparam, 1) };
            subclass_button(hwnd);
        }
        let section_font = font(-15, 600, "Segoe UI");
        unsafe { SendMessageW(self.c.printer_label, WM_SETFONT, section_font as Wparam, 1) };
        // Margem interna dos campos de texto.
        for hwnd in [
            self.c.ip,
            self.c.count,
            self.c.min,
            self.c.max,
            self.c.notify_token,
            self.c.notify_chat_id,
            self.c.notify_message,
            self.c.os_customer,
            self.c.os_phone,
            self.c.os_code,
            self.c.os_serial,
            self.c.os_description,
            self.c.os_defect,
            self.c.os_service,
            self.c.os_value,
            self.c.os_paid,
            self.c.os_due_date,
            self.c.os_notes,
            self.c.os_search_text,
            self.c.os_finance_number,
            self.c.os_finance_paid,
            self.c.os_finance_due,
            self.c.os_results,
            self.c.log,
        ] {
            unsafe { SendMessageW(hwnd, EM_SETMARGINS, 0x3, (6 << 16) | 6) };
        }
        // Lista de contadores branca, sem grade, texto azul-preto.
        unsafe {
            SendMessageW(self.c.counters, LVM_SETBKCOLOR, 0, COLOR_WHITE as Lparam);
            SendMessageW(
                self.c.counters,
                LVM_SETTEXTBKCOLOR,
                0,
                COLOR_WHITE as Lparam,
            );
            SendMessageW(
                self.c.counters,
                LVM_SETTEXTCOLOR,
                0,
                COLOR_INK_BLUE as Lparam,
            );
            let header = SendMessageW(self.c.counters, LVM_GETHEADER, 0, 0) as Hwnd;
            if header != 0 {
                SendMessageW(header, WM_SETFONT, button_font as Wparam, 1);
            }
        }
        unsafe {
            SendMessageW(
                self.c.progress,
                PBM_SETBARCOLOR,
                0,
                COLOR_VIVID_BLUE as Lparam,
            );
            SendMessageW(
                self.c.progress,
                PBM_SETBKCOLOR,
                0,
                COLOR_SECONDARY_PRESSED as Lparam,
            );
        }
        let headline_font = font(-20, 700, "Segoe UI");
        unsafe { SendMessageW(self.c.headline, WM_SETFONT, headline_font as Wparam, 1) };
        let log_font = font(-13, 400, "Consolas");
        unsafe { SendMessageW(self.c.log, WM_SETFONT, log_font as Wparam, 1) };
        // Tema visual do Windows nos controles comuns (sem manifesto).
        for hwnd in [self.c.counters, self.c.progress] {
            unsafe { SetWindowTheme(hwnd, wide("Explorer").as_ptr(), std::ptr::null()) };
        }
        let customer_font = font(-17, 700, "Segoe UI");
        unsafe {
            SendMessageW(
                self.c.os_customer_label,
                WM_SETFONT,
                customer_font as Wparam,
                1,
            );
            SendMessageW(self.c.os_customer, WM_SETFONT, customer_font as Wparam, 1);
        }
        self.refresh_os_panel();
        self.os_list_all();
        // Rascunho de OS preservado antes do reinício automático.
        if let Some(draft) = os_store::take_draft(&data_folder()) {
            if !draft.is_empty() {
                set_text(self.c.os_customer, &draft.customer);
                set_text(self.c.os_phone, &draft.phone);
                combo_set_sel(
                    self.c.os_kind,
                    match draft.kind {
                        DeviceKind::Impressora => 0,
                        DeviceKind::Computador => 1,
                        DeviceKind::Outro => 2,
                    },
                );
                set_text(self.c.os_code, &draft.code);
                set_text(self.c.os_serial, &draft.serial);
                set_text(self.c.os_description, &draft.description);
                set_text(self.c.os_defect, &draft.defect);
                set_text(self.c.os_service, &draft.service);
                set_text(self.c.os_value, &draft.value);
                set_text(self.c.os_paid, &draft.paid);
                set_text(self.c.os_due_date, &draft.due_date);
                combo_set_sel(
                    self.c.os_status,
                    match draft.status {
                        OrderStatus::Aberta => 0,
                        OrderStatus::Concluida => 1,
                        OrderStatus::Entregue => 2,
                    },
                );
                set_text(self.c.os_notes, &draft.notes);
                set_text(self.c.os_search_text, &draft.search);
                self.refresh_os_panel();
            }
        }
        self.show_tab(0);
    }

    fn show_tab(&mut self, index: usize) {
        for hwnd in &self.c.pads_group {
            show(*hwnd, index == 0);
        }
        for hwnd in &self.c.head_group {
            show(*hwnd, index == 1);
        }
        for hwnd in &self.c.os_group {
            show(*hwnd, index == 2);
        }
        show(self.c.log, index == 3);
    }

    /// Escala uniforme a partir do desenho-base (980x742), centralizando:
    /// nada é cortado à direita/embaixo em 1366x768 maximizado nem distorce
    /// ao maximizar; sobra vira margem do fundo claro.
    fn layout_controls(&mut self, width: i32, height: i32) {
        if self.layout.is_empty() || width <= 0 || height <= 0 {
            return;
        }
        let (scale, offset_x) = layout_transform(width, height);
        for (hwnd, x, y, w, h) in &self.layout {
            let rect = scaled_rect(scale, offset_x, *x, *y, *w, *h);
            unsafe {
                MoveWindow(
                    *hwnd,
                    rect.left,
                    rect.top,
                    (rect.right - rect.left).max(8),
                    (rect.bottom - rect.top).max(8),
                    1,
                );
            }
        }
    }

    /// Botão owner-draw arredondado: primário azul da logo, secundário
    /// branco com borda azulada, cabeçalho com contorno branco no preto.
    fn draw_button(&self, item: &DrawItemStruct) {
        let hwnd = item.hwnd_item;
        let hdc = item.hdc;
        let rect = item.rc_item;
        let disabled = item.item_state & ODS_DISABLED != 0;
        let pressed = item.item_state & ODS_SELECTED != 0;
        let focused = item.item_state & ODS_FOCUS != 0;
        let hover =
            item.item_state & ODS_HOTLIGHT != 0 || HOVER_BUTTON.load(Ordering::Relaxed) == hwnd;
        let primary = self.primary_buttons.contains(&hwnd);
        let header = self.header_buttons.contains(&hwnd);
        fill(hdc, rect, if header { COLOR_BLACK } else { COLOR_WHITE });
        let (fill_color, border, text_color) = if disabled {
            (COLOR_DISABLED_BG, COLOR_BORDER, COLOR_DISABLED_TEXT)
        } else if header {
            if pressed {
                (COLOR_BLUE_PRESSED, COLOR_BLUE_PRESSED, COLOR_WHITE)
            } else if hover {
                (COLOR_VIVID_BLUE, COLOR_VIVID_BLUE, COLOR_WHITE)
            } else {
                (COLOR_BLACK, COLOR_BORDER, COLOR_WHITE)
            }
        } else if primary {
            if pressed {
                (COLOR_BLUE_PRESSED, COLOR_BLUE_PRESSED, COLOR_WHITE)
            } else if hover {
                (COLOR_BLUE_HOVER, COLOR_BLUE_HOVER, COLOR_WHITE)
            } else {
                (COLOR_VIVID_BLUE, COLOR_VIVID_BLUE, COLOR_WHITE)
            }
        } else if pressed {
            (COLOR_SECONDARY_PRESSED, COLOR_VIVID_BLUE, COLOR_INK_BLUE)
        } else if hover {
            (COLOR_SECONDARY_HOVER, COLOR_VIVID_BLUE, COLOR_INK_BLUE)
        } else {
            (COLOR_WHITE, COLOR_BORDER, COLOR_INK_BLUE)
        };
        let inner = Rect {
            left: rect.left + 1,
            top: rect.top + 1,
            right: rect.right - 1,
            bottom: rect.bottom - 1,
        };
        let radius = ((rect.bottom - rect.top) / 3).clamp(4, 9);
        draw_rounded(
            hdc,
            inner,
            radius,
            fill_color,
            if focused && !disabled {
                COLOR_VIVID_BLUE
            } else {
                border
            },
            if focused && !disabled { 2 } else { 1 },
        );
        draw_centered_text(hdc, inner, &get_text(hwnd), text_color);
        if focused && !disabled {
            let focus = Rect {
                left: inner.left + 4,
                top: inner.top + 4,
                right: inner.right - 4,
                bottom: inner.bottom - 4,
            };
            unsafe {
                SetTextColor(hdc, text_color);
                DrawFocusRect(hdc, &focus);
            }
        }
    }

    /// Aba em pílula: selecionada azul da logo, demais brancas com borda.
    fn draw_tab(&self, item: &DrawItemStruct) {
        let hdc = item.hdc;
        let rect = item.rc_item;
        fill(hdc, rect, COLOR_LIGHT_BG);
        let selected =
            unsafe { SendMessageW(self.c.tabs, TCM_GETCURSEL, 0, 0) } == item.item_id as Lresult;
        let hover = item.item_state & ODS_HOTLIGHT != 0;
        let mut text = vec![0u16; 128];
        let mut tc = TcItemW {
            mask: 1, // TCIF_TEXT
            state: 0,
            state_mask: 0,
            text: text.as_mut_ptr(),
            text_max: text.len() as i32,
            image: -1,
            lparam: 0,
        };
        unsafe {
            SendMessageW(
                self.c.tabs,
                TCM_GETITEMW,
                item.item_id as Wparam,
                &mut tc as *mut _ as Lparam,
            );
        }
        let len = text.iter().position(|&c| c == 0).unwrap_or(0);
        let label = std::ffi::OsString::from_wide(&text[..len])
            .to_string_lossy()
            .to_string();
        let inner = Rect {
            left: rect.left + 3,
            top: rect.top + 3,
            right: rect.right - 3,
            bottom: rect.bottom - 3,
        };
        let (fill_color, border, text_color) = if selected {
            (COLOR_VIVID_BLUE, COLOR_VIVID_BLUE, COLOR_WHITE)
        } else if hover {
            (COLOR_SECONDARY_HOVER, COLOR_VIVID_BLUE, COLOR_INK_BLUE)
        } else {
            (COLOR_WHITE, COLOR_BORDER, COLOR_INK_BLUE)
        };
        draw_rounded(hdc, inner, 9, fill_color, border, 1);
        draw_centered_text(hdc, inner, &label, text_color);
    }
}

impl App {
    fn log(&mut self, msg: &str) {
        let line = format!("[{}] {}", clock_hms(), msg);
        append_log_file(&data_folder(), &format!("{} {}", timestamp(), line));
        unsafe {
            SendMessageW(self.c.log, EM_SETSEL, usize::MAX, -1);
            SendMessageW(
                self.c.log,
                EM_REPLACESEL,
                0,
                wide(&format!("{line}\r\n")).as_ptr() as Lparam,
            );
        }
    }

    fn selected_device(&self) -> Option<DeviceEntry> {
        let index = combo_sel(self.c.device);
        if index < 0 {
            None
        } else {
            self.devices.get(index as usize).cloned()
        }
    }

    fn current_read_key(&self) -> Option<String> {
        self.selected_device()
            .map(|dev| read_key(&dev, &self.state.model))
    }

    fn selected_strength(&self) -> CleaningStrength {
        match combo_sel(self.c.strength) {
            1 => CleaningStrength::Media,
            2 => CleaningStrength::Forte,
            _ => CleaningStrength::Fraca,
        }
    }

    fn selected_group(&self) -> CleaningGroup {
        match combo_sel(self.c.group) {
            1 => CleaningGroup::Preto,
            2 => CleaningGroup::Coloridas,
            _ => CleaningGroup::Todas,
        }
    }

    fn refresh(&mut self) {
        self.state.model = get_text(self.c.model);
        self.state.has_device = self.selected_device().is_some();
        let (headline, next) = self.state.headline();
        set_text(self.c.headline, &headline);
        set_text(self.c.next, &next);
        set_text(self.c.steps, &self.state.steps_text());
        set_text(self.c.support, &model_support_text(&self.state.model));
        let detected = self
            .selected_device()
            .map(|d| d.model_name())
            .unwrap_or_default();
        set_text(
            self.c.detected,
            &format!(
                "Detectado: {}",
                if detected.is_empty() {
                    "—".to_string()
                } else {
                    format!("EPSON {detected}")
                }
            ),
        );
        let serial = self.selected_device().and_then(|d| d.serial());
        set_text(
            self.c.serial,
            &format!(
                "Nº de série: {}",
                serial.as_deref().unwrap_or("não informado")
            ),
        );
        set_text(
            self.c.strength_info,
            &strength_info(self.selected_strength(), self.selected_group()),
        );
        let busy = self.state.busy;
        let key = self.current_read_key();
        enable(self.c.read, self.state.can_read());
        enable(self.c.reset, self.state.can_reset(key.as_deref()));
        enable(self.c.save, !busy && self.last_cells.is_some());
        enable(self.c.restore, self.state.can_restore());
        enable(
            self.c.dump,
            !busy
                && self.state.has_device
                && self
                    .state
                    .spec()
                    .map(|(s, _)| s.can_read())
                    .unwrap_or(false),
        );
        enable(self.c.ink, !busy);
        enable(self.c.folder, !busy);
        enable(self.c.nozzle, self.state.can_head());
        enable(self.c.clean, self.state.can_head());
        enable(self.c.auto, self.state.can_head());
        enable(self.c.stop, busy && self.cancellable);
        enable(self.c.search, !busy);
        enable(self.c.rb_usb, !busy);
        enable(self.c.rb_net, !busy);
        enable(self.c.device, !busy);
        enable(self.c.model, !busy);
        enable(self.c.update, !busy);
        let net = checked(self.c.rb_net);
        enable(self.c.ip, !busy && net);
        enable(self.c.use_ip, !busy && net);
        enable(self.c.strength, !busy);
        enable(self.c.group, !busy);
        enable(self.c.count, !busy);
        enable(self.c.min, !busy);
        enable(self.c.max, !busy);
        enable(self.c.nozzle_after, !busy);
        enable(self.c.os_open, !busy);
        enable(self.c.notify_toggle, !busy);
        enable(self.c.notify_save, !busy);
        enable(self.c.notify_test, !busy);
        enable(self.c.notify_token, !busy);
        enable(self.c.notify_chat_id, !busy);
        enable(self.c.notify_message, !busy);
        for hwnd in [
            self.c.os_customer,
            self.c.os_phone,
            self.c.os_kind,
            self.c.os_code,
            self.c.os_serial,
            self.c.os_description,
            self.c.os_defect,
            self.c.os_service,
            self.c.os_value,
            self.c.os_paid,
            self.c.os_due_date,
            self.c.os_status,
            self.c.os_notes,
            self.c.os_save,
            self.c.os_register,
            self.c.os_clear,
            self.c.os_search_text,
            self.c.os_search,
            self.c.os_history,
            self.c.os_list,
            self.c.os_finance_number,
            self.c.os_finance_paid,
            self.c.os_finance_due,
            self.c.os_finance_update,
            self.c.os_export_finance,
        ] {
            enable(hwnd, !busy);
        }
        if !busy {
            unsafe { SendMessageW(self.c.progress, PBM_SETPOS, 0, 0) };
            set_text(self.c.status, "Pronto.");
        }
    }

    fn clear_counters(&mut self) {
        self.last_cells = None;
        self.state.invalidate_read();
        unsafe { SendMessageW(self.c.counters, LVM_DELETEALLITEMS, 0, 0) };
    }

    fn show_cells(&mut self, cells: &[CounterCell]) {
        unsafe { SendMessageW(self.c.counters, LVM_DELETEALLITEMS, 0, 0) };
        for (i, cell) in cells.iter().enumerate() {
            let values = [
                translate_desc(&cell.desc),
                cell.current
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "não lido".to_string()),
                cell.reset_value.to_string(),
                counter_situation(cell).to_string(),
                format!("0x{:04X}", cell.addr),
            ];
            let mut text = wide(&values[0]);
            let item = LvItemW {
                mask: 1, // LVIF_TEXT
                item: i as i32,
                sub_item: 0,
                state: 0,
                state_mask: 0,
                text: text.as_mut_ptr(),
                text_max: 0,
                image: 0,
                lparam: 0,
                indent: 0,
                group_id: 0,
                columns: 0,
                columns_ptr: std::ptr::null_mut(),
                col_fmt: std::ptr::null_mut(),
                group: 0,
            };
            unsafe {
                SendMessageW(
                    self.c.counters,
                    LVM_INSERTITEMW,
                    0,
                    &item as *const _ as Lparam,
                );
            }
            for (sub, value) in values.iter().enumerate().skip(1) {
                let mut text = wide(value);
                let item = LvItemW {
                    mask: 1,
                    item: i as i32,
                    sub_item: sub as i32,
                    state: 0,
                    state_mask: 0,
                    text: text.as_mut_ptr(),
                    text_max: 0,
                    image: 0,
                    lparam: 0,
                    indent: 0,
                    group_id: 0,
                    columns: 0,
                    columns_ptr: std::ptr::null_mut(),
                    col_fmt: std::ptr::null_mut(),
                    group: 0,
                };
                unsafe {
                    SendMessageW(
                        self.c.counters,
                        LVM_SETITEMTEXTW,
                        i,
                        &item as *const _ as Lparam,
                    );
                }
            }
        }
    }

    fn begin_busy(&mut self, what: &str, cancellable: bool) {
        self.state.busy = true;
        self.state.busy_what = what.to_string();
        self.cancellable = cancellable;
        self.cancel.store(false, Ordering::Relaxed);
        set_text(self.c.status, &format!("{what}..."));
        self.refresh();
    }

    fn end_busy(&mut self) {
        self.state.busy = false;
        self.cancellable = false;
        self.refresh();
        if self.close_after_done {
            unsafe { DestroyWindow(self.hwnd) };
        }
    }

    fn spawn<F>(&mut self, what: &str, cancellable: bool, work: F)
    where
        F: FnOnce(mpsc::Sender<Event>, Arc<AtomicBool>) + Send + 'static,
    {
        self.begin_busy(what, cancellable);
        let tx = self.tx.clone();
        let cancel = self.cancel.clone();
        std::thread::spawn(move || {
            // Panic de trabalhador nunca deixa a tela presa em "ocupado":
            // vira evento de falha, que encerra o estado ocupado.
            let panic_tx = tx.clone();
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(tx, cancel))).is_err()
            {
                let _ = panic_tx.send(Event::Failed(
                    "Falha interna inesperada. O programa continua aberto; tente de novo e confira o Registro."
                        .to_string(),
                ));
            }
        });
    }

    fn on_device_changed(&mut self) {
        self.clear_counters();
        if let Some(dev) = self.selected_device() {
            let model = dev.model_name();
            if !model.is_empty() {
                set_text(self.c.model, &model);
            }
            // Fluxo guiado sem bloquear: preenche a OS e oferece o cadastro;
            // se o serial já é conhecido, mostra cliente e histórico.
            self.fill_os_from_selected_device();
        }
        self.refresh();
    }

    fn os_today_text(&self) -> String {
        let p = now_parts();
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            p.year, p.month, p.day, p.hour, p.minute, p.second
        )
    }

    fn selected_os_kind(&self) -> DeviceKind {
        match combo_sel(self.c.os_kind) {
            1 => DeviceKind::Computador,
            2 => DeviceKind::Outro,
            _ => DeviceKind::Impressora,
        }
    }

    fn selected_os_status(&self) -> OrderStatus {
        match combo_sel(self.c.os_status) {
            1 => OrderStatus::Concluida,
            2 => OrderStatus::Entregue,
            _ => OrderStatus::Aberta,
        }
    }

    fn refresh_os_panel(&mut self) {
        let p = now_parts();
        set_text(
            self.c.os_date,
            &format!("Data automática: {:02}/{:02}/{:04}", p.day, p.month, p.year),
        );
        let name = get_text(self.c.os_customer);
        let phone = get_text(self.c.os_phone);
        let code = get_text(self.c.os_code);
        let serial = get_text(self.c.os_serial);
        let stats = os_store::load(&data_folder())
            .map(|db| os_store::return_stats(&db, &name, &phone, &code, &serial))
            .unwrap_or(os_store::ReturnStats {
                customer_orders: 0,
                device_orders: 0,
            });
        let customer_text = if name.trim().is_empty() {
            "Cliente: —".to_string()
        } else {
            format!(
                "Cliente {}: {} OS anterior(es) — já voltou {} vez(es)",
                name.trim(),
                stats.customer_orders,
                stats.customer_orders
            )
        };
        set_text(
            self.c.os_stats,
            &format!(
                "{customer_text}\r\nEste dispositivo: {} OS anterior(es) — retorno {} vez(es)",
                stats.device_orders, stats.device_orders
            ),
        );
    }

    fn fill_os_from_selected_device(&mut self) {
        let Some(dev) = self.selected_device() else {
            return;
        };
        let serial = dev.serial().unwrap_or_default();
        let model = dev.model_name();
        combo_set_sel(self.c.os_kind, 0);
        if !serial.is_empty() {
            set_text(self.c.os_serial, &serial);
        }
        if !model.is_empty() {
            set_text(self.c.os_description, &format!("Epson {model}"));
        }
        let db = os_store::load(&data_folder()).unwrap_or_default();
        if let Some(device) = os_store::device_by_serial(&db, &serial).cloned() {
            set_text(self.c.os_customer, &device.customer.name);
            set_text(self.c.os_phone, &device.customer.phone);
            set_text(self.c.os_code, &device.code);
            if !device.description.is_empty() {
                set_text(self.c.os_description, &device.description);
            }
            set_text(self.c.os_open, "Ver cliente/OS");
            let history = os_store::history_by_serial(&db.orders, &serial);
            set_text(
                self.c.os_results,
                &format!(
                    "Cliente conhecido: {}\r\n\r\n{}",
                    device.customer.name,
                    os_store::format_orders(&history)
                ),
            );
            self.log("Serial já conhecido no cadastro local de OS.");
        } else {
            set_text(self.c.os_open, "Cadastrar cliente/OS");
            if !serial.is_empty() {
                set_text(
                    self.c.os_results,
                    "Impressora ainda não cadastrada. Confira o nome do cliente na aba OS e salve a ordem de serviço antes do procedimento, se quiser.",
                );
            }
        }
        self.refresh_os_panel();
    }

    fn os_list_all(&mut self) {
        match os_store::load(&data_folder()) {
            Ok(db) => {
                let orders = os_store::search_orders(&db.orders, "");
                set_text(self.c.os_results, &os_store::format_orders(&orders));
            }
            Err(e) => set_text(
                self.c.os_results,
                &format!("Erro ao ler o banco local: {e}"),
            ),
        }
        self.refresh_os_panel();
    }

    fn os_search(&mut self) {
        let query = get_text(self.c.os_search_text);
        match os_store::load(&data_folder()) {
            Ok(db) => {
                let orders = os_store::search_orders(&db.orders, &query);
                set_text(self.c.os_results, &os_store::format_orders(&orders));
            }
            Err(e) => {
                msgbox(self.hwnd, &e.to_string(), "OS", MB_OK | MB_ICONERROR);
            }
        }
        self.refresh_os_panel();
    }

    fn os_history(&mut self) {
        let code = get_text(self.c.os_code);
        let serial = get_text(self.c.os_serial);
        match os_store::load(&data_folder()) {
            Ok(db) => {
                let orders = if code.trim().is_empty() {
                    os_store::history_by_serial(&db.orders, &serial)
                } else {
                    os_store::history_by_device_code(&db.orders, &code)
                };
                set_text(self.c.os_results, &os_store::format_orders(&orders));
            }
            Err(e) => {
                msgbox(self.hwnd, &e.to_string(), "OS", MB_OK | MB_ICONERROR);
            }
        }
        self.refresh_os_panel();
    }

    fn os_customer_from_form(&self) -> Customer {
        Customer {
            name: get_text(self.c.os_customer),
            phone: get_text(self.c.os_phone),
        }
    }

    fn os_register(&mut self) {
        let result = os_store::register_customer_device(
            &data_folder(),
            NewDevice {
                customer: self.os_customer_from_form(),
                kind: self.selected_os_kind(),
                serial: get_text(self.c.os_serial),
                description: get_text(self.c.os_description),
                code: get_text(self.c.os_code),
            },
        );
        match result {
            Ok(device) => {
                set_text(self.c.os_code, &device.code);
                self.log("Cliente/dispositivo cadastrado no banco local de OS.");
                msgbox(
                    self.hwnd,
                    &format!(
                        "Cliente cadastrado: {}\nDispositivo: {} — {}\nCódigo/serial: {}",
                        device.customer.name,
                        device.kind.as_str(),
                        device.description,
                        device.code
                    ),
                    "Cadastro de cliente/OS",
                    MB_OK | MB_ICONINFORMATION,
                );
                self.os_history();
            }
            Err(e) => {
                msgbox(
                    self.hwnd,
                    &e,
                    "Cadastro de cliente/OS",
                    MB_OK | MB_ICONWARNING,
                );
            }
        }
        self.refresh_os_panel();
    }

    fn os_save(&mut self) {
        let value = match os_store::parse_money_cents(&get_text(self.c.os_value)) {
            Ok(value) => value,
            Err(e) => {
                msgbox(self.hwnd, &e, "OS", MB_OK | MB_ICONWARNING);
                return;
            }
        };
        let paid = match os_store::parse_money_cents(&get_text(self.c.os_paid)) {
            Ok(paid) => paid,
            Err(e) => {
                msgbox(self.hwnd, &e, "OS", MB_OK | MB_ICONWARNING);
                return;
            }
        };
        let serial = get_text(self.c.os_serial);
        let description = get_text(self.c.os_description);
        let result = os_store::append_order(
            &data_folder(),
            NewServiceOrder {
                created_at: self.os_today_text(),
                customer: self.os_customer_from_form(),
                printer: Printer {
                    serial: serial.clone(),
                    model: description.clone(),
                },
                device_kind: self.selected_os_kind(),
                device_code: get_text(self.c.os_code),
                device_description: description,
                reported_defect: get_text(self.c.os_defect),
                service_done: get_text(self.c.os_service),
                value_cents: value,
                paid_cents: paid,
                due_date: get_text(self.c.os_due_date),
                status: self.selected_os_status(),
                notes: get_text(self.c.os_notes),
            },
        );
        match result {
            Ok(order) => {
                set_text(self.c.os_code, &order.device.code);
                self.log(&format!("OS nº {} salva no banco local.", order.number));
                msgbox(
                    self.hwnd,
                    &format!(
                        "OS nº {} salva para {}.\nDispositivo: {} ({})",
                        order.number,
                        order.customer.name,
                        order.device.description,
                        order.device.code
                    ),
                    "Ordem de serviço",
                    MB_OK | MB_ICONINFORMATION,
                );
                set_text(self.c.os_defect, "");
                set_text(self.c.os_service, "");
                set_text(self.c.os_value, "");
                set_text(self.c.os_paid, "");
                set_text(self.c.os_due_date, "");
                set_text(self.c.os_notes, "");
                self.supabase_auto_sync();
                self.os_history();
            }
            Err(e) => {
                msgbox(self.hwnd, &e, "OS", MB_OK | MB_ICONWARNING);
            }
        }
        self.refresh_os_panel();
    }

    fn os_update_finance(&mut self) {
        let number: u64 = match get_text(self.c.os_finance_number).trim().parse() {
            Ok(number) if number > 0 => number,
            _ => {
                msgbox(
                    self.hwnd,
                    "Informe o número da OS que você quer atualizar.",
                    "Finanças",
                    MB_OK | MB_ICONWARNING,
                );
                return;
            }
        };
        let paid = match os_store::parse_money_cents(&get_text(self.c.os_finance_paid)) {
            Ok(paid) => paid,
            Err(e) => {
                msgbox(self.hwnd, &e, "Finanças", MB_OK | MB_ICONWARNING);
                return;
            }
        };
        match os_store::update_order_finance(
            &data_folder(),
            number,
            paid,
            &get_text(self.c.os_finance_due),
            &self.os_today_text(),
        ) {
            Ok(order) => {
                self.log(&format!(
                    "Cobrança da OS nº {} atualizada; finanças exportadas.",
                    order.number
                ));
                msgbox(
                    self.hwnd,
                    &format!(
                        "OS nº {} atualizada.\nPago: {} — saldo: {}{}",
                        order.number,
                        os_store::format_money(order.paid_cents),
                        os_store::format_money(order.balance_cents()),
                        if order.due_date.is_empty() {
                            String::new()
                        } else {
                            format!("\nCobrar em {}", order.due_date)
                        }
                    ),
                    "Finanças",
                    MB_OK | MB_ICONINFORMATION,
                );
                self.supabase_auto_sync();
                set_text(self.c.os_search_text, &order.number.to_string());
                self.os_search();
            }
            Err(e) => {
                msgbox(self.hwnd, &e, "Finanças", MB_OK | MB_ICONWARNING);
            }
        }
        self.refresh_os_panel();
    }

    /// Sincronização automática com o Supabase em segundo plano, se já
    /// houver login salvo (feito na interface moderna). Sem login, não faz
    /// nada; erro só vai para o registro e a próxima tentativa reenvia tudo.
    fn supabase_auto_sync(&mut self) {
        if crate::supabase::session_info(&data_folder()).is_none() {
            return;
        }
        let tx = self.tx.clone();
        let synced_at = self.os_today_text();
        std::thread::spawn(move || {
            let result = std::panic::catch_unwind(|| {
                crate::supabase::sync_if_configured(&data_folder(), &synced_at)
            });
            let message = match result {
                Ok(Ok(Some(report))) => Some(format!(
                    "Supabase sincronizado: {} OS de {}.",
                    report.orders, report.email
                )),
                Ok(Ok(None)) => None,
                Ok(Err(e)) => Some(format!("Sincronização com o Supabase pendente: {e}")),
                Err(_) => Some(
                    "Sincronização com o Supabase pendente: falha interna; tenta de novo depois."
                        .to_string(),
                ),
            };
            if let Some(message) = message {
                let _ = tx.send(Event::Log(message));
            }
        });
    }

    fn os_export_finance(&mut self) {
        let p = now_parts();
        let today = format!("{:04}-{:02}-{:02}", p.year, p.month, p.day);
        match os_store::export_finance(&data_folder(), &self.os_today_text(), &today) {
            Ok(path) => {
                self.log("Finanças exportadas para o arquivo privado local.");
                msgbox(
                    self.hwnd,
                    &format!(
                        "Arquivo gerado:\n{}\n\nEnvie esse arquivo para o Muzi pelo WhatsApp ou pelo Muse para atualizar o espaço de finanças no celular. Ele tem dados de clientes: não publique no GitHub.",
                        path.display()
                    ),
                    "Exportar finanças",
                    MB_OK | MB_ICONINFORMATION,
                );
            }
            Err(e) => {
                msgbox(
                    self.hwnd,
                    &format!("Não consegui exportar as finanças: {e}"),
                    "Exportar finanças",
                    MB_OK | MB_ICONERROR,
                );
            }
        }
    }

    fn os_clear(&mut self) {
        for hwnd in [
            self.c.os_customer,
            self.c.os_phone,
            self.c.os_code,
            self.c.os_serial,
            self.c.os_description,
            self.c.os_defect,
            self.c.os_service,
            self.c.os_value,
            self.c.os_paid,
            self.c.os_due_date,
            self.c.os_notes,
            self.c.os_search_text,
            self.c.os_finance_number,
            self.c.os_finance_paid,
            self.c.os_finance_due,
        ] {
            set_text(hwnd, "");
        }
        combo_set_sel(self.c.os_kind, 0);
        combo_set_sel(self.c.os_status, 0);
        set_text(self.c.os_open, "Cadastrar cliente/OS");
        self.os_list_all();
    }

    fn search(&mut self) {
        let usb = checked(self.c.rb_usb);
        self.devices.clear();
        unsafe { SendMessageW(self.c.device, CB_RESETCONTENT, 0, 0) };
        self.clear_counters();
        self.log(if usb {
            "Procurando impressoras USB..."
        } else {
            "Procurando impressoras na rede (instaladas no Windows + SNMP)..."
        });
        self.spawn("Procurando impressoras", false, move |tx, _cancel| {
            let log_tx = tx.clone();
            let log = move |m: String| {
                let _ = log_tx.send(Event::Log(m));
            };
            let (list, empty_msg) = search_devices(usb, &log);
            let _ = tx.send(Event::Devices {
                list,
                append: false,
                empty_msg,
            });
        });
    }

    fn use_ip(&mut self) {
        let ip = match parse_ip(&get_text(self.c.ip)) {
            Ok(ip) => ip,
            Err(e) => {
                msgbox(self.hwnd, &e, "IP", MB_OK | MB_ICONINFORMATION);
                return;
            }
        };
        self.log(&format!("Conectando em {ip}..."));
        self.spawn("Conectando", false, move |tx, _cancel| {
            let log_tx = tx.clone();
            let log = move |m: String| {
                let _ = log_tx.send(Event::Log(m));
            };
            let list = probe_ip(ip, &log).into_iter().collect();
            let _ = tx.send(Event::Devices {
                list,
                append: true,
                empty_msg: format!(
                    "{ip} não respondeu ao SNMP (verifique o IP e se o SNMP está ativado na impressora)."
                ),
            });
        });
    }

    fn counter_op(&mut self, kind: &str) {
        let Some(mut dev) = self.selected_device() else {
            return;
        };
        let Some((spec, name)) = self.state.spec() else {
            return;
        };
        if kind == "reset" {
            let detected = dev.model_name();
            if !detected.is_empty()
                && modeldb::find(&detected).map(|(s, _)| s as *const _)
                    != Some(spec as *const _)
                && msgbox(
                    self.hwnd,
                    &format!(
                        "A impressora se identificou como \"{detected}\", mas o modelo escolhido é \"{name}\", que usa outros endereços.\n\nGravar com o modelo errado pode alterar outros ajustes da impressora. Continuar mesmo assim?"
                    ),
                    "Modelo diferente",
                    MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
                ) != IDYES
            {
                return;
            }
            if msgbox(
                self.hwnd,
                &format!(
                    "Isto vai zerar os contadores de tinta descartada da impressora EPSON {name}.\n\n• Zerar o contador NÃO esvazia as almofadas. Se elas estiverem cheias, troque-as ou instale um reservatório externo, senão a tinta pode vazar.\n• Um backup dos valores atuais será salvo antes da gravação.\n• Não desligue a impressora nem o cabo durante o processo.\n\nContinuar?"
                ),
                "Confirmar reset",
                MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
            ) != IDYES
            {
                return;
            }
        }
        if kind == "dump"
            && msgbox(
                self.hwnd,
                "Salvar um dump de diagnóstico da EEPROM (somente leitura, nada é gravado na impressora)?\n\nPara descobrir onde ficam os contadores de nível de tinta: salve um dump ANTES de resetar o nível pelo painel, resete, salve outro DEPOIS e compare os arquivos.",
                "Dump da EEPROM",
                MB_OKCANCEL | MB_ICONQUESTION,
            ) != IDOK
        {
            return;
        }
        let key = read_key(&dev, &name);
        let title = match kind {
            "read" => "Lendo contadores",
            "reset" => "Zerando contadores",
            _ => "Lendo EEPROM",
        };
        self.log(&format!("--- {title} ({name}) ---"));
        let kind = kind.to_string();
        self.spawn(title, false, move |tx, _cancel| {
            let log_tx = tx.clone();
            let log = move |m: String| {
                let _ = log_tx.send(Event::Log(m));
            };
            let mut io = TargetIo::new(dev.clone(), Some(tx.clone()));
            let result = match io.ctrl(&log) {
                Ok(channel) => match kind.as_str() {
                    "read" => service::read_counters(&mut dev, spec, channel, &log),
                    "reset" => service::reset_counters(
                        &dev,
                        spec,
                        &name,
                        channel,
                        &data_folder(),
                        &timestamp(),
                        &log,
                    ),
                    _ => service::dump_eeprom(
                        &dev,
                        spec,
                        &name,
                        channel,
                        &data_folder(),
                        &timestamp(),
                        &log,
                    ),
                },
                Err(e) => OperationResult {
                    ok: false,
                    message: e,
                    cells: Vec::new(),
                    backup_file: None,
                },
            };
            let _ = tx.send(Event::Counters {
                dev,
                mark_read: kind == "read" && result.ok,
                result,
                key,
                title: title.to_string(),
            });
        });
    }

    fn restore(&mut self) {
        let Some(dev) = self.selected_device() else {
            return;
        };
        let Some((spec, name)) = self.state.spec() else {
            return;
        };
        let Some(path) = open_file_dialog(self.hwnd) else {
            return;
        };
        let head = std::fs::read_to_string(&path)
            .map(|text| text.lines().take(4).collect::<Vec<_>>().join("\n"))
            .unwrap_or_default();
        if msgbox(
            self.hwnd,
            &format!("Gravar na impressora ({name}) os valores deste backup?\n\n{head}"),
            "Restaurar backup",
            MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2,
        ) != IDYES
        {
            return;
        }
        self.log("--- Restaurando backup ---");
        self.spawn("Restaurando backup", false, move |tx, _cancel| {
            let log_tx = tx.clone();
            let log = move |m: String| {
                let _ = log_tx.send(Event::Log(m));
            };
            let result = (|| -> Result<OperationResult, String> {
                let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
                let values = service::load_backup_text(&text);
                let mut io = TargetIo::new(dev, Some(tx.clone()));
                let channel = io.ctrl(&log)?;
                Ok(service::restore_backup(spec, &values, channel, &log))
            })();
            match result {
                Ok(r) => {
                    let _ = tx.send(Event::Message {
                        title: "Restaurar".to_string(),
                        text: r.message,
                        ok: r.ok,
                        show_dialog: true,
                    });
                }
                Err(e) => {
                    let _ = tx.send(Event::Failed(e));
                }
            }
        });
    }
}

impl App {
    fn confirm_power(&self, title: &str, intro: &str) -> bool {
        msgbox(
            self.hwnd,
            &power_checklist_text(intro),
            title,
            MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
        ) == IDYES
    }

    fn nozzle(&mut self) {
        let Some(dev) = self.selected_device() else {
            return;
        };
        if msgbox(
            self.hwnd,
            "Coloque uma folha A4 na impressora.\n\nImprimir o teste de bicos agora?",
            "Teste de bicos",
            MB_OKCANCEL | MB_ICONINFORMATION,
        ) != IDOK
        {
            return;
        }
        self.log("--- Teste de bicos ---");
        self.spawn("Teste de bicos", true, move |tx, cancel| {
            run_head_worker(tx, cancel, dev, None);
        });
    }

    fn clean(&mut self, automatic: bool) {
        let Some(dev) = self.selected_device() else {
            return;
        };
        let strength = self.selected_strength();
        let group = self.selected_group();
        let plan = if automatic {
            let parsed = (|| -> Result<CleaningPlan, String> {
                Ok(CleaningPlan {
                    strength,
                    group,
                    count: parse_u32_field(&get_text(self.c.count), "Quantidade")?,
                    min_interval_secs: parse_u32_field(&get_text(self.c.min), "Intervalo mínimo")?,
                    max_interval_secs: parse_u32_field(&get_text(self.c.max), "Intervalo máximo")?,
                    nozzle_after: checked(self.c.nozzle_after),
                })
            })();
            match parsed {
                Ok(plan) => plan,
                Err(e) => {
                    msgbox(
                        self.hwnd,
                        &e,
                        "Limpezas automáticas",
                        MB_OK | MB_ICONWARNING,
                    );
                    return;
                }
            }
        } else {
            CleaningPlan {
                strength,
                group,
                count: 1,
                min_interval_secs: 0,
                max_interval_secs: 0,
                nozzle_after: false,
            }
        };
        if let Err(e) = validate_cleaning_plan(&plan) {
            msgbox(
                self.hwnd,
                &e,
                if automatic {
                    "Limpezas automáticas"
                } else {
                    "Limpeza da cabeça"
                },
                MB_OK | MB_ICONWARNING,
            );
            return;
        }
        let title = if automatic {
            "Limpezas automáticas"
        } else {
            "Limpeza da cabeça"
        };
        let intro = format!(
            "Fazer {} limpeza(s) da cabeça, força {}, {}{}. Leva alguns minutos e não desligue a impressora enquanto ela estiver trabalhando.{}",
            plan.count,
            strength.name_pt(),
            group.name_pt(),
            if plan.nozzle_after {
                ", e imprimir o teste de bicos no final (deixe uma folha A4 na impressora)"
            } else {
                ""
            },
            if strength == CleaningStrength::Fraca {
                ""
            } else {
                "\n\nAtenção: power cleaning gasta bastante tinta, pode esvaziar um tanque e transbordar a almofada de descarte."
            }
        );
        let confirmed = if plan.needs_power_checklist() {
            self.confirm_power(title, &intro)
        } else {
            msgbox(
                self.hwnd,
                &format!("{intro}\n\nVocê pode parar a qualquer momento."),
                title,
                MB_OKCANCEL | MB_ICONQUESTION,
            ) == IDOK
        };
        if !confirmed {
            return;
        }
        self.log(&format!(
            "--- {title}: {} vez(es), força {}, {} ---",
            plan.count,
            strength.name_pt(),
            group.name_pt()
        ));
        self.spawn(title, true, move |tx, cancel| {
            run_head_worker(tx, cancel, dev, Some(plan));
        });
    }

    fn elapsed_secs(&self) -> u64 {
        self.opened_at.elapsed().as_secs()
    }

    /// Botão manual "Buscar atualização" (pede confirmação se houver nova).
    fn check_update(&mut self) {
        if !self.update_schedule.begin_check(self.elapsed_secs()) {
            self.log("Já há uma verificação de atualização em andamento.");
            return;
        }
        self.log("Procurando atualização no GitHub...");
        self.spawn("Procurando atualização", false, move |tx, _cancel| {
            let _ = tx.send(Event::UpdateChecked {
                result: check_latest_now(),
                automatic: false,
            });
        });
    }

    /// Verificação automática ao abrir e a cada 15 minutos, em thread
    /// separada e sem marcar ocupado; erro/sem novidade: só registro.
    fn maybe_auto_check(&mut self) {
        let now = self.elapsed_secs();
        if !self.update_schedule.should_check(now) || !self.update_schedule.begin_check(now) {
            return;
        }
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let result = std::panic::catch_unwind(check_latest_now)
                .unwrap_or_else(|_| Err("falha interna ao verificar atualização".to_string()));
            let _ = tx.send(Event::UpdateChecked {
                result,
                automatic: true,
            });
        });
    }

    /// Instala a versão encontrada durante uma operação ao ficar ocioso.
    fn maybe_install_pending(&mut self) {
        if self.state.busy {
            return;
        }
        if let Some(release) = self.pending_auto_update.take() {
            self.install_update(release, true);
        }
    }

    fn install_update(&mut self, release: Release, automatic: bool) {
        self.log(&format!(
            "{} atualização {}...",
            if automatic {
                "Instalando automaticamente a"
            } else {
                "Baixando"
            },
            release.tag
        ));
        self.spawn("Instalando atualização", false, move |tx, _cancel| {
            let _ = tx.send(Event::UpdateInstalled {
                result: install_release_now(&release),
                automatic,
            });
        });
    }

    fn os_draft(&self) -> os_store::OsDraft {
        os_store::OsDraft {
            customer: get_text(self.c.os_customer),
            phone: get_text(self.c.os_phone),
            kind: self.selected_os_kind(),
            code: get_text(self.c.os_code),
            serial: get_text(self.c.os_serial),
            description: get_text(self.c.os_description),
            defect: get_text(self.c.os_defect),
            service: get_text(self.c.os_service),
            value: get_text(self.c.os_value),
            paid: get_text(self.c.os_paid),
            due_date: get_text(self.c.os_due_date),
            status: self.selected_os_status(),
            notes: get_text(self.c.os_notes),
            search: get_text(self.c.os_search_text),
        }
    }

    /// Reinicia sozinho, sem confirmação, já na versão instalada. Nunca no
    /// meio de operação nem durante diálogo modal: aguarda ficar ocioso.
    /// Formulário de OS não salvo é preservado e restaurado ao reabrir.
    fn maybe_restart_after_update(&mut self) {
        if self.update_restart_blocked {
            return;
        }
        let Some(tag) = self.installed_update.clone() else {
            return;
        };
        let draft = self.os_draft();
        let unsaved = !draft.is_empty();
        let mut preserved = !unsaved;
        if unsaved && !self.state.busy {
            match os_store::save_draft(&data_folder(), &draft) {
                Ok(()) => preserved = true,
                Err(e) => {
                    self.update_restart_blocked = true;
                    self.log(&format!(
                        "Atualização {tag} instalada; reinício adiado porque não consegui preservar o formulário de OS: {e}"
                    ));
                }
            }
        }
        // Diálogo modal bloqueia o timer, então aqui não há diálogo aberto.
        match update::decide_restart(self.state.busy, false, unsaved, preserved) {
            RestartDecision::RestartNow => {
                self.log(&format!(
                    "Atualizado para {tag}. Reiniciando automaticamente..."
                ));
                self.installed_update = None;
                // O processo novo aguarda este sair (pid + mutex, ver
                // `startup`); a versão nova tenta a interface moderna de
                // novo e, se falhar, a proteção volta para esta Win32.
                match std::env::current_exe().and_then(|exe| {
                    std::process::Command::new(exe)
                        .args(crate::startup::restart_args(std::process::id()))
                        .spawn()
                }) {
                    Ok(_) => unsafe {
                        DestroyWindow(self.hwnd);
                    },
                    Err(e) => {
                        self.log(&format!("ERRO ao reiniciar automaticamente: {e}"));
                        self.update_restart_blocked = true;
                        self.installed_update = Some(tag);
                    }
                }
            }
            RestartDecision::WaitUntilIdle | RestartDecision::WaitForUnsavedForm => {}
        }
    }

    fn handle_event(&mut self, event: Event) {
        match event {
            Event::Log(msg) => self.log(&msg),
            Event::Progress(text) => {
                set_text(self.c.headline, &text);
                set_text(self.c.status, &text);
                set_text(self.c.auto_status, &text);
            }
            Event::AskSecondPower(reply) => {
                let confirmed = self.confirm_power(
                    "Segunda power cleaning",
                    "A primeira power cleaning terminou. Antes da segunda, confira visualmente os tanques, a almofada/reservatório e se não apareceu vazamento.",
                );
                let _ = reply.send(confirmed);
            }
            Event::Devices {
                list,
                append,
                empty_msg,
            } => {
                if list.is_empty() {
                    self.log(&empty_msg);
                    msgbox(
                        self.hwnd,
                        &empty_msg,
                        "Impressoras",
                        MB_OK | MB_ICONINFORMATION,
                    );
                } else {
                    if !append {
                        self.devices.clear();
                        unsafe { SendMessageW(self.c.device, CB_RESETCONTENT, 0, 0) };
                    }
                    for dev in list {
                        combo_add(self.c.device, &dev.to_string());
                        self.devices.push(dev);
                    }
                    combo_set_sel(self.c.device, (self.devices.len() - 1) as i32);
                    self.log(&format!(
                        "{} impressora(s) encontrada(s).",
                        self.devices.len()
                    ));
                    self.on_device_changed();
                }
                self.end_busy();
            }
            Event::Counters {
                dev,
                result,
                key,
                title,
                mark_read,
            } => {
                // Atualiza identificação/serial aprendidos na operação.
                if let Some(slot) = self
                    .devices
                    .iter_mut()
                    .find(|d| d.kind == dev.kind && d.ip == dev.ip && d.usb_path == dev.usb_path)
                {
                    if dev.id1284.is_some() {
                        slot.id1284 = dev.id1284.clone();
                    }
                    if dev.serial().is_some() {
                        slot.serial = dev.serial();
                    }
                }
                if title != "Lendo EEPROM" {
                    self.show_cells(&result.cells);
                }
                self.log(&result.message);
                if let Some(file) = &result.backup_file {
                    self.log(&format!("Arquivo: {}", file.display()));
                }
                if mark_read {
                    self.last_cells = Some(result.cells.clone());
                    self.state.counters_read = true;
                    self.state.last_read_key = Some(key);
                } else if title == "Zerando contadores" {
                    if result.ok {
                        self.last_cells = Some(result.cells.clone());
                        self.state.counters_read = true;
                        self.state.last_read_key = Some(key);
                    } else {
                        self.state.invalidate_read();
                    }
                }
                let text = match &result.backup_file {
                    Some(file) => format!("{}\n\nBackup: {}", result.message, file.display()),
                    None => result.message.clone(),
                };
                msgbox(
                    self.hwnd,
                    &text,
                    &title,
                    MB_OK
                        | if result.ok {
                            MB_ICONINFORMATION
                        } else {
                            MB_ICONWARNING
                        },
                );
                self.end_busy();
            }
            Event::Message {
                title,
                text,
                ok,
                show_dialog,
            } => {
                self.log(&text);
                set_text(self.c.auto_status, &text);
                if title == "Restaurar" {
                    self.clear_counters();
                }
                if show_dialog {
                    msgbox(
                        self.hwnd,
                        &text,
                        &title,
                        MB_OK
                            | if ok {
                                MB_ICONINFORMATION
                            } else {
                                MB_ICONWARNING
                            },
                    );
                }
                self.end_busy();
            }
            Event::UpdateChecked { result, automatic } => {
                self.update_schedule
                    .finish_check_result(self.elapsed_secs(), result.is_ok());
                if automatic {
                    match update::decide_auto_update(
                        &result,
                        !self.state.busy,
                        self.update_schedule.installed_tag(),
                    ) {
                        AutoUpdateDecision::Install(release) => {
                            self.log(&format!(
                                "Nova versão disponível: {}. Instalando automaticamente...",
                                release.tag
                            ));
                            self.install_update(release, true);
                        }
                        AutoUpdateDecision::WaitUntilIdle(release) => {
                            self.log(&format!(
                                "Nova versão disponível: {}. Será instalada automaticamente ao terminar a operação atual.",
                                release.tag
                            ));
                            self.pending_auto_update = Some(release);
                        }
                        AutoUpdateDecision::Silent => match &result {
                            Ok(None) => self
                                .log("Verificação automática: já está na versão mais recente."),
                            Ok(Some(release)) => self.log(&format!(
                                "Verificação automática: {} já instalada, aguardando reiniciar.",
                                release.tag
                            )),
                            Err(e) => self.log(&format!(
                                "Verificação automática de atualização falhou (tenta de novo sozinho mais tarde): {e}"
                            )),
                        },
                    }
                } else {
                    match result {
                        Ok(None) => {
                            self.log("Você já está na versão mais recente.");
                            msgbox(
                                self.hwnd,
                                &format!(
                                    "Você já está na versão mais recente ({}).",
                                    update::CURRENT_VERSION
                                ),
                                "Atualização",
                                MB_OK | MB_ICONINFORMATION,
                            );
                            self.end_busy();
                        }
                        Ok(Some(release)) => {
                            self.log(&format!("Nova versão disponível: {}.", release.tag));
                            let install = msgbox(
                                self.hwnd,
                                &format!(
                                    "Nova versão disponível: {} (atual: {}).\n\nBaixar e instalar agora? O programa confere a integridade do arquivo antes de trocar o executável.",
                                    release.tag,
                                    update::CURRENT_VERSION
                                ),
                                "Atualização",
                                MB_YESNO | MB_ICONQUESTION,
                            ) == IDYES;
                            self.end_busy();
                            if install {
                                self.install_update(release, false);
                            }
                        }
                        Err(e) => {
                            self.log(&format!("ERRO: {e}"));
                            msgbox(self.hwnd, &e, "Atualização", MB_OK | MB_ICONERROR);
                            self.end_busy();
                        }
                    }
                }
            }
            Event::UpdateInstalled { result, automatic } => match result {
                Ok(tag) => {
                    self.log(&format!("Atualizado para {tag}."));
                    self.update_schedule.mark_installed(&tag);
                    self.end_busy();
                    // Reinicia sozinho, sem confirmação, ao ficar ocioso.
                    let _ = automatic;
                    self.update_restart_blocked = false;
                    self.installed_update = Some(tag);
                }
                Err(e) => {
                    if automatic {
                        self.log(&format!(
                                "Atualização automática não instalada (tenta de novo sozinho mais tarde): {e}"
                            ));
                    } else {
                        self.log(&format!("ERRO: {e}"));
                        msgbox(self.hwnd, &e, "Atualização", MB_OK | MB_ICONERROR);
                    }
                    self.end_busy();
                }
            },
            Event::Failed(e) => {
                self.log(&format!("ERRO: {e}"));
                set_text(self.c.auto_status, "Parado. Veja o registro.");
                msgbox(self.hwnd, &e, "Reprint Reset", MB_OK | MB_ICONERROR);
                self.end_busy();
            }
        }
    }

    fn poll_events(&mut self) {
        if self.polling {
            return;
        }
        self.polling = true;
        // Atualização automática: ao abrir e a cada 15 minutos; versão nova
        // instala sozinha assim que o programa ficar ocioso.
        self.maybe_auto_check();
        self.maybe_install_pending();
        self.maybe_restart_after_update();
        while let Ok(event) = self.rx.try_recv() {
            self.handle_event(event);
            if self.close_after_done && !self.state.busy {
                break;
            }
        }
        self.polling = false;
        if self.state.busy {
            self.progress_tick = (self.progress_tick + 4) % 100;
            unsafe {
                SendMessageW(self.c.progress, PBM_SETPOS, self.progress_tick, 0);
            }
        }
    }

    /// Salva token/chat ID/mensagem dos campos no arquivo privado local.
    /// Nunca registra os valores no log.
    fn save_notify_from_fields(&mut self) -> Result<(), String> {
        crate::notify::save_telegram_config(
            &data_folder(),
            checked(self.c.notify_toggle),
            &get_text(self.c.notify_token),
            &get_text(self.c.notify_chat_id),
            &get_text(self.c.notify_message),
        )
        .map(|_| ())
        .map_err(|e| format!("não consegui salvar a notificação: {e}"))
    }

    fn command(&mut self, id: i32, notify: u32) {
        match id {
            ID_USB | ID_NET => self.refresh(),
            ID_SEARCH => self.search(),
            ID_USE_IP => self.use_ip(),
            ID_DEVICE if notify == CBN_SELCHANGE => self.on_device_changed(),
            ID_MODEL if notify == CBN_SELCHANGE || notify == EN_CHANGE => {
                let model = get_text(self.c.model);
                if model != self.state.model {
                    self.state.model = model;
                    let key = self.current_read_key();
                    if self.state.last_read_key.as_deref() != key.as_deref() {
                        self.state.invalidate_read();
                    }
                }
                self.refresh();
            }
            ID_STRENGTH | ID_GROUP if notify == CBN_SELCHANGE => self.refresh(),
            ID_UPDATE => self.check_update(),
            ID_READ => self.counter_op("read"),
            ID_RESET => self.counter_op("reset"),
            ID_DUMP => self.counter_op("dump"),
            ID_SAVE => {
                if let (Some(dev), Some(cells)) = (self.selected_device(), self.last_cells.clone())
                {
                    let name = self
                        .state
                        .spec()
                        .map(|(_, n)| n)
                        .unwrap_or_else(|| self.state.model.clone());
                    match service::save_backup(
                        &data_folder(),
                        &name,
                        &dev,
                        &cells,
                        "leitura",
                        &timestamp(),
                    ) {
                        Ok(file) => {
                            self.log(&format!("Leitura salva em {}", file.display()));
                            set_text(self.c.status, "Leitura salva.");
                        }
                        Err(e) => {
                            msgbox(
                                self.hwnd,
                                &e.to_string(),
                                "Salvar leitura",
                                MB_OK | MB_ICONERROR,
                            );
                        }
                    };
                }
            }
            ID_RESTORE => self.restore(),
            ID_FOLDER => {
                let folder = data_folder();
                let _ = std::fs::create_dir_all(&folder);
                unsafe {
                    ShellExecuteW(
                        self.hwnd,
                        wide("open").as_ptr(),
                        wide(&folder.to_string_lossy()).as_ptr(),
                        std::ptr::null(),
                        std::ptr::null(),
                        SW_SHOW,
                    );
                }
            }
            ID_INK => {
                self.log("--- Reset dos níveis de tinta ---");
                self.log("A impressora não mede a tinta dos tanques: é um contador estimado pelo uso. Encher os tanques não muda o contador; é preciso resetar o nível pelo painel.");
                msgbox(
                    self.hwnd,
                    ink_levels_guide_text(),
                    "Resetar níveis de tinta",
                    MB_OK | MB_ICONINFORMATION,
                );
            }
            ID_OS_OPEN => {
                self.fill_os_from_selected_device();
                unsafe { SendMessageW(self.c.tabs, 0x130C, 2, 0) }; // TCM_SETCURSEL
                self.show_tab(2);
                self.refresh_os_panel();
            }
            ID_OS_SAVE => self.os_save(),
            ID_OS_REGISTER => self.os_register(),
            ID_OS_CLEAR => self.os_clear(),
            ID_OS_SEARCH => self.os_search(),
            ID_OS_HISTORY => self.os_history(),
            ID_OS_LIST => self.os_list_all(),
            ID_OS_UPDATE_FINANCE => self.os_update_finance(),
            ID_OS_EXPORT_FINANCE => self.os_export_finance(),
            ID_NOTIFY_TOGGLE => {
                let enabled = checked(self.c.notify_toggle);
                match self.save_notify_from_fields() {
                    Ok(()) => self.log(if enabled {
                        "Notificação no Telegram ao terminar a limpeza: ligada (configuração local)."
                    } else {
                        "Notificação no Telegram ao terminar a limpeza: desligada."
                    }),
                    Err(e) => {
                        msgbox(self.hwnd, &e, "Notificação", MB_OK | MB_ICONERROR);
                    }
                }
            }
            ID_NOTIFY_SAVE => match self.save_notify_from_fields() {
                Ok(()) => {
                    self.log("Configuração de notificação salva localmente.");
                    msgbox(
                        self.hwnd,
                        "Notificação salva neste computador. Use 'Testar notificação' para conferir.",
                        "Notificação",
                        MB_OK | MB_ICONINFORMATION,
                    );
                }
                Err(e) => {
                    msgbox(self.hwnd, &e, "Notificação", MB_OK | MB_ICONERROR);
                }
            },
            ID_NOTIFY_TEST => {
                if let Err(e) = self.save_notify_from_fields() {
                    msgbox(self.hwnd, &e, "Notificação", MB_OK | MB_ICONERROR);
                    return;
                }
                let model = self
                    .selected_device()
                    .map(|d| d.model_name())
                    .filter(|m| !m.is_empty())
                    .unwrap_or_else(|| get_text(self.c.model));
                self.log("Enviando notificação de teste...");
                self.spawn("Testando notificação", false, move |tx, _cancel| {
                    let notice = crate::notify::CleaningNotice {
                        model,
                        strength: "teste".into(),
                        group: "teste".into(),
                        result: "de teste".into(),
                    };
                    let (text, ok) = match crate::notify::send_if_configured(&data_folder(), &notice) {
                        Ok(true) => ("Notificação de teste enviada.".to_string(), true),
                        Ok(false) => (
                            "Notificação desligada ou incompleta. Ligue a opção, confira o token do bot e o chat ID e salve.".to_string(),
                            false,
                        ),
                        Err(e) => (e, false),
                    };
                    let _ = tx.send(Event::Message {
                        title: "Notificação".to_string(),
                        text,
                        ok,
                        show_dialog: true,
                    });
                });
            }
            ID_NOZZLE => self.nozzle(),
            ID_CLEAN => self.clean(false),
            ID_AUTO => self.clean(true),
            ID_STOP => {
                self.cancel.store(true, Ordering::Relaxed);
                self.log("Parando... (a limpeza já enviada termina na impressora; o programa não envia as próximas)");
                set_text(self.c.auto_status, "Parando...");
            }
            ID_HELP => {
                msgbox(
                    self.hwnd,
                    "1. Escolha USB ou Rede e clique em 'Procurar impressoras'.\n   • Rede: se a impressora não aparecer, digite o IP dela.\n   • Alguns modelos (ex.: L3250, L3260) só aceitam o reset por USB.\n\n2. Confira o modelo. Ele é preenchido automaticamente; você pode escolher outro da lista.\n\n3. Clique em '1) Ler contadores'. Confira a coluna Situação.\n\n4. Clique em '2) Zerar contadores'. Um backup é salvo antes; depois, desligue e ligue a impressora.\n\nCabeça de impressão (qualquer Epson, mesmo fora da base):\n   • 'Imprimir teste de bicos' imprime o padrão de verificação (precisa de papel).\n   • 'Limpar cabeça' faz uma limpeza na força e grupo escolhidos.\n   • 'Limpezas automáticas' repete a limpeza fraca com intervalo entre elas e pode imprimir o teste no final.\n\nOS (ordens de serviço): ao selecionar uma impressora, o botão 'Cadastrar cliente/OS' preenche serial/modelo e, se o serial já for conhecido, mostra cliente, histórico e retornos. O banco fica só neste computador, em Documentos\\Reprint Reset. Computador/outro equipamento recebe código gerado único. Em Pago/cobrar em você registra quanto o cliente já pagou e o dia de cobrar o saldo; Exportar finanças gera financas_reprint.json para enviar ao Muzi e atualizar o espaço de finanças no celular.\n\nDica: feche o 'EPSON Status Monitor' e não imprima nada durante o processo.",
                    "Como usar",
                    MB_OK | MB_ICONINFORMATION,
                );
            }
            ID_ABOUT => {
                msgbox(
                    self.hwnd,
                    &format!(
                        "Reprint Reset {} (Rust)\n\nLê e zera os contadores de almofadas de tinta de impressoras Epson, por USB (IEEE 1284.4) ou rede (SNMP).\n\nBase de modelos: projeto reinkpy.\nLicença: GNU AGPL 3.0 ou posterior. Este programa é software livre e vem SEM GARANTIA. Quem distribuir o programa deve disponibilizar também o código-fonte.\n\nNão é um produto da Seiko Epson Corporation.",
                        update::CURRENT_VERSION
                    ),
                    "Sobre",
                    MB_OK | MB_ICONINFORMATION,
                );
            }
            _ => {}
        }
    }
}

// ---------------------------------------------------------------- arquivo

// ---------------------------------------------------------------- entrada

extern "system" fn wnd_proc(hwnd: Hwnd, msg: u32, wparam: Wparam, lparam: Lparam) -> Lresult {
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
        if !ptr.is_null() {
            let app = &mut *ptr;
            match msg {
                WM_ERASEBKGND => return 1,
                WM_PAINT => {
                    paint_window(hwnd);
                    return 0;
                }
                WM_CTLCOLORSTATIC | WM_CTLCOLORBTN | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
                    let hdc = wparam as isize;
                    let control = lparam as Hwnd;
                    if control == app.c.title || control == app.c.subtitle {
                        SetBkMode(hdc, 1); // TRANSPARENT
                        SetTextColor(hdc, COLOR_WHITE);
                        return app.deep_brush as Lresult;
                    }
                    // Rótulos, radios e checkboxes vivem sobre os cartões
                    // brancos; só a barra de status fica no fundo claro.
                    SetBkMode(hdc, 1);
                    if IsWindowEnabled(control) == 0 {
                        SetTextColor(hdc, COLOR_DISABLED_TEXT);
                    } else if control == app.c.printer_label {
                        SetTextColor(hdc, COLOR_VIVID_BLUE);
                    } else {
                        SetTextColor(hdc, COLOR_INK_BLUE);
                    }
                    if control == app.c.status {
                        return app.light_brush as Lresult;
                    }
                    return app.white_brush as Lresult;
                }
                WM_DRAWITEM => {
                    let item = &*(lparam as *const DrawItemStruct);
                    if item.hwnd_item == app.c.tabs {
                        app.draw_tab(item);
                    } else {
                        app.draw_button(item);
                    }
                    return 1;
                }
                WM_COMMAND => {
                    let id = (wparam & 0xFFFF) as i32;
                    let notify = ((wparam >> 16) & 0xFFFF) as u32;
                    app.command(id, notify);
                    return 0;
                }
                WM_NOTIFY => {
                    let hdr = &*(lparam as *const NmHdr);
                    if hdr.code == TCN_SELCHANGE {
                        let index = SendMessageW(app.c.tabs, TCM_GETCURSEL, 0, 0);
                        app.show_tab(index.max(0) as usize);
                    }
                    return 0;
                }
                WM_SIZE => {
                    let width = (lparam & 0xFFFF) as i32;
                    let height = ((lparam >> 16) & 0xFFFF) as i32;
                    app.layout_controls(width, height);
                    InvalidateRect(hwnd, std::ptr::null(), 0);
                    return 0;
                }
                WM_GETMINMAXINFO => {
                    // MINMAXINFO: ptMinTrackSize fica nos deslocamentos 24/28.
                    let info = lparam as *mut i32;
                    *info.add(6) = 860;
                    *info.add(7) = 620;
                    return 0;
                }
                WM_TIMER => {
                    app.poll_events();
                    return 0;
                }
                WM_CLOSE => {
                    if app.state.busy {
                        if msgbox(
                            hwnd,
                            "Uma operação ainda está em andamento. Parar e fechar quando ela terminar?",
                            "Reprint Reset",
                            MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
                        ) == IDYES
                        {
                            app.cancel.store(true, Ordering::Relaxed);
                            app.close_after_done = true;
                        }
                        return 0;
                    }
                    DestroyWindow(hwnd);
                    return 0;
                }
                WM_DESTROY => {
                    PostQuitMessage(0);
                    return 0;
                }
                _ => {}
            }
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

pub fn run() -> Result<(), String> {
    unsafe {
        // Double-click: esconde o console próprio (o exe também serve de CLI).
        let mut processes = [0u32; 2];
        if GetConsoleProcessList(processes.as_mut_ptr(), 2) == 1 {
            let console = GetConsoleWindow();
            if console != 0 {
                ShowWindow(console, SW_HIDE);
            }
        }
        // Consciência de DPI (texto nítido em telas escaladas).
        // SetProcessDpiAwarenessContext é do Windows 10: no build Win7
        // nem é importado, usa só o SetProcessDPIAware (Vista+).
        #[cfg(feature = "win7")]
        SetProcessDPIAware();
        #[cfg(not(feature = "win7"))]
        if SetProcessDpiAwarenessContext(-4) == 0 {
            SetProcessDPIAware();
        }
        let icc = InitCommonControlsEx {
            size: std::mem::size_of::<InitCommonControlsEx>() as u32,
            icc: ICC_TAB_CLASSES | ICC_PROGRESS_CLASS | ICC_LISTVIEW_CLASSES,
        };
        InitCommonControlsEx(&icc);
        let class_name = wide("ReprintResetRustGui");
        let logo_icon = create_logo_icon();
        let wc = WndClassW {
            style: 0,
            wnd_proc: Some(wnd_proc),
            cls_extra: 0,
            wnd_extra: 0,
            instance: GetModuleHandleW(std::ptr::null()),
            icon: logo_icon,
            cursor: LoadCursorW(0, 32512 as *const u16), // IDC_ARROW
            background: brush(COLOR_LIGHT_BG),
            menu_name: std::ptr::null(),
            class_name: class_name.as_ptr(),
        };
        if RegisterClassW(&wc) == 0 {
            return Err("não consegui registrar a janela".to_string());
        }
        let hwnd = CreateWindowExW(
            0,
            class_name.as_ptr(),
            wide("Reprint OS").as_ptr(),
            WS_OVERLAPPEDWINDOW,
            10,
            10,
            1000,
            760,
            0,
            0,
            GetModuleHandleW(std::ptr::null()),
            std::ptr::null_mut(),
        );
        if hwnd == 0 {
            return Err("não consegui criar a janela".to_string());
        }
        let (tx, rx) = mpsc::channel();
        let app = Box::leak(Box::new(App {
            hwnd,
            c: Controls::default(),
            state: GuiState::default(),
            devices: Vec::new(),
            last_cells: None,
            tx,
            rx,
            cancel: Arc::new(AtomicBool::new(false)),
            cancellable: false,
            close_after_done: false,
            progress_tick: 0,
            layout: Vec::new(),
            deep_brush: brush(COLOR_BLACK),
            light_brush: brush(COLOR_LIGHT_BG),
            white_brush: brush(COLOR_WHITE),
            primary_buttons: Vec::new(),
            header_buttons: Vec::new(),
            opened_at: Instant::now(),
            update_schedule: AutoUpdateSchedule::new(),
            pending_auto_update: None,
            installed_update: None,
            update_restart_blocked: false,
            polling: false,
        }));
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, app as *mut App as isize);
        if logo_icon != 0 {
            SendMessageW(hwnd, WM_SETICON, 1, logo_icon as Lparam);
            SendMessageW(hwnd, WM_SETICON, 0, logo_icon as Lparam);
        }
        app.create_controls();
        // Aplica já a escala uniforme ao tamanho inicial (sem esperar resize).
        let mut client = Rect::default();
        GetClientRect(hwnd, &mut client);
        app.layout_controls(client.right - client.left, client.bottom - client.top);
        app.refresh();
        app.log(&format!(
            "Base de modelos: {} modelos conhecidos, {} com reset disponível.",
            modeldb::count(),
            modeldb::writable_count()
        ));
        app.log(&format!(
            "Backups e registros ficam em: {}",
            data_folder().display()
        ));
        SetTimer(hwnd, 1, 120, std::ptr::null_mut());
        ShowWindow(hwnd, SW_SHOW);
        UpdateWindow(hwnd);
        app.search();
        app.supabase_auto_sync();
        let mut msg = Msg {
            hwnd: 0,
            message: 0,
            wparam: 0,
            lparam: 0,
            time: 0,
            pt_x: 0,
            pt_y: 0,
        };
        while GetMessageW(&mut msg, 0, 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        Ok(())
    }
}
