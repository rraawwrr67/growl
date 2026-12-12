import { invoke } from "@tauri-apps/api/core";
import { TonConnect, TonConnectUI } from "@tonconnect/ui";
import type { IStorage } from "@tonconnect/ui";
import { createWalletClient, custom } from "viem";
import type { EIP1193Provider } from "viem";
import { arbitrum, base, bsc, mainnet, optimism, polygon } from "viem/chains";
import { connectEvmWallet, selectEvmWallet } from "./evmWallet";
import type { EvmWallet } from "./evmWallet";

export { discoverEvmWallets, subscribeEvmWallets } from "./evmWallet";
export type { EvmWallet, EvmWalletInfo } from "./evmWallet";

export type WalletNetwork = "evm" | "ton";

export interface WalletIdentity {
  network: WalletNetwork;
  address: string;
  chainId: number;
  createdAtMs: number;
  lastVerifiedMs: number;
}

export interface Web3Profile {
  id: string;
  createdAtMs: number;
  wallets: WalletIdentity[];
  settings: Record<string, unknown>;
}

export interface AuthOutcome {
  token: string;
  expiresAtMs: number;
  profile: Web3Profile;
  linkedExistingProfile: boolean;
}

interface AuthChallenge {
  id: string;
  message: string | null;
  payload: string | null;
  domain: string;
}

interface TonProof {
  timestamp: number;
  domain: { lengthBytes: number; value: string };
  payload: string;
  signature: string;
}

const APP_URL = (import.meta.env.VITE_APP_URL?.trim()
  || "https://rraawwrr67.github.io/growl-ton-assets").replace(/\/+$/, "");
const TON_MANIFEST_URL = import.meta.env.VITE_TON_MANIFEST_URL?.trim()
  || `${APP_URL}/public/tonconnect-manifest.json`;
const CHAINS = [mainnet, polygon, bsc, base, arbitrum, optimism];
const TON_AUTH_TIMEOUT_MS = 10 * 60 * 1000;
const LEGACY_TON_CONNECTION_KEY = "ton-connect-storage_bridge-connection";

class MemoryStorage implements IStorage {
  private readonly values = new Map<string, string>();

  setItem(key: string, value: string): Promise<void> {
    this.values.set(key, value);
    return Promise.resolve();
  }

  getItem(key: string): Promise<string | null> {
    return Promise.resolve(this.values.get(key) ?? null);
  }

  removeItem(key: string): Promise<void> {
    this.values.delete(key);
    return Promise.resolve();
  }
}

export type AuthStage = "connecting" | "browser" | "signing" | "verifying";
type AuthProgress = (stage: AuthStage) => void;

let activeEvmWallet: EvmWallet | null = null;
let tonUi: TonConnectUI | null = null;
let restoredAuth: Promise<AuthOutcome | null> | null = null;
let unsubscribeTonDisconnect = () => {};
const tonDisconnectListeners = new Set<() => void>();

function cacheAuthOutcome(outcome: AuthOutcome | null) {
  restoredAuth = Promise.resolve(outcome);
}

function ensureDesktop() {
  if (!("__TAURI_INTERNALS__" in window)) {
    throw new Error("Подпись проверяется локально в десктоп-приложении Growl. Запустите Tauri-версию.");
  }
}

export async function getEvmProvider(): Promise<EIP1193Provider> {
  const wallet = activeEvmWallet ?? await selectEvmWallet();
  if (!wallet) {
    throw new Error("EVM-провайдер недоступен в Tauri WebView. Подпись и платежи через браузерный мост разделены; для этой операции подключите провайдер непосредственно в Growl.");
  }
  activeEvmWallet = wallet;
  return wallet.provider;
}

export async function connectEvm(
  token?: string,
  onProgress?: AuthProgress,
  rdns?: string,
): Promise<AuthOutcome> {
  ensureDesktop();
  onProgress?.("connecting");
  const wallet = await selectEvmWallet(rdns);
  if (!wallet) {
    // System WebViews do not normally contain the user's browser extensions.
    // The local Rust bridge opens the real browser; only a SIWE signature comes
    // back to Growl, never a key, seed phrase, or wallet session credential.
    onProgress?.("browser");
    const outcome = await invoke<AuthOutcome>("connect_evm_browser", { token: token ?? null });
    cacheAuthOutcome(outcome);
    return outcome;
  }
  const connected = await connectEvmWallet(wallet);
  const { address, chainId, provider } = connected;
  const challenge = await invoke<AuthChallenge>("create_evm_challenge", {
    address,
    chainId,
  });
  if (!challenge.message) throw new Error("Backend не создал SIWE-сообщение.");
  onProgress?.("signing");
  const chain = CHAINS.find((item) => item.id === chainId) ?? mainnet;
  const client = createWalletClient({ chain, transport: custom(provider) });
  const signature = await client.signMessage({
    account: address as `0x${string}`,
    message: challenge.message,
  });
  onProgress?.("verifying");
  const outcome = await invoke<AuthOutcome>("verify_evm", {
    challengeId: challenge.id,
    message: challenge.message,
    signature,
    token: token ?? null,
  });
  activeEvmWallet = wallet;
  cacheAuthOutcome(outcome);
  return outcome;
}

