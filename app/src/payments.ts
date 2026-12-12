import { invoke } from "@tauri-apps/api/core";
import { CHAIN } from "@tonconnect/ui";
import { Address, beginCell, Cell, contractAddress, storeStateInit, toNano } from "@ton/core";
import { createPublicClient, createWalletClient, custom } from "viem";
import { base } from "viem/chains";
import { getEvmProvider, getTonUi } from "./walletAuth";
import type { WalletNetwork } from "./walletAuth";

export type PaymentStatus = "awaiting_payment" | "submitted" | "confirming" | "confirmed" | "failed" | "expired";

export interface PaymentProduct {
  rootHash: string;
  title: string;
  priceUsdMicros: number;
}

export interface PaymentCatalog {
  products: PaymentProduct[];
  evmEnabled: boolean;
  tonEnabled: boolean;
  tonChainId: number;
  tonAsset: string;
}

export interface License {
  id: string;
  purchaseId: string;
  profileId: string;
  productId: string;
  network: WalletNetwork;
  chainId: number;
  txHash: string;
  issuedAtMs: number;
}

export interface Purchase {
  id: string;
  profileId: string;
  productId: string;
  productTitle: string;
  network: WalletNetwork;
  chainId: number;
  asset: "USDC" | "USDT" | "USDTT" | "TON";
  amount: string;
  priceUsdMicros: number;
  buyerAddress: string;
  sellerAddress: string;
  paymentContract: string;
  tokenAddress: string;
  status: PaymentStatus;
  submissionRef: string | null;
  txHash: string | null;
  blockNumber: number | null;
  confirmations: number;
  requiredConfirmations: number;
  createdAtMs: number;
  expiresAtMs: number;
  confirmedAtMs: number | null;
  failureReason: string | null;
  license: License | null;
}

const erc20Abi = [{
  type: "function", name: "allowance", stateMutability: "view",
  inputs: [{ name: "owner", type: "address" }, { name: "spender", type: "address" }],
  outputs: [{ type: "uint256" }],
}, {
  type: "function", name: "approve", stateMutability: "nonpayable",
  inputs: [{ name: "spender", type: "address" }, { name: "amount", type: "uint256" }],
  outputs: [{ type: "bool" }],
}] as const;

const paymentAbi = [{
  type: "function", name: "pay", stateMutability: "nonpayable", outputs: [],
  inputs: [
    { name: "purchaseId", type: "bytes32" },
    { name: "productId", type: "bytes32" },
    { name: "seller", type: "address" },
    { name: "amount", type: "uint256" },
    { name: "expiresAt", type: "uint64" },
  ],
}] as const;

export function paymentCatalog(token: string): Promise<PaymentCatalog> {
  return invoke("payment_catalog", { token });
}

export function listPurchases(token: string): Promise<Purchase[]> {
  return invoke("list_web3_purchases", { token });
}

export function createPurchase(token: string, rootHash: string, network: WalletNetwork, buyerAddress: string): Promise<Purchase> {
  return invoke("create_payment", { token, rootHash, network, buyerAddress });
}

export function submitPurchase(token: string, purchaseId: string, transaction: string): Promise<Purchase> {
  return invoke("submit_payment", { token, purchaseId, transaction });
}

export function refreshPurchase(token: string, purchaseId: string): Promise<Purchase> {
  return invoke("refresh_payment", { token, purchaseId });
}

export async function sendPurchaseTransaction(purchase: Purchase): Promise<string> {
  if (purchase.network === "evm") return sendEvm(purchase);
  return sendTon(purchase);
}

async function sendEvm(purchase: Purchase): Promise<string> {
  const provider = await getEvmProvider();
  const accounts = await provider.request({ method: "eth_requestAccounts" }) as string[];
  if (accounts[0]?.toLowerCase() !== purchase.buyerAddress.toLowerCase()) {
    throw new Error("Переключите EVM-кошелёк на адрес покупателя, привязанный к этой покупке.");
  }
  const chainId = await provider.request({ method: "eth_chainId" }) as string;
  if (Number.parseInt(chainId, 16) !== base.id) {
    await provider.request({ method: "wallet_switchEthereumChain", params: [{ chainId: `0x${base.id.toString(16)}` }] });
  }
  const transport = custom(provider);
  const publicClient = createPublicClient({ chain: base, transport });
  const wallet = createWalletClient({ chain: base, transport });
  const buyer = purchase.buyerAddress as `0x${string}`;
  const token = purchase.tokenAddress as `0x${string}`;
  const contract = purchase.paymentContract as `0x${string}`;
  const amount = BigInt(purchase.amount);
  const allowance = await publicClient.readContract({
    address: token, abi: erc20Abi, functionName: "allowance", args: [buyer, contract],
  });
  if (allowance < amount) {
    const approval = await wallet.writeContract({
      address: token, abi: erc20Abi, functionName: "approve", args: [contract, amount], account: buyer,
    });
    const approvalReceipt = await publicClient.waitForTransactionReceipt({ hash: approval });
    if (approvalReceipt.status !== "success") throw new Error("USDC allowance не был подтверждён.");
  }
  return wallet.writeContract({
    address: contract,
    abi: paymentAbi,
    functionName: "pay",
    args: [
      `0x${purchase.id}`, `0x${purchase.productId}`, purchase.sellerAddress as `0x${string}`,
      amount, BigInt(Math.floor(purchase.expiresAtMs / 1000)),
    ],
    account: buyer,
  });
}

