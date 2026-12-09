// SPDX-License-Identifier: AGPL-3.0-or-later
//! Envio de comandos de manutenção pela rede: RAW 9100, com fallback LPR 515.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, Shutdown, TcpStream};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn connect(ip: Ipv4Addr, port: u16, timeout: Duration) -> std::io::Result<TcpStream> {
    let stream = TcpStream::connect_timeout(&(ip, port).into(), timeout)?;
    stream.set_write_timeout(Some(timeout))?;
    stream.set_read_timeout(Some(timeout))?;
    Ok(stream)
}

pub fn send_raw_9100(ip: Ipv4Addr, data: &[u8]) -> std::io::Result<()> {
    send_raw(ip, 9100, data)
}

pub fn send_raw(ip: Ipv4Addr, port: u16, data: &[u8]) -> std::io::Result<()> {
    let mut stream = connect(ip, port, Duration::from_secs(4))?;
    stream.write_all(data)?;
    stream.flush()?;
    let _ = stream.shutdown(Shutdown::Write);
    // Espera a impressora fechar (ou 2 s) para garantir que recebeu tudo.
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let mut buf = [0u8; 64];
    let _ = stream.read(&mut buf);
    Ok(())
}

/// RFC 1179, fila "PASSTHRU" (padrão dos servidores de impressão Epson).
pub fn send_lpr(ip: Ipv4Addr, data: &[u8]) -> std::io::Result<()> {
    send_lpr_port(ip, 515, data)
}

pub fn send_lpr_port(ip: Ipv4Addr, port: u16, data: &[u8]) -> std::io::Result<()> {
    let mut stream = connect(ip, port, Duration::from_secs(5))?;
    let job = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| (d.as_nanos() % 1000) as u32)
        .unwrap_or(0);
    let host = "reprint";
    let cf = format!("cfA{job:03}{host}");
    let df = format!("dfA{job:03}{host}");

    fn command(stream: &mut TcpStream, text: &[u8]) -> std::io::Result<()> {
        stream.write_all(text)?;
        ack(stream)
    }
    fn ack(stream: &mut TcpStream) -> std::io::Result<()> {
        let mut b = [0u8; 1];
        stream.read_exact(&mut b)?;
        if b[0] != 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("LPR recusou o comando (resposta {})", b[0]),
            ));
        }
        Ok(())
    }

    command(&mut stream, b"\x02PASSTHRU\n")?;
    let control = format!("H{host}\nPreprint\nJReprint Reset\nl{df}\nU{df}\n");
    command(
        &mut stream,
        format!("\x02{} {cf}\n", control.len()).as_bytes(),
    )?;
    stream.write_all(control.as_bytes())?;
    stream.write_all(&[0])?;
    ack(&mut stream)?;
    command(&mut stream, format!("\x03{} {df}\n", data.len()).as_bytes())?;
    stream.write_all(data)?;
    stream.write_all(&[0])?;
    ack(&mut stream)
}

pub fn send_network(
    ip: Ipv4Addr,
    data: &[u8],
    what: &str,
    log: &dyn Fn(String),
) -> std::io::Result<()> {
    log(format!("Enviando {what} para {ip} (porta 9100)..."));
    match send_raw_9100(ip, data) {
        Ok(()) => {
            log("Comando entregue à impressora.".to_string());
            Ok(())
        }
        Err(e) => {
            log(format!(
                "  porta 9100 indisponível ({e}); tentando LPR (porta 515)..."
            ));
            send_lpr(ip, data)?;
            log("Comando entregue à impressora (LPR).".to_string());
            Ok(())
        }
    }
}
