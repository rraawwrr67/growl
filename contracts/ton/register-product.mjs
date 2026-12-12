import { readFileSync, writeFileSync } from "node:fs";
import { Address, beginCell, Cell } from "@ton/core";
import { TonConnect } from "@tonconnect/sdk";
import qrcode from "qrcode-terminal";

const RPC = "https://testnet.toncenter.com/api/v2";
const MANIFEST = "https://rraawwrr67.github.io/growl-ton-assets/public/tonconnect-manifest.json";
const deployment = JSON.parse(readFileSync(new URL("./deployments/testnet-latest.json", import.meta.url), "utf8"));
if (deployment.settlementVersion !== 2) {
  throw new Error("Legacy deployment cannot register content size/version; deploy the new contracts first");
}
const registry = Address.parse(deployment.contracts.content_registry);
const productId = process.env.PRODUCT_ID?.toLowerCase();
const price = BigInt(process.env.PRODUCT_PRICE_ATOMIC || process.env.PRODUCT_PRICE_MICROS || "1000000");
const reward = BigInt(process.env.PRODUCT_REWARD_MICROS || "1");
const productSize = BigInt(process.env.PRODUCT_SIZE_BYTES || "0");
const contentVersion = BigInt(process.env.CONTENT_VERSION || "1");
const metadata = BigInt(`0x${productId || "0"}`);
const productIdNumber = BigInt(`0x${productId || "0"}`);
const broadcast = process.argv.includes("--broadcast");
let lastRpcAt = 0;

if (!productId || !/^[0-9a-f]{64}$/.test(productId) || price <= 0n || reward <= 0n || productSize <= 0n || contentVersion < 0n) {
  throw new Error("Set PRODUCT_ID=<64 hex>, PRODUCT_PRICE_ATOMIC=<positive integer>, PRODUCT_SIZE_BYTES=<positive integer>, optional CONTENT_VERSION=1");
}

class MemoryStorage {
  values = new Map();
  async setItem(key, value) { this.values.set(key, value); }
  async getItem(key) { return this.values.get(key) ?? null; }
  async removeItem(key) { this.values.delete(key); }
}

async function rpc(method, params, allowMissing = false) {
  const delay = Math.max(0, 1100 - (Date.now() - lastRpcAt));
  if (delay) await new Promise((resolve) => setTimeout(resolve, delay));
  lastRpcAt = Date.now();
  const response = await fetch(`${RPC}/${method}`, {
    method: "POST",
    headers: { "Content-Type": "application/json", ...(process.env.TON_API_KEY ? { "X-API-Key": process.env.TON_API_KEY } : {}) },
    body: JSON.stringify(params),
    signal: AbortSignal.timeout(20_000),
  });
  if (!response.ok) throw new Error(`${method}: HTTP ${response.status}`);
  const body = await response.json();
  if (!body.ok) {
    if (allowMissing) return null;
    throw new Error(`${method}: ${body.error || "RPC error"}`);
  }
  return body.result;
}

function parseProduct(result) {
  if (!result?.stack?.length) return null;
  const entry = result.stack[0];
  const bytes = entry?.bytes ?? entry?.[1]?.bytes;
  if (!bytes) return null;
  const slice = Cell.fromBase64(bytes).beginParse();
  const product = {
    author: slice.loadAddress(),
    price: slice.loadCoins(),
    reward: slice.loadCoins(),
    active: slice.loadUint(1),
    metadata: slice.loadUintBig(256),
  };
  const content = slice.loadRef().beginParse();
  return { ...product, size: content.loadUintBig(64), version: content.loadUintBig(64) };
}

async function findProduct() {
  try {
    return parseProduct(await rpc("runGetMethod", {
      address: registry.toString(),
      method: "get_product",
      stack: [["num", productIdNumber.toString()],
      ],
    }, true));
  } catch (error) {
    console.warn(`Product lookup is not available: ${String(error)}`);
    return null;
  }
}

function matches(product, author) {
  return product && product.author.equals(author) && product.price === price
    && product.reward === reward && product.active === 1 && product.metadata === metadata
    && product.size === productSize && product.version === contentVersion;
}

