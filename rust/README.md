# Port do whatsmeow em Rust

A biblioteca e o programa. A fundação foi `binary`, `proto`, `crypto`, `net`, `socket`, `store`, `client` até o pareamento, e as interfaces de `signal`, `message`, `appstate`, `info` e `media`.
[Visão geral e benchmarks](../README.md)

O pacote usa [MPL-2.0](LICENSE). Os arquivos independentes listados em [NOTICE](NOTICE) também estão disponíveis sob [MIT-0](LICENSE-MIT-0).
Ao distribuir o bridge, inclua os avisos e informe como obter o código-fonte MPL correspondente à versão entregue. A entrega do código-fonte fica a cargo de quem distribui o binário.

## Build

```sh
cd rust                                                         # o .cargo/config.toml daqui tem as opções do SQLite
CARGO_INCREMENTAL=0 cargo build --release                       # só a biblioteca
CARGO_INCREMENTAL=0 cargo build --release --features bridge     # e o programa, em <target-dir>/release/rustzap
CARGO_INCREMENTAL=0 cargo test --release --lib                  # paridade, lê ../parity/vectors
cargo run --release --example bench                             # medições, lê ../parity/bench/data
```

Um pacote só, `rustzap`: a biblioteca em `src/lib.rs`, e o programa em `src/bin/rustzap/`, atrás da feature `bridge`, desligada por padrão. As dependências só do programa são opcionais e vêm com ela. O programa usa só a API pública da biblioteca, e ela não conhece JSON, perfis nem apps.
O servidor é obrigatório na linha de comando do programa; veja a seção "bridge".

**Antes de rodar o binário, confirme que o build terminou bem.** Um binário velho no target dir já causou uma conexão real por engano.
Para rodar sem rede: `unshare -rn sh -c 'ip link set lo up; exec "$@"' sh <binário> ...`.

Código gerado: `tools/gen_proto.py` (esquema podado em `tools/schema.txt`) e `tools/gen_tokens.py`. Para um campo novo, edite `schema.txt` e rode o script.

CPU: o alvo é `x86-64` puro, sem `target-cpu` nem `RUSTFLAGS`. `ring`, `aes` e `curve25519-dalek` detectam AES-NI e AVX2 em execução. Não ponha `target-cpu=native`.

## Interfaces dos módulos

Cada módulo tem sua pasta em `src/<módulo>/` com:

| Item | Papel |
|---|---|
| `MODULE: Module` | tabela de handlers; o cliente já a lê (`client/dispatch.rs`) |
| `Event`, em `events.rs` | eventos do módulo; já ligados em `crate::Event` |
| `Error`, em `error.rs` | erros do módulo; já ligados em `crate::Error` |
| `State` | caches do módulo, em `client.<módulo>`; precisa de `Default` |
| `impl Client { .. }` | API pública do módulo, na própria pasta |

**Handlers**
- `nodes`: por tag, `fn(&Arc<Client>, Node)`. O handler chama `client.send_ack(&node, None)`, ou `Some(nack::..)`.
- `notifications`: por `type`, `fn(&Arc<Client>, &Node) -> bool`. Com `true`, o dispatcher confirma.
- Todos rodam em ordem, em uma só thread. Com mais de 8192 nós na fila, a conexão recomeça e o servidor manda de novo o que não foi confirmado. Consulta demorada vai em `client.spawn(nome, |client| ..)`: enquanto o handler espera, nenhum evento sai.
- `before_active`: após o login, antes de o servidor começar a entregar (upload de prekeys). `on_connected`: depois de `Connected`. `on_disconnected`: não pode bloquear.

**Cliente**
- `send_iq(Query::get(ns, jid).content(..).timeout(..))` devolve o nó de resposta ou `Error::Iq`. Repete uma vez se a conexão cair.
- `request(&node, id, timeout, retry)`: o mesmo para nós que esperam `ack` (envio de mensagem).
- `send_node`, `dispatch(&evento.into())` (`false` = não confirme), `own_jid`, `own_lid`, `server_time`, `generate_message_id`, `config`.

**Store**
- `store.with(|db| ..)` para leituras; `store.transaction(|db| ..)` para mais de uma escrita. Dentro da closure use só o `db`: chamar o store de novo trava. Não despache eventos ali.
- `store.device()` dá uma cópia barata (`Arc`); `store.update_device(|d| ..)` grava.
- O store pode ficar apagado a qualquer momento (`StoreError::Deleted`), após um logout.

