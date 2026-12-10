# Reprint OS 2.2.0 (Rust)

Port da versão C# 1.1.1 para Rust. O núcleo usa só a biblioteca padrão; a
interface gráfica padrão no Windows usa egui/eframe (dependência só do alvo
Windows). Licença AGPL-3.0-or-later.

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
- Interface gráfica moderna do Windows (egui/eframe, OpenGL/glow): abrir o
  exe sem argumentos mostra a janela guiada em português (título só "Reprint OS"), com coluna lateral esquerda de navegação (Almofadas, Cabeça, Ordens de serviço, Registro e ícone de informações ⓘ que abre o painel com impressora, modelo, seleção e número de série) e resumo compacto da impressora, com widgets
  arredondados de verdade (botões, combos, radios, checkboxes, campos de
  texto e abas em pílulas desenhados pelo egui, sem controles nativos
  quadrados disfarçados), cartões brancos com sombra leve e paleta só da
  logo aprovada (preto, azul vivo #1965D2, branco e derivados azulados/cinza;
  logo decodificada dos bytes em `src/logo_data.rs` para textura e ícone).
  Paridade completa com a GUI anterior: painel de estado/próximo passo,
  busca USB/rede, IP manual, seleção de impressora, modelo editável com
  combo de busca na base, serial exibido (nunca registrado),
  cadastrar/ver cliente/OS, seções Almofadas (ler/zerar com tabela Situação,
  salvar leitura, restaurar backup por diálogo ou caminho, dump EEPROM,
  guia de níveis de tinta, abrir pasta), Cabeça (teste de bicos,
  força/grupo, limpeza avulsa e automáticas com quantidade/intervalo/parar/
  teste final, notificação Telegram com token mascarado), OS completa
  (formulário, código gerado, busca/histórico/estatísticas), Registro
  visível, Como usar/Sobre e buscar/instalar atualização. Confirmações de
  segurança (checklist power e 2ª power) são diálogos modais; operações
  longas rodam em thread com progresso e cancelamento, sem travar a tela.
  A GUI Win32 antiga continua no exe como alternativa: `ReprintResetRust.exe
  gui-win32`. As duas compartilham o backend (`src/gui_backend.rs`).
- Inicialização protegida da interface moderna: se o egui/OpenGL falhar ao
  abrir (ex.: erro na "dummy window" de criação do contexto em driver de
  vídeo problemático), o programa abre sozinho a interface alternativa
  Win32 no mesmo processo e registra o motivo em `registro.log`. Antes de
  iniciar o egui ele grava o marcador `inicializacao-egui.txt` (versão e
  pid) na pasta de dados e apaga após o primeiro quadro; se a abertura
  anterior da mesma versão morreu antes disso, abre direto a Win32 (sem
  alternar crash/abertura) e uma versão futura tenta a moderna de novo. No
  reinício automático pós-atualização, o processo novo aguarda o antigo
  sair (argumento interno `--reiniciar-apos <pid>` + mutex nomeado de
  instância, com tempo limite) antes de abrir a janela.
- Busca de rede completa: impressoras instaladas no Windows lidas do registro
  (portas Standard TCP/IP com IP/host e portas WSD via LocationInformation do
  DAFWSDProvider, somente leitura), mais descoberta SNMP por broadcast global
  e pelo broadcast dirigido de cada sub-rede local, sem repetir IP.
- Número de série exibido na tela quando disponível: campo SERN/SN da string
  IEEE 1284, instância USB, devnode pai/ancestral USB via SetupAPI/CfgMgr32
  (iSerialNumber, inclusive codificado em hex ASCII) ou Printer-MIB
  `prtGeneralSerialNumber` via SNMP. O serial não é gravado no registro nem
  nos backups por padrão (a string IEEE 1284 é salva com o serial oculto).
