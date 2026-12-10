// SPDX-License-Identifier: AGPL-3.0-or-later
//! Reprint Reset em Rust: sem argumentos abre a interface gráfica egui
//! (Windows); `gui-win32` abre a antiga; com outros argumentos roda a linha
//! de comando (diagnóstico).

use reprint_reset::app_ops::{now_parts, timestamp};
use reprint_reset::epson::{encode, CtrlChannel};
use reprint_reset::maintenance::{
    build_head_cleaning_group, build_job_end, build_nozzle_check, is_cleaning_sequence_allowed,
    parse_status, power_cycles, wait_until_finished, CleaningGroup, CleaningStrength, WaitConfig,
    WaitKind, WaitOutcome,
};
use reprint_reset::modeldb;
use reprint_reset::service::{self, DeviceEntry};
use reprint_reset::snmp::{self, SnmpCtrlChannel};
use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

fn main() -> ExitCode {
    if let Ok(exe) = std::env::current_exe() {
        reprint_reset::update::cleanup_old_exe(&exe);
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    if reprint_reset::startup::is_gui_args(&args) {
        #[cfg(windows)]
        {
            return match run_gui(&args) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("Erro: {e}");
                    ExitCode::FAILURE
                }
            };
        }
    }
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("Erro: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Abre a GUI com as proteções de inicialização (`startup`): no reinício
/// automático aguarda o processo antigo sair (pid + mutex de instância)
/// antes de criar janela/contexto OpenGL; se a interface moderna (egui)
/// falhar ou tiver derrubado a abertura anterior, cai para a Win32 em vez
/// de deixar o usuário sem programa. Tudo registrado em `registro.log`.
#[cfg(windows)]
fn run_gui(args: &[String]) -> Result<(), String> {
    use reprint_reset::app_ops::{append_log_file, data_folder};
    use reprint_reset::startup::{
        acquire_instance_mutex, parse_restart_pid, process_is_alive, run_gui_with_fallback,
        wait_for_previous_process, GuiLaunch, MutexOutcome, RestartWait, RESTART_MUTEX_TIMEOUT,
        RESTART_PID_TIMEOUT, RESTART_POLL,
    };
    let folder = data_folder();
    let log = |msg: &str| {
        append_log_file(&folder, &format!("{} [inicialização] {msg}", timestamp()));
    };
    let own_pid = std::process::id();
    let restart_pid = parse_restart_pid(args);
    if restart_pid.is_some() {
        match wait_for_previous_process(
            restart_pid,
            own_pid,
            RESTART_PID_TIMEOUT,
            RESTART_POLL,
            &process_is_alive,
            &std::thread::sleep,
        ) {
            RestartWait::Exited => {
                log("Reinício automático: processo anterior encerrado, abrindo a nova versão.")
            }
            RestartWait::TimedOut => log(
                "Reinício automático: o processo anterior não encerrou no tempo limite; abrindo mesmo assim.",
            ),
            RestartWait::NotNeeded => {}
        }
    }
    // Mutex de instância: segurado enquanto a GUI estiver aberta. No
    // reinício, aguarda o antigo liberar; numa abertura normal com outra
    // instância aberta, registra e abre mesmo assim (nunca sem programa).
    let mutex_wait = if restart_pid.is_some() {
        RESTART_MUTEX_TIMEOUT
    } else {
        Duration::ZERO
    };
    let (_instance_mutex, outcome) = acquire_instance_mutex(mutex_wait);
    match outcome {
        MutexOutcome::Acquired => {}
        MutexOutcome::AbandonedAcquired => {
            log("A instância anterior terminou de forma inesperada; abrindo normalmente.")
        }
        MutexOutcome::AlreadyRunning => {
            log("Outra instância já está aberta; abrindo esta mesmo assim.")
        }
        MutexOutcome::Unavailable => {
            log("Aviso: não consegui usar o mutex de instância; abrindo mesmo assim.")
        }
    }
    let launch = GuiLaunch {
        folder: &folder,
        version: env!("CARGO_PKG_VERSION"),
        pid: own_pid,
        win32_requested: args.iter().any(|a| a == "gui-win32"),
        egui_available: cfg!(feature = "egui-gui"),
    };
    run_gui_with_fallback(
        &launch,
        || {
            #[cfg(feature = "egui-gui")]
            {
                reprint_reset::egui_gui::run()
            }
            #[cfg(not(feature = "egui-gui"))]
            {
                // Build sem egui (Win7): a decisão nunca escolhe este ramo.
                Err("interface moderna indisponível nesta versão".to_string())
            }
        },
        reprint_reset::windows_gui::run,
        &log,
    )
}

fn run(args: &[String]) -> Result<(), String> {
    let Some(cmd) = args.first().map(|s| s.as_str()) else {
        print_help();
        return Ok(());
    };
    let rest = &args[1..];
    match cmd {
        "ajuda" | "--help" | "-h" => {
            print_help();
            Ok(())
        }
        "modelos" => {
            let term = rest.first().map(|s| s.to_uppercase());
            let names = modeldb::all_model_names();
            let mut shown = 0;
            for name in &names {
                if term
                    .as_ref()
                    .map(|t| name.to_uppercase().contains(t))
                    .unwrap_or(true)
                {
                    println!("{name}");
                    shown += 1;
                }
            }
            println!(
                "-- {shown} de {} modelos ({} com reset disponível)",
                modeldb::count(),
                modeldb::writable_count()
            );
            Ok(())
        }
        "modelo" => {
            let name = rest.join(" ");
            let (spec, matched) =
                modeldb::find(&name).ok_or_else(|| format!("modelo '{name}' não está na base"))?;
            println!("EPSON {matched}");
            println!(
                "Leitura: {} | Reset: {}",
                if spec.can_read() { "sim" } else { "não" },
                if spec.can_write() { "sim" } else { "não" }
            );
            for cell in spec.reset_plan() {
                println!(
                    "  {:<45} 0x{:04X} -> {}",
                    cell.desc, cell.addr, cell.reset_value
                );
            }
            Ok(())
        }
        "bytes" => {
            let what = rest.first().map(|s| s.as_str()).unwrap_or("");
            let bytes = match what {
                "teste" => build_nozzle_check(),
                "job-end" => build_job_end(),
                "limpeza" => build_head_cleaning_group(
                    now_parts(),
                    parse_strength(rest.get(1))?,
                    parse_group(rest.get(2))?,
                ),
                _ => return Err(
                    "uso: bytes teste|job-end|limpeza [fraca|media|forte] [todas|preto|coloridas]"
                        .into(),
                ),
            };
            println!(
                "{}",
                bytes
                    .iter()
                    .map(|b| format!("{b:02X}"))
                    .collect::<Vec<_>>()
                    .join(" ")
            );
            Ok(())
        }
        "procurar-rede" => {
            let found = snmp::discover(Duration::from_millis(2500), "public");
            if found.is_empty() {
                println!("Nenhuma impressora respondeu ao broadcast SNMP. Informe o IP com --ip.");
            }
            for (ip, descr) in found {
                println!("{ip}  {descr}");
            }
            Ok(())
        }
        "usb-listar" => usb_list(),
        "status" => {
            let opts = parse_opts(rest);
            let target = Target::from_opts(&opts)?;
            let mut channel = target.ctrl_channel()?;
            let resp = channel.send(&encode(b"st", &[0x01]));
            match resp.as_deref().and_then(parse_status) {
                Some(st) => {
                    println!("Impressora: {} (0x{:02X})", st.text(), st.code);
                    Ok(())
                }
                None => Err("não consegui ler o status da impressora".into()),
            }
        }
        "ler" | "zerar" | "dump" => counter_command(cmd, rest),
        "restaurar" => restore_command(rest),
        "teste-bicos" => nozzle_command(rest),
        "limpar" => clean_command(rest),
        "atualizar" => update_command(rest),
        "sincronizar-supabase" => {
            let report = reprint_reset::supabase::sync_now(&data_folder(), &timestamp())?;
            println!(
                "Supabase sincronizado: {} OS de {}.",
                report.orders, report.email
            );
            Ok(())
        }
        "exportar-financas" => {
            let p = now_parts();
            let today = format!("{:04}-{:02}-{:02}", p.year, p.month, p.day);
            let path =
                reprint_reset::os_store::export_finance(&data_folder(), &timestamp(), &today)
                    .map_err(|e| format!("não consegui exportar as finanças: {e}"))?;
            println!("Finanças exportadas para {}", path.display());
            Ok(())
        }
        other => Err(format!("comando desconhecido: {other}. Rode 'ajuda'.")),
    }
}

fn print_help() {
    println!(
        "Reprint Reset {} (Rust, teste) — almofadas e cabeça Epson\n\n\
         Comandos:\n  \
         modelos [termo]                 lista modelos da base\n  \
         modelo <nome>                   mostra suporte e contadores do modelo\n  \
         procurar-rede                   procura impressoras por SNMP\n  \
         usb-listar                      lista impressoras USB (Windows)\n  \
         status --ip X | --usb           lê o estado da impressora\n  \
         ler --modelo M --ip X           lê os contadores das almofadas\n  \
         zerar --modelo M --ip X --confirmo\n  \
         dump --modelo M --ip X          dump de diagnóstico da EEPROM (só leitura)\n  \
         restaurar <arquivo> --modelo M --ip X --confirmo\n  \
         teste-bicos --ip X              imprime o teste de bicos (folha A4)\n  \
         limpar --forca fraca|media|forte --grupo todas|preto|coloridas --vezes N --ip X --confirmo\n  \
         bytes teste|limpeza [forca]     mostra os bytes do comando (diagnóstico)\n  \
         atualizar [--verificar]         busca atualização no GitHub e instala\n  \
         exportar-financas               gera financas_reprint.json das OS (privado)\n  \
         sincronizar-supabase            sincroniza as OS com o Supabase (login já feito na GUI)\n  \
         gui-win32                       abre a interface gráfica antiga (Win32)\n\n\
         Troque --ip X por --usb no Windows para usar o cabo. \
         Power cleaning exige também --conferi-tanques-e-almofada.",
        env!("CARGO_PKG_VERSION")
    );
}

#[derive(Clone)]
enum Target {
    Network(Ipv4Addr),
    Usb(Option<String>),
}

impl Target {
    fn from_opts(opts: &HashMap<String, Option<String>>) -> Result<Self, String> {
        if let Some(Some(ip)) = opts.get("ip") {
            return Ok(Self::Network(
                ip.parse().map_err(|_| format!("IP inválido: {ip}"))?,
            ));
        }
        if opts.contains_key("usb") {
            return Ok(Self::Usb(opts.get("usb").cloned().flatten()));
        }
        Err("informe --ip X (rede) ou --usb (cabo, Windows)".into())
    }

    fn device_entry(&self) -> DeviceEntry {
        match self {
            Self::Network(ip) => DeviceEntry::network(*ip),
            Self::Usb(path) => DeviceEntry::usb(path.clone().unwrap_or_default(), None),
        }
    }

    fn ctrl_channel(&self) -> Result<Box<dyn CtrlChannel>, String> {
        match self {
            Self::Network(ip) => Ok(Box::new(SnmpCtrlChannel::new(*ip))),
            Self::Usb(path) => usb_ctrl(path.as_deref()),
        }
    }

    fn send_maintenance(&self, data: &[u8], what: &str) -> Result<(), String> {
        let log = |m: String| println!("{m}");
        log(format!(
            "  bytes: {}",
            data.iter()
                .map(|b| format!("{b:02X}"))
                .collect::<Vec<_>>()
                .join(" ")
        ));
        match self {
            Self::Network(ip) => reprint_reset::netmaint::send_network(*ip, data, what, &log)
                .map_err(|e| e.to_string()),
            Self::Usb(path) => usb_send(path.as_deref(), data, what),
        }
    }
}

#[cfg(windows)]
fn usb_list() -> Result<(), String> {
    let list = reprint_reset::windows_usb::UsbPrintDevice::enumerate();
    if list.is_empty() {
        println!("Nenhuma impressora USB encontrada.");
    }
    for info in list {
        let mut dev = DeviceEntry::usb(info.device_path.clone(), info.id1284.clone());
        dev.serial = info.serial.clone();
        let serial = dev.serial();
        let mut path = info.device_path.clone();
        if let Some(serial) = &serial {
            path = path.replace(serial.as_str(), "[oculto]");
            // Serial codificado em hex no caminho também não vai para a tela/log.
            let hex: String = serial.bytes().map(|b| format!("{b:02X}")).collect();
            path = path.replace(&hex, "[oculto]");
            path = path.replace(&hex.to_ascii_lowercase(), "[oculto]");
        }
        println!(
            "{}\n  Nº de série: {}\n  {}",
            info.id1284
                .as_deref()
                .map(reprint_reset::discovery::redact_serial)
                .unwrap_or_else(|| "(sem ID)".to_string()),
            serial.as_deref().unwrap_or("não informado"),
            path
        );
    }
    Ok(())
}

#[cfg(not(windows))]
fn usb_list() -> Result<(), String> {
    Err("USB direto só está disponível na versão para Windows; aqui use --ip".into())
}

#[cfg(windows)]
fn resolve_usb_path(path: Option<&str>) -> Result<String, String> {
    if let Some(p) = path {
        if !p.is_empty() {
            return Ok(p.to_string());
        }
    }
    let list = reprint_reset::windows_usb::UsbPrintDevice::enumerate();
    list.iter()
        .find(|i| {
            i.id1284
                .as_deref()
                .map(|id| id.to_ascii_uppercase().contains("EPSON"))
                .unwrap_or(false)
        })
        .or_else(|| list.first())
        .map(|i| i.device_path.clone())
        .ok_or_else(|| "nenhuma impressora USB encontrada".to_string())
}

#[cfg(windows)]
fn usb_ctrl(path: Option<&str>) -> Result<Box<dyn CtrlChannel>, String> {
    let path = resolve_usb_path(path)?;
    let channel = reprint_reset::windows_usb::open_usb_ctrl(&path, |m| println!("{m}"))
        .map_err(|e| e.to_string())?;
    Ok(Box::new(channel))
}

#[cfg(not(windows))]
fn usb_ctrl(_path: Option<&str>) -> Result<Box<dyn CtrlChannel>, String> {
    Err("USB direto só está disponível na versão para Windows; aqui use --ip".into())
}

#[cfg(windows)]
fn usb_send(path: Option<&str>, data: &[u8], what: &str) -> Result<(), String> {
    use reprint_reset::d4::RawDevice;
    let path = resolve_usb_path(path)?;
    println!("Enviando {what} pela USB ({} bytes)...", data.len());
    let mut dev =
        reprint_reset::windows_usb::UsbPrintDevice::open(&path).map_err(|e| e.to_string())?;
    dev.write(data, Duration::from_secs(10))
        .map_err(|e| e.to_string())?;
    println!("Comando entregue à impressora.");
    Ok(())
}

#[cfg(not(windows))]
fn usb_send(_path: Option<&str>, _data: &[u8], _what: &str) -> Result<(), String> {
    Err("USB direto só está disponível na versão para Windows; aqui use --ip".into())
}

fn parse_opts(args: &[String]) -> HashMap<String, Option<String>> {
    let mut opts = HashMap::new();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if let Some(name) = a.strip_prefix("--") {
            if i + 1 < args.len() && !args[i + 1].starts_with("--") {
                opts.insert(name.to_string(), Some(args[i + 1].clone()));
                i += 2;
            } else {
                opts.insert(name.to_string(), None);
                i += 1;
            }
        } else {
            i += 1;
        }
    }
    opts
}

