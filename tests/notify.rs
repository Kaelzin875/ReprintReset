// SPDX-License-Identifier: AGPL-3.0-or-later
use reprint_reset::notify::{
    build_request, parse_config, send_if_configured, send_request, CleaningNotice,
};
use std::io::{Read, Write};
use std::net::TcpListener;

fn notice() -> CleaningNotice {
    CleaningNotice {
        model: "L455".into(),
        strength: "fraca".into(),
        group: "todas as cores".into(),
        result: "concluída".into(),
    }
}

#[test]
fn notificacao_mensagem_sem_serial_e_url_codificada() {
    let config = parse_config(
        "ativado=sim\nmetodo=GET\nurl=https://example.test/hook?text={mensagem}&apikey=SEGREDO\n",
    )
    .unwrap();
    let request = build_request(&config, &notice());
    assert!(request.url.contains("limpeza%20conclu%C3%ADda"));
    assert!(request.url.contains("L455"));
    assert!(!notice().message().contains("X123456789"));
    // Sem configuração ou desativada: não envia e não dá erro.
    let dir = std::env::temp_dir().join(format!("reprint-notify-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!send_if_configured(&dir, &notice()).unwrap());
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("notificacao.txt"),
        "ativado=nao\nurl=https://example.test/hook?text={mensagem}\n",
    )
    .unwrap();
    assert!(!send_if_configured(&dir, &notice()).unwrap());
    // HTTP fora de localhost é recusado (só HTTPS).
    assert!(parse_config("ativado=sim\nurl=http://example.test/hook\n").is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn notificacao_post_servidor_local_simulado() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut received = String::new();
        let mut buf = [0u8; 1024];
        loop {
            let n = stream.read(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            received.push_str(&String::from_utf8_lossy(&buf[..n]));
            if received.contains("limpeza concluída") {
                break;
            }
        }
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
            .unwrap();
        received
    });
    let config = parse_config(&format!(
        "ativado=sim\nmetodo=POST\nurl=http://{addr}/webhook\n"
    ))
    .unwrap();
    let request = build_request(&config, &notice());
    send_request(&request).unwrap();
    let received = server.join().unwrap();
    assert!(received.starts_with("POST /webhook HTTP/1.1"));
    assert!(received.contains("Content-Type: application/json"));
    assert!(received.contains("limpeza concluída na Epson L455"));
}

#[test]
fn telegram_monta_post_e_salva_local_sem_vazar() {
    use reprint_reset::notify::{
        build_telegram_request, load_config, save_telegram_config, DEFAULT_TELEGRAM_MESSAGE,
    };
    // Token fictício só para teste de montagem; não é credencial real.
    let token = "123456789:AAEexemploDeTokenParaTeste_1234567890";
    let dir = std::env::temp_dir().join(format!("reprint-telegram-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    save_telegram_config(
        &dir,
        true,
        token,
        "-1001234567890",
        "Limpeza {resultado}: {modelo} {forca} {grupo}",
    )
    .unwrap();
    let config = load_config(&dir).unwrap();
    assert!(config.enabled);
    assert!(config.telegram_complete());
    let request = build_telegram_request(&config, &notice());
    assert_eq!(request.method, "POST");
    assert!(request.url.starts_with("https://api.telegram.org/bot"));
    assert!(request.url.ends_with("/sendMessage"));
    let body = request.body.unwrap();
    assert!(body.contains("\"chat_id\":\"-1001234567890\""));
    assert!(body.contains("Limpeza concluída: L455 fraca todas as cores"));
    assert_eq!(request.content_type.as_deref(), Some("application/json"));
    // Mensagem padrão tem os placeholders e nenhum dado de cliente/serial.
    for placeholder in ["{modelo}", "{forca}", "{grupo}", "{resultado}"] {
        assert!(DEFAULT_TELEGRAM_MESSAGE.contains(placeholder));
    }
    // Configuração incompleta não envia e não erra.
    save_telegram_config(&dir, true, "", "", "").unwrap();
    assert!(!send_if_configured(&dir, &notice()).unwrap());
    let _ = std::fs::remove_dir_all(&dir);
}
