import { Address, beginCell, Cell } from "@ton/core";
import { createPublicClient, formatUnits, http } from "viem";
import { base } from "viem/chains";
import type { Web3Profile, WalletIdentity } from "./walletAuth";

export interface AssetBalance {
  symbol: "ETH" | "USDC" | "TON" | "USDT";
  raw: string;
  decimals: number;
  display: string;
  error: string | null;
}

export interface WalletBalance {
  key: string;
  network: WalletIdentity["network"];
  chainId: number;
  chainName: string;
  address: string;
  assets: AssetBalance[];
  refreshedAtMs: number;
}

const BASE_USDC = import.meta.env.VITE_EVM_USDC_ADDRESS || "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913";
const TON_USDT_MASTER = import.meta.env.VITE_TON_USDT_MASTER || "EQCxE6mUtQJKFnGfaROTKOt1lZbDiiX1kCixRv7Nw2Id_sDs";
const EVM_RPC_URL = import.meta.env.VITE_EVM_RPC_URL || "https://mainnet.base.org";

const erc20BalanceAbi = [{
  type: "function", name: "balanceOf", stateMutability: "view",
  inputs: [{ name: "owner", type: "address" }],
  outputs: [{ name: "", type: "uint256" }],
}] as const;

function displayAmount(raw: bigint, decimals: number): string {
  const value = Number(formatUnits(raw, decimals));
  if (!Number.isFinite(value)) return formatUnits(raw, decimals);
  return new Intl.NumberFormat("ru-RU", {
    minimumFractionDigits: 0,
    maximumFractionDigits: value > 0 && value < 0.001 ? 6 : 4,
  }).format(value);
}

function failedAsset(symbol: AssetBalance["symbol"], decimals: number, error: unknown): AssetBalance {
  return {
    symbol,
    raw: "0",
    decimals,
    display: "—",
    error: error instanceof Error ? error.message : String(error),
  };
}

async function loadEvmBalance(wallet: WalletIdentity): Promise<WalletBalance> {
  const address = wallet.address as `0x${string}`;
  const client = createPublicClient({ chain: base, transport: http(EVM_RPC_URL, { timeout: 12_000 }) });
  const [native, usdc] = await Promise.allSettled([
    client.getBalance({ address }),
    client.readContract({
      address: BASE_USDC as `0x${string}`,
      abi: erc20BalanceAbi,
      functionName: "balanceOf",
      args: [address],
    }),
  ]);
  return {
    key: `evm:${wallet.address}`,
    network: "evm",
    chainId: base.id,
    chainName: "Base",
    address: wallet.address,
    refreshedAtMs: Date.now(),
    assets: [
      native.status === "fulfilled"
        ? { symbol: "ETH", raw: native.value.toString(), decimals: 18, display: displayAmount(native.value, 18), error: null }
        : failedAsset("ETH", 18, native.reason),
      usdc.status === "fulfilled"
        ? { symbol: "USDC", raw: usdc.value.toString(), decimals: 6, display: displayAmount(usdc.value, 6), error: null }
        : failedAsset("USDC", 6, usdc.reason),
    ],
  };
}

type TonStackEntry = { type?: string; bytes?: string; value?: string } | [string, string];

interface TonRpcResult {
  ok?: boolean;
  error?: string;
  result?: unknown;
}

function tonEndpoint(chainId: number): string {
  const configuredChain = import.meta.env.VITE_TON_CHAIN_ID?.trim();
  if (configuredChain && Number(configuredChain) !== chainId) {
    throw new Error("VITE_TON_CHAIN_ID не совпадает с сетью кошелька.");
  }
  if (import.meta.env.VITE_TON_API_URL) return import.meta.env.VITE_TON_API_URL;
  return chainId === -3
    ? "https://testnet.toncenter.com/api/v2/jsonRPC"
    : "https://toncenter.com/api/v2/jsonRPC";
}

async function tonRpc(chainId: number, method: string, params: Record<string, unknown>): Promise<unknown> {
  const apiKey = import.meta.env.VITE_TON_API_KEY || "";
  const response = await fetch(tonEndpoint(chainId), {
    method: "POST",
    headers: { "Content-Type": "application/json", ...(apiKey ? { "X-API-Key": apiKey } : {}) },
    body: JSON.stringify({ jsonrpc: "2.0", id: 1, method, params }),
    signal: AbortSignal.timeout(12_000),
  });
  if (!response.ok) throw new Error(`TON RPC вернул HTTP ${response.status}.`);
  const body = await response.json() as TonRpcResult;
  if (body.ok === false) throw new Error(body.error || "TON RPC отклонил запрос.");
  return body.result;
}

