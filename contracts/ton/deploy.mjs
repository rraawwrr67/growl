import { readFileSync, mkdirSync, writeFileSync } from "node:fs";
import { Address, beginCell, Cell, contractAddress, storeStateInit } from "@ton/core";
import { TonConnect } from "@tonconnect/sdk";
import qrcode from "qrcode-terminal";

const RPC = "https://testnet.toncenter.com/api/v2";
const MANIFEST = "https://rraawwrr67.github.io/growl-ton-assets/public/tonconnect-manifest.json";
const TEST_USDTT_MASTER = "kQDr8bNaamR8e97EuxsQ9E1ch5cL_zdgXIOG_-6DscQHJdL4";
const DEPOSIT_NANOTON = BigInt(process.env.DEPLOYMENT_DEPOSIT_NANOTON || "200000000");
const CONFIG_NANOTON = BigInt(process.env.CONFIG_NANOTON || "100000000");
const nativeTon = process.env.GROWL_TON_ASSET === "TON";
const CONFIGURATION_COUNT = nativeTon ? 4n : 5n;
const EXPECTED_TOTAL = DEPOSIT_NANOTON * 5n + CONFIG_NANOTON * CONFIGURATION_COUNT;
const broadcast = process.argv.includes("--broadcast");
const configureOnly = process.argv.includes("--configure-only");
const deployMissing = process.argv.includes("--deploy-missing");

class MemoryStorage {
  values = new Map();
  async setItem(key, value) { this.values.set(key, value); }
  async getItem(key) { return this.values.get(key) ?? null; }
  async removeItem(key) { this.values.delete(key); }
}

let lastRpcAt = 0;

async function throttleRpc() {
  const delay = Math.max(0, 1100 - (Date.now() - lastRpcAt));
  if (delay) await new Promise((resolve) => setTimeout(resolve, delay));
  lastRpcAt = Date.now();
}

async function rpc(method, params) {
  for (let attempt = 0; attempt < 6; attempt += 1) {
    await throttleRpc();
    const response = await fetch(`${RPC}/${method}`, {
      method: "POST",
      headers: { "Content-Type": "application/json", ...(process.env.TON_API_KEY ? { "X-API-Key": process.env.TON_API_KEY } : {}) },
      body: JSON.stringify(params),
      signal: AbortSignal.timeout(20_000),
    });
    if (response.ok) {
      const body = await response.json();
      if (!body.ok) throw new Error(`${method}: ${body.error || "RPC error"}`);
      return body.result;
    }
    if (![429, 500, 502, 503, 504].includes(response.status) || attempt === 5) {
      throw new Error(`${method}: HTTP ${response.status}`);
    }
    const retryAfter = Number(response.headers.get("retry-after"));
    const delay = Number.isFinite(retryAfter) && retryAfter > 0
      ? retryAfter * 1000
      : 1200 * (attempt + 1);
    console.warn(`${method}: HTTP ${response.status}, retry in ${delay} ms`);
    await new Promise((resolve) => setTimeout(resolve, delay));
  }
  throw new Error(`${method}: RPC retries exhausted`);
}

function empty() {
  return null;
}

function deployment(name, code, data) {
  const init = { code, data };
  return {
    name,
    init,
    address: contractAddress(0, init),
  };
}

function code(name) {
  const cells = Cell.fromBoc(readFileSync(new URL(`./build-testnet/${name}.boc`, import.meta.url)));
  if (cells.length !== 1) throw new Error(`Expected one root in ${name}.boc`);
  return cells[0];
}

function stateInitBoc(init) {
  return beginCell().store(storeStateInit(init)).endCell().toBoc().toString("base64");
}

function makeDeployments(admin, arbitrator) {
  const registry = deployment("content_registry", code("content_registry"), beginCell()
    .storeAddress(admin).storeAddress(null).storeDict(empty()).endCell());
  const license = deployment("license_manager", code("license_manager"), beginCell()
    .storeAddress(admin).storeAddress(null).storeAddress(null).storeDict(empty()).endCell());
  const escrow = deployment("distribution_escrow", code("distribution_escrow"), beginCell()
    .storeRef(beginCell().storeAddress(admin).storeAddress(null).endCell())
    .storeRef(beginCell().storeAddress(null).storeAddress(null).endCell())
    .storeDict(empty()).storeDict(empty()).endCell());
  const purchase = deployment("purchase_manager", code("purchase_manager"), beginCell()
    .storeRef(beginCell().storeAddress(admin).storeAddress(null).storeAddress(registry.address).endCell())
    .storeRef(beginCell().storeAddress(license.address).storeAddress(escrow.address).storeAddress(null).endCell())
    .storeRef(beginCell().storeAddress(admin).storeDict(empty()).storeDict(empty()).endCell())
    .endCell());
  const dispute = deployment("dispute_manager", code("dispute_manager"), beginCell()
    .storeRef(beginCell().storeAddress(admin).storeAddress(arbitrator).storeAddress(purchase.address).endCell())
    .storeRef(beginCell().storeAddress(escrow.address).storeAddress(license.address).endCell())
    .storeUint(0, 64)
    .storeDict(empty()).storeDict(empty()).storeDict(empty()).endCell());
  return [registry, purchase, license, escrow, dispute];
}