fn required_model(
    opts: &HashMap<String, Option<String>>,
) -> Result<(&'static modeldb::ModelSpec, String), String> {
    let name = opts
        .get("modelo")
        .cloned()
        .flatten()
        .ok_or("informe --modelo, por exemplo --modelo L355")?;
    modeldb::find(&name).ok_or_else(|| format!("modelo '{name}' não está na base"))
}

fn counter_command(cmd: &str, args: &[String]) -> Result<(), String> {
    let opts = parse_opts(args);
    let (spec, name) = required_model(&opts)?;
    let target = Target::from_opts(&opts)?;
    if cmd == "zerar" && !opts.contains_key("confirmo") {
        return Err(
            "zerar contadores exige --confirmo. Confira antes: almofada cheia precisa ser trocada/lavada ou ter reservatório externo, senão vaza."
                .into(),
        );
    }
    let mut dev = target.device_entry();
    let mut channel = target.ctrl_channel()?;
    let log = |m: String| println!("{m}");
    let result = match cmd {
        "ler" => service::read_counters(&mut dev, spec, channel.as_mut(), &log),
        "zerar" => service::reset_counters(
            &dev,
            spec,
            &name,
            channel.as_mut(),
            &data_folder(),
            &timestamp(),
            &log,
        ),
        _ => service::dump_eeprom(
            &dev,
            spec,
            &name,
            channel.as_mut(),
            &data_folder(),
            &timestamp(),
            &log,
        ),
    };
    for cell in &result.cells {
        if cmd != "dump" {
            println!(
                "  {:<45} atual={} vai virar={} {}",
                cell.desc,
                cell.current
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "não lido".into()),
                cell.reset_value,
                match cell.current {
                    None => "(não foi lido)",
                    Some(v) if v == cell.reset_value => "(já está zerado)",
                    Some(_) => "(será zerado)",
                }
            );
        }
    }
    println!("{}", result.message);
    if let Some(f) = &result.backup_file {
        println!("Arquivo: {}", f.display());
    }
    if result.ok {
        Ok(())
    } else {
        Err(result.message)
    }
}