function tonManifestUrl(): string {
  let manifestUrl: URL;
  try {
    manifestUrl = new URL(TON_MANIFEST_URL);
  } catch {
    throw new Error("VITE_TON_MANIFEST_URL должен содержать публичный HTTPS-адрес tonconnect-manifest.json.");
  }
  if (manifestUrl.protocol !== "https:") {
    throw new Error("TON Connect требует публичный HTTPS-адрес tonconnect-manifest.json.");
  }
  return manifestUrl.toString();
}

function createTonUi(restoreConnection: boolean): TonConnectUI {
  if (typeof localStorage !== "undefined") {
    localStorage.removeItem(LEGACY_TON_CONNECTION_KEY);
  }
  const connector = new TonConnect({
    manifestUrl: tonManifestUrl(),
    storage: new MemoryStorage(),
    disableAutoPauseConnection: true,
    walletsListCacheTTLMs: 5 * 60 * 1000,
  });
  return new TonConnectUI({ connector, restoreConnection });
}

export async function getTonUi(): Promise<TonConnectUI> {
  if (tonUi) return tonUi;
  tonUi = createTonUi(true);
  await tonUi.connectionRestored;
  return tonUi;
}

function removeTonWidgetRoot() {
  if (typeof document !== "undefined") {
    document.getElementById("tc-widget-root")?.remove();
  }
}

export function subscribeTonDisconnect(listener: () => void): () => void {
  tonDisconnectListeners.add(listener);
  return () => tonDisconnectListeners.delete(listener);
}

function watchTonDisconnect(ui: TonConnectUI, outcome: AuthOutcome) {
  unsubscribeTonDisconnect();
  let handled = false;
  unsubscribeTonDisconnect = ui.onStatusChange((wallet) => {
    if (wallet || handled || tonUi !== ui) return;
    handled = true;
    cacheAuthOutcome(null);
    for (const listener of tonDisconnectListeners) listener();
    void invoke<void>("logout", { token: outcome.token }).catch(() => undefined);
  });
}

async function discardTonUi() {
  unsubscribeTonDisconnect();
  unsubscribeTonDisconnect = () => {};
  const previous = tonUi;
  tonUi = null;
  try {
    if (previous?.connected) {
      await previous.disconnect();
    } else {
      previous?.connector.pauseConnection();
    }
  } finally {
    removeTonWidgetRoot();
  }
}

async function createAuthTonUi(): Promise<TonConnectUI> {
  // Reusing TonConnectUI after disconnect can leave its remote provider alive
  // while suppressing subsequent status events. A fresh auth UI also avoids
  // waiting up to 12 seconds to restore an abandoned QR connection. Payments
  // still use getTonUi(), which retains the current in-memory connection.
  await discardTonUi();
  tonUi = createTonUi(false);
  await tonUi.connectionRestored;
  return tonUi;
}

let tonAuthenticationActive = false;

export async function connectTon(
  token?: string,
  onProgress?: AuthProgress,
): Promise<AuthOutcome> {
  ensureDesktop();
  if (tonAuthenticationActive) {
    throw new Error("Подключение TON уже выполняется. Завершите или отмените текущую попытку.");
  }
  tonAuthenticationActive = true;
  try {
    return await connectTonAttempt(token, onProgress);
  } finally {
    tonAuthenticationActive = false;
  }
}