function configurationMessages(deployments, purchaseJetton, escrowJetton, admin) {
  const byName = Object.fromEntries(deployments.map((item) => [item.name, item]));
  const body = (builder) => builder.endCell().toBoc().toString("base64");
  const entries = [
    [byName.content_registry, beginCell().storeUint(0x47525004, 32).storeUint(0, 64)
      .storeAddress(byName.purchase_manager.address)],
    [byName.license_manager, beginCell().storeUint(0x47524c05, 32).storeUint(0, 64)
      .storeAddress(byName.purchase_manager.address).storeAddress(byName.dispute_manager.address)],
    [byName.purchase_manager, beginCell().storeUint(0x47524f03, 32).storeUint(0, 64)
      .storeRef(beginCell().storeAddress(byName.license_manager.address)
        .storeAddress(byName.distribution_escrow.address).endCell())
      .storeRef(beginCell().storeAddress(byName.dispute_manager.address).storeAddress(admin).endCell())],
  ];
  if (!nativeTon) {
    entries.push([byName.purchase_manager, beginCell().storeUint(0x47524f01, 32).storeUint(0, 64)
      .storeAddress(purchaseJetton)]);
  }
  entries.push([byName.distribution_escrow, beginCell().storeUint(0x47524500, 32).storeUint(0, 64)
    .storeAddress(nativeTon ? null : escrowJetton).storeAddress(byName.purchase_manager.address)
    .storeAddress(byName.dispute_manager.address)]);
  return entries.map(([deployment, builder]) => ({
    address: deployment.address.toString({ urlSafe: true, bounceable: true, testOnly: true }),
    amount: CONFIG_NANOTON.toString(),
    payload: body(builder),
  }));
}

async function jettonWallet(owner) {
  const ownerSlice = beginCell().storeAddress(owner).endCell().toBoc().toString("base64");
  const result = await rpc("runGetMethod", {
    address: TEST_USDTT_MASTER,
    method: "get_wallet_address",
    stack: [["tvm.Slice", ownerSlice]],
  });
  const entry = result.stack?.[0];
  const bytes = entry?.bytes ?? entry?.[1]?.bytes;
  if (!bytes) throw new Error("Jetton wallet resolution returned no cell");
  return Cell.fromBase64(bytes).beginParse().loadAddress();
}

async function contractState(address) {
  const result = await rpc("getAddressInformation", { address: address.toString() });
  return result.state;
}

async function waitUntilActive(deployments) {
  const deadline = Date.now() + 180_000;
  const pending = new Set(deployments.map((item) => item.name));
  while (pending.size && Date.now() < deadline) {
    for (const item of deployments) {
      if (pending.has(item.name) && await contractState(item.address) === "active") {
        pending.delete(item.name);
        console.log(`Active: ${item.name}`);
      }
    }
    if (pending.size) await new Promise((resolve) => setTimeout(resolve, 5000));
  }
  if (pending.size) throw new Error(`Contracts are not active yet: ${[...pending].join(", ")}`);
}

function stackAddress(entry) {
  const bytes = entry?.bytes ?? entry?.[1]?.bytes;
  if (!bytes) throw new Error("Configuration getter returned no address cell");
  return Cell.fromBase64(bytes).beginParse().loadMaybeAddress();
}