fn restore_command(args: &[String]) -> Result<(), String> {
    let file = args
        .first()
        .ok_or("uso: restaurar <arquivo> --modelo M --ip X --confirmo")?;
    let opts = parse_opts(&args[1..]);
    if !opts.contains_key("confirmo") {
        return Err("restaurar backup exige --confirmo".into());
    }
    let (spec, _name) = required_model(&opts)?;
    let target = Target::from_opts(&opts)?;
    let text = std::fs::read_to_string(file).map_err(|e| e.to_string())?;
    let values = service::load_backup_text(&text);
    let mut channel = target.ctrl_channel()?;
    let log = |m: String| println!("{m}");
    let result = service::restore_backup(spec, &values, channel.as_mut(), &log);
    println!("{}", result.message);
    if result.ok {
        Ok(())
    } else {
        Err(result.message)
    }
}

fn wait_for(
    target: &Target,
    what: &str,
    kind: WaitKind,
    power: bool,
    fallback_secs: u64,
) -> Result<WaitOutcome, String> {
    let mut channel = target.ctrl_channel()?;
    let cancel = AtomicBool::new(false);
    let config = WaitConfig {
        max_wait: Duration::from_secs(if power { 15 * 60 } else { 6 * 60 }),
        ..WaitConfig::default()
    };
    let (outcome, last, elapsed) = wait_until_finished(
        || {
            channel
                .send(&encode(b"st", &[0x01]))
                .as_deref()
                .and_then(parse_status)
        },
        config,
        kind,
        &cancel,
        |st, t| {
            println!(
                "{what} em andamento — impressora: {} ({})",
                st.text(),
                fmt_secs(t.as_secs())
            )
        },
        |m| println!("{m}"),
    );
    match outcome {
        WaitOutcome::Finished => {
            println!("{what} terminou (levou {}).", fmt_secs(elapsed.as_secs()));
            Ok(outcome)
        }
        WaitOutcome::FinishedUnconfirmed => {
            println!(
                "{what}: a impressora ficou pronta o tempo todo e o status não confirmou a impressão. Confira a folha."
            );
            Ok(outcome)
        }
        WaitOutcome::NotStarted => Err(format!(
            "A impressora não iniciou \"{what}\": ela ficou pronta o tempo todo, então o comando foi ignorado e nada foi executado. \
             Isso pode acontecer com limpeza seletiva (preto/coloridas) em modelo que não respeita o grupo."
        )),
        WaitOutcome::Error => Err(format!(
            "A impressora informou: {}. O processo foi interrompido.",
            last.map(|s| s.text()).unwrap_or_default()
        )),
        WaitOutcome::Unknown => {
            // Status indisponível após comando entregue: espera estimada
            // tentando reabrir o canal espaçado; power segue sem
            // confirmação para não encadear o próximo ciclo.
            let rest = fallback_secs.saturating_sub(elapsed.as_secs());
            println!(
                "Status indisponível após o comando entregue. Aguardando {} (tempo estimado), tentando reabrir o status.",
                fmt_secs(rest)
            );
            let deadline = std::time::Instant::now() + Duration::from_secs(rest);
            let mut next_attempt = std::time::Instant::now() + Duration::from_secs(15);
            while std::time::Instant::now() < deadline {
                if std::time::Instant::now() >= next_attempt {
                    if let Ok(mut fresh) = target.ctrl_channel() {
                        if let Some(st) = fresh
                            .send(&encode(b"st", &[0x01]))
                            .as_deref()
                            .and_then(parse_status)
                        {
                            if st.ready() {
                                println!("{what} terminou (status voltou: {}).", st.text());
                                return Ok(WaitOutcome::Finished);
                            }
                        }
                    }
                    next_attempt = std::time::Instant::now() + Duration::from_secs(15);
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            if power {
                println!("Fim da power cleaning não confirmado pelo status.");
                Ok(WaitOutcome::Unknown)
            } else {
                println!("{what} concluído pelo tempo estimado, sem confirmação do status.");
                Ok(WaitOutcome::FinishedUnconfirmed)
            }
        }
        WaitOutcome::Timeout => {
            println!(
                "Aviso: a impressora continua ocupada depois de {}.",
                fmt_secs(elapsed.as_secs())
            );
            Ok(outcome)
        }
        WaitOutcome::Cancelled => Err("interrompido".into()),
    }
}

fn nozzle_command(args: &[String]) -> Result<(), String> {
    let opts = parse_opts(args);
    let target = Target::from_opts(&opts)?;
    println!("Coloque uma folha A4 na impressora.");
    target.send_maintenance(&build_nozzle_check(), "teste de bicos")?;
    wait_for(&target, "Teste de bicos", WaitKind::NozzleCheck, false, 30)?;
    target.send_maintenance(&build_job_end(), "fim do trabalho (JE)")?;
    println!("Teste de bicos concluído. Confira a folha: linhas falhadas indicam bicos entupidos.");
    Ok(())
}

fn clean_command(args: &[String]) -> Result<(), String> {
    let opts = parse_opts(args);
    let target = Target::from_opts(&opts)?;
    let strength = parse_strength(opts.get("forca").cloned().flatten().as_ref())?;
    let group = parse_group(opts.get("grupo").cloned().flatten().as_ref())?;
    let count: u32 = opts
        .get("vezes")
        .cloned()
        .flatten()
        .map(|v| v.parse().map_err(|_| format!("--vezes inválido: {v}")))
        .transpose()?
        .unwrap_or(1);
    if !is_cleaning_sequence_allowed(strength, count) {
        return Err(format!(
            "trava de segurança: {} limpeza(s) na força {} seriam {} power cleanings; o máximo por sequência é 2. Reduza --vezes.",
            count,
            strength.name_pt(),
            power_cycles(strength, count)
        ));
    }
    if !opts.contains_key("confirmo") {
        return Err("limpeza exige --confirmo".into());
    }
    let power = strength != CleaningStrength::Fraca;
    if power && !opts.contains_key("conferi-tanques-e-almofada") {
        return Err(
            "power cleaning gasta bastante tinta e enche a almofada. Confira tanques, almofada/reservatório e vazamentos e repita com --conferi-tanques-e-almofada."
                .into(),
        );
    }
    let cycles = strength.cycles();
    for i in 1..=count {
        for c in 1..=cycles {
            let what = if cycles == 1 {
                format!("Limpeza {i} de {count}")
            } else {
                format!("Limpeza {i} de {count} (power {c} de {cycles})")
            };
            target.send_maintenance(
                &build_head_cleaning_group(now_parts(), strength, group),
                &format!(
                    "limpeza da cabeça ({}, {})",
                    strength.name_pt(),
                    group.name_pt()
                ),
            )?;
            let outcome = wait_for(
                &target,
                &what,
                WaitKind::Cleaning,
                power,
                if power { 420 } else { 120 },
            )?;
            let has_next = c < cycles || i < count;
            if has_next
                && (outcome == WaitOutcome::Timeout || (power && outcome == WaitOutcome::Unknown))
            {
                return Err(format!(
                    "Não confirmei o fim de \"{what}\", então parei aqui para não enviar outro comando com a impressora possivelmente ocupada."
                ));
            }
            if power && c < cycles {
                println!("Confira tanques, almofada e vazamentos antes da segunda power cleaning.");
                if !opts.contains_key("conferi-tanques-e-almofada") {
                    return Err("segunda power cleaning sem conferência".into());
                }
            }
        }
    }
    println!("Limpeza concluída.");
    Ok(())
}

fn update_command(args: &[String]) -> Result<(), String> {
    use reprint_reset::update::{
        check_latest, download_and_install, latest_release_api_url, SystemHttpClient, Version,
        CURRENT_VERSION,
    };
    let opts = parse_opts(args);
    let current =
        Version::parse(CURRENT_VERSION).ok_or_else(|| "versão atual inválida".to_string())?;
    let mut client = SystemHttpClient;
    println!("Versão atual: {CURRENT_VERSION}. Procurando atualização no GitHub...");
    let Some(release) = check_latest(&mut client, &latest_release_api_url(), &current)? else {
        println!("Você já está na versão mais recente.");
        return Ok(());
    };
    println!("Nova versão disponível: {}.", release.tag);
    if opts.contains_key("verificar") {
        return Ok(());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    download_and_install(&mut client, &release, &exe)?;
    println!(
        "Atualizado para {}. Feche e abra o programa para usar a nova versão.",
        release.tag
    );
    Ok(())
}

fn parse_group(value: Option<&String>) -> Result<CleaningGroup, String> {
    match value.map(|s| s.to_ascii_lowercase()).as_deref() {
        None | Some("todas") => Ok(CleaningGroup::Todas),
        Some("preto") => Ok(CleaningGroup::Preto),
        Some("coloridas") | Some("cores") => Ok(CleaningGroup::Coloridas),
        Some(other) => Err(format!(
            "grupo inválido: {other} (use todas|preto|coloridas; não há cor isolada)"
        )),
    }
}

fn parse_strength(value: Option<&String>) -> Result<CleaningStrength, String> {
    match value.map(|s| s.to_ascii_lowercase()).as_deref() {
        None | Some("fraca") => Ok(CleaningStrength::Fraca),
        Some("media") | Some("média") => Ok(CleaningStrength::Media),
        Some("forte") => Ok(CleaningStrength::Forte),
        Some(other) => Err(format!("força inválida: {other} (use fraca|media|forte)")),
    }
}

fn fmt_secs(s: u64) -> String {
    format!("{}:{:02}", s / 60, s % 60)
}

fn data_folder() -> PathBuf {
    if let Ok(dir) = std::env::var("REPRINT_DATA_DIR") {
        return PathBuf::from(dir);
    }
    let home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home).join("Documents").join("Reprint Reset")
}
