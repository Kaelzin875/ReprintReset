// SPDX-License-Identifier: AGPL-3.0-or-later
//! Inicialização segura da interface gráfica: nunca deixar o usuário sem
//! programa por falha da interface moderna (egui/eframe, OpenGL/glow).
//!
//! A criação do contexto OpenGL acontece numa janela temporária ("dummy
//! window" do winit/glutin); em máquina com driver de vídeo problemático
//! esse passo pode derrubar o processo inteiro (instrução referenciando
//! memória 0x0000000000000000) antes de qualquer código nosso rodar de
//! novo — nem `Result` de erro chega. Por isso a proteção é em camadas:
//!
//! 1. Se `eframe::run_native` retornar erro, abre a GUI Win32 antiga no
//!    mesmo processo, registrando em `registro.log`.
//! 2. Marcador de inicialização: antes de iniciar o egui grava
//!    `inicializacao-egui.txt` (estado, versão e pid) na pasta de dados e
//!    apaga após o primeiro quadro desenhado com sucesso. Se na abertura o
//!    marcador "iniciando" da **mesma versão** ainda existir, a abertura
//!    anterior morreu antes do primeiro quadro: abre direto a Win32 e
//!    rotaciona o marcador para "bloqueado" daquela versão — continua na
//!    Win32 enquanto for essa versão (sem alternar crash/abertura), mas
//!    uma versão futura tenta a interface moderna de novo.
//! 3. Reinício automático pós-atualização: o processo novo recebe
//!    `--reiniciar-apos <pid>` e aguarda o antigo sair (pid + mutex
//!    nomeado de instância) antes de abrir a GUI, para não criar o
//!    contexto OpenGL com o processo antigo ainda fechando. Com tempo
//!    limite: se o antigo travar, abre mesmo assim.
//!
//! A lógica de decisão é pura/testável fora do Windows; só o mutex e a
//! consulta de processo vivo usam Win32.

use std::path::{Path, PathBuf};
use std::time::Duration;

/// Argumento interno do reinício automático: `--reiniciar-apos <pid>`.
pub const RESTART_ARG: &str = "--reiniciar-apos";
/// Tempo máximo aguardando o processo antigo sair no reinício.
pub const RESTART_PID_TIMEOUT: Duration = Duration::from_secs(10);
/// Tempo máximo aguardando o mutex de instância no reinício.
pub const RESTART_MUTEX_TIMEOUT: Duration = Duration::from_secs(5);
/// Intervalo de consulta enquanto aguarda o processo antigo.
pub const RESTART_POLL: Duration = Duration::from_millis(100);