function stackValue(entry: TonStackEntry | undefined): string {
  if (!entry) throw new Error("TON RPC вернул неполный TVM stack.");
  if (Array.isArray(entry)) return entry[1];
  const value = entry.bytes ?? entry.value;
  if (!value) throw new Error("TON RPC вернул пустое значение TVM stack.");
  return value;
}

async function loadTonBalance(wallet: WalletIdentity): Promise<WalletBalance> {
  const owner = Address.parse(wallet.address);
  const nativeResult = await tonRpc(wallet.chainId, "getAddressBalance", { address: owner.toString() });
  if (typeof nativeResult !== "string" && typeof nativeResult !== "number") {
    throw new Error("TON RPC не вернул баланс аккаунта.");
  }
  const native = BigInt(nativeResult);
  const assets: AssetBalance[] = [{
    symbol: "TON", raw: native.toString(), decimals: 9,
    display: displayAmount(native, 9), error: null,
  }];

  if (wallet.chainId === -239 || wallet.chainId === -3) {
    try {
      const ownerSlice = beginCell().storeAddress(owner).endCell().toBoc().toString("base64");
      const walletResult = await tonRpc(wallet.chainId, "runGetMethod", {
        address: TON_USDT_MASTER,
        method: "get_wallet_address",
        stack: [["tvm.Slice", ownerSlice]],
      }) as { stack?: TonStackEntry[] };
      const jettonWallet = Cell.fromBase64(stackValue(walletResult.stack?.[0])).beginParse().loadAddress();
      const dataResult = await tonRpc(wallet.chainId, "runGetMethod", {
        address: jettonWallet.toString(), method: "get_wallet_data", stack: [],
      }) as { stack?: TonStackEntry[] };
      const raw = BigInt(stackValue(dataResult.stack?.[0]));
      assets.push({ symbol: "USDT", raw: raw.toString(), decimals: 6, display: displayAmount(raw, 6), error: null });
    } catch (error) {
      assets.push(failedAsset("USDT", 6, error));
    }
  }

  return {
    key: `ton:${wallet.chainId}:${wallet.address}`,
    network: "ton",
    chainId: wallet.chainId,
    chainName: wallet.chainId === -239 ? "TON Mainnet" : "TON Testnet",
    address: wallet.address,
    refreshedAtMs: Date.now(),
    assets,
  };
}

export async function loadWalletBalances(profile: Web3Profile): Promise<WalletBalance[]> {
  const balances = await Promise.all(profile.wallets.map(async (wallet) => {
    try {
      return wallet.network === "evm" ? await loadEvmBalance(wallet) : await loadTonBalance(wallet);
    } catch (error) {
      return {
        key: `${wallet.network}:${wallet.chainId}:${wallet.address}`,
        network: wallet.network,
        chainId: wallet.network === "evm" ? base.id : wallet.chainId,
        chainName: wallet.network === "evm" ? "Base" : wallet.chainId === -239 ? "TON Mainnet" : "TON Testnet",
        address: wallet.address,
        refreshedAtMs: Date.now(),
        assets: [failedAsset(wallet.network === "evm" ? "ETH" : "TON", wallet.network === "evm" ? 18 : 9, error)],
      } satisfies WalletBalance;
    }
  }));
  return balances;
}

export function demoWalletBalances(profile: Web3Profile): WalletBalance[] {
  return profile.wallets.map((wallet, index) => ({
    key: `${wallet.network}:${wallet.chainId}:${wallet.address}`,
    network: wallet.network,
    chainId: wallet.network === "evm" ? base.id : wallet.chainId,
    chainName: wallet.network === "evm" ? "Base" : wallet.chainId === -239 ? "TON Mainnet" : "TON Testnet",
    address: wallet.address,
    refreshedAtMs: Date.now(),
    assets: wallet.network === "evm" ? [
      { symbol: "ETH", raw: "284200000000000000", decimals: 18, display: "0,2842", error: null },
      { symbol: "USDC", raw: String(128_450_000n + BigInt(index) * 1_000_000n), decimals: 6, display: displayAmount(128_450_000n + BigInt(index) * 1_000_000n, 6), error: null },
    ] : [
      { symbol: "TON", raw: "42180000000", decimals: 9, display: "42,18", error: null },
      ...(wallet.chainId === -239 ? [{ symbol: "USDT" as const, raw: "86200000", decimals: 6, display: "86,2", error: null }] : []),
    ],
  }));
}