async function waitForConfiguration(deployments, purchaseJetton, escrowJetton, admin, arbitrator) {
  const byName = Object.fromEntries(deployments.map((item) => [item.name, item]));
  const expected = [
    [byName.content_registry, [admin, byName.purchase_manager.address]],
    [byName.license_manager, [admin, byName.purchase_manager.address, byName.dispute_manager.address]],
    [byName.purchase_manager, [admin, purchaseJetton, byName.content_registry.address,
      byName.license_manager.address, byName.distribution_escrow.address, byName.dispute_manager.address, admin]],
    [byName.distribution_escrow, [admin, escrowJetton, byName.purchase_manager.address, byName.dispute_manager.address]],
    [byName.dispute_manager, [admin, arbitrator, byName.purchase_manager.address,
      byName.distribution_escrow.address, byName.license_manager.address]],
  ];
  const deadline = Date.now() + 180_000;
  const pending = new Set(expected.map(([item]) => item.name));
  while (pending.size && Date.now() < deadline) {
    for (const [item, addresses] of expected) {
      if (!pending.has(item.name)) continue;
      try {
        const result = await rpc("runGetMethod", {
          address: item.address.toString(),
          method: "get_configuration",
          stack: [],
        });
        const actual = result.stack.map(stackAddress);
        if (actual.length === addresses.length && actual.every((address, index) => (
          address === null || addresses[index] === null
            ? address === addresses[index]
            : address.equals(addresses[index])
        ))) {
          pending.delete(item.name);
          console.log(`Configuration verified: ${item.name}`);
        }
      } catch {
        // The transaction may still be pending or not indexed.
      }
    }
    if (pending.size) await new Promise((resolve) => setTimeout(resolve, 5000));
  }
  if (pending.size) throw new Error(`Configuration is not verified: ${[...pending].join(", ")}`);
}

async function connectWallet() {
  const walletName = process.env.TON_WALLET || "tonkeeper";
  const wallets = await TonConnect.getWallets();
  const wallet = wallets.find((item) => item.appName === walletName);
  if (!wallet?.bridgeUrl || !wallet?.universalLink) {
    throw new Error(`Remote TON Connect wallet not found: ${walletName}`);
  }
  const connector = new TonConnect({
    manifestUrl: MANIFEST,
    storage: new MemoryStorage(),
    disableAutoPauseConnection: true,
  });
  const connected = new Promise((resolve, reject) => {
    connector.onStatusChange((value) => value && resolve(value), reject);
  });
  const link = connector.connect({ bridgeUrl: wallet.bridgeUrl, universalLink: wallet.universalLink });
  console.log(`Connect ${wallet.name} in Testnet. Scan this QR or open the universal link:`);
  qrcode.generate(link, { small: true });
  console.log(link);
  const timeout = setTimeout(() => connector.pauseConnection(), 600_000);
  let connectionTimeout;
  const timeoutPromise = new Promise((_, reject) => {
    connectionTimeout = setTimeout(() => reject(new Error("TON Connect connection timed out")), 600_000);
  });
  let walletConnection;
  try {
    walletConnection = await Promise.race([connected, timeoutPromise]);
  } finally {
    clearTimeout(timeout);
    clearTimeout(connectionTimeout);
  }
  if (walletConnection.account.chain !== "-3") {
    connector.pauseConnection();
    throw new Error(`Wallet is on ${walletConnection.account.chain}, expected Testnet -3`);
  }
  return { connector, wallet: walletConnection };
}

async function send(connector, wallet, messages) {
  return connector.sendTransaction({
    validUntil: Math.floor(Date.now() / 1000) + 300,
    network: "-3",
    from: wallet.account.address,
    messages,
  });
}

let adminValue = process.env.ADMIN_ADDRESS;
if (!adminValue && !broadcast) {
  throw new Error("Dry-run requires ADMIN_ADDRESS=<public Testnet address>. Broadcasting requires --broadcast only.");
}
let connector;
let wallet;
if (broadcast) {
  ({ connector, wallet } = await connectWallet());
  adminValue = wallet.account.address;
  if (process.env.EXPECTED_ADMIN_ADDRESS
    && !Address.parse(adminValue).equals(Address.parse(process.env.EXPECTED_ADMIN_ADDRESS))) {
    throw new Error(`Wrong deployer account: ${adminValue}; expected ${process.env.EXPECTED_ADMIN_ADDRESS}`);
  }
}
const admin = Address.parse(adminValue);
const arbitrator = Address.parse(process.env.ARBITRATOR_ADDRESS || adminValue);
const deployments = makeDeployments(admin, arbitrator);

console.log(`Network: TON Testnet (-3)\nAdmin: ${admin.toString()}\nArbitrator: ${arbitrator.toString()}\nUSDTT Master: ${TEST_USDTT_MASTER}`);
for (const item of deployments) {
  const serialized = stateInitBoc(item.init);
  console.log(`${item.name}: ${item.address.toString({ urlSafe: true, bounceable: false, testOnly: true })} · StateInit ${serialized.length} base64 chars`);
}
console.log(configureOnly
  ? `Configuration only: ${CONFIG_NANOTON * CONFIGURATION_COUNT} nanoTON (${Number(CONFIG_NANOTON * CONFIGURATION_COUNT) / 1e9} TON), excluding wallet gas.`
  : `Planned contract funding + configuration: ${EXPECTED_TOTAL} nanoTON (${Number(EXPECTED_TOTAL) / 1e9} TON), excluding wallet gas.`);
