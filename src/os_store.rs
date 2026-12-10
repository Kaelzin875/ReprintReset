// SPDX-License-Identifier: AGPL-3.0-or-later
//! Ordens de serviço (OS) em banco local privado, sem dependências.
//!
//! Os dados ficam somente na pasta de dados do usuário
//! (`Documentos\Reprint Reset\ordens_servico.jsonl`), nunca no repositório e
//! sem nenhuma chamada de rede. O formato é JSONL append-only: cada OS salva
//! acrescenta uma linha JSON completa (cliente + impressora + ordem), o que
//! permite reler o histórico mesmo se a última linha estiver truncada por uma
//! queda de energia — linhas inválidas são ignoradas e contadas.
//!
//! Modelo: cliente 1—N dispositivos (impressora pelo serial; computador ou
//! outro equipamento por código gerado `DEV-000001`, com contador persistente
//! gravado antes do uso para nunca repetir), e OS ligada a cliente+dispositivo.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};

pub const OS_FILE_NAME: &str = "ordens_servico.jsonl";
/// Rascunho temporário do formulário de OS, só para atravessar o reinício
/// automático após atualização; fica na pasta privada de dados.
pub const OS_DRAFT_FILE_NAME: &str = "os_rascunho.json";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Customer {
    pub name: String,
    pub phone: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Printer {
    pub serial: String,
    pub model: String,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum DeviceKind {
    #[default]
    Impressora,
    Computador,
    Outro,
}

impl DeviceKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Impressora => "impressora",
            Self::Computador => "computador",
            Self::Outro => "outro",
        }
    }
    pub fn parse(text: &str) -> Self {
        match fold(text.trim()).as_str() {
            "computador" | "pc" | "notebook" => Self::Computador,
            "outro" => Self::Outro,
            _ => Self::Impressora,
        }
    }
}

