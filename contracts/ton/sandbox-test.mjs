import { readFileSync } from "node:fs";
import { createHash } from "node:crypto";
import { Address, beginCell, Cell, contractAddress, Dictionary, toNano } from "@ton/core";
import { Blockchain, SmartContract } from "@ton/sandbox";

const productId = BigInt("0xda3d76daa39a893679700fff2e5625fac39829ca7f85157830429d1cf301b9a5");
const purchaseId = BigInt("0xe90e3dccb193da8ac272fe34a9c4eac1567fad0fede29a9e3c0d683b2e5ceedf");
const address = (byte) => Address.parseRaw(`0:${byte.toString(16).padStart(2, "0").repeat(32)}`);
const code = (name) => Cell.fromBoc(readFileSync(new URL(`./build-testnet/${name}.boc`, import.meta.url)))[0];
const empty = () => null;
const message = (src, dest, value, body) => ({
  info: {
    type: "internal", ihrDisabled: true, bounce: true, bounced: false, src, dest,
    value: { coins: value }, ihrFee: 0n, forwardFee: 0n, createdLt: 1n,
    createdAt: Math.floor(Date.now() / 1000),
  }, body,
});
const exitCode = (result) => result?.description.computePhase.type === "vm"
  ? result.description.computePhase.exitCode : "skipped";
const recipientKey = (account) => BigInt(`0x${beginCell().storeAddress(account).endCell().hash().toString("hex")}`);
const recipients = (entries, forgedKeys = false) => {
  const values = Dictionary.empty(Dictionary.Keys.BigUint(256), Dictionary.Values.BitString(267 + 64));
  for (const [account, bytes] of entries) {
    values.set(recipientKey(account) + (forgedKeys ? 1n : 0n), beginCell().storeAddress(account).storeUint(bytes, 64).endCell().beginParse().loadBits(267 + 64));
  }
  return beginCell().storeDictDirect(values).endCell();
};

const blockchain = await Blockchain.create();
const admin = address(1);
const registryAddress = address(2);
const buyer = address(3);
const licenseAddress = address(4);
const escrowAddress = address(5);
const disputeAddress = address(6);
const purchaseAddress = contractAddress(0, {
  code: code("purchase_manager"),
  data: beginCell()
    .storeRef(beginCell().storeAddress(admin).storeAddress(null).storeAddress(registryAddress).endCell())
    .storeRef(beginCell().storeAddress(licenseAddress).storeAddress(escrowAddress).storeAddress(disputeAddress).endCell())
    .storeRef(beginCell().storeAddress(admin).storeDict(empty()).storeDict(empty()).endCell())
    .endCell(),
});
const registry = SmartContract.create(blockchain, {
  address: registryAddress, code: code("content_registry"),
  data: beginCell().storeAddress(admin).storeAddress(purchaseAddress).storeDict(empty()).endCell(),
  balance: toNano("1"),
});
const purchase = SmartContract.create(blockchain, {
  address: purchaseAddress, code: code("purchase_manager"),
  data: beginCell()
    .storeRef(beginCell().storeAddress(admin).storeAddress(null).storeAddress(registryAddress).endCell())
    .storeRef(beginCell().storeAddress(licenseAddress).storeAddress(escrowAddress).storeAddress(disputeAddress).endCell())
    .storeRef(beginCell().storeAddress(admin).storeDict(empty()).storeDict(empty()).endCell())
    .endCell(),
  balance: toNano("1"),
});
const license = SmartContract.create(blockchain, {
  address: licenseAddress, code: code("license_manager"),
  data: beginCell().storeAddress(admin).storeAddress(purchaseAddress).storeAddress(disputeAddress).storeDict(empty()).endCell(),
  balance: toNano("1"),
});
const escrow = SmartContract.create(blockchain, {
  address: escrowAddress, code: code("distribution_escrow"),
  data: beginCell()
    .storeRef(beginCell().storeAddress(admin).storeAddress(null).endCell())
    .storeRef(beginCell().storeAddress(purchaseAddress).storeAddress(disputeAddress).endCell())
    .storeDict(empty()).storeDict(empty()).endCell(),
  balance: toNano("5"),
});
const disputes = SmartContract.create(blockchain, {
  address: disputeAddress, code: code("dispute_manager"),
  data: beginCell()
    .storeRef(beginCell().storeAddress(admin).storeAddress(admin).storeAddress(purchaseAddress).endCell())
    .storeRef(beginCell().storeAddress(escrowAddress).storeAddress(licenseAddress).endCell())
    .storeUint(0, 64).storeDict(empty()).storeDict(empty()).storeDict(empty()).endCell(),
  balance: toNano("1"),
});

