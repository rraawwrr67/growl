import { invoke } from "@tauri-apps/api/core";
import { TonConnectUI } from "@tonconnect/ui";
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
}

interface TonProof {
  timestamp: number;
  domain: { lengthBytes: number; value: string };
  payload: string;
  signature: string;
}

const APP_URL = (import.meta.env.VITE_APP_URL?.trim() || "https://growl.app").replace(/\/+$/, "");
const TON_MANIFEST_URL = import.meta.env.VITE_TON_MANIFEST_URL?.trim()
  || `${APP_URL}/tonconnect-manifest.json`;
const CHAINS = [mainnet, polygon, bsc, base, arbitrum, optimism];

export type AuthStage = "connecting" | "browser" | "signing" | "verifying";
type AuthProgress = (stage: AuthStage) => void;

let activeEvmWallet: EvmWallet | null = null;
let tonUi: TonConnectUI | null = null;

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
    return invoke<AuthOutcome>("connect_evm_browser", { token: token ?? null });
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
  return outcome;
}

export async function getTonUi(): Promise<TonConnectUI> {
  if (tonUi) return tonUi;
  let manifestUrl: URL;
  try {
    manifestUrl = new URL(TON_MANIFEST_URL);
  } catch {
    throw new Error("VITE_TON_MANIFEST_URL должен содержать публичный HTTPS-адрес tonconnect-manifest.json.");
  }
  if (manifestUrl.protocol !== "https:") {
    throw new Error("TON Connect требует публичный HTTPS-адрес tonconnect-manifest.json.");
  }
  tonUi = new TonConnectUI({ manifestUrl: manifestUrl.toString() });
  await tonUi.connectionRestored;
  return tonUi;
}

export async function connectTon(token?: string, onProgress?: AuthProgress): Promise<AuthOutcome> {
  ensureDesktop();
  onProgress?.("connecting");
  const ui = await getTonUi();
  if (ui.connected) await ui.disconnect();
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
    const cleanup = () => {
      unsubscribeStatus();
      unsubscribeModal();
      unsubscribeSingleWalletModal();
      ui.setConnectRequestParameters(undefined);
    };
    const fail = (error: unknown) => {
      if (settled) return;
      settled = true;
      cleanup();
      reject(error instanceof Error ? error : new Error(String(error)));
    };
    const succeed = (outcome: AuthOutcome) => {
      if (settled) return;
      settled = true;
      cleanup();
      resolve(outcome);
    };
    const cancelled = (state: { status: string; closeReason?: string | null }) => {
      if (state.status === "closed" && state.closeReason === "action-cancelled") {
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
        const outcome = await invoke<AuthOutcome>("verify_ton", {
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
        succeed(outcome);
      })().catch(fail);
    }, fail);
    unsubscribeModal = ui.onModalStateChange(cancelled);
    unsubscribeSingleWalletModal = ui.onSingleWalletModalStateChange(cancelled);
    void ui.openModal().catch(fail);
  });
}

export function restoreAuth(): Promise<AuthOutcome | null> {
  ensureDesktop();
  return invoke<AuthOutcome | null>("resume_stored_session");
}

export async function logoutAuth(token: string): Promise<void> {
  ensureDesktop();
  await invoke<void>("logout", { token });
  if (tonUi?.connected) await tonUi.disconnect();
}