| Módulo | Outros chamam | Emite |
|---|---|---|
| `signal` | `message`: `encrypt`, `decrypt_*`, `group_*`, `process_*`, sempre com o `Db` da transação | nada |
| `message` | `appstate`, `media`: `send_peer_message`; `message_secret` | `Message` (com `raw`, os bytes originais), `Undecryptable`, `Receipt`, `HistorySync`, `IdentityChange` |
| `appstate` | `message`: `handle_app_state_key_share`, `handle_app_state_recovery` | `Mutation` (coleção, versão, operação, índice, valor), `SyncComplete`, `SyncError` |
| `info` | `message`: `user_devices`, `group_members`, `privacy_settings`, `update_push_name`, `parse_verified_name`; `send_mex_iq` | presença, grupos, foto, recado, chamadas, nomes |
| `media` | `message`, `appstate`: `download(&dyn Downloadable, limite)` | `MediaRetry` |

- Mídia: `net::connect(host, porta, &Trust::WebPki, timeout, |ip| ..)` dá a conexão TLS. O último parâmetro recusa endereços, para a proteção SSRF do bridge. O cliente HTTP é do `media`; ponha em `media/http.rs` e o bridge o reutiliza.
- Protobuf: `proto::{decode, encode}`. Enum é `Option<i32>` com constantes (`e2e::ProtocolMessageType::REVOKE`). Campo desconhecido fica em `unknown` e volta na codificação.
- `Message::context_info()` acha o contexto em qualquer tipo de mensagem; `is_empty()` conta campos desconhecidos.
- Vetores: some um arquivo em `src/parity/` com `run("<área>", check)`.
- `Debug` não mostra conteúdo, nomes, números nem chaves, e pode ir para o log: `Jid` dá só o tipo e o aparelho; tipo com dado pessoal usa `debug_only!` (`src/debug.rs`). Tipo com chave privada não tem `Debug`. Para o endereço completo, `Display`.
- O release usa `panic = "abort"`: um pânico derruba o processo. Nada de `unwrap` ou índice sem checagem em dado da rede.

## Migração do bridge Go

O arquivo continua `session.db`. As tabelas daqui têm o prefixo `waport_`; as `whatsmeow_*` são só lidas, e nunca as de sessão, sender key e identidade.

- `store.adopt_previous()`, antes de conectar: importa o aparelho do Go em uma transação, sem QR. Dá `Adopted::{Nothing, Device, Unusable}`. Com `Unusable` nada mudou, e o próximo início tenta de novo.
- Vem do Go: chaves do device, identidade própria, prekeys, chaves e versões do app state (o hash é conferido; se não bate, leitura completa), ajustes de conversas, contatos, mapa LID, segredos de mensagem, privacy tokens, buffers de eventos e de reenvio.
- Não vem: sessões Signal, sender keys e identidades de terceiros. As sessões se refazem com pedidos de reenvio (`message/asks.rs`, com limite de ritmo).
- `ClientEvent::ImportRefused`: o servidor recusou o aparelho importado no primeiro login. O programa pareia por QR e mantém o histórico.
- `store.previous_account()`: `Some(jid)` é migração (não apague o histórico). Sem device e `None` é logout. Vale até o primeiro login aceito.
- `store.import_previous()`, após parear por QR: copia contatos, mapa LID, segredos de mensagem e privacy tokens. Recusa se a conta for outra.

**Voltar ao Go:** pare o `rustzap` e inicie o bridge Go na mesma pasta; as tabelas dele estão intactas. Há também uma cópia em `<dados>/before-rustzap/`. Ela tem chaves e histórico, e fica lá após um logout. Nunca rode os dois juntos: se o Go começar depois, o `rustzap` não percebe.

## Dependências e tamanho

Binário da fase 1: **2.683.016 bytes** (o do bridge Go tem 19.980.448, já completo).
Medido tirando ou trocando um item de cada vez, a partir de 2.896.488 (tudo em `opt-level = "s"`, SQLite padrão):