const registerBody = beginCell()
  .storeUint(0x47525001, 32).storeUint(0, 64)
  .storeUint(productId, 256).storeUint(productId, 256)
  .storeCoins(toNano("10")).storeCoins(1n).storeUint(1000, 64).storeUint(7, 64)
  .endCell();
const registered = await registry.receiveMessage(message(admin, registryAddress, toNano("0.03"), registerBody));
if (exitCode(registered) !== 0) throw new Error(`Registry failed: ${exitCode(registered)}`);
for (const outgoing of registered.outMessages.values()) {
  const mirrored = await purchase.receiveMessage(outgoing);
  if (exitCode(mirrored) !== 0) throw new Error(`Terms mirror failed: ${exitCode(mirrored)}`);
}

async function buy(id) {
  const body = beginCell()
    .storeUint(0x47525501, 32).storeUint(0, 64)
    .storeUint(id, 256).storeUint(productId, 256).storeAddress(admin)
    .storeUint(Math.floor(Date.now() / 1000) + 3600, 64).endCell();
  const paid = await purchase.receiveMessage(message(buyer, purchaseAddress, toNano("10.1"), body));
  if (exitCode(paid) !== 0) throw new Error(`Purchase failed: ${exitCode(paid)}`);
  for (const outgoing of paid.outMessages.values()) {
    if (outgoing.info.type !== "internal") continue;
    if (outgoing.info.dest.equals(licenseAddress) && exitCode(await license.receiveMessage(outgoing)) !== 0) {
      throw new Error("License issuance failed");
    }
    if (outgoing.info.dest.equals(escrowAddress)) {
      const funded = await escrow.receiveMessage(outgoing);
      if (exitCode(funded) !== 0) throw new Error(`Funding failed: ${exitCode(funded)}`);
    }
  }
}

function reportFor(id, entries, status) {
  const receiptLeaves = [];
  const counts = [299, 300, 300];
  for (let index = 0; index < 899; index += 1) {
    const seederIndex = entries.length === 1 ? 0 : index < 299 ? 0 : index < 599 ? 1 : 2;
    receiptLeaves.push(createHash("sha256").update(`receipt:${id}:${index}:${entries[seederIndex][0]}`).digest());
  }
  while (receiptLeaves.length > 1) {
    const next = [];
    for (let index = 0; index < receiptLeaves.length; index += 2) {
      next.push(index + 1 < receiptLeaves.length
        ? createHash("sha256").update(Buffer.concat([receiptLeaves[index], receiptLeaves[index + 1]])).digest()
        : receiptLeaves[index]);
    }
    receiptLeaves.splice(0, receiptLeaves.length, ...next);
  }
  const root = BigInt(`0x${createHash("sha256").update(Buffer.concat([
    Buffer.from("GROWL-SETTLEMENT-REPORT-v1"), Buffer.from(id.toString(16).padStart(64, "0"), "hex"), receiptLeaves[0],
  ])).digest("hex")}`);
  return { root, totalBytes: entries.reduce((sum, [, bytes]) => sum + bytes, 0), completed: status === "completed", receiptCount: 899 };
}

async function settle(id, report, entries, forgedKeys = false) {
  const body = beginCell()
    .storeUint(0x47524508, 32).storeUint(0, 64).storeUint(id, 256)
    .storeUint(report.root, 256).storeUint(7, 64).storeUint(report.totalBytes, 64)
    .storeUint(report.completed ? 1 : 0, 1).storeRef(recipients(entries, forgedKeys)).endCell();
  const accepted = await purchase.receiveMessage(message(admin, purchaseAddress, toNano("0.3"), body));
  if (exitCode(accepted) !== 0) return { accepted, settled: null };
  if (accepted.outMessages.size !== 1) throw new Error("Settlement created per-receipt messages");
  const outgoing = [...accepted.outMessages.values()][0];
  const settled = await escrow.receiveMessage(outgoing);
  return { accepted, settled };
}

await buy(purchaseId);
const seeders = [address(7), address(8), address(9)];
const entries = [[seeders[0], 400], [seeders[1], 350], [seeders[2], 250]];
const report = reportFor(purchaseId, entries, "completed");
const first = await settle(purchaseId, report, entries);

