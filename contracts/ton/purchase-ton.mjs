import { readFileSync, writeFileSync } from "node:fs";
import { Address, beginCell, Cell, toNano } from "@ton/core";
import { TonConnect } from "@tonconnect/sdk";
import qrcode from "qrcode-terminal";

const RPC = "https://testnet.toncenter.com/api/v2";
const MANIFEST = "https://rraawwrr67.github.io/growl-ton-assets/public/tonconnect-manifest.json";
const deployment = JSON.parse(readFileSync(new URL("./deployments/testnet-latest.json", import.meta.url), "utf8"));
if (deployment.settlementVersion !== 2 || deployment.asset !== "TON") {
  throw new Error("Deploy the native TON settlementVersion=2 contracts first");
}
const evidence = JSON.parse(readFileSync(process.env.REPORT_FILE || "", "utf8"));
const report = evidence.report ?? evidence;
const purchaseId = BigInt(`0x${report.purchaseId}`);
const productId = BigInt(`0x${report.productId}`);
const buyer = Address.parse(report.buyerAddress);
const seller = Address.parse(process.env.SELLER_ADDRESS || deployment.admin);
const amount = BigInt(report.distributionBudget) * 10n;
if (amount !== toNano("10") || report.status !== "completed") {
  throw new Error("The live smoke scenario requires a completed 10 TON purchase report");
}
const broadcast = process.argv.includes("--broadcast");
const purchaseManager = Address.parse(deployment.contracts.purchase_manager);
const escrow = Address.parse(deployment.contracts.distribution_escrow);
let lastRpcAt = 0;

async function rpc(method, params) {
  for (let attempt = 0; attempt < 6; attempt += 1) {
    const delay = Math.max(0, 1100 - (Date.now() - lastRpcAt));
    if (delay) await new Promise((resolve) => setTimeout(resolve, delay));
    lastRpcAt = Date.now();
    const response = await fetch(`${RPC}/${method}`, {
      method: "POST", headers: { "Content-Type": "application/json", ...(process.env.TON_API_KEY ? { "X-API-Key": process.env.TON_API_KEY } : {}) },
      body: JSON.stringify(params), signal: AbortSignal.timeout(20_000),
    });
    const body = await response.json();
    if (response.ok && body.ok) return body.result;
    if (![429, 500, 502, 503, 504].includes(response.status) || attempt === 5) {
      throw new Error(`${method}: ${body.error || response.status}`);
    }
    await new Promise((resolve) => setTimeout(resolve, 1200 * (attempt + 1)));
  }
  throw new Error("RPC retries exhausted");
}

class MemoryStorage {
  values = new Map();
  async setItem(key, value) { this.values.set(key, value); }
  async getItem(key) { return this.values.get(key) ?? null; }
  async removeItem(key) { this.values.delete(key); }
}

async function connectWallet() {
  const wallets = await TonConnect.getWallets();
  const selected = wallets.find((item) => item.appName === (process.env.TON_WALLET || "tonkeeper"));
  if (!selected?.bridgeUrl || !selected?.universalLink) throw new Error("Remote TON Connect wallet not found");
  const connector = new TonConnect({ manifestUrl: MANIFEST, storage: new MemoryStorage(), disableAutoPauseConnection: true });
  const connected = new Promise((resolve, reject) => connector.onStatusChange((value) => value && resolve(value), reject));
  const link = connector.connect({ bridgeUrl: selected.bridgeUrl, universalLink: selected.universalLink });
  console.log("Confirm the 10 TON Testnet purchase in the buyer wallet:");
  qrcode.generate(link, { small: true });
  console.log(link);
  const wallet = await Promise.race([
    connected,
    new Promise((_, reject) => setTimeout(() => reject(new Error("TON Connect connection timed out")), 600_000)),
  ]);
  if (wallet.account.chain !== "-3" || !Address.parse(wallet.account.address).equals(buyer)) {
    throw new Error(`Connected wallet must be report buyer ${buyer.toString()} on Testnet`);
  }
  return { connector, wallet };
}

