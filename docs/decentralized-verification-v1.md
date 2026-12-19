# Growl Decentralized Verification Network v1

## Модель

Проверяющий — отдельная роль, а не Publisher Identity, libp2p Peer ID, TON wallet или
личность пользователя. Сетевой отчёт подписывается независимым Ed25519 verifier key.
Центрального сервера, обязательной регистрации, глобальной базы отчётов и голосования
большинства нет. Недоступность узла не блокирует публикацию, скачивание или локальные проверки.

## Verifier Identity и отчёт v2

`VerifierIdentity` содержит stable `growl:verifier:ed25519:<genesis-public-key>`, текущий
ключ, genesis key, epoch и optional pseudonym. Приватный ключ хранится в `verifier.json`
с Argon2id + XChaCha20-Poly1305, аналогично publisher key, и разблокируется только в памяти.

`growl.game-verification-report.v2` добавляет к прежнему subject:

- `verifier_id`, `verifier_public_key`, `verifier_genesis_public_key`, `key_epoch`;
- `started_at_ms`, `completed_at_ms`, прежний `checked_at_ms = completed_at_ms`;
- release/publisher/manifest hashes, checked files, tool/database versions, findings and error;
- report ID — SHA-256 canonical payload с domain separator, Ed25519 signature.

V1 использует прежний libp2p identity, остаётся читаемым локально и не публикуется в сеть.
Время больше 10 минут в будущем отклоняется; старые отчёты принимаются в кэш, но после 90
суток помечаются stale. Replay одного report ID идемпотентен; изменение payload требует
нового report ID и подписи.

Rotation — отдельный `growl.verifier-key-event.v1` со старым и новым ключом, следующим epoch
и двумя подписями. Для report epoch > 0 требуется непрерывная цепочка событий от genesis.
Revocation подписывается текущим ключом; новые отчёты revoked key отклоняются, исходные
подписанные данные остаются для аудита.

## P2P `/growl/verification/1`

Отдельный request-response protocol не меняет `/growl/exchange/1`, платежи или Publisher
Identity. Поддерживаются:

- `PublishReport` — push подписанного v2 report всем подключённым peers;
- `GetReports(release_id, manifest_hash, limit)` — pull после подключения/перезапуска;
- `GetReleaseCandidates` — metadata доступных релизов без повторной передачи game bytes;
- `PublishVerifierEvent` и `GetVerifierEvents` — rotation/revocation chain.

Отчёт до SQLite проверяется криптографически и по subject. Если manifest локально известен,
проверяются все cross-references; иначе валидный report может быть закэширован для будущего
release. Limits: 8 MiB/report, 32 reports/response, 4/check source, 64 candidates, bounded
request/response codecs и per-peer rate limits. Push duplicates идемпотентны по report ID.
Sync вызывается после скачивания/публикации и каждые 60 секунд; недоступный peer только
увеличивает unavailable counter.

Игровой архив для нового задания скачивается один раз через прежний manifest/chunk protocol.
Сам report никогда не требует повторной передачи игры.

## Независимый verifier mode

Participation по умолчанию выключено. Автоматические задания требуют одновременно
`enabled`, `automatic` и разблокированного verifier. Ручной выбор требует `enabled`, но не
`automatic`. При отключении новые задания не запрашиваются; текущая пассивная проверка может
завершиться. Игра не запускается — выполняются только bounded structural/static analysis и
внешние scanner processes. Без sandbox provider статус остаётся NOT_SCANNED (не проведено).

Настройки включают max game size, disk, concurrent tasks, CPU, RAM and network. Concurrency,
game/disk limits и structural RAM budget применяются непосредственно. CPU определяет верхний
предел параллельных задач; network — pacing существующего download. Это scheduler limits,
а не cgroups, гарантированное ограничение внешнего ClamAV или security sandbox.

## Локальная политика доверия

- `OWN_ONLY` — только собственный verifier и прежний local node identity;
- `ALL` — все незаблокированные источники;
- `TRUSTED` — own + выбранные verifier IDs;
- `GROUPS` — own + выбранные независимые группы.

Blocked исключается всегда. Настройки меняются только authenticated local Tauri command.
Исходные отчёты доступны независимо от policy; фильтруется только summary. Количество ключей
не является весом и не даёт Sybil автоматического преимущества.

Summary содержит independent verifier count, latest result каждого tool/verifier, conflicts,
stale count и отдельные статусы проверок. Разные статусы одного check type порождают явный
conflict с исходными verifier IDs. MALICIOUS сохраняет приоритет, clean не скрывает warning,
unavailable не является clean. Feedback correct/incorrect и tool history локальны; tool name,
version и database version — self-reported evidence, а не доказательство честности.

## Миграция и ограничения

Существующие v1 reports сохраняются. Новые v2 reports требуют создания/разблокировки
независимого verifier; без него прежняя локальная проверка продолжает работать без network
publication. Publisher signature и release ID не меняются.

Полноценная глобальная репутация, межузловое доказательство выполнения инструмента и
децентрализованный arbitration не реализуются. Sandbox provider по-прежнему отсутствует.
