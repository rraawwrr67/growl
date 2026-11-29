import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { AuthOutcome, AuthStage } from "./walletAuth";

const mocks = vi.hoisted(() => ({
  invoke: vi.fn(),
  createWalletClient: vi.fn(),
  signMessage: vi.fn(),
  constructTonUi: vi.fn(),
}));

vi.mock("@tauri-apps/api/core", () => ({ invoke: mocks.invoke }));
vi.mock("viem", async (importOriginal) => {
  const actual = await importOriginal<typeof import("viem")>();
  return {
    ...actual,
    custom: vi.fn((provider) => ({ provider })),
    createWalletClient: mocks.createWalletClient,
  };
});
vi.mock("@tonconnect/ui", () => ({ TonConnectUI: mocks.constructTonUi }));

type ModalHandler = (state: { status: string; closeReason: string | null }) => void;
type StatusHandler = (wallet: unknown) => void;

let tonUi: ReturnType<typeof makeTonUi>;
let statusHandler: StatusHandler | undefined;
let statusErrorHandler: ((error: unknown) => void) | undefined;
let modalHandler: ModalHandler | undefined;
let singleWalletModalHandler: ModalHandler | undefined;

const outcome: AuthOutcome = {
  token: "session-token",
  expiresAtMs: 2_000,
  linkedExistingProfile: false,
  profile: { id: "profile", createdAtMs: 1_000, wallets: [], settings: {} },
};

function makeTonUi() {
  return {
    connected: false,
    connectionRestored: Promise.resolve(),
    account: null,
    disconnect: vi.fn(async () => {}),
    setConnectRequestParameters: vi.fn(),
    onStatusChange: vi.fn((status: StatusHandler, errors: (error: unknown) => void) => {
      statusHandler = status;
      statusErrorHandler = errors;
      return vi.fn();
    }),
    onModalStateChange: vi.fn((handler: ModalHandler) => {
      modalHandler = handler;
      return vi.fn();
    }),
    onSingleWalletModalStateChange: vi.fn((handler: ModalHandler) => {
      singleWalletModalHandler = handler;
      return vi.fn();
    }),
    openModal: vi.fn(async () => {}),
  };
}

function makeEvmWallet(name = "MetaMask", rdns = "io.metamask") {
  const address = "0x1111111111111111111111111111111111111111";
  const provider = {
    request: vi.fn(async ({ method }: { method: string }) => {
      if (method === "eth_requestAccounts") return [address];
      if (method === "eth_chainId") return "0x1";
      throw new Error(`Unexpected RPC method: ${method}`);
    }),
  };
  return {
    info: { uuid: crypto.randomUUID(), name, icon: "", rdns },
    provider,
    address,
  };
}

function announceOnRequest(wallet: ReturnType<typeof makeEvmWallet>) {
  window.addEventListener("eip6963:requestProvider", () => {
    window.dispatchEvent(new CustomEvent("eip6963:announceProvider", {
      detail: { info: wallet.info, provider: wallet.provider },
    }));
  });
}

beforeEach(() => {
  vi.resetModules();
  vi.clearAllMocks();
  mocks.invoke.mockReset();
  mocks.createWalletClient.mockReset();
  mocks.signMessage.mockReset();
  mocks.constructTonUi.mockReset();
  const windowTarget = new EventTarget() as EventTarget & { __TAURI_INTERNALS__: object };
  windowTarget.__TAURI_INTERNALS__ = {};
  vi.stubGlobal("window", windowTarget);
  vi.stubEnv("VITE_APP_URL", "https://growl.app");
  vi.stubEnv("VITE_TON_MANIFEST_URL", "");
  statusHandler = undefined;
  statusErrorHandler = undefined;
  modalHandler = undefined;
  singleWalletModalHandler = undefined;
  tonUi = makeTonUi();
  mocks.constructTonUi.mockImplementation(function MockTonConnectUI() {
    return tonUi;
  });
  mocks.createWalletClient.mockReturnValue({ signMessage: mocks.signMessage });
});

afterEach(() => {
  vi.unstubAllGlobals();
  vi.unstubAllEnvs();
});