export function tonStackCellBytes(entry: unknown): string | undefined {
  const value = Array.isArray(entry) ? entry[1] : entry;
  if (value && typeof value === "object" && "bytes" in value) {
    const bytes = (value as { bytes?: unknown }).bytes;
    return typeof bytes === "string" ? bytes : undefined;
  }
  return undefined;
}

export function makeTonJettonStateInit(owner: Address, master: Address, code: Cell) {
  const init = {
    code,
    data: beginCell()
      .storeCoins(0)
      .storeAddress(owner)
      .storeAddress(master)
      .storeRef(code)
      .endCell(),
  };
  return {
    address: contractAddress(0, init),
    boc: beginCell().store(storeStateInit(init)).endCell().toBoc().toString("base64"),
  };
}

function requiredTonChain(chainId: number): CHAIN {
  if (chainId === -3) return CHAIN.TESTNET;
  if (chainId === -239) return CHAIN.MAINNET;
  throw new Error(`Неподдерживаемый TON chain ID: ${chainId}.`);
}

function tonRpcEndpoint(chain: CHAIN): string {
  const configuredChain = import.meta.env.VITE_TON_CHAIN_ID?.trim();
  if (configuredChain && Number(configuredChain) !== (chain === CHAIN.TESTNET ? -3 : -239)) {
    throw new Error("VITE_TON_CHAIN_ID не совпадает с сетью платёжной котировки.");
  }
  if (import.meta.env.VITE_TON_API_URL) return import.meta.env.VITE_TON_API_URL;
  return chain === CHAIN.TESTNET
    ? "https://testnet.toncenter.com/api/v2/jsonRPC"
    : "https://toncenter.com/api/v2/jsonRPC";
}

async function sendNativeTon(purchase: Purchase): Promise<string> {
  const ui = await getTonUi();
  const account = ui.account;
  if (!account) throw new Error("TON-кошелёк не подключён.");
  const chain = requiredTonChain(purchase.chainId);
  if (account.chain !== chain) throw new Error("Сеть TON Connect не совпадает с покупкой.");
  if (Address.parse(account.address).toRawString() !== Address.parse(purchase.buyerAddress).toRawString()) {
    throw new Error("TON Connect использует другой адрес покупателя.");
  }
  const payload = beginCell()
    .storeUint(0x47525501, 32)
    .storeUint(BigInt(`0x${purchase.id.slice(0, 16)}`), 64)
    .storeUint(BigInt(`0x${purchase.id}`), 256)
    .storeUint(BigInt(`0x${purchase.productId}`), 256)
    .storeAddress(Address.parse(purchase.sellerAddress))
    .storeUint(Math.floor(purchase.expiresAtMs / 1000), 64)
    .endCell();
  const validUntil = Math.min(Math.floor(purchase.expiresAtMs / 1000), Math.floor(Date.now() / 1000) + 300);
  if (validUntil <= Math.floor(Date.now() / 1000)) throw new Error("Котировка истекла. Создайте новую покупку.");
  const result = await ui.sendTransaction({
    validUntil,
    network: chain,
    messages: [{
      address: Address.parse(purchase.paymentContract).toString({ urlSafe: true, bounceable: true, testOnly: chain === CHAIN.TESTNET }),
      amount: (BigInt(purchase.amount) + toNano("0.1")).toString(),
      payload: payload.toBoc().toString("base64"),
    }],
  });
  return result.boc;
}