- OS (ordens de serviço) em banco local privado
  (`Documentos\Reprint Reset\ordens_servico.jsonl`, JSONL append-only,
  fonte offline): cliente com nome bem visível e data automática, cliente 1—N
  dispositivos (impressora pelo serial; computador/outro por código gerado
  `DEV-000001` com contador persistente que nunca repete, associado ao
  cliente e à descrição), OS ligada a cliente+dispositivo com defeito,
  serviço, valor, quanto já foi pago, dia de cobrar o saldo
  (`Pago / cobrar em`, DD/MM/AAAA), status e observações. A cobrança de uma
  OS já salva pode ser atualizada na própria aba OS (número + pago + data),
  sem reescrever o histórico. Ao salvar/atualizar, o programa regenera
  `Documentos\Reprint Reset\financas_reprint.json` (schema
  `reprint-financas/v1`: cliente, telefone, serviço, valor, pago, saldo,
  vencimento, situação quitado/parcial/pendente/vencido e resumo a
  receber/vencido; sem número de série nem observações) — é esse arquivo
  privado, também gerado pelo botão **Exportar finanças** ou pelo comando
  `exportar-financas`, que alimenta o espaço de finanças no celular quando
  enviado ao Muse/WhatsApp. Nunca publicar esse arquivo. Sincronização
  opcional com o Supabase da Reprint: na aba OS, entrar uma vez com o
  usuário criado em Authentication (a senha não fica gravada; só a sessão
  privada local) e o programa faz upsert das OS ao abrir, salvar e
  atualizar cobrança, sem depender de internet para salvar localmente. O
  app usa apenas a publishable key + RLS; secret key/service_role nunca
  entra no programa nem no repositório. Ao selecionar a
  impressora, o botão
  Cadastrar cliente/OS preenche serial/modelo e, se o serial já for
  conhecido, mostra cliente, histórico e estatísticas de retorno (OS
  anteriores do cliente e do dispositivo). Busca por serial, código,
  nome/telefone. Linhas corrompidas/truncadas são ignoradas sem perder as OS
  válidas.
- Horário local do Windows (GetLocalTime) no registro, nos backups e no
  comando TI de manutenção.
- Notificação opcional ao terminar a limpeza (sucesso/falha) por bot do
  Telegram (BotFather), com campos de token (mascarado), chat ID e mensagem
  personalizável na seção Cabeça, liga/desliga, Salvar e Testar notificação.
  Token/chat ID ficam só no arquivo privado local
  `Documentos\Reprint Reset\notificacao.txt` (fora do GitHub, no
  `.gitignore`, nunca no registro nem em erros); sem configuração, nada é
  enviado e nenhum erro aparece. A mensagem leva só modelo, força/grupo e
  resultado — sem serial e sem dados de cliente. Webhook genérico continua
  como alternativa no mesmo arquivo.

## Windows 7 (notebook de campo)

Cada release anexa também `ReprintResetWin7.exe` (+ `.sha256`), compilado
sem egui/OpenGL (abre a GUI Win32) e com toolchain Rust 1.77.2, cuja
biblioteca padrão ainda suporta o Windows 7; ele evita APIs pós-Win7 e o
atualizador dele só baixa o asset Win7, nunca o principal. Todas as funções
de impressora/OS funcionam igual. Limitação: Telegram e atualização
automática usam HTTPS/TLS 1.2 do WinHTTP do sistema — no Windows 7 isso
exige o sistema atualizado (TLS 1.2 habilitado); sem isso, essas duas
funções falham com erro de rede tratado, sem travar o programa.

## Limitações conhecidas

- Porta WSD sem LocationInformation aproveitável (ou com vários dispositivos
  WSD sem casamento claro) não rende IP: nesse caso vale a descoberta SNMP ou
  o IP manual. Impressora instalada só com nome de rede depende de resolução
  DNS/mDNS do Windows para virar IP.
- Nem todo modelo informa o número de série por IEEE 1284/USB/SNMP; quando
  não informa, a tela mostra "não informado". A leitura pelo devnode pai USB
  ainda precisa de validação na L355/L455 reais.
- O banco de OS continua local/offline; a nuvem (Supabase) é uma cópia
  sincronizada quando há login e internet, e o arquivo exportado segue
  como ponte manual com o celular
  `financas_reprint.json`, enviado manualmente ao Muse/WhatsApp. Faça backup
  da pasta `Documentos\Reprint Reset` para não perder o histórico.

## Uso

No Windows, abrir `ReprintResetRust.exe` sem argumentos mostra a interface
gráfica (uso normal, sem linha de comando). Com argumentos, roda o modo de
diagnóstico:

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

Backups, dumps e o banco local de OS vão para `Documentos\Reprint Reset`
(ou `$REPRINT_DATA_DIR`).

## Testes

```text
cargo test            # impressora simulada D4/EEPROM, bytes, status, SNMP,
                      # rede local, GUI/sequências, descoberta (registro
                      # TCP/IP/WSD, sub-rede, serial), OS/banco local
                      # (código gerado, busca, retorno, corrupção), trava e fuzz
cargo clippy --all-targets -- -D warnings
cargo check --target x86_64-pc-windows-gnu --all-targets
```

