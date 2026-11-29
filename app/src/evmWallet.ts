import type { EIP1193Provider } from "viem";

export interface EvmWalletInfo {
  uuid: string;
  name: string;
  icon: string;
  rdns: string;
}

export interface EvmWallet {
  info: EvmWalletInfo;
  provider: EIP1193Provider;
}

export interface ConnectedEvmWallet extends EvmWallet {
  address: string;
  chainId: number;
}

declare global {
  interface Window {
    ethereum?: EIP1193Provider & { isMetaMask?: boolean; isRabby?: boolean };
  }
}

const announced = new Map<string, EvmWallet>();
const subscribers = new Set<(wallets: EvmWallet[]) => void>();
let discoveryStarted = false;

function walletList(): EvmWallet[] {
  // window.ethereum is only a backwards-compatible fallback. Using it alongside
  // EIP-6963 would show the same extension twice and reintroduce wallet races.
  if (announced.size > 0) return [...announced.values()];
  const provider = typeof window === "undefined" ? undefined : window.ethereum;
  if (!provider || typeof provider.request !== "function") return [];
  const name = provider.isRabby ? "Rabby" : provider.isMetaMask ? "MetaMask" : "Browser wallet";
  const rdns = provider.isRabby ? "io.rabby" : provider.isMetaMask ? "io.metamask" : "legacy.injected";
  return [{
    info: { uuid: "legacy-window-ethereum", name, icon: "", rdns },
    provider,
  }];
}

function notify() {
  const wallets = walletList();
  subscribers.forEach((listener) => listener(wallets));
}

function isWalletDetail(value: unknown): value is EvmWallet {
  if (!value || typeof value !== "object") return false;
  const candidate = value as Partial<EvmWallet>;
  const info = candidate.info;
  return Boolean(
    info
    && typeof info.uuid === "string" && info.uuid
    && typeof info.name === "string" && info.name
    && typeof info.icon === "string"
    && typeof info.rdns === "string" && info.rdns
    && candidate.provider
    && typeof candidate.provider.request === "function"
  );
}

function startDiscovery() {
  if (discoveryStarted || typeof window === "undefined") return;
  discoveryStarted = true;
  // EIP-6963 requires this listener to remain for the page lifetime: an
  // extension may announce itself after the initial discovery request.
  window.addEventListener("eip6963:announceProvider", (event) => {
    const detail = (event as CustomEvent<unknown>).detail;
    if (!isWalletDetail(detail)) return;
    announced.set(detail.info.uuid, { info: { ...detail.info }, provider: detail.provider });
    notify();
  });
  window.dispatchEvent(new Event("eip6963:requestProvider"));
}

export function subscribeEvmWallets(listener: (wallets: EvmWallet[]) => void): () => void {
  startDiscovery();
  subscribers.add(listener);
  listener(walletList());
  return () => subscribers.delete(listener);
}

export async function discoverEvmWallets(waitMs = 150): Promise<EvmWallet[]> {
  startDiscovery();
  // A second request is intentional: extensions already loaded before the
  // module answer it, while late extensions remain covered by the listener.
  window.dispatchEvent(new Event("eip6963:requestProvider"));
  if (waitMs > 0) await new Promise((resolve) => setTimeout(resolve, waitMs));
  return walletList();
}

export async function selectEvmWallet(rdns?: string): Promise<EvmWallet | null> {
  const wallets = await discoverEvmWallets();
  if (rdns) {
    const selected = wallets.find((wallet) => wallet.info.rdns === rdns);
    if (!selected) throw new Error(`Кошелёк ${rdns} больше не обнаружен. Обновите список.`);
    return selected;
  }
  if (wallets.length === 1) return wallets[0];
  if (wallets.length > 1) throw new Error("Обнаружено несколько EVM-кошельков. Выберите конкретный кошелёк.");
  return null;
}

export async function connectEvmWallet(wallet: EvmWallet): Promise<ConnectedEvmWallet> {
  const accounts = await wallet.provider.request({ method: "eth_requestAccounts" }) as unknown;
  if (!Array.isArray(accounts) || typeof accounts[0] !== "string" || !accounts[0]) {
    throw new Error("Кошелёк не предоставил адрес.");
  }
  const chain = await wallet.provider.request({ method: "eth_chainId" }) as unknown;
  const chainId = typeof chain === "string" && /^0x[0-9a-f]+$/i.test(chain)
    ? Number.parseInt(chain.slice(2), 16)
    : Number.NaN;
  if (!Number.isSafeInteger(chainId) || chainId <= 0) {
    throw new Error("Кошелёк вернул некорректный chain ID.");
  }
  return { ...wallet, address: accounts[0], chainId };
}
