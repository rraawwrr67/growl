import { useCallback, useEffect, useRef, useState } from "react";

/**
 * Growl UI. Talks to the Rust backend via Tauri invoke/events when
 * running inside the desktop shell; falls back to mock data when
 * opened as a plain web page (e.g. for layout review).
 */

interface FileInfo {
  rootHash: string;
  name: string;
  size: number;
  role: string;
  chunksHave: number;
  chunksTotal: number;
}

interface ProgressEvent {
  rootHash: string;
  chunksHave: number;
  chunksTotal: number;
}

interface CompletionEvent {
  path: string;
  bytesReused: number;
  bytesFetched: number;
}

// --- Backend access layer ------------------------------------------------

const isTauri =
  typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

interface Backend {
  listFiles(): Promise<FileInfo[]>;
  publishWithDialog(): Promise<FileInfo | null>;
  download(rootHash: string): Promise<void>;
  getPeers(): Promise<string[]>;
  getBalances(): Promise<[string, number][]>;
  faucet(): Promise<number>;
  onProgress(cb: (e: ProgressEvent) => void): void;
  onDownloadComplete(cb: (e: CompletionEvent) => void): void;
  onPeerChange(cb: () => void): void;
}

async function tauriBackend(): Promise<Backend> {
  const { invoke } = await import("@tauri-apps/api/core");
  const { listen } = await import("@tauri-apps/api/event");
  const { open } = await import("@tauri-apps/plugin-dialog");
  return {
    listFiles: () => invoke<FileInfo[]>("list_files"),
    publishWithDialog: async () => {
      const path = await open({ multiple: false, directory: false });
      if (!path || typeof path !== "string") return null;
      return invoke<FileInfo>("publish_file", { path });
    },
    download: (rootHash) => invoke<void>("download_file", { rootHash }),
    getPeers: () => invoke<string[]>("get_peers"),
    getBalances: () => invoke<[string, number][]>("get_balances"),
    faucet: () => invoke<number>("faucet"),
    onProgress: (cb) => {
      listen<ProgressEvent>("growl://progress", (e) => cb(e.payload));
    },
    onDownloadComplete: (cb) => {
      listen<CompletionEvent>("growl://download-complete", (e) => cb(e.payload));
    },
    onPeerChange: (cb) => {
      listen("growl://peer-discovered", cb);
      listen("growl://peer-expired", cb);
    },
  };
}

const MOCK: FileInfo[] = [
  {
    rootHash: "69966cd6366f1c6e4bb40fe27959ff62a02e93f77b7877bd6f7ad1486ff8d1c1",
    name: "demo.bin",
    size: 1_048_576,
    role: "seeding",
    chunksHave: 4,
    chunksTotal: 4,
  },
];

function mockBackend(): Backend {
  return {
    listFiles: async () => MOCK,
    publishWithDialog: async () => null,
    download: async () => {},
    getPeers: async () => [],
    getBalances: async () => [["12D3KooW…mock", 950]],
    faucet: async () => 1950,
    onProgress: () => {},
    onDownloadComplete: () => {},
    onPeerChange: () => {},
  };
}

// --- UI helpers ----------------------------------------------------------

function formatSize(bytes: number): string {
  const units = ["B", "KiB", "MiB", "GiB"];
  let v = bytes;
  let u = 0;
  while (v >= 1024 && u < units.length - 1) {
    v /= 1024;
    u++;
  }
  return `${v.toFixed(u === 0 ? 0 : 1)} ${units[u]}`;
}

function FileRow({
  file,
  onDownload,
}: {
  file: FileInfo;
  onDownload: (rootHash: string) => void;
}) {
  const pct =
    file.chunksTotal === 0
      ? 0
      : Math.round((file.chunksHave / file.chunksTotal) * 100);
  return (
    <div className="file-row">
      <div className="file-main">
        <span className="file-name">{file.name}</span>
        <span className="file-hash">{file.rootHash.slice(0, 16)}…</span>
      </div>
      <div className="file-meta">
        <span>{formatSize(file.size)}</span>
        <span className={`badge badge-${file.role}`}>
          {file.role === "seeding" ? "раздаётся" : "скачивается"}
        </span>
        {file.role === "downloading" && (
          <button
            className="row-btn"
            onClick={() => onDownload(file.rootHash)}
          >
            продолжить
          </button>
        )}
      </div>
      <div className="progress">
        <div className="progress-bar" style={{ width: `${pct}%` }} />
      </div>
      <div className="progress-label">
        {file.chunksHave}/{file.chunksTotal} частей · {pct}%
      </div>
    </div>
  );
}

