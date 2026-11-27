import { useCallback, useEffect, useRef, useState } from "react";
import { ExternalLink, RefreshCw, WalletCards } from "lucide-react";
import { demoWalletBalances, loadWalletBalances } from "./walletBalances";
import type { WalletBalance } from "./walletBalances";
import type { Web3Profile } from "./walletAuth";

function shortAddress(address: string): string {
  return `${address.slice(0, 10)}…${address.slice(-8)}`;
}

function explorerUrl(balance: WalletBalance): string {
  return balance.network === "evm"
    ? `https://basescan.org/address/${balance.address}`
    : `https://tonscan.org/address/${encodeURIComponent(balance.address)}`;
}

export default function WalletBalances({ profile, demo }: { profile: Web3Profile; demo: boolean }) {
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
        <div><h2>Балансы по сетям</h2><p>Read-only запросы к Base и TON для каждого привязанного адреса</p></div>
        <button type="button" className="icon-action" onClick={() => void refresh()} disabled={loading} aria-label="Обновить балансы" title="Обновить балансы">
          <RefreshCw size={17} className={loading ? "spin" : ""} />
        </button>
      </div>
      {loading && balances.length === 0 ? (
        <div className="chain-balance-loading"><RefreshCw size={20} className="spin" /><span>Получаем состояние аккаунтов…</span></div>
      ) : (
        <div className="chain-balance-list" aria-live="polite">
          {balances.map((balance) => (
            <article className="chain-balance-row" key={balance.key}>
              <div className="chain-balance-account">
                <span className={`balance-network-mark ${balance.network}`}><WalletCards size={17} /></span>
                <div><strong>{balance.chainName}</strong><span title={balance.address}>{shortAddress(balance.address)}</span></div>
                {!demo && <a href={explorerUrl(balance)} target="_blank" rel="noreferrer" aria-label={`Открыть адрес ${balance.chainName} в обозревателе`}><ExternalLink size={14} /></a>}
              </div>
              <div className="chain-balance-assets">
                {balance.assets.map((asset) => (
                  <div key={asset.symbol} title={asset.error ?? `${asset.raw} атомарных единиц`}>
                    <strong>{asset.display}</strong><span>{asset.symbol}</span>
                    {asset.error && <small>Недоступно</small>}
                  </div>
                ))}
              </div>
            </article>
          ))}
        </div>
      )}
      <p className="wallet-security-note">{demo ? "Демонстрационные значения, не on-chain данные." : "Ошибка одного актива не скрывает остальные балансы. Повторите запрос при ограничении RPC."}</p>
    </section>
  );
}
