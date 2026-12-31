# Vetores de paridade

O whatsmeow original, na revisão `64f7de68`, gera estes dados. O `overlay.sh` baixa essa revisão em `build/whatsmeow`. Cada port lê os mesmos arquivos e compara.
Todas as chaves e números são inventados. O gerador só aceita conexão com `127.0.0.1`.

## Formato

`vectors/<area>.json`: `{"area", "format": 1, "cases": [...]}`, um caso por linha.

| Campo | Conteúdo |
|---|---|
| `name` | Nome único na área |
| `op` | Operação a testar |
| `in` | Entradas |
| `out` | Saída esperada |
| `err` | Falha esperada. O texto é o do Go, só informativo: o port só precisa falhar |

- Bytes em hex minúsculo.
- `err` com `go panic:`: o Go entra em pânico. O port deve devolver erro.
- `out.reply` junto com `err`: o nó que o cliente envia ao recusar.
- `random`, `*_random`, `salt`, `iv`: bytes que o Go sorteou. O port recebe esses bytes por parâmetro.

Nó: `{"tag", "attrs": [[chave, valor], ...], "content": valor}`. Valor: `{"t", "v"}`, com `t` em `nil`, `str`, `jid`, `bytes`, `int`, `bool`, `nodes`.
JID: `{"user", "server", "agent"?, "device"?, "integrator"?}`; campo ausente vale 0.

- No Go, a ordem dos atributos é aleatória. Aqui ela é alfabética, na entrada e nos bytes. O port codifica na ordem recebida.
- Atributo `nil` ou `""` não vai para os bytes.
- Atributo repetido ao decodificar: vale o último.
- `node_encode` devolve o byte de flag `00` no início; `node_decode` recebe sem ele; `frame_unpack` recebe com ele.

## Como gerar

```sh
./generate.sh              # todas as áreas
./generate.sh crypto noise # só algumas
```

A saída é idêntica a cada execução. `overlay/` expõe funções privadas do whatsmeow por `go build -overlay`, sem alterar o clone em `build/whatsmeow`.

## Áreas

| Arquivo | Casos | Falhas esperadas | Conteúdo |
|---|---:|---:|---|
| `binary.json` | 718 | 40 | Nós, todos os tokens, JIDs, nibble/hex, listas, frames zlib, texto de JID |
| `binary_large.json` | 2 | 0 | Limite entre `Binary20` e `Binary32` (1 MiB, arquivo de 8 MB) |
| `crypto.json` | 170 | 28 | SHA, HMAC, HKDF, AES-GCM/CBC/CTR, X25519, XEdDSA, PBKDF2 |
| `noise.json` | 41 | 23 | Handshake XX com estado a cada passo, certificado, frames cifrados, divisão de frames |
| `pairing.json` | 45 | 19 | Payload de login e registro, QR, código por telefone, ADV, pair-success |
| `appstate.json` | 100 | 29 | LTHash, chaves, MACs, montar, codificar e aplicar patch e snapshot, recovery |
| `media.json` | 63 | 16 | Chaves por tipo, cifrar e decifrar, sidecar, hashes, requisições de upload e download |
| `message.json` | 92 | 20 | Padding, hash de participantes, segredos, reporting token, media retry |
| `signal.json` | 23 (300 passos) | 33 passos | X3DH nos dois sentidos, Double Ratchet, fora de ordem, saltos, adulteração |
| `signal_group.json` | 15 (170 passos) | 23 passos | Sender Keys: distribuição, fora de ordem, rotação, saltos, adulteração |

### Certificado do handshake

A raiz do certificado é inventada (`certificate_root_public`, `root_public`). O port precisa aceitar a raiz por parâmetro nos testes.
Os certificados válidos valem de 2020 a 2100. Nos handshakes, `server_hello` é o protobuf sem o tamanho; os `*_frame` do cliente têm cabeçalho e tamanho.

### Signal

Cada caso é uma conversa: `in.steps[i]` tem a entrada do passo e `out.steps[i]` a saída, ou `{"err"}`. O estado passa de um passo para o outro, também depois de uma falha.

| `do` | Efeito em `by` |
|---|---|
| `process_bundle` | Inicia sessão com o bundle de `peer` |
| `encrypt`, `decrypt` | Uma mensagem com `peer`, sem padding |
| `advance`, `advance_group` | Cifra `count` mensagens vazias e descarta |
| `store_identity` | Grava a identidade confiável de `peer` |
| `create_sender_key`, `process_sender_key`, `forget_sender_key` | Chave de grupo |
| `encrypt_group`, `decrypt_group` | Uma mensagem de grupo |

