// SPDX-License-Identifier: AGPL-3.0-or-later
//! Proteção de inicialização da GUI: marcador de crash da interface
//! moderna (egui/OpenGL), queda automática para a Win32 e espera do
//! processo antigo no reinício automático. Tudo fora do Windows, com
//! interfaces falsas.

use reprint_reset::startup::{
    clear_own_marker, decide_gui, is_gui_args, marker_path, parse_marker, parse_restart_pid,
    read_marker, restart_args, run_gui_with_fallback, wait_for_previous_process, write_marker,
    GuiDecision, GuiLaunch, Marker, MarkerState, RestartWait,
};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

fn temp_folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "reprint-startup-test-{}-{name}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn make_launch<'a>(folder: &'a std::path::Path, version: &'a str) -> GuiLaunch<'a> {
    GuiLaunch {
        folder,
        version,
        pid: 4242,
        win32_requested: false,
        egui_available: true,
    }
}

#[test]
fn decisao_pura_do_marcador() {
    let starting = Marker {
        state: MarkerState::Starting,
        version: "2.1.2".into(),
        pid: Some(1),
    };
    let blocked = Marker {
        state: MarkerState::Blocked,
        ..starting.clone()
    };
    // Sem marcador: interface moderna.
    assert_eq!(decide_gui(None, "2.1.2", false, true), GuiDecision::Egui);
    // Crash na abertura anterior da mesma versão: Win32.
    assert_eq!(
        decide_gui(Some(&starting), "2.1.2", false, true),
        GuiDecision::Win32PreviousCrash
    );
    // Já bloqueada nesta versão: continua Win32.
    assert_eq!(
        decide_gui(Some(&blocked), "2.1.2", false, true),
        GuiDecision::Win32Blocked
    );
    // Versão futura tenta a moderna de novo (não fica presa para sempre).
    assert_eq!(
        decide_gui(Some(&starting), "2.1.3", false, true),
        GuiDecision::Egui
    );
    assert_eq!(
        decide_gui(Some(&blocked), "2.1.3", false, true),
        GuiDecision::Egui
    );
    // Pedido explícito e build sem egui (Win7) vencem o marcador.
    assert_eq!(
        decide_gui(None, "2.1.2", true, true),
        GuiDecision::Win32Requested
    );
    assert_eq!(
        decide_gui(None, "2.1.2", false, false),
        GuiDecision::Win32EguiUnavailable
    );
}

