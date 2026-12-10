// SPDX-License-Identifier: AGPL-3.0-or-later
//! Interface gráfica moderna padrão do Windows (egui/eframe, OpenGL/glow):
//! widgets arredondados de verdade (botões, combos, radios, checkboxes,
//! campos e abas em pílulas), paleta só da logo aprovada (preto, azul vivo
//! #1965D2, branco e derivados azulados/cinza) e a logo aprovada como
//! textura. Toda a lógica é a mesma da GUI Win32 antiga: estado em
//! `gui_state`, operações em `app_ops`/`service`, transporte/descoberta em
//! `gui_backend`; operações longas rodam em thread e falam por `Event`, sem
//! travar a tela. O número de série é só exibido, nunca registrado.

#![cfg(windows)]

use crate::app_ops::{append_log_file, clock_hms, data_folder, now_parts, timestamp};
use crate::gui_backend::{
    check_latest_now, hide_own_console, install_release_now, open_file_dialog, open_folder,
    probe_ip, run_head_worker, search_devices, Event, TargetIo,
};
use crate::gui_state::{
    counter_situation, ink_levels_guide_text, model_support_text, parse_ip, parse_u32_field,
    power_checklist_text, read_key, strength_info, translate_desc, validate_cleaning_plan,
    CleaningPlan, GuiState,
};
use crate::logo_data::LOGO_BMP;
use crate::maintenance::{CleaningGroup, CleaningStrength};
use crate::modeldb::{self, CounterCell, ModelSpec};
use crate::os_store::{
    self, Customer, DeviceKind, NewDevice, NewServiceOrder, OrderStatus, Printer,
};
use crate::service::{self, DeviceEntry, OperationResult};
use crate::update::{self, AutoUpdateDecision, AutoUpdateSchedule, Release, RestartDecision};
use eframe::egui::{
    self, Color32, CornerRadius, FontFamily, FontId, Frame, Id, Margin, Modal, RichText,
    ScrollArea, Shadow, Stroke, TextEdit, TextureHandle, TextureOptions, ViewportBuilder,
    ViewportCommand, Visuals,
};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Instant;

// Paleta somente da logo aprovada e derivados azulados/cinza dela.
const BLACK: Color32 = Color32::from_rgb(0x00, 0x00, 0x00);
const BLUE: Color32 = Color32::from_rgb(0x19, 0x65, 0xD2); // azul vivo da logo
const BLUE_HOVER: Color32 = Color32::from_rgb(0x2B, 0x78, 0xE4);
const BLUE_PRESSED: Color32 = Color32::from_rgb(0x0F, 0x4F, 0xA8);
const BLUE_SOFT: Color32 = Color32::from_rgb(0xE3, 0xEE, 0xFA);
const BLUE_SOFT_HOVER: Color32 = Color32::from_rgb(0xD2, 0xE4, 0xF8);
const INK: Color32 = Color32::from_rgb(0x10, 0x23, 0x3B); // azul-preto derivado
const MUTED: Color32 = Color32::from_rgb(0x5A, 0x6E, 0x82);
const BG: Color32 = Color32::from_rgb(0xEE, 0xF3, 0xF8);
const CARD_BORDER: Color32 = Color32::from_rgb(0xC8, 0xD5, 0xE3);
const FIELD_BORDER: Color32 = Color32::from_rgb(0xB9, 0xCB, 0xDF);
const DISABLED_BG: Color32 = Color32::from_rgb(0xDC, 0xE6, 0xF0);
const DISABLED_TEXT: Color32 = Color32::from_rgb(0x7A, 0x8C, 0x9E);
const WHITE: Color32 = Color32::WHITE;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Almofadas,
    Cabeca,
    Os,
    Registro,
    Informacoes,
}

/// Ação aguardando confirmação no diálogo modal.
enum Pending {
    /// Reset/dump de contadores já confirmado.
    Counter {
        dev: DeviceEntry,
        spec: &'static ModelSpec,
        name: String,
        kind: &'static str,
    },
    /// Modelo escolhido difere do detectado: se confirmar, pede a
    /// confirmação do reset em seguida (igual à GUI antiga).
    ResetAfterMismatch {
        dev: DeviceEntry,
        spec: &'static ModelSpec,
        name: String,
    },
    Restore {
        dev: DeviceEntry,
        spec: &'static ModelSpec,
        path: PathBuf,
    },
    Nozzle {
        dev: DeviceEntry,
    },
    Clean {
        dev: DeviceEntry,
        plan: CleaningPlan,
        automatic: bool,
    },
}

enum DialogKind {
    Info,
    Confirm(Pending),
    SecondPower(mpsc::Sender<bool>),
    Update(Release),
    CloseWhileBusy,
}

struct Dialog {
    title: String,
    text: String,
    kind: DialogKind,
    confirm_label: String,
    cancel_label: Option<String>,
}

impl Dialog {
    fn info(title: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            text: text.into(),
            kind: DialogKind::Info,
            confirm_label: "OK".to_string(),
            cancel_label: None,
        }
    }
    fn confirm(
        title: impl Into<String>,
        text: impl Into<String>,
        confirm_label: &str,
        cancel_label: &str,
        pending: Pending,
    ) -> Self {
        Self {
            title: title.into(),
            text: text.into(),
            kind: DialogKind::Confirm(pending),
            confirm_label: confirm_label.to_string(),
            cancel_label: Some(cancel_label.to_string()),
        }
    }
}

/// Decodifica o BMP 128x128 24bpp da logo aprovada (BGR, de baixo para
/// cima) para RGBA de cima para baixo, para textura/ícone do egui.
fn logo_rgba() -> Vec<u8> {
    let mut rgba = vec![0u8; 128 * 128 * 4];
    if LOGO_BMP.len() < 54 {
        return rgba;
    }
    let offset =
        u32::from_le_bytes([LOGO_BMP[10], LOGO_BMP[11], LOGO_BMP[12], LOGO_BMP[13]]) as usize;
    for y in 0..128usize {
        let src_row = 127 - y; // BMP guarda a última linha primeiro
        for x in 0..128usize {
            let src = offset + (src_row * 128 + x) * 3;
            let dst = (y * 128 + x) * 4;
            if src + 2 < LOGO_BMP.len() {
                rgba[dst] = LOGO_BMP[src + 2];
                rgba[dst + 1] = LOGO_BMP[src + 1];
                rgba[dst + 2] = LOGO_BMP[src];
                rgba[dst + 3] = 255;
            }
        }
    }
    rgba
}

fn theme() -> Visuals {
    let mut v = Visuals::light();
    v.dark_mode = false;
    v.override_text_color = Some(INK);
    v.weak_text_color = Some(MUTED);
    v.hyperlink_color = BLUE;
    v.faint_bg_color = Color32::from_rgb(0xF2, 0xF6, 0xFB);
    v.extreme_bg_color = WHITE;
    v.text_edit_bg_color = Some(WHITE);
    v.code_bg_color = BLUE_SOFT;
    v.panel_fill = BG;
    v.window_fill = WHITE;
    v.window_stroke = Stroke::new(1.0_f32, CARD_BORDER);
    v.window_corner_radius = CornerRadius::same(16);
    v.menu_corner_radius = CornerRadius::same(12);
    v.popup_shadow = Shadow {
        offset: [0, 6],
        blur: 18,
        spread: 0,
        color: Color32::from_black_alpha(48),
    };
    v.selection.bg_fill = BLUE;
    v.selection.stroke = Stroke::new(1.0_f32, WHITE);
    let radius = CornerRadius::same(10);
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = BG;
    w.noninteractive.weak_bg_fill = BG;
    w.noninteractive.bg_stroke = Stroke::new(1.0_f32, CARD_BORDER);
    w.noninteractive.fg_stroke = Stroke::new(1.0_f32, INK);
    w.noninteractive.corner_radius = radius;
    // Botões/combos/checkboxes/radios em repouso: branco com borda azulada.
    w.inactive.bg_fill = WHITE;
    w.inactive.weak_bg_fill = WHITE;
    w.inactive.bg_stroke = Stroke::new(1.0_f32, FIELD_BORDER);
    w.inactive.fg_stroke = Stroke::new(1.5_f32, INK);
    w.inactive.corner_radius = radius;
    w.hovered.bg_fill = BLUE_SOFT;
    w.hovered.weak_bg_fill = BLUE_SOFT_HOVER;
    w.hovered.bg_stroke = Stroke::new(1.0_f32, BLUE_HOVER);
    w.hovered.fg_stroke = Stroke::new(1.5_f32, INK);
    w.hovered.corner_radius = radius;
    w.hovered.expansion = 1.0;
    w.active.bg_fill = BLUE_SOFT_HOVER;
    w.active.weak_bg_fill = BLUE_SOFT_HOVER;
    w.active.bg_stroke = Stroke::new(1.5_f32, BLUE);
    w.active.fg_stroke = Stroke::new(1.5_f32, BLUE_PRESSED);
    w.active.corner_radius = radius;
    w.open.bg_fill = BLUE_SOFT;
    w.open.weak_bg_fill = BLUE_SOFT;
    w.open.bg_stroke = Stroke::new(1.0_f32, BLUE);
    w.open.fg_stroke = Stroke::new(1.5_f32, INK);
    w.open.corner_radius = radius;
    v
}

fn card() -> Frame {
    Frame::new()
        .fill(WHITE)
        .stroke(Stroke::new(1.0_f32, CARD_BORDER))
        .corner_radius(CornerRadius::same(16))
        .inner_margin(Margin::same(16))
        .shadow(Shadow {
            offset: [0, 2],
            blur: 8,
            spread: 0,
            color: Color32::from_rgba_unmultiplied(0x10, 0x23, 0x3B, 18),
        })
}

fn primary_button(ui: &mut egui::Ui, text: &str, enabled: bool) -> bool {
    let button = egui::Button::new(RichText::new(text).color(WHITE).strong())
        .fill(if enabled { BLUE } else { DISABLED_BG })
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(10))
        .min_size(egui::vec2(0.0, 36.0));
    ui.add_enabled(enabled, button).clicked()
}

fn secondary_button(ui: &mut egui::Ui, text: &str, enabled: bool) -> bool {
    let color = if enabled { INK } else { DISABLED_TEXT };
    let button = egui::Button::new(RichText::new(text).color(color).strong())
        .fill(WHITE)
        .stroke(Stroke::new(1.0_f32, FIELD_BORDER))
        .corner_radius(CornerRadius::same(10))
        .min_size(egui::vec2(0.0, 36.0));
    ui.add_enabled(enabled, button).clicked()
}