/// Dispositivo de um cliente. Impressora é identificada pelo serial;
/// computador/outro recebe `code` gerado pelo app (`DEV-000001`...), único
/// e nunca reutilizado. `description` é o produto/modelo associado ao código.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub code: String,
    pub customer: Customer,
    pub kind: DeviceKind,
    pub serial: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewDevice {
    pub customer: Customer,
    pub kind: DeviceKind,
    pub serial: String,
    pub description: String,
    /// Código já existente (edição/uso); vazio gera um novo quando preciso.
    pub code: String,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum OrderStatus {
    #[default]
    Aberta,
    Concluida,
    Entregue,
}

impl OrderStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Aberta => "aberta",
            Self::Concluida => "concluída",
            Self::Entregue => "entregue",
        }
    }
    pub fn parse(text: &str) -> Self {
        match fold(text.trim()).as_str() {
            "concluida" | "concluída" | "pronta" => Self::Concluida,
            "entregue" => Self::Entregue,
            _ => Self::Aberta,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceOrder {
    pub number: u64,
    /// Data/hora local já formatada, ex.: `2026-12-09 18:49:22`.
    pub created_at: String,
    pub customer: Customer,
    pub printer: Printer,
    pub device: Device,
    pub reported_defect: String,
    pub service_done: String,
    pub value_cents: i64,
    pub status: OrderStatus,
    pub notes: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewServiceOrder {
    pub created_at: String,
    pub customer: Customer,
    pub printer: Printer,
    pub device_kind: DeviceKind,
    pub device_code: String,
    pub device_description: String,
    pub reported_defect: String,
    pub service_done: String,
    pub value_cents: i64,
    pub status: OrderStatus,
    pub notes: String,
}

impl Default for NewServiceOrder {
    fn default() -> Self {
        Self {
            created_at: String::new(),
            customer: Customer {
                name: String::new(),
                phone: String::new(),
            },
            printer: Printer {
                serial: String::new(),
                model: String::new(),
            },
            device_kind: DeviceKind::Impressora,
            device_code: String::new(),
            device_description: String::new(),
            reported_defect: String::new(),
            service_done: String::new(),
            value_cents: 0,
            status: OrderStatus::Aberta,
            notes: String::new(),
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Database {
    pub customers: Vec<Customer>,
    pub printers: Vec<Printer>,
    pub devices: Vec<Device>,
    /// Maior valor já reservado do contador de códigos gerados.
    pub device_counter: u64,
    pub orders: Vec<ServiceOrder>,
    /// Linhas ignoradas por estarem incompletas/corrompidas.
    pub ignored_lines: usize,
}

pub fn store_path(folder: &Path) -> PathBuf {
    folder.join(OS_FILE_NAME)
}

/// Lê o banco local. Arquivo ausente = banco vazio. Linhas corrompidas ou
/// truncadas são ignoradas (contadas em `ignored_lines`), sem perder as OS
/// válidas anteriores.
pub fn load(folder: &Path) -> std::io::Result<Database> {
    let path = store_path(folder);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Database::default()),
        Err(e) => return Err(e),
    };
    Ok(parse_database(&text))
}

pub fn parse_database(text: &str) -> Database {
    let mut db = Database::default();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Some(fields) = parse_json_object(line) else {
            db.ignored_lines += 1;
            continue;
        };
        match fields.get("tipo").map(String::as_str) {
            Some("contador_dispositivo") => {
                if let Some(value) = fields.get("valor").and_then(|v| v.parse::<u64>().ok()) {
                    db.device_counter = db.device_counter.max(value);
                } else {
                    db.ignored_lines += 1;
                }
            }
            Some("cliente") => {
                upsert_customer(
                    &mut db,
                    Customer {
                        name: fields.get("cliente_nome").cloned().unwrap_or_default(),
                        phone: fields.get("cliente_telefone").cloned().unwrap_or_default(),
                    },
                );
            }
            Some("dispositivo") => {
                if let Some(device) = parse_device_fields(&fields) {
                    note_device_code(&mut db, &device.code);
                    upsert_customer(&mut db, device.customer.clone());
                    upsert_device(&mut db, device);
                } else {
                    db.ignored_lines += 1;
                }
            }
            Some("os") => {
                if let Some(order) = parse_order_fields(&fields) {
                    note_device_code(&mut db, &order.device.code);
                    upsert_customer(&mut db, order.customer.clone());
                    upsert_printer(&mut db, order.printer.clone());
                    upsert_device(&mut db, order.device.clone());
                    db.orders.push(order);
                } else {
                    db.ignored_lines += 1;
                }
            }
            _ => db.ignored_lines += 1,
        }
    }
    db.orders.sort_by_key(|o| o.number);
    db
}

fn customer_key(customer: &Customer) -> String {
    format!("{}|{}", fold(&customer.name), digits_only(&customer.phone))
}

fn upsert_customer(db: &mut Database, customer: Customer) {
    if customer.name.trim().is_empty() {
        return;
    }
    let key = customer_key(&customer);
    if let Some(existing) = db.customers.iter_mut().find(|c| customer_key(c) == key) {
        *existing = customer;
    } else {
        db.customers.push(customer);
    }
}

fn upsert_printer(db: &mut Database, printer: Printer) {
    if printer.serial.trim().is_empty() && printer.model.trim().is_empty() {
        return;
    }
    let key = if printer.serial.trim().is_empty() {
        format!("modelo:{}", fold(&printer.model))
    } else {
        format!("serial:{}", normalize_serial(&printer.serial))
    };
    if let Some(existing) = db.printers.iter_mut().find(|p| {
        let existing_key = if p.serial.trim().is_empty() {
            format!("modelo:{}", fold(&p.model))
        } else {
            format!("serial:{}", normalize_serial(&p.serial))
        };
        existing_key == key
    }) {
        *existing = printer;
    } else {
        db.printers.push(printer);
    }
}

fn device_key(device: &Device) -> String {
    if !device.code.trim().is_empty() {
        format!("codigo:{}", normalize_serial(&device.code))
    } else if !device.serial.trim().is_empty() {
        format!("serial:{}", normalize_serial(&device.serial))
    } else {
        format!(
            "{}|{}|{}",
            customer_key(&device.customer),
            device.kind.as_str(),
            fold(&device.description)
        )
    }
}

fn upsert_device(db: &mut Database, device: Device) {
    let key = device_key(&device);
    if let Some(existing) = db.devices.iter_mut().find(|d| device_key(d) == key) {
        *existing = device;
    } else {
        db.devices.push(device);
    }
}

fn note_device_code(db: &mut Database, code: &str) {
    if let Some(value) = generated_code_value(code) {
        db.device_counter = db.device_counter.max(value);
    }
}

pub fn generated_code_value(code: &str) -> Option<u64> {
    let normalized = normalize_serial(code);
    normalized.strip_prefix("DEV")?.parse().ok()
}

pub fn format_device_code(value: u64) -> String {
    format!("DEV-{value:06}")
}

fn append_line(folder: &Path, line: &str) -> Result<(), String> {
    std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
    let path = store_path(folder);
    let needs_separator = match std::fs::read(&path) {
        Ok(bytes) => !bytes.is_empty() && !bytes.ends_with(b"\n"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => return Err(e.to_string()),
    };
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| e.to_string())?;
    if needs_separator {
        file.write_all(b"\n").map_err(|e| e.to_string())?;
    }
    file.write_all(line.as_bytes()).map_err(|e| e.to_string())?;
    file.write_all(b"\n").map_err(|e| e.to_string())?;
    file.sync_all().map_err(|e| e.to_string())
}

/// Reserva o próximo código gerado. O contador é gravado e sincronizado
/// ANTES de o código ser usado: se o programa cair no meio, o código é
/// pulado, nunca reutilizado em outro dispositivo.
fn allocate_device_code(folder: &Path, db: &Database) -> Result<String, String> {
    let next = db.device_counter + 1;
    append_line(
        folder,
        &format!("{{\"tipo\":\"contador_dispositivo\",\"valor\":{next}}}"),
    )?;
    Ok(format_device_code(next))
}

/// Cadastra cliente + dispositivo (sem abrir OS). Impressora com serial usa
/// o serial como identificação; computador/outro (ou impressora sem serial)
/// recebe código gerado único associado ao cliente e à descrição.
pub fn register_customer_device(folder: &Path, mut new: NewDevice) -> Result<Device, String> {
    new.customer.name = new.customer.name.trim().to_string();
    new.customer.phone = new.customer.phone.trim().to_string();
    new.serial = new.serial.trim().to_string();
    new.description = new.description.trim().to_string();
    new.code = new.code.trim().to_string();
    if new.customer.name.is_empty() {
        return Err("Informe o nome do cliente.".into());
    }
    if new.description.is_empty() && new.serial.is_empty() {
        return Err("Informe a descrição/modelo do dispositivo.".into());
    }
    let db = load(folder).map_err(|e| e.to_string())?;
    // Dispositivo já conhecido pelo serial/código: devolve o cadastro atual.
    if let Some(existing) = find_device(&db, &new.code, &new.serial) {
        return Ok(existing.clone());
    }
    let code = if !new.code.is_empty() {
        new.code.clone()
    } else if new.kind == DeviceKind::Impressora && !new.serial.is_empty() {
        new.serial.clone()
    } else {
        allocate_device_code(folder, &db)?
    };
    let device = Device {
        code,
        customer: new.customer,
        kind: new.kind,
        serial: new.serial,
        description: new.description,
    };
    append_line(folder, &customer_to_json_line(&device.customer))?;
    append_line(folder, &device_to_json_line(&device))?;
    Ok(device)
}

pub fn find_device<'a>(db: &'a Database, code: &str, serial: &str) -> Option<&'a Device> {
    let wanted_code = normalize_serial(code);
    let wanted_serial = normalize_serial(serial);
    db.devices.iter().find(|device| {
        (!wanted_code.is_empty() && normalize_serial(&device.code) == wanted_code)
            || (!wanted_serial.is_empty()
                && (normalize_serial(&device.serial) == wanted_serial
                    || normalize_serial(&device.code) == wanted_serial))
    })
}

/// Cliente e histórico conhecidos de um serial (fluxo ao conectar a
/// impressora): devolve o dispositivo cadastrado, se houver.
pub fn device_by_serial<'a>(db: &'a Database, serial: &str) -> Option<&'a Device> {
    find_device(db, "", serial)
}

