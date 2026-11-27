import { invoke } from "@tauri-apps/api/core";
import { TonConnectUI } from "@tonconnect/ui";
import EthereumProvider from "@walletconnect/ethereum-provider";
import { createWalletClient, custom } from "viem";
import { arbitrum, base, bsc, mainnet, optimism, polygon } from "viem/chains";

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

const APP_URL = import.meta.env.VITE_APP_URL || "https://growl.app";
const PROJECT_ID = import.meta.env.VITE_WALLETCONNECT_PROJECT_ID || "";
const TON_MANIFEST_URL = import.meta.env.VITE_TON_MANIFEST_URL || "";
const CHAINS = [mainnet, polygon, bsc, base, arbitrum, optimism];

let evmProvider: EthereumProvider | null = null;
let tonUi: TonConnectUI | null = null;

function ensureDesktop() {
  if (!("__TAURI_INTERNALS__" in window)) {
    throw new Error("Подпись проверяется локально в десктоп-приложении Growl. Запустите Tauri-версию.");
  }
}

export async function getEvmProvider(): Promise<EthereumProvider> {
  if (evmProvider) return evmProvider;
  if (!PROJECT_ID) {
    throw new Error("Не задан VITE_WALLETCONNECT_PROJECT_ID. Добавьте публичный Project ID в app/.env.");
  }
  evmProvider = await EthereumProvider.init({
    projectId: PROJECT_ID,
    chains: [mainnet.id],
    optionalChains: CHAINS.slice(1).map((chain) => chain.id),
    methods: [
      "personal_sign", "eth_accounts", "eth_requestAccounts", "eth_chainId",
      "eth_sendTransaction", "eth_call", "eth_getTransactionReceipt", "wallet_switchEthereumChain",
    ],
    events: ["accountsChanged", "chainChanged"],
    showQrModal: true,
    metadata: {
      name: "Growl",
      description: "Децентрализованный P2P-маркетплейс цифрового контента",
      url: APP_URL,
      icons: [`${APP_URL}/icon.svg`],
    },
  });
  return evmProvider;
}

export async function connectEvm(token?: string): Promise<AuthOutcome> {
  ensureDesktop();
  const provider = await getEvmProvider();
  if (!provider.connected || provider.accounts.length === 0) {
    await provider.connect();
  }
  const chainId = provider.chainId;
  const address = provider.accounts[0];
  if (!address) throw new Error("Кошелёк не предоставил адрес.");
  const challenge = await invoke<AuthChallenge>("create_evm_challenge", {
    address,
    chainId,
  });
  if (!challenge.message) throw new Error("Backend не создал SIWE-сообщение.");
  const chain = CHAINS.find((item) => item.id === chainId) ?? mainnet;
  const client = createWalletClient({ chain, transport: custom(provider) });
  const signature = await client.signMessage({
    account: address as `0x${string}`,
    message: challenge.message,
  });
  return invoke<AuthOutcome>("verify_evm", {
    challengeId: challenge.id,
    message: challenge.message,
    signature,
    token: token ?? null,
  });
}

export async function getTonUi(): Promise<TonConnectUI> {
  if (tonUi) return tonUi;
  if (!TON_MANIFEST_URL) {
    throw new Error("Не задан VITE_TON_MANIFEST_URL. Добавьте публичный URL tonconnect-manifest.json в app/.env.");
  }
  tonUi = new TonConnectUI({ manifestUrl: TON_MANIFEST_URL });
  await tonUi.connectionRestored;
  return tonUi;
}

export async function connectTon(token?: string): Promise<AuthOutcome> {
  ensureDesktop();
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
    let unsubscribeStatus = () => {};
    let unsubscribeModal = () => {};
    const cleanup = () => {
      unsubscribeStatus();
      unsubscribeModal();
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

    unsubscribeStatus = ui.onStatusChange((wallet) => {
      if (!wallet || settled) return;
      void (async () => {
        const reply = wallet.connectItems?.tonProof;
        if (!reply || !("proof" in reply)) {
          throw new Error("Кошелёк не вернул ton_proof. Выберите кошелёк с поддержкой TON Proof.");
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
    unsubscribeModal = ui.onModalStateChange((state) => {
      if (state.status === "closed" && state.closeReason === "action-cancelled") {
        fail(new Error("Подключение TON отменено."));
      }
    });
    void ui.openModal().catch(fail);
  });
}

export function resumeAuth(token: string): Promise<Web3Profile> {
  ensureDesktop();
  return invoke<Web3Profile>("resume_session", { token });
}

export async function logoutAuth(token: string): Promise<void> {
  ensureDesktop();
  await invoke<void>("logout", { token });
  if (tonUi?.connected) await tonUi.disconnect();
}
