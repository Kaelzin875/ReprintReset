# Reprint Reset — versão em Rust (teste)

Port da versão C# 1.1.1 para Rust, sem dependências externas (só a biblioteca
padrão). Licença AGPL-3.0-or-later.

## O que já foi portado

- Base de modelos do reinkpy: 1.588 modelos, 1.449 com reset disponível
  (`tools/gen_models.py` gera `src/modeldb_generated.rs` do `epson.toml`).
- Leitura/reset dos contadores das almofadas e dump da EEPROM por EPSON-CTRL:
  USB/D4 (IEEE 1284.4, revisões 0x20 e 0x10) no Windows, ou SNMP na rede.
  Backup automático antes de gravar e rollback se a impressora recusar.
- Manutenção da cabeça (remote mode): teste de bicos (VI + NC + FF, JE depois)
  e limpeza fraca/média/forte (CH 00 00 / CH 00 10) com grupo seletivo
  `--grupo todas|preto|coloridas` (CH 00 00/01/02; power 10/11/12). Não há
  comando para uma cor isolada (só magenta) e nem todo modelo respeita o grupo.
  Envio por USB ou rede
  (RAW 9100 com fallback LPR 515), acompanhando o status ST2 até terminar.
- Travas de segurança da 1.1.1: no máximo 2 power cleanings por sequência;
  power cleaning exige conferência explícita de tanques/almofada/vazamentos;
  se o fim de uma power não for confirmado, a sequência para.

## O que ainda não foi portado

- A interface gráfica (a 1.1.x em C# continua sendo a versão com janelas).
  Esta versão é por linha de comando.
- Descoberta de rede só por broadcast global SNMP (a versão C# também usa o
  broadcast de cada sub-rede e IPs de impressoras instaladas no Windows).
  Se não achar, informe o IP com `--ip`.
- O relógio do comando TI vai em UTC (a biblioteca padrão do Rust não expõe o
  fuso local); é só o relógio interno da manutenção.

## Uso

```text
ReprintResetRust modelos [termo]
ReprintResetRust modelo L355
ReprintResetRust usb-listar
ReprintResetRust status --usb
ReprintResetRust ler --modelo L355 --usb
ReprintResetRust zerar --modelo L355 --usb --confirmo
ReprintResetRust dump --modelo L355 --usb
ReprintResetRust teste-bicos --usb
ReprintResetRust limpar --forca fraca --grupo coloridas --vezes 1 --usb --confirmo
ReprintResetRust limpar --forca media --ip 192.168.0.50 --confirmo --conferi-tanques-e-almofada
```

Backups e dumps vão para `Documentos\Reprint Reset` (ou `$REPRINT_DATA_DIR`).

## Testes

```text
cargo test            # impressora simulada D4/EEPROM, bytes, status, SNMP,
                      # rede local, trava de segurança e fuzz dos parsers
cargo clippy --all-targets -- -D warnings
cargo check --target x86_64-pc-windows-gnu --all-targets
```

Bugs achados e corrigidos durante o port:

- Chave de escrita com bytes acima de 127 (SC-P400 e outros 13 modelos):
  como texto UTF-8 ela passava de 8 bytes e o reset sumia. Agora a chave é
  gerada como bytes, igual ao `(byte)char` do C#.
- `normalize` entrava em pânico com texto não-ASCII (fronteira de caractere).
- Parser SNMP podia estourar índice com pacote truncado; agora confere limites.
- Busca de modelo reconstruía a base a cada chamada; agora fica em cache.

## Privacidade

Este repositório é público e contém somente código e releases do programa.
Nunca publicar dados de clientes, números de série, logs, dumps de EEPROM,
backups de contadores, bancos de dados da assistência, senhas ou tokens.
O futuro banco de clientes/impressoras por número de série deve ficar fora
deste repositório, em armazenamento privado.

## Atualização automática

O programa busca a release mais recente em
`github.com/Kaelzin875/ReprintReset`, compara a versão, baixa
`ReprintResetRust.exe` e `ReprintResetRust.exe.sha256`, confere o SHA-256 e
só então troca o executável (o antigo vira `.old` e é apagado na próxima
abertura). Comando manual: `ReprintResetRust atualizar` (ou
`atualizar --verificar` para só consultar). Releases são geradas pelo
GitHub Actions ao publicar uma tag `v*`, depois de rodar os testes.