// --- App -----------------------------------------------------------------

export default function App() {
  const backendRef = useRef<Backend | null>(null);
  const [files, setFiles] = useState<FileInfo[]>([]);
  const [peers, setPeers] = useState(0);
  const [balances, setBalances] = useState<[string, number][]>([]);
  const [downloadHash, setDownloadHash] = useState("");
  const [notice, setNotice] = useState<string | null>(null);

  const refresh = useCallback(async () => {
    const b = backendRef.current;
    if (!b) return;
    setFiles(await b.listFiles());
    setPeers((await b.getPeers()).length);
    setBalances(await b.getBalances());
  }, []);

  useEffect(() => {
    let timer: number | undefined;
    (async () => {
      const b = isTauri ? await tauriBackend() : mockBackend();
      backendRef.current = b;
      b.onProgress(() => refresh());
      b.onDownloadComplete((e) => {
        setNotice(
          `Скачано: ${e.path.split("/").pop()} — переиспользовано ${formatSize(e.bytesReused)}, по сети ${formatSize(e.bytesFetched)}`
        );
        refresh();
      });
      b.onPeerChange(() => refresh());
      await refresh();
      timer = window.setInterval(refresh, 2000);
    })();
    return () => window.clearInterval(timer);
  }, [refresh]);

  const publish = async () => {
    const b = backendRef.current;
    if (!b || !isTauri) {
      setNotice("Публикация доступна в десктоп-приложении (npm run tauri dev).");
      return;
    }
    const info = await b.publishWithDialog();
    if (info) {
      setNotice(`Опубликовано: ${info.name} (${info.rootHash.slice(0, 16)}…)`);
      refresh();
    }
  };

  const startDownload = async (rootHash: string) => {
    const b = backendRef.current;
    if (!b || !isTauri) return;
    try {
      await b.download(rootHash);
      setNotice(`Скачивание началось: ${rootHash.slice(0, 16)}…`);
    } catch (e) {
      setNotice(`Ошибка: ${String(e)}`);
    }
  };

  const mintFaucet = async () => {
    const b = backendRef.current;
    if (!b || !isTauri) return;
    const balance = await b.faucet();
    setNotice(`Получено 1000 тестовых единиц. Баланс: ${balance}`);
    refresh();
  };

  return (
    <div className="app">
      <header className="header">
        <h1>🐺 Growl</h1>
        <span className="peers">
          {peers} пиров в сети{isTauri ? "" : " · веб-превью (моки)"}
        </span>
      </header>

      <main>
        <div className="toolbar">
          <button className="publish-btn" onClick={publish}>
            + Опубликовать файл
          </button>
          <div className="download-form">
            <input
              value={downloadHash}
              onChange={(e) => setDownloadHash(e.target.value.trim())}
              placeholder="root hash для скачивания"
              spellCheck={false}
            />
            <button
              className="row-btn"
              disabled={downloadHash.length < 16}
              onClick={() => startDownload(downloadHash)}
            >
              Скачать
            </button>
          </div>
        </div>

        {notice && (
          <div className="notice" onClick={() => setNotice(null)}>
            {notice}
          </div>
        )}

        <section className="file-list">
          {files.length === 0 ? (
            <p className="empty">
              Пока пусто. Опубликуйте файл, чтобы начать раздачу.
            </p>
          ) : (
            files.map((f) => (
              <FileRow key={f.rootHash} file={f} onDownload={startDownload} />
            ))
          )}
        </section>

        <section className="econ">
          <div className="econ-header">
            <h2>Экономика (тест)</h2>
            <button className="row-btn" onClick={mintFaucet}>
              +1000 (faucet)
            </button>
          </div>
          {balances.length === 0 ? (
            <p className="empty">Балансов пока нет.</p>
          ) : (
            <table className="balances">
              <tbody>
                {balances.map(([account, balance]) => (
                  <tr key={account}>
                    <td className="account">{account}</td>
                    <td className="amount">{balance}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
        </section>
      </main>
    </div>
  );
}