if (exitCode(first.settled) !== 0) throw new Error(`Escrow settlement failed: ${exitCode(first.settled)}`);
if (first.settled.description.actionPhase?.resultCode !== 0) throw new Error(`Payout action phase failed: ${first.settled.description.actionPhase?.resultCode}`);
if (first.settled.outMessages.size !== 3) throw new Error(`Expected three payouts, got ${first.settled.outMessages.size}`);
const payoutAmounts = [...first.settled.outMessages.values()].map((outgoing) => outgoing.info.value.coins);
const stored = await escrow.get("get_budget", [{ type: "int", value: purchaseId }]);
const budget = stored.stackReader.readCell().beginParse();
budget.loadRef();
const fundedTotal = budget.loadCoins();
const storedBytes = budget.loadUint(64);
const storedPaid = budget.loadCoins();
const storedRefund = budget.loadCoins();
const forwardFee = first.settled.description.actionPhase.totalFwdFees / 3n;
for (const expected of [400n, 350n, 250n].map((share) => fundedTotal * share / 1000n - forwardFee)) {
  if (!payoutAmounts.includes(expected)) throw new Error("Proportional payout amount mismatch");
}
if (storedBytes !== 1000 || storedPaid !== payoutAmounts.reduce((sum, value) => sum + value, 0n) + first.settled.description.actionPhase.totalFwdFees
    || storedPaid > fundedTotal || storedRefund !== 0n) {
  throw new Error("Final budget accounting mismatch");
}
if (budget.loadUint(1) !== 0 || budget.loadUint(2) !== 1) {
  throw new Error("Purchase is not finally settled");
}
const replay = await settle(purchaseId, report, entries);
if (exitCode(replay.settled) !== 409 || [...replay.settled.outMessages.values()].some((outgoing) =>
  outgoing.info.type === "internal" && seeders.some((seeder) => outgoing.info.dest.equals(seeder)))) {
  throw new Error("Repeated settlement paid again or was not rejected");
}

const partialId = purchaseId + 1n;
await buy(partialId);
const earlyId = purchaseId + 2n;
await buy(earlyId);
const early = await settle(earlyId, reportFor(earlyId, [[seeders[0], 400]], "partial"), [[seeders[0], 400]]);
if (exitCode(early.accepted) !== 410) throw new Error("Early partial settlement was accepted");

const forgedId = purchaseId + 5n;
await buy(forgedId);
const forgedEntries = [[seeders[0], 1000]];
const forged = await settle(forgedId, reportFor(forgedId, forgedEntries, "completed"), forgedEntries, true);
if (exitCode(forged.settled) !== 402) throw new Error("Forged recipient dictionary key was accepted");

const disputedId = purchaseId + 3n;
await buy(disputedId);
const openBody = beginCell().storeUint(0x47524401, 32).storeUint(0, 64)
  .storeUint(disputedId, 256).storeAddress(seeders[0]).storeUint(123, 256).endCell();
const opened = await purchase.receiveMessage(message(buyer, purchaseAddress, toNano("0.08"), openBody));
if (exitCode(opened) !== 0) throw new Error(`Dispute entry failed: ${exitCode(opened)}`);
const forwarded = [...opened.outMessages.values()].find((outgoing) => outgoing.info.dest?.equals(disputeAddress));
const disputeOpened = await disputes.receiveMessage(forwarded);
if (exitCode(disputeOpened) !== 0) throw new Error(`Dispute open failed: ${exitCode(disputeOpened)}`);
const freeze = [...disputeOpened.outMessages.values()].find((outgoing) => outgoing.info.dest?.equals(escrowAddress));
if (exitCode(await escrow.receiveMessage(freeze)) !== 0) throw new Error("Escrow was not frozen");
const disputedEntries = [[seeders[0], 1000]];
const disputedSettlement = await settle(disputedId, reportFor(disputedId, disputedEntries, "completed"), disputedEntries);
if (exitCode(disputedSettlement.settled) !== 423) throw new Error("Frozen purchase was settled");
const resolveBody = beginCell().storeUint(0x47524403, 32).storeUint(0, 64)
  .storeUint(0, 256).storeUint(1, 1).endCell();