for (const message of configurationMessages(deployments, admin, admin, admin)) {
  const cells = Cell.fromBoc(Buffer.from(message.payload, "base64"));
  if (cells.length !== 1) throw new Error("Configuration payload must contain one root");
}

if (broadcast) {
  const balance = BigInt(await rpc("getAddressBalance", { address: admin.toString() }));
  console.log(`Admin balance: ${balance} nanoTON`);
  const pendingDeployments = [];
  for (const item of deployments) {
    const state = await contractState(item.address);
    if (state !== "active") pendingDeployments.push(item);
    if (configureOnly && state !== "active") {
      throw new Error(`Cannot configure inactive contract ${item.name} at ${item.address.toString()}`);
    }
    if (!configureOnly && !deployMissing && state === "active") {
      throw new Error(`Refusing to overwrite active contract ${item.name} at ${item.address.toString()}`);
    }
  }
  const requiredBalance = configureOnly
    ? CONFIG_NANOTON * CONFIGURATION_COUNT + 100_000_000n
    : BigInt(pendingDeployments.length) * DEPOSIT_NANOTON + CONFIG_NANOTON * CONFIGURATION_COUNT + 100_000_000n;
  if (balance < requiredBalance) {
    throw new Error(`Insufficient Testnet TON. Need at least ${requiredBalance} nanoTON including gas reserve.`);
  }
  console.log(`Contracts requiring deployment: ${pendingDeployments.map((item) => item.name).join(", ") || "none"}`);

  let deploymentHash = null;
  if (configureOnly || pendingDeployments.length === 0) {
    console.log("All five contracts are already active; skipping deployment transaction.");
  } else {
    let deploymentResult = null;
    try {
      deploymentResult = await send(connector, wallet, pendingDeployments.map((item) => ({
        address: item.address.toString({ urlSafe: true, bounceable: false, testOnly: true }),
        amount: DEPOSIT_NANOTON.toString(),
        stateInit: stateInitBoc(item.init),
      })));
    } catch (error) {
      console.warn(`Wallet deployment response: ${String(error)}. Checking blockchain before any retry.`);
    }
    deploymentHash = deploymentResult
      ? Cell.fromBase64(deploymentResult.boc).hash().toString("base64")
      : null;
    console.log(`Deployment external BoC hash: ${deploymentHash ?? "not returned by wallet"}`);
    await waitUntilActive(deployments);
  }

  const purchaseJetton = nativeTon ? null : await jettonWallet(deployments.find((item) => item.name === "purchase_manager").address);
  const escrowJetton = nativeTon ? null : await jettonWallet(deployments.find((item) => item.name === "distribution_escrow").address);
  let configurationResult = null;
  try {
    configurationResult = await send(connector, wallet, configurationMessages(deployments, purchaseJetton, escrowJetton, admin));
  } catch (error) {
    console.warn(`Wallet configuration response: ${String(error)}. Checking on-chain configuration before any retry.`);
  }
  const configurationHash = configurationResult
    ? Cell.fromBase64(configurationResult.boc).hash().toString("base64")
    : null;
  console.log(`Configuration external BoC hash: ${configurationHash ?? "not returned by wallet"}`);
  await waitForConfiguration(deployments, purchaseJetton, escrowJetton, admin, arbitrator);

  const report = {
    network: "testnet",
    chainId: -3,
    settlementVersion: 2,
    admin: admin.toString(),
    arbitrator: arbitrator.toString(),
    jettonMaster: nativeTon ? null : TEST_USDTT_MASTER,
    asset: nativeTon ? "TON" : "USDTT",
    purchaseJettonWallet: purchaseJetton?.toString() ?? null,
    escrowJettonWallet: escrowJetton?.toString() ?? null,
    contracts: Object.fromEntries(deployments.map((item) => [item.name, item.address.toString()])),
    deploymentHash,
    configurationHash,
    explorer: `https://testnet.tonviewer.com/${admin.toString()}`,
    createdAt: new Date().toISOString(),
  };
  mkdirSync(new URL("./deployments/", import.meta.url), { recursive: true });
  writeFileSync(new URL("./deployments/testnet-latest.json", import.meta.url), `${JSON.stringify(report, null, 2)}\n`);
  console.log("Saved public deployment report: deployments/testnet-latest.json");
  await connector.disconnect();
}