describe("EVM authentication", () => {
  it("connects MetaMask through EIP-6963/EIP-1193, then requests a separate SIWE signature", async () => {
    const wallet = makeEvmWallet();
    announceOnRequest(wallet);
    const message = "growl.app wants you to sign in with your Ethereum account:\n0x1111111111111111111111111111111111111111";
    mocks.signMessage.mockResolvedValue("0xsignature");
    mocks.invoke.mockImplementation(async (command: string) => {
      if (command === "create_evm_challenge") return { id: "evm-challenge", message, payload: null };
      if (command === "verify_evm") return outcome;
      throw new Error(`Unexpected command: ${command}`);
    });
    const stages: AuthStage[] = [];
    const { connectEvm } = await import("./walletAuth");

    await expect(connectEvm(undefined, (stage) => stages.push(stage), "io.metamask")).resolves.toBe(outcome);

    expect(wallet.provider.request.mock.calls.map(([request]) => request.method)).toEqual([
      "eth_requestAccounts",
      "eth_chainId",
    ]);
    expect(mocks.signMessage).toHaveBeenCalledWith({ account: wallet.address, message });
    expect(wallet.provider.request.mock.invocationCallOrder[0]).toBeLessThan(mocks.signMessage.mock.invocationCallOrder[0]);
    expect(mocks.invoke).toHaveBeenCalledWith("verify_evm", {
      challengeId: "evm-challenge",
      message,
      signature: "0xsignature",
      token: null,
    });
    expect(mocks.invoke.mock.calls.map(([command]) => command)).toEqual([
      "create_evm_challenge",
      "verify_evm",
    ]);
    expect(stages).toEqual(["connecting", "signing", "verifying"]);
  });

  it("selects Rabby explicitly when MetaMask is also installed", async () => {
    const metamask = makeEvmWallet();
    const rabby = makeEvmWallet("Rabby", "io.rabby");
    announceOnRequest(metamask);
    announceOnRequest(rabby);
    mocks.signMessage.mockResolvedValue("0xsignature");
    mocks.invoke.mockImplementation(async (command: string) => {
      if (command === "create_evm_challenge") return { id: "evm-challenge", message: "SIWE", payload: null };
      if (command === "verify_evm") return outcome;
      throw new Error(`Unexpected command: ${command}`);
    });
    const { connectEvm } = await import("./walletAuth");

    await expect(connectEvm(undefined, undefined, "io.rabby")).resolves.toBe(outcome);

    expect(metamask.provider.request).not.toHaveBeenCalled();
    expect(rabby.provider.request).toHaveBeenCalledWith({ method: "eth_requestAccounts" });
    expect(mocks.signMessage).toHaveBeenCalledWith({ account: rabby.address, message: "SIWE" });
  });

  it("supports a legacy window.ethereum provider only when EIP-6963 discovery fails", async () => {
    const wallet = makeEvmWallet();
    Object.assign(window, { ethereum: { ...wallet.provider, isMetaMask: true } });
    mocks.signMessage.mockResolvedValue("0xsignature");
    mocks.invoke.mockImplementation(async (command: string) => {
      if (command === "create_evm_challenge") return { id: "evm-challenge", message: "SIWE", payload: null };
      if (command === "verify_evm") return outcome;
      throw new Error(`Unexpected command: ${command}`);
    });
    const { connectEvm } = await import("./walletAuth");

    await expect(connectEvm()).resolves.toBe(outcome);
    expect(mocks.invoke).not.toHaveBeenCalledWith("connect_evm_browser", expect.anything());
  });

  it("does not create a challenge or request a signature after connection rejection", async () => {
    const wallet = makeEvmWallet();
    wallet.provider.request.mockRejectedValueOnce(new Error("User rejected the request"));
    announceOnRequest(wallet);
    const { connectEvm } = await import("./walletAuth");

    await expect(connectEvm(undefined, undefined, "io.metamask")).rejects.toThrow("User rejected");
    expect(mocks.invoke).not.toHaveBeenCalled();
    expect(mocks.signMessage).not.toHaveBeenCalled();
  });

  it("does not verify or create a session when the SIWE signature is rejected", async () => {
    const wallet = makeEvmWallet();
    announceOnRequest(wallet);
    mocks.invoke.mockResolvedValue({ id: "evm-challenge", message: "SIWE message", payload: null });
    mocks.signMessage.mockRejectedValue(new Error("User rejected the signature"));
    const { connectEvm } = await import("./walletAuth");

    await expect(connectEvm()).rejects.toThrow("User rejected the signature");
    expect(mocks.invoke).toHaveBeenCalledTimes(1);
    expect(mocks.invoke).toHaveBeenCalledWith("create_evm_challenge", {
      address: wallet.address,
      chainId: 1,
    });
    expect(mocks.invoke).not.toHaveBeenCalledWith("verify_evm", expect.anything());
  });

  it("uses the local system-browser bridge without any project ID when no provider exists", async () => {
    mocks.invoke.mockResolvedValue(outcome);
    const stages: AuthStage[] = [];
    const { connectEvm } = await import("./walletAuth");

    await expect(connectEvm(undefined, (stage) => stages.push(stage))).resolves.toBe(outcome);

    expect(mocks.invoke).toHaveBeenCalledExactlyOnceWith("connect_evm_browser", { token: null });
    expect(mocks.signMessage).not.toHaveBeenCalled();
    expect(stages).toEqual(["connecting", "browser"]);
  });
});

