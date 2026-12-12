import { describe, expect, it } from "vitest";
import { Address, beginCell, Cell } from "@ton/core";
import { makeTonJettonStateInit, tonStackCellBytes } from "./payments";

describe("TON RPC stack cells", () => {
  it("reads TonCenter tuple and object representations", () => {
    expect(tonStackCellBytes(["cell", { bytes: "YWJj" }])).toBe("YWJj");
    expect(tonStackCellBytes({ type: "cell", bytes: "YWJj" })).toBe("YWJj");
  });

  it("rejects missing or malformed cells", () => {
    expect(tonStackCellBytes(undefined)).toBeUndefined();
    expect(tonStackCellBytes(["num", "1"])).toBeUndefined();
    expect(tonStackCellBytes({ bytes: 42 })).toBeUndefined();
  });

  it("builds a serializable Jetton wallet StateInit bound to owner and master", () => {
    const owner = Address.parseRaw(`0:${"11".repeat(32)}`);
    const master = Address.parseRaw(`0:${"22".repeat(32)}`);
    const code = beginCell().storeUint(1, 8).endCell();
    const initial = makeTonJettonStateInit(owner, master, code);
    expect(Cell.fromBase64(initial.boc).hash().equals(initial.address.hash)).toBe(true);
    expect(initial.address.workChain).toBe(0);
  });
});
