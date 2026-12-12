import { useEffect, useRef, useState } from "react";
import {
  BookOpen,
  Check,
  ChevronRight,
  Download,
  FileUp,
  Hexagon,
  LoaderCircle,
  Share2,
  ShieldCheck,
  Sparkles,
  Wallet,
  X,
} from "lucide-react";
import type { AuthOutcome, AuthStage, EvmWallet } from "./walletAuth";
import { useLanguage } from "./language";
import type { Language } from "./language";
import LanguageToggle from "./LanguageToggle";

type WalletId = "ethereum" | "ton";

const WALLET_OPTIONS: { id: WalletId; name: string; wallets: string }[] = [
  { id: "ethereum", name: "Ethereum", wallets: "MetaMask, Rabby · EIP-6963 / EIP-1193" },
  { id: "ton", name: "TON", wallets: "TON Connect · TON Proof" },
];

const AUTH_COPY = {
  ru: {
    languageToggle: "RU",
    languageLabel: "Switch to English",
    titleBefore: "С",
    titleAccent: "возвращением",
    subtitle: "Подключите кошелёк, чтобы продолжить путешествие.",
    walletOptionsLabel: "Выбор сети кошелька",
    stages: {
      connecting: "Подтвердите подключение в кошельке…",
      browser: "Завершите подключение в системном браузере…",
      signing: "Подпишите сообщение для входа…",
      verifying: "Проверяем подпись…",
    },
    connect: (wallet?: string) => `Подключить ${wallet ?? "кошелёк"}`,
    demoConnect: "Открыть демо-профиль",
    tauriNotice: "Для TON выберите любой совместимый кошелёк с TON Proof в окне TON Connect и отсканируйте QR-код. После подтверждения на телефоне вход выполнится автоматически. Сессия хранится только в памяти, без Keychain и Project ID.",
    browserNotice: "Браузерный предпросмотр: кошелёк и TON Connect не используются. Доступен только локальный демо-профиль.",
    firstTime: "Впервые в Growl?",
    tutorialTrigger: "Как пользоваться сервисом",
    artTitle: "Ваши игры. Ваша сеть.",
    artCopy: "Открывайте новые игры и получайте награды.",
    rejected: "Запрос отклонён или отменён. Вход не выполнен.",
    tutorial: {
      title: "Как пользоваться Growl",
      description: "Три шага до первой игры",
      close: "Закрыть обучение",
      step: "Шаг",
      security: "Ключи всегда остаются у вас",
      done: "Всё понятно",
      steps: [
        {
          title: "Подключите кошелёк",
          copy: "Выберите Ethereum или TON и подпишите одноразовое сообщение. Пароль, транзакция и комиссия сети не нужны.",
          icon: Wallet,
        },
        {
          title: "Найдите свою следующую игру",
          copy: "Выберите игру в магазине или добавьте её по root hash в библиотеке. Growl проверяет каждую часть по SHA-256.",
          icon: FileUp,
        },
        {
          title: "Помогайте раздавать игры",
          copy: "Делитесь проверенными данными с другими игроками и получайте бонусы. Прогресс виден в разделе «Загрузки».",
          icon: Download,
        },
      ],
    },
  },
  en: {
    languageToggle: "EN",
    languageLabel: "Переключить на русский",
    titleBefore: "Welcome",
    titleAccent: "back",
    subtitle: "Connect your wallet to continue the adventure.",
    walletOptionsLabel: "Wallet network selection",
    stages: {
      connecting: "Confirm the connection in your wallet…",
      browser: "Finish connecting in your system browser…",
      signing: "Sign the message to sign in…",
      verifying: "Verifying your signature…",
    },
    connect: (wallet?: string) => `Connect ${wallet ?? "wallet"}`,
    demoConnect: "Open demo profile",
    tauriNotice: "Choose any TON Connect wallet with TON Proof support and scan the QR code. Growl signs you in automatically after confirmation on your phone. The session stays in memory only: no Keychain or Project ID.",
    browserNotice: "Browser preview: no wallet or TON Connect is used. Only a local demo profile is available.",
    firstTime: "New to Growl?",
    tutorialTrigger: "How it works",
    artTitle: "Your games. Your network.",
    artCopy: "Discover new games and earn rewards.",
    rejected: "Request was rejected or cancelled. Sign-in was not completed.",
    tutorial: {
      title: "How Growl works",
      description: "Three steps to your first game",
      close: "Close tutorial",
      step: "Step",
      security: "Your keys always stay with you",
      done: "Got it",
      steps: [
        {
          title: "Connect your wallet",
          copy: "Choose Ethereum or TON and sign a one-time message. No password, transaction, or network fee required.",
          icon: Wallet,
        },
        {
          title: "Find your next game",
          copy: "Choose a game in the store or add it by root hash in your library. Growl verifies every chunk with SHA-256.",
          icon: FileUp,
        },
        {
          title: "Help seed games",
          copy: "Share verified data with other players and earn rewards. Track progress in Downloads.",
          icon: Download,
        },
      ],
    },
  },
};

