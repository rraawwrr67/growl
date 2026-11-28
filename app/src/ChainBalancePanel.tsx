import { useCallback, useEffect, useRef, useState } from "react";
import { ExternalLink, RefreshCw, WalletCards } from "lucide-react";
import { demoWalletBalances, loadWalletBalances } from "./walletBalances";
import type { WalletBalance } from "./walletBalances";
import type { Web3Profile } from "./walletAuth";
import { useTranslation } from "./language";

function shortAddress(address: string): string {
  return `${address.slice(0, 10)}…${address.slice(-8)}`;
}

function explorerUrl(balance: WalletBalance): string {
  return balance.network === "evm"
    ? `https://basescan.org/address/${balance.address}`
    : `https://tonscan.org/address/${encodeURIComponent(balance.address)}`;
}

export default function WalletBalances({ profile, demo }: { profile: Web3Profile; demo: boolean }) {
  const t = useTranslation();
  const [balances, setBalances] = useState<WalletBalance[]>([]);
  const [loading, setLoading] = useState(true);
  const requestId = useRef(0);

  const refresh = useCallback(async () => {
    const id = ++requestId.current;
    setLoading(true);
    if (demo) {
      setBalances(demoWalletBalances(profile));
      setLoading(false);
      return;
    }
    const next = await loadWalletBalances(profile);
    if (requestId.current === id) {
      setBalances(next);
      setLoading(false);
    }
  }, [demo, profile]);

  useEffect(() => {
    void refresh();
    return () => { requestId.current += 1; };
  }, [refresh]);

  return (
    <section className="wallet-section chain-balances" aria-busy={loading}>
      <div className="section-heading">
        <div><h2>{t("Балансы по сетям", "Balances by network")}</h2><p>{t("Read-only запросы к Base и TON для каждого привязанного адреса", "Read-only requests to Base and TON for every linked address")}</p></div>
        <button type="button" className="icon-action" onClick={() => void refresh()} disabled={loading} aria-label={t("Обновить балансы", "Refresh balances")} title={t("Обновить балансы", "Refresh balances")}>
          <RefreshCw size={17} className={loading ? "spin" : ""} />
        </button>
      </div>
      {loading && balances.length === 0 ? (
        <div className="chain-balance-loading"><RefreshCw size={20} className="spin" /><span>{t("Получаем состояние аккаунтов…", "Loading account states…")}</span></div>
      ) : (
        <div className="chain-balance-list" aria-live="polite">
          {balances.map((balance) => (
            <article className="chain-balance-row" key={balance.key}>
              <div className="chain-balance-account">
                <span className={`balance-network-mark ${balance.network}`}><WalletCards size={17} /></span>
                <div><strong>{balance.chainName}</strong><span title={balance.address}>{shortAddress(balance.address)}</span></div>
                {!demo && <a href={explorerUrl(balance)} target="_blank" rel="noreferrer" aria-label={t(`Открыть адрес ${balance.chainName} в обозревателе`, `Open ${balance.chainName} address in explorer`)}><ExternalLink size={14} /></a>}
              </div>
              <div className="chain-balance-assets">
                {balance.assets.map((asset) => (
                  <div key={asset.symbol} title={asset.error ?? t(`${asset.raw} атомарных единиц`, `${asset.raw} atomic units`)}>
                    <strong>{asset.display}</strong><span>{asset.symbol}</span>
                    {asset.error && <small>{t("Недоступно", "Unavailable")}</small>}
                  </div>
                ))}
              </div>
            </article>
          ))}
        </div>
      )}
      <p className="wallet-security-note">{demo ? t("Демонстрационные значения, не on-chain данные.", "Demo values, not on-chain data.") : t("Ошибка одного актива не скрывает остальные балансы. Повторите запрос при ограничении RPC.", "One asset error does not hide the other balances. Retry if the RPC is rate-limited.")}</p>
    </section>
  );
}
