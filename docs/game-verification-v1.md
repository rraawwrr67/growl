# Growl Game Verification v1

## Границы этапа

Publisher Identity и release ID не меняются. Подпись издателя доказывает происхождение,
а Game Verification описывает конкретные байты конкретного релиза. Отсутствие обнаружений
не является гарантией безопасности. Использование ИИ не входит в правила блокировки.

Реализуются локальные Structural/Static scanners, подключаемые Malware engines, ClamAV
adapter, подписанные отчёты, повторное сканирование, отдельные статусы и карантин. Sandbox
имеет только интерфейс и честный NOT_SCANNED без настроенного внешнего изолированного
провайдера. Неизвестный код scanner не запускает.

## Поток

`Publish/Download → signature + chunk integrity → bounded structural scan → static scan →
configured malware engines → signed reports → install only when policy permits → manual launch`.
После скачивания автоматический запуск отсутствует. Отсутствие ClamAV даёт SCAN_FAILED для
malware и не даёт общий VERIFIED, но не ломает публикацию или P2P. Structural MALICIOUS /
SUSPICIOUS / SCAN_FAILED и подтверждённый MALICIOUS любого компонента запрещают установку.
WARNING и недоступность необязательного внешнего инструмента оставляют установку возможной
с видимым предупреждением. Для общего VERIFIED нужны успешные Structural, Static и все
настроенные Malware engines; Sandbox в общий статус не подменяется успешным результатом.

## Модульность

Новый crate `crates/growl-verification`:

- `structural`: ZIP paths, traversal/ZIP Slip, symlinks, encrypted/corrupt entries, file
  counts/sizes, total unpacked bytes, compression ratio, nested archives (без рекурсивной
  распаковки), entry point, product type, declared platforms, SHA-256 каждого entry.
- `static_analysis`: ограниченное чтение scripts/executables, сочетания download+execute,
  destructive commands и автозапуск. Отдельный системный API или executable не является
  основанием для MALICIOUS.
- `malware`: object-safe `MalwareEngine` interface для файлов/пакетов, tool и database
  versions, detections и errors. `ClamAvEngine` вызывает локальный `clamscan`; коды 0/1/>1
  означают clean/detection/error. Другие движки добавляются без изменения orchestrator.
- `sandbox`: `SandboxVerifier` interface. Реализация обязана выполнять код вне основной
  системы; отсутствие реализации — NOT_SCANNED.
- `report`: версионированный подписанный отчёт и проверка привязки к manifest.
- `engine`: независимое выполнение компонентов, приоритет MALICIOUS и сборка summary.

Сканирование выполняется в `spawn_blocking`, а не в UI thread. Ошибка одного engine
сохраняется в его собственном результате и не отменяет остальные проверки.

## Подписанные декларации платформы

Manifest получает backward-compatible optional `product_type` и `platforms`. Новая desktop
game publication записывает `product_type="game"` и текущую платформу (`windows`, `macos`
или `linux`). Эти поля автоматически покрываются существующей release signature; алгоритм
release ID не меняется. Старые manifests не содержат полей и проверяются как legacy game
packages для текущей платформы.

## Отчёт `growl.game-verification-report.v1`

Отчёт содержит:

- `report_id`, `root_hash`, optional `release_id` и `publisher_id`;
- `manifest_hash = SHA256(serde_json::to_vec(manifest))`;
- массив checked files: относительный path, size, SHA-256, file kind, executable flag;
- `check_type`: STRUCTURAL, MALWARE, STATIC_ANALYSIS или SANDBOX;
- verifier Peer ID и libp2p protobuf public key;
- tool name/version и optional malware database version;
- checked_at_ms, NOT_SCANNED / SCANNING / VERIFIED / WARNING / SUSPICIOUS / MALICIOUS /
  SCAN_FAILED, findings и optional tool error;
- `report_id = SHA256(domain + canonical payload)` и Ed25519 signature.

Canonical payload — typed struct через `serde_json::to_vec`, domain separator
`growl.game-verification-report.v1\0`. Подпись создаётся существующим persistent P2P node
identity; нового секретного ключа и центральной регистрации проверяющего нет. Verification
проверяет подпись, соответствие public key verifier Peer ID, report ID и все subject fields.
Имя инструмента или verifier ID без действительной подписи ничего не доказывает. Доверие к
конкретным проверяющим и репутация — следующий этап.

Отчёты применяются только при совпадении manifest hash, root hash, release ID и Publisher
ID. При повторном сканировании payload снова проверяется по chunk hashes; изменение байта
даёт SCAN_FAILED и не позволяет переиспользовать старый результат для нового содержимого.
История отчётов сохраняется, summary использует последний результат каждого verifier/tool.

## Локальное хранение и независимые узлы

Новая SQLite таблица хранит signed JSON каждого отчёта и отдельные summary columns. Единой
базы игр нет: это локальное состояние одного Growl client. Другой узел может передать тот же
JSON в будущем P2P verification protocol и независимо проверить подпись и subject. Текущий
exchange protocol не меняется.

Карантин — локальная таблица и перемещение установленного каталога из `library` в
`quarantine`; запуск и установка заблокированы. Подтверждённая угроза может поместить уже
установленную игру в карантин при повторном сканировании. Ложное срабатывание можно
оспорить в следующем этапе подписанным review; сейчас пользователь видит исходный отчёт и
может повторить проверку другим набором локальных engines.

## UI

Основная карточка показывает короткие независимые статусы signature, structure, malware,
static, sandbox и дату последней проверки. Отдельный диалог содержит tool/database versions,
verifier origin, findings, checked files summary и полные signed reports, повторное
сканирование и карантин. SCANNING локальный и не подменяет сохранённый signed отчёт.