type TutorialCopy = (typeof AUTH_COPY)[Language]["tutorial"];

function EthereumIcon() {
  return (
    <svg viewBox="0 0 32 32" role="img" aria-label="Ethereum">
      <path fill="currentColor" d="M16 2 7.6 16.2 16 21.3l8.4-5.1L16 2Z" opacity=".72" />
      <path fill="currentColor" d="m7.6 17.9 8.4 12 8.4-12L16 23l-8.4-5.1Z" />
      <path fill="currentColor" d="M16 2v19.3l8.4-5.1L16 2Z" opacity=".42" />
    </svg>
  );
}

function TonIcon() {
  return (
    <svg viewBox="0 0 32 32" role="img" aria-label="TON">
      <path fill="currentColor" d="M16 29.5 2.8 7.7c-1-1.5.2-3.5 2-3.5h22.4c1.8 0 3 2 2 3.5L16 29.5Zm0-5.1L25.6 9H6.4l9.6 15.4Z" />
    </svg>
  );
}

function TutorialDialog({ onClose, copy }: { onClose: () => void; copy: TutorialCopy }) {
  const dialogRef = useRef<HTMLDivElement>(null);
  const closeRef = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    const previousOverflow = document.body.style.overflow;
    document.body.style.overflow = "hidden";
    closeRef.current?.focus();
    return () => {
      document.body.style.overflow = previousOverflow;
    };
  }, []);

  const handleKeyDown = (event: React.KeyboardEvent<HTMLDivElement>) => {
    if (event.key === "Escape") {
      event.preventDefault();
      onClose();
      return;
    }
    if (event.key !== "Tab") return;
    const focusable = dialogRef.current?.querySelectorAll<HTMLElement>("button, [href], [tabindex]:not([tabindex='-1'])");
    if (!focusable?.length) return;
    const first = focusable[0];
    const last = focusable[focusable.length - 1];
    if (event.shiftKey && document.activeElement === first) {
      event.preventDefault();
      last.focus();
    } else if (!event.shiftKey && document.activeElement === last) {
      event.preventDefault();
      first.focus();
    }
  };

  return (
    <div
      className="tutorial-backdrop"
      onKeyDown={handleKeyDown}
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) {
          event.preventDefault();
          onClose();
        }
      }}
    >
      <div
        className="tutorial-dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby="tutorial-title"
        aria-describedby="tutorial-description"
        ref={dialogRef}
      >
        <div className="tutorial-heading">
          <span className="tutorial-heading-icon"><BookOpen size={22} /></span>
          <div>
            <h2 id="tutorial-title">{copy.title}</h2>
            <p id="tutorial-description">{copy.description}</p>
          </div>
          <button ref={closeRef} type="button" className="tutorial-close" onClick={onClose} aria-label={copy.close}>
            <X size={19} />
          </button>
        </div>
        <ol className="tutorial-steps">
          {copy.steps.map(({ title, copy: stepCopy, icon: Icon }, index) => (
            <li key={title}>
              <span className="tutorial-step-icon"><Icon size={20} /></span>
              <div>
                <small>{copy.step} {index + 1}</small>
                <h3>{title}</h3>
                <p>{stepCopy}</p>
              </div>
            </li>
          ))}
        </ol>
        <div className="tutorial-footer">
          <span><ShieldCheck size={16} /> {copy.security}</span>
          <button type="button" className="tutorial-done" onClick={onClose}>{copy.done} <Check size={16} /></button>
        </div>
      </div>
    </div>
  );
}

