<h1 align="center">
  <img src="branding/10-orbita.png" width="90" align="middle" alt="">
  <img src="branding/wordmark.svg" width="240" align="middle" alt="rustzap">
</h1>

**rustzap é um port em Rust do [whatsmeow](https://github.com/tulir/whatsmeow)**, a biblioteca em Go para o protocolo multidispositivo do WhatsApp Web. O projeto cobre os recursos usados pelo [whatstui](https://github.com/leonavas/whatstui) e pelo [omawhats](https://github.com/leonavas/omawhats). A referência é a [revisão `64f7de68`](https://github.com/tulir/whatsmeow/tree/64f7de68a738bd9960b30bad8072fb460454f478).

Use a biblioteca diretamente em Rust ou execute o **bridge** como um processo separado. O bridge recebe comandos por `stdin` e envia eventos por `stdout`, com um objeto JSON por linha. Cada app mantém seu próprio formato de comandos e eventos.

O projeto inclui pareamento, sincronização do histórico, mensagens individuais e em grupo, mídia, reações, edição e recibos. A cobertura da API do whatsmeow é parcial. Veja os [recursos e limites por módulo](rust/README.md).

## Benchmarks

O binário do bridge em Rust ocupou **71,1% menos espaço**. Para descompactar e decodificar um [histórico simulado de 6.000 mensagens em 60 conversas](parity/cmd/gen/benchdata.go), o rustzap levou **9,72 ms** e o whatsmeow levou **17,49 ms**.

| Binário local | Tamanho |
|---|---:|
| Bridge em Go com whatsmeow | 19.980.448 bytes |
| rustzap em release com a feature `bridge` | 5.765.000 bytes |

Os tamanhos são dos executáveis disponíveis em 31/12/2026. O rustzap reúne os três perfis. As opções de compilação e os recursos dos dois executáveis podem diferir.

### Tempo por operação

Medianas de 15 rodadas em um Intel Core i7-13700HX com Linux, nos núcleos de desempenho. A última coluna divide o tempo de Go pelo de Rust. As medições são locais e isolam partes do processamento. A latência de rede e a entrega de mensagens ficam fora da comparação.

| Operação | whatsmeow · Go | rustzap · Rust | Go / Rust |
|---|---:|---:|---:|
| Decifrar mensagem individual de 200 bytes | 29,207 µs | 3,238 µs | **9,02×** |
| Decifrar com nova chave e cifrar a resposta | 246,821 µs | 96,335 µs | 2,56× |
| Decifrar mensagem de grupo | 64,110 µs | 47,149 µs | 1,36× |
| Validar e aplicar 1.000 alterações de estado | 16,128 ms | 2,577 ms | **6,26×** |
| Decodificar histórico em Protobuf | 7,505 ms | 4,135 ms | 1,82× |
| Descompactar e decodificar histórico | 17,494 ms | 9,719 ms | 1,80× |
| Decifrar e verificar 64 MiB de mídia | 143,5 ms | 98,9 ms | 1,45× |

<details>
<summary>Nós binários, frames e sessões SQLite</summary>

| Operação | Go | Rust | Go / Rust |
|---|---:|---:|---:|
| Decodificar nó pequeno | 1.430 ns | 561 ns | 2,55× |
| Codificar nó pequeno | 1.090 ns | 291 ns | 3,75× |
| Decodificar nó de 1 MiB | 29,057 ms | 19,430 ms | 1,50× |
| Codificar nó de 1 MiB | 17,076 ms | 4,724 ms | 3,61× |
| Decifrar frame pequeno | 127 ns | 84 ns | 1,51× |
| Decifrar frame de 1 MiB | 200,886 µs | 129,797 µs | 1,55× |
| Ler sessão · Go com modernc | 8,993 µs | 1,722 µs | 5,22× |
| Ler sessão · Go com mattn | 6,403 µs | 1,722 µs | 3,72× |
| Gravar sessão · Go com modernc | 10,209 µs | 2,415 µs | 4,23× |
| Gravar sessão · Go com mattn | 6,477 µs | 2,415 µs | 2,68× |

O teste SQLite alternou entre 1.000 sessões de 1 KiB em `tmpfs`. As duas comparações de cada operação usam a mesma medição do Rust com `rusqlite`.

</details>

Nos testes de mensagens, Go manteve as sessões em memória e Rust usou uma transação aberta em `tmpfs`, sem `fsync` por mensagem. No teste de mídia, Rust usou `media::open` e descartou a saída. Go decifrou no próprio buffer. Havia outras compilações na máquina. A linha de base em Go variou cerca de 10% entre execuções.

Consulte as [entradas e medições de Go](parity/README.md#medições-de-base), os [resultados de Rust](rust/README.md#desempenho) e as medições de [mensagens](rust/README.md#signal-e-message), [mídia](rust/README.md#media) e [estado](rust/README.md#appstate-e-info).

## Compilação

Execute os comandos em `rust/` para que o Cargo use a configuração local do SQLite. A primeira opção compila a biblioteca. A segunda inclui o executável `rustzap`.

```sh
cd rust
cargo build --release --locked
cargo build --release --locked --features bridge
```

Veja os [perfis do bridge](rust/README.md#bridge) e os [vetores de paridade](parity/README.md).

## Licença

O rustzap usa a [MPL-2.0](LICENSE), a mesma licença do [whatsmeow](https://github.com/tulir/whatsmeow/blob/64f7de68a738bd9960b30bad8072fb460454f478/LICENSE). Os arquivos independentes de Signal, JSON e QR listados em [NOTICE](rust/NOTICE) também podem ser usados sob [MIT-0](rust/LICENSE-MIT-0), sem exigência de atribuição.

Você pode usar o rustzap em aplicações comerciais e proprietárias. Ao distribuir um binário, preserve os avisos, disponibilize o código-fonte dos arquivos cobertos pela MPL com as alterações da versão distribuída e informe aos destinatários como obtê-lo. Arquivos independentes do seu app podem manter outra licença. Veja as [seções 3.1 a 3.4 da MPL](https://www.mozilla.org/en-US/MPL/2.0/) e as [orientações da Mozilla](https://www.mozilla.org/en-US/MPL/2.0/FAQ/).

O rustzap é um projeto independente, sem vínculo com o WhatsApp ou a Meta. O uso de clientes não oficiais pode violar os termos do WhatsApp e levar ao bloqueio da conta.