async function connectTonAttempt(
  token?: string,
  onProgress?: AuthProgress,
): Promise<AuthOutcome> {
  onProgress?.("connecting");
  const ui = await createAuthTonUi();
  const challenge = await invoke<AuthChallenge>("create_ton_challenge");
  if (!challenge.payload) throw new Error("Backend не создал TON Proof payload.");
  ui.setConnectRequestParameters({
    state: "ready",
    value: { tonProof: challenge.payload },
  });

  return new Promise<AuthOutcome>((resolve, reject) => {
    let settled = false;
    let authenticating = false;
    let unsubscribeStatus = () => {};
    let unsubscribeModal = () => {};
    let unsubscribeSingleWalletModal = () => {};
    let timeout: ReturnType<typeof setTimeout> | undefined;
    const cleanup = () => {
      if (timeout) clearTimeout(timeout);
      unsubscribeStatus();
      unsubscribeModal();
      unsubscribeSingleWalletModal();
      ui.setConnectRequestParameters(undefined);
    };
    const fail = (error: unknown) => {
      if (settled) return;
      settled = true;
      cleanup();
      if (ui.connected) void ui.disconnect().catch(() => undefined);
      reject(error instanceof Error ? error : new Error(String(error)));
    };
    const succeed = (outcome: AuthOutcome) => {
      if (settled) return;
      settled = true;
      cleanup();
      cacheAuthOutcome(outcome);
      watchTonDisconnect(ui, outcome);
      resolve(outcome);
    };
    const cancelled = (state: { status: string; closeReason?: string | null }) => {
      // The current TON Connect UI reports `action-cancelled` even when the
      // single-wallet QR modal closes after a successful connection. The
      // connector is already connected before that close event is delivered.
      if (state.status === "closed" && state.closeReason === "action-cancelled"
        && !authenticating && !ui.connected) {
        fail(new Error("Подключение TON отменено."));
      }
    };

    unsubscribeStatus = ui.onStatusChange((wallet) => {
      if (!wallet || settled || authenticating) return;
      authenticating = true;
      void (async () => {
        onProgress?.("verifying");
        const reply = wallet.connectItems?.tonProof;
        if (!reply) {
          throw new Error("Кошелёк не вернул ton_proof. Выберите кошелёк с поддержкой TON Proof.");
        }
        if ("error" in reply) {
          throw new Error(reply.error.message || "Кошелёк отклонил запрос TON Proof.");
        }
        if (!wallet.account.publicKey) {
          throw new Error("Кошелёк не предоставил публичный ключ для сверки с StateInit.");
        }
        const proof: TonProof = reply.proof;
        let outcome: AuthOutcome;
        try {
          outcome = await invoke<AuthOutcome>("verify_ton", {
            challengeId: challenge.id,
            account: {
              address: wallet.account.address,
              chain: wallet.account.chain,
              publicKey: wallet.account.publicKey,
              walletStateInit: wallet.account.walletStateInit,
            },
            proof,
            token: token ?? null,
          });
        } catch (error) {
          const message = error instanceof Error ? error.message : String(error);
          if (!message.includes("invalid TON proof")) throw error;
          // Diagnose the untrusted envelope without exposing the payload,
          // signature, public key, or StateInit in logs and error messages.
          const domainMatches = proof.domain.value === challenge.domain
            && proof.domain.lengthBytes === new TextEncoder().encode(proof.domain.value).length;
          const payloadMatches = proof.payload === challenge.payload;
          const timestampDelta = Math.floor(Date.now() / 1000) - Number(proof.timestamp);
          throw new Error(
            `invalid TON proof (domain=${domainMatches ? "ok" : "mismatch"}; `
            + `payload=${payloadMatches ? "ok" : "mismatch"}; `
            + `timestampDelta=${Number.isFinite(timestampDelta) ? timestampDelta : "invalid"}s; `
            + `signatureChars=${proof.signature.length})`,
          );
        }
        succeed(outcome);
      })().catch(fail);
    }, fail);
    unsubscribeModal = ui.onModalStateChange(cancelled);
    unsubscribeSingleWalletModal = ui.onSingleWalletModalStateChange(cancelled);
    timeout = setTimeout(() => {
      fail(new Error("Время ожидания подключения TON истекло. Повторите попытку."));
      ui.closeModal();
      ui.closeSingleWalletModal();
    }, TON_AUTH_TIMEOUT_MS);
    void ui.openModal().catch(fail);
  });
}

export function restoreAuth(): Promise<AuthOutcome | null> {
  ensureDesktop();
  if (!restoredAuth) {
    restoredAuth = invoke<AuthOutcome | null>("resume_memory_session");
  }
  return restoredAuth;
}

export async function logoutAuth(token: string): Promise<void> {
  ensureDesktop();
  await invoke<void>("logout", { token });
  cacheAuthOutcome(null);
  await discardTonUi();
}