/// Valida e acrescenta uma OS, devolvendo-a com o número sequencial.
/// Nunca reescreve o arquivo inteiro: só anexa linhas e sincroniza. O
/// cliente/dispositivo são cadastrados junto (código gerado quando preciso).
pub fn append_order(folder: &Path, new: NewServiceOrder) -> Result<ServiceOrder, String> {
    let new = validate(new)?;
    std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
    let db = load(folder).map_err(|e| e.to_string())?;
    let number = db.orders.iter().map(|o| o.number).max().unwrap_or(0) + 1;
    let description = if new.device_description.is_empty() {
        new.printer.model.clone()
    } else {
        new.device_description.clone()
    };
    let existing = find_device(&db, &new.device_code, &new.printer.serial).cloned();
    let code = if !new.device_code.is_empty() {
        new.device_code.clone()
    } else if let Some(device) = &existing {
        device.code.clone()
    } else if new.device_kind == DeviceKind::Impressora && !new.printer.serial.is_empty() {
        new.printer.serial.clone()
    } else {
        allocate_device_code(folder, &db)?
    };
    let device = Device {
        code,
        customer: new.customer.clone(),
        kind: new.device_kind,
        serial: new.printer.serial.clone(),
        description,
    };
    let order = ServiceOrder {
        number,
        created_at: new.created_at,
        customer: new.customer,
        printer: new.printer,
        device,
        reported_defect: new.reported_defect,
        service_done: new.service_done,
        value_cents: new.value_cents,
        status: new.status,
        notes: new.notes,
    };
    append_line(folder, &customer_to_json_line(&order.customer))?;
    append_line(folder, &device_to_json_line(&order.device))?;
    append_line(folder, &order_to_json_line(&order))?;
    Ok(order)
}