| Mudança | Bytes | Decisão |
|---|---:|---|
| SQLite sem FTS, RTREE, STAT4 e extensões | -337.248 | sim, em `.cargo/config.toml` |
| ...e também sem JSON, shared cache e partes antigas | -54.240 | não: pouco ganho, e o bridge pode usar JSON |
| `rustzap` em `opt-level = 3` | +105.344 | sim: nos mínimos, nó pequeno 30%, histórico 22% e mídia 8% mais rápidos (medição ruidosa) |
| `aes`, `cbc`, `dalek`, `miniz_oxide` em `s` | -33.280 | não: são os laços quentes |
| SQLite em `opt-level = 2` | +554.880 | não: em `s` já é 2,7 a 5 vezes mais rápido que o Go |
| tudo em `z` / em `2` | -38.272 / +864.384 | não |
| sem TLS 1.2 | -53.632 | não: o preview de links acessa sites quaisquer |
| `dalek` sem tabelas | -39.552 | não: atrasa cada chave nova do ratchet |
| `dalek` só serial | -25.728 | não: exige `RUSTFLAGS` |
| sem `md-5` | -6.912 | não: o hash da versão deixaria de seguir a versão |

| Crate | Para quê |
|---|---|
| `rustls`, `ring`, `webpki-roots` | TLS; `ring` também faz SHA, HMAC, HKDF, PBKDF2, AES-GCM e aleatórios |
| `aes`, `cbc` | AES-CBC e CTR, que o `ring` não tem |
| `curve25519-dalek` | X25519 com chave fixa e XEdDSA, que o `ring` não tem |
| `rusqlite` | SQLite embutido |
| `miniz_oxide`, `md-5`, `data-encoding`, `subtle`, `zeroize`, `log` | zlib, hash da versão, base64/hex, comparação constante, limpeza de chaves, log |

Escritos aqui: protobuf, WebSocket e frames. Mesmo esquema podado, só com o codec no binário e `opt-level = "s"`:

| Codec | Bytes acima do programa vazio | `history_sync.bin` | Campos desconhecidos |
|---|---:|---:|---|
| daqui | 244.424 | 4,2 ms | preserva |
| `prost` 0.14 | 339.760 | 10,9 ms | perde (12.000 bytes nesse arquivo) |

## Desempenho

Mesmas entradas e máquina de `../parity/README.md`, núcleos P, mediana e mínimo de 15 rodadas, com outros builds na máquina (load 4).

| Medição | Rust, mediana (mín.) ns | Go, mediana (mín.) ns | allocs/op Rust / Go |
|---|---:|---:|---:|
| NodeDecode/small | 561 (453) | 1.430 (1.262) | 10 / 44 |
| NodeDecode/1m | 19.429.922 (17.283.785) | 29.057.055 (25.095.706) | 149.796 / 868.809 |
| NodeEncode/small | 291 (286) | 1.090 (904) | 2 / 9 |
| NodeEncode/1m | 4.724.048 (4.600.087) | 17.075.657 (15.633.876) | 13 / 59.951 |
| FrameDecrypt/small | 84 (82) | 127 (109) | 0 / 1 |
| FrameDecrypt/1m | 129.797 (122.023) | 200.886 (183.335) | 0 / 1 |
| SQLiteSession/load | 1.722 (1.414) | 8.993 modernc, 6.403 mattn | 2 / 29 modernc, 25 mattn |
| SQLiteSession/store | 2.415 (2.077) | 10.209 modernc, 6.477 mattn | 1 / 17 modernc, 13 mattn |
| HistorySync/protobuf | 4.134.723 (3.672.315) | 7.504.570 (6.771.371) | 78.094 / 139.246 |
| HistorySync/inflate_and_protobuf | 9.719.165 (8.625.578) | 17.493.591 (15.922.115) | 78.096 / 139.171 |
| MediaDecrypt64M (só as primitivas) | 125.389.784 (111.518.321) | 143.482.932 (138.197.463) | 1 / 8 |

## Paridade

`binary`, `binary_large`, `crypto`, `noise` e `pairing` passam, com uma diferença declarada em `src/parity/mod.rs`: `jid/parse/empty`. O Go aceita texto vazio como JID vazio; aqui "sem JID" é `Option::None`, e o texto vazio é erro.
Se um frame não decifra, o Go o descarta e segue. Aqui o contador também avança, mas a conexão cai e reconecta, e o servidor entrega de novo.

## Decisões que não são óbvias

