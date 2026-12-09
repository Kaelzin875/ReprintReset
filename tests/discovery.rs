// SPDX-License-Identifier: AGPL-3.0-or-later
//! Testes simulados de descoberta: registro do Windows (TCP/IP/WSD),
//! broadcast de sub-rede, número de série (IEEE 1284/USB/SNMP) e privacidade.

use reprint_reset::discovery::{
    broadcast_address, build_installed_printers, extract_host, find_ipv4, redact_serial,
    sanitize_serial, serial_from_ieee1284, serial_from_parent_instance, serial_from_usb_instance,
    subnet_broadcasts, InstalledKind, RegistryPort, RegistryPrinter, WsdDevice,
};
use reprint_reset::service::{self, DeviceEntry};
use reprint_reset::snmp;
use std::collections::BTreeMap;
use std::net::Ipv4Addr;

fn port(monitor: &str, name: &str, values: &[(&str, &str)]) -> RegistryPort {
    RegistryPort {
        monitor: monitor.to_string(),
        name: name.to_string(),
        values: values
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect::<BTreeMap<_, _>>(),
    }
}

fn printer(name: &str, driver: &str, port: &str) -> RegistryPrinter {
    RegistryPrinter {
        name: name.to_string(),
        driver: driver.to_string(),
        port: port.to_string(),
    }
}

#[test]
fn instaladas_tcpip_e_wsd() {
    let printers = vec![
        printer(
            "EPSON L3250 Series",
            "EPSON L3250 Series",
            "IP_192.168.0.50",
        ),
        printer(
            "EPSON L355",
            "EPSON L355 Series",
            "WSD-12345678-1234-1234-1234-1234567890ab",
        ),
        printer("EPSON EcoTank", "EPSON ET-2850", "EPSON-ET2850"),
        printer("Impressora USB", "EPSON L355 Series", "USB001"),
    ];
    let ports = vec![
        port(
            "Standard TCP/IP Port",
            "IP_192.168.0.50",
            &[("IPAddress", "192.168.0.50"), ("HostName", "")],
        ),
        port("WSD Port", "WSD-12345678-1234-1234-1234-1234567890ab", &[]),
        port(
            "Standard TCP/IP Port",
            "EPSON-ET2850",
            &[("HostName", "epson-et2850.local")],
        ),
        port("USB Monitor", "USB001", &[]),
    ];
    let wsd = vec![WsdDevice {
        name: "EPSON L355".to_string(),
        location: "http://192.168.0.77:5357/wsd".to_string(),
        instance_id: "SWD\\DAFWSDProvider\\urn:uuid:12345678-1234-1234-1234-1234567890ab"
            .to_string(),
    }];
    let found = build_installed_printers(&printers, &ports, &wsd);
    assert_eq!(found.len(), 4);
    assert_eq!(found[0].kind, InstalledKind::TcpIp);
    assert_eq!(found[0].ip, Some(Ipv4Addr::new(192, 168, 0, 50)));
    assert_eq!(found[1].kind, InstalledKind::Wsd);
    assert_eq!(found[1].ip, Some(Ipv4Addr::new(192, 168, 0, 77)));
    assert_eq!(found[2].host.as_deref(), Some("epson-et2850.local"));
    assert_eq!(found[2].ip, None);
    assert_eq!(found[3].kind, InstalledKind::Usb);
    assert_eq!(found[3].host, None);
    assert!(found.iter().all(|p| p.looks_epson()));
}

#[test]
fn wsd_sem_casamento_nao_chuta_entre_varios() {
    let printers = vec![printer(
        "EPSON L355",
        "EPSON L355 Series",
        "WSD-aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa",
    )];
    let ports = vec![port(
        "WSD Port",
        "WSD-aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa",
        &[],
    )];
    let devices = vec![
        WsdDevice {
            name: "Outra impressora".to_string(),
            location: "http://192.168.0.10:5357/".to_string(),
            instance_id: "urn:uuid:bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb".to_string(),
        },
        WsdDevice {
            name: "Mais uma".to_string(),
            location: "http://192.168.0.11:5357/".to_string(),
            instance_id: "urn:uuid:cccccccc-cccc-cccc-cccc-cccccccccccc".to_string(),
        },
    ];
    let found = build_installed_printers(&printers, &ports, &devices);
    assert_eq!(found[0].host, None);
    // Com um único dispositivo WSD, ele é o dono da porta.
    let found = build_installed_printers(&printers, &ports, &devices[..1]);
    assert_eq!(found[0].ip, Some(Ipv4Addr::new(192, 168, 0, 10)));
}

