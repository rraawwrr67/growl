# Growl Anti-Spam System v1

## Статус и границы

Anti-Spam — локальная политика публикации и каталога, а не глобальный бан и не вторая
репутационная система. `growl-reputation` пока представлен моделью в
`docs/reputation-model-v1.md`; этот документ использует совместимые evidence groups и
signed events, не дублируя её расчёты. Publisher/Verifier Identity, Game Verification,
release signatures и существующие trust lists остаются источниками идентичности и проверок.

Публикация в Open Network и присутствие в локальном Growl Store — разные решения. Ограничение
видимости, quarantine, rejected или removed на одном узле не удаляет content из P2P и не
влияет на другие узлы. Использование ИИ не является reason code и не наказывается.

## Конфигурация

`config/anti-spam-v1.json` содержит все численные параметры. Локальные authenticated
настройки могут заменить их в SQLite; сетевые узлы не меняют config пользователя.

Базовый tier: 3 новых публикации/7 дней, 5 active, 3 updates/день, republish cooldown 24h.
Established: 20/7 дней, 50 active, 20 updates/день, cooldown 1h. Restricted: 1/7 дней,
2 active, 1 update/день, cooldown 72h.

Established требует минимум 2 independent evidence groups и 3 clean releases без активного
confirmed incident. Возраст и число публикаций сами по себе tier не повышают. Confirmed
incident включает Restricted. Signed remediation + 30 дней нормальной активности без нового
incident восстанавливает прежний tier. NEW без истории не является нарушением.

Проверка publication request возвращает allowed/reason/retry_after/current usage. Ограничиваются
только новые локальные команды публикации, а не существующий P2P exchange.

## Дубликаты

Используются независимые признаки, без автоматического вывода о плагиате:

1. `EXACT_CONTENT`: одинаковый root hash. Изменённые title/cover не скрывают совпадение.
2. `PACKAGE_MATCH`: те же relative paths и file hashes ≥95% после bounded structural scan.
3. `METADATA_MATCH`: нормализованные title/description/cover и package overlap ≥90%.
4. `POSSIBLE_FORK`: общие resources/executable hashes, но разные package hashes/entry content.
5. `SIMILAR_ONLY`: похожие title/description без достаточного content match.

Title similarity — normalized Damerau-Levenshtein; description — token Jaccard; cover —
SHA-256 декодированных bytes. Название само по себе не ограничивает продукт. Exact/package/
metadata match дают Limited Visibility и ссылку на original, но не удаление и не запрет
публикации. Fork, update и signed `PRODUCT_RELATION_CONFIRMED` не ограничиваются автоматически.

## Каталог

- `PENDING`: есть manifest, проверки ещё не завершены;
- `PUBLISHED`: можно показывать в локальном Store;
- `LIMITED_VISIBILITY`: доступен по ссылке/поиском с предупреждением, не в рекомендациях;
- `QUARANTINED`: скрыт из Store из-за security/anti-spam review;
- `REJECTED`: не соответствует локальным catalog rules;
- `REMOVED`: скрыт локальным пользователем.

Catalog state привязан к root + manifest hash и имеет reason/original/history. Store показывает
Published и Limited последними; Home/recommendations — только Published. Quarantined,
Rejected, Removed не отображаются в Store, но остаются в library/P2P.

## События и жалобы

`growl.antispam-event.v1`: schema version, event_id/type, subject/actor, related release,
reason code, evidence hash, timestamp, typed payload и Ed25519 signature. Поддерживаются
`COMPLAINT_SUBMITTED`, `COMPLAINT_REVIEWED`, `COMPLAINT_DISPUTED`,
`PRODUCT_RELATION_CONFIRMED`, `DUPLICATE_OBSERVED`, `REMEDIATION_CONFIRMED` и
`CATALOG_REVIEWED`. Изменение требует нового event ID и подписи.

Категории: SPAM, DUPLICATE, FAKE_PRODUCT, MALICIOUS_CONTENT, FAKE_REVIEWS, IMPERSONATION,
FRAUDULENT_METADATA, OTHER. NEW/UNDER_REVIEW не влияют на limits/catalog. REJECTED не
создаёт нарушения. DISPUTED сохраняет историю. CONFIRMED влияет только после локального
V3 (две independent reviewer groups) или V4 (собственное reproducible proof) adjudication.
Одна жалоба или большинство ключей не являются блокировкой. Повтор группы за 7 дней имеет
вес ≤0.1 и не создаёт новый incident.

Actor identity и key epoch проверяются как в verification v2; для rotated verifier требуется
прежняя rotation chain. Событие ≤64 KiB, response ≤64, ≤8 события actor за sync, timestamp
с допустимым clock skew. До SQLite проверяются signature/event ID/subject. Недоверенные
источники можно исключить локально; полученное событие — evidence, не факт.

## P2P

`/growl/verification/1` расширяется `PublishAntiSpamEvent` и
`GetAntiSpamEvents(subject_id, after_event_id, limit)`. Нового центрального сервиса и отдельного
transport нет. События кэшируются по event ID и синхронизируются после подключения. Подпись и
лимиты проверяются до сохранения. Каталог применяет события только через локальную policy.

## Накрутки и Sybil

- Event ID и signature исключают повторный учёт.
- Publisher/Verifier stable IDs не доказывают независимость; evidence groups используют те же
  связи, что и reputation model: shared actor/payout, signed links, repeated reports/reviews,
  coordinated bursts и self-confirmations.
- IP/одна сеть не является доказательством связи. Один кошелёк/Peer ID/key не является
  доказательством независимости или зависимости.
- Сырые downloads/reviews/publications не повышают tier. Нужны independent evidence groups,
  verified interactions и clean history. Положительные события имеют diminishing weight.
- Массовые жалобы группы не повышают incident weight и не вызывают автоматический карантин.

## UI

Publish dialog показывает tier, active count, remaining limits и причину отказа/cooldown.
Card показывает catalog status и короткую причину duplicate/visibility. Отдельный Anti-Spam
раздел содержит complaint categories, relation confirmation, local review/dispute, history и
config. Хеши и cluster IDs нужны только в detailed evidence, а не в основной карточке.

## Тесты

Проверяются base/established/restricted/restored limits, exact/package/metadata duplicates,
fork/title-only false positives, event dedup/signatures, fake reviews/Sybil groups, mass
complaints, catalog locality, quarantine exclusion, disabled central dependency, P2P sync и
все прежние regression tests.

## Известные ограничения

Локальная система не гарантирует определение одного человека за несколькими ключами и не
может доказать фактический запуск внешнего сканера без reproducible challenge. Ограничения
не останавливают ручную раздачу файлов вне Growl или публикацию старой версией клиента.
Это защита каталога и проверяемых данных, а не полная сетевая цензура.