- **Assinatura XEdDSA** no formato do Go: não nega a chave e põe o sinal no bit livre. A verificação aceita as duas formas.
- **Pareamento:** o device é gravado por último, após a resposta ao servidor. O Go grava antes e apaga o store se o envio falhar, o que aqui perderia o estado de migração.
- **Reconexão:** 0 s, 2 s, 4 s... até 60 s. O Go não tem limite, e após o código 515 tenta uma vez só.
- **`synchronous`** fica em FULL: perder um passo do ratchet em uma queda de energia perde mensagens.
- **Raiz Noise e raiz TLS** vêm em `Endpoint`, sem valor padrão. `Endpoint::whatsapp()` é o único lugar com o host real.

## Media

`media/` faz download, upload, media retry e a conexão de mídia; `net/http.rs` é o cliente HTTP/1.1, que o bridge também usa.

| Função | Uso |
|---|---|
| `client.download(&msg, max)` | na memória, limite de 10 min; `download_with` recebe um `Cancel` |
| `client.download_to_file(&msg, caminho, max, &cancel)` | grava em `.nome.<aleatório>.part` (0600) e só renomeia após conferir MAC e hashes |
| `client.download_url_to_file(&http, url, &file_ref, ..)` | URL completa, com o `http::Client` de quem chama, por causa do SSRF |
| `client.upload`, `upload_file` | `Upload` com chave, hashes e sidecar (só vídeo); miniatura de link é `MediaType::LinkThumbnail` |
| `client.delete_media` | apaga o blob de history sync depois de processado |
| `client.send_media_retry_receipt`, `MediaRetry::decrypt` | pedir ao celular a mídia antiga e abrir a resposta |

- `FileRef` também é `Downloadable`: monte um com os campos do banco. `file_ref()` dá `None` sem caminho, hash ou chave (`Error::NoUrl`).
- `Cancel::after(tempo)` é prazo e cancelamento. Com o socket parado, a resposta vem em até 200 ms. DNS não é interrompido, e o connect só para no prazo (20 s no máximo).
- `Error::Status(404 | 410)` é arquivo vencido: use o media retry. 403, 404 e 410 não tentam outro host.
- Preview de links: `http::Client::new(http::Options { allow, https_only: false, .. })`. `allow` vê o IP de cada conexão, também após redirect. As faixas de endereços recusadas ficam no bridge. Leia o corpo com `read_to_vec(max)`.
- O cliente de mídia confia em quem `Endpoint::trust` confia.

Diferenças do Go: o upload lê o arquivo duas vezes em vez de usar arquivo temporário (o hash vai na URL), tenta o próximo host e renova o token uma vez após 401 ou 403. `Retry-After` vale só em segundos, até 60.

Medição de 64 MiB, mesma máquina e núcleos P, 15 rodadas, load 3:

| Medição | mediana (mín.) ms | Pico de RSS a mais |
|---|---:|---:|
| MediaDecrypt64M, com `media::open` | 98,9 (97,8); Go 143,5 (138,2) | 0 (buffer de 64 KiB) |
| Download TLS local para arquivo em tmpfs | 147,5 (140,0) | 36 KiB |
| Upload TLS local de arquivo, com sidecar | 432,0 (361,1) | 276 KiB |

Tamanho: +167.040 bytes com tudo em uso (2.683.016 para 2.850.056, sobre a fase 1), sem dependência nova.

```sh
# servidor falso local, com dados inventados; `measure` mede e precisa de ../parity/bench/data
unshare -rn sh -c 'ip link set lo up; exec "$@"' sh <target-dir>/release/examples/media [measure]
```

Falta: domínio com acento (IDN) no cliente HTTP, que é recusado; gzip e proxy; `User-Agent` só vai com `Config::user_agent`.

## appstate e info

`appstate/`: `codec` (patches e snapshots, sem rede nem store), `hash` (LTHash e MACs), `patch` (builders), `sync` (rede e store), `recovery`, `json`.
`info/`: `users`, `groups`, `picture`, `business`, `presence` (e chamadas), `privacy`, `mex` (e recado), `names`.