fn validate(mut new: NewServiceOrder) -> Result<NewServiceOrder, String> {
    new.customer.name = new.customer.name.trim().to_string();
    new.customer.phone = new.customer.phone.trim().to_string();
    new.printer.serial = new.printer.serial.trim().to_string();
    new.printer.model = new.printer.model.trim().to_string();
    new.device_code = new.device_code.trim().to_string();
    new.device_description = new.device_description.trim().to_string();
    new.reported_defect = new.reported_defect.trim().to_string();
    new.service_done = new.service_done.trim().to_string();
    new.notes = new.notes.trim().to_string();
    new.created_at = new.created_at.trim().to_string();
    if new.customer.name.is_empty() {
        return Err("Informe o nome do cliente.".into());
    }
    if new.printer.serial.is_empty()
        && new.printer.model.is_empty()
        && new.device_description.is_empty()
        && new.device_code.is_empty()
    {
        return Err("Informe o serial, o código ou a descrição do dispositivo.".into());
    }
    if new.reported_defect.is_empty() && new.service_done.is_empty() {
        return Err("Informe o defeito relatado ou o serviço feito.".into());
    }
    if new.value_cents < 0 {
        return Err("O valor não pode ser negativo.".into());
    }
    Ok(new)
}

/// Busca por serial, código do dispositivo, telefone, nome do cliente,
/// modelo/descrição ou número da OS.
/// Consulta vazia devolve todas, da mais recente para a mais antiga.
pub fn search_orders<'a>(orders: &'a [ServiceOrder], query: &str) -> Vec<&'a ServiceOrder> {
    let q = fold(query.trim());
    let q_digits = digits_only(query);
    let q_serial = normalize_serial(query);
    let mut out: Vec<&ServiceOrder> = orders
        .iter()
        .filter(|order| {
            if q.is_empty() {
                return true;
            }
            fold(&order.customer.name).contains(&q)
                || fold(&order.printer.model).contains(&q)
                || fold(&order.device.description).contains(&q)
                || fold(order.device.kind.as_str()).contains(&q)
                || fold(&order.reported_defect).contains(&q)
                || fold(&order.service_done).contains(&q)
                || order.number.to_string() == q
                || (!q_digits.is_empty() && digits_only(&order.customer.phone).contains(&q_digits))
                || (!q_serial.is_empty()
                    && (normalize_serial(&order.printer.serial).contains(&q_serial)
                        || normalize_serial(&order.device.code).contains(&q_serial)
                        || normalize_serial(&order.device.serial).contains(&q_serial)))
        })
        .collect();
    out.sort_by_key(|a| std::cmp::Reverse(a.number));
    out
}

/// Histórico completo de uma impressora pelo número de série (mais recente
/// primeiro). Comparação ignora caixa, espaços e separadores.
pub fn history_by_serial<'a>(orders: &'a [ServiceOrder], serial: &str) -> Vec<&'a ServiceOrder> {
    let wanted = normalize_serial(serial);
    if wanted.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<&ServiceOrder> = orders
        .iter()
        .filter(|order| normalize_serial(&order.printer.serial) == wanted)
        .collect();
    out.sort_by_key(|a| std::cmp::Reverse(a.number));
    out
}