async function connectWallet() {
  const walletName = process.env.TON_WALLET || "tonhub";
  const wallets = await TonConnect.getWallets();
  const selected = wallets.find((item) => item.appName === walletName);
  if (!selected?.bridgeUrl || !selected?.universalLink) throw new Error(`Unknown remote wallet: ${walletName}`);
  const connector = new TonConnect({
    manifestUrl: MANIFEST,
    storage: new MemoryStorage(),
    disableAutoPauseConnection: true,
  });
  const connected = new Promise((resolve, reject) => connector.onStatusChange((value) => value && resolve(value), reject));
  const link = connector.connect({ bridgeUrl: selected.bridgeUrl, universalLink: selected.universalLink });
  console.log(`Connect ${selected.name} in Testnet:`);
  qrcode.generate(link, { small: true });
  console.log(link);
  const wallet = await Promise.race([
    connected,
    new Promise((_, reject) => setTimeout(() => reject(new Error("TON Connect connection timed out")), 600_000)),
  ]);
  if (wallet.account.chain !== "-3") throw new Error("Wallet must use TON Testnet (-3)");
  return { connector, wallet };
}

const author = Address.parse(process.env.AUTHOR_ADDRESS || deployment.admin);
console.log(`Registry: ${registry.toString()}\nAuthor: ${author.toString()}\nProduct: ${productId}\nPrice: ${price} atomic units\nReceipt marker: ${reward}`);

const existing = await findProduct();
if (existing) {
  console.log(`On-chain product: author=${existing.author.toString()}, price=${existing.price}, reward=${existing.reward}, active=${existing.active}, metadata=${existing.metadata.toString(16)}`);
}
if (matches(existing, author) && process.env.SYNC_PRODUCT !== "1") {
  const report = {
    network: "testnet",
    productId,
    rootHash: productId,
    priceAtomic: price.toString(),
    receiptMarkerMicros: reward.toString(),
    metadata: productId,
    author: author.toString(),
    registry: registry.toString(),
    explorer: `https://testnet.tonviewer.com/${registry.toString()}`,
    registeredAt: new Date().toISOString(),
  };
  writeFileSync(new URL("./deployments/testnet-product-latest.json", import.meta.url), `${JSON.stringify(report, null, 2)}\n`);
  console.log("Product is already registered with identical terms; no transaction is needed. Saved deployments/testnet-product-latest.json");
  process.exit(0);
}

if (existing && !existing.author.equals(author)) {
  throw new Error("Existing product belongs to a different author");
}

if (broadcast) {
  const { connector, wallet } = await connectWallet();
  if (!Address.parse(wallet.account.address).equals(author)) {
    throw new Error(`Connected wallet is not the author/admin. Connected: ${wallet.account.address}; expected: ${author.toString()}`);
  }
  const payloadBuilder = beginCell()
    .storeUint(existing ? 0x47525002 : 0x47525001, 32).storeUint(0, 64)
    .storeUint(productIdNumber, 256).storeUint(metadata, 256)
    .storeCoins(price).storeCoins(reward)
    .storeUint(productSize, 64).storeUint(contentVersion, 64);
  if (existing) payloadBuilder.storeUint(1, 1);
  const payload = payloadBuilder.endCell().toBoc().toString("base64");
  try {
    await connector.sendTransaction({
      validUntil: Math.floor(Date.now() / 1000) + 300,
      network: "-3",
      from: wallet.account.address,
      messages: [{
        address: registry.toString({ urlSafe: true, bounceable: true, testOnly: true }),
        amount: "30000000",
        payload,
      }],
    });
  } catch (error) {
    console.warn(`Wallet response: ${String(error)}. Checking on-chain product before any retry.`);
  }

  const deadline = Date.now() + 180_000;
  while (Date.now() < deadline) {
    const product = await findProduct();
    if (matches(product, author)) {
      const report = {
        network: "testnet",
        productId,
        rootHash: productId,
        priceAtomic: price.toString(),
        receiptMarkerMicros: reward.toString(),
        metadata: productId,
        author: author.toString(),
        registry: registry.toString(),
        explorer: `https://testnet.tonviewer.com/${registry.toString()}`,
        registeredAt: new Date().toISOString(),
      };
      writeFileSync(new URL("./deployments/testnet-product-latest.json", import.meta.url), `${JSON.stringify(report, null, 2)}\n`);
      console.log("Product verified on-chain. Saved deployments/testnet-product-latest.json");
      await connector.disconnect();
      process.exit(0);
    }
    await new Promise((resolve) => setTimeout(resolve, 5000));
  }
  throw new Error("Product registration is not visible on-chain yet");
} else {
  console.log("Dry-run only. Add --broadcast to request the Tonhub transaction.");
}