| Função | Uso |
|---|---|
| `fetch_app_state(coleção, full, only_if_not_synced)`, `app_state_version` | `None` na versão é "nunca sincronizou" |
| `send_app_state(&Patch::..)` | envia e lê de volta; em conflito (409) aplica o que veio e tenta mais uma vez |
| `request_app_state_recovery` | quando a leitura completa também falha (`Error::is_broken_copy`) |
| `Event::Mutation` | toda mutação: `collection`, `version`, `operation`, `index`, `value`; `action` é a forma pronta |
| `user_devices`, `user_info`, `is_on_whatsapp`, `profile_picture`, `set_picture(None, ..)` (a própria) | usync e fotos |
| `group_info`, `joined_groups`, `group_members` (cache), `business_profile`, `privacy_settings` | |
| `text_status`, `set_about`, `send_mex_iq` | recado novo e antigo |
| `send_presence`, `subscribe_presence`, `send_chat_presence` | |

- `favorites` e `favorite_sticker` pedem versão e coleção: use as da última `Mutation` do mesmo índice. Sem nenhuma, figurinhas usam `STICKER_DEFAULT`.
- `Ok` de `send_app_state` quer dizer que o servidor aceitou. Uma falha na leitura de volta só vai para o log.
- Uma coleção só tem uma busca ou envio por vez; os eventos saem depois, em ordem, sem lock. Um handler pode chamar tudo daqui, mas consulta demorada vai em outra thread.
- Uma página é uma transação. Se um patch falha, os bons antes dele ficam, e vem `SyncError`.
- Limites contra dado hostil: blob e recovery de 32 MiB, 256 pedidos de chave por 24 h, backoff de até 24 h, JSON com 64 níveis, "há mais patches" sem avanço é erro.
- Caches de devices e grupos não guardam uma resposta mais velha que um aviso recebido durante a consulta.
- Notificação de grupo que não dá para ler: log, cache do grupo descartado e confirmação, para não voltar para sempre.

Testes: `cargo test --release --lib appstate` (100 vetores) e o exemplo `appstate`, com servidor falso local e dois clientes, que só roda sem rede. O exemplo também manda 30.000 avisos e 13.000 respostas danificados. `appstate measure` mede.

| Medição | Rust, mediana (mín.) ns | Go, mediana (mín.) ns | B/op Rust / Go | allocs/op Rust / Go |
|---|---:|---:|---:|---:|
| AppStatePatch1000 | 2.576.575 (2.317.706) | 16.128.009 (14.028.385) | 1.343.884 / 6.553.550 | 9.035 / 65.192 |

Tamanho com toda a API em uso, medido em cópia com as tabelas de `message`, `appstate` e `info` fora da base: **+453.248 bytes** (2.855.944 para 3.309.192), sem dependência nova. Com `rustzap` em `opt-level = "s"` são +293.632, e o mesmo programa cai de 3.309.192 para 2.956.552; o patch de 1000 vai a 3,3 ms. Vale rever o `opt-level = 3` do crate quando todos os módulos estiverem prontos.

Falta: mudar participantes, nome e descrição de grupo, links de convite, blocklist, mudar privacidade e newsletters. Os bridges não usam. O formato `argo` do MEX dá `UnsupportedFormat`, como no Go.

## signal e message

`signal` foi escrito do protocolo público do Signal e dos vetores de paridade, sem abrir bibliotecas GPL. Os rótulos de HKDF, a versão `0x33`, o MAC de 8 bytes e os campos do protobuf foram confirmados pelos vetores.

- Sessão: formato próprio, até 40 estados antigos, 5 cadeias de recepção e 2000 chaves puladas por cadeia. Sender key: até 5 estados.
- Recepção: uma transação por nó `<message>`. Ela grava o ratchet, o texto decifrado, a sender key e o segredo da mensagem. Se o programa recusa o evento, nada é confirmado; a reentrega sai do buffer.
- O texto do buffer é apagado na transação seguinte ou na desconexão, para poupar um fsync por mensagem. Se o processo morre antes, o último texto fica até 14 dias.
- Em grupo, a sender key pode chegar como um evento `Message` próprio, sem conteúdo, como no Go.
- Não chame `send_message` dentro de um handler de eventos: ele espera o servidor e para os outros eventos.
- `Config::reporting_tokens` (padrão `false`) liga o token de denúncia.
- Diferença do Go: retry em grupo só é respondido a membro do grupo.
- **Chave de identidade nova.** De outra pessoa ou de outro aparelho: aceita, como no Go, e vem `IdentityChange`. Do próprio celular (device 0): recusada, diferente do Go. A chave certa é a que assinou este aparelho no pareamento, e ela não muda enquanto ele está ligado.
- **Assinatura ADV de aparelhos** não é conferida ao abrir sessão com o aparelho de outra pessoa. O whatsmeow também não confere: só no pareamento, para o próprio aparelho. Quem controla o servidor poderia incluir um aparelho falso na lista de alguém.
- **Prekeys dos próprios aparelhos** são pedidas pelo LID, também quando a mensagem vai para o número. O servidor real respondeu 400 ao pedido pelo número do próprio celular; a causa exata não foi confirmada. Um pedido recusado deixa uma linha `prekeys refused with <código>` com a quantidade por tipo de endereço, sem dado pessoal.
- Pedidos de reenvio de um mesmo aparelho levam no máximo 10 prekeys novas por hora.

