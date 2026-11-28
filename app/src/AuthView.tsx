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
import type { AuthOutcome } from "./walletAuth";
import { useLanguage } from "./language";
import type { Language } from "./language";
import LanguageToggle from "./LanguageToggle";

type WalletId = "ethereum" | "ton";

const WALLET_OPTIONS: { id: WalletId; name: string; wallets: string }[] = [
  { id: "ethereum", name: "Ethereum", wallets: "MetaMask, Trust Wallet · WalletConnect" },
  { id: "ton", name: "TON", wallets: "Tonkeeper, MyTonWallet · TON Connect" },
];

const AUTH_COPY = {
  ru: {
    languageToggle: "RU",
    languageLabel: "Switch to English",
    titleBefore: "С",
    titleAccent: "возвращением",
    subtitle: "Подключите кошелёк, чтобы продолжить путешествие.",
    walletOptionsLabel: "Выбор сети кошелька",
    waiting: "Ожидаем подпись…",
    connect: (wallet?: string) => `Подключить ${wallet ?? "кошелёк"}`,
    tauriNotice: "Вход — только подпись сообщения. Без транзакции, комиссии и разрешения на списание.",
    browserNotice: "Браузерный предпросмотр: демо-профиль, без реального кошелька и транзакций.",
    firstTime: "Впервые в Growl?",
    tutorialTrigger: "Как пользоваться сервисом",
    artTitle: "Ваш контент. Ваша сеть.",
    artCopy: "Делитесь файлами и получайте награды.",
    rejected: "Запрос отклонён или отменён. Кошелёк не подключён.",
    tutorial: {
      title: "Как пользоваться Growl",
      description: "Три шага до первой раздачи",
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
          title: "Добавьте или найдите контент",
          copy: "Опубликуйте файл в библиотеке либо вставьте root hash для скачивания. Growl проверяет каждую часть по SHA-256.",
          icon: FileUp,
        },
        {
          title: "Оставайтесь на раздаче",
          copy: "Делитесь проверенными данными с сетью и получайте бонусы. Прогресс и состояние узла видны в разделе «Передачи».",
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
    waiting: "Waiting for signature…",
    connect: (wallet?: string) => `Connect ${wallet ?? "wallet"}`,
    tauriNotice: "Sign in with a message signature only. No transaction, fee, or spending approval.",
    browserNotice: "Browser preview: demo profile, no real wallet or transactions.",
    firstTime: "New to Growl?",
    tutorialTrigger: "How it works",
    artTitle: "Your content. Your network.",
    artCopy: "Share files and earn rewards.",
    rejected: "Request was rejected or cancelled. Wallet not connected.",
    tutorial: {
      title: "How Growl works",
      description: "Three steps to your first transfer",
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
          title: "Add or find content",
          copy: "Publish a file to your library or paste a root hash to download it. Growl verifies every chunk with SHA-256.",
          icon: FileUp,
        },
        {
          title: "Keep seeding",
          copy: "Share verified data with the network and earn rewards. Track node progress and status in Transfers.",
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
  const [tutorialOpen, setTutorialOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const tutorialTriggerRef = useRef<HTMLButtonElement>(null);
  const selectedName = WALLET_OPTIONS.find((wallet) => wallet.id === selectedWallet)?.name;
  const copy = AUTH_COPY[language];

  useEffect(() => {
    if (!tutorialOpen) return;
    return () => tutorialTriggerRef.current?.focus();
  }, [tutorialOpen]);

  const connect = async () => {
    if (!selectedWallet || busy) return;
    setBusy(true);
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
        ? await connectEvm()
        : await connectTon();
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

          <button type="button" className="wallet-connect-button" disabled={!selectedWallet || busy} onClick={() => void connect()}>
            {busy ? <LoaderCircle className="spin" size={18} /> : <Wallet size={18} />}
            {busy ? copy.waiting : copy.connect(selectedName)}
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
