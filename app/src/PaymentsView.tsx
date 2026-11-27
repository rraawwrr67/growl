import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  BadgeCheck,
  Check,
  ChevronRight,
  CircleDollarSign,
  Clock3,
  Copy,
  Download,
  ExternalLink,
  FileBox,
  KeyRound,
  LoaderCircle,
  RefreshCw,
  ShieldCheck,
  Wallet,
} from "lucide-react";
import {
  createPurchase,
  formatTokenAmount,
  listPurchases,
  paymentCatalog,
  refreshPurchase,
  sendPurchaseTransaction,
  submitPurchase,
} from "./payments";
import type { PaymentCatalog, Purchase } from "./payments";
import type { WalletNetwork, Web3Profile } from "./walletAuth";
import { loadDemoPurchases, saveDemoPurchases } from "./demoPurchases";

interface ProductFile {
  rootHash: string;
  name: string;
}

const STATUS_COPY = {
  awaiting_payment: "Ожидает оплаты",
  submitted: "Транзакция отправлена",
  confirming: "Подтверждается",
  confirmed: "Лицензия выдана",
  failed: "Ошибка проверки",
  expired: "Котировка истекла",
} as const;

function randomHex(bytes: number): string {
  const value = crypto.getRandomValues(new Uint8Array(bytes));
  return Array.from(value, (byte) => byte.toString(16).padStart(2, "0")).join("");
}

function explorerUrl(purchase: Purchase): string | null {
  if (!purchase.txHash || purchase.txHash.startsWith("demo-")) return null;
  if (purchase.network === "evm") return `https://basescan.org/tx/${purchase.txHash}`;
  return `https://tonscan.org/tx/${encodeURIComponent(purchase.txHash)}`;
}

function short(value: string): string {
  return value.length > 24 ? `${value.slice(0, 12)}…${value.slice(-8)}` : value;
}