/// Histórico por código do dispositivo (gerado ou serial).
pub fn history_by_device_code<'a>(orders: &'a [ServiceOrder], code: &str) -> Vec<&'a ServiceOrder> {
    let wanted = normalize_serial(code);
    if wanted.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<&ServiceOrder> = orders
        .iter()
        .filter(|order| {
            normalize_serial(&order.device.code) == wanted
                || normalize_serial(&order.device.serial) == wanted
                || normalize_serial(&order.printer.serial) == wanted
        })
        .collect();
    out.sort_by_key(|a| std::cmp::Reverse(a.number));
    out
}

/// Estatísticas de retorno para exibir ao conectar/selecionar e na aba OS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReturnStats {
    /// OS anteriores do cliente (quantas vezes ele já passou pela assistência).
    pub customer_orders: usize,
    /// OS anteriores daquele dispositivo/impressora.
    pub device_orders: usize,
}

pub fn count_orders_for_customer(orders: &[ServiceOrder], name: &str, phone: &str) -> usize {
    let wanted_name = fold(name.trim());
    let wanted_phone = digits_only(phone);
    if wanted_name.is_empty() && wanted_phone.is_empty() {
        return 0;
    }
    orders
        .iter()
        .filter(|order| {
            (!wanted_phone.is_empty() && digits_only(&order.customer.phone) == wanted_phone)
                || (!wanted_name.is_empty() && fold(&order.customer.name) == wanted_name)
        })
        .count()
}

pub fn count_orders_for_device(orders: &[ServiceOrder], code: &str, serial: &str) -> usize {
    history_by_device_code(orders, if code.trim().is_empty() { serial } else { code }).len()
}

pub fn return_stats(
    db: &Database,
    customer_name: &str,
    customer_phone: &str,
    device_code: &str,
    serial: &str,
) -> ReturnStats {
    ReturnStats {
        customer_orders: count_orders_for_customer(&db.orders, customer_name, customer_phone),
        device_orders: count_orders_for_device(&db.orders, device_code, serial),
    }
}

pub fn normalize_serial(serial: &str) -> String {
    serial
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_uppercase()
}

pub fn digits_only(text: &str) -> String {
    text.chars().filter(|c| c.is_ascii_digit()).collect()
}

/// Minúsculas sem acentos, para busca tolerante em português.
pub fn fold(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ã' | 'ä' | 'Á' | 'À' | 'Â' | 'Ã' | 'Ä' => 'a',
            'é' | 'è' | 'ê' | 'ë' | 'É' | 'È' | 'Ê' | 'Ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' | 'Í' | 'Ì' | 'Î' | 'Ï' => 'i',
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' | 'Ó' | 'Ò' | 'Ô' | 'Õ' | 'Ö' => 'o',
            'ú' | 'ù' | 'û' | 'ü' | 'Ú' | 'Ù' | 'Û' | 'Ü' => 'u',
            'ç' | 'Ç' => 'c',
            'ñ' | 'Ñ' => 'n',
            other => other.to_ascii_lowercase(),
        })
        .collect()
}

/// Aceita `150`, `150,50`, `150.50`, `1.250,00` e `R$ 150,00`.
pub fn parse_money_cents(text: &str) -> Result<i64, String> {
    let cleaned: String = text
        .trim()
        .trim_start_matches("R$")
        .trim()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    if cleaned.is_empty() {
        return Ok(0);
    }
    if cleaned.starts_with('-') {
        return Err("O valor não pode ser negativo.".into());
    }
    let normalized = if cleaned.contains(',') {
        cleaned.replace('.', "").replace(',', ".")
    } else {
        cleaned
    };
    let (reais, centavos) = match normalized.split_once('.') {
        Some((r, c)) => {
            if c.len() > 2 || !c.chars().all(|ch| ch.is_ascii_digit()) {
                return Err("Valor inválido. Use por exemplo 150,00.".into());
            }
            (r, format!("{c:0<2}"))
        }
        None => (normalized.as_str(), "00".to_string()),
    };
    if reais.is_empty() || !reais.chars().all(|c| c.is_ascii_digit()) {
        return Err("Valor inválido. Use por exemplo 150,00.".into());
    }
    let reais: i64 = reais
        .parse()
        .map_err(|_| "Valor inválido. Use por exemplo 150,00.".to_string())?;
    let centavos: i64 = centavos.parse().unwrap_or(0);
    Ok(reais * 100 + centavos)
}

