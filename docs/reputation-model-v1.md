# Growl Publisher & Verifier Reputation v1 — модель для согласования

Статус: **архитектурное предложение, не реализация**. До подтверждения модели не
изменяются crates, P2P protocol, SQLite или UI.

## 1. Принципы

- Репутация локальна и вычисляется из подписанных, проверяемых событий. Разные клиенты
  могут получить разные результаты из-за набора данных и локальной trust policy.
- Репутация не разрешает и не запрещает публикацию, не заменяет Game Verification и не
  гарантирует безопасность конкретного релиза.
- Publisher Reputation и Verifier Reputation отдельны. Рейтинг игры, рейтинг издателя и
  рейтинг проверяющего также не смешиваются.
- Новый участник получает `NEW / INSUFFICIENT_DATA`, а не отрицательную оценку.
- Нет обязательной единой цифры. UI показывает компоненты, confidence, evidence groups,
  incidents и источники. Решение пользователя никогда не определяется только score.
- Подпись доказывает авторство, но не истинность содержимого. Это ограничение явно
  учитывается в evidence levels.

## 2. Что уже можно использовать

| Существующее доказательство | Использование | Ограничение |
|---|---|---|
| Signed Publisher Profile и release, `release_id`, `previous_release_id` | Identity continuity, valid releases, update chain | `previous_release_id` пока обычно `None`; отсутствие цепочки не считается ошибкой задним числом |
| Verifier profile, epoch, dual-signed rotation, revocation | Verifier continuity и key history | Rotation не доказывает качество отчётов |
| Verification Report v2, tool/database versions, checked files, timestamps | Report validity, specialization, reproducibility candidates | Не доказывает фактический запуск инструмента |
| Structural/static/malware outcomes | Release security history и verifier consistency | WARNING/эвристика не является подтверждённой угрозой |
| Confirmed payment + product + seller + transaction | Purchase evidence | Сумма TON не влияет на score; адрес покупателя не публикуется |
| DownloadSummary + chunk/Merkle verification | Completed interaction | Само скачивание почти ничего не доказывает о качестве |
| `reportRoot`, transfer attestations, related-account fraud findings | Interaction evidence и связанные группы | Buyer signatures не доказывают физическую передачу |
| Local trust lists и feedback | Локальная policy и локальная история | Прежний local feedback не становится глобальным подтверждением |
| EICAR и safe clean fixture | Воспроизводимый verifier challenge | Нужен отдельный signed challenge, а не просто заявление |

## 3. Модуль и события

Предлагаемый `growl-reputation` не дублирует release/report formats. Он хранит ссылки на
существующие доказательства и добавляет только новые типы событий.

### `growl.reputation-event.v1`

```json
{
  "schema": "growl.reputation-event.v1",
  "event_id": "<sha256 canonical payload>",
  "subject": { "kind": "PUBLISHER", "id": "growl:ed25519:…" },
  "actor": {
    "kind": "REVIEWER",
    "id": "growl:reviewer:ed25519:…",
    "public_key": "<64 hex>"
  },
  "event_type": "REVIEW_SUBMITTED",
  "related_release_id": "<optional 64 hex>",
  "related_event_id": "<optional 64 hex>",
  "timestamp_ms": 1760000000000,
  "evidence": [
    { "kind": "PURCHASE_COMMITMENT", "hash": "<64 hex>" },
    { "kind": "VERIFICATION_REPORT", "hash": "<report_id>" }
  ],
  "payload": { "rating": 4, "text": "Optional bounded text" },
  "algorithm": "Ed25519",
  "signature": "<128 hex>"
}
```

Canonical bytes — typed struct через `serde_json::to_vec` с domain separator
`growl.reputation-event.v1\0`. `event_id = SHA256(canonical payload)`, поэтому изменение
создаёт новый event, а повторная публикация идемпотентна. Timestamp не может быть более
чем на 10 минут в будущем; старые события помечаются stale, а не удаляются.

Типы:

- `PURCHASE_CONFIRMED`, `DOWNLOAD_INTEGRITY_CONFIRMED`;
- `REVIEW_SUBMITTED`, `REVIEW_RESPONSE`, `REVIEW_DISPUTED`;
- `COMPLAINT_SUBMITTED`, `COMPLAINT_REVIEWED`, `COMPLAINT_DISPUTED`;
- `REMEDIATION_CONFIRMED`;
- `VERIFIER_CHALLENGE_RESULT`, `REPORT_CONFIRMED`, `REPORT_DISPUTED`;
- `IDENTITY_LINK_OBSERVED`, `EXTERNAL_RESOURCE_ATTESTED`;
- локальные `LOCAL_TRUST_CHANGED` не публикуются.

Release/report/payment evidence передаётся по hash/reference. Полные игровые файлы,
wallet addresses, IP addresses, profile names и личные данные не включаются.

## 4. Evidence levels и независимость

Каждое событие получает максимальный уровень своего доказательства (не сумму уровней):

| Level | Вес `v` | Примеры |
|---|---:|---|
| V0 — assertion | 0.05 | отзыв/жалоба без подтверждённого взаимодействия |
| V1 — signed action | 0.20 | подписанный release/report, signed purchase commitment |
| V2 — verified interaction | 0.50 | confirmed purchase + полная integrity проверка, independent corroboration |
| V3 — accepted adjudication | 0.80 | confirmed incident двумя независимыми reviewer groups или одной accepted reproducible review |
| V4 — reproducible evidence | 1.00 | локально повторённый scan, EICAR/clean challenge с теми же hashes |

Эти веса не являются голосами. Они ограничивают вклад доказательства в насыщающие функции.

Для каждого actor вычисляется `independence_group` по стабильному genesis ID и доказанным
связям. Разные ключи одной группы не независимы. Признаки связи:

- один actor/publisher, self-report или self-purchase;
- общий payout account или уже обнаруженные related-account findings;
- signed `IDENTITY_LINK_OBSERVED`;
- идентичные report payloads, одинаковые ошибки, повторяющиеся timestamps/patterns;
- скоординированная серия взаимных положительных оценок.

Автоматические признаки создают только `suspected_link`, не доказательство сговора. Пользователь
видит причину и может принять/отклонить группировку локально.

Первая единица evidence группы имеет independence weight `i=1`, последующие — `i=0.1`.
Для каждого release/check/group учитывается максимум одно основное подтверждение; остальные
остаются в истории, но не повышают coverage. Одна группа может создать не более одной
положительной оценки publisher за 30 дней и одной жалобы за 7 дней.

## 5. Общая математическая модель

Обозначения:

- `p(x;k) = 1 - exp(-x/k)` — насыщение от 0 до 1, `P(x;k)=100p(x;k)`.
- `f(age;H) = 2^(-age/H)` — half-life. Положительная история: publisher 180 дней,
  verifier 120 дней. Для incidents `max(0.25, f(age;730))`: история не исчезает.
- `l` — local policy weight: blocked 0, unknown 0.5, trusted 1, reproducible own check 1.
  Отключённые reviews имеют `l=0`. Изменения policy не меняют подписанные данные.
- `w = v · i · f · l` — effective event weight.
- `G` — число независимых evidence groups, повтор группы добавляет максимум 0.1.

Все `N_*` ниже — суммы effective weights, а не сырые количества записей. Это важно:
сырое число скачиваний, отзывов или отчётов нигде в формулы не подставляется.

### Confidence

Пусть `E` — сумма положительных effective weights, `A` — возраст последнего evidence в днях:

```
D = 1 - exp(-G / 3)
Q = E / (E + 4)
R = 0.5 + 0.5 · 2^(-A / 90)
confidence = D · (0.5 + 0.5Q) · R
```

`confidence ∈ [0,1]`. Знаменатель 4 не даёт одному событию создать полную уверенность.
Три группы в D нужны для независимого coverage, 90 дней в R — для видимого устаревания.

`NEW / INSUFFICIENT_DATA` устанавливается, если любое из условий истинно:

- `G < 2`;
- `confidence < 0.25`;
- нет хотя бы одного события уровня V2+.