#[test]
fn marcador_grava_le_e_apaga_so_o_proprio() {
    let folder = temp_folder("marcador");
    assert!(read_marker(&folder).is_none());
    write_marker(&folder, MarkerState::Starting, "2.1.2", 111).unwrap();
    let marker = read_marker(&folder).unwrap();
    assert_eq!(marker.state, MarkerState::Starting);
    assert_eq!(marker.version, "2.1.2");
    assert_eq!(marker.pid, Some(111));
    // Outro processo (reinício) não apaga o marcador alheio.
    clear_own_marker(&folder, 222);
    assert!(marker_path(&folder).exists());
    clear_own_marker(&folder, 111);
    assert!(!marker_path(&folder).exists());
    // Conteúdo corrompido: versão desconhecida, tenta o egui uma vez.
    std::fs::write(marker_path(&folder), "lixo qualquer").unwrap();
    let marker = read_marker(&folder).unwrap();
    assert_eq!(
        decide_gui(Some(&marker), "2.1.2", false, true),
        GuiDecision::Egui
    );
    assert_eq!(parse_marker("2.0.0").version, "2.0.0");
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn sem_marcador_abre_egui_com_marcador_gravado_antes() {
    let folder = temp_folder("egui-ok");
    let logs = Rc::new(RefCell::new(Vec::new()));
    let logs2 = Rc::clone(&logs);
    let folder2 = folder.clone();
    let result = run_gui_with_fallback(
        &make_launch(&folder, "2.1.2"),
        move || {
            // Antes do egui abrir, o marcador "iniciando" já existe: se o
            // processo morrer aqui (dummy window), ele fica para trás.
            let marker = read_marker(&folder2).expect("marcador gravado antes do egui");
            assert_eq!(marker.state, MarkerState::Starting);
            assert_eq!(marker.version, "2.1.2");
            assert_eq!(marker.pid, Some(4242));
            // Primeiro quadro com sucesso apaga o marcador.
            clear_own_marker(&folder2, 4242);
            Ok(())
        },
        || panic!("Win32 não deveria abrir"),
        &move |msg| logs2.borrow_mut().push(msg.to_string()),
    );
    assert!(result.is_ok());
    assert!(!marker_path(&folder).exists());
    assert!(logs.borrow().is_empty());
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn crash_anterior_abre_win32_e_bloqueia_so_esta_versao() {
    let folder = temp_folder("crash-anterior");
    // Abertura anterior morreu antes do primeiro quadro.
    write_marker(&folder, MarkerState::Starting, "2.1.2", 999).unwrap();
    let logs = Rc::new(RefCell::new(Vec::new()));
    let logs2 = Rc::clone(&logs);
    let opened = Rc::new(RefCell::new(Vec::new()));
    let opened2 = Rc::clone(&opened);
    let result = run_gui_with_fallback(
        &make_launch(&folder, "2.1.2"),
        || panic!("egui não deveria tentar de novo nesta versão"),
        move || {
            opened2.borrow_mut().push("win32");
            Ok(())
        },
        &move |msg| logs2.borrow_mut().push(msg.to_string()),
    );
    assert!(result.is_ok());
    assert_eq!(*opened.borrow(), vec!["win32"]);
    assert!(logs.borrow()[0].contains("interface alternativa"));
    // Marcador rotacionado para bloqueado desta versão...
    let marker = read_marker(&folder).unwrap();
    assert_eq!(marker.state, MarkerState::Blocked);
    assert_eq!(marker.version, "2.1.2");
    // ...então a próxima abertura continua na Win32 (sem alternar crash),
    // mas a versão seguinte tenta a moderna de novo.
    let result = run_gui_with_fallback(
        &make_launch(&folder, "2.1.2"),
        || panic!("egui bloqueado nesta versão"),
        || Ok(()),
        &|_| {},
    );
    assert!(result.is_ok());
    let result = run_gui_with_fallback(
        &make_launch(&folder, "2.1.3"),
        || Ok(()),
        || panic!("versão nova tenta o egui"),
        &|_| {},
    );
    assert!(result.is_ok());
    assert!(!marker_path(&folder).exists());
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn erro_do_egui_cai_para_win32_no_mesmo_processo() {
    let folder = temp_folder("egui-erro");
    let logs = Rc::new(RefCell::new(Vec::new()));
    let logs2 = Rc::clone(&logs);
    let result = run_gui_with_fallback(
        &make_launch(&folder, "2.1.2"),
        || Err("falha ao criar contexto OpenGL".to_string()),
        || Ok(()),
        &move |msg| logs2.borrow_mut().push(msg.to_string()),
    );
    assert!(result.is_ok(), "usuário nunca fica sem programa");
    assert!(logs.borrow()[0].contains("OpenGL"));
    assert!(logs.borrow()[0].contains("Win32"));
    // E a próxima abertura desta versão já vai direto para a Win32.
    let marker = read_marker(&folder).unwrap();
    assert_eq!(marker.state, MarkerState::Blocked);
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn erro_nas_duas_interfaces_devolve_erro_completo() {
    let folder = temp_folder("ambas-erro");
    let result = run_gui_with_fallback(
        &make_launch(&folder, "2.1.2"),
        || Err("sem OpenGL".to_string()),
        || Err("sem janela".to_string()),
        &|_| {},
    );
    let err = result.unwrap_err();
    assert!(err.contains("sem OpenGL") && err.contains("sem janela"));
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn win32_explicito_nao_mexe_no_marcador() {
    let folder = temp_folder("win32-explicito");
    write_marker(&folder, MarkerState::Starting, "2.1.2", 999).unwrap();
    let mut launch = make_launch(&folder, "2.1.2");
    launch.win32_requested = true;
    let result = run_gui_with_fallback(
        &launch,
        || panic!("egui não deveria abrir"),
        || Ok(()),
        &|_| {},
    );
    assert!(result.is_ok());
    // Marcador intacto: a proteção continua valendo para a abertura normal.
    assert_eq!(read_marker(&folder).unwrap().pid, Some(999));
    // Build sem egui (Win7): Win32 direto.
    let mut launch2 = make_launch(&folder, "2.1.2");
    launch2.egui_available = false;
    let result =
        run_gui_with_fallback(&launch2, || panic!("egui indisponível"), || Ok(()), &|_| {});
    assert!(result.is_ok());
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn reinicio_aguarda_processo_antigo_sair() {
    // Vivo nas 3 primeiras consultas, depois sai.
    let checks = Rc::new(RefCell::new(0));
    let checks2 = Rc::clone(&checks);
    let sleeps = Rc::new(RefCell::new(Vec::new()));
    let sleeps2 = Rc::clone(&sleeps);
    let outcome = wait_for_previous_process(
        Some(777),
        4242,
        Duration::from_secs(10),
        Duration::from_millis(100),
        &move |pid| {
            assert_eq!(pid, 777);
            let mut n = checks2.borrow_mut();
            *n += 1;
            *n <= 3
        },
        &move |d| sleeps2.borrow_mut().push(d),
    );
    assert_eq!(outcome, RestartWait::Exited);
    assert_eq!(sleeps.borrow().len(), 3);

    // Antigo travado: tempo limite esgota e abre mesmo assim.
    let outcome = wait_for_previous_process(
        Some(777),
        4242,
        Duration::from_millis(250),
        Duration::from_millis(100),
        &|_| true,
        &|_| {},
    );
    assert_eq!(outcome, RestartWait::TimedOut);

    // Sem reinício, pid próprio ou inválido: nada a aguardar.
    for pid in [None, Some(4242), Some(0)] {
        let outcome = wait_for_previous_process(
            pid,
            4242,
            Duration::from_secs(10),
            Duration::from_millis(100),
            &|_| panic!("não deveria consultar"),
            &|_| panic!("não deveria dormir"),
        );
        assert_eq!(outcome, RestartWait::NotNeeded);
    }
    // Antigo já saiu: sem espera.
    let outcome = wait_for_previous_process(
        Some(777),
        4242,
        Duration::from_secs(10),
        Duration::from_millis(100),
        &|_| false,
        &|_| panic!("não deveria dormir"),
    );
    assert_eq!(outcome, RestartWait::Exited);
}

#[test]
fn argumentos_de_reinicio_e_de_gui() {
    let args = restart_args(1234);
    assert_eq!(parse_restart_pid(&args), Some(1234));
    assert!(is_gui_args(&args));
    assert!(is_gui_args(&[]));
    assert!(is_gui_args(&["gui-win32".to_string()]));
    assert!(is_gui_args(&[
        "gui-win32".to_string(),
        "--reiniciar-apos".to_string(),
        "55".to_string()
    ]));
    // Linha de comando continua linha de comando.
    assert!(!is_gui_args(&["modelos".to_string()]));
    assert!(!is_gui_args(&[
        "--reiniciar-apos".to_string(),
        "55".to_string(),
        "modelos".to_string()
    ]));
    // Pid inválido/ausente: abre a GUI sem espera, não vira erro.
    assert_eq!(parse_restart_pid(&["--reiniciar-apos".into()]), None);
    assert_eq!(
        parse_restart_pid(&["--reiniciar-apos".into(), "abc".into()]),
        None
    );
    assert_eq!(
        parse_restart_pid(&["--reiniciar-apos".into(), "0".into()]),
        None
    );
    assert!(is_gui_args(&["--reiniciar-apos".to_string()]));
}