Medido no exemplo `bench` com a máquina em uso, mediana (mínimo) em ns; transação aberta em tmpfs, sem fsync: DM 3.238 (2.872), Go 29.207; ratchet e resposta 96.335 (94.222), Go 246.821; grupo 47.149 (45.000), Go 64.110. Mensagem completa, com fsync: não medida.

Tamanho do bridge: 3.045.640 bytes sem os handlers de `message`, 3.630.088 com eles, 3.741.960 com toda a API pública de `message` em uso. Sem dependência nova.

```sh
# duas contas e um telefone inventados, por um servidor falso local
unshare -rn sh -c 'ip link set lo up; exec "$@"' sh <target-dir>/release/examples/message
```

Falta: lista de transmissão e envio de status, bot inline e Muse, newsletter, Armadillo (`v=3`), resposta de evento, `CheckPermissions`. Respostas de bot e pedido de histórico só foram compilados; queda no meio da transação não foi simulada.

## bridge

Programa que os apps iniciam: comandos em JSON por linha na entrada, eventos na saída.

```sh
rustzap [--mode=whatstui|omawhats|desktop] --live <dados> [cache]                                   # WhatsApp de verdade
rustzap [--mode=..] --target localhost:<porta> <ca.der> <raiz Noise em hex> <dados> [cache]         # servidor falso, só local
```

Sem `--mode`: o nome do programa (`whatstui-bridge*`, `omawhats-bridge*`, `desktop-bridge*`) junto com o número de pastas; depois só o número: 1 é whatstui, 2 é omawhats, ou desktop se `RUSTZAP_OUTBOX` existe.
Saída 0 no fim da entrada ou logout, 1 em falha no início (com evento `fatal`), 2 em uso errado.

**Partes.** Um motor sem nome de app. O que muda fica em `profile.rs`: um `Profile` tem dialeto (`dialect/rich.rs` ou `plain.rs`), esquema do banco (`Schema::Kinds` = `app.db`, `Schema::Labels` = `whatstui.db`), limites, textos e capacidades (`Can`). `desktop` é o perfil genérico: como o omawhats, mais admissão de comandos, `agent` e `RUSTZAP_OUTBOX`, a única pasta de onde ele envia arquivos. Um app novo é um `Profile` novo; só precisa de código se o dialeto ou o banco for outro.

| Comando | whatstui | omawhats | desktop |
|---|---|---|---|
| `history unread search msg_info chat_subs profile avatar` | feito | feito | feito |
| `chats` | feito | feito | feito |
| `members` | feito | - | - |
| `older media_list starred contacts link_preview stickers` | - | feito | feito |
| `send send_file forward react vote edit delete_msgs` | feito | feito | feito, com `send_result` e admissão |
| `send_sticker star typing presence subscribe pair_phone` | - | feito | feito |
| `read` | feito | feito | feito, só até a mensagem dita |
| `chat_action sticker_fav set_name set_about set_photo download logout` | feito | feito | feito |
| `play pause resume seek speed stop notify` | - | feito | feito |
| `agent` | - | - | feito |
| `contact` | - | - | retirado: ninguém usa |

