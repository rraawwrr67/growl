# Growl

Децентрализованный P2P-маркетплейс цифрового контента.
Этап 1: базовый P2P-прототип передачи файлов.

## Структура

```
crates/
  growl-core/    # чанкинг, SHA-256, Merkle tree, манифест (без сети)
  growl-store/   # SQLite: состояние раздач и скачиваний, resume
  growl-cli/     # бинарник `growl` для ручного тестирования
app/             # frontend (React + TypeScript + Vite), позже — Tauri
```

## Контентная адресация

Файл делится на чанки по 256 КБ. Каждый чанк — SHA-256.
Корень Merkle tree над хешами чанков = `root_hash`, идентификатор контента.

## Сборка и тесты

```sh
cargo build --workspace
cargo test --workspace
```

## CLI

```sh
# Опубликовать файл (создаст манифест и начнёт раздачу)
growl publish ./movie.mkv

# Список файлов узла
growl list

# Детали и прогресс
growl info <root_hash>

# Проверить локальный файл по манифесту
growl verify ./movie.mkv <root_hash>
```

Состояние узла по умолчанию в `./growl-data/` (меняется флагом `--data-dir`),
поэтому несколько узлов на одной машине запускаются с разными каталогами.

## Статус этапа 1

- [x] Разделение файла на части + SHA-256 каждой части
- [x] Манифест (JSON) с частями и Merkle root
- [x] Merkle inclusion proofs (проверка чанка без всего файла)
- [x] SQLite: состояние скачивания, возобновление после перезапуска
- [x] CLI: publish / list / info / verify / seed / download
- [x] libp2p: TCP + Noise + Yamux + mDNS, обнаружение пиров
- [x] Протокол обмена: запрос манифеста и чанков (request-response, JSON)
- [x] Параллельное скачивание с нескольких сидеров (16 запросов в полёте)
- [x] Tauri-оболочка поверх `app/` (GUI: публикация, скачивание, прогресс, пиры)
- [x] Kademlia DHT: provider-записи, bootstrap-ноды, работа без mDNS
- [x] identify: обмен адресами для DHT
- [ ] NAT traversal: DCUtR + Circuit Relay (нужен публичный relay-узел)
- [ ] QUIC-транспорт
- [ ] Бинарный формат чанков вместо hex-in-JSON (убрать 2× overhead)

## DHT и bootstrap

Сидеры публикуют в DHT provider-записи по root hash; скачивающие
резолвят их через `get_providers`. mDNS можно отключить (`--no-mdns`)
для чистой DHT-работы; для выхода в интернет укажите bootstrap-узел:

```sh
growl seed --bootstrap "/ip4/<ip>/tcp/4001/p2p/<PeerId>"
```

## Десктоп-приложение

```sh
cd app
npm install
npm run tauri dev
```

Приложение при старте поднимает P2P-узел: всё опубликованное раздаётся
автоматически. Скачивание — по root hash из поля ввода. Состояние узла
лежит в системном app-data каталоге (`com.growl.app`).

## P2P-тест на одной машине

```sh
# Узел A
growl --data-dir ./node-a publish ./big.bin
growl --data-dir ./node-a seed

# Узел B (другой терминал)
growl --data-dir ./node-b download <root_hash> --output ./copy.bin
```