pub fn format_money(cents: i64) -> String {
    format!("R$ {},{:02}", cents / 100, (cents % 100).abs())
}

pub fn format_order(order: &ServiceOrder) -> String {
    let mut lines = vec![
        format!(
            "OS nº {} — {} — {}",
            order.number,
            order.created_at,
            order.status.as_str()
        ),
        format!(
            "Cliente: {}{}",
            order.customer.name,
            if order.customer.phone.is_empty() {
                String::new()
            } else {
                format!(" ({})", order.customer.phone)
            }
        ),
        format!(
            "Dispositivo: {} — {}{}",
            order.device.kind.as_str(),
            if order.device.description.is_empty() {
                if order.printer.model.is_empty() {
                    "descrição não informada".to_string()
                } else {
                    order.printer.model.clone()
                }
            } else {
                order.device.description.clone()
            },
            if !order.device.serial.is_empty() {
                format!(" — série {}", order.device.serial)
            } else if !order.device.code.is_empty() {
                format!(" — código {}", order.device.code)
            } else {
                String::new()
            }
        ),
    ];
    if !order.reported_defect.is_empty() {
        lines.push(format!("Defeito: {}", order.reported_defect));
    }
    if !order.service_done.is_empty() {
        lines.push(format!("Serviço: {}", order.service_done));
    }
    lines.push(format!("Valor: {}", format_money(order.value_cents)));
    if !order.notes.is_empty() {
        lines.push(format!("Obs.: {}", order.notes));
    }
    lines.join("\r\n")
}

pub fn format_orders(orders: &[&ServiceOrder]) -> String {
    if orders.is_empty() {
        return "Nenhuma ordem de serviço encontrada.".to_string();
    }
    orders
        .iter()
        .map(|order| format_order(order))
        .collect::<Vec<_>>()
        .join("\r\n----------------------------------------\r\n")
}

/// Texto do formulário de OS ainda não salvo, preservado antes do reinício
/// automático pós-atualização e restaurado ao reabrir o programa.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct OsDraft {
    pub customer: String,
    pub phone: String,
    pub kind: DeviceKind,
    pub code: String,
    pub serial: String,
    pub description: String,
    pub defect: String,
    pub service: String,
    pub value: String,
    pub status: OrderStatus,
    pub notes: String,
    pub search: String,
}

impl OsDraft {
    pub fn is_empty(&self) -> bool {
        [
            &self.customer,
            &self.phone,
            &self.code,
            &self.serial,
            &self.description,
            &self.defect,
            &self.service,
            &self.value,
            &self.notes,
            &self.search,
        ]
        .iter()
        .all(|s| s.trim().is_empty())
    }
}

pub fn draft_path(folder: &Path) -> PathBuf {
    folder.join(OS_DRAFT_FILE_NAME)
}

/// Grava o rascunho de forma atômica (temporário + rename + sync), para o
/// reinício nunca encontrar arquivo pela metade.
pub fn save_draft(folder: &Path, draft: &OsDraft) -> std::io::Result<()> {
    std::fs::create_dir_all(folder)?;
    let line = format!(
        "{{\"tipo\":\"rascunho_os\",\"cliente_nome\":{},\"cliente_telefone\":{},\"dispositivo_tipo\":{},\"dispositivo_codigo\":{},\"dispositivo_serial\":{},\"dispositivo_descricao\":{},\"defeito\":{},\"servico\":{},\"valor\":{},\"status\":{},\"observacoes\":{},\"busca\":{}}}",
        json_string(&draft.customer),
        json_string(&draft.phone),
        json_string(draft.kind.as_str()),
        json_string(&draft.code),
        json_string(&draft.serial),
        json_string(&draft.description),
        json_string(&draft.defect),
        json_string(&draft.service),
        json_string(&draft.value),
        json_string(draft.status.as_str()),
        json_string(&draft.notes),
        json_string(&draft.search),
    );
    let tmp = folder.join("os_rascunho.json.tmp");
    {
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(line.as_bytes())?;
        file.sync_all()?;
    }
    std::fs::rename(&tmp, draft_path(folder))
}