| Evento | whatstui | omawhats e desktop |
|---|---|---|
| ligação | `qr paired connecting ready logged_out` | `state qr pair_code me offline_sync` |
| conversas e mensagens | `sync chats history message unread status read cleared merged removed typing search members` | `sync chats history older refresh unread message status removed cleared reaction typing presence search media_list starred contacts` |
| mídia e perfil | `media thumb avatar photo profile profile_set sticker_fav chat_subs msg_info` | `media thumb player avatar photo profile about photo_set stickers sticker_fav chat_subs msg_info link_preview` |
| outros | `error` (texto traduzido) | `error` (código); desktop também `send_result notify_open agent` |

O evento `read` do dialeto do omawhats foi retirado: `chats` já o diz.

**Vale para todos os perfis**, mesmo onde o programa Go não fazia: união das conversas LID e número; mensagem mantida na conversa não expira, e só o autor, quem a manteve ou o usuário desfaz isso (`messages.kept_by`); número digitado sem país usa o país do próprio usuário; mensagem temporária sem prazo usa o da conversa; conserto do app state que nunca sincronizou; uma fila de envio por conversa; nova tentativa quando a primeira conexão falha; `%` e `_` são texto comum na busca; `website` é sempre lista; editar e apagar valem também quando o remetente chama a conversa a dois pelo nosso número (o Go comparava só com o dele).

**Migração.** Com um device do Go no `session.db`, o programa copia os bancos para `before-rustzap/`, importa o aparelho e conecta sem QR. Se outro processo usa a sessão, não inicia (`account_busy`). Se a cópia ou a importação para no meio, também não (`import_halted`); o próximo início tenta de novo. Se o aparelho não serve ou é recusado (`import_failed`, `import_refused`), pede QR e mantém o histórico. Outra conta, ou logout, apaga tudo. As tabelas `whatsmeow_*` ficam. O `whatstui.db` só ganha colunas, e as antigas continuam preenchidas.

**Programas externos:** `ffmpeg`, `ffprobe`, `magick` (foto própria), `mpv`. QR, D-Bus, JSON, HTML, punycode e IPC do mpv são código próprio. A feature `bridge` só acrescenta `libc`.

**Mensagem apagada.** A biblioteca só informa: `Message::revoke()` dá a mensagem, quem apagou e se foi o próprio usuário. O programa confere o direito de apagar, grava `messages.deleted` (1 outra pessoa, 2 o usuário) e envia `"deleted": "other" | "own"`. O que fazer com o conteúdo é o campo `deleted` do `Profile`, por autor: `Keep` (fica), `Notice` (sai, fica o aviso) ou `Vanish` (some).

| Perfil | Outra pessoa | O usuário |
|---|---|---|
| whatstui, omawhats | `Keep` | `Vanish` |
| desktop | `Notice` | `Notice` |

**Mensagem que não decifra** espera na tabela `waiting`; o omawhats e o desktop só mostram o aviso após 180 s.

**Exercitado** com contas inventadas e um servidor falso local, sem rede: os três perfis, pareamento por QR, migração dos dois bancos, prévia de links e recusa de endereços internos, avisos em um D-Bus privado, `mpv` sem som, importação de sessões criadas com as duas versões do whatsmeow que os apps usaram, recusa, interrupção no meio, disco cheio (omawhats), e mensagens apagadas.
**Só compilado:** apagar como admin a mensagem de outra pessoa em outro aparelho do usuário, pedidos ao celular (mídia antiga com resposta, histórico `older` com resposta, recuperação de app state), `clear_chat` e `delete_for_me` aplicados pelo celular real, evento `BusinessName`, pareamento por código até o fim, figurinha favorita baixada do site oficial, domínio com acento, capa de aviso com `omarchy-exec-argv`.

**Falta no programa:** prévia de página que só responde com gzip. Medições de tamanho, memória e tempo ficaram para depois; com um pacote só, o programa também compila em `opt-level = 3`, que antes era só da biblioteca.

## Falta

- `--live`: tornar o WhatsApp o destino padrão do programa, quando o usuário mandar.
- User-Agent do websocket: o Go manda `Go-http-client/1.1`; aqui nada vai, salvo com `Config::user_agent`.
- Compressão do WebSocket (não oferecida) e proxy.
- Sessão unificada (`sendUnifiedSession`), ajuste manual de ativo/passivo.
- Passkey: fora do escopo; o evento `PasskeyRequired` só avisa o programa.
- Início em CPU x86-64-v2 garantido só pela configuração de build; não foi executado em uma.