Тысячи событий одной группы дают `G≈1.1`, поэтому не создают ни высокий score, ни confidence.

## 6. Publisher Reputation

### 6.1 Identity Trust

```
A = 100 · (1 - exp(-identity_age_days / 365))
I = 0.30·valid_signatures
  + 0.25·valid_release_chain
  + 0.15·rotation_health
  + 0.15·external_attestation
  + 0.15·A
```

Все компоненты 0..100. Коэффициенты отражают: сначала криптографическую целостность,
затем историю ключей, внешние attestation и лишь затем возраст. Возраст даёт максимум 15%
и не создаёт репутацию без действий. При отсутствии внешней attestation её вклад показывается
как `UNKNOWN`, а не как ноль; итоговая цифра не обязательна.

### 6.2 Release Reliability

```
R = 0.45·P(N_structural_ok;12)
  + 0.25·P(N_valid_update_chains;8)
  + 0.20·P(N_integrity_ok;12)
  + 0.10·P(N_complete_metadata;8)
```

Structural reliability имеет наибольший вес. Насыщения 8–12 требуют истории, а не одного
релиза. Пока `previous_release_id` отсутствует, update-chain компонент `UNKNOWN`, а не
штрафуется.

### 6.3 Security History

```
B = Σ(35·w_confirmed_malicious) + Σ(10·w_other_confirmed_incident)
Clean = P(N_clean_releases;10)
S = max(0, min(Clean, 100 - min(90, B)))
```

Полная подтверждённая угроза снижает cap на 35, другой confirmed incident — на 10.
WARNING, heuristic suspicion, SCAN_FAILED и отклонённая жалоба не входят в B. Большое
число положительных отзывов не убирает cap.

### 6.4 Community Feedback

Для review rating 1..5:

```
positive = max(rating - 3, 0) / 2
negative = max(3 - rating, 0) / 2
C = clamp(100 · (0.5 + 0.5·(p(N_positive;8) - p(N_negative;8))), 0, 100)
```

`N_positive/N_negative` суммируют только effective weights. Self-purchase и связанная
покупка имеют вес 0. Без confirmed interaction вес не выше V0. Одна покупка даёт не более
одного review. Неподтверждённая жалоба в `N_negative` не входит. Отключение reviews
показывает `DISABLED`, а не нейтральные 50 как доказанный рейтинг.

### 6.5 Incident History

```
H = clamp(100 - min(80, B) + 20·p(N_remediated_incidents;2), 0, 100)
```

Подтверждённые incidents не удаляются. Remediation восстанавливает максимум 20 и требует
нового release и независимого подтверждения исправления. Это позволяет восстановление, но
не стирание прошлого.

### Publisher status вместо обязательного общего score

- `NEW / INSUFFICIENT_DATA` — общее правило из раздела 5;
- `INCIDENT` — `B ≥ 35`;
- `AT_RISK` — `B ≥ 10`;
- `DEVELOPING` — достаточно данных, но нет устойчивой истории;
- `ESTABLISHED` — `confidence ≥ 0.65`, `R ≥ 60`, `S ≥ 60`, `B = 0`.

UI может показать все пять компонентов отдельно, без вычисления среднего.

## 7. Verifier Reputation

Качество считается отдельно для каждой специализации `s`:
`ANTIVIRUS`, `STATIC_ANALYSIS`, `STRUCTURAL`, `SANDBOX`, `INTEGRITY`.

### 7.1 Verification Quality

```
Q_s = 0.30·P(N_valid_reports_s;16)
    + 0.30·P(N_independently_confirmed_s;8)
    + 0.25·P(N_reproducible_challenges_s;4)
    + 0.15·P(N_current_tools_s;4)
```

Valid signed reports имеют ограниченный вклад; independent confirmation и воспроизводимые
challenges — больший. EICAR/clean fixtures используют те же hashes и expected outcome.
Несовпадение без повторной проверки автоматически не делает отчёт ошибкой.
`N_current_tools`: database age ≤30 дней имеет weight 1, 31–90 дней — 0.5, >90 дней —
только stale marker без положительного вклада. Самозаявленная версия имеет максимум V1;
V2+ присваивается только после corroboration или reproducible challenge.