export default function PaymentsView({
  authToken,
  walletProfile,
  files,
  demo,
  onNotice,
  onDownload,
}: {
  authToken: string;
  walletProfile: Web3Profile;
  files: ProductFile[];
  demo: boolean;
  onNotice: (message: string) => void;
  onDownload: (rootHash: string, purchaseId: string) => void;
}) {
  const [catalog, setCatalog] = useState<PaymentCatalog | null>(null);
  const [purchases, setPurchases] = useState<Purchase[]>(() => demo ? loadDemoPurchases(walletProfile.id) : []);
  const [current, setCurrent] = useState<Purchase | null>(null);
  const [network, setNetwork] = useState<WalletNetwork>("evm");
  const [paymentAddress, setPaymentAddress] = useState("");
  const [productHash, setProductHash] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const polling = useRef(false);

  const load = useCallback(async () => {
    if (demo) {
      const products = files.map((file) => ({
        rootHash: file.rootHash, title: file.name, priceUsdMicros: 4_990_000,
      }));
      setCatalog({ products, evmEnabled: true, tonEnabled: true });
      setProductHash((value) => value || products[0]?.rootHash || "");
      return;
    }
    try {
      const [nextCatalog, nextPurchases] = await Promise.all([
        paymentCatalog(authToken), listPurchases(authToken),
      ]);
      setCatalog(nextCatalog);
      setPurchases(nextPurchases);
      setProductHash((value) => value || nextCatalog.products[0]?.rootHash || "");
      setCurrent((value) => value ? nextPurchases.find((item) => item.id === value.id) ?? value : null);
      setError(null);
    } catch (loadError) {
      setError(String(loadError));
    }
  }, [authToken, demo, files]);

  useEffect(() => { void load(); }, [load]);

  useEffect(() => {
    if (demo) saveDemoPurchases(walletProfile.id, purchases);
  }, [demo, purchases, walletProfile.id]);

  useEffect(() => {
    if (demo) return;
    const timer = window.setInterval(async () => {
      if (polling.current) return;
      const pending = purchases.filter((purchase) => purchase.status === "submitted" || purchase.status === "confirming");
      if (!pending.length) return;
      polling.current = true;
      try {
        for (const purchase of pending) {
          const next = await refreshPurchase(authToken, purchase.id);
          setPurchases((items) => items.map((item) => item.id === next.id ? next : item));
          setCurrent((item) => item?.id === next.id ? next : item);
          if (next.status === "confirmed") onNotice(`Лицензия выдана: ${next.productTitle}`);
        }
      } catch (pollError) {
        setError(`Проверка продолжится автоматически: ${String(pollError)}`);
      } finally {
        polling.current = false;
      }
    }, 8000);
    return () => window.clearInterval(timer);
  }, [authToken, demo, onNotice, purchases]);

  const selectedProduct = useMemo(
    () => catalog?.products.find((product) => product.rootHash === productHash) ?? null,
    [catalog, productHash],
  );
  const paymentWallets = useMemo(() => walletProfile.wallets.filter((wallet) =>
    wallet.network === network && (network === "evm" || wallet.chainId === -239),
  ), [network, walletProfile.wallets]);
  const walletAvailable = paymentWallets.length > 0;
  const networkEnabled = network === "evm" ? catalog?.evmEnabled : catalog?.tonEnabled;

  useEffect(() => {
    if (!paymentWallets.some((wallet) => wallet.address === paymentAddress)) {
      setPaymentAddress(paymentWallets[0]?.address ?? "");
    }
  }, [paymentAddress, paymentWallets]);

  const updatePurchase = useCallback((purchase: Purchase) => {
    setCurrent(purchase);
    setPurchases((items) => {
      const exists = items.some((item) => item.id === purchase.id);
      return exists ? items.map((item) => item.id === purchase.id ? purchase : item) : [purchase, ...items];
    });
  }, []);

  const create = async () => {
    if (!selectedProduct || !paymentAddress || busy) return;
    setBusy(true);
    setError(null);
    try {
      const now = Date.now();
      const purchase = demo ? {
        id: randomHex(32), profileId: walletProfile.id, productId: selectedProduct.rootHash,
        productTitle: selectedProduct.title, network, chainId: network === "evm" ? 8453 : -239,
        asset: network === "evm" ? "USDC" as const : "USDT" as const,
        amount: selectedProduct.priceUsdMicros.toString(), priceUsdMicros: selectedProduct.priceUsdMicros,
        buyerAddress: paymentAddress,
        sellerAddress: network === "evm" ? `0x${"33".repeat(20)}` : `0:${"44".repeat(32)}`,
        paymentContract: network === "evm" ? `0x${"55".repeat(20)}` : `0:${"66".repeat(32)}`,
        tokenAddress: network === "evm" ? `0x${"77".repeat(20)}` : `0:${"88".repeat(32)}`,
        status: "awaiting_payment" as const, submissionRef: null, txHash: null, blockNumber: null,
        confirmations: 0, requiredConfirmations: network === "evm" ? 5 : 1,
        createdAtMs: now, expiresAtMs: now + 900_000, confirmedAtMs: null, failureReason: null, license: null,
      } : await createPurchase(authToken, selectedProduct.rootHash, network, paymentAddress);
      updatePurchase(purchase);
    } catch (createError) {
      setError(String(createError));
    } finally {
      setBusy(false);
    }
  };

  const pay = async () => {
    if (!current || busy) return;
    setBusy(true);
    setError(null);
    try {
      if (demo) {
        updatePurchase({ ...current, status: "submitted", submissionRef: `demo:${current.id}` });
        await new Promise((resolve) => window.setTimeout(resolve, 900));
        const confirmed: Purchase = {
          ...current, status: "confirmed", submissionRef: `demo:${current.id}`, txHash: `demo-${current.id}`,
          confirmations: current.requiredConfirmations, confirmedAtMs: Date.now(),
          license: {
            id: randomHex(16), purchaseId: current.id, profileId: current.profileId, productId: current.productId,
            network: current.network, chainId: current.chainId, txHash: `demo-${current.id}`, issuedAtMs: Date.now(),
          },
        };
        updatePurchase(confirmed);
        onNotice("Демо-лицензия создана локально. Блокчейн-транзакция не выполнялась.");
      } else {
        const transaction = await sendPurchaseTransaction(current);
        const submitted = await submitPurchase(authToken, current.id, transaction);
        updatePurchase(submitted);
        onNotice(submitted.status === "confirmed" ? "Платёж подтверждён, лицензия выдана." : "Транзакция принята к проверке. Лицензия будет выдана после подтверждений.");
      }
    } catch (payError) {
      setError(String(payError));
    } finally {
      setBusy(false);
    }
  };

  const refreshCurrent = async () => {
    if (!current || demo || busy) return;
    setBusy(true);
    try {
      const next = await refreshPurchase(authToken, current.id);
      updatePurchase(next);
      if (next.status === "confirmed") onNotice("Платёж подтверждён, лицензия выдана.");
    } catch (refreshError) {
      setError(String(refreshError));
    } finally {
      setBusy(false);
    }
  };

  const copyId = async () => {
    if (!current) return;
    try {
      await navigator.clipboard.writeText(current.id);
      onNotice("ID покупки скопирован.");
    } catch {
      setError("Не удалось скопировать ID. Разрешите доступ к буферу обмена.");
    }
  };

  return (
    <div className="payments-view">
      <div className="page-heading">
        <div><h1>Покупки и лицензии</h1><p>Единая оплата через EVM Layer 2 и TON</p></div>
        <span className="payment-mode">{demo ? "Демо без транзакций" : "On-chain verification"}</span>
      </div>

      <section className="payment-networks" aria-label="Платёжная сеть">
        <button type="button" className={network === "evm" ? "active" : ""} disabled={busy} onClick={() => {
          if (current?.network !== "evm") setCurrent(null);
          setNetwork("evm");
          setError(null);
        }} aria-pressed={network === "evm"}>
          <span className="network-symbol">Ξ</span><span><strong>Base</strong><small>EVM Layer 2 · USDC</small></span>
          {catalog && <i className={catalog.evmEnabled ? "ready" : ""}>{catalog.evmEnabled ? "Готово" : "Не настроено"}</i>}
        </button>
        <button type="button" className={network === "ton" ? "active" : ""} disabled={busy} onClick={() => {
          if (current?.network !== "ton") setCurrent(null);
          setNetwork("ton");
          setError(null);
        }} aria-pressed={network === "ton"}>
          <span className="network-symbol ton">◆</span><span><strong>TON</strong><small>TON Connect · USDT Jetton</small></span>
          {catalog && <i className={catalog.tonEnabled ? "ready" : ""}>{catalog.tonEnabled ? "Готово" : "Не настроено"}</i>}
        </button>
      </section>

      {!current ? (
        <section className="checkout-panel">
          <div className="section-heading"><div><h2>Выберите продукт</h2><p>Котировка фиксирует сумму, продавца и срок оплаты</p></div><CircleDollarSign size={22} /></div>
          {catalog?.products.length ? (
            <div className="payment-products">
              {catalog.products.map((product) => (
                <button type="button" key={product.rootHash} className={productHash === product.rootHash ? "active" : ""} onClick={() => setProductHash(product.rootHash)}>
                  <FileBox size={21} /><span><strong>{product.title}</strong><small title={product.rootHash}>{short(product.rootHash)}</small></span>
                  <b>{formatTokenAmount(product.priceUsdMicros.toString())} <small>USD</small></b>
                  {productHash === product.rootHash && <Check size={17} />}
                </button>
              ))}
            </div>
          ) : (
            <div className="payment-empty"><FileBox size={25} /><strong>Нет продуктов для оплаты</strong><span>Опубликуйте файл — он появится в каталоге.</span></div>
          )}
          {walletAvailable && (
            <label className="payment-wallet-select">
              <span><Wallet size={16} /> Адрес плательщика</span>
              <select value={paymentAddress} disabled={busy} onChange={(event) => setPaymentAddress(event.target.value)}>
                {paymentWallets.map((wallet) => <option key={wallet.address} value={wallet.address}>{short(wallet.address)}</option>)}
              </select>
              <small>Авторизация профиля не выбирает сеть оплаты автоматически.</small>
            </label>
          )}
          {!walletAvailable && <p className="payment-warning"><Wallet size={16} /> Сначала привяжите {network === "evm" ? "EVM" : "TON Mainnet"}-кошелёк в профиле.</p>}
          {walletAvailable && !networkEnabled && <p className="payment-warning"><ShieldCheck size={16} /> Для этой сети нужно задать адреса контракта и продавца в конфигурации.</p>}
          <button type="button" className="checkout-button" disabled={!selectedProduct || !paymentAddress || !walletAvailable || !networkEnabled || busy} onClick={() => void create()}>
            {busy ? <LoaderCircle className="spin" size={18} /> : <ChevronRight size={18} />}
            {selectedProduct ? `Создать счёт на ${formatTokenAmount(selectedProduct.priceUsdMicros.toString())} ${network === "evm" ? "USDC" : "USDT"}` : "Выберите продукт"}
          </button>
        </section>
      ) : (
        <section className={`checkout-panel purchase-${current.status}`}>
          <div className="purchase-topline">
            <span className={`payment-status status-${current.status}`}><i />{STATUS_COPY[current.status]}</span>
            <button type="button" className="purchase-id" onClick={() => void copyId()} title="Копировать ID покупки">ID {short(current.id)} <Copy size={13} /></button>
          </div>
          <div className="purchase-product">
            <span><FileBox size={25} /></span><div><small>Продукт</small><h2>{current.productTitle}</h2></div>
            <strong>{formatTokenAmount(current.amount)} <small>{current.asset}</small></strong>
          </div>
          <ol className="payment-steps">
            <li className="done"><span><Check size={14} /></span><div><strong>Счёт создан</strong><small>Цена и продавец зафиксированы</small></div></li>
            <li className={current.submissionRef ? "done" : "active"}><span>{current.submissionRef ? <Check size={14} /> : "2"}</span><div><strong>Подтверждение в кошельке</strong><small>{current.network === "evm" ? "При необходимости сначала approve точной суммы USDC" : "Jetton transfer через TON Connect"}</small></div></li>
            <li className={current.license ? "done" : current.submissionRef ? "active" : ""}><span>{current.license ? <Check size={14} /> : "3"}</span><div><strong>Проверка и лицензия</strong><small>{current.submissionRef ? `${current.confirmations} из ${current.requiredConfirmations} подтверждений` : "После on-chain подтверждения"}</small></div></li>
          </ol>
          {current.failureReason && <p className="payment-error" role="alert">{current.failureReason}</p>}
          <div className="purchase-meta">
            <span><Clock3 size={14} /> {current.status === "awaiting_payment" ? `Оплатить до ${new Date(current.expiresAtMs).toLocaleTimeString("ru-RU", { hour: "2-digit", minute: "2-digit" })}` : `Сеть: ${current.network === "evm" ? "Base" : "TON"}`}</span>
            <span title={current.buyerAddress}>Покупатель: {short(current.buyerAddress)}</span>
          </div>
          {current.license ? (
            <>
              <div className="license-card">
                <span><KeyRound size={24} /></span><div><small>Лицензия активна</small><strong>{current.license.id}</strong><p>Выдана {new Date(current.license.issuedAtMs).toLocaleString("ru-RU")}</p></div><BadgeCheck size={25} />
              </div>
              {!demo && (
                <button type="button" className="checkout-button" onClick={() => onDownload(current.productId, current.id)}>
                  <Download size={18} /> Скачать продукт и подтверждать передачи
                </button>
              )}
            </>
          ) : (
            <button type="button" className="checkout-button" disabled={busy || current.status === "expired" || current.status === "failed"} onClick={() => current.submissionRef ? void refreshCurrent() : void pay()}>
              {busy ? <LoaderCircle className="spin" size={18} /> : current.submissionRef ? <RefreshCw size={18} /> : <Wallet size={18} />}
              {busy ? "Выполняем…" : current.submissionRef ? "Проверить транзакцию" : demo ? "Сымитировать демо-платёж" : `Оплатить ${formatTokenAmount(current.amount)} ${current.asset}`}
            </button>
          )}
          {(current.status === "confirmed" || current.status === "failed" || current.status === "expired") && (
            <button type="button" className="new-purchase-button" onClick={() => setCurrent(null)}>Вернуться к продуктам</button>
          )}
          <p className="payment-security"><ShieldCheck size={15} /> {demo
            ? "Демо-лицензия создаётся локально, без Rust-проверки и блокчейн-транзакции."
            : "Лицензия выдаётся Rust-слоем только после проверки суммы, покупателя, продавца, продукта и ID."}</p>
        </section>
      )}

      {error && <div className="payment-error" role="alert">{error}<button type="button" onClick={() => setError(null)}>Закрыть</button></div>}

      <section className="purchase-history">
        <div className="section-heading"><div><h2>История покупок</h2><p>Каждая покупка — отдельное финансовое обязательство</p></div><span>{purchases.length}</span></div>
        {purchases.length ? purchases.map((purchase) => {
          const explorer = explorerUrl(purchase);
          return (
            <div className="purchase-history-row" key={purchase.id}>
              <button type="button" className="purchase-history-main" onClick={() => setCurrent(purchase)}>
                <span className={`history-icon status-${purchase.status}`}><CircleDollarSign size={19} /></span>
                <span><strong>{purchase.productTitle}</strong><small>{purchase.network === "evm" ? "Base · USDC" : "TON · USDT"} · {STATUS_COPY[purchase.status]}</small></span>
                <b>{formatTokenAmount(purchase.amount)} <small>{purchase.asset}</small></b>
                {!explorer && <ChevronRight size={16} />}
              </button>
              {explorer && <a className="purchase-explorer" href={explorer} target="_blank" rel="noreferrer" aria-label="Открыть транзакцию в обозревателе"><ExternalLink size={16} /></a>}
            </div>
          );
        }) : <div className="history-empty">Здесь появятся счета, подтверждения и лицензии.</div>}
      </section>
    </div>
  );
}