const MARKER_FILE: &str = "inicializacao-egui.txt";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkerState {
    /// egui foi iniciado e ainda não desenhou o primeiro quadro.
    Starting,
    /// egui falhou nesta versão: usar a Win32 até sair versão nova.
    Blocked,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Marker {
    pub state: MarkerState,
    pub version: String,
    pub pid: Option<u32>,
}

pub fn marker_path(folder: &Path) -> PathBuf {
    folder.join(MARKER_FILE)
}

/// Lê o marcador, se existir e for aproveitável. Arquivo ilegível/corrompido
/// vira marcador "iniciando" de versão desconhecida: a decisão tenta o egui
/// uma vez (o marcador é sobrescrito com a versão atual antes disso), então
/// não há risco de laço infinito de crash.
pub fn read_marker(folder: &Path) -> Option<Marker> {
    let text = std::fs::read_to_string(marker_path(folder)).ok()?;
    Some(parse_marker(&text))
}

pub fn parse_marker(text: &str) -> Marker {
    let mut state = MarkerState::Starting;
    let mut version = String::new();
    let mut pid = None;
    for line in text.lines() {
        let line = line.trim();
        if let Some(v) = line.strip_prefix("estado=") {
            state = if v.trim() == "bloqueado" {
                MarkerState::Blocked
            } else {
                MarkerState::Starting
            };
        } else if let Some(v) = line.strip_prefix("versao=") {
            version = v.trim().to_string();
        } else if let Some(v) = line.strip_prefix("pid=") {
            pid = v.trim().parse::<u32>().ok().filter(|p| *p > 0);
        } else if version.is_empty() && !line.is_empty() {
            // Formato simples (só a versão numa linha), por tolerância.
            version = line.to_string();
        }
    }
    Marker {
        state,
        version,
        pid,
    }
}

pub fn write_marker(
    folder: &Path,
    state: MarkerState,
    version: &str,
    pid: u32,
) -> std::io::Result<()> {
    use std::io::Write;
    std::fs::create_dir_all(folder)?;
    let estado = match state {
        MarkerState::Starting => "iniciando",
        MarkerState::Blocked => "bloqueado",
    };
    let mut file = std::fs::File::create(marker_path(folder))?;
    writeln!(file, "estado={estado}")?;
    writeln!(file, "versao={version}")?;
    writeln!(file, "pid={pid}")?;
    // O marcador só serve se sobreviver ao crash: força a gravação.
    file.sync_all()
}

/// Apaga o marcador somente se ele for deste processo (um processo novo do
/// reinício pode já ter gravado o dele; não apagar o marcador alheio).
pub fn clear_own_marker(folder: &Path, pid: u32) {
    if let Some(marker) = read_marker(folder) {
        if marker.pid == Some(pid) {
            let _ = std::fs::remove_file(marker_path(folder));
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuiDecision {
    /// Abrir a interface moderna (egui).
    Egui,
    /// Usuário pediu `gui-win32` explicitamente.
    Win32Requested,
    /// Build sem egui (ex.: executável Windows 7).
    Win32EguiUnavailable,
    /// A abertura anterior desta versão morreu antes do primeiro quadro.
    Win32PreviousCrash,
    /// egui já falhou nesta versão; Win32 até sair versão nova.
    Win32Blocked,
}

/// Decisão pura de qual interface abrir, a partir do marcador anterior.
pub fn decide_gui(
    marker: Option<&Marker>,
    current_version: &str,
    win32_requested: bool,
    egui_available: bool,
) -> GuiDecision {
    if win32_requested {
        return GuiDecision::Win32Requested;
    }
    if !egui_available {
        return GuiDecision::Win32EguiUnavailable;
    }
    match marker {
        // Marcador de outra versão (mais antiga ou desconhecida): versão
        // nova tenta a interface moderna de novo.
        Some(m) if m.version == current_version => match m.state {
            MarkerState::Starting => GuiDecision::Win32PreviousCrash,
            MarkerState::Blocked => GuiDecision::Win32Blocked,
        },
        _ => GuiDecision::Egui,
    }
}

/// Dados da abertura da GUI (para a orquestração testável).
pub struct GuiLaunch<'a> {
    pub folder: &'a Path,
    pub version: &'a str,
    pub pid: u32,
    pub win32_requested: bool,
    pub egui_available: bool,
}

/// Abre a GUI com todas as proteções: marcador, queda automática para a
/// Win32 em erro do egui e registro em log (via `log`). Só devolve erro se
/// nem a interface alternativa abrir.
pub fn run_gui_with_fallback<E, W>(
    launch: &GuiLaunch<'_>,
    run_egui: E,
    run_win32: W,
    log: &dyn Fn(&str),
) -> Result<(), String>
where
    E: FnOnce() -> Result<(), String>,
    W: FnOnce() -> Result<(), String>,
{
    let marker = read_marker(launch.folder);
    match decide_gui(
        marker.as_ref(),
        launch.version,
        launch.win32_requested,
        launch.egui_available,
    ) {
        GuiDecision::Win32Requested | GuiDecision::Win32EguiUnavailable => run_win32(),
        GuiDecision::Win32PreviousCrash => {
            log(&format!(
                "A abertura anterior da versão {} fechou de forma inesperada ao iniciar a interface moderna (possível falha de OpenGL/driver de vídeo). Abrindo a interface alternativa (Win32); a moderna será tentada de novo numa versão futura.",
                launch.version
            ));
            // Rotaciona para "bloqueado" desta versão: não alterna entre
            // crash e abertura, e a próxima versão tenta o egui de novo.
            let _ = write_marker(
                launch.folder,
                MarkerState::Blocked,
                launch.version,
                launch.pid,
            );
            run_win32()
        }
        GuiDecision::Win32Blocked => {
            log(&format!(
                "Interface moderna desativada na versão {} após falha de inicialização anterior; abrindo a interface alternativa (Win32).",
                launch.version
            ));
            run_win32()
        }
        GuiDecision::Egui => {
            if let Err(e) = write_marker(
                launch.folder,
                MarkerState::Starting,
                launch.version,
                launch.pid,
            ) {
                // Sem marcador ainda vale tentar: o erro retornado pelo
                // egui continua caindo para a Win32 abaixo.
                log(&format!(
                    "Aviso: não consegui gravar o marcador de inicialização ({e}); abrindo a interface moderna mesmo assim."
                ));
            }
            match run_egui() {
                Ok(()) => {
                    // Saída normal (o primeiro quadro já apagou; isto cobre
                    // fechar antes dele sem parecer crash na próxima vez).
                    clear_own_marker(launch.folder, launch.pid);
                    Ok(())
                }
                Err(e) => {
                    log(&format!(
                        "A interface moderna (egui/OpenGL) não abriu: {e}. Abrindo a interface alternativa (Win32)."
                    ));
                    let _ = write_marker(
                        launch.folder,
                        MarkerState::Blocked,
                        launch.version,
                        launch.pid,
                    );
                    run_win32().map_err(|e2| {
                        format!(
                            "a interface moderna não abriu ({e}) e a alternativa também falhou ({e2})"
                        )
                    })
                }
            }
        }
    }
}

/// Argumentos para o processo novo do reinício automático. Sem
/// `gui-win32` de propósito: a versão nova tenta a interface moderna de
/// novo (o marcador é por versão); se ela falhar, a proteção volta para a
/// Win32 sozinha, sem prender o usuário na interface antiga para sempre.
pub fn restart_args(pid: u32) -> Vec<String> {
    vec![RESTART_ARG.to_string(), pid.to_string()]
}

/// Extrai o pid do processo antigo de `--reiniciar-apos <pid>`, se válido.
pub fn parse_restart_pid(args: &[String]) -> Option<u32> {
    let pos = args.iter().position(|a| a == RESTART_ARG)?;
    args.get(pos + 1)
        .and_then(|v| v.parse::<u32>().ok())
        .filter(|p| *p > 0)
}

/// Os argumentos pedem abertura da GUI? (vazio, `gui-win32` e/ou o
/// argumento interno de reinício; qualquer outra coisa é linha de comando.)
pub fn is_gui_args(args: &[String]) -> bool {
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "gui-win32" => i += 1,
            RESTART_ARG => {
                // Valor ausente/inválido não vira comando desconhecido:
                // continua sendo abertura da GUI, só sem espera.
                i += if i + 1 < args.len() { 2 } else { 1 };
            }
            _ => return false,
        }
    }
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestartWait {
    /// Sem pid de reinício (ou pid é o próprio): nada a aguardar.
    NotNeeded,
    /// Processo antigo saiu.
    Exited,
    /// Tempo limite esgotado com o antigo ainda vivo: abrir mesmo assim.
    TimedOut,
}

/// Aguarda o processo antigo sair, com tempo limite. `is_alive`/`sleep`
/// injetáveis para teste fora do Windows.
pub fn wait_for_previous_process(
    restart_pid: Option<u32>,
    own_pid: u32,
    timeout: Duration,
    poll: Duration,
    is_alive: &dyn Fn(u32) -> bool,
    sleep: &dyn Fn(Duration),
) -> RestartWait {
    let Some(pid) = restart_pid.filter(|p| *p > 0 && *p != own_pid) else {
        return RestartWait::NotNeeded;
    };
    let mut waited = Duration::ZERO;
    loop {
        if !is_alive(pid) {
            return RestartWait::Exited;
        }
        if waited >= timeout {
            return RestartWait::TimedOut;
        }
        let step = poll.min(timeout - waited);
        sleep(step);
        waited += step;
    }
}

/// Processo ainda vivo? (Windows; fora dele, sempre "não" — a espera de
/// reinício só existe no Windows.)
#[cfg(windows)]
pub fn process_is_alive(pid: u32) -> bool {
    const SYNCHRONIZE: u32 = 0x0010_0000;
    const WAIT_TIMEOUT: u32 = 0x0000_0102;
    const ERROR_ACCESS_DENIED: i32 = 5;
    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
        fn WaitForSingleObject(handle: isize, milliseconds: u32) -> u32;
        fn CloseHandle(handle: isize) -> i32;
        fn GetLastError() -> i32;
    }
    unsafe {
        let handle = OpenProcess(SYNCHRONIZE, 0, pid);
        if handle == 0 {
            // Sem permissão de abrir = processo existe; pid inexistente
            // devolve outro erro (ERROR_INVALID_PARAMETER).
            return GetLastError() == ERROR_ACCESS_DENIED;
        }
        let alive = WaitForSingleObject(handle, 0) == WAIT_TIMEOUT;
        CloseHandle(handle);
        alive
    }
}

#[cfg(not(windows))]
pub fn process_is_alive(_pid: u32) -> bool {
    false
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MutexOutcome {
    /// Mutex adquirido: somos a instância da GUI.
    Acquired,
    /// Dono anterior morreu sem liberar (crash): adquirido mesmo assim.
    AbandonedAcquired,
    /// Outra instância está com o mutex (tempo de espera esgotado).
    AlreadyRunning,
    /// Não deu para criar/aguardar o mutex; seguir sem ele.
    Unavailable,
}

/// Guarda do mutex nomeado de instância da GUI. Segurar enquanto a GUI
/// estiver aberta; o processo novo do reinício aguarda a liberação (saída
/// do antigo) antes de abrir a janela. Fora do Windows é um marcador vazio.
pub struct InstanceMutex {
    #[cfg(windows)]
    handle: isize,
    #[cfg(windows)]
    owned: bool,
}

/// Tenta adquirir o mutex de instância aguardando até `wait`. Nunca impede
/// a abertura: quem chama decide (no reinício aguarda; numa abertura normal
/// com outra instância aberta, registra e abre mesmo assim).
pub fn acquire_instance_mutex(wait: Duration) -> (InstanceMutex, MutexOutcome) {
    #[cfg(windows)]
    {
        const WAIT_OBJECT_0: u32 = 0;
        const WAIT_ABANDONED: u32 = 0x0000_0080;
        const WAIT_TIMEOUT: u32 = 0x0000_0102;
        #[link(name = "kernel32")]
        extern "system" {
            fn CreateMutexW(
                attrs: *const core::ffi::c_void,
                initial_owner: i32,
                name: *const u16,
            ) -> isize;
            fn WaitForSingleObject(handle: isize, milliseconds: u32) -> u32;
            fn CloseHandle(handle: isize) -> i32;
        }
        // Local\ = por sessão do usuário; nome fixo do programa.
        let name: Vec<u16> = "Local\\ReprintResetRust-GUI\0".encode_utf16().collect();
        unsafe {
            let handle = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
            if handle == 0 {
                return (
                    InstanceMutex {
                        handle: 0,
                        owned: false,
                    },
                    MutexOutcome::Unavailable,
                );
            }
            let wait_ms = wait.as_millis().min(u32::MAX as u128) as u32;
            match WaitForSingleObject(handle, wait_ms) {
                WAIT_OBJECT_0 => (
                    InstanceMutex {
                        handle,
                        owned: true,
                    },
                    MutexOutcome::Acquired,
                ),
                WAIT_ABANDONED => (
                    InstanceMutex {
                        handle,
                        owned: true,
                    },
                    MutexOutcome::AbandonedAcquired,
                ),
                WAIT_TIMEOUT => {
                    CloseHandle(handle);
                    (
                        InstanceMutex {
                            handle: 0,
                            owned: false,
                        },
                        MutexOutcome::AlreadyRunning,
                    )
                }
                _ => {
                    CloseHandle(handle);
                    (
                        InstanceMutex {
                            handle: 0,
                            owned: false,
                        },
                        MutexOutcome::Unavailable,
                    )
                }
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = wait;
        (InstanceMutex {}, MutexOutcome::Acquired)
    }
}

#[cfg(windows)]
impl Drop for InstanceMutex {
    fn drop(&mut self) {
        #[link(name = "kernel32")]
        extern "system" {
            fn ReleaseMutex(handle: isize) -> i32;
            fn CloseHandle(handle: isize) -> i32;
        }
        unsafe {
            if self.owned && self.handle != 0 {
                ReleaseMutex(self.handle);
            }
            if self.handle != 0 {
                CloseHandle(self.handle);
            }
        }
    }
}