describe("TON authentication", () => {
  async function startTonConnection() {
    mocks.invoke.mockImplementation(async (command: string) => {
      if (command === "create_ton_challenge") {
        return { id: "ton-challenge", message: null, payload: "single-use-payload" };
      }
      if (command === "verify_ton") return outcome;
      throw new Error(`Unexpected command: ${command}`);
    });
    const { connectTon } = await import("./walletAuth");
    const promise = connectTon();
    await vi.waitFor(() => {
      expect(statusHandler).toBeDefined();
      expect(modalHandler).toBeDefined();
      expect(singleWalletModalHandler).toBeDefined();
    });
    return { promise };
  }

  it("uses the canonical HTTPS manifest and verifies the returned TON Proof locally", async () => {
    const { promise } = await startTonConnection();
    const proof = {
      timestamp: 1_700_000_000,
      domain: { lengthBytes: 9, value: "growl.app" },
      payload: "single-use-payload",
      signature: "c2lnbmF0dXJl",
    };
    statusHandler?.({
      account: {
        address: `0:${"11".repeat(32)}`,
        chain: "-239",
        publicKey: "22".repeat(32),
        walletStateInit: "state-init-boc",
      },
      connectItems: { tonProof: { name: "ton_proof", proof } },
    });

    await expect(promise).resolves.toBe(outcome);
    expect(mocks.constructTonUi).toHaveBeenCalledWith({
      manifestUrl: "https://growl.app/tonconnect-manifest.json",
    });
    expect(tonUi.openModal).toHaveBeenCalledOnce();
    expect(tonUi.setConnectRequestParameters).toHaveBeenCalledWith({
      state: "ready",
      value: { tonProof: "single-use-payload" },
    });
    expect(mocks.invoke).toHaveBeenCalledWith("verify_ton", {
      challengeId: "ton-challenge",
      account: {
        address: `0:${"11".repeat(32)}`,
        chain: "-239",
        publicKey: "22".repeat(32),
        walletStateInit: "state-init-boc",
      },
      proof,
      token: null,
    });
    expect(tonUi.setConnectRequestParameters).toHaveBeenLastCalledWith(undefined);
  });

  it("finishes waiting when the wallets modal is cancelled", async () => {
    const { promise } = await startTonConnection();
    modalHandler?.({ status: "closed", closeReason: "action-cancelled" });

    await expect(promise).rejects.toThrow("Подключение TON отменено");
    expect(mocks.invoke).toHaveBeenCalledTimes(1);
    expect(tonUi.setConnectRequestParameters).toHaveBeenLastCalledWith(undefined);
  });

  it("finishes waiting when the QR/deep-link wallet modal is cancelled", async () => {
    const { promise } = await startTonConnection();
    singleWalletModalHandler?.({ status: "closed", closeReason: "action-cancelled" });

    await expect(promise).rejects.toThrow("Подключение TON отменено");
    expect(mocks.invoke).toHaveBeenCalledTimes(1);
  });

  it("surfaces wallet connection errors", async () => {
    const { promise } = await startTonConnection();
    statusErrorHandler?.(new Error("User rejects connection"));

    await expect(promise).rejects.toThrow("User rejects connection");
    expect(mocks.invoke).toHaveBeenCalledTimes(1);
  });

  it("does not accept a wallet connection with a rejected TON Proof item", async () => {
    const { promise } = await startTonConnection();
    statusHandler?.({
      account: {
        address: `0:${"11".repeat(32)}`,
        chain: "-239",
        publicKey: "22".repeat(32),
        walletStateInit: "state-init-boc",
      },
      connectItems: {
        tonProof: { name: "ton_proof", error: { code: 400, message: "TON Proof was declined" } },
      },
    });

    await expect(promise).rejects.toThrow("TON Proof was declined");
    expect(mocks.invoke).toHaveBeenCalledTimes(1);
    expect(mocks.invoke).not.toHaveBeenCalledWith("verify_ton", expect.anything());
  });
});


describe("local desktop session", () => {
  it("restores the token from the backend credential store without WebView storage", async () => {
    mocks.invoke.mockResolvedValue(outcome);
    const { restoreAuth } = await import("./walletAuth");

    await expect(restoreAuth()).resolves.toBe(outcome);
    expect(mocks.invoke).toHaveBeenCalledExactlyOnceWith("resume_stored_session");
  });

  it("revokes the backend session and disconnects TON on logout", async () => {
    tonUi.connected = true;
    mocks.invoke.mockResolvedValue(undefined);
    const { getTonUi, logoutAuth } = await import("./walletAuth");
    await getTonUi();

    await logoutAuth("session-token");

    expect(mocks.invoke).toHaveBeenCalledWith("logout", { token: "session-token" });
    expect(tonUi.disconnect).toHaveBeenCalledOnce();
  });
});