- `new_base_private`, `new_ratchet_private`, `new_signing_private`, `new_chain_key`, `new_key_id`: valores aleatórios que o passo cria. Se um passo cria uma chave e o campo falta, ela nunca aparece na conversa: use qualquer uma.
- `signature_random`: os 64 bytes do XEdDSA da mensagem de grupo.
- `registration_id`, `one_time_prekeys` e `signed_prekey` de cada parte ficam em `in.parties`.

### Onde o Go é permissivo

O port pode ser mais rígido nestes pontos, por isso eles não têm caso:

- O byte de versão externo da mensagem `pkmsg` e o da distribuição de sender key não são verificados.
- Em `skmsg`, alguns bits que não mudam os campos decodificados (por exemplo, o nibble baixo do byte de versão) são aceitos.

Os casos `frame_unpack` com lixo depois do zlib e `aes_cbc/edge/*` são permissivos no Go e têm caso, porque o port deve aceitar o mesmo.

## Medições de base

`bench/run.sh [regex]` gera `bench/data/` se faltar (71 MB, fora do git), roda 15 rodadas intercaladas e mostra a mediana. Variáveis: `ROUNDS`, `BENCHTIME`, `PIN="taskset -c 0-15"`.

Intel i7-13700HX, 24 threads, fixado nos núcleos P (0 a 15), Linux 7.3.11, go1.27.5, 2026-12-31. Havia outros builds na máquina (load 4 a 7); a diferença entre duas execuções ficou perto de 10%.

| Medição | Entrada em `bench/data/` | ns/op (mediana) | ns/op (mínimo) | B/op | allocs/op |
|---|---|---:|---:|---:|---:|
| NodeDecode/small | `node_small.bin` | 1,430 | 1,262 | 1,488 | 44 |
| NodeDecode/1m | `node_1m.bin` | 29,057,055 | 25,095,706 | 44,826,527 | 868,809 |
| NodeEncode/small | `node_small.bin` | 1,090 | 904 | 700 | 9 |
| NodeEncode/1m | `node_1m.bin` | 17,075,657 | 15,633,876 | 6,200,272 | 59,951 |
| FrameDecrypt/small | `node_small.frame.bin` | 127 | 109 | 16 | 1 |
| FrameDecrypt/1m | `node_1m.frame.bin` | 200,886 | 183,335 | 16 | 1 |
| SignalDecryptDM | `signal_dm.json` | 29,207 | 24,693 | 15,465 | 212 |
| SignalRatchetDecryptAndReplyDM | `signal_dm_ratchet.json` | 246,821 | 209,573 | 38,696 | 531 |
| SignalDecryptGroup | `signal_group.json` | 64,110 | 56,098 | 9,683 | 101 |
| AppStatePatch1000 | `appstate_1000.bin` | 16,128,009 | 14,028,385 | 6,553,550 | 65,192 |
| MediaDecrypt64M | `media_64m.enc.bin` | 143,482,932 | 138,197,463 | 1,536 | 8 |
| SQLiteSession/load/modernc | `session_1k.bin` | 8,993 | 7,882 | 2,832 | 29 |
| SQLiteSession/store/modernc | `session_1k.bin` | 10,209 | 9,413 | 544 | 17 |
| SQLiteSession/load/mattn | `session_1k.bin` | 6,403 | 5,443 | 3,024 | 25 |
| SQLiteSession/store/mattn | `session_1k.bin` | 6,477 | 6,119 | 656 | 13 |
| HistorySync/protobuf | `history_sync.bin` | 7,504,570 | 6,771,371 | 21,043,407 | 139,246 |
| HistorySync/inflate_and_protobuf | `history_sync.zlib.bin` | 17,493,591 | 15,922,115 | 26,107,070 | 139,171 |

- `manifest.json` tem as chaves e os hashes esperados. Os `node_*.bin` incluem o byte de flag.
- Signal: rode `setup_steps` passos como `bob` e depois meça só o resto. Uma operação é uma mensagem de 200 bytes, com a sessão lida e gravada em memória. Em `Ratchet`, a operação é decifrar uma mensagem com chave nova e cifrar a resposta.
- `AppStatePatch1000`: decodificar o protobuf, validar todos os MACs e aplicar 1000 mutações, com o store em memória.
- `MediaDecrypt64M`: SHA-256 do arquivo cifrado, HMAC, AES-CBC no mesmo buffer e SHA-256 do resultado. Sem rede nem disco.
- `SQLiteSession`: 1000 sessões de 1 KB, WAL, banco em `/tmp` (tmpfs), então sem custo de disco. `modernc` é o driver do bridge Go do omawhats; `mattn` é o do whatstui.

## Licenças do gerador

O gerador é uma ferramenta de desenvolvimento e não entra no crate `rustzap`. Ele usa o whatsmeow (MPL-2.0) e, por meio dele, `go.mau.fi/libsignal` (GPL-3.0). Um binário compilado do gerador segue também a GPL-3.0. Os vetores são apenas dados, e o rustzap não contém código dessa biblioteca.