function readableError(error: unknown, language: Language): string {
  const message = error instanceof Error ? error.message : String(error);
  if (/reject|denied|cancel/i.test(message)) return AUTH_COPY[language].rejected;
  return message.replace(/^Error:\s*/i, "");
}

export default function AuthView({ onAuthenticated }: { onAuthenticated: (outcome: AuthOutcome) => void }) {
  const { language } = useLanguage();
  const [selectedWallet, setSelectedWallet] = useState<WalletId | null>(null);
  const [evmWallets, setEvmWallets] = useState<EvmWallet[]>([]);
  const [selectedEvmRdns, setSelectedEvmRdns] = useState<string | null>(null);
  const [tutorialOpen, setTutorialOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [stage, setStage] = useState<AuthStage>("connecting");
  const [error, setError] = useState<string | null>(null);
  const tutorialTriggerRef = useRef<HTMLButtonElement>(null);
  const selectedEvm = evmWallets.find((wallet) => wallet.info.rdns === selectedEvmRdns);
  const selectedName = selectedWallet === "ethereum" && selectedEvm
    ? selectedEvm.info.name
    : WALLET_OPTIONS.find((wallet) => wallet.id === selectedWallet)?.name;
  const copy = AUTH_COPY[language];

  useEffect(() => {
    if (!("__TAURI_INTERNALS__" in window)) return;
    let active = true;
    let unsubscribe = () => {};
    void import("./walletAuth").then(({ subscribeEvmWallets }) => {
      if (!active) return;
      unsubscribe = subscribeEvmWallets((wallets) => {
        setEvmWallets(wallets);
        setSelectedEvmRdns((current) => {
          if (current && wallets.some((wallet) => wallet.info.rdns === current)) return current;
          return wallets.length === 1 ? wallets[0].info.rdns : null;
        });
      });
    }).catch(() => undefined);
    return () => {
      active = false;
      unsubscribe();
    };
  }, []);

  useEffect(() => {
    if (!tutorialOpen) return;
    return () => tutorialTriggerRef.current?.focus();
  }, [tutorialOpen]);

  const connect = async () => {
    if (!selectedWallet || busy) return;
    setBusy(true);
    setStage("connecting");
    setError(null);
    try {
      if (!("__TAURI_INTERNALS__" in window)) {
        const now = Date.now();
        onAuthenticated({
          token: "demo-browser", expiresAtMs: now + 3600_000, linkedExistingProfile: false,
          profile: {
            id: "demo-profile", createdAtMs: now, settings: {},
            wallets: [
              { network: "evm", chainId: 8453, address: `0x${"11".repeat(20)}`, createdAtMs: now, lastVerifiedMs: now },
              { network: "evm", chainId: 8453, address: `0x${"12".repeat(20)}`, createdAtMs: now, lastVerifiedMs: now },
              { network: "ton", chainId: -239, address: `0:${"22".repeat(32)}`, createdAtMs: now, lastVerifiedMs: now },
            ],
          },
        });
        return;
      }
      const { connectEvm, connectTon } = await import("./walletAuth");
      const outcome = selectedWallet === "ethereum"
        ? await connectEvm(undefined, setStage, selectedEvmRdns ?? undefined)
        : await connectTon(undefined, setStage);
      onAuthenticated(outcome);
    } catch (connectError) {
      setError(readableError(connectError, language));
    } finally {
      setBusy(false);
    }
  };

  return (
    <main className="auth-page">
      <section className="auth-window" aria-labelledby="auth-title">
        <div className="auth-panel">
          <div className="auth-topline">
            <div className="auth-brand" aria-label="Growl">
              <span className="auth-brand-mark"><Hexagon size={25} /><Share2 size={12} /></span>
              <span>Growl</span>
            </div>
            <LanguageToggle onToggle={() => setError(null)} />
          </div>

          <div className="auth-intro">
            <h1 id="auth-title">{copy.titleBefore} <span>{copy.titleAccent}</span></h1>
            <p>{copy.subtitle}</p>
          </div>

          <div className="wallet-options" aria-label={copy.walletOptionsLabel}>
            {WALLET_OPTIONS.map((wallet) => {
              const selected = selectedWallet === wallet.id;
              return (
                <button
                  type="button"
                  key={wallet.id}
                  className={selected ? "wallet-option selected" : "wallet-option"}
                  aria-pressed={selected}
                  disabled={busy}
                  onClick={() => {
                    setSelectedWallet(wallet.id);
                    setError(null);
                  }}
                >
                  <span className={`wallet-icon ${wallet.id}`}>
                    {wallet.id === "ethereum" ? <EthereumIcon /> : <TonIcon />}
                  </span>
                  <span className="wallet-option-copy">
                    <strong>{wallet.name}</strong>
                    <small>{wallet.wallets}</small>
                  </span>
                  <span className="wallet-option-state">{selected ? <Check size={17} /> : <ChevronRight size={17} />}</span>
                </button>
              );
            })}
          </div>

          {selectedWallet === "ethereum" && evmWallets.length > 0 && (
            <div className="evm-wallet-list" aria-label={language === "ru" ? "Обнаруженные EVM-кошельки" : "Detected EVM wallets"}>
              {evmWallets.map((wallet) => (
                <button
                  type="button"
                  key={wallet.info.uuid}
                  className={selectedEvmRdns === wallet.info.rdns ? "evm-wallet-choice selected" : "evm-wallet-choice"}
                  aria-pressed={selectedEvmRdns === wallet.info.rdns}
                  disabled={busy}
                  onClick={() => {
                    setSelectedEvmRdns(wallet.info.rdns);
                    setError(null);
                  }}
                >
                  {wallet.info.icon.startsWith("data:image/") && <img src={wallet.info.icon} alt="" />}
                  <span><strong>{wallet.info.name}</strong><small>{wallet.info.rdns}</small></span>
                  {selectedEvmRdns === wallet.info.rdns && <Check size={16} />}
                </button>
              ))}
            </div>
          )}

          <button
            type="button"
            className="wallet-connect-button"
            disabled={!selectedWallet || busy
              || (selectedWallet === "ethereum" && evmWallets.length > 0 && !selectedEvm)}
            onClick={() => void connect()}
          >
            {busy ? <LoaderCircle className="spin" size={18} /> : <Wallet size={18} />}
            {busy
              ? copy.stages[stage]
              : "__TAURI_INTERNALS__" in window
                ? copy.connect(selectedName)
                : copy.demoConnect}
          </button>
          <p className="wallet-feedback" aria-live="polite">
            {error ?? ("__TAURI_INTERNALS__" in window ? copy.tauriNotice : copy.browserNotice)}
          </p>
          {error && <span className="sr-only" role="alert">{error}</span>}

          <div className="auth-bottom">
            <span className="auth-bottom-note">{copy.firstTime}</span>
            <button
              ref={tutorialTriggerRef}
              type="button"
              className="tutorial-trigger"
              onClick={() => setTutorialOpen(true)}
            >
              <BookOpen size={17} />
              {copy.tutorialTrigger}
              <ChevronRight size={16} />
            </button>
          </div>
        </div>

        <div className="auth-art" aria-hidden="true">
          <img src="/images/auth-world-cropped.jpg" alt="" />
          <div className="auth-art-shade" />
          <span className="auth-server-status"><i /> Growl · Web3 <span>•••</span></span>
          <div className="auth-art-card">
            <span><Sparkles size={23} /></span>
            <div><strong>{copy.artTitle}</strong><small>{copy.artCopy}</small></div>
          </div>
        </div>
      </section>
      {tutorialOpen && <TutorialDialog onClose={() => setTutorialOpen(false)} copy={copy.tutorial} />}
    </main>
  );
}
