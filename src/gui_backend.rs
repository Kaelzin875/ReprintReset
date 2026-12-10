// SPDX-License-Identifier: AGPL-3.0-or-later
//! Backend compartilhado das interfaces gráficas do Windows (egui e Win32):
//! transporte da impressora (`TargetIo`), descoberta USB/rede, trabalhador da
//! cabeça de impressão e diálogo de arquivo. Nenhum comando novo de impressora
//! mora aqui: só reaproveita `app_ops`/`service`/`discovery`/USB/SNMP já
//! validados, com as travas de segurança e o tratamento de status/D4 atuais.
//! O número de série nunca é escrito no registro (só exibido na tela).

#![cfg(windows)]

use crate::app_ops::{
    data_folder, now_parts, random_interval, run_cleaning_sequence, run_nozzle_check, PrinterIo,
    SequenceCallbacks, SequenceConfig,
};
use crate::discovery::{redact_serial, InstalledKind};
use crate::epson::{encode, CtrlChannel};
use crate::gui_state::CleaningPlan;
use crate::maintenance::{parse_status, PrinterState};
use crate::service::{ConnKind, DeviceEntry, OperationResult};
use crate::snmp::{self, SnmpCtrlChannel};
use crate::update::{self, Release};
use std::ffi::OsStr;
use std::net::{Ipv4Addr, ToSocketAddrs};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{mpsc, Arc};
use std::time::Duration;

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

/// Eventos das threads de trabalho para a interface (qualquer uma delas).
pub enum Event {
    Log(String),
    Progress(String),
    Devices {
        list: Vec<DeviceEntry>,
        append: bool,
        empty_msg: String,
    },
    Counters {
        dev: DeviceEntry,
        result: OperationResult,
        key: String,
        title: String,
        mark_read: bool,
    },
    Message {
        title: String,
        text: String,
        ok: bool,
        show_dialog: bool,
    },
    AskSecondPower(mpsc::Sender<bool>),
    /// Resultado de verificação de atualização. `automatic` distingue a
    /// verificação periódica (sem confirmação, silenciosa em erro) da
    /// manual pelo botão "Buscar atualização".
    UpdateChecked {
        result: Result<Option<Release>, String>,
        automatic: bool,
    },
    UpdateInstalled {
        result: Result<String, String>,
        automatic: bool,
    },
    Failed(String),
}

/// Cache condicional da release (ETag+corpo) guardado na pasta de dados:
/// a verificação a cada 15 minutos manda `If-None-Match` e o GitHub
/// responde 304 sem corpo quando nada mudou. Só dados públicos da release.
fn release_cache_path() -> PathBuf {
    crate::app_ops::data_folder().join("atualizacao_cache.txt")
}

fn load_release_cache() -> update::ReleaseCache {
    std::fs::read(release_cache_path())
        .ok()
        .and_then(|data| update::ReleaseCache::from_bytes(&data))
        .unwrap_or_default()
}

fn save_release_cache(cache: &update::ReleaseCache) {
    let path = release_cache_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, cache.to_bytes());
}

/// Consulta a release mais recente no GitHub (rodar em thread separada).
/// Panic interno vira erro comum: a verificação nunca fica presa em
/// "em andamento" nem derruba a interface.
pub fn check_latest_now() -> Result<Option<Release>, String> {
    let result = std::panic::catch_unwind(|| {
        let current = update::Version::parse(update::CURRENT_VERSION)
            .ok_or_else(|| "versão atual inválida".to_string())?;
        let mut client = update::SystemHttpClient;
        let mut cache = load_release_cache();
        let checked = update::check_latest_cached(
            &mut client,
            &update::latest_release_api_url(),
            &current,
            &mut cache,
        );
        if checked.is_ok() {
            save_release_cache(&cache);
        }
        checked
    });
    match result {
        Ok(result) => result,
        Err(_) => Err("falha interna ao verificar atualização".to_string()),
    }
}

/// Baixa, confere o SHA-256 e instala a release (rodar em thread separada).
/// Devolve a tag instalada; vale ao reiniciar o programa.
pub fn install_release_now(release: &Release) -> Result<String, String> {
    let release = release.clone();
    let result = std::panic::catch_unwind(move || {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let mut client = update::SystemHttpClient;
        update::download_and_install(&mut client, &release, &exe)?;
        Ok(release.tag.clone())
    });
    match result {
        Ok(result) => result,
        Err(_) => Err("falha interna ao instalar a atualização".to_string()),
    }
}