async function purchaseState() {
  const result = await rpc("runGetMethod", {
    address: purchaseManager.toString(), method: "get_purchase", stack: [["num", purchaseId.toString()]],
  });
  if (result.exit_code !== 0) return null;
  const entry = result.stack[0];
  const data = Cell.fromBase64(entry?.bytes ?? entry?.[1]?.bytes).beginParse();
  const parties = data.loadRef().beginParse();
  const storedBuyer = parties.loadAddress();
  const storedSeller = parties.loadAddress();
  const storedProduct = data.loadUintBig(256);
  return { buyer: storedBuyer, seller: storedSeller, productId: storedProduct };
}

async function fundedState() {
  const result = await rpc("runGetMethod", {
    address: escrow.toString(), method: "get_budget", stack: [["num", purchaseId.toString()]],
  });
  if (result.exit_code !== 0) return null;
  const entry = result.stack[0];
  const data = Cell.fromBase64(entry?.bytes ?? entry?.[1]?.bytes).beginParse();
  const parties = data.loadRef().beginParse();
  return { buyer: parties.loadAddress(), total: data.loadCoins(), state: (() => {
    data.loadUintBig(64); data.loadCoins(); data.loadCoins(); data.loadUint(1); return data.loadUint(2);
  })() };
}

const existing = await purchaseState();
if (existing) {
  if (!existing.buyer.equals(buyer) || !existing.seller.equals(seller) || existing.productId !== productId) {
    throw new Error("Purchase ID already exists with different terms");
  }
  console.log("Purchase already exists; no repeated payment is needed.");
  process.exit(0);
}
console.log(`Purchase: ${report.purchaseId}\nProduct: ${report.productId}\nBuyer: ${buyer}\nAuthor: ${seller}\nPrice: 10 TON; author share 9 TON; seeder reserve 1 TON`);
if (!broadcast) {
  console.log("Dry-run only. Add --broadcast to request the wallet transaction.");
  process.exit(0);
}
const { connector, wallet } = await connectWallet();
try {
  const balance = BigInt(await rpc("getAddressBalance", { address: buyer.toString() }));
  if (balance < amount + toNano("0.2")) throw new Error("Buyer needs at least 10.2 Testnet TON");
  const body = beginCell()
    .storeUint(0x47525501, 32).storeUint(0, 64)
    .storeUint(purchaseId, 256).storeUint(productId, 256).storeAddress(seller)
    .storeUint(Math.floor(Date.now() / 1000) + 3600, 64).endCell();
  let externalHash = null;
  try {
    const result = await connector.sendTransaction({
      validUntil: Math.floor(Date.now() / 1000) + 300, network: "-3", from: wallet.account.address,
      messages: [{
        address: purchaseManager.toString({ urlSafe: true, bounceable: true, testOnly: true }),
        amount: (amount + toNano("0.1")).toString(), payload: body.toBoc().toString("base64"),
      }],
    });
    externalHash = Cell.fromBase64(result.boc).hash().toString("hex");
  } catch (error) {
    console.warn(`Wallet response: ${String(error)}. Checking on-chain state before retry.`);
  }
  const deadline = Date.now() + 180_000;
  while (Date.now() < deadline) {
    const stored = await purchaseState();
    const funded = await fundedState();
    if (stored && funded?.state === 0 && funded.total > 0n && funded.buyer.equals(buyer)) {
      const output = {
        network: "testnet", purchaseId: report.purchaseId, productId: report.productId,
        amountNanoTon: amount.toString(), authorShareNanoTon: "9000000000",
        distributionBudgetNanoTon: funded.total.toString(), purchaseExternalHash: externalHash,
        buyer: buyer.toString(), seller: seller.toString(),
        explorer: `https://testnet.tonviewer.com/${purchaseManager.toString()}`,
        confirmedAt: new Date().toISOString(),
      };
      writeFileSync(new URL("./deployments/testnet-purchase-latest.json", import.meta.url), `${JSON.stringify(output, null, 2)}\n`);
      console.log("Purchase and isolated 1 TON reserve verified. Saved deployments/testnet-purchase-latest.json");
      process.exit(0);
    }
    await new Promise((resolve) => setTimeout(resolve, 5000));
  }
  throw new Error("Timed out waiting for purchase funding");
} finally {
  await connector.disconnect();
}
