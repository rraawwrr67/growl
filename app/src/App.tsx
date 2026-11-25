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

interface SeederProfile {
  peer: string;
  bonusBalance: number;
  reputation: number;
  confirmedBytes: number;
  rank: number | null;
  todayBytes: number;
  todayBonus: number;
  todayReputation: number;
}

interface LeaderboardEntry {
  rank: number;
  peer: string;
  bonusBalance: number;
  reputation: number;
  confirmedBytes: number;
}

interface Backend {
  listFiles(): Promise<FileInfo[]>;
  publishWithDialog(): Promise<FileInfo | null>;
  download(rootHash: string): Promise<void>;
  getPeers(): Promise<string[]>;
  getBalances(): Promise<[string, number][]>;
  getSeederProfile(): Promise<SeederProfile>;
  getLeaderboard(): Promise<LeaderboardEntry[]>;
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
    getSeederProfile: () => invoke<SeederProfile>("get_seeder_profile"),
    getLeaderboard: () => invoke<LeaderboardEntry[]>("get_leaderboard", { limit: 50 }),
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

const MOCK_PROFILE: SeederProfile = {
  peer: "12D3KooWMockSeeder1111111111111111111111111111111111",
  bonusBalance: 128,
  reputation: 42,
  confirmedBytes: 672 * 1024 * 1024,
  rank: 1,
  todayBytes: 96 * 1024 * 1024,
  todayBonus: 96,
  todayReputation: 6,
};

function mockBackend(): Backend {
  return {
    listFiles: async () => MOCK,
    publishWithDialog: async () => null,
    download: async () => {},
    getPeers: async () => [],
    getBalances: async () => [["12D3KooW…mock", 950]],
    getSeederProfile: async () => MOCK_PROFILE,
    getLeaderboard: async () => [
      {
        rank: 1,
        peer: MOCK_PROFILE.peer,
        bonusBalance: MOCK_PROFILE.bonusBalance,
        reputation: MOCK_PROFILE.reputation,
        confirmedBytes: MOCK_PROFILE.confirmedBytes,
      },
      {
        rank: 2,
        peer: "12D3KooWMockSeeder2222222222222222222222222222222222",
        bonusBalance: 74,
        reputation: 31,
        confirmedBytes: 496 * 1024 * 1024,
      },
    ],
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
  const [profile, setProfile] = useState<SeederProfile | null>(null);
  const [leaderboard, setLeaderboard] = useState<LeaderboardEntry[]>([]);
  const [downloadHash, setDownloadHash] = useState("");
  const [notice, setNotice] = useState<string | null>(null);

  const refresh = useCallback(async () => {
    const b = backendRef.current;
    if (!b) return;
    const [nextFiles, nextPeers, nextBalances, nextProfile, nextLeaderboard] =
      await Promise.all([
        b.listFiles(),
        b.getPeers(),
        b.getBalances(),
        b.getSeederProfile(),
        b.getLeaderboard(),
      ]);
    setFiles(nextFiles);
    setPeers(nextPeers.length);
    setBalances(nextBalances);
    setProfile(nextProfile);
    setLeaderboard(nextLeaderboard);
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

        <section className="rewards">
          <div className="econ-header">
            <div>
              <h2>Бонусы и репутация</h2>
              <p className="section-subtitle">Награды за подтверждённую раздачу обновлений</p>
            </div>
            {profile && <span className="rank-badge">Место {profile.rank ?? "—"}</span>}
          </div>

          {profile && (
            <div className="profile-card">
              <div className="profile-peer" title={profile.peer}>
                {profile.peer.slice(0, 12)}…{profile.peer.slice(-8)}
              </div>
              <div className="stats-grid">
                <div className="stat">
                  <span className="stat-value">{profile.bonusBalance}</span>
                  <span className="stat-label">бонусов</span>
                </div>
                <div className="stat">
                  <span className="stat-value">{profile.reputation}</span>
                  <span className="stat-label">репутация</span>
                </div>
                <div className="stat">
                  <span className="stat-value">{formatSize(profile.confirmedBytes)}</span>
                  <span className="stat-label">подтверждено</span>
                </div>
              </div>
              <div className="today-line">
                Сегодня: {formatSize(profile.todayBytes)} · +{profile.todayBonus} бонусов · +{profile.todayReputation} репутации
              </div>
            </div>
          )}

          <div className="leaderboard-wrap">
            {leaderboard.length === 0 ? (
              <p className="empty">Рейтинг появится после первой подтверждённой передачи.</p>
            ) : (
              <table className="leaderboard">
                <thead>
                  <tr>
                    <th>#</th>
                    <th>Сидер</th>
                    <th>Репутация</th>
                    <th>Бонусы</th>
                    <th>Передано</th>
                  </tr>
                </thead>
                <tbody>
                  {leaderboard.map((row) => (
                    <tr
                      key={row.peer}
                      className={row.peer === profile?.peer ? "current-seeder" : undefined}
                    >
                      <td>{row.rank}</td>
                      <td className="account" title={row.peer}>
                        {row.peer.slice(0, 10)}…{row.peer.slice(-6)}
                      </td>
                      <td className="amount">{row.reputation}</td>
                      <td className="amount">{row.bonusBalance}</td>
                      <td className="amount">{formatSize(row.confirmedBytes)}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            )}
          </div>
          <p className="limits-note">
            1 бонус / МиБ · 1 репутация / 16 МиБ · лимит 100 бонусов и 25 репутации в сутки
          </p>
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