// ---------------------------------------------------------------- transporte

pub struct TargetIo {
    dev: DeviceEntry,
    channel: Option<Box<dyn CtrlChannel>>,
    event_tx: Option<mpsc::Sender<Event>>,
}

impl TargetIo {
    pub fn new(dev: DeviceEntry, event_tx: Option<mpsc::Sender<Event>>) -> Self {
        Self {
            dev,
            channel: None,
            event_tx,
        }
    }
    pub fn ctrl(&mut self, log: &dyn Fn(String)) -> Result<&mut dyn CtrlChannel, String> {
        if self.channel.is_none() {
            let channel: Box<dyn CtrlChannel> = match self.dev.kind {
                ConnKind::Network => {
                    let ip = self.dev.ip.ok_or("impressora de rede sem IP")?;
                    log(format!("Conectando por SNMP em {ip}..."));
                    Box::new(SnmpCtrlChannel::new(ip))
                }
                ConnKind::Usb => {
                    let path = self
                        .dev
                        .usb_path
                        .clone()
                        .ok_or("impressora USB sem caminho")?;
                    log("Abrindo USB (IEEE 1284.4)...".to_string());
                    let event_tx = self.event_tx.clone();
                    Box::new(
                        crate::windows_usb::open_usb_ctrl(&path, move |m| {
                            if let Some(tx) = &event_tx {
                                let _ = tx.send(Event::Log(m));
                            }
                        })
                        .map_err(|e| e.to_string())?,
                    )
                }
            };
            self.channel = Some(channel);
        }
        Ok(self
            .channel
            .as_deref_mut()
            .ok_or("canal de controle indisponível")?)
    }
}

impl PrinterIo for TargetIo {
    fn send_maintenance(
        &mut self,
        data: &[u8],
        what: &str,
        log: &dyn Fn(String),
    ) -> Result<(), String> {
        self.channel = None;
        log(format!(
            "  bytes: {}",
            data.iter()
                .map(|b| format!("{b:02X}"))
                .collect::<Vec<_>>()
                .join(" ")
        ));
        match self.dev.kind {
            ConnKind::Network => {
                let ip = self.dev.ip.ok_or("impressora de rede sem IP")?;
                crate::netmaint::send_network(ip, data, what, log).map_err(|e| e.to_string())
            }
            ConnKind::Usb => {
                use crate::d4::RawDevice;
                let path = self
                    .dev
                    .usb_path
                    .clone()
                    .ok_or("impressora USB sem caminho")?;
                log(format!(
                    "Enviando {what} pela USB ({} bytes)...",
                    data.len()
                ));
                let mut dev =
                    crate::windows_usb::UsbPrintDevice::open(&path).map_err(|e| e.to_string())?;
                dev.write(data, Duration::from_secs(10))
                    .map_err(|e| e.to_string())?;
                log("Comando entregue à impressora.".to_string());
                Ok(())
            }
        }
    }

    fn read_status(&mut self) -> Option<PrinterState> {
        let silent = |_: String| {};
        let state = {
            let channel = self.ctrl(&silent).ok()?;
            channel
                .send(&encode(b"st", &[0x01]))
                .as_deref()
                .and_then(parse_status)
        };
        if state.is_none() {
            // Sessão D4 quebrada após manutenção: descartar para reabrir
            // na próxima consulta, em vez de repetir o erro nela.
            self.channel = None;
        }
        state
    }

    fn reset_status_session(&mut self) {
        self.channel = None;
    }
}

pub fn fill_network_id(dev: &mut DeviceEntry) {
    let Some(ip) = dev.ip else { return };
    if let Some(r) = snmp::get(
        ip,
        snmp::OID_IEEE1284_ID,
        "public",
        Duration::from_millis(1000),
        0,
    ) {
        dev.id1284 = Some(
            r.value
                .iter()
                .map(|&b| b as char)
                .collect::<String>()
                .trim_end_matches('\0')
                .to_string(),
        );
    }
    if dev.model_name().is_empty() {
        if let Some(r) = snmp::get(
            ip,
            snmp::OID_HR_DEVICE_DESCR,
            "public",
            Duration::from_millis(1000),
            0,
        ) {
            dev.descr = Some(String::from_utf8_lossy(&r.value).to_string());
        }
    }
    if dev.serial().is_none() {
        dev.serial = snmp::printer_serial(ip, "public", Duration::from_millis(800));
    }
}