const resolved = await disputes.receiveMessage(message(admin, disputeAddress, toNano("0.08"), resolveBody));
if (exitCode(resolved) !== 0) throw new Error(`Dispute resolution failed: ${exitCode(resolved)}`);
const resolution = [...resolved.outMessages.values()].find((outgoing) => outgoing.info.dest?.equals(escrowAddress));
const refunded = await escrow.receiveMessage(resolution);
if (exitCode(refunded) !== 0 || refunded.outMessages.size !== 1) throw new Error("Dispute refund failed");

const failedPayoutId = purchaseId + 4n;
await buy(failedPayoutId);
const failedEntries = [[licenseAddress, 1000]];
const failedSettlement = await settle(
  failedPayoutId, reportFor(failedPayoutId, failedEntries, "completed"), failedEntries,
);
if (exitCode(failedSettlement.settled) !== 0) throw new Error("Payout setup failed");
const rejectedPayout = [...failedSettlement.settled.outMessages.values()][0];
const rejected = await license.receiveMessage(rejectedPayout);
if (exitCode(rejected) === 0 || rejected.outMessages.size !== 1) throw new Error("Payout did not bounce");
const bounced = [...rejected.outMessages.values()][0];
const bounceHandled = await escrow.receiveMessage(bounced);
if (exitCode(bounceHandled) !== 0) throw new Error(`Bounce accounting failed: ${exitCode(bounceHandled)}`);
const failedBudget = (await escrow.get("get_budget", [{ type: "int", value: failedPayoutId }])).stackReader.readCell().beginParse();
failedBudget.loadRef(); failedBudget.loadCoins(); failedBudget.loadUint(64);
if (failedBudget.loadCoins() !== 0n) throw new Error("Bounced payout remained marked as paid");
const payoutId = BigInt(`0x${beginCell().storeUint(failedPayoutId, 256).storeAddress(licenseAddress)
  .storeUint(0, 32).endCell().hash().toString("hex")}`) % (1n << 64n);
const failedPayout = (await escrow.get("get_payout", [{ type: "int", value: payoutId }])).stackReader.readCell().beginParse();
failedPayout.loadUintBig(256); failedPayout.loadAddress(); failedPayout.loadUintBig(64); failedPayout.loadCoins();
if (failedPayout.loadUint(1) !== 1) throw new Error("Bounced payout is not marked retryable");

blockchain.now = Math.floor(Date.now() / 1000) + 8 * 24 * 60 * 60;
const partialEntries = [[seeders[0], 400]];
const partial = await settle(partialId, reportFor(partialId, partialEntries, "partial"), partialEntries);
if (exitCode(partial.settled) !== 0 || partial.settled.outMessages.size !== 2) {
  throw new Error(`Expired partial settlement failed: ${exitCode(partial.settled)}`);
}
const partialAmounts = [...partial.settled.outMessages.values()].map((outgoing) => outgoing.info.value.coins);
const partialBudget = (await escrow.get("get_budget", [{ type: "int", value: partialId }])).stackReader.readCell().beginParse();
partialBudget.loadRef();
const partialTotal = partialBudget.loadCoins();
partialBudget.loadUint(64);
const partialPaid = partialBudget.loadCoins();
const partialRefund = partialBudget.loadCoins();
if (partialPaid !== partialTotal * 400n / 1000n || partialPaid + partialRefund !== partialTotal
    || partialAmounts.reduce((sum, value) => sum + value, 0n) + partial.settled.description.actionPhase.totalFwdFees !== partialTotal) {
  throw new Error("Partial payout and unspent refund are incorrect");
}

console.log(JSON.stringify({
  receiptsVerifiedOffChain: report.receiptCount,
  aggregateReports: 1,
  settlementCalls: 1,
  receiptOnChainCalls: 0,
  contractCallsIncludingEscrow: 2,
  payoutMessages: 3,
  oldReceiptMessageValueNanoTon: (899n * 30_000_000n).toString(),
  newSettlementMessageValueNanoTon: toNano("0.3").toString(),
  computeGasFeesNanoTon: (first.accepted.description.computePhase.gasFees + first.settled.description.computePhase.gasFees).toString(),
  payoutForwardFeesNanoTon: first.settled.description.actionPhase.totalFwdFees.toString(),
  repeatedSettlementExitCode: exitCode(replay.settled),
  partialPayoutNanoTon: partialPaid.toString(),
  partialRefundNanoTon: partialRefund.toString(),
}, null, 2));
console.log("Sandbox: 899 off-chain receipts, one aggregate settlement, three payouts and replay protection passed.");