#[test]
fn extrai_host_de_textos() {
    assert_eq!(
        extract_host("http://192.168.1.20:5357/wsd").as_deref(),
        Some("192.168.1.20")
    );
    assert_eq!(extract_host("IP_10.0.0.9").as_deref(), Some("10.0.0.9"));
    assert_eq!(
        extract_host("epson-l355.local").as_deref(),
        Some("epson-l355.local")
    );
    assert_eq!(
        extract_host("WSD-12345678-1234-1234-1234-1234567890ab"),
        None
    );
    assert_eq!(extract_host(""), None);
    assert_eq!(extract_host("USB001"), Some("USB001".to_string())); // nome simples; kind decide o uso
    assert_eq!(
        find_ipv4("porta 192.168.0.300 e 172.16.0.5"),
        Some(Ipv4Addr::new(172, 16, 0, 5))
    );
}

#[test]
fn broadcast_de_subrede() {
    assert_eq!(
        broadcast_address(
            Ipv4Addr::new(192, 168, 0, 25),
            Ipv4Addr::new(255, 255, 255, 0)
        ),
        Some(Ipv4Addr::new(192, 168, 0, 255))
    );
    assert_eq!(
        broadcast_address(Ipv4Addr::new(10, 1, 2, 3), Ipv4Addr::new(255, 255, 0, 0)),
        Some(Ipv4Addr::new(10, 1, 255, 255))
    );
    assert_eq!(
        broadcast_address(
            Ipv4Addr::new(192, 168, 0, 25),
            Ipv4Addr::new(255, 0, 255, 0)
        ),
        None
    );
    let targets = subnet_broadcasts(&[
        (
            Ipv4Addr::new(192, 168, 0, 25),
            Ipv4Addr::new(255, 255, 255, 0),
        ),
        (
            Ipv4Addr::new(192, 168, 0, 60),
            Ipv4Addr::new(255, 255, 255, 0),
        ),
        (Ipv4Addr::new(127, 0, 0, 1), Ipv4Addr::new(255, 0, 0, 0)),
        (Ipv4Addr::new(169, 254, 1, 2), Ipv4Addr::new(255, 255, 0, 0)),
        (
            Ipv4Addr::new(172, 16, 5, 4),
            Ipv4Addr::new(255, 255, 255, 128),
        ),
    ]);
    assert_eq!(
        targets,
        vec![
            Ipv4Addr::new(192, 168, 0, 255),
            Ipv4Addr::new(172, 16, 5, 127)
        ]
    );
}