fn header_button(ui: &mut egui::Ui, text: &str) -> bool {
    let button = egui::Button::new(RichText::new(text).color(WHITE).strong())
        .fill(Color32::from_rgb(0x1A, 0x1A, 0x1A))
        .stroke(Stroke::new(1.0_f32, Color32::from_rgb(0x44, 0x44, 0x44)))
        .corner_radius(CornerRadius::same(10))
        .min_size(egui::vec2(0.0, 34.0));
    ui.add(button).clicked()
}

fn field(ui: &mut egui::Ui, text: &mut String, width: f32, enabled: bool) -> egui::Response {
    ui.add_enabled(
        enabled,
        TextEdit::singleline(text)
            .desired_width(width)
            .margin(Margin::symmetric(10, 7)),
    )
}

fn section_title(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(16.0).strong().color(BLUE));
    ui.add_space(4.0);
}

struct App {
    state: GuiState,
    tab: Tab,
    logo: TextureHandle,
    models: Vec<&'static str>,
    devices: Vec<DeviceEntry>,
    selected: Option<usize>,
    conn_usb: bool,
    ip_text: String,
    model_text: String,
    os_open_label: String,
    cells: Vec<CounterCell>,
    last_cells: Option<Vec<CounterCell>>,
    restore_path: String,
    strength: CleaningStrength,
    group: CleaningGroup,
    count_text: String,
    min_text: String,
    max_text: String,
    nozzle_after: bool,
    auto_status: String,
    notify_enabled: bool,
    notify_token: String,
    notify_chat_id: String,
    notify_message: String,
    // OS
    os_customer: String,
    os_phone: String,
    os_kind: DeviceKind,
    os_code: String,
    os_serial: String,
    os_description: String,
    os_defect: String,
    os_service: String,
    os_value: String,
    os_paid: String,
    os_due_date: String,
    os_status: OrderStatus,
    os_notes: String,
    os_search_text: String,
    os_finance_number: String,
    os_finance_paid: String,
    os_finance_due: String,
    os_results: String,
    os_stats: String,
    os_stats_key: (String, String, String, String),
    supabase_email: String,
    supabase_password: String,
    supabase_status: String,
    // registro / progresso
    log_lines: Vec<String>,
    status: String,
    progress_text: String,
    dialogs: VecDeque<Dialog>,
    tx: mpsc::Sender<Event>,
    rx: mpsc::Receiver<Event>,
    cancel: Arc<AtomicBool>,
    cancellable: bool,
    close_after_done: bool,
    started: bool,
    /// Primeiro quadro desenhado: apaga o marcador de inicialização
    /// (`startup`), provando que a interface moderna abriu sem crash.
    first_frame_done: bool,
    // atualização automática (ao abrir e a cada 15 minutos, sem confirmar)
    opened_at: Instant,
    update_schedule: AutoUpdateSchedule,
    /// Versão nova encontrada durante uma operação: instala ao ficar ocioso.
    pending_auto_update: Option<Release>,
    /// Tag já instalada, aguardando ficar ocioso para reiniciar sozinho.
    installed_update: Option<String>,
    /// Reinício automático falhou/preservação falhou: não repetir a cada quadro.
    update_restart_blocked: bool,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        cc.egui_ctx.set_visuals(theme());
        cc.egui_ctx.style_mut(|style| {
            style.spacing.item_spacing = egui::vec2(10.0, 8.0);
            style.spacing.button_padding = egui::vec2(14.0, 8.0);
            style.spacing.interact_size.y = 34.0;
            style.text_styles.insert(
                egui::TextStyle::Heading,
                FontId::new(22.0, FontFamily::Proportional),
            );
            style.text_styles.insert(
                egui::TextStyle::Body,
                FontId::new(15.0, FontFamily::Proportional),
            );
            style.text_styles.insert(
                egui::TextStyle::Button,
                FontId::new(15.0, FontFamily::Proportional),
            );
            style.text_styles.insert(
                egui::TextStyle::Small,
                FontId::new(12.5, FontFamily::Proportional),
            );
            style.text_styles.insert(
                egui::TextStyle::Monospace,
                FontId::new(13.0, FontFamily::Monospace),
            );
        });
        let logo = cc.egui_ctx.load_texture(
            "logo-reprint",
            egui::ColorImage::from_rgba_unmultiplied([128, 128], &logo_rgba()),
            TextureOptions::LINEAR,
        );
        let (tx, rx) = mpsc::channel();
        let mut app = Self {
            state: GuiState::default(),
            tab: Tab::Almofadas,
            logo,
            models: modeldb::all_model_names(),
            devices: Vec::new(),
            selected: None,
            conn_usb: true,
            ip_text: String::new(),
            model_text: String::new(),
            os_open_label: "Cadastrar cliente/OS".to_string(),
            cells: Vec::new(),
            last_cells: None,
            restore_path: String::new(),
            strength: CleaningStrength::Fraca,
            group: CleaningGroup::Todas,
            count_text: "3".to_string(),
            min_text: "90".to_string(),
            max_text: "120".to_string(),
            nozzle_after: true,
            auto_status: String::new(),
            notify_enabled: false,
            notify_token: String::new(),
            notify_chat_id: String::new(),
            notify_message: crate::notify::DEFAULT_TELEGRAM_MESSAGE.to_string(),
            os_customer: String::new(),
            os_phone: String::new(),
            os_kind: DeviceKind::Impressora,
            os_code: String::new(),
            os_serial: String::new(),
            os_description: String::new(),
            os_defect: String::new(),
            os_service: String::new(),
            os_value: String::new(),
            os_paid: String::new(),
            os_due_date: String::new(),
            os_status: OrderStatus::Aberta,
            os_notes: String::new(),
            os_search_text: String::new(),
            os_finance_number: String::new(),
            os_finance_paid: String::new(),
            os_finance_due: String::new(),
            os_results: String::new(),
            os_stats: String::new(),
            os_stats_key: Default::default(),
            supabase_email: String::new(),
            supabase_password: String::new(),
            supabase_status: String::new(),
            log_lines: Vec::new(),
            status: "Pronto.".to_string(),
            progress_text: String::new(),
            dialogs: VecDeque::new(),
            tx,
            rx,
            cancel: Arc::new(AtomicBool::new(false)),
            cancellable: false,
            close_after_done: false,
            started: false,
            first_frame_done: false,
            opened_at: Instant::now(),
            update_schedule: AutoUpdateSchedule::new(),
            pending_auto_update: None,
            installed_update: None,
            update_restart_blocked: false,
        };
        // Preenche com a configuração local já salva (token mascarado).
        if let Some(config) = crate::notify::load_config(&data_folder()) {
            app.notify_enabled = config.enabled;
            app.notify_token = config.telegram_token;
            app.notify_chat_id = config.telegram_chat_id;
            if !config.telegram_message.trim().is_empty() {
                app.notify_message = config.telegram_message;
            }
        }
        if let Some(info) = crate::supabase::session_info(&data_folder()) {
            app.supabase_email = info.email;
        }
        app.supabase_status = app.supabase_status_text();
        app.log(&format!(
            "Base de modelos: {} modelos conhecidos, {} com reset disponível.",
            modeldb::count(),
            modeldb::writable_count()
        ));
        app.log(&format!(
            "Backups e registros ficam em: {}",
            data_folder().display()
        ));
        app.os_list_all();
        // Rascunho de OS preservado antes do reinício automático pós-
        // atualização: restaura o texto e apaga o arquivo temporário.
        if let Some(draft) = os_store::take_draft(&data_folder()) {
            if !draft.is_empty() {
                app.os_customer = draft.customer;
                app.os_phone = draft.phone;
                app.os_kind = draft.kind;
                app.os_code = draft.code;
                app.os_serial = draft.serial;
                app.os_description = draft.description;
                app.os_defect = draft.defect;
                app.os_service = draft.service;
                app.os_value = draft.value;
                app.os_paid = draft.paid;
                app.os_due_date = draft.due_date;
                app.os_status = draft.status;
                app.os_notes = draft.notes;
                app.os_search_text = draft.search;
                app.os_stats_key = Default::default();
                app.refresh_os_panel();
                app.log("Formulário de OS restaurado após a atualização automática.");
            }
        }
        app
    }

    fn log(&mut self, msg: &str) {
        let line = format!("[{}] {}", clock_hms(), msg);
        append_log_file(&data_folder(), &format!("{} {}", timestamp(), line));
        self.log_lines.push(line);
        if self.log_lines.len() > 4000 {
            self.log_lines.drain(..1000);
        }
    }

    fn selected_device(&self) -> Option<DeviceEntry> {
        self.selected.and_then(|i| self.devices.get(i).cloned())
    }

    fn current_read_key(&self) -> Option<String> {
        self.selected_device()
            .map(|dev| read_key(&dev, &self.state.model))
    }

    /// Mantém `GuiState` em sincronia com os campos; trocar impressora ou
    /// modelo invalida a leitura anterior (trava do botão Zerar).
    fn sync_state(&mut self) {
        if self.model_text != self.state.model {
            self.state.model = self.model_text.clone();
            let key = self.current_read_key();
            if self.state.last_read_key.as_deref() != key.as_deref() {
                self.state.invalidate_read();
            }
        }
        self.state.has_device = self.selected_device().is_some();
    }

    fn clear_counters(&mut self) {
        self.cells.clear();
        self.last_cells = None;
        self.state.invalidate_read();
    }

    fn begin_busy(&mut self, what: &str, cancellable: bool) {
        self.state.busy = true;
        self.state.busy_what = what.to_string();
        self.cancellable = cancellable;
        self.cancel.store(false, Ordering::Relaxed);
        self.status = format!("{what}...");
        self.progress_text.clear();
    }

    fn end_busy(&mut self, ctx: &egui::Context) {
        self.state.busy = false;
        self.cancellable = false;
        self.status = "Pronto.".to_string();
        self.progress_text.clear();
        if self.close_after_done {
            ctx.send_viewport_cmd(ViewportCommand::Close);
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
                self.model_text = model;
            }
            // Fluxo guiado sem bloquear: preenche a OS e oferece o cadastro;
            // se o serial já é conhecido, mostra cliente e histórico.
            self.fill_os_from_selected_device();
        }
        self.sync_state();
    }

    fn search(&mut self) {
        let usb = self.conn_usb;
        self.devices.clear();
        self.selected = None;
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
        let ip = match parse_ip(&self.ip_text) {
            Ok(ip) => ip,
            Err(e) => {
                self.dialogs.push_back(Dialog::info("IP", e));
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

    fn counter_op(&mut self, kind: &'static str) {
        let Some(dev) = self.selected_device() else {
            return;
        };
        let Some((spec, name)) = self.state.spec() else {
            return;
        };
        if kind == "reset" {
            let detected = dev.model_name();
            if !detected.is_empty()
                && modeldb::find(&detected).map(|(s, _)| s as *const _) != Some(spec as *const _)
            {
                self.dialogs.push_back(Dialog::confirm(
                    "Modelo diferente",
                    format!(
                        "A impressora se identificou como \"{detected}\", mas o modelo escolhido é \"{name}\", que usa outros endereços.\n\nGravar com o modelo errado pode alterar outros ajustes da impressora. Continuar mesmo assim?"
                    ),
                    "Continuar",
                    "Cancelar",
                    Pending::ResetAfterMismatch { dev, spec, name },
                ));
                return;
            }
            self.confirm_reset(dev, spec, name);
            return;
        }
        if kind == "dump" {
            self.dialogs.push_back(Dialog::confirm(
                "Dump da EEPROM",
                "Salvar um dump de diagnóstico da EEPROM (somente leitura, nada é gravado na impressora)?\n\nPara descobrir onde ficam os contadores de nível de tinta: salve um dump ANTES de resetar o nível pelo painel, resete, salve outro DEPOIS e compare os arquivos.",
                "Salvar dump",
                "Cancelar",
                Pending::Counter {
                    dev,
                    spec,
                    name,
                    kind,
                },
            ));
            return;
        }
        self.start_counter_op(dev, spec, name, kind);
    }

    fn confirm_reset(&mut self, dev: DeviceEntry, spec: &'static ModelSpec, name: String) {
        self.dialogs.push_back(Dialog::confirm(
            "Confirmar reset",
            format!(
                "Isto vai zerar os contadores de tinta descartada da impressora EPSON {name}.\n\n• Zerar o contador NÃO esvazia as almofadas. Se elas estiverem cheias, troque-as ou instale um reservatório externo, senão a tinta pode vazar.\n• Um backup dos valores atuais será salvo antes da gravação.\n• Não desligue a impressora nem o cabo durante o processo.\n\nContinuar?"
            ),
            "Zerar contadores",
            "Cancelar",
            Pending::Counter {
                dev,
                spec,
                name,
                kind: "reset",
            },
        ));
    }

    fn start_counter_op(
        &mut self,
        mut dev: DeviceEntry,
        spec: &'static ModelSpec,
        name: String,
        kind: &'static str,
    ) {
        let key = read_key(&dev, &name);
        let title = match kind {
            "read" => "Lendo contadores",
            "reset" => "Zerando contadores",
            _ => "Lendo EEPROM",
        };
        self.log(&format!("--- {title} ({name}) ---"));
        self.spawn(title, false, move |tx, _cancel| {
            let log_tx = tx.clone();
            let log = move |m: String| {
                let _ = log_tx.send(Event::Log(m));
            };
            let mut io = TargetIo::new(dev.clone(), Some(tx.clone()));
            let result = match io.ctrl(&log) {
                Ok(channel) => match kind {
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
        let typed = self.restore_path.trim().to_string();
        let path = if typed.is_empty() {
            match open_file_dialog(0) {
                Some(path) => path,
                None => return,
            }
        } else {
            PathBuf::from(typed)
        };
        let head = std::fs::read_to_string(&path)
            .map(|text| text.lines().take(4).collect::<Vec<_>>().join("\n"))
            .unwrap_or_default();
        self.dialogs.push_back(Dialog::confirm(
            "Restaurar backup",
            format!("Gravar na impressora ({name}) os valores deste backup?\n\n{head}"),
            "Restaurar",
            "Cancelar",
            Pending::Restore { dev, spec, path },
        ));
    }

    fn start_restore(&mut self, dev: DeviceEntry, spec: &'static ModelSpec, path: PathBuf) {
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

    fn save_reading(&mut self) {
        if let (Some(dev), Some(cells)) = (self.selected_device(), self.last_cells.clone()) {
            let name = self
                .state
                .spec()
                .map(|(_, n)| n)
                .unwrap_or_else(|| self.state.model.clone());
            match service::save_backup(&data_folder(), &name, &dev, &cells, "leitura", &timestamp())
            {
                Ok(file) => {
                    self.log(&format!("Leitura salva em {}", file.display()));
                    self.status = "Leitura salva.".to_string();
                }
                Err(e) => {
                    self.dialogs
                        .push_back(Dialog::info("Salvar leitura", e.to_string()));
                }
            }
        }
    }

    fn nozzle(&mut self) {
        let Some(dev) = self.selected_device() else {
            return;
        };
        self.dialogs.push_back(Dialog::confirm(
            "Teste de bicos",
            "Coloque uma folha A4 na impressora.\n\nImprimir o teste de bicos agora?",
            "Imprimir",
            "Cancelar",
            Pending::Nozzle { dev },
        ));
    }

    fn clean(&mut self, automatic: bool) {
        let Some(dev) = self.selected_device() else {
            return;
        };
        let strength = self.strength;
        let group = self.group;
        let plan = if automatic {
            let parsed = (|| -> Result<CleaningPlan, String> {
                Ok(CleaningPlan {
                    strength,
                    group,
                    count: parse_u32_field(&self.count_text, "Quantidade")?,
                    min_interval_secs: parse_u32_field(&self.min_text, "Intervalo mínimo")?,
                    max_interval_secs: parse_u32_field(&self.max_text, "Intervalo máximo")?,
                    nozzle_after: self.nozzle_after,
                })
            })();
            match parsed {
                Ok(plan) => plan,
                Err(e) => {
                    self.dialogs
                        .push_back(Dialog::info("Limpezas automáticas", e));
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
        let title = if automatic {
            "Limpezas automáticas"
        } else {
            "Limpeza da cabeça"
        };
        if let Err(e) = validate_cleaning_plan(&plan) {
            self.dialogs.push_back(Dialog::info(title, e));
            return;
        }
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
        let text = if plan.needs_power_checklist() {
            power_checklist_text(&intro)
        } else {
            format!("{intro}\n\nVocê pode parar a qualquer momento.")
        };
        self.dialogs.push_back(Dialog::confirm(
            title,
            text,
            "Iniciar limpeza",
            "Cancelar",
            Pending::Clean {
                dev,
                plan,
                automatic,
            },
        ));
    }

    fn start_head(&mut self, dev: DeviceEntry, plan: Option<CleaningPlan>, automatic: bool) {
        let title = match &plan {
            None => {
                self.log("--- Teste de bicos ---");
                "Teste de bicos"
            }
            Some(plan) => {
                let title = if automatic {
                    "Limpezas automáticas"
                } else {
                    "Limpeza da cabeça"
                };
                self.log(&format!(
                    "--- {title}: {} vez(es), força {}, {} ---",
                    plan.count,
                    plan.strength.name_pt(),
                    plan.group.name_pt()
                ));
                title
            }
        };
        self.spawn(title, true, move |tx, cancel| {
            run_head_worker(tx, cancel, dev, plan);
        });
    }

    fn stop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.log("Parando... (a limpeza já enviada termina na impressora; o programa não envia as próximas)");
        self.auto_status = "Parando...".to_string();
    }

    fn elapsed_secs(&self) -> u64 {
        self.opened_at.elapsed().as_secs()
    }

    /// Botão manual "Buscar atualização": procura e, havendo versão nova,
    /// pede confirmação no diálogo (a automática instala sem confirmar).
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
    /// separada e sem marcar o programa como ocupado: não trava a tela nem
    /// interrompe operação nenhuma. Erro/sem versão nova: só registro.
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

    /// Instala a versão nova encontrada durante uma operação, assim que o
    /// programa ficar ocioso e sem diálogo aguardando confirmação.
    fn maybe_install_pending(&mut self) {
        if self.state.busy || !self.dialogs.is_empty() {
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
            customer: self.os_customer.clone(),
            phone: self.os_phone.clone(),
            kind: self.os_kind,
            code: self.os_code.clone(),
            serial: self.os_serial.clone(),
            description: self.os_description.clone(),
            defect: self.os_defect.clone(),
            service: self.os_service.clone(),
            value: self.os_value.clone(),
            paid: self.os_paid.clone(),
            due_date: self.os_due_date.clone(),
            status: self.os_status,
            notes: self.os_notes.clone(),
            search: self.os_search_text.clone(),
        }
    }

    /// Reinicia sozinho, sem confirmação e de forma discreta, já na versão
    /// instalada. Nunca no meio de operação/limpeza nem com diálogo de
    /// segurança aberto: nesses casos aguarda ficar ocioso. Formulário de
    /// OS não salvo é preservado em arquivo local e restaurado ao reabrir;
    /// se não der para preservar, o reinício aguarda.
    fn maybe_restart_after_update(&mut self, ctx: &egui::Context) {
        if self.update_restart_blocked {
            return;
        }
        let Some(tag) = self.installed_update.clone() else {
            return;
        };
        let draft = self.os_draft();
        let unsaved = !draft.is_empty();
        let mut preserved = !unsaved;
        if unsaved && !self.state.busy && self.dialogs.is_empty() {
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
        match update::decide_restart(
            self.state.busy,
            !self.dialogs.is_empty(),
            unsaved,
            preserved,
        ) {
            RestartDecision::RestartNow => {
                self.log(&format!(
                    "Atualizado para {tag}. Reiniciando automaticamente..."
                ));
                self.installed_update = None;
                // O processo novo aguarda este sair (pid + mutex, ver
                // `startup`) antes de criar janela/contexto OpenGL.
                match std::env::current_exe().and_then(|exe| {
                    std::process::Command::new(exe)
                        .args(crate::startup::restart_args(std::process::id()))
                        .spawn()
                }) {
                    Ok(_) => ctx.send_viewport_cmd(ViewportCommand::Close),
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

    /// Banner discreto só enquanto o reinício automático aguarda o
    /// programa ficar ocioso (sem botão: ele reinicia sozinho).
    fn update_banner_ui(&mut self, ui: &mut egui::Ui, _ctx: &egui::Context) {
        let Some(tag) = self.installed_update.clone() else {
            return;
        };
        Frame::new()
            .fill(BLUE_SOFT)
            .stroke(Stroke::new(1.0_f32, BLUE))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin::symmetric(14, 10))
            .show(ui, |ui| {
                ui.label(
                    RichText::new(format!(
                        "Atualizado para {tag}. O programa reinicia sozinho ao ficar ocioso."
                    ))
                    .strong()
                    .color(INK),
                );
            });
        ui.add_space(12.0);
    }

    /// Salva token/chat ID/mensagem dos campos no arquivo privado local.
    /// Nunca registra os valores no log.
    fn save_notify_from_fields(&mut self) -> Result<(), String> {
        crate::notify::save_telegram_config(
            &data_folder(),
            self.notify_enabled,
            &self.notify_token,
            &self.notify_chat_id,
            &self.notify_message,
        )
        .map(|_| ())
        .map_err(|e| format!("não consegui salvar a notificação: {e}"))
    }

    fn notify_toggle_changed(&mut self) {
        match self.save_notify_from_fields() {
            Ok(()) => self.log(if self.notify_enabled {
                "Notificação no Telegram ao terminar a limpeza: ligada (configuração local)."
            } else {
                "Notificação no Telegram ao terminar a limpeza: desligada."
            }),
            Err(e) => self.dialogs.push_back(Dialog::info("Notificação", e)),
        }
    }

    fn notify_save(&mut self) {
        match self.save_notify_from_fields() {
            Ok(()) => {
                self.log("Configuração de notificação salva localmente.");
                self.dialogs.push_back(Dialog::info(
                    "Notificação",
                    "Notificação salva neste computador. Use 'Testar notificação' para conferir.",
                ));
            }
            Err(e) => self.dialogs.push_back(Dialog::info("Notificação", e)),
        }
    }

    fn notify_test(&mut self) {
        if let Err(e) = self.save_notify_from_fields() {
            self.dialogs.push_back(Dialog::info("Notificação", e));
            return;
        }
        let model = self
            .selected_device()
            .map(|d| d.model_name())
            .filter(|m| !m.is_empty())
            .unwrap_or_else(|| self.model_text.clone());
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

    fn os_today_text(&self) -> String {
        let p = now_parts();
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            p.year, p.month, p.day, p.hour, p.minute, p.second
        )
    }

    fn refresh_os_panel(&mut self) {
        let key = (
            self.os_customer.clone(),
            self.os_phone.clone(),
            self.os_code.clone(),
            self.os_serial.clone(),
        );
        if key == self.os_stats_key && !self.os_stats.is_empty() {
            return;
        }
        self.os_stats_key = key;
        let stats = os_store::load(&data_folder())
            .map(|db| {
                os_store::return_stats(
                    &db,
                    &self.os_customer,
                    &self.os_phone,
                    &self.os_code,
                    &self.os_serial,
                )
            })
            .unwrap_or(os_store::ReturnStats {
                customer_orders: 0,
                device_orders: 0,
            });
        let customer_text = if self.os_customer.trim().is_empty() {
            "Cliente: —".to_string()
        } else {
            format!(
                "Cliente {}: {} OS anterior(es) — já voltou {} vez(es)",
                self.os_customer.trim(),
                stats.customer_orders,
                stats.customer_orders
            )
        };
        self.os_stats = format!(
            "{customer_text}\nEste dispositivo: {} OS anterior(es) — retorno {} vez(es)",
            stats.device_orders, stats.device_orders
        );
    }

    fn fill_os_from_selected_device(&mut self) {
        let Some(dev) = self.selected_device() else {
            return;
        };
        let serial = dev.serial().unwrap_or_default();
        let model = dev.model_name();
        self.os_kind = DeviceKind::Impressora;
        if !serial.is_empty() {
            self.os_serial = serial.clone();
        }
        if !model.is_empty() {
            self.os_description = format!("Epson {model}");
        }
        let db = os_store::load(&data_folder()).unwrap_or_default();
        if let Some(device) = os_store::device_by_serial(&db, &serial).cloned() {
            self.os_customer = device.customer.name.clone();
            self.os_phone = device.customer.phone.clone();
            self.os_code = device.code.clone();
            if !device.description.is_empty() {
                self.os_description = device.description.clone();
            }
            self.os_open_label = "Ver cliente/OS".to_string();
            let history = os_store::history_by_serial(&db.orders, &serial);
            self.os_results = format!(
                "Cliente conhecido: {}\n\n{}",
                device.customer.name,
                os_store::format_orders(&history)
            );
            self.log("Serial já conhecido no cadastro local de OS.");
        } else {
            self.os_open_label = "Cadastrar cliente/OS".to_string();
            if !serial.is_empty() {
                self.os_results = "Impressora ainda não cadastrada. Confira o nome do cliente na aba OS e salve a ordem de serviço antes do procedimento, se quiser.".to_string();
            }
        }
        self.os_stats_key = Default::default();
        self.refresh_os_panel();
    }

    fn os_list_all(&mut self) {
        match os_store::load(&data_folder()) {
            Ok(db) => {
                let orders = os_store::search_orders(&db.orders, "");
                self.os_results = os_store::format_orders(&orders);
            }
            Err(e) => {
                self.os_results = format!("Erro ao ler o banco local: {e}");
            }
        }
        self.os_stats_key = Default::default();
        self.refresh_os_panel();
    }

    fn os_search(&mut self) {
        match os_store::load(&data_folder()) {
            Ok(db) => {
                let orders = os_store::search_orders(&db.orders, &self.os_search_text);
                self.os_results = os_store::format_orders(&orders);
            }
            Err(e) => self.dialogs.push_back(Dialog::info("OS", e.to_string())),
        }
        self.os_stats_key = Default::default();
        self.refresh_os_panel();
    }

    fn os_history(&mut self) {
        match os_store::load(&data_folder()) {
            Ok(db) => {
                let orders = if self.os_code.trim().is_empty() {
                    os_store::history_by_serial(&db.orders, &self.os_serial)
                } else {
                    os_store::history_by_device_code(&db.orders, &self.os_code)
                };
                self.os_results = os_store::format_orders(&orders);
            }
            Err(e) => self.dialogs.push_back(Dialog::info("OS", e.to_string())),
        }
        self.os_stats_key = Default::default();
        self.refresh_os_panel();
    }

    fn os_customer_from_form(&self) -> Customer {
        Customer {
            name: self.os_customer.clone(),
            phone: self.os_phone.clone(),
        }
    }

    fn os_register(&mut self) {
        let result = os_store::register_customer_device(
            &data_folder(),
            NewDevice {
                customer: self.os_customer_from_form(),
                kind: self.os_kind,
                serial: self.os_serial.clone(),
                description: self.os_description.clone(),
                code: self.os_code.clone(),
            },
        );
        match result {
            Ok(device) => {
                self.os_code = device.code.clone();
                self.log("Cliente/dispositivo cadastrado no banco local de OS.");
                self.dialogs.push_back(Dialog::info(
                    "Cadastro de cliente/OS",
                    format!(
                        "Cliente cadastrado: {}\nDispositivo: {} — {}\nCódigo/serial: {}",
                        device.customer.name,
                        device.kind.as_str(),
                        device.description,
                        device.code
                    ),
                ));
                self.os_history();
            }
            Err(e) => self
                .dialogs
                .push_back(Dialog::info("Cadastro de cliente/OS", e)),
        }
        self.os_stats_key = Default::default();
        self.refresh_os_panel();
    }

    fn os_save(&mut self) {
        let value = match os_store::parse_money_cents(&self.os_value) {
            Ok(value) => value,
            Err(e) => {
                self.dialogs.push_back(Dialog::info("OS", e));
                return;
            }
        };
        let paid = match os_store::parse_money_cents(&self.os_paid) {
            Ok(paid) => paid,
            Err(e) => {
                self.dialogs.push_back(Dialog::info("OS", e));
                return;
            }
        };
        let result = os_store::append_order(
            &data_folder(),
            NewServiceOrder {
                created_at: self.os_today_text(),
                customer: self.os_customer_from_form(),
                printer: Printer {
                    serial: self.os_serial.clone(),
                    model: self.os_description.clone(),
                },
                device_kind: self.os_kind,
                device_code: self.os_code.clone(),
                device_description: self.os_description.clone(),
                reported_defect: self.os_defect.clone(),
                service_done: self.os_service.clone(),
                value_cents: value,
                paid_cents: paid,
                due_date: self.os_due_date.clone(),
                status: self.os_status,
                notes: self.os_notes.clone(),
            },
        );
        match result {
            Ok(order) => {
                self.os_code = order.device.code.clone();
                self.log(&format!("OS nº {} salva no banco local.", order.number));
                self.dialogs.push_back(Dialog::info(
                    "Ordem de serviço",
                    format!(
                        "OS nº {} salva para {}.\nDispositivo: {} ({})",
                        order.number,
                        order.customer.name,
                        order.device.description,
                        order.device.code
                    ),
                ));
                self.os_defect.clear();
                self.os_service.clear();
                self.os_value.clear();
                self.os_paid.clear();
                self.os_due_date.clear();
                self.os_notes.clear();
                self.supabase_auto_sync();
                self.os_history();
            }
            Err(e) => self.dialogs.push_back(Dialog::info("OS", e)),
        }
        self.os_stats_key = Default::default();
        self.refresh_os_panel();
    }

    /// Atualiza pago/vencimento de uma OS já salva e regenera a exportação.
    fn os_update_finance(&mut self) {
        let number: u64 = match self.os_finance_number.trim().parse() {
            Ok(number) if number > 0 => number,
            _ => {
                self.dialogs.push_back(Dialog::info(
                    "Finanças",
                    "Informe o número da OS que você quer atualizar.",
                ));
                return;
            }
        };
        let paid = match os_store::parse_money_cents(&self.os_finance_paid) {
            Ok(paid) => paid,
            Err(e) => {
                self.dialogs.push_back(Dialog::info("Finanças", e));
                return;
            }
        };
        match os_store::update_order_finance(
            &data_folder(),
            number,
            paid,
            &self.os_finance_due,
            &self.os_today_text(),
        ) {
            Ok(order) => {
                self.log(&format!(
                    "Cobrança da OS nº {} atualizada; finanças exportadas.",
                    order.number
                ));
                self.dialogs.push_back(Dialog::info(
                    "Finanças",
                    format!(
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
                ));
                self.supabase_auto_sync();
                self.os_search_text = order.number.to_string();
                self.os_search();
            }
            Err(e) => self.dialogs.push_back(Dialog::info("Finanças", e)),
        }
        self.os_stats_key = Default::default();
        self.refresh_os_panel();
    }

    fn supabase_status_text(&self) -> String {
        match crate::supabase::session_info(&data_folder()) {
            Some(info) if info.last_sync_at.is_empty() => {
                format!("Conectado como {}. Ainda não sincronizou.", info.email)
            }
            Some(info) => format!(
                "Conectado como {}. Última sincronização: {}.",
                info.email, info.last_sync_at
            ),
            None => {
                "Não conectado. Entre uma vez para sincronizar as OS automaticamente.".to_string()
            }
        }
    }

    /// Sincronização automática em segundo plano (ao abrir, salvar OS e
    /// atualizar cobrança). Sem login, não faz nada; com erro, só registra
    /// e a próxima tentativa reenvia tudo (upsert idempotente).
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

    fn supabase_login(&mut self) {
        let email = self.supabase_email.clone();
        let password = std::mem::take(&mut self.supabase_password);
        let synced_at = self.os_today_text();
        self.spawn("Entrando no Supabase", false, move |tx, _cancel| {
            let result = crate::supabase::login_and_sync(
                &data_folder(),
                &email,
                &password,
                &synced_at,
            );
            let (text, ok) = match result {
                Ok(report) => (
                    format!(
                        "Supabase conectado como {}. {} OS sincronizada(s). A partir de agora, salvar ou atualizar uma OS sincroniza sozinho.",
                        report.email, report.orders
                    ),
                    true,
                ),
                Err(e) => (e, false),
            };
            let _ = tx.send(Event::Message {
                title: "Supabase".to_string(),
                text,
                ok,
                show_dialog: true,
            });
        });
    }

    fn supabase_sync_now(&mut self) {
        let synced_at = self.os_today_text();
        self.spawn("Sincronizando com o Supabase", false, move |tx, _cancel| {
            let result = crate::supabase::sync_now(&data_folder(), &synced_at);
            let (text, ok) = match result {
                Ok(report) => (
                    format!(
                        "Supabase sincronizado: {} OS de {}.",
                        report.orders, report.email
                    ),
                    true,
                ),
                Err(e) => (e, false),
            };
            let _ = tx.send(Event::Message {
                title: "Supabase".to_string(),
                text,
                ok,
                show_dialog: true,
            });
        });
    }

    /// Gera `financas_reprint.json` para enviar ao Muse/WhatsApp e alimentar
    /// o espaço de finanças no celular.
    fn os_export_finance(&mut self) {
        let p = now_parts();
        let today = format!("{:04}-{:02}-{:02}", p.year, p.month, p.day);
        match os_store::export_finance(&data_folder(), &self.os_today_text(), &today) {
            Ok(path) => {
                self.log("Finanças exportadas para o arquivo privado local.");
                self.dialogs.push_back(Dialog::info(
                    "Exportar finanças",
                    format!(
                        "Arquivo gerado:\n{}\n\nEnvie esse arquivo para o Muzi pelo WhatsApp ou pelo Muse para atualizar o espaço de finanças no celular. Ele tem dados de clientes: não publique no GitHub.",
                        path.display()
                    ),
                ));
            }
            Err(e) => self.dialogs.push_back(Dialog::info(
                "Exportar finanças",
                format!("Não consegui exportar as finanças: {e}"),
            )),
        }
    }

    fn os_clear(&mut self) {
        self.os_customer.clear();
        self.os_phone.clear();
        self.os_code.clear();
        self.os_serial.clear();
        self.os_description.clear();
        self.os_defect.clear();
        self.os_service.clear();
        self.os_value.clear();
        self.os_paid.clear();
        self.os_due_date.clear();
        self.os_notes.clear();
        self.os_search_text.clear();
        self.os_finance_number.clear();
        self.os_finance_paid.clear();
        self.os_finance_due.clear();
        self.os_kind = DeviceKind::Impressora;
        self.os_status = OrderStatus::Aberta;
        self.os_open_label = "Cadastrar cliente/OS".to_string();
        self.os_list_all();
    }

    fn handle_event(&mut self, ctx: &egui::Context, event: Event) {
        match event {
            Event::Log(msg) => self.log(&msg),
            Event::Progress(text) => {
                self.status = text.clone();
                self.progress_text = text.clone();
                self.auto_status = text;
            }
            Event::AskSecondPower(reply) => {
                self.dialogs.push_back(Dialog {
                    title: "Segunda power cleaning".to_string(),
                    text: power_checklist_text(
                        "A primeira power cleaning terminou. Antes da segunda, confira visualmente os tanques, a almofada/reservatório e se não apareceu vazamento.",
                    ),
                    kind: DialogKind::SecondPower(reply),
                    confirm_label: "Conferi, fazer a segunda".to_string(),
                    cancel_label: Some("Parar aqui".to_string()),
                });
            }
            Event::Devices {
                list,
                append,
                empty_msg,
            } => {
                if list.is_empty() {
                    self.log(&empty_msg);
                    self.dialogs
                        .push_back(Dialog::info("Impressoras", empty_msg));
                } else {
                    if !append {
                        self.devices.clear();
                    }
                    for dev in list {
                        self.devices.push(dev);
                    }
                    self.selected = Some(self.devices.len() - 1);
                    self.log(&format!(
                        "{} impressora(s) encontrada(s).",
                        self.devices.len()
                    ));
                    self.on_device_changed();
                }
                self.end_busy(ctx);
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
                    self.cells = result.cells.clone();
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
                self.dialogs.push_back(Dialog::info(title, text));
                self.end_busy(ctx);
            }
            Event::Message {
                title,
                text,
                ok: _,
                show_dialog,
            } => {
                self.log(&text);
                self.auto_status = text.clone();
                if title == "Restaurar" {
                    self.clear_counters();
                }
                if title == "Supabase" {
                    self.supabase_status = self.supabase_status_text();
                }
                if show_dialog {
                    self.dialogs.push_back(Dialog::info(title, text));
                }
                self.end_busy(ctx);
            }
            Event::UpdateChecked { result, automatic } => {
                self.update_schedule
                    .finish_check_result(self.elapsed_secs(), result.is_ok());
                if automatic {
                    // Automática: sem confirmação. Ocioso instala já; em
                    // operação aguarda terminar; erro/sem novidade, silêncio
                    // (só registro discreto, tenta no próximo ciclo).
                    let can_install_now = !self.state.busy && self.dialogs.is_empty();
                    match update::decide_auto_update(
                        &result,
                        can_install_now,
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
                            self.dialogs.push_back(Dialog::info(
                                "Atualização",
                                format!(
                                    "Você já está na versão mais recente ({}).",
                                    update::CURRENT_VERSION
                                ),
                            ));
                            self.end_busy(ctx);
                        }
                        Ok(Some(release)) => {
                            self.log(&format!("Nova versão disponível: {}.", release.tag));
                            let text = format!(
                                "Nova versão disponível: {} (atual: {}).\n\nBaixar e instalar agora? O programa confere a integridade do arquivo antes de trocar o executável.",
                                release.tag,
                                update::CURRENT_VERSION
                            );
                            self.end_busy(ctx);
                            self.dialogs.push_back(Dialog {
                                title: "Atualização".to_string(),
                                text,
                                kind: DialogKind::Update(release),
                                confirm_label: "Atualizar agora".to_string(),
                                cancel_label: Some("Depois".to_string()),
                            });
                        }
                        Err(e) => {
                            self.log(&format!("ERRO: {e}"));
                            self.dialogs.push_back(Dialog::info("Atualização", e));
                            self.end_busy(ctx);
                        }
                    }
                }
            }
            Event::UpdateInstalled { result, automatic } => {
                match result {
                    Ok(tag) => {
                        self.log(&format!("Atualizado para {tag}."));
                        self.update_schedule.mark_installed(&tag);
                        // Reinicia sozinho, sem confirmação, assim que
                        // ocioso (automática e manual).
                        let _ = automatic;
                        self.update_restart_blocked = false;
                        self.installed_update = Some(tag);
                    }
                    Err(e) => {
                        if automatic {
                            // Silêncio na tela; tenta de novo no próximo ciclo.
                            self.log(&format!(
                                "Atualização automática não instalada (tenta de novo sozinho mais tarde): {e}"
                            ));
                        } else {
                            self.log(&format!("ERRO: {e}"));
                            self.dialogs.push_back(Dialog::info("Atualização", e));
                        }
                    }
                }
                self.end_busy(ctx);
            }
            Event::Failed(e) => {
                self.log(&format!("ERRO: {e}"));
                self.auto_status = "Parado. Veja o registro.".to_string();
                self.dialogs.push_back(Dialog::info("Reprint OS", e));
                self.end_busy(ctx);
            }
        }
    }

    fn poll_events(&mut self, ctx: &egui::Context) {
        while let Ok(event) = self.rx.try_recv() {
            self.handle_event(ctx, event);
            if self.close_after_done && !self.state.busy {
                break;
            }
        }
    }

    fn run_pending(&mut self, pending: Pending) {
        match pending {
            Pending::Counter {
                dev,
                spec,
                name,
                kind,
            } => self.start_counter_op(dev, spec, name, kind),
            Pending::ResetAfterMismatch { dev, spec, name } => self.confirm_reset(dev, spec, name),
            Pending::Restore { dev, spec, path } => self.start_restore(dev, spec, path),
            Pending::Nozzle { dev } => self.start_head(dev, None, false),
            Pending::Clean {
                dev,
                plan,
                automatic,
            } => self.start_head(dev, Some(plan), automatic),
        }
    }

    fn show_dialog(&mut self, ctx: &egui::Context) {
        let Some(dialog) = self.dialogs.front() else {
            return;
        };
        let title = dialog.title.clone();
        let text = dialog.text.clone();
        let confirm_label = dialog.confirm_label.clone();
        let cancel_label = dialog.cancel_label.clone();
        let mut answer: Option<bool> = None;
        let response = Modal::new(Id::new("reprint-dialog"))
            .backdrop_color(Color32::from_black_alpha(110))
            .frame(
                Frame::new()
                    .fill(WHITE)
                    .stroke(Stroke::new(1.0_f32, CARD_BORDER))
                    .corner_radius(CornerRadius::same(16))
                    .inner_margin(Margin::same(20))
                    .shadow(Shadow {
                        offset: [0, 8],
                        blur: 24,
                        spread: 0,
                        color: Color32::from_black_alpha(64),
                    }),
            )
            .show(ctx, |ui| {
                ui.set_width(520.0);
                ui.label(RichText::new(&title).size(19.0).strong().color(INK));
                ui.add_space(6.0);
                ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
                    ui.label(RichText::new(&text).size(15.0).color(INK));
                });
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if primary_button(ui, &confirm_label, true) {
                        answer = Some(true);
                    }
                    if let Some(cancel) = &cancel_label {
                        if secondary_button(ui, cancel, true) {
                            answer = Some(false);
                        }
                    }
                });
            });
        if answer.is_none() && response.backdrop_response.clicked() {
            // Clicar fora nunca confirma nada perigoso: vale como cancelar.
            answer = Some(false);
        }
        if let Some(confirmed) = answer {
            let Some(dialog) = self.dialogs.pop_front() else {
                return;
            };
            match dialog.kind {
                DialogKind::Info => {}
                DialogKind::Confirm(pending) => {
                    if confirmed {
                        self.run_pending(pending);
                    }
                }
                DialogKind::SecondPower(reply) => {
                    let _ = reply.send(confirmed);
                }
                DialogKind::Update(release) => {
                    if confirmed {
                        self.install_update(release, false);
                    }
                }
                DialogKind::CloseWhileBusy => {
                    if confirmed {
                        self.cancel.store(true, Ordering::Relaxed);
                        self.close_after_done = true;
                        self.log("Fechando quando a operação terminar...");
                    }
                }
            }
        }
    }

    fn nav_item(&mut self, ui: &mut egui::Ui, tab: Tab, icon: &str, label: &str) {
        let selected = self.tab == tab;
        let button = egui::Button::new(
            RichText::new(format!("{icon}   {label}"))
                .size(15.5)
                .strong()
                .color(if selected {
                    WHITE
                } else {
                    Color32::from_rgb(0xC9, 0xD8, 0xEA)
                }),
        )
        .fill(if selected {
            BLUE
        } else {
            Color32::from_rgb(0x14, 0x14, 0x14)
        })
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(12))
        .min_size(egui::vec2(ui.available_width(), 42.0));
        if ui.add(button).clicked() {
            self.tab = tab;
        }
    }

    fn sidebar_ui(&mut self, ui: &mut egui::Ui) {
        ui.vertical_centered(|ui| {
            ui.add(
                egui::Image::new((self.logo.id(), egui::vec2(86.0, 86.0)))
                    .corner_radius(CornerRadius::same(20)),
            );
            ui.add_space(6.0);
            ui.label(RichText::new("Reprint OS").size(25.0).strong().color(WHITE));
            ui.label(
                RichText::new("Sistema Reprint")
                    .size(13.5)
                    .color(Color32::from_rgb(0xC9, 0xD8, 0xEA)),
            );
        });
        ui.add_space(18.0);
        self.nav_item(ui, Tab::Almofadas, "◉", "Almofadas");
        self.nav_item(ui, Tab::Cabeca, "▦", "Cabeça");
        self.nav_item(ui, Tab::Os, "▤", "Ordens de serviço");
        self.nav_item(ui, Tab::Registro, "☰", "Registro");
        ui.add_space(10.0);
        ui.separator();
        ui.add_space(10.0);
        // Ícone de informação: abre o painel da impressora/modelo/serial.
        self.nav_item(ui, Tab::Informacoes, "ⓘ", "Informações");
        ui.add_space(18.0);
        if header_button(ui, "Como usar") {
            self.dialogs.push_back(Dialog::info(
                "Como usar",
                "1. Clique no ícone de informações (i) na lateral, escolha USB ou Rede e clique em 'Procurar impressoras'.\n   • Rede: se a impressora não aparecer, digite o IP dela.\n   • Alguns modelos (ex.: L3250, L3260) só aceitam o reset por USB.\n\n2. Confira o modelo no painel de informações. Ele é preenchido automaticamente; você pode escolher outro da lista.\n\n3. Em Almofadas, clique em '1) Ler contadores'. Confira a coluna Situação.\n\n4. Clique em '2) Zerar contadores'. Um backup é salvo antes; depois, desligue e ligue a impressora.\n\nCabeça de impressão (qualquer Epson, mesmo fora da base):\n   • 'Imprimir teste de bicos' imprime o padrão de verificação (precisa de papel).\n   • 'Limpar cabeça' faz uma limpeza na força e grupo escolhidos.\n   • 'Limpezas automáticas' repete a limpeza fraca com intervalo entre elas e pode imprimir o teste no final.\n\nOS (ordens de serviço): ao selecionar uma impressora, o botão 'Cadastrar cliente/OS' preenche serial/modelo e, se o serial já for conhecido, mostra cliente, histórico e retornos. O banco fica só neste computador, em Documentos\\Reprint Reset. Computador/outro equipamento recebe código gerado único. Em Pago/cobrar em você registra quanto o cliente já pagou e o dia de cobrar o saldo; Exportar finanças gera financas_reprint.json para enviar ao Muzi e atualizar o espaço de finanças no celular.\n\nDica: feche o 'EPSON Status Monitor' e não imprima nada durante o processo.",
            ));
        }
        if header_button(ui, "Sobre") {
            self.dialogs.push_back(Dialog::info(
                "Sobre",
                format!(
                    "Reprint OS {} (Rust)\n\nSistema Reprint para assistência de impressoras e computadores: contadores de almofadas, cabeça de impressão e ordens de serviço.\n\nBase de modelos: projeto reinkpy.\nLicença: GNU AGPL 3.0 ou posterior. Este programa é software livre e vem SEM GARANTIA. Quem distribuir o programa deve disponibilizar também o código-fonte.\n\nNão é um produto da Seiko Epson Corporation.",
                    update::CURRENT_VERSION
                ),
            ));
        }
        ui.add_space(10.0);
        ui.label(
            RichText::new(format!("versão {}", update::CURRENT_VERSION))
                .size(12.5)
                .color(Color32::from_rgb(0x8F, 0xA6, 0xBC)),
        );
    }

    /// Resumo compacto da impressora: mantém o essencial visível sem
    /// poluir a tela; os detalhes ficam no painel de informações (i).
    fn printer_summary_ui(&mut self, ui: &mut egui::Ui) {
        let busy = self.state.busy;
        card().show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                let device = self.selected_device();
                let name = device
                    .as_ref()
                    .map(|d| d.to_string())
                    .unwrap_or_else(|| "Nenhuma impressora selecionada".to_string());
                ui.label(RichText::new("🖨").size(18.0).color(BLUE));
                ui.vertical(|ui| {
                    ui.label(RichText::new(name).strong().color(INK));
                    let model = if self.model_text.trim().is_empty() {
                        "modelo não definido".to_string()
                    } else {
                        format!("Modelo {}", self.model_text.trim())
                    };
                    let serial = device
                        .as_ref()
                        .and_then(|d| d.serial())
                        .unwrap_or_else(|| "não informado".to_string());
                    ui.label(
                        RichText::new(format!("{model}  •  Nº de série: {serial}"))
                            .small()
                            .color(MUTED),
                    );
                });
                if primary_button(ui, "Procurar impressoras", !busy) {
                    self.search();
                }
                if secondary_button(ui, "ⓘ Informações", !busy) {
                    self.tab = Tab::Informacoes;
                }
                let os_label = self.os_open_label.clone();
                if secondary_button(ui, &os_label, !busy) {
                    self.fill_os_from_selected_device();
                    self.tab = Tab::Os;
                }
            });
        });
    }

    fn guided_ui(&mut self, ui: &mut egui::Ui) {
        card().show(ui, |ui| {
            let (headline, next) = self.state.headline();
            ui.label(RichText::new(headline).size(21.0).strong().color(INK));
            ui.label(RichText::new(next).size(14.5).color(MUTED));
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                let steps = [
                    (self.state.has_device, "1", "Impressora"),
                    (self.state.model_ok(), "2", "Modelo"),
                    (self.state.counters_read, "3", "Ação"),
                ];
                for (done, number, label) in steps {
                    let (fill, color) = if done {
                        (BLUE, WHITE)
                    } else {
                        (BLUE_SOFT, INK)
                    };
                    egui::Frame::new()
                        .fill(fill)
                        .corner_radius(CornerRadius::same(16))
                        .inner_margin(Margin::symmetric(12, 5))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(format!(
                                    "{} {label}",
                                    if done { "✔" } else { number }
                                ))
                                .strong()
                                .color(color),
                            );
                        });
                }
            });
            if self.state.busy {
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().color(BLUE));
                    let text = if self.progress_text.is_empty() {
                        format!("{}...", self.state.busy_what)
                    } else {
                        self.progress_text.clone()
                    };
                    ui.label(RichText::new(text).color(INK));
                    if self.cancellable && secondary_button(ui, "Parar", true) {
                        self.stop();
                    }
                });
                ui.add(
                    egui::ProgressBar::new(0.5)
                        .animate(true)
                        .fill(BLUE)
                        .corner_radius(CornerRadius::same(8)),
                );
            }
        });
    }

    fn printer_ui(&mut self, ui: &mut egui::Ui) {
        let busy = self.state.busy;
        card().show(ui, |ui| {
            section_title(ui, "Informações da impressora");
            ui.horizontal_wrapped(|ui| {
                ui.add_enabled_ui(!busy, |ui| {
                    ui.radio_value(&mut self.conn_usb, true, "USB");
                    ui.radio_value(&mut self.conn_usb, false, "Rede (Wi-Fi / cabo)");
                });
                if primary_button(ui, "Procurar impressoras", !busy) {
                    self.search();
                }
            });
            ui.horizontal_wrapped(|ui| {
                let labels: Vec<String> =
                    self.devices.iter().map(|d| d.to_string()).collect();
                let selected_text = self
                    .selected
                    .and_then(|i| labels.get(i).cloned())
                    .unwrap_or_else(|| "Nenhuma impressora selecionada".to_string());
                let mut chosen: Option<usize> = None;
                ui.add_enabled_ui(!busy, |ui| {
                    egui::ComboBox::from_id_salt("device-combo")
                        .selected_text(selected_text)
                        .width(520.0)
                        .show_ui(ui, |ui| {
                            for (i, label) in labels.iter().enumerate() {
                                if ui
                                    .selectable_label(self.selected == Some(i), label)
                                    .clicked()
                                {
                                    chosen = Some(i);
                                }
                            }
                            if labels.is_empty() {
                                ui.label("Nenhuma encontrada ainda.");
                            }
                        });
                });
                if let Some(i) = chosen {
                    if self.selected != Some(i) {
                        self.selected = Some(i);
                        self.on_device_changed();
                    }
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.label("IP manual:");
                let net = !self.conn_usb;
                field(ui, &mut self.ip_text, 180.0, !busy && net);
                if primary_button(ui, "Usar este IP", !busy && net) {
                    self.use_ip();
                }
                let detected = self
                    .selected_device()
                    .map(|d| d.model_name())
                    .unwrap_or_default();
                ui.label(format!(
                    "Detectado: {}",
                    if detected.is_empty() {
                        "—".to_string()
                    } else {
                        format!("EPSON {detected}")
                    }
                ));
            });
            ui.horizontal_wrapped(|ui| {
                ui.label("Modelo usado:");
                field(ui, &mut self.model_text, 200.0, !busy);
                // Combo com busca: filtra a base pelo texto digitado ao lado.
                let filter = self.model_text.trim().to_ascii_uppercase();
                let matches: Vec<&'static str> = self
                    .models
                    .iter()
                    .copied()
                    .filter(|name| {
                        filter.is_empty() || name.to_ascii_uppercase().contains(&filter)
                    })
                    .collect();
                let total = matches.len();
                let mut chosen_model: Option<&'static str> = None;
                ui.add_enabled_ui(!busy, |ui| {
                    egui::ComboBox::from_id_salt("model-combo")
                        .selected_text("Escolher da lista")
                        .width(230.0)
                        .height(340.0)
                        .show_ui(ui, |ui| {
                            for name in matches.iter().take(250) {
                                if ui
                                    .selectable_label(self.model_text == *name, *name)
                                    .clicked()
                                {
                                    chosen_model = Some(name);
                                }
                            }
                            if total > 250 {
                                ui.label(format!(
                                    "… e mais {} modelos. Digite parte do nome no campo ao lado para filtrar.",
                                    total - 250
                                ));
                            }
                            if total == 0 {
                                ui.label("Nenhum modelo com esse texto.");
                            }
                        });
                });
                if let Some(name) = chosen_model {
                    self.model_text = name.to_string();
                }
                ui.label(RichText::new(model_support_text(&self.model_text)).color(MUTED));
            });
            ui.horizontal_wrapped(|ui| {
                let serial = self.selected_device().and_then(|d| d.serial());
                ui.label(format!(
                    "Nº de série: {}",
                    serial.as_deref().unwrap_or("não informado")
                ));
                let os_label = self.os_open_label.clone();
                if primary_button(ui, &os_label, !busy) {
                    self.fill_os_from_selected_device();
                    self.tab = Tab::Os;
                }
                if secondary_button(ui, "Buscar atualização", !busy) {
                    self.check_update();
                }
            });
        });
    }

    fn almofadas_ui(&mut self, ui: &mut egui::Ui) {
        let busy = self.state.busy;
        card().show(ui, |ui| {
            if self.cells.is_empty() {
                ui.label(
                    RichText::new(
                        "Nenhuma leitura ainda. Clique em '1) Ler contadores' para ver os valores e a situação de cada contador.",
                    )
                    .color(MUTED),
                );
            } else {
                egui::Grid::new("counters-grid")
                    .striped(true)
                    .num_columns(5)
                    .spacing(egui::vec2(18.0, 7.0))
                    .show(ui, |ui| {
                        for head in ["Contador", "Valor atual", "Vai virar", "Situação", "Endereço"] {
                            ui.label(RichText::new(head).strong().color(BLUE));
                        }
                        ui.end_row();
                        for cell in &self.cells {
                            ui.label(translate_desc(&cell.desc));
                            ui.label(
                                cell.current
                                    .map(|v| v.to_string())
                                    .unwrap_or_else(|| "não lido".to_string()),
                            );
                            ui.label(cell.reset_value.to_string());
                            ui.label(counter_situation(cell));
                            ui.label(format!("0x{:04X}", cell.addr));
                            ui.end_row();
                        }
                    });
            }
            ui.add_space(8.0);
            let key = self.current_read_key();
            ui.horizontal_wrapped(|ui| {
                if primary_button(ui, "1) Ler contadores", self.state.can_read()) {
                    self.counter_op("read");
                }
                if primary_button(ui, "2) Zerar contadores", self.state.can_reset(key.as_deref()))
                {
                    self.counter_op("reset");
                }
                if secondary_button(ui, "Salvar leitura", !busy && self.last_cells.is_some()) {
                    self.save_reading();
                }
                if secondary_button(ui, "Restaurar backup...", self.state.can_restore()) {
                    self.restore();
                }
                let can_dump = !busy
                    && self.state.has_device
                    && self.state.spec().map(|(s, _)| s.can_read()).unwrap_or(false);
                if secondary_button(ui, "Salvar dump da EEPROM", can_dump) {
                    self.counter_op("dump");
                }
                if secondary_button(ui, "Resetar níveis de tinta...", !busy) {
                    self.log("--- Reset dos níveis de tinta ---");
                    self.log("A impressora não mede a tinta dos tanques: é um contador estimado pelo uso. Encher os tanques não muda o contador; é preciso resetar o nível pelo painel.");
                    self.dialogs.push_back(Dialog::info(
                        "Resetar níveis de tinta",
                        ink_levels_guide_text(),
                    ));
                }
                if secondary_button(ui, "Abrir pasta de backups", !busy) {
                    open_folder(&data_folder());
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.label("Backup a restaurar (caminho, opcional):");
                field(ui, &mut self.restore_path, 420.0, !busy);
                if secondary_button(ui, "Escolher arquivo...", !busy) {
                    if let Some(path) = open_file_dialog(0) {
                        self.restore_path = path.to_string_lossy().to_string();
                    }
                }
            });
            ui.label(
                RichText::new(
                    "Sem caminho, 'Restaurar backup...' abre a janela de escolha de arquivo.",
                )
                .small()
                .color(MUTED),
            );
        });
    }

    fn cabeca_ui(&mut self, ui: &mut egui::Ui) {
        let busy = self.state.busy;
        let can_head = self.state.can_head();
        card().show(ui, |ui| {
            if primary_button(ui, "Imprimir teste de bicos", can_head) {
                self.nozzle();
            }
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.label("Força da limpeza:");
                ui.add_enabled_ui(!busy, |ui| {
                    egui::ComboBox::from_id_salt("strength-combo")
                        .selected_text(match self.strength {
                            CleaningStrength::Fraca => "Fraca (limpeza comum)",
                            CleaningStrength::Media => "Média (power cleaning)",
                            CleaningStrength::Forte => "Forte (power; 2ª só após conferir)",
                        })
                        .width(300.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut self.strength,
                                CleaningStrength::Fraca,
                                "Fraca (limpeza comum)",
                            );
                            ui.selectable_value(
                                &mut self.strength,
                                CleaningStrength::Media,
                                "Média (power cleaning)",
                            );
                            ui.selectable_value(
                                &mut self.strength,
                                CleaningStrength::Forte,
                                "Forte (power; 2ª só após conferir)",
                            );
                        });
                });
                ui.label("Limpar:");
                ui.add_enabled_ui(!busy, |ui| {
                    egui::ComboBox::from_id_salt("group-combo")
                        .selected_text(match self.group {
                            CleaningGroup::Todas => "Todas as cores",
                            CleaningGroup::Preto => "Só o preto",
                            CleaningGroup::Coloridas => "Coloridas (ciano+magenta+amarelo)",
                        })
                        .width(320.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut self.group,
                                CleaningGroup::Todas,
                                "Todas as cores",
                            );
                            ui.selectable_value(
                                &mut self.group,
                                CleaningGroup::Preto,
                                "Só o preto",
                            );
                            ui.selectable_value(
                                &mut self.group,
                                CleaningGroup::Coloridas,
                                "Coloridas (ciano+magenta+amarelo)",
                            );
                        });
                });
                if primary_button(ui, "Limpar cabeça (1 vez)", can_head) {
                    self.clean(false);
                }
            });
            ui.label(RichText::new(strength_info(self.strength, self.group)).color(MUTED));
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                ui.label("Limpezas automáticas:");
                field(ui, &mut self.count_text, 56.0, !busy);
                ui.label("vezes, com intervalo entre");
                field(ui, &mut self.min_text, 64.0, !busy);
                ui.label("e");
                field(ui, &mut self.max_text, 64.0, !busy);
                ui.label("segundos");
                ui.add_enabled_ui(!busy, |ui| {
                    ui.checkbox(&mut self.nozzle_after, "imprimir teste de bicos no final");
                });
            });
            ui.horizontal_wrapped(|ui| {
                if primary_button(ui, "Iniciar limpezas automáticas", can_head) {
                    self.clean(true);
                }
                if secondary_button(ui, "Parar", busy && self.cancellable) {
                    self.stop();
                }
                if !self.auto_status.is_empty() {
                    ui.label(RichText::new(&self.auto_status).color(MUTED));
                }
            });
            ui.separator();
            section_title(ui, "Notificação no Telegram");
            ui.horizontal_wrapped(|ui| {
                let mut enabled = self.notify_enabled;
                let changed = ui
                    .add_enabled(
                        !busy,
                        egui::Checkbox::new(
                            &mut enabled,
                            "Notificar no Telegram ao terminar a limpeza",
                        ),
                    )
                    .changed();
                if changed {
                    self.notify_enabled = enabled;
                    self.notify_toggle_changed();
                }
                if primary_button(ui, "Salvar notificação", !busy) {
                    self.notify_save();
                }
                if secondary_button(ui, "Testar notificação", !busy) {
                    self.notify_test();
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.label("Token do bot:");
                ui.add_enabled(
                    !busy,
                    TextEdit::singleline(&mut self.notify_token)
                        .password(true)
                        .desired_width(340.0)
                        .margin(Margin::symmetric(10, 7)),
                );
                ui.label("Chat ID:");
                field(ui, &mut self.notify_chat_id, 180.0, !busy);
            });
            ui.horizontal_wrapped(|ui| {
                ui.label("Mensagem:");
                field(ui, &mut self.notify_message, 640.0, !busy);
            });
        });
    }

    fn os_ui(&mut self, ui: &mut egui::Ui) {
        let busy = self.state.busy;
        card().show(ui, |ui| {
            let wide = ui.available_width() > 860.0;
            if wide {
                ui.columns(2, |cols| {
                    self.os_form_ui(&mut cols[0], busy);
                    self.os_side_ui(&mut cols[1], busy);
                });
            } else {
                self.os_form_ui(ui, busy);
                ui.separator();
                self.os_side_ui(ui, busy);
            }
        });
    }

    fn os_form_ui(&mut self, ui: &mut egui::Ui, busy: bool) {
        egui::Grid::new("os-form-grid")
            .num_columns(2)
            .spacing(egui::vec2(10.0, 8.0))
            .show(ui, |ui| {
                ui.label(RichText::new("Nome do cliente:").size(17.0).strong());
                ui.add_enabled(
                    !busy,
                    TextEdit::singleline(&mut self.os_customer)
                        .font(FontId::new(17.0, FontFamily::Proportional))
                        .desired_width(320.0)
                        .margin(Margin::symmetric(10, 7)),
                );
                ui.end_row();
                ui.label("Telefone:");
                field(ui, &mut self.os_phone, 320.0, !busy);
                ui.end_row();
                ui.label("Dispositivo:");
                ui.horizontal(|ui| {
                    ui.add_enabled_ui(!busy, |ui| {
                        egui::ComboBox::from_id_salt("os-kind-combo")
                            .selected_text(match self.os_kind {
                                DeviceKind::Impressora => "Impressora",
                                DeviceKind::Computador => "Computador",
                                DeviceKind::Outro => "Outro",
                            })
                            .width(150.0)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut self.os_kind,
                                    DeviceKind::Impressora,
                                    "Impressora",
                                );
                                ui.selectable_value(
                                    &mut self.os_kind,
                                    DeviceKind::Computador,
                                    "Computador",
                                );
                                ui.selectable_value(&mut self.os_kind, DeviceKind::Outro, "Outro");
                            });
                    });
                    field(ui, &mut self.os_code, 160.0, !busy);
                });
                ui.end_row();
                ui.label("Nº de série:");
                field(ui, &mut self.os_serial, 320.0, !busy);
                ui.end_row();
                ui.label("Modelo/descrição:");
                field(ui, &mut self.os_description, 320.0, !busy);
                ui.end_row();
                ui.label("Defeito relatado:");
                field(ui, &mut self.os_defect, 320.0, !busy);
                ui.end_row();
                ui.label("Serviço feito:");
                field(ui, &mut self.os_service, 320.0, !busy);
                ui.end_row();
                ui.label("Valor / status:");
                ui.horizontal(|ui| {
                    field(ui, &mut self.os_value, 130.0, !busy);
                    ui.add_enabled_ui(!busy, |ui| {
                        egui::ComboBox::from_id_salt("os-status-combo")
                            .selected_text(match self.os_status {
                                OrderStatus::Aberta => "Aberta",
                                OrderStatus::Concluida => "Concluída",
                                OrderStatus::Entregue => "Entregue",
                            })
                            .width(170.0)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut self.os_status,
                                    OrderStatus::Aberta,
                                    "Aberta",
                                );
                                ui.selectable_value(
                                    &mut self.os_status,
                                    OrderStatus::Concluida,
                                    "Concluída",
                                );
                                ui.selectable_value(
                                    &mut self.os_status,
                                    OrderStatus::Entregue,
                                    "Entregue",
                                );
                            });
                    });
                });
                ui.end_row();
                ui.label("Pago / cobrar em:");
                ui.horizontal(|ui| {
                    field(ui, &mut self.os_paid, 130.0, !busy);
                    field(ui, &mut self.os_due_date, 170.0, !busy);
                });
                ui.end_row();
                ui.label("Observações:");
                ui.add_enabled(
                    !busy,
                    TextEdit::multiline(&mut self.os_notes)
                        .desired_width(320.0)
                        .desired_rows(2)
                        .margin(Margin::symmetric(10, 7)),
                );
                ui.end_row();
            });
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            if primary_button(ui, "Salvar OS", !busy) {
                self.os_save();
            }
            if primary_button(ui, "Cadastrar cliente/dispositivo", !busy) {
                self.os_register();
            }
            if secondary_button(ui, "Exportar finanças", !busy) {
                self.os_export_finance();
            }
            if secondary_button(ui, "Limpar", !busy) {
                self.os_clear();
            }
        });
        ui.label(
            RichText::new(
                "Impressora é marcada pelo nº de série; computador/outro recebe código único gerado pelo app (campo ao lado do tipo). Pago é quanto o cliente já pagou; cobrar em é o dia de cobrar o saldo (DD/MM/AAAA). Ao salvar, as finanças são exportadas automaticamente.",
            )
            .small()
            .color(MUTED),
        );
    }

    fn os_side_ui(&mut self, ui: &mut egui::Ui, busy: bool) {
        let p = now_parts();
        ui.label(format!(
            "Data automática: {:02}/{:02}/{:04}",
            p.day, p.month, p.year
        ));
        ui.label(RichText::new(&self.os_stats).color(INK));
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.label("Buscar:");
            field(ui, &mut self.os_search_text, 280.0, !busy);
            if primary_button(ui, "Buscar", !busy) {
                self.os_search();
            }
        });
        Frame::new()
            .fill(Color32::from_rgb(0xF7, 0xFA, 0xFD))
            .stroke(Stroke::new(1.0_f32, CARD_BORDER))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin::same(10))
            .show(ui, |ui| {
                ScrollArea::vertical()
                    .id_salt("os-results-scroll")
                    .max_height(300.0)
                    .show(ui, |ui| {
                        ui.add(egui::Label::new(&self.os_results).selectable(true).wrap());
                    });
            });
        ui.horizontal_wrapped(|ui| {
            if secondary_button(ui, "Histórico do dispositivo", !busy) {
                self.os_history();
            }
            if secondary_button(ui, "Listar todas", !busy) {
                self.os_list_all();
            }
        });
        ui.add_space(8.0);
        ui.label(RichText::new("Atualizar cobrança de uma OS já salva:").strong());
        ui.horizontal_wrapped(|ui| {
            ui.label("OS nº:");
            field(ui, &mut self.os_finance_number, 70.0, !busy);
            ui.label("Pago:");
            field(ui, &mut self.os_finance_paid, 110.0, !busy);
            ui.label("Cobrar em:");
            field(ui, &mut self.os_finance_due, 120.0, !busy);
            if primary_button(ui, "Atualizar cobrança", !busy) {
                self.os_update_finance();
            }
        });
        ui.label(
            RichText::new("Data no formato DD/MM/AAAA. A exportação financeira é refeita na hora.")
                .small()
                .color(MUTED),
        );
        ui.add_space(10.0);
        ui.separator();
        ui.label(RichText::new("Sincronização com o Supabase:").strong());
        ui.label(RichText::new(&self.supabase_status).small().color(MUTED));
        ui.horizontal_wrapped(|ui| {
            ui.label("E-mail:");
            field(ui, &mut self.supabase_email, 220.0, !busy);
            ui.label("Senha:");
            ui.add_enabled(
                !busy,
                TextEdit::singleline(&mut self.supabase_password)
                    .password(true)
                    .desired_width(160.0)
                    .margin(Margin::symmetric(10, 7)),
            );
        });
        ui.horizontal_wrapped(|ui| {
            if primary_button(ui, "Entrar e sincronizar", !busy) {
                self.supabase_login();
            }
            if secondary_button(ui, "Sincronizar agora", !busy) {
                self.supabase_sync_now();
            }
        });
        ui.label(
            RichText::new(
                "Use o usuário criado em Authentication no Supabase. A senha não fica gravada; depois do primeiro login, salvar ou atualizar uma OS sincroniza sozinho.",
            )
            .small()
            .color(MUTED),
        );
    }

    fn registro_ui(&mut self, ui: &mut egui::Ui) {
        card().show(ui, |ui| {
            Frame::new()
                .fill(Color32::from_rgb(0xF7, 0xFA, 0xFD))
                .stroke(Stroke::new(1.0_f32, CARD_BORDER))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::same(10))
                .show(ui, |ui| {
                    ScrollArea::vertical()
                        .id_salt("log-scroll")
                        .max_height(420.0)
                        .stick_to_bottom(true)
                        .show(ui, |ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(self.log_lines.join("\n")).monospace(),
                                )
                                .selectable(true)
                                .wrap(),
                            );
                        });
                });
        });
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_events(ctx);
        if !self.started {
            self.started = true;
            self.search();
            self.supabase_auto_sync();
        }
        // Atualização automática: ao abrir e a cada 15 minutos, em thread
        // separada; versão nova instala sozinha quando ocioso.
        self.maybe_auto_check();
        self.maybe_install_pending();
        self.maybe_restart_after_update(ctx);
        if ctx.input(|i| i.viewport().close_requested())
            && self.state.busy
            && !self.close_after_done
        {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            let already = self
                .dialogs
                .iter()
                .any(|d| matches!(d.kind, DialogKind::CloseWhileBusy));
            if !already {
                self.dialogs.push_back(Dialog {
                    title: "Reprint OS".to_string(),
                    text:
                        "Uma operação ainda está em andamento. Parar e fechar quando ela terminar?"
                            .to_string(),
                    kind: DialogKind::CloseWhileBusy,
                    confirm_label: "Parar e fechar".to_string(),
                    cancel_label: Some("Continuar aberto".to_string()),
                });
            }
        }
        self.sync_state();
        self.refresh_os_panel();

        egui::SidePanel::left("sidebar")
            .resizable(false)
            .exact_width(228.0)
            .frame(
                Frame::new()
                    .fill(BLACK)
                    .inner_margin(Margin::symmetric(16, 18)),
            )
            .show(ctx, |ui| self.sidebar_ui(ui));
        egui::TopBottomPanel::bottom("status-bar")
            .frame(Frame::new().fill(BG).inner_margin(Margin::symmetric(18, 6)))
            .show(ctx, |ui| {
                ui.label(RichText::new(&self.status).color(MUTED));
            });
        egui::CentralPanel::default()
            .frame(Frame::new().fill(BG).inner_margin(Margin::same(16)))
            .show(ctx, |ui| {
                ScrollArea::vertical()
                    .id_salt("main-scroll")
                    .show(ui, |ui| {
                        self.update_banner_ui(ui, ctx);
                        self.guided_ui(ui);
                        ui.add_space(12.0);
                        self.printer_summary_ui(ui);
                        ui.add_space(12.0);
                        match self.tab {
                            Tab::Almofadas => self.almofadas_ui(ui),
                            Tab::Cabeca => self.cabeca_ui(ui),
                            Tab::Os => self.os_ui(ui),
                            Tab::Registro => self.registro_ui(ui),
                            Tab::Informacoes => self.printer_ui(ui),
                        }
                    });
            });
        self.show_dialog(ctx);
        if !self.first_frame_done {
            // Primeiro quadro montado com sucesso: a interface moderna
            // abriu, então o marcador de inicialização pode sair. Se o
            // processo morrer antes daqui (ex.: dummy window/OpenGL), o
            // marcador fica e a próxima abertura cai para a Win32.
            self.first_frame_done = true;
            crate::startup::clear_own_marker(&data_folder(), std::process::id());
        }
        // As threads de trabalho avisam por canal. Ocupado/diálogo:
        // repintura rápida para progresso vivo. Ocioso: 1 s basta para
        // eventos e para a verificação periódica, sem gastar CPU à noite.
        let repaint_ms = if self.state.busy || !self.dialogs.is_empty() {
            120
        } else {
            1000
        };
        ctx.request_repaint_after(std::time::Duration::from_millis(repaint_ms));
    }
}

/// Abre a interface egui (padrão sem argumentos no Windows).
pub fn run() -> Result<(), String> {
    hide_own_console();
    let icon = egui::IconData {
        rgba: logo_rgba(),
        width: 128,
        height: 128,
    };
    let options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_title("Reprint OS")
            .with_inner_size([1100.0, 840.0])
            .with_min_inner_size([920.0, 640.0])
            .with_icon(icon),
        ..Default::default()
    };
    eframe::run_native(
        "Reprint OS",
        options,
        Box::new(|cc| Ok(Box::new(App::new(cc)))),
    )
    .map_err(|e| e.to_string())
}