### 7.2 Report Reliability

```
RR = 100 · (N_valid + 2) / (N_valid + N_confirmed_error + 2·N_forged + 4)
```

При отсутствии данных показывается `NEW`, а не формальные 50. Forged/invalid report имеет
двойной вес ошибки и не входит в `N_valid`. Подтверждённые конфликты считаются ошибкой
только после review/reproduction, а не из-за расхождения с большинством.

### 7.3 Tool Coverage

```
D = supported_specializations_with_V2_evidence / 5
J = mean_s p(N_valid_reports_s;6)
T = 100 · (0.4·D + 0.6·J)
```

Массовые однотипные отчёты не создают высокое общее coverage. Специализация и `Q_s`
остаются видимыми отдельно, поэтому сильный structural verifier не выглядит sandbox expert.

### 7.4 Consistency

```
K = 0.45·P(N_independent_corroborations;8)
  + 0.35·P(N_repeatable_results;6)
  + 0.20·P(N_non_contradictory_results;8)
```

Corroboration учитывается только между разными independence groups. Повторы одного отчёта,
self-confirmation и связанные ключи не входят в N.

### 7.5 Incident History

```
Bv = Σ(40·w_false_positive)
   + Σ(30·w_false_negative)
   + Σ(60·w_fabricated_report)
   + Σ(20·w_misleading_stale_report)
Hv = clamp(100 - min(80, Bv) + 20·p(N_remediation;2), 0, 100)
```

Fabrication тяжелее ошибки. `REPORT_DISPUTED` не является ошибкой до подтверждения.

Verifier statuses: `NEW` по общему правилу; `INCIDENT` при `Bv ≥ 30`; `AT_RISK` при
`Bv ≥ 10`; `DEVELOPING` при достаточном объёме данных; `ESTABLISHED` только при
`confidence ≥ 0.65`, `RR ≥ 70`, `T ≥ 40`, `Hv ≥ 60` и `Bv = 0`. Компоненты `Q_s`, `RR`,
`T`, `K`, `Hv` показываются отдельно.

## 8. Жалобы, отзывы и споры

Жалоба проходит `NEW → UNDER_REVIEW → CONFIRMED | REJECTED`, параллельно возможна
`DISPUTED`. NEW/UNDER_REVIEW не меняют score. CONFIRMED влияет только при V3/V4,
REJECTED не влияет. DISPUTED не стирает событие и не даёт одновременно positive и negative
вес; окончательное решение ссылается на предыдущий event.

Локальное подтверждение incident возможно через:

- один V4 reproducible proof, принятый этим клиентом; или
- две разные independence groups с V3 review, принятые локальной policy.

Это локальный статус доказательства, а не глобальный verdict одного участника. Publisher
может подписать response/dispute. Remediation добавляет новый event и новый release, старая
история остаётся доступной.

Purchase proof содержит `purchase_id`, product/root hash, transaction/report commitment и
подпись buyer interaction key, но не wallet address. Публикация tx hash имеет privacy cost:
он может связывать покупку с публичной цепочкой, поэтому передаётся только необходимый
commitment, а не адреса и не список покупок. Self/linked purchases исключаются.

## 9. Анти-Sybil ограничения

1. Положительные компоненты насыщаются; инциденты имеют больший вес, чем отзывы.
2. Одна independence group = одно основное подтверждение; остальные имеют вес ≤0.1.
3. Self-purchase, self-review, self-confirmation не повышают score.
4. Download без purchase/verified interaction имеет максимум V1 и не повышает Community.
5. Один buyer-publisher даёт одно положительное interaction за 30 дней и один review/purchase.
6. Одна группа не создаёт более одной жалобы за 7 дней; NEW жалоба не влияет на score.
7. Тысячи новых IDs не повышают G без независимых evidence groups.
8. Подтверждённая угроза не перекрывается отзывами, покупками или количеством скачиваний.
9. Подозрение не приравнивается к угрозе; ошибка сканера не является инцидентом издателя.
10. Связанные IDs и coordinated bursts отображаются как suspicion signals, не как
    автоматически доказанный сговор. Полного решения Sybil нет.

