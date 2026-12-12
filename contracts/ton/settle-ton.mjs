import { readFileSync, writeFileSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";
import { Address, beginCell, Cell, Dictionary, toNano } from "@ton/core";
import { TonConnect } from "@tonconnect/sdk";
import qrcode from "qrcode-terminal";

const RPC = "https://testnet.toncenter.com/api/v2";
const MANIFEST = "https://rraawwrr67.github.io/growl-ton-assets/public/tonconnect-manifest.json";
const SETTLEMENT_GAS_NANOTON = toNano("0.3");
const reportDeployment = JSON.parse(readFileSync(new URL("./deployments/testnet-latest.json", import.meta.url), "utf8"));
const databasePath = process.env.PAYMENTS_DB;
const reportPath = process.env.REPORT_FILE;
const reportPurchaseId = process.env.PURCHASE_ID?.toLowerCase();
const broadcast = process.argv.includes("--broadcast");
const replay = process.argv.includes("--replay");
if ((!databasePath && !reportPath) || (reportPurchaseId && !/^[0-9a-f]{64}$/.test(reportPurchaseId))) {
  throw new Error("Set REPORT_FILE=<evidence.json> or PAYMENTS_DB=<path> plus PURCHASE_ID=<64 hex>");
}
if (reportDeployment.settlementVersion !== 2) {
  throw new Error("Deployment uses legacy per-receipt accounting; deploy the new contracts first");
}
if (reportDeployment.asset !== "TON" || reportDeployment.chainId !== -3) {
  throw new Error("Deployment is not native TON Testnet");
}

let purchaseId = reportPurchaseId;
let purchase;
let report;
const db = databasePath ? new DatabaseSync(databasePath) : null;
if (db) {
  db.exec("PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 10000;");
  purchase = db.prepare(`SELECT id, buyer_address, seller_address, status, network, product_id
    FROM web3_purchases WHERE id = ?`).get(purchaseId);
  if (!purchase || purchase.network !== "ton" || purchase.status !== "confirmed") {
    throw new Error("Purchase is missing or not confirmed on TON");
  }
  const stored = db.prepare(`SELECT report_json, report_root FROM web3_settlement_reports
    WHERE purchase_id = ?`).get(purchaseId);
  if (!stored) throw new Error("No prepared aggregate report. Finish the verified download first");
  report = JSON.parse(stored.report_json);
  if (stored.report_root !== report.reportRoot) throw new Error("Stored report identity mismatch");
} else {
  const evidence = JSON.parse(readFileSync(reportPath, "utf8"));
  report = evidence.report ?? evidence;
  purchaseId = report.purchaseId;
  purchase = { id: purchaseId, product_id: report.productId, buyer_address: report.buyerAddress };
}
if (report.purchaseId !== purchaseId || report.network !== "ton") {
  throw new Error("Report identity or network mismatch");
}
if (!report.receipts?.length || report.seeders?.length > 16) throw new Error("Invalid recipient count");
const purchaseManager = Address.parse(reportDeployment.contracts.purchase_manager);
const escrowAddress = Address.parse(reportDeployment.contracts.distribution_escrow);
const admin = Address.parse(reportDeployment.admin);
let lastRpcAt = 0;

async function rpc(method, params) {
  for (let attempt = 0; attempt < 6; attempt += 1) {
    const delay = Math.max(0, 1100 - (Date.now() - lastRpcAt));
    if (delay) await new Promise((resolve) => setTimeout(resolve, delay));
    lastRpcAt = Date.now();
    const response = await fetch(`${RPC}/${method}`, {
      method: "POST",
      headers: { "Content-Type": "application/json", ...(process.env.TON_API_KEY ? { "X-API-Key": process.env.TON_API_KEY } : {}) },
      body: JSON.stringify(params), signal: AbortSignal.timeout(20_000),
    });
    if (response.ok) {
      const body = await response.json();
      if (!body.ok) throw new Error(`${method}: ${body.error || "RPC error"}`);
      return body.result;
    }
    if (![429, 500, 502, 503, 504].includes(response.status) || attempt === 5) {
      throw new Error(`${method}: HTTP ${response.status}`);
    }
    await new Promise((resolve) => setTimeout(resolve, 1200 * (attempt + 1)));
  }
  throw new Error("RPC retries exhausted");
}

async function balance(address) {
  return BigInt(await rpc("getAddressBalance", { address: address.toString() }));
}

async function budget() {
  const result = await rpc("runGetMethod", {
    address: escrowAddress.toString(), method: "get_budget",
    stack: [["num", BigInt(`0x${purchaseId}`).toString()]],
  });
  if (result.exit_code !== 0) throw new Error(`get_budget exit code ${result.exit_code}`);
  const entry = result.stack[0];
  const bytes = entry?.bytes ?? entry?.[1]?.bytes;
  const data = Cell.fromBase64(bytes).beginParse();
  const parties = data.loadRef().beginParse();
  return {
    buyer: parties.loadAddress().toString(),
    total: data.loadCoins(),
    confirmedBytes: data.loadUintBig(64),
    paid: data.loadCoins(),
    refunded: data.loadCoins(),
    frozen: data.loadUint(1),
    state: data.loadUint(2),
    reportRoot: data.loadUintBig(256).toString(16).padStart(64, "0"),
  };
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
  console.log(`Connect the deployment verifier ${admin}. Scan this QR:`);
  qrcode.generate(link, { small: true });
  console.log(link);
  const wallet = await Promise.race([
    connected,
    new Promise((_, reject) => setTimeout(() => reject(new Error("TON Connect connection timed out")), 600_000)),
  ]);
  if (wallet.account.chain !== "-3" || !Address.parse(wallet.account.address).equals(admin)) {
    throw new Error(`Connected wallet must be verifier ${admin.toString()} on Testnet`);
  }
  return { connector, wallet };
}

function payload() {
  const payouts = Dictionary.empty(Dictionary.Keys.BigUint(256), Dictionary.Values.BitString(267 + 64));
  for (const seeder of report.seeders) {
    const account = Address.parse(seeder.seederAccount);
    const key = BigInt(`0x${beginCell().storeAddress(account).endCell().hash().toString("hex")}`);
    const value = beginCell().storeAddress(account).storeUint(BigInt(seeder.confirmedUniqueBytes), 64)
      .endCell().beginParse().loadBits(267 + 64);
    payouts.set(key, value);
  }
  return beginCell()
    .storeUint(0x47524508, 32).storeUint(0, 64)
    .storeUint(BigInt(`0x${purchaseId}`), 256).storeUint(BigInt(`0x${report.reportRoot}`), 256)
    .storeUint(BigInt(report.contentVersion ?? 0), 64)
    .storeUint(BigInt(report.totalUniqueBytes), 64).storeUint(report.status === "completed" ? 1 : 0, 1)
    .storeRef(beginCell().storeDictDirect(payouts).endCell())
    .endCell().toBoc().toString("base64");
}

function markSubmitted(reference) {
  if (!db) return;
  db.exec("BEGIN IMMEDIATE");
  try {
    db.prepare(`UPDATE web3_settlement_reports SET status = 'submitted', transaction_ref = ?, submitted_at_ms = ?
      WHERE purchase_id = ? AND status IN ('prepared', 'submitted')`).run(reference, Date.now(), purchaseId);
    db.prepare("UPDATE web3_transfer_confirmations SET status = 'submitted' WHERE purchase_id = ?").run(purchaseId);
    db.exec("COMMIT");
  } catch (error) {
    db.exec("ROLLBACK");
    throw error;
  }
}

function markConfirmed() {
  if (!db) return;
  db.exec("BEGIN IMMEDIATE");
  try {
    db.prepare(`UPDATE web3_settlement_reports SET status = 'confirmed', confirmed_at_ms = ?
      WHERE purchase_id = ?`).run(Date.now(), purchaseId);
    db.prepare("UPDATE web3_transfer_confirmations SET status = 'confirmed' WHERE purchase_id = ?").run(purchaseId);
    db.exec("COMMIT");
  } catch (error) {
    db.exec("ROLLBACK");
    throw error;
  }
}

async function waitForSettlement() {
  const deadline = Date.now() + 180_000;
  let latest = await budget();
  while (latest.state !== 1 && Date.now() < deadline) {
    await new Promise((resolve) => setTimeout(resolve, 5000));
    latest = await budget();
  }
  if (latest.state !== 1) throw new Error("Timed out waiting for aggregate settlement");
  if (latest.reportRoot !== report.reportRoot || latest.confirmedBytes !== BigInt(report.totalUniqueBytes)) {
    throw new Error("On-chain settlement does not match the prepared report");
  }
  return latest;
}

const initial = await budget();
if (initial.state === 1 && !replay) {
  console.log(`Purchase is already settled. Root: ${initial.reportRoot}; paid: ${initial.paid}`);
  process.exit(0);
}
if ((initial.state !== 0 || initial.frozen !== 0) && !replay) {
  throw new Error("Purchase is cancelled or frozen");
}
const expectedPayout = report.seeders.reduce((sum, seeder) => sum + BigInt(seeder.amount), 0n);
const expectedReserve = BigInt(report.distributionBudget);
if (initial.total > expectedReserve || expectedReserve - initial.total > 10_000_000n) {
  throw new Error("On-chain reserve differs from the report by more than TON forwarding fees");
}
console.log(`Purchase: ${purchaseId}\nOff-chain receipts: ${report.receipts.length}\nAggregate root: ${report.reportRoot}\nRecipients: ${report.seeders.length}\nExpected payout sum before forward fees: ${expectedPayout} nanoTON\nOld receipt message values: ${BigInt(report.receipts.length) * 30_000_000n} nanoTON\nNew settlement call value: ${SETTLEMENT_GAS_NANOTON} nanoTON`);
if (!broadcast) {
  console.log("Dry-run only. Add --broadcast to send one settlement; add --replay only to verify replay protection.");
  process.exit(0);
}

const { connector, wallet } = await connectWallet();
const recipients = report.seeders.map((seeder) => Address.parse(seeder.seederAccount));
const beforeBalances = await Promise.all(recipients.map(balance));
const hashes = [];
try {
  const submissions = replay ? 2 : 1;
  for (let attempt = 0; attempt < submissions; attempt += 1) {
    let reference = `wallet-response-unavailable:${Date.now()}`;
    try {
      const result = await connector.sendTransaction({
        validUntil: Math.floor(Date.now() / 1000) + 300, network: "-3", from: wallet.account.address,
        messages: [{
          address: purchaseManager.toString({ urlSafe: true, bounceable: true, testOnly: true }),
          amount: SETTLEMENT_GAS_NANOTON.toString(), payload: payload(),
        }],
      });
      reference = Cell.fromBase64(result.boc).hash().toString("hex");
      hashes.push(reference);
    } catch (error) {
      console.warn(`Wallet response: ${String(error)}. Checking on-chain state before retry.`);
    }
    markSubmitted(reference);
    await waitForSettlement();
    markConfirmed();
  }
  if (replay) await new Promise((resolve) => setTimeout(resolve, 20_000));
  const final = await budget();
  const afterBalances = await Promise.all(recipients.map(balance));
  const output = {
    network: "testnet", purchaseId, productId: report.productId,
    reportRoot: report.reportRoot, receiptRoot: report.receiptRoot,
    receiptCount: report.receipts.length, aggregateReportCount: 1,
    settlementCalls: replay ? 2 : 1, payoutCount: report.seeders.length,
    settlementExternalHashes: hashes,
    oldReceiptMessageValueNanoTon: (BigInt(report.receipts.length) * 30_000_000n).toString(),
    newSettlementMessageValueNanoTon: SETTLEMENT_GAS_NANOTON.toString(),
    budget: Object.fromEntries(Object.entries(final).map(([key, value]) => [key, value.toString()])),
    seeders: report.seeders.map((seeder, index) => ({
      ...seeder, balanceBefore: beforeBalances[index].toString(), balanceAfter: afterBalances[index].toString(),
    })),
    replayDidNotChangePaid: replay ? final.paid === initial.paid : null,
    explorer: `https://testnet.tonviewer.com/${escrowAddress.toString()}`,
    settledAt: new Date().toISOString(),
  };
  if (replay && !output.replayDidNotChangePaid) throw new Error("Repeated settlement changed paid total");
  writeFileSync(new URL("./deployments/testnet-settlement-latest.json", import.meta.url), `${JSON.stringify(output, null, 2)}\n`);
  console.log(`Settlement verified. Saved deployments/testnet-settlement-latest.json\nEscrow: ${output.explorer}`);
} finally {
  await connector.disconnect();
  db?.close();
}