pub fn resolve_host(host: &str) -> Option<Ipv4Addr> {
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        return Some(ip);
    }
    (host, 161u16)
        .to_socket_addrs()
        .ok()?
        .find_map(|addr| match addr.ip() {
            std::net::IpAddr::V4(ip) => Some(ip),
            _ => None,
        })
}

/// Impressoras de rede instaladas no Windows (registro TCP/IP/WSD), com o
/// IP resolvido e identificação SNMP quando ela responde. O serial fica só
/// no objeto para exibição; nada dele vai para o registro.
pub fn installed_network_devices(log: &dyn Fn(String)) -> Vec<DeviceEntry> {
    let mut out: Vec<DeviceEntry> = Vec::new();
    for installed in crate::windows_discovery::installed_printers() {
        if installed.kind == InstalledKind::Usb || installed.kind == InstalledKind::Other {
            continue;
        }
        let Some(host) = installed.host.clone() else {
            if installed.looks_epson() {
                log(format!(
                    "Instalada no Windows: {} (porta {}), sem IP/host na porta.",
                    installed.name, installed.port_name
                ));
            }
            continue;
        };
        let Some(ip) = installed.ip.or_else(|| resolve_host(&host)) else {
            if installed.looks_epson() {
                log(format!(
                    "Instalada no Windows: {} — não consegui resolver {host}.",
                    installed.name
                ));
            }
            continue;
        };
        if out.iter().any(|d: &DeviceEntry| d.ip == Some(ip)) {
            continue;
        }
        let mut dev = DeviceEntry::network(ip);
        dev.installed_name = Some(installed.name.clone());
        dev.host = Some(host);
        if let Some(reply) = snmp::get(
            ip,
            snmp::OID_SYS_DESCR,
            "public",
            Duration::from_millis(1000),
            0,
        ) {
            dev.descr = Some(String::from_utf8_lossy(&reply.value).to_string());
        }
        fill_network_id(&mut dev);
        if installed.looks_epson() || dev.looks_epson() {
            log(format!("Instalada no Windows: {} em {ip}.", installed.name));
            out.push(dev);
        }
    }
    out
}

pub fn probe_ip(ip: Ipv4Addr, log: &dyn Fn(String)) -> Option<DeviceEntry> {
    let mut dev = DeviceEntry::network(ip);
    let reply = snmp::get(ip, snmp::OID_SYS_DESCR, "public", Duration::from_secs(3), 1)?;
    dev.descr = Some(String::from_utf8_lossy(&reply.value).to_string());
    fill_network_id(&mut dev);
    log(format!(
        "Rede: {ip} -> {} | {}",
        dev.descr.as_deref().unwrap_or(""),
        redact_serial(dev.id1284.as_deref().unwrap_or(""))
    ));
    Some(dev)
}

