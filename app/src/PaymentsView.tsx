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
import { useLanguage, useTranslation } from "./language";

interface ProductFile {
  rootHash: string;
  name: string;
  priceUsdMicros?: number | null;
}

const STATUS_COPY = {
  ru: {
    awaiting_payment: "Ожидает оплаты",
    submitted: "Транзакция отправлена",
    confirming: "Подтверждается",
    confirmed: "Лицензия выдана",
    failed: "Ошибка проверки",
    expired: "Котировка истекла",
  },
  en: {
    awaiting_payment: "Awaiting payment",
    submitted: "Transaction submitted",
    confirming: "Confirming",
    confirmed: "License issued",
    failed: "Verification failed",
    expired: "Quote expired",
  },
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
  requestedProductHash,
  demo,
  onNotice,
  onDownload,
}: {
  authToken: string;
  walletProfile: Web3Profile;
  files: ProductFile[];
  requestedProductHash?: string | null;
  demo: boolean;
  onNotice: (message: string) => void;
  onDownload: (rootHash: string, purchaseId: string) => void;
}) {
  const { language, locale } = useLanguage();
  const t = useTranslation();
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
        rootHash: file.rootHash, title: file.name, priceUsdMicros: file.priceUsdMicros ?? 4_990_000,
      }));
      setCatalog({ products, evmEnabled: true, tonEnabled: true, tonChainId: -239, tonAsset: "USDT" });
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
    } catch (loadError) {
      setError(String(loadError));
    }
  }, [authToken, demo, files]);

  useEffect(() => { void load(); }, [load]);

  useEffect(() => {
    if (!requestedProductHash) return;
    setProductHash(requestedProductHash);
    setCurrent(null);
  }, [requestedProductHash]);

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
          if (next.status === "confirmed") onNotice(t(`Лицензия выдана: ${next.productTitle}`, `License issued: ${next.productTitle}`));
        }
      } catch (pollError) {
        setError(t(`Проверка продолжится автоматически: ${String(pollError)}`, `Verification will continue automatically: ${String(pollError)}`));
      } finally {
        polling.current = false;
      }
    }, 8000);
    return () => window.clearInterval(timer);
  }, [authToken, demo, onNotice, purchases, t]);

  const selectedProduct = useMemo(
    () => catalog?.products.find((product) => product.rootHash === productHash) ?? null,
    [catalog, productHash],
  );
  const selectedOwnedPurchase = purchases.find((purchase) =>
    purchase.productId === selectedProduct?.rootHash && purchase.status === "confirmed" && purchase.license,
  ) ?? null;
  const paymentAsset = network === "evm" ? "USDC" : catalog?.tonAsset ?? "USDT";
  const selectedAmount = selectedProduct && network === "ton" && paymentAsset === "TON"
    ? (BigInt(selectedProduct.priceUsdMicros) * 1000n).toString()
    : selectedProduct?.priceUsdMicros.toString() ?? "0";
  const paymentWallets = useMemo(() => walletProfile.wallets.filter((wallet) =>
    wallet.network === network && (network === "evm" || wallet.chainId === (catalog?.tonChainId ?? -239)),
  ), [network, walletProfile.wallets, catalog?.tonChainId]);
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
    if (selectedOwnedPurchase) {
      setCurrent(selectedOwnedPurchase);
      return;
    }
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
        onNotice(t("Демо-лицензия создана локально. Блокчейн-транзакция не выполнялась.", "Demo license created locally. No blockchain transaction was made."));
      } else {
        const transaction = await sendPurchaseTransaction(current);
        const submitted = await submitPurchase(authToken, current.id, transaction);
        updatePurchase(submitted);
        onNotice(submitted.status === "confirmed" ? t("Платёж подтверждён, лицензия выдана.", "Payment confirmed, license issued.") : t("Транзакция принята к проверке. Лицензия будет выдана после подтверждений.", "Transaction accepted for verification. The license will be issued after confirmations."));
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
      if (next.status === "confirmed") onNotice(t("Платёж подтверждён, лицензия выдана.", "Payment confirmed, license issued."));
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
      onNotice(t("ID покупки скопирован.", "Purchase ID copied."));
    } catch {
      setError(t("Не удалось скопировать ID. Разрешите доступ к буферу обмена.", "Could not copy the ID. Allow clipboard access."));
    }
  };

  return (
    <div className="payments-view">
      <div className="page-heading">
        <div><h1>{t("Покупки и лицензии", "Purchases and licenses")}</h1><p>{t("Единая оплата через EVM Layer 2 и TON", "Unified payments through EVM Layer 2 and TON")}</p></div>
        <span className="payment-mode">{demo ? t("Демо без транзакций", "Demo without transactions") : "On-chain verification"}</span>
      </div>

      <section className="payment-networks" aria-label={t("Платёжная сеть", "Payment network")}>
        <button type="button" className={network === "evm" ? "active" : ""} disabled={busy} onClick={() => {
          if (current?.network !== "evm") setCurrent(null);
          setNetwork("evm");
          setError(null);
        }} aria-pressed={network === "evm"}>
          <span className="network-symbol">Ξ</span><span><strong>Base</strong><small>EVM Layer 2 · USDC</small></span>
          {catalog && <i className={catalog.evmEnabled ? "ready" : ""}>{catalog.evmEnabled ? t("Готово", "Ready") : t("Не настроено", "Not configured")}</i>}
        </button>
        <button type="button" className={network === "ton" ? "active" : ""} disabled={busy} onClick={() => {
          if (current?.network !== "ton") setCurrent(null);
          setNetwork("ton");
          setError(null);
        }} aria-pressed={network === "ton"}>
          <span className="network-symbol ton">◆</span><span><strong>TON {catalog?.tonChainId === -3 ? "Testnet" : "Mainnet"}</strong><small>TON Connect · {catalog?.tonAsset === "TON" ? "Native TON" : catalog?.tonChainId === -3 ? "USDTT Testnet Jetton" : "USDT Jetton"}</small></span>
          {catalog && <i className={catalog.tonEnabled ? "ready" : ""}>{catalog.tonEnabled ? t("Готово", "Ready") : t("Не настроено", "Not configured")}</i>}
        </button>
      </section>

      {!current ? (
        <section className="checkout-panel">
          <div className="section-heading"><div><h2>{t("Выберите продукт", "Choose a product")}</h2><p>{t("Котировка фиксирует сумму, продавца и срок оплаты", "The quote fixes the amount, seller, and payment deadline")}</p></div><CircleDollarSign size={22} /></div>
          {catalog?.products.length ? (
            <div className="payment-products">
              {catalog.products.map((product) => (
                <button type="button" key={product.rootHash} className={productHash === product.rootHash ? "active" : ""} onClick={() => setProductHash(product.rootHash)}>
                  <FileBox size={21} /><span><strong>{product.title}</strong><small title={product.rootHash}>{short(product.rootHash)}</small></span>
                  <b>{formatTokenAmount(network === "ton" && paymentAsset === "TON" ? (BigInt(product.priceUsdMicros) * 1000n).toString() : product.priceUsdMicros.toString(), paymentAsset)} <small>{paymentAsset}</small></b>
                  {productHash === product.rootHash && <Check size={17} />}
                </button>
              ))}
            </div>
          ) : (
            <div className="payment-empty"><FileBox size={25} /><strong>{t("Нет продуктов для оплаты", "No products to purchase")}</strong><span>{t("Добавьте игру — она появится в каталоге.", "Add a game and it will appear in the catalog.")}</span></div>
          )}
          {walletAvailable && (
            <label className="payment-wallet-select">
              <span><Wallet size={16} /> {t("Адрес плательщика", "Payer address")}</span>
              <select value={paymentAddress} disabled={busy} onChange={(event) => setPaymentAddress(event.target.value)}>
                {paymentWallets.map((wallet) => <option key={wallet.address} value={wallet.address}>{short(wallet.address)}</option>)}
              </select>
              <small>{t("Авторизация профиля не выбирает сеть оплаты автоматически.", "Profile authentication does not automatically select the payment network.")}</small>
            </label>
          )}
          {!selectedOwnedPurchase && !walletAvailable && <p className="payment-warning"><Wallet size={16} /> {t(`Сначала привяжите ${network === "evm" ? "EVM" : "TON Mainnet"}-кошелёк в профиле.`, `Link a ${network === "evm" ? "EVM" : "TON Mainnet"} wallet in your profile first.`)}</p>}
          {!selectedOwnedPurchase && walletAvailable && !networkEnabled && <p className="payment-warning"><ShieldCheck size={16} /> {t("Для этой сети нужно задать адреса контракта и продавца в конфигурации.", "The contract and seller addresses must be configured for this network.")}</p>}
          <button type="button" className="checkout-button" disabled={!selectedProduct || busy || (!selectedOwnedPurchase && (!paymentAddress || !walletAvailable || !networkEnabled))} onClick={() => {
            if (selectedOwnedPurchase) {
              setError(null);
              setCurrent(selectedOwnedPurchase);
            } else {
              void create();
            }
          }}>
            {busy ? <LoaderCircle className="spin" size={18} /> : selectedOwnedPurchase ? <KeyRound size={18} /> : <ChevronRight size={18} />}
            {selectedOwnedPurchase
              ? t("Куплено · открыть лицензию", "Owned · open license")
              : selectedProduct
                ? t(`Создать счёт на ${formatTokenAmount(selectedAmount, paymentAsset)} ${paymentAsset}`, `Create an invoice for ${formatTokenAmount(selectedAmount, paymentAsset)} ${paymentAsset}`)
                : t("Выберите продукт", "Choose a product")}
          </button>
        </section>
      ) : (
        <section className={`checkout-panel purchase-${current.status}`}>
          <div className="purchase-topline">
            <span className={`payment-status status-${current.status}`}><i />{STATUS_COPY[language][current.status]}</span>
            <button type="button" className="purchase-id" onClick={() => void copyId()} title={t("Копировать ID покупки", "Copy purchase ID")}>ID {short(current.id)} <Copy size={13} /></button>
          </div>
          <div className="purchase-product">
            <span><FileBox size={25} /></span><div><small>{t("Продукт", "Product")}</small><h2>{current.productTitle}</h2></div>
            <strong>{formatTokenAmount(current.amount, current.asset)} <small>{current.asset}</small></strong>
          </div>
          <ol className="payment-steps">
            <li className="done"><span><Check size={14} /></span><div><strong>{t("Счёт создан", "Invoice created")}</strong><small>{t("Цена и продавец зафиксированы", "Price and seller are fixed")}</small></div></li>
            <li className={current.submissionRef ? "done" : "active"}><span>{current.submissionRef ? <Check size={14} /> : "2"}</span><div><strong>{t("Подтверждение в кошельке", "Wallet confirmation")}</strong><small>{current.network === "evm" ? t("При необходимости сначала approve точной суммы USDC", "Approve the exact USDC amount first if needed") : "Jetton transfer via TON Connect"}</small></div></li>
            <li className={current.license ? "done" : current.submissionRef ? "active" : ""}><span>{current.license ? <Check size={14} /> : "3"}</span><div><strong>{t("Проверка и лицензия", "Verification and license")}</strong><small>{current.submissionRef ? t(`${current.confirmations} из ${current.requiredConfirmations} подтверждений`, `${current.confirmations} of ${current.requiredConfirmations} confirmations`) : t("После on-chain подтверждения", "After on-chain confirmation")}</small></div></li>
          </ol>
          {current.failureReason && <p className="payment-error" role="alert">{current.failureReason}</p>}
          <div className="purchase-meta">
            <span><Clock3 size={14} /> {current.status === "awaiting_payment" ? t(`Оплатить до ${new Date(current.expiresAtMs).toLocaleTimeString(locale, { hour: "2-digit", minute: "2-digit" })}`, `Pay by ${new Date(current.expiresAtMs).toLocaleTimeString(locale, { hour: "2-digit", minute: "2-digit" })}`) : t(`Сеть: ${current.network === "evm" ? "Base" : "TON"}`, `Network: ${current.network === "evm" ? "Base" : "TON"}`)}</span>
            <span title={current.buyerAddress}>{t("Покупатель:", "Buyer:")} {short(current.buyerAddress)}</span>
          </div>
          {current.license ? (
            <>
              <div className="license-card">
                <span><KeyRound size={24} /></span><div><small>{t("Лицензия активна", "License active")}</small><strong>{current.license.id}</strong><p>{t("Выдана", "Issued")} {new Date(current.license.issuedAtMs).toLocaleString(locale)}</p></div><BadgeCheck size={25} />
              </div>
              {!demo && (
                <button type="button" className="checkout-button" onClick={() => onDownload(current.productId, current.id)}>
                  <Download size={18} /> {t("Скачать продукт и подтверждать передачи", "Download product and verify transfers")}
                </button>
              )}
            </>
          ) : (
            <button type="button" className="checkout-button" disabled={busy || current.status === "expired" || current.status === "failed"} onClick={() => current.submissionRef ? void refreshCurrent() : void pay()}>
              {busy ? <LoaderCircle className="spin" size={18} /> : current.submissionRef ? <RefreshCw size={18} /> : <Wallet size={18} />}
              {busy ? t("Выполняем…", "Processing…") : current.submissionRef ? t("Проверить транзакцию", "Check transaction") : demo ? t("Сымитировать демо-платёж", "Simulate demo payment") : t(`Оплатить ${formatTokenAmount(current.amount, current.asset)} ${current.asset}`, `Pay ${formatTokenAmount(current.amount, current.asset)} ${current.asset}`)}
            </button>
          )}
          {(current.status === "confirmed" || current.status === "failed" || current.status === "expired") && (
            <button type="button" className="new-purchase-button" onClick={() => setCurrent(null)}>{t("Вернуться к продуктам", "Back to products")}</button>
          )}
          <p className="payment-security"><ShieldCheck size={15} /> {demo
            ? t("Демо-лицензия создаётся локально, без Rust-проверки и блокчейн-транзакции.", "The demo license is created locally, without Rust verification or a blockchain transaction.")
            : t("Лицензия выдаётся Rust-слоем только после проверки суммы, покупателя, продавца, продукта и ID.", "The Rust layer issues the license only after verifying the amount, buyer, seller, product, and ID.")}</p>
        </section>
      )}

      {error && <div className="payment-error" role="alert">{error}<button type="button" onClick={() => setError(null)}>{t("Закрыть", "Close")}</button></div>}

      <section className="purchase-history">
        <div className="section-heading"><div><h2>{t("История покупок", "Purchase history")}</h2><p>{t("Каждая покупка — отдельное финансовое обязательство", "Each purchase is a separate financial obligation")}</p></div><span>{purchases.length}</span></div>
        {purchases.length ? purchases.map((purchase) => {
          const explorer = explorerUrl(purchase);
          return (
            <div className="purchase-history-row" key={purchase.id}>
              <button type="button" className="purchase-history-main" onClick={() => setCurrent(purchase)}>
                <span className={`history-icon status-${purchase.status}`}><CircleDollarSign size={19} /></span>
                <span><strong>{purchase.productTitle}</strong><small>{purchase.network === "evm" ? "Base · USDC" : `TON · ${purchase.asset}`} · {STATUS_COPY[language][purchase.status]}</small></span>
                <b>{formatTokenAmount(purchase.amount, purchase.asset)} <small>{purchase.asset}</small></b>
                {!explorer && <ChevronRight size={16} />}
              </button>
              {explorer && <a className="purchase-explorer" href={explorer} target="_blank" rel="noreferrer" aria-label={t("Открыть транзакцию в обозревателе", "Open transaction in explorer")}><ExternalLink size={16} /></a>}
            </div>
          );
        }) : <div className="history-empty">{t("Здесь появятся счета, подтверждения и лицензии.", "Invoices, confirmations, and licenses will appear here.")}</div>}
      </section>
    </div>
  );
}