/// Lê e apaga o rascunho (uso único, na reabertura). Ausente/corrompido: None.
pub fn take_draft(folder: &Path) -> Option<OsDraft> {
    let path = draft_path(folder);
    let text = std::fs::read_to_string(&path).ok()?;
    let _ = std::fs::remove_file(&path);
    let fields = parse_json_object(text.trim())?;
    if fields.get("tipo").map(String::as_str) != Some("rascunho_os") {
        return None;
    }
    let get = |k: &str| fields.get(k).cloned().unwrap_or_default();
    Some(OsDraft {
        customer: get("cliente_nome"),
        phone: get("cliente_telefone"),
        kind: DeviceKind::parse(&get("dispositivo_tipo")),
        code: get("dispositivo_codigo"),
        serial: get("dispositivo_serial"),
        description: get("dispositivo_descricao"),
        defect: get("defeito"),
        service: get("servico"),
        value: get("valor"),
        status: OrderStatus::parse(&get("status")),
        notes: get("observacoes"),
        search: get("busca"),
    })
}

pub fn clear_draft(folder: &Path) {
    let _ = std::fs::remove_file(draft_path(folder));
}

// ------------------------------------------------------------- JSONL próprio

pub fn customer_to_json_line(customer: &Customer) -> String {
    format!(
        "{{\"tipo\":\"cliente\",\"cliente_nome\":{},\"cliente_telefone\":{}}}",
        json_string(&customer.name),
        json_string(&customer.phone),
    )
}

pub fn device_to_json_line(device: &Device) -> String {
    format!(
        "{{\"tipo\":\"dispositivo\",\"dispositivo_codigo\":{},\"dispositivo_tipo\":{},\"dispositivo_serial\":{},\"dispositivo_descricao\":{},\"cliente_nome\":{},\"cliente_telefone\":{}}}",
        json_string(&device.code),
        json_string(device.kind.as_str()),
        json_string(&device.serial),
        json_string(&device.description),
        json_string(&device.customer.name),
        json_string(&device.customer.phone),
    )
}

pub fn order_to_json_line(order: &ServiceOrder) -> String {
    format!(
        "{{\"tipo\":\"os\",\"numero\":{},\"data\":{},\"cliente_nome\":{},\"cliente_telefone\":{},\"impressora_serial\":{},\"impressora_modelo\":{},\"dispositivo_codigo\":{},\"dispositivo_tipo\":{},\"dispositivo_serial\":{},\"dispositivo_descricao\":{},\"defeito\":{},\"servico\":{},\"valor_centavos\":{},\"status\":{},\"observacoes\":{}}}",
        order.number,
        json_string(&order.created_at),
        json_string(&order.customer.name),
        json_string(&order.customer.phone),
        json_string(&order.printer.serial),
        json_string(&order.printer.model),
        json_string(&order.device.code),
        json_string(order.device.kind.as_str()),
        json_string(&order.device.serial),
        json_string(&order.device.description),
        json_string(&order.reported_defect),
        json_string(&order.service_done),
        order.value_cents,
        json_string(order.status.as_str()),
        json_string(&order.notes),
    )
}

fn json_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn parse_device_fields(fields: &HashMap<String, String>) -> Option<Device> {
    let code = fields
        .get("dispositivo_codigo")
        .cloned()
        .unwrap_or_default();
    let serial = fields
        .get("dispositivo_serial")
        .cloned()
        .unwrap_or_default();
    if code.is_empty() && serial.is_empty() {
        return None;
    }
    Some(Device {
        code,
        customer: Customer {
            name: fields.get("cliente_nome").cloned().unwrap_or_default(),
            phone: fields.get("cliente_telefone").cloned().unwrap_or_default(),
        },
        kind: DeviceKind::parse(
            fields
                .get("dispositivo_tipo")
                .map(String::as_str)
                .unwrap_or("impressora"),
        ),
        serial,
        description: fields
            .get("dispositivo_descricao")
            .cloned()
            .unwrap_or_default(),
    })
}

