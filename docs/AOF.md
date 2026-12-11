# ZetDB — Append-Only File (AOF)

O AOF registra comandos de escrita para reconstruir o estado depois de uma reinicialização. Ele é opcional e fica desativado por padrão.

## Formato binário

Cada registro começa com um byte de comando. Inteiros usam little-endian; chaves são UTF-8 e valores são bytes arbitrários.

| Código | Registro |
|---|---|
| `0x01` | `SET` legado sem TTL: `key_len:u16`, chave, `value_len:u32`, valor, `ttl_ms:i64` (`-1` sem TTL) |
| `0x02` | `DEL`: `key_len:u16`, chave |
| `0x03` | `INCR`: `key_len:u16`, chave |
| `0x04` | `EXPIRE`: `key_len:u16`, chave, segundos `u64` |
| `0x05` | `FLUSHDB` |
| `0x06` | `MSET`: quantidade `u16`, seguida por pares de chave e valor |
| `0x07` | `SET` com TTL: chave, valor e prazo absoluto em milissegundos Unix (`i64`) |

O replay mantém compatibilidade com registros `0x01` que armazenam o TTL relativo. Novas gravações com TTL usam `0x07`, então o tempo continua passando enquanto o servidor está desligado.

## Escrita e durabilidade

A sessão aplica uma mutação e registra o AOF somente quando o comando retorna sucesso. Com AOF ativo, as mutações e seus registros são serializados para manter a mesma ordem no storage e no log.

`always` grava e sincroniza cada registro. `everysec` agrupa escritas e sincroniza pelo menos uma vez por segundo. `no` deixa a sincronização para o sistema operacional. O encerramento gracioso descarrega o buffer e sincroniza o arquivo, exceto quando a política é `no`.

## Replay e compactação

Na inicialização, ZetDB carrega o snapshot e depois reproduz o AOF. Uma cauda truncada é registrada e interrompe o replay nesse ponto.

Quando o arquivo ultrapassa o limite configurado, o rewriter segura a trava de operações de escrita, descarrega o buffer, grava o estado atual em `<path>.tmp`, sincroniza e troca os arquivos por rename atômico. Leituras continuam; gravações aguardam a troca terminar.

## Configuração

- `--aof-enabled` / `ZETDB_AOF_ENABLED`
- `--aof-path` / `ZETDB_AOF_PATH`
- `--aof-fsync` / `ZETDB_AOF_FSYNC`: `always`, `everysec` ou `no`
- `--aof-rewrite-threshold` / `ZETDB_AOF_REWRITE_THRESHOLD`