pub fn run_head_worker(
    tx: mpsc::Sender<Event>,
    cancel: Arc<AtomicBool>,
    dev: DeviceEntry,
    plan: Option<CleaningPlan>,
) {
    let log_tx = tx.clone();
    let log = move |m: String| {
        let _ = log_tx.send(Event::Log(m));
    };
    let progress_tx = tx.clone();
    let progress = move |m: String| {
        let _ = progress_tx.send(Event::Progress(m));
    };
    let ask_tx = tx.clone();
    let mut confirm_second = move || {
        let (reply_tx, reply_rx) = mpsc::channel();
        if ask_tx.send(Event::AskSecondPower(reply_tx)).is_err() {
            return false;
        }
        reply_rx.recv().unwrap_or(false)
    };
    let mut pick = |min: u32, max: u32| random_interval(min, max);
    let now = || now_parts();
    let mut cb = SequenceCallbacks {
        log: &log,
        progress: &progress,
        confirm_second_power: &mut confirm_second,
        pick_interval: &mut pick,
        now: &now,
    };
    let model = dev.model_name();
    let mut io = TargetIo::new(dev, Some(tx.clone()));
    let config = SequenceConfig::default();
    let result = match &plan {
        Some(plan) => run_cleaning_sequence(&mut io, plan, &config, &cancel, &mut cb),
        None => run_nozzle_check(&mut io, &config, &cancel, &mut cb),
    };
    if let Some(plan) = &plan {
        let result_text = match &result {
            Ok(crate::app_ops::SequenceOutcome::Completed { .. }) => "concluída",
            Ok(crate::app_ops::SequenceOutcome::StoppedBeforeSecondPower) => {
                "parada após a primeira power cleaning"
            }
            Ok(crate::app_ops::SequenceOutcome::Cancelled { .. }) => "interrompida",
            Err(_) => "falhou",
        };
        let notice = crate::notify::CleaningNotice {
            model,
            strength: plan.strength.name_pt().to_string(),
            group: plan.group.name_pt().to_string(),
            result: result_text.to_string(),
        };
        match crate::notify::send_if_configured(&data_folder(), &notice) {
            Ok(true) => {
                let _ = tx.send(Event::Log("Notificação enviada.".to_string()));
            }
            Ok(false) => {}
            Err(e) => {
                let _ = tx.send(Event::Log(format!("Notificação não enviada: {e}")));
            }
        }
    }
    match result {
        Ok(outcome) => {
            let text = match outcome {
                crate::app_ops::SequenceOutcome::Completed { .. } => {
                    "Concluído. Confira a folha do teste de bicos."
                }
                crate::app_ops::SequenceOutcome::StoppedBeforeSecondPower => {
                    "Parado após a primeira power cleaning. Confira a impressora e o teste de bicos."
                }
                crate::app_ops::SequenceOutcome::Cancelled { .. } => {
                    "Interrompido pelo usuário."
                }
            };
            let _ = tx.send(Event::Message {
                title: "Cabeça de impressão".to_string(),
                text: text.to_string(),
                ok: true,
                show_dialog: false,
            });
        }
        Err(e) => {
            let _ = tx.send(Event::Failed(e));
        }
    }
}

// ---------------------------------------------------------------- arquivo

#[repr(C)]
struct OpenFileNameW {
    struct_size: u32,
    owner: isize,
    instance: isize,
    filter: *const u16,
    custom_filter: *mut u16,
    max_custom_filter: u32,
    filter_index: u32,
    file: *mut u16,
    max_file: u32,
    file_title: *mut u16,
    max_file_title: u32,
    initial_dir: *const u16,
    title: *const u16,
    flags: u32,
    file_offset: u16,
    file_extension: u16,
    def_ext: *const u16,
    cust_data: isize,
    hook: *mut std::ffi::c_void,
    template_name: *const u16,
    reserved: *mut std::ffi::c_void,
    reserved_flags: u32,
    flags_ex: u32,
}

#[link(name = "comdlg32")]
extern "system" {
    fn GetOpenFileNameW(ofn: *mut OpenFileNameW) -> i32;
}

pub fn open_file_dialog(owner: isize) -> Option<PathBuf> {
    let filter: Vec<u16> = "Backups do Reprint Reset (*.txt)\0*.txt\0Todos os arquivos\0*.*\0\0"
        .encode_utf16()
        .collect();
    let mut file = vec![0u16; 4096];
    let initial = wide(&data_folder().to_string_lossy());
    let title = wide("Escolha o backup a restaurar");
    let mut ofn = OpenFileNameW {
        struct_size: std::mem::size_of::<OpenFileNameW>() as u32,
        owner,
        instance: 0,
        filter: filter.as_ptr(),
        custom_filter: std::ptr::null_mut(),
        max_custom_filter: 0,
        filter_index: 1,
        file: file.as_mut_ptr(),
        max_file: file.len() as u32,
        file_title: std::ptr::null_mut(),
        max_file_title: 0,
        initial_dir: initial.as_ptr(),
        title: title.as_ptr(),
        flags: 0x0008_0000 | 0x0000_1000, // OFN_EXPLORER | OFN_FILEMUSTEXIST
        file_offset: 0,
        file_extension: 0,
        def_ext: std::ptr::null(),
        cust_data: 0,
        hook: std::ptr::null_mut(),
        template_name: std::ptr::null(),
        reserved: std::ptr::null_mut(),
        reserved_flags: 0,
        flags_ex: 0,
    };
    if unsafe { GetOpenFileNameW(&mut ofn) } == 0 {
        return None;
    }
    let len = file.iter().position(|&c| c == 0).unwrap_or(0);
    Some(PathBuf::from(std::ffi::OsString::from_wide(&file[..len])))
}