fn parse_order_fields(fields: &HashMap<String, String>) -> Option<ServiceOrder> {
    let customer = Customer {
        name: fields.get("cliente_nome").cloned().unwrap_or_default(),
        phone: fields.get("cliente_telefone").cloned().unwrap_or_default(),
    };
    let printer = Printer {
        serial: fields.get("impressora_serial").cloned().unwrap_or_default(),
        model: fields.get("impressora_modelo").cloned().unwrap_or_default(),
    };
    let device = parse_device_fields(fields).unwrap_or_else(|| Device {
        code: printer.serial.clone(),
        customer: customer.clone(),
        kind: DeviceKind::Impressora,
        serial: printer.serial.clone(),
        description: printer.model.clone(),
    });
    Some(ServiceOrder {
        number: fields.get("numero")?.parse().ok()?,
        created_at: fields.get("data").cloned().unwrap_or_default(),
        customer,
        printer,
        device,
        reported_defect: fields.get("defeito").cloned().unwrap_or_default(),
        service_done: fields.get("servico").cloned().unwrap_or_default(),
        value_cents: fields
            .get("valor_centavos")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0),
        status: OrderStatus::parse(fields.get("status").map(String::as_str).unwrap_or("")),
        notes: fields.get("observacoes").cloned().unwrap_or_default(),
    })
}

/// Parser mínimo de objeto JSON plano com valores string/número, suficiente
/// para o formato gravado acima e tolerante a espaços.
fn parse_json_object(text: &str) -> Option<HashMap<String, String>> {
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0usize;
    let mut fields = HashMap::new();
    skip_ws(&chars, &mut i);
    if chars.get(i) != Some(&'{') {
        return None;
    }
    i += 1;
    loop {
        skip_ws(&chars, &mut i);
        if chars.get(i) == Some(&'}') {
            i += 1;
            break;
        }
        let key = parse_json_string(&chars, &mut i)?;
        skip_ws(&chars, &mut i);
        if chars.get(i) != Some(&':') {
            return None;
        }
        i += 1;
        skip_ws(&chars, &mut i);
        let value = if chars.get(i) == Some(&'"') {
            parse_json_string(&chars, &mut i)?
        } else {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '-') {
                i += 1;
            }
            if start == i {
                return None;
            }
            chars[start..i].iter().collect()
        };
        fields.insert(key, value);
        skip_ws(&chars, &mut i);
        match chars.get(i) {
            Some(',') => i += 1,
            Some('}') => {
                i += 1;
                break;
            }
            _ => return None,
        }
    }
    skip_ws(&chars, &mut i);
    if i != chars.len() {
        return None;
    }
    Some(fields)
}

fn skip_ws(chars: &[char], i: &mut usize) {
    while *i < chars.len() && chars[*i].is_whitespace() {
        *i += 1;
    }
}

fn parse_json_string(chars: &[char], i: &mut usize) -> Option<String> {
    if chars.get(*i) != Some(&'"') {
        return None;
    }
    *i += 1;
    let mut out = String::new();
    while *i < chars.len() {
        let c = chars[*i];
        *i += 1;
        match c {
            '"' => return Some(out),
            '\\' => {
                let esc = *chars.get(*i)?;
                *i += 1;
                match esc {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    '/' => out.push('/'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    'b' => out.push('\u{0008}'),
                    'f' => out.push('\u{000c}'),
                    'u' => {
                        let code = parse_hex4(chars, i)?;
                        if (0xD800..0xDC00).contains(&code) {
                            // Par surrogate (emoji etc.).
                            if chars.get(*i) == Some(&'\\') && chars.get(*i + 1) == Some(&'u') {
                                *i += 2;
                                let low = parse_hex4(chars, i)?;
                                let combined =
                                    0x10000 + ((code - 0xD800) << 10) + low.saturating_sub(0xDC00);
                                out.push(char::from_u32(combined)?);
                            } else {
                                return None;
                            }
                        } else {
                            out.push(char::from_u32(code)?);
                        }
                    }
                    _ => return None,
                }
            }
            c => out.push(c),
        }
    }
    None
}

fn parse_hex4(chars: &[char], i: &mut usize) -> Option<u32> {
    if *i + 4 > chars.len() {
        return None;
    }
    let text: String = chars[*i..*i + 4].iter().collect();
    *i += 4;
    u32::from_str_radix(&text, 16).ok()
}