#[test]
fn serial_ieee1284_e_usb() {
    let id = "MFG:EPSON;MDL:L355 Series;SERN:X123456789;CMD:ESCPL2;";
    assert_eq!(serial_from_ieee1284(id).as_deref(), Some("X123456789"));
    assert_eq!(
        serial_from_ieee1284("MFG:EPSON;MDL:L355;SN:ABC12345;").as_deref(),
        Some("ABC12345")
    );
    assert_eq!(
        serial_from_ieee1284("MFG:EPSON;MDL:L355;SERN:UNKNOWN;"),
        None
    );
    assert_eq!(serial_from_ieee1284("MFG:EPSON;MDL:L355;"), None);

    assert_eq!(
        serial_from_usb_instance(
            r"\\?\usb#vid_04b8&pid_1148#X123456789#{28d78fad-5a12-11d1-ae5b-0000f803a8c2}"
        )
        .as_deref(),
        Some("X123456789")
    );
    assert_eq!(
        serial_from_usb_instance(r"USB\VID_04B8&PID_1148\X123456789").as_deref(),
        Some("X123456789")
    );
    // Instância gerada pelo Windows não é número de série.
    assert_eq!(
        serial_from_usb_instance(r"\\?\usb#vid_04b8&pid_1148#6&2f3a1b2c&0&1#{28d78fad}"),
        None
    );
    assert_eq!(sanitize_serial("  X123456789 "), Some("X123456789".into()));
    assert_eq!(sanitize_serial("00000000"), None);
    assert_eq!(sanitize_serial("tem espaço aqui"), None);

    // Devnode pai USB: último segmento é o iSerialNumber.
    assert_eq!(
        serial_from_parent_instance(r"USB\VID_04B8&PID_1148\X123456789").as_deref(),
        Some("X123456789")
    );
    // Serial como ASCII codificado em hex no instance ID.
    assert_eq!(
        serial_from_parent_instance(r"USB\VID_04B8&PID_1148\58313233343536373839").as_deref(),
        Some("X123456789")
    );
    assert_eq!(
        serial_from_usb_instance(r"\\?\usb#vid_04b8&pid_1148#58313233343536373839#{28d78fad}")
            .as_deref(),
        Some("X123456789")
    );
    // Pai/interface com instância gerada pelo Windows não vira serial.
    assert_eq!(
        serial_from_parent_instance(r"USB\VID_04B8&PID_1148&MI_00\7&2f3a1b2c&0&0000"),
        None
    );
    assert_eq!(
        serial_from_parent_instance(r"USB\VID_04B8&PID_1148\6&2f3a1b2c&0&1"),
        None
    );
    assert_eq!(serial_from_parent_instance(r"USB\VID_04B8&PID_1148"), None);
}

#[test]
fn serial_nao_vai_para_log_nem_backup() {
    let id = "MFG:EPSON;MDL:L355 Series;SERN:X123456789;";
    let redacted = redact_serial(id);
    assert!(!redacted.contains("X123456789"));
    assert!(redacted.contains("[oculto]"));
    assert!(redacted.contains("MDL:L355 Series"));

    let mut dev = DeviceEntry::usb(
        r"\\?\usb#vid_04b8&pid_1148#X123456789#{28d78fad}".to_string(),
        Some(id.to_string()),
    );
    assert_eq!(dev.serial().as_deref(), Some("X123456789"));
    dev.serial = dev.serial();
    let dir = std::env::temp_dir().join(format!("reprint-discovery-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let file = service::save_backup(&dir, "L355", &dev, &[], "backup", "20261209_140000").unwrap();
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(!text.contains("X123456789"), "backup vazou serial: {text}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn snmp_getnext_e_oid_da_resposta() {
    let (pkt, _rid) = snmp::build_get_next(snmp::OID_PRT_GENERAL_SERIAL, "public").unwrap();
    assert!(pkt.windows(1).any(|w| w == [0xA1])); // PDU GETNEXT
    assert_eq!(
        snmp::decode_oid(&snmp::encode_oid("1.3.6.1.2.1.43.5.1.1.17.1").unwrap()[2..]).as_deref(),
        Some("1.3.6.1.2.1.43.5.1.1.17.1")
    );
    // GetResponse sintética da coluna de serial, instância .1.
    fn tlv(tag: u8, content: &[u8]) -> Vec<u8> {
        let mut b = vec![tag, content.len() as u8];
        b.extend_from_slice(content);
        b
    }
    fn int(v: i32) -> Vec<u8> {
        tlv(0x02, &v.to_be_bytes())
    }
    let oid = snmp::encode_oid("1.3.6.1.2.1.43.5.1.1.17.1").unwrap();
    let varbind = tlv(0x30, &[oid, tlv(0x04, b"X123456789")].concat());
    let pdu = tlv(
        0xA2,
        &[int(7), int(0), int(0), tlv(0x30, &varbind)].concat(),
    );
    let resp = tlv(0x30, &[int(0), tlv(0x04, b"public"), pdu].concat());
    let parsed = snmp::parse(&resp).unwrap();
    assert_eq!(parsed.oid.as_deref(), Some("1.3.6.1.2.1.43.5.1.1.17.1"));
    assert_eq!(parsed.value, b"X123456789");
}