/// Procura impressoras USB ou de rede (instaladas no Windows + SNMP), igual
/// nas duas interfaces. Devolve a lista e a mensagem para quando vem vazia.
pub fn search_devices(usb: bool, log: &dyn Fn(String)) -> (Vec<DeviceEntry>, String) {
    let list: Vec<DeviceEntry> = if usb {
        let installed = crate::windows_discovery::installed_printers();
        crate::windows_usb::UsbPrintDevice::enumerate()
            .into_iter()
            .filter_map(|info| {
                log(format!(
                    "USB: {}",
                    info.id1284
                        .as_deref()
                        .map(redact_serial)
                        .unwrap_or_else(|| "(sem ID)".to_string())
                ));
                let mut dev = DeviceEntry::usb(info.device_path, info.id1284);
                dev.serial = info.serial.or_else(|| dev.serial());
                // Nome instalado no Windows quando o modelo bate.
                let model = dev.model_name();
                if !model.is_empty() {
                    dev.installed_name = installed
                        .iter()
                        .find(|i| {
                            i.kind == InstalledKind::Usb
                                && crate::modeldb::normalize(&i.name) == model
                        })
                        .map(|i| i.name.clone());
                }
                if dev.looks_epson() || dev.id1284.is_none() {
                    Some(dev)
                } else {
                    None
                }
            })
            .collect()
    } else {
        // Primeiro as instaladas no Windows (TCP/IP/WSD), depois a
        // descoberta SNMP (broadcast global + sub-redes), sem repetir IP.
        let mut list = installed_network_devices(log);
        for (ip, descr) in snmp::discover(Duration::from_millis(2500), "public") {
            if list.iter().any(|d| d.ip == Some(ip)) {
                continue;
            }
            log(format!("Rede: {ip} -> {descr}"));
            let mut dev = DeviceEntry::network(ip);
            dev.descr = Some(descr);
            fill_network_id(&mut dev);
            if dev.looks_epson() {
                list.push(dev);
            }
        }
        list
    };
    let empty_msg = if usb {
        "Nenhuma impressora USB encontrada. Confira o cabo, se ela está ligada e se aparece em 'Impressoras e scanners'."
    } else {
        "Nenhuma impressora encontrada na rede. Digite o IP dela (aparece na folha de status de rede) e clique em 'Usar este IP'."
    }
    .to_string();
    (list, empty_msg)
}

#[link(name = "shell32")]
extern "system" {
    fn ShellExecuteW(
        hwnd: isize,
        operation: *const u16,
        file: *const u16,
        params: *const u16,
        dir: *const u16,
        show: i32,
    ) -> isize;
}

/// Abre uma pasta no Explorer (pasta de backups/registros).
pub fn open_folder(folder: &std::path::Path) {
    let _ = std::fs::create_dir_all(folder);
    unsafe {
        ShellExecuteW(
            0,
            wide("open").as_ptr(),
            wide(&folder.to_string_lossy()).as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            5, // SW_SHOW
        );
    }
}

#[link(name = "user32")]
extern "system" {
    fn GetConsoleWindow() -> isize;
    fn ShowWindow(hwnd: isize, cmd: i32) -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn GetConsoleProcessList(list: *mut u32, count: u32) -> u32;
}

/// Double-click no exe: esconde o console próprio (o exe também serve de CLI).
pub fn hide_own_console() {
    unsafe {
        let mut processes = [0u32; 2];
        if GetConsoleProcessList(processes.as_mut_ptr(), 2) == 1 {
            let console = GetConsoleWindow();
            if console != 0 {
                ShowWindow(console, 0); // SW_HIDE
            }
        }
    }
}