Экономические депозиты не предлагаются: они несовместимы с бесплатным участием инди.

## 10. SQLite и P2P

Новые таблицы после согласования:

- `reputation_events(event_id PK, subject_id, actor_id, event_type, related_release_id,
  timestamp_ms, evidence_hash, payload_json, signature, schema_version)`;
- `reputation_event_sources(event_id, source_peer, first_seen_ms, last_seen_ms)`;
- `reputation_links(group_id, verifier_or_publisher_id, evidence_event_id, status)`;
- `reputation_local_policy(subject_id, policy_json)` — никогда не синхронизируется;
- `reputation_sync_cursor(subject_id, event_id)`.

Предлагается расширить `/growl/verification/1` сообщениями `PublishReputationEvent` и
`GetReputationEvents(subject_id, after_event_id, limit)`, не меняя release/report protocol.
Лимиты: 1 MiB/event, 64 events/response, 256/subject sync, per-actor rate limits и дедупликация
по event_id. Подпись и evidence references проверяются до сохранения. Недоступность peer
не отменяет локальный расчёт.

Старые записи преобразуются в local derived evidence с deterministic
`legacy:<native-type>:<native-id>` IDs. Они не получают автоматически независимый статус и
не рассылаются массово по сети. Прежний `verification_feedback` остаётся local-only.

## 11. UI

Publisher: пять компонентов, `NEW` при недостатке данных, confidence, age, releases, incidents,
remediations, external attestation, evidence groups и история причин. Игра имеет отдельный
rating/release verification, не смешанный с publisher.

Verifier: `Q_s` по специализациям, report reliability, coverage, consistency, incidents,
self-reported vs reproducible tools, confirmed errors, доля reports с V2+ evidence.

Reviews: отметка confirmed interaction, publisher response, dispute, отсутствие личных данных.
Local policy: отключение reviews, only confirmed incidents, trusted/blocked sources и
объяснение расхождения с другими клиентами. Неизменяемая история изменений score доступна
через список событий, а не через непрозрачную итоговую цифру.

## 12. Тестовая модель

До реализации согласуются property tests и integration tests:

1. Нет событий → NEW, confidence 0, без отрицательной оценки.
2. Реальные V2/V4 события повышают компоненты и confidence постепенно.
3. Self-purchase/self-confirmation не меняет score.
4. 1000 reviews одной группы дают G≈1.1 и не создают Established.
5. NEW жалоба не меняет B; confirmed malicious устанавливает cap, отзывы его не убирают.
6. Remediation улучшает H, но не удаляет incident.
7. Valid verifier reports растут Q_s; forged reports повышают только Bv/incident history.
8. Разные ключи одной группы не считаются corroboration.
9. Дубликат event_id идемпотентен; изменённый payload требует нового event_id/signature.
10. Stale evidence уменьшает R, но остаётся в истории; incident имеет floor 0.25.
11. Local policy меняет результат, не меняя хранящиеся events.
12. Два P2P-узла получают одинаковые events и могут вычислить одинаковый результат при
    одинаковой policy; отключение peer не удаляет кэш.
13. Все прежние Publisher Identity, Game Verification, P2P и TON tests остаются зелёными.

Дополнительные свойства: монотонность p, ограниченность всех scores 0..100, отсутствие NaN
при нулевых данных, нечувствительность к порядку событий, детерминированность после сортировки.

## 13. Последовательность после согласования

1. `growl-reputation`: signed events, evidence levels, dedup, local model и property tests.
2. SQLite projection и legacy migration, затем P2P sync с лимитами.
3. Publisher/Verifier profiles и complaints/reviews/remediation UI.
4. EICAR/clean challenges, independence groups и двухузловые integration tests.

Критический критерий: сначала должны совпадать ожидаемые результаты формул на тестовых
наборах. До согласования коэффициентов и evidence levels реализация не начинается.