Bugs achados e corrigidos durante o port:

- Chave de escrita com bytes acima de 127 (SC-P400 e outros 13 modelos):
  como texto UTF-8 ela passava de 8 bytes e o reset sumia. Agora a chave é
  gerada como bytes, igual ao `(byte)char` do C#.
- Limpeza ignorada pela impressora (L355 com grupo só coloridas, luz verde
  fixa) era dada como concluída só pelo tempo mínimo. Agora, se o status
  fica pronto o tempo todo sem nunca trabalhar, o app avisa que nada foi
  executado e para a sequência.
- `normalize` entrava em pânico com texto não-ASCII (fronteira de caractere).
- Parser SNMP podia estourar índice com pacote truncado; agora confere limites.
- Busca de modelo reconstruía a base a cada chamada; agora fica em cache.

## Privacidade

Este repositório é público e contém somente código e releases do programa.
Nunca publicar dados de clientes, números de série, logs, dumps de EEPROM,
backups de contadores, bancos de dados da assistência, senhas ou tokens.
O banco de clientes/dispositivos/OS fica fora deste repositório, somente
na pasta privada do usuário (`ordens_servico.jsonl` está no `.gitignore`).

## Atualização automática

Ao abrir e a cada 15 minutos com o programa aberto, ele busca sozinho a
release mais recente em `github.com/Kaelzin875/ReprintReset` (em thread
separada, sem travar a tela). Havendo versão nova e o programa ocioso —
nenhuma operação/limpeza em andamento —, ele baixa
`ReprintResetRust.exe` e `ReprintResetRust.exe.sha256`, confere o SHA-256 e
instala automaticamente, sem pedir confirmação (o antigo vira `.old` e é
apagado na próxima abertura); depois reinicia sozinho, sem pedir
confirmação, assim que o programa estiver ocioso (nunca no meio de uma
operação nem com diálogo de segurança aberto; formulário de OS não salvo é
preservado em arquivo local e restaurado ao reabrir) para
usar a nova versão. Se estiver em operação, aguarda terminar. Erro de rede
não mostra nada e tenta de novo no próximo ciclo. As consultas ao GitHub
levam User-Agent próprio e o Accept da API (sem isso o GitHub responde
HTTP 403); se o GitHub limitar temporariamente as consultas (403/429),
o programa não repete na hora, avisa com clareza na consulta manual e
tenta de novo no ciclo seguinte, com backoff progressivo em falhas
seguidas (30 min, 1 h, 2 h... até 6 h) para não gastar o limite de
consultas. A consulta usa requisição condicional (ETag/`If-None-Match`,
cache local em `atualizacao_cache.txt`): sem release nova, o GitHub
responde 304 sem corpo e nada é baixado de novo. O botão **Buscar
atualização** continua disponível, assim como o comando manual
`ReprintResetRust atualizar` (ou `atualizar --verificar` para só consultar).
Releases são geradas automaticamente pelo GitHub Actions ao publicar uma
versão nova no código, depois de rodar os testes.

## Notificação no Telegram (opcional)

1. No Telegram, fale com o **@BotFather**, envie `/newbot`, escolha nome e
   usuário do bot e copie o **token** que ele devolver. Nunca compartilhe
   esse token no chat nem no repositório.
2. Abra o seu bot novo no Telegram e envie `/start` para ele.
3. Para descobrir o **chat ID**: no navegador, abra
   `https://api.telegram.org/bot<SEU_TOKEN>/getUpdates` (substituindo pelo
   token, sem compartilhar essa URL) e procure `"chat":{"id":...}` na
   resposta. Para grupo, adicione o bot ao grupo, envie uma mensagem lá e
   repita a consulta; o ID do grupo costuma ser negativo.
4. No Reprint Reset, aba **Cabeça de impressão**, cole o token (campo
   mascarado) e o chat ID, ajuste a mensagem se quiser — placeholders
   `{modelo}`, `{forca}`, `{grupo}` e `{resultado}` — ligue **Notificar no
   Telegram ao terminar a limpeza**, clique em **Salvar notificação** e
   depois em **Testar notificação**.

A configuração fica só em `Documentos\Reprint Reset\notificacao.txt`, neste
computador. Webhook genérico (CallMeBot/Twilio/automação própria) continua
aceito no mesmo arquivo (`metodo`, `url`, `corpo`) e só é usado se o
Telegram não estiver completo.
