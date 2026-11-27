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

type WalletId = "ethereum" | "ton";

const WALLET_OPTIONS: { id: WalletId; name: string; wallets: string }[] = [
  { id: "ethereum", name: "Ethereum", wallets: "MetaMask, Trust Wallet · WalletConnect" },
  { id: "ton", name: "TON", wallets: "Tonkeeper, MyTonWallet · TON Connect" },
];

const TUTORIAL_STEPS = [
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
];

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

function TutorialDialog({ onClose }: { onClose: () => void }) {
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
            <h2 id="tutorial-title">Как пользоваться Growl</h2>
            <p id="tutorial-description">Три шага до первой раздачи</p>
          </div>
          <button ref={closeRef} type="button" className="tutorial-close" onClick={onClose} aria-label="Закрыть обучение">
            <X size={19} />
          </button>
        </div>
        <ol className="tutorial-steps">
          {TUTORIAL_STEPS.map(({ title, copy, icon: Icon }, index) => (
            <li key={title}>
              <span className="tutorial-step-icon"><Icon size={20} /></span>
              <div>
                <small>Шаг {index + 1}</small>
                <h3>{title}</h3>
                <p>{copy}</p>
              </div>
            </li>
          ))}
        </ol>
        <div className="tutorial-footer">
          <span><ShieldCheck size={16} /> Ключи всегда остаются у вас</span>
          <button type="button" className="tutorial-done" onClick={onClose}>Всё понятно <Check size={16} /></button>
        </div>
      </div>
    </div>
  );
}

function readableError(error: unknown): string {
  const message = error instanceof Error ? error.message : String(error);
  if (/reject|denied|cancel/i.test(message)) return "Запрос отклонён или отменён. Кошелёк не подключён.";
  return message.replace(/^Error:\s*/i, "");
}

export default function AuthView({ onAuthenticated }: { onAuthenticated: (outcome: AuthOutcome) => void }) {
  const [selectedWallet, setSelectedWallet] = useState<WalletId | null>(null);
  const [tutorialOpen, setTutorialOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const tutorialTriggerRef = useRef<HTMLButtonElement>(null);
  const selectedName = WALLET_OPTIONS.find((wallet) => wallet.id === selectedWallet)?.name;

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
      setError(readableError(connectError));
    } finally {
      setBusy(false);
    }
  };

  return (
    <main className="auth-page">
      <section className="auth-window" aria-labelledby="auth-title">
        <div className="auth-panel">
          <div className="auth-brand" aria-label="Growl">
            <span className="auth-brand-mark"><Hexagon size={25} /><Share2 size={12} /></span>
            <span>Growl</span>
          </div>

          <div className="auth-intro">
            <h1 id="auth-title">С <span>возвращением</span></h1>
            <p>Подключите кошелёк, чтобы продолжить путешествие.</p>
          </div>

          <div className="wallet-options" aria-label="Выбор сети кошелька">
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
            {busy ? "Ожидаем подпись…" : `Подключить ${selectedName ?? "кошелёк"}`}
          </button>
          <p className="wallet-feedback" aria-live="polite">
            {error ?? ("__TAURI_INTERNALS__" in window
              ? "Вход — только подпись сообщения. Без транзакции, комиссии и разрешения на списание."
              : "Браузерный предпросмотр: демо-профиль, без реального кошелька и транзакций.")}
          </p>
          {error && <span className="sr-only" role="alert">{error}</span>}

          <div className="auth-bottom">
            <span className="auth-bottom-note">Впервые в Growl?</span>
            <button
              ref={tutorialTriggerRef}
              type="button"
              className="tutorial-trigger"
              onClick={() => setTutorialOpen(true)}
            >
              <BookOpen size={17} />
              Как пользоваться сервисом
              <ChevronRight size={16} />
            </button>
          </div>
        </div>

        <div className="auth-art" aria-hidden="true">
          <img src="/images/auth-world.jpg" alt="" />
          <div className="auth-art-shade" />
          <span className="auth-server-status"><i /> Growl · Web3 <span>•••</span></span>
          <div className="auth-art-card">
            <span><Sparkles size={23} /></span>
            <div><strong>Ваш контент. Ваша сеть.</strong><small>Делитесь файлами и получайте награды.</small></div>
          </div>
        </div>
      </section>
      {tutorialOpen && <TutorialDialog onClose={() => setTutorialOpen(false)} />}
    </main>
  );
}