async function sendTon(purchase: Purchase): Promise<string> {
  if (purchase.asset === "TON") return sendNativeTon(purchase);
  const ui = await getTonUi();
  const account = ui.account;
  if (!account) throw new Error("TON-кошелёк не подключён.");
  const chain = requiredTonChain(purchase.chainId);
  if (account.chain !== chain) {
    throw new Error(chain === CHAIN.TESTNET
      ? "Переключите TON Connect на Testnet, указанный в покупке."
      : "Переключите TON Connect на Mainnet, указанный в покупке.");
  }
  if (Address.parse(account.address).toRawString() !== Address.parse(purchase.buyerAddress).toRawString()) {
    throw new Error("Переключите TON Connect на адрес покупателя, привязанный к этой покупке.");
  }
  const endpoint = tonRpcEndpoint(chain);
  const apiKey = import.meta.env.VITE_TON_API_KEY || "";
  const owner = Address.parse(purchase.buyerAddress);
  const ownerSlice = beginCell().storeAddress(owner).endCell().toBoc().toString("base64");
  const response = await fetch(endpoint, {
    method: "POST",
    headers: { "Content-Type": "application/json", ...(apiKey ? { "X-API-Key": apiKey } : {}) },
    body: JSON.stringify({
      jsonrpc: "2.0", id: 1, method: "runGetMethod",
      params: { address: purchase.tokenAddress, method: "get_wallet_address", stack: [["tvm.Slice", ownerSlice]] },
    }),
  });
  if (!response.ok) throw new Error(`TON RPC вернул HTTP ${response.status}.`);
  const resolved = await response.json() as {
    ok?: boolean; error?: string; result?: { stack?: unknown[] };
  };
  const walletSlice = tonStackCellBytes(resolved.result?.stack?.[0]);
  if (resolved.ok === false || !walletSlice) throw new Error(resolved.error || "TON RPC не вернул Jetton-кошелёк.");
  const userJettonWallet = Cell.fromBase64(walletSlice).beginParse().loadAddress();
  let stateInit: string | undefined;
  await new Promise((resolve) => setTimeout(resolve, 1100));
  const stateResponse = await fetch(endpoint, {
    method: "POST",
    headers: { "Content-Type": "application/json", ...(apiKey ? { "X-API-Key": apiKey } : {}) },
    body: JSON.stringify({
      jsonrpc: "2.0", id: 2, method: "getAddressInformation",
      params: { address: userJettonWallet.toString() },
    }),
  });
  if (!stateResponse.ok) throw new Error(`TON RPC вернул HTTP ${stateResponse.status}.`);
  const stateBody = await stateResponse.json() as { result?: { state?: string } };
  if (stateBody.result?.state !== "active") {
    await new Promise((resolve) => setTimeout(resolve, 1100));
    const masterResponse = await fetch(endpoint, {
      method: "POST",
      headers: { "Content-Type": "application/json", ...(apiKey ? { "X-API-Key": apiKey } : {}) },
      body: JSON.stringify({
        jsonrpc: "2.0", id: 3, method: "runGetMethod",
        params: { address: purchase.tokenAddress, method: "get_jetton_data", stack: [] },
      }),
    });
    if (!masterResponse.ok) throw new Error(`TON RPC вернул HTTP ${masterResponse.status}.`);
    const masterBody = await masterResponse.json() as { result?: { stack?: unknown[] } };
    const codeBytes = tonStackCellBytes(masterBody.result?.stack?.at(-1));
    if (!codeBytes) throw new Error("TON RPC не вернул код Jetton wallet.");
    const initial = makeTonJettonStateInit(owner, Address.parse(purchase.tokenAddress), Cell.fromBase64(codeBytes));
    if (!initial.address.equals(userJettonWallet)) {
      throw new Error("Jetton StateInit не совпадает с адресом из Master.");
    }
    stateInit = initial.boc;
  }
  const queryId = BigInt(`0x${purchase.id.slice(0, 16)}`);
  const forwardPayload = beginCell()
    .storeUint(BigInt(`0x${purchase.id}`), 256)
    .storeUint(BigInt(`0x${purchase.productId}`), 256)
    .storeAddress(Address.parse(purchase.sellerAddress))
    .storeUint(Math.floor(purchase.expiresAtMs / 1000), 64)
    .endCell();
  const body = beginCell()
    .storeUint(0x0f8a7ea5, 32)
    .storeUint(queryId, 64)
    .storeCoins(BigInt(purchase.amount))
    .storeAddress(Address.parse(purchase.paymentContract))
    .storeAddress(owner)
    .storeBit(false)
    .storeCoins(toNano("0.03"))
    .storeBit(true)
    .storeRef(forwardPayload)
    .endCell();
  const validUntil = Math.min(Math.floor(purchase.expiresAtMs / 1000), Math.floor(Date.now() / 1000) + 300);
  if (validUntil <= Math.floor(Date.now() / 1000)) throw new Error("Котировка истекла. Создайте новую покупку.");
  const result = await ui.sendTransaction({
    validUntil,
    network: chain,
    messages: [{
      address: userJettonWallet.toString({ urlSafe: true, bounceable: true, testOnly: chain === CHAIN.TESTNET }),
      amount: toNano("0.1").toString(),
      stateInit,
      payload: body.toBoc().toString("base64"),
    }],
  });
  return result.boc;
}

export function formatTokenAmount(atomic: string, asset = "USDT"): string {
  const value = BigInt(atomic);
  const decimals = asset === "TON" ? 9n : 6n;
  const base = 10n ** decimals;
  const whole = value / base;
  const fraction = (value % base).toString().padStart(Number(decimals), "0").slice(0, 2);
  return `${whole.toLocaleString("ru-RU")}.${fraction}`;
}
