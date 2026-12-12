# Прямое подключение TON-кошельков из Tauri на macOS

Дата исследования: 2026-11-29.

Предмет: нативные **Tonkeeper Desktop** и **MyTonWallet Desktop / My Wallet Desktop**, запускаемые из Growl на Tauri, без QR и без TON Connect.

## Краткий вывод

**Технически подтверждённого способа прямого подключения Growl к нативным Tonkeeper Desktop или MyTonWallet Desktop без TON Connect сейчас не найдено.**

Оба кошелька умеют открываться операционной системой по зарегистрированным URL-схемам. Однако это обеспечивает только запуск приложения и передачу команды или TON Connect-ссылки. В исследованных официальных исходниках не найден публичный локальный API, который позволил бы Growl:

1. передать одноразовый challenge;
2. получить подтверждение пользователя в реальном кошельке;
3. получить обратно адрес, публичный ключ, `walletStateInit` и подпись TON Proof;
4. проверить результат существующим Rust-кодом.

Следовательно, **новую реализацию начинать нельзя**: успешное подключение нельзя было бы подтвердить честно. Текущую TON Connect-реализацию и проверку TON Proof следует сохранить без изменений.

Это вывод по официальным исходникам и спецификациям, а не результат живого end-to-end теста. Реальные desktop-кошельки на этом компьютере в рамках исследования не запускались.

## Метод и зафиксированные версии

Проверены официальные desktop-сборки, спецификации TON Connect и исходники кошельков:

- Tonkeeper Desktop: <https://tonkeeper.com/desktop>;
- репозиторий `tonkeeper/tonkeeper-web`, commit `a3e4ee7e2d0b8a15cc958fe681b89b80c18a41c9`;
- MyTonWallet / My Wallet Desktop: <https://get.mytonwallet.io/desktop>;
- репозиторий `mytonwallet-org/mytonwallet`, commit `5aae2557165e567da7a6a24768ac67420dff4529`.

Оба приложения используют Electron. Их внутренние Electron IPC-каналы доступны собственному renderer/main-процессу кошелька и не являются публичным межпроцессным API для Tauri.

## Что считается прямым подключением

Для задачи Growl недостаточно открыть окно кошелька или узнать, что `.app` установлен. Нужен проверяемый протокол:

`Growl → challenge → кошелёк → подтверждение пользователя → ответ с доказательством → Rust TON Proof verifier`.

Приватные ключи и seed-фразы должны оставаться в кошельке. Ручной ввод адреса, чтение файлов кошелька и автоматическое нажатие кнопок не являются таким протоколом.

## Есть ли общий стандарт без TON Connect

**Общий поддерживаемый стандарт обнаружения нативных desktop-кошельков TON и запроса у них подписи без TON Connect не найден и не подтверждён.**

В официальной модели TON Connect определены два стандартных транспорта:

- **HTTP Bridge** — для внешних приложений и взаимодействия между устройствами;
- **JS Bridge** — для браузерного расширения или wallet webview через `window.<key>.tonconnect`.

`wallets-list` описывает возможности и ссылки кошельков. Это не системный API macOS для обнаружения установленных приложений и не канал подписи.

Схемы `tc://`, `tonkeeper-tc://` и `mytonwallet-tc://` являются deeplink-способом запустить **TON Connect flow**, а не альтернативным протоколом без TON Connect.

Источники:

- [TON Connect: основные концепции](https://docs.ton.org/applications/ton-connect/core-concepts);
- [TON Connect Bridge specification](https://github.com/ton-blockchain/ton-connect/blob/main/spec/bridge.md);
- [TON Connect protocol specification](https://github.com/ton-blockchain/ton-connect/blob/main/spec/connect.md);
- [TON Connect deeplinks](https://github.com/ton-blockchain/ton-connect/blob/main/spec/deeplinks.md).

## Таблица совместимости

| Кошелёк | Нативный macOS app | Обнаружение / открытие без TON Connect | Подпись владения без TON Connect | Локальный ответ в Growl | Совместимость с Rust TON Proof | Итог |
|---|---|---|---|---|---|---|
| Tonkeeper Desktop | Да, Electron | Возможно открытие через URL-схемы; наличие обработчика можно проверить средствами macOS | Публичный standalone API не найден; `ton_proof` формируется внутри TON Connect flow | Для standalone proof не найден; TON Connect-ответы уходят через HTTP Bridge | Сам стандартный `ton_proof` совместим, но без TON Connect его получить не подтверждено | **Прямое подключение без TON Connect не подтверждено** |
| MyTonWallet Desktop / My Wallet | Да, Electron | Возможно открытие через `ton`, `tc`, `mytonwallet-tc`, `mtw`, `mw`; есть собственные UI-команды | Команд `connect`, `sign`, `proof` для стороннего desktop-приложения не найдено | `ret` только возвращает пользователя по URL; proof передаётся через TON Connect Bridge | TON Connect-ответ содержит address, publicKey и `walletStateInit`; альтернативный локальный транспорт не найден | **Прямое подключение без TON Connect не подтверждено** |

«Не подтверждено» здесь означает отсутствие документированного и реально реализованного публичного интерфейса в проверенных источниках. Это не утверждение, что разработчик кошелька теоретически никогда не сможет добавить отдельный проприетарный API.

## Tonkeeper Desktop

### Что реально доступно

Desktop-приложение регистрирует схемы:

- `ton`;
- `tc`;
- `tonkeeper`;
- `tonkeeper-tc`;
- `tonkeeper-pro`;
- `tonkeeper-pro-tc`;
- `wc`.

На macOS событие `open-url` передаёт URL в renderer Tonkeeper как событие `tc`. Это подтверждает возможность **открыть приложение и передать ссылку**, но не наличие локального signing RPC.

`DeepLink.tsx` направляет ссылки в общий обработчик deeplink. Подтверждение TON Connect-подключения завершается через `useCompleteHttpConnection`, а ответы на запросы — через `useTonConnectHttpResponseMutation`. Desktop main-процесс также запускает `TonConnectSSE` и передаёт входящие запросы собственному окну.

### Что это означает для Growl

- Прямое открытие Tonkeeper из Tauri технически возможно через зарегистрированную схему.
- `ton://transfer/...` и `tonkeeper://transfer/...` открывают сценарий перевода. Это будущая оплата, а не доказательство владения адресом.
- Документированного deeplink вида «подпиши challenge и верни TON Proof локально» не найдено.
- Найденный `signData` относится к TON Connect sign-data protocol. Он имеет другой формат и не должен молча подставляться в существующий TON Proof verifier.
- Keychain, Touch ID и IPC в Tonkeeper обслуживают собственное приложение. Growl не должен вызывать их для доступа к секретам или обхода пользовательского интерфейса кошелька.

### Инфраструктура и ограничения

Без TON Connect внешняя инфраструктура для прямого подключения не нужна, но и само подключение с доказательством владения сейчас недоступно. В поддерживаемом desktop TON Connect flow используются bridge/HTTP transport и публичный Manifest.

Источники по зафиксированному commit:

- [protocol.ts](https://github.com/tonkeeper/tonkeeper-web/blob/a3e4ee7e2d0b8a15cc958fe681b89b80c18a41c9/apps/desktop/src/electron/protocol.ts);
- [DeepLink.tsx](https://github.com/tonkeeper/tonkeeper-web/blob/a3e4ee7e2d0b8a15cc958fe681b89b80c18a41c9/apps/desktop/src/app/components/DeepLink.tsx);
- [TonConnectSubscription.tsx](https://github.com/tonkeeper/tonkeeper-web/blob/a3e4ee7e2d0b8a15cc958fe681b89b80c18a41c9/apps/desktop/src/app/components/TonConnectSubscription.tsx);
- [background.ts](https://github.com/tonkeeper/tonkeeper-web/blob/a3e4ee7e2d0b8a15cc958fe681b89b80c18a41c9/apps/desktop/src/electron/background.ts);
- [sseEvetns.ts](https://github.com/tonkeeper/tonkeeper-web/blob/a3e4ee7e2d0b8a15cc958fe681b89b80c18a41c9/apps/desktop/src/electron/sseEvetns.ts);
- [useDeeplinkHandlers.ts](https://github.com/tonkeeper/tonkeeper-web/blob/a3e4ee7e2d0b8a15cc958fe681b89b80c18a41c9/packages/uikit/src/hooks/deeplinks/useDeeplinkHandlers.ts);
- [signService.ts](https://github.com/tonkeeper/tonkeeper-web/blob/a3e4ee7e2d0b8a15cc958fe681b89b80c18a41c9/packages/core/src/service/tonConnect/signService.ts);
- [Tonkeeper Wallet API](https://github.com/tonkeeper/wallet-api).

## MyTonWallet Desktop / My Wallet

### Что реально доступно

Приложение регистрирует `ton`, `tc`, `mytonwallet-tc`, `mtw`, `mw` и собственные WalletConnect-схемы. Последние для Growl не рассматриваются: WalletConnect добавлять запрещено и для этой задачи не требуется.

macOS `open-url` передаёт deeplink в renderer. Собственные команды включают `transfer`, `send`, `swap`, `buy`, `stake`, `receive`, `view`, `token`, `tx`, `nft`, `settings` и другие UI-действия. В проверенном обработчике нет standalone-команд `connect`, `sign` или `proof` с локальным ответом стороннему приложению.

Примеры ограничений:

- `mtw://view` открывает просмотр адреса и ничего не доказывает;
- `ton://` и `mtw://send` инициируют перевод, а не авторизацию;
- `mytonwallet-tc://` запускает TON Connect, а не обходит его.

### Как проходит подтверждение в TON Connect

В адаптере TON Connect `handleDeepLink()`:

1. разбирает параметры `v`, `id`, `r`, `ret`;
2. создаёт NaCl keypair и параметры SSE;
3. вызывает `connect(... transport: 'sse' ...)`;
4. после подтверждения пользователя отправляет результат через `sendMessage(...)`;
5. открывает SSE `EventSource` для последующих сообщений.

В исследованной версии задан внешний адрес:

`https://tonconnectbridge.mytonwallet.org/bridge/`.

Параметр `ret` служит для возврата пользователя по URL. Сам `ConnectEvent` и TON Proof через него не передаются. Manifest загружается по `manifestUrl`; при недоступности возникает `ManifestContentError`.

TON Connect-ответ `ton_addr` содержит address, publicKey и `walletStateInit`, а `ton_proof` формируется по `ton-proof-item-v2/`. Поэтому существующая Rust-проверка может использовать такой стандартный ответ, но это не является новым прямым транспортом.

`signData` реализован отдельно и использует другой формат подписи. Заменять им `ton_proof` без изменения протокола и верификатора нельзя.

### Инфраструктура и ограничения

Для нативного desktop-приложения найденный подтверждённый сценарий авторизации использует внешний TON Connect Bridge и публичный HTTPS Manifest. Локальный Manifest не заменяет его: кошелёк должен загрузить metadata по URL в рамках протокола.

Источники по зафиксированному commit:

- [deeplink.ts](https://github.com/mytonwallet-org/mytonwallet/blob/5aae2557165e567da7a6a24768ac67420dff4529/src/electron/deeplink.ts);
- [обработчик deeplink](https://github.com/mytonwallet-org/mytonwallet/blob/5aae2557165e567da7a6a24768ac67420dff4529/src/util/deeplink/index.ts);
- [константы deeplink](https://github.com/mytonwallet-org/mytonwallet/blob/5aae2557165e567da7a6a24768ac67420dff4529/src/util/deeplink/constants.ts);
- [TON Connect adapter](https://github.com/mytonwallet-org/mytonwallet/blob/5aae2557165e567da7a6a24768ac67420dff4529/src/api/dappProtocols/adapters/tonConnect/index.ts);
- [TON Connect signing](https://github.com/mytonwallet-org/mytonwallet/blob/5aae2557165e567da7a6a24768ac67420dff4529/src/api/dappProtocols/adapters/tonConnect/signing.ts);
- [preload.ts](https://github.com/mytonwallet-org/mytonwallet/blob/5aae2557165e567da7a6a24768ac67420dff4529/src/electron/preload.ts);
- [window.ts](https://github.com/mytonwallet-org/mytonwallet/blob/5aae2557165e567da7a6a24768ac67420dff4529/src/electron/window.ts);
- [config.yml](https://github.com/mytonwallet-org/mytonwallet/blob/5aae2557165e567da7a6a24768ac67420dff4529/src/electron/config.yml);
- [config.ts](https://github.com/mytonwallet-org/mytonwallet/blob/5aae2557165e567da7a6a24768ac67420dff4529/src/config.ts);
- [package.json](https://github.com/mytonwallet-org/mytonwallet/blob/5aae2557165e567da7a6a24768ac67420dff4529/package.json).

## Что может сделать Tauri на macOS

Tauri может обратиться к операционной системе для открытия URL-схемы. LaunchServices также может помочь проверить наличие bundle или обработчика схемы.

Но такое обнаружение отвечает только на вопрос «установлено ли приложение или зарегистрирована ли схема». Оно не возвращает:

- выбранный пользователем адрес;
- публичный ключ;
- `walletStateInit`;
- подпись challenge;
- доказательство, что пользователь подтвердил именно это подключение.

Поэтому UI Growl не должен показывать «кошелёк подключён» после успешного `open` или после обнаружения `.app`.

## TON Proof и безопасность

Существующий Rust TON Proof verifier менять не требуется, потому что новый совместимый протокол не выбран.

Не допускаются как замена прямого подключения:

- чтение Electron IPC, Keychain, IndexedDB или файлов кошелька;
- передача Growl приватных ключей или seed-фразы;
- UI automation для имитации подтверждения;
- ручной ввод адреса как авторизация;
- подмена `ton_proof` отдельным `signData`;
- представление локального Manifest как полноценной замены публичного HTTPS Manifest;
- запуск собственного loopback/self-hosted bridge как мнимое решение: wallet-specific bridge URL и обязательный Manifest этим не устраняются;
- добавление Reown, WalletConnect Relay или другой обязательной сторонней инфраструктуры.

## Выбранное решение

**Не начинать новую реализацию и не менять текущую TON Connect / TON Proof-архитектуру.**

Для нативных Tonkeeper Desktop и MyTonWallet Desktop на macOS прямое подключение без TON Connect сейчас нельзя честно объявить поддерживаемым. Единственный подтверждённый способ получить стандартный TON Proof от этих desktop-приложений остаётся внутри TON Connect flow.

Минимально зависимый альтернативный сценарий для будущего — браузерное расширение с локальным JS Bridge без HTTP relay. Однако он всё равно использует TON Connect и по стандарту требует публичный HTTPS Manifest. Поэтому при текущем запрете публикации приложения ради Manifest этот сценарий **не удовлетворяет всем ограничениям** и не выбран.

## Условия, при которых исследование можно переоткрыть

Нужен официально поддерживаемый wallet-specific API или deeplink с полным циклом:

1. Growl передаёт уникальный challenge, domain и срок действия;
2. кошелёк показывает понятное подтверждение пользователю;
3. отмена подключения и отмена подписи возвращаются явно;
4. кошелёк возвращает Growl address, publicKey, `walletStateInit` и подпись в формате, совместимом с TON Proof;
5. ответ привязан к исходному запросу и не может быть подменён другой сессией;
6. сценарий успешно проверен с реальным установленным кошельком на macOS.

До появления такого интерфейса и живого теста любая новая кнопка «подключить напрямую» была бы имитацией поддержки.

Дополнительный источник по проверке: [TON Proof verification](https://docs.ton.org/applications/ton-connect/how-to/ton-proof).
