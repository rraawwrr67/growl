import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  ArrowDownUp,
  BookOpen,
  Check,
  ChevronRight,
  CircleUserRound,
  Coins,
  Copy,
  Download,
  FileBox,
  FileUp,
  Hexagon,
  House,
  Link2,
  Medal,
  Network,
  PackageOpen,
  Play,
  Plus,
  Search,
  Share2,
  ShieldCheck,
  Trophy,
  Users,
  Wallet,
  X,
} from "lucide-react";
import type { LucideIcon } from "lucide-react";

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

interface SeederProfile {
  peer: string;
  bonusBalance: number;
  reputation: number;
  confirmedBytes: number;
  rank: number | null;
  todayBytes: number;
  todayBonus: number;
  todayReputation: number;
  rating: number;
  successRate: number;
  availability: number;
  speedBps: number;
  completedSeeds: number;
  failedTransfers: number;
  interruptedTransfers: number;
  uniqueDownloaders: number;
  isNewcomer: boolean;
}

interface LeaderboardEntry {
  rank: number;
  peer: string;
  bonusBalance: number;
  reputation: number;
  confirmedBytes: number;
  rating: number;
  successRate: number;
  availability: number;
  speedBps: number;
  completedSeeds: number;
  isNewcomer: boolean;
}

type View = "home" | "library" | "transfers" | "profile" | "rating";
type FileFilter = "all" | "seeding" | "downloading";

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

const isTauri =
  typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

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
    getLeaderboard: () =>
      invoke<LeaderboardEntry[]>("get_leaderboard", { limit: 50 }),
    faucet: () => invoke<number>("faucet"),
    onProgress: (cb) => {
      void listen<ProgressEvent>("growl://progress", (e) => cb(e.payload));
    },
    onDownloadComplete: (cb) => {
      void listen<CompletionEvent>("growl://download-complete", (e) =>
        cb(e.payload),
      );
    },
    onPeerChange: (cb) => {
      void listen("growl://peer-discovered", cb);
      void listen("growl://peer-expired", cb);
    },
  };
}

const MOCK_FILES: FileInfo[] = [
  {
    rootHash: "69966cd6366f1c6e4bb40fe27959ff62a02e93f77b7877bd6f7ad1486ff8d1c1",
    name: "Growl_Release_1.4.zip",
    size: 1_469_849_600,
    role: "seeding",
    chunksHave: 5600,
    chunksTotal: 5600,
  },
  {
    rootHash: "a45190f3ee68401fbff2119af05a64bc2d555f4e29f85f9c6a7d65bc2d02ad81",
    name: "Design_Assets.pack",
    size: 780_140_544,
    role: "downloading",
    chunksHave: 1830,
    chunksTotal: 3052,
  },
  {
    rootHash: "b16c02e11ab49e766a581065a53d11b62b8ea30d6a113768f57e55f6f9ef59b302",
    name: "Game_Update_2.8.bin",
    size: 3_006_177_280,
    role: "seeding",
    chunksHave: 11440,
    chunksTotal: 11440,
  },
  {
    rootHash: "c8622e2c7e9f043b9c2e1dbaa4f0f63e2cb7890a74123f3cf057aa7f34a18890",
    name: "World_Data.pak",
    size: 19_534_110_720,
    role: "seeding",
    chunksHave: 74496,
    chunksTotal: 74496,
  },
  {
    rootHash: "d20a0a55f3a13c071620bc2e71f44ea4f99847ee6d685c3ce88410854b702aa3",
    name: "Editor_Plugins.zip",
    size: 402_653_184,
    role: "downloading",
    chunksHave: 62,
    chunksTotal: 100,
  },
];

const MOCK_PROFILE: SeederProfile = {
  peer: "12D3KooWMockSeeder1111111111111111111111111111111111",
  bonusBalance: 1240,
  reputation: 842,
  confirmedBytes: 13_795_241_984,
  rank: 1,
  todayBytes: 1_610_612_736,
  todayBonus: 96,
  todayReputation: 18,
  rating: 876,
  successRate: 97,
  availability: 94,
  speedBps: 8_808_038,
  completedSeeds: 128,
  failedTransfers: 2,
  interruptedTransfers: 1,
  uniqueDownloaders: 24,
  isNewcomer: false,
};

const MOCK_BOARD: LeaderboardEntry[] = [
  {
    rank: 1,
    peer: MOCK_PROFILE.peer,
    bonusBalance: MOCK_PROFILE.bonusBalance,
    reputation: MOCK_PROFILE.reputation,
    confirmedBytes: MOCK_PROFILE.confirmedBytes,
    rating: MOCK_PROFILE.rating,
    successRate: MOCK_PROFILE.successRate,
    availability: MOCK_PROFILE.availability,
    speedBps: MOCK_PROFILE.speedBps,
    completedSeeds: MOCK_PROFILE.completedSeeds,
    isNewcomer: false,
  },
  {
    rank: 2,
    peer: "12D3KooWMockSeeder2222222222222222222222222222222222",
    bonusBalance: 980,
    reputation: 765,
    confirmedBytes: 12_546_762_752,
    rating: 801,
    successRate: 93,
    availability: 89,
    speedBps: 6_291_456,
    completedSeeds: 84,
    isNewcomer: false,
  },
  {
    rank: 3,
    peer: "12D3KooWMockSeeder3333333333333333333333333333333333",
    bonusBalance: 864,
    reputation: 701,
    confirmedBytes: 11_272_441_856,
    rating: 512,
    successRate: 50,
    availability: 100,
    speedBps: 0,
    completedSeeds: 0,
    isNewcomer: true,
  },
];

const MOCK_PEERS = [
  "12D3KooWGameHub01000000000000000000000000000000000000",
  "12D3KooWNode7A3F0000000000000000000000000000000000000",
  "12D3KooWRavenPeer000000000000000000000000000000000000",
  "12D3KooWDuskNode0000000000000000000000000000000000000",
];

let mockBalance = 950;

function mockBackend(): Backend {
  return {
    listFiles: async () => MOCK_FILES.map((file) => ({ ...file })),
    publishWithDialog: async () => null,
    download: async (rootHash) => {
      const file = MOCK_FILES.find((item) => item.rootHash === rootHash);
      if (file) {
        file.role = "downloading";
        file.chunksHave = Math.min(file.chunksHave, file.chunksTotal - 1);
      } else {
        MOCK_FILES.unshift({
          rootHash,
          name: `Content_${rootHash.slice(0, 8)}.bin`,
          size: 268_435_456,
          role: "downloading",
          chunksHave: 0,
          chunksTotal: 1024,
        });
      }
    },
    getPeers: async () => MOCK_PEERS,
    getBalances: async () => [["12D3KooW…mock", mockBalance]],
    getSeederProfile: async () => MOCK_PROFILE,
    getLeaderboard: async () => MOCK_BOARD,
    faucet: async () => {
      mockBalance += 1000;
      return mockBalance;
    },
    onProgress: () => {},
    onDownloadComplete: () => {},
    onPeerChange: () => {},
  };
}

const NAV_ITEMS: { id: View; label: string; icon: LucideIcon }[] = [
  { id: "home", label: "Главная", icon: House },
  { id: "library", label: "Библиотека", icon: BookOpen },
  { id: "transfers", label: "Передачи", icon: ArrowDownUp },
  { id: "profile", label: "Профиль", icon: CircleUserRound },
  { id: "rating", label: "Рейтинг", icon: Trophy },
];

function formatSize(bytes: number): string {
  const units = ["B", "KiB", "MiB", "GiB", "TiB"];
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit++;
  }
  return `${value.toFixed(unit === 0 ? 0 : 1)} ${units[unit]}`;
}

function shortPeer(peer: string, head = 8, tail = 6): string {
  if (peer.length <= head + tail + 1) return peer;
  return `${peer.slice(0, head)}…${peer.slice(-tail)}`;
}

function progressOf(file: FileInfo): number {
  if (file.chunksTotal === 0) return 0;
  return Math.min(100, Math.round((file.chunksHave / file.chunksTotal) * 100));
}

function Brand() {
  return (
    <div className="brand">
      <span className="brand-mark" aria-hidden="true">
        <Hexagon size={24} strokeWidth={1.8} />
        <Share2 size={12} className="brand-mark-inner" />
      </span>
      <span className="brand-copy">
        <strong>Growl</strong>
        <small>Share. Seed. Earn.</small>
      </span>
    </div>
  );
}

function Navigation({
  activeView,
  onChange,
  mobile = false,
}: {
  activeView: View;
  onChange: (view: View) => void;
  mobile?: boolean;
}) {
  return (
    <nav className={mobile ? "mobile-nav" : "main-nav"} aria-label="Основная навигация">
      {NAV_ITEMS.map(({ id, label, icon: Icon }) => (
        <button
          type="button"
          key={id}
          className={activeView === id ? "nav-item active" : "nav-item"}
          aria-current={activeView === id ? "page" : undefined}
          onClick={() => onChange(id)}
          title={label}
        >
          <Icon size={mobile ? 20 : 18} strokeWidth={1.8} />
          <span>{label}</span>
        </button>
      ))}
    </nav>
  );
}

function Sidebar({
  activeView,
  onChange,
  profile,
}: {
  activeView: View;
  onChange: (view: View) => void;
  profile: SeederProfile | null;
}) {
  return (
    <aside className="sidebar">
      <Brand />
      <Navigation activeView={activeView} onChange={onChange} />
      <div className="sidebar-reward">
        <Coins size={20} aria-hidden="true" />
        <span>Баланс сидера</span>
        <strong>{profile?.bonusBalance ?? 0}</strong>
        <small>бонусов за полезную раздачу</small>
      </div>
      <div className="sidebar-foot">
        <ShieldCheck size={16} />
        <span>Только проверенные передачи</span>
      </div>
    </aside>
  );
}

function StatusBadge({ role }: { role: string }) {
  const seeding = role === "seeding";
  return (
    <span className={seeding ? "status-badge seeding" : "status-badge downloading"}>
      {seeding ? <Check size={13} /> : <Download size={13} />}
      {seeding ? "На раздаче" : "Скачивание"}
    </span>
  );
}

function FileRow({
  file,
  onDownload,
  onCopy,
}: {
  file: FileInfo;
  onDownload: (rootHash: string) => void;
  onCopy: (rootHash: string) => void;
}) {
  const progress = progressOf(file);
  return (
    <article className="file-row">
      <div className="file-icon" aria-hidden="true">
        <FileBox size={24} strokeWidth={1.6} />
      </div>
      <div className="file-info">
        <div className="file-title-line">
          <h3>{file.name}</h3>
          <StatusBadge role={file.role} />
        </div>
        <div className="file-subtitle">
          <span>{formatSize(file.size)}</span>
          <span title={file.rootHash}>{file.rootHash.slice(0, 12)}…</span>
        </div>
        <div className="file-progress" aria-label={`Готово ${progress}%`}>
          <span style={{ transform: `scaleX(${progress / 100})` }} />
        </div>
        <div className="file-progress-copy">
          <span>
            {file.chunksHave.toLocaleString("ru-RU")} / {file.chunksTotal.toLocaleString("ru-RU")} частей
          </span>
          <span>{progress}%</span>
        </div>
      </div>
      {file.role === "downloading" ? (
        <button type="button" className="icon-action" onClick={() => onDownload(file.rootHash)} aria-label={`Продолжить ${file.name}`} title="Продолжить">
          <Play size={18} />
        </button>
      ) : (
        <button type="button" className="icon-action" onClick={() => onCopy(file.rootHash)} aria-label={`Копировать root hash ${file.name}`} title="Копировать root hash">
          <Copy size={17} />
        </button>
      )}
    </article>
  );
}

function DownloadForm({
  value,
  onChange,
  onDownload,
}: {
  value: string;
  onChange: (value: string) => void;
  onDownload: (rootHash: string) => void;
}) {
  return (
    <form
      className="download-panel"
      onSubmit={(event) => {
        event.preventDefault();
        onDownload(value);
      }}
    >
      <Link2 size={20} aria-hidden="true" />
      <div className="download-copy">
        <strong>Скачать по root hash</strong>
        <span>Проверим манифест и начнём передачу</span>
      </div>
      <label className="download-input">
        <span className="sr-only">Root hash контента</span>
        <input
          value={value}
          onChange={(event) => onChange(event.target.value.trim())}
          placeholder="Вставьте идентификатор контента"
          spellCheck={false}
        />
      </label>
      <button type="submit" className="secondary-button" disabled={value.length < 16}>
        <Download size={16} />
        Скачать
      </button>
    </form>
  );
}

function EmptyState({ title, copy }: { title: string; copy: string }) {
  return (
    <div className="empty-state">
      <PackageOpen size={30} strokeWidth={1.5} />
      <h3>{title}</h3>
      <p>{copy}</p>
    </div>
  );
}

function HomeView({
  files,
  peers,
  profile,
  onNavigate,
  onDownload,
  onCopy,
}: {
  files: FileInfo[];
  peers: string[];
  profile: SeederProfile | null;
  onNavigate: (view: View) => void;
  onDownload: (rootHash: string) => void;
  onCopy: (rootHash: string) => void;
}) {
  const featured = files.find((file) => file.role === "seeding") ?? files[0];
  const recent = files.filter((file) => file.rootHash !== featured?.rootHash).slice(0, 4);
  const activeCount = files.filter((file) => file.role === "downloading").length;
  const featuredName = featured?.name.replace(/\.[^.]+$/, "").replaceAll("_", " ") ?? "Growl";

  return (
    <>
      <div className="page-heading home-heading">
        <div>
          <h1>Главная</h1>
          <p>Обновления, раздачи и награды вашего узла</p>
        </div>
        <span className="network-status home-online"><i />{peers.length} узлов в сети</span>
      </div>

      {featured ? (
        <section className="home-hero" aria-labelledby="featured-title">
          <div className="home-hero-copy">
            <span className="home-eyebrow"><Share2 size={14} /> Доступно в сети</span>
            <h2 id="featured-title">{featuredName}</h2>
            <p>Раздавайте проверенные обновления другим участникам и получайте бонусы за полезную передачу.</p>
            <div className="home-hero-meta">
              <span>{formatSize(featured.size)}</span>
              <span>{featured.chunksTotal.toLocaleString("ru-RU")} частей</span>
              <span>SHA-256</span>
            </div>
            <div className="home-hero-actions">
              <button
                type="button"
                className="primary-button"
                onClick={() => featured.role === "downloading" ? onDownload(featured.rootHash) : onCopy(featured.rootHash)}
              >
                {featured.role === "downloading" ? <Play size={17} /> : <Copy size={17} />}
                {featured.role === "downloading" ? "Продолжить" : "Копировать root hash"}
              </button>
              <button type="button" className="home-text-button" onClick={() => onNavigate("library")}>
                Подробнее <ChevronRight size={16} />
              </button>
            </div>
          </div>
          <div className="home-hero-art" aria-hidden="true">
            <span className="hero-orbit hero-orbit-one" />
            <span className="hero-orbit hero-orbit-two" />
            <span className="hero-node hero-node-one"><Check size={17} /></span>
            <span className="hero-node hero-node-two"><Share2 size={17} /></span>
            <span className="hero-node hero-node-three"><Download size={17} /></span>
            <span className="hero-core"><Hexagon size={82} strokeWidth={1} /><Share2 size={32} /></span>
            <strong>GROWL</strong>
            <small>VERIFIED UPDATE</small>
          </div>
        </section>
      ) : (
        <EmptyState title="Добавьте первое обновление" copy="Опубликуйте файл, чтобы начать раздачу и получать бонусы." />
      )}

      <section className="home-stats" aria-label="Сводка узла">
        <button type="button" onClick={() => onNavigate("profile")}>
          <span className="home-stat-icon"><Coins size={20} /></span>
          <span><small>Бонусный баланс</small><strong>{profile?.bonusBalance.toLocaleString("ru-RU") ?? 0}</strong></span>
          <span className="home-stat-trend">+{profile?.todayBonus ?? 0} сегодня</span>
        </button>
        <button type="button" onClick={() => onNavigate("rating")}>
          <span className="home-stat-icon"><Medal size={20} /></span>
          <span><small>Рейтинг сидера</small><strong>{profile?.rating ?? 0}</strong></span>
          <span className="home-stat-trend">#{profile?.rank ?? "—"} в рейтинге</span>
        </button>
        <button type="button" onClick={() => onNavigate("transfers")}>
          <span className="home-stat-icon"><ArrowDownUp size={20} /></span>
          <span><small>Активные передачи</small><strong>{activeCount}</strong></span>
          <span className="home-stat-trend">{peers.length} источников</span>
        </button>
      </section>

      <section className="home-recent" aria-labelledby="recent-title">
        <div className="section-heading">
          <div><h2 id="recent-title">Недавние обновления</h2><p>Файлы и раздачи вашей библиотеки</p></div>
          <button type="button" className="home-text-button" onClick={() => onNavigate("library")}>Все файлы <ChevronRight size={16} /></button>
        </div>
        {recent.length > 0 ? (
          <div className="home-file-grid">
            {recent.map((file) => {
              const progress = progressOf(file);
              return (
                <article className="home-file-card" key={file.rootHash}>
                  <div className="home-file-top">
                    <span className="file-icon"><FileBox size={23} strokeWidth={1.6} /></span>
                    <StatusBadge role={file.role} />
                  </div>
                  <h3 title={file.name}>{file.name}</h3>
                  <p>{formatSize(file.size)} · {file.chunksTotal.toLocaleString("ru-RU")} частей</p>
                  <div className="file-progress" aria-label={`Готово ${progress}%`}><span style={{ transform: `scaleX(${progress / 100})` }} /></div>
                  <div className="home-file-foot">
                    <span>{file.role === "downloading" ? `${progress}% загружено` : "Готово к раздаче"}</span>
                    <button
                      type="button"
                      className="icon-action"
                      onClick={() => file.role === "downloading" ? onDownload(file.rootHash) : onCopy(file.rootHash)}
                      aria-label={file.role === "downloading" ? `Продолжить ${file.name}` : `Копировать root hash ${file.name}`}
                      title={file.role === "downloading" ? "Продолжить" : "Копировать root hash"}
                    >
                      {file.role === "downloading" ? <Play size={17} /> : <Copy size={16} />}
                    </button>
                  </div>
                </article>
              );
            })}
          </div>
        ) : (
          <EmptyState title="Пока нет других файлов" copy="Новые публикации и скачивания появятся здесь." />
        )}
      </section>
    </>
  );
}

function LibraryView({
  files,
  filter,
  onFilter,
  downloadHash,
  onDownloadHash,
  onDownload,
  onCopy,
}: {
  files: FileInfo[];
  filter: FileFilter;
  onFilter: (filter: FileFilter) => void;
  downloadHash: string;
  onDownloadHash: (value: string) => void;
  onDownload: (rootHash: string) => void;
  onCopy: (rootHash: string) => void;
}) {
  return (
    <>
      <div className="page-heading">
        <div>
          <h1>Библиотека</h1>
          <p>Ваши файлы, обновления и активные раздачи</p>
        </div>
        <span className="quiet-stat">{files.length} файлов</span>
      </div>
      <DownloadForm value={downloadHash} onChange={onDownloadHash} onDownload={onDownload} />
      <div className="filter-tabs" aria-label="Фильтр файлов">
        {([
          ["all", "Все"],
          ["seeding", "На раздаче"],
          ["downloading", "Скачивания"],
        ] as [FileFilter, string][]).map(([id, label]) => (
          <button type="button" key={id} className={filter === id ? "active" : ""} onClick={() => onFilter(id)}>
            {label}
          </button>
        ))}
      </div>
      <section className="file-list" aria-label="Файлы">
        {files.length === 0 ? (
          <EmptyState title="Здесь пока пусто" copy="Опубликуйте файл или измените параметры поиска." />
        ) : (
          files.map((file) => <FileRow key={file.rootHash} file={file} onDownload={onDownload} onCopy={onCopy} />)
        )}
      </section>
    </>
  );
}

function TransfersView({
  files,
  downloadHash,
  onDownloadHash,
  onDownload,
  onCopy,
}: {
  files: FileInfo[];
  downloadHash: string;
  onDownloadHash: (value: string) => void;
  onDownload: (rootHash: string) => void;
  onCopy: (rootHash: string) => void;
}) {
  const active = files.filter((file) => file.role === "downloading");
  const average = active.length
    ? Math.round(active.reduce((sum, file) => sum + progressOf(file), 0) / active.length)
    : 0;
  return (
    <>
      <div className="page-heading">
        <div>
          <h1>Передачи</h1>
          <p>Прогресс скачивания и проверка частей</p>
        </div>
        <span className="quiet-stat">{active.length} активных</span>
      </div>
      <div className="transfer-summary">
        <div>
          <span>Общий прогресс</span>
          <strong>{average}%</strong>
        </div>
        <div className="summary-track" aria-hidden="true">
          <span style={{ transform: `scaleX(${average / 100})` }} />
        </div>
        <p>Каждая часть проверяется по SHA-256 до подписания квитанции.</p>
      </div>
      <DownloadForm value={downloadHash} onChange={onDownloadHash} onDownload={onDownload} />
      <section className="file-list" aria-label="Активные передачи">
        {active.length === 0 ? (
          <EmptyState title="Нет активных передач" copy="Вставьте root hash выше, чтобы начать скачивание." />
        ) : (
          active.map((file) => <FileRow key={file.rootHash} file={file} onDownload={onDownload} onCopy={onCopy} />)
        )}
      </section>
    </>
  );
}

function ProfileView({
  profile,
  balances,
  onFaucet,
}: {
  profile: SeederProfile | null;
  balances: [string, number][];
  onFaucet: () => void;
}) {
  return (
    <>
      <div className="page-heading">
        <div>
          <h1>Профиль сидера</h1>
          <p>Награды и подтверждённый вклад в сеть</p>
        </div>
        <div className="profile-badges">
          {profile?.isNewcomer && <span className="rank-chip newcomer-chip"><ShieldCheck size={16} /> Новичок · есть exploration-слоты</span>}
          {profile?.rank && <span className="rank-chip"><Medal size={16} /> Место {profile.rank}</span>}
        </div>
      </div>
      {profile && (
        <>
          <section className="profile-hero">
            <div className="profile-identity">
              <span className="profile-avatar"><CircleUserRound size={28} /></span>
              <div>
                <strong>Текущий узел</strong>
                <span title={profile.peer}>{shortPeer(profile.peer, 14, 10)}</span>
              </div>
            </div>
            <div className="profile-bonus">
              <span>Бонусный баланс</span>
              <strong>{profile.bonusBalance.toLocaleString("ru-RU")}</strong>
              <small>+{profile.todayBonus} сегодня</small>
            </div>
            <div className="profile-metrics">
              <div><span>Рейтинг сидера</span><strong>{profile.rating}<small> / 1000</small></strong><small>Надёжность {profile.successRate}% · доступность {profile.availability}%</small></div>
              <div><span>Подтверждено</span><strong>{formatSize(profile.confirmedBytes)}</strong><small>{formatSize(profile.todayBytes)} сегодня</small></div>
            </div>
          </section>
          <section className="reputation-details" aria-label="Компоненты рейтинга">
            <div><span>Успешные передачи</span><strong>{profile.successRate}%</strong><small>{profile.failedTransfers} ошибок · {profile.interruptedTransfers} прервано</small></div>
            <div><span>Средняя скорость</span><strong>{formatSize(profile.speedBps)}/с</strong><small>По подтверждённым частям</small></div>
            <div><span>Завершённые раздачи</span><strong>{profile.completedSeeds}</strong><small>Без учёта повторов</small></div>
            <div><span>Полезность для сети</span><strong>{profile.uniqueDownloaders}</strong><small>Уникальных получателей</small></div>
          </section>
        </>
      )}
      <section className="reward-rules">
        <div><Coins size={20} /><strong>1 бонус</strong><span>за 1 МиБ полезной передачи</span></div>
        <div><Medal size={20} /><strong>1 очко</strong><span>за 16 МиБ подтверждённых данных</span></div>
        <div><ShieldCheck size={20} /><strong>Без накруток</strong><span>суточные лимиты и Ed25519-квитанции</span></div>
      </section>
      <section className="wallet-section">
        <div className="section-heading">
          <div><h2>Тестовый баланс</h2><p>Отдельный баланс экономики этапа 2</p></div>
          <button type="button" className="secondary-button" onClick={onFaucet}><Plus size={16} /> 1000</button>
        </div>
        {balances.length === 0 ? (
          <EmptyState title="Баланс пуст" copy="Используйте faucet для получения тестовых единиц." />
        ) : (
          <ul className="balance-list">
            {balances.map(([account, balance]) => (
              <li key={account}><Wallet size={17} /><span title={account}>{shortPeer(account, 12, 8)}</span><strong>{balance.toLocaleString("ru-RU")}</strong></li>
            ))}
          </ul>
        )}
      </section>
    </>
  );
}

function RatingView({
  leaderboard,
  profile,
}: {
  leaderboard: LeaderboardEntry[];
  profile: SeederProfile | null;
}) {
  return (
    <>
      <div className="page-heading">
        <div>
          <h1>Рейтинг сидеров</h1>
          <p>Надёжность, активность и подтверждённая польза для сети</p>
        </div>
        <span className="quiet-stat">{leaderboard.length} участников</span>
      </div>
      <div className="rating-head" aria-hidden="true"><span>Место и сидер</span><span>Надёжность</span><span>Доступность</span><span>Рейтинг</span></div>
      <section className="rating-list" aria-label="Локальный рейтинг">
        {leaderboard.length === 0 ? (
          <EmptyState title="Рейтинг пока пуст" copy="Первые проверенные передачи добавят участников." />
        ) : (
          leaderboard.map((row) => (
            <article key={row.peer} className={row.peer === profile?.peer ? "rating-row current" : "rating-row"}>
              <div className="rating-peer"><span className="rank-number">{row.rank}</span><span className="mini-avatar"><CircleUserRound size={19} /></span><div><strong>{shortPeer(row.peer)}</strong><small>{row.peer === profile?.peer ? "Ваш узел" : row.isNewcomer ? "Новичок · exploration" : `${row.completedSeeds} завершённых раздач`}</small></div></div>
              <span className="rating-metric"><strong>{row.successRate}%</strong><small>{formatSize(row.confirmedBytes)}</small></span>
              <span className="rating-metric"><strong>{row.availability}%</strong><small>{formatSize(row.speedBps)}/с</small></span>
              <div className="reputation-cell"><strong>{row.rating}</strong><small>из 1000</small><span><i style={{ transform: `scaleX(${row.rating / 1000})` }} /></span></div>
            </article>
          ))
        )}
      </section>
      <p className="rating-note"><ShieldCheck size={15} /> Надёжные узлы получают приоритет. Каждый четвёртый слот резервируется для новичков с ротацией кандидатов.</p>
    </>
  );
}

function RightRail({
  peers,
  files,
  profile,
  onProfile,
}: {
  peers: string[];
  files: FileInfo[];
  profile: SeederProfile | null;
  onProfile: () => void;
}) {
  const current = files.find((file) => file.role === "downloading");
  return (
    <aside className="right-rail">
      <section className="rail-section network-panel">
        <div className="rail-heading"><div><Network size={19} /><h2>Сеть</h2></div><span className="online-dot" /></div>
        <p>{peers.length} узлов доступно</p>
        <ul className="peer-list">
          {peers.slice(0, 4).map((peer) => (
            <li key={peer}><span className="peer-dot" /><span title={peer}>{shortPeer(peer, 10, 5)}</span><Check size={14} /></li>
          ))}
        </ul>
        {peers.length === 0 && <p className="rail-empty">Ожидаем обнаружение узлов…</p>}
        <div className="network-foot"><Users size={15} /><span>mDNS + Kademlia DHT</span></div>
      </section>
      <section className="rail-section current-transfer">
        <div className="rail-heading"><div><Download size={18} /><h2>Текущая передача</h2></div></div>
        {current ? (
          <>
            <strong>{current.name}</strong>
            <div className="rail-transfer-line"><span>{progressOf(current)}%</span><span>{formatSize(current.size)}</span></div>
            <div className="file-progress"><span style={{ transform: `scaleX(${progressOf(current) / 100})` }} /></div>
            <small>{current.chunksHave} из {current.chunksTotal} частей</small>
          </>
        ) : (
          <p className="rail-empty">Все скачивания завершены.</p>
        )}
      </section>
      <section className="rail-section rail-bonus">
        <div className="rail-heading"><div><Coins size={19} /><h2>Бонусы</h2></div></div>
        <strong className="rail-bonus-value">{profile?.bonusBalance.toLocaleString("ru-RU") ?? 0}</strong>
        <span>бонусов на балансе</span>
        <button type="button" onClick={onProfile}>Открыть профиль <ChevronRight size={16} /></button>
      </section>
      <div className="rail-proof"><ShieldCheck size={17} /><span>Награды начисляются только за проверенные данные</span></div>
    </aside>
  );
}

export default function App() {
  const backendRef = useRef<Backend | null>(null);
  const [files, setFiles] = useState<FileInfo[]>([]);
  const [peerList, setPeerList] = useState<string[]>([]);
  const [balances, setBalances] = useState<[string, number][]>([]);
  const [profile, setProfile] = useState<SeederProfile | null>(null);
  const [leaderboard, setLeaderboard] = useState<LeaderboardEntry[]>([]);
  const [downloadHash, setDownloadHash] = useState("");
  const [notice, setNotice] = useState<string | null>(null);
  const [activeView, setActiveView] = useState<View>("home");
  const [filter, setFilter] = useState<FileFilter>("all");
  const [search, setSearch] = useState("");

  const refresh = useCallback(async () => {
    const backend = backendRef.current;
    if (!backend) return;
    try {
      const [nextFiles, nextPeers, nextBalances, nextProfile, nextLeaderboard] =
        await Promise.all([
          backend.listFiles(),
          backend.getPeers(),
          backend.getBalances(),
          backend.getSeederProfile(),
          backend.getLeaderboard(),
        ]);
      setFiles(nextFiles);
      setPeerList(nextPeers);
      setBalances(nextBalances);
      setProfile(nextProfile);
      setLeaderboard(nextLeaderboard);
    } catch (error) {
      setNotice(`Не удалось обновить данные: ${String(error)}`);
    }
  }, []);

  useEffect(() => {
    let timer: number | undefined;
    let disposed = false;
    void (async () => {
      const backend = isTauri ? await tauriBackend() : mockBackend();
      if (disposed) return;
      backendRef.current = backend;
      backend.onProgress(() => void refresh());
      backend.onDownloadComplete((event) => {
        setNotice(`Скачано: ${event.path.split("/").pop()} · по сети ${formatSize(event.bytesFetched)}`);
        void refresh();
      });
      backend.onPeerChange(() => void refresh());
      await refresh();
      timer = window.setInterval(() => void refresh(), 2000);
    })();
    return () => {
      disposed = true;
      window.clearInterval(timer);
    };
  }, [refresh]);

  const filteredFiles = useMemo(() => {
    const query = search.trim().toLowerCase();
    return files.filter((file) => {
      const matchesFilter = filter === "all" || file.role === filter;
      const matchesSearch = !query || file.name.toLowerCase().includes(query) || file.rootHash.toLowerCase().includes(query);
      return matchesFilter && matchesSearch;
    });
  }, [files, filter, search]);

  const publish = async () => {
    const backend = backendRef.current;
    if (!backend) return;
    try {
      const info = await backend.publishWithDialog();
      if (info) {
        setNotice(`Опубликовано: ${info.name}`);
        setActiveView("library");
        await refresh();
      } else if (!isTauri) {
        setNotice("Выбор локального файла доступен в десктоп-приложении. Сейчас показаны демо-данные.");
      }
    } catch (error) {
      setNotice(`Ошибка публикации: ${String(error)}`);
    }
  };

  const startDownload = async (rootHash: string) => {
    const backend = backendRef.current;
    if (!backend) return;
    if (rootHash.length < 16) {
      setNotice("Введите root hash длиной не менее 16 символов.");
      return;
    }
    try {
      await backend.download(rootHash);
      setNotice(`Передача началась: ${rootHash.slice(0, 12)}…`);
      setDownloadHash("");
      setActiveView("transfers");
      await refresh();
    } catch (error) {
      setNotice(`Ошибка скачивания: ${String(error)}`);
    }
  };

  const copyHash = async (rootHash: string) => {
    try {
      await navigator.clipboard.writeText(rootHash);
      setNotice("Root hash скопирован в буфер обмена.");
    } catch {
      setNotice(`Root hash: ${rootHash}`);
    }
  };

  const mintFaucet = async () => {
    const backend = backendRef.current;
    if (!backend) return;
    try {
      const balance = await backend.faucet();
      setNotice(`Получено 1000 тестовых единиц. Баланс: ${balance}`);
      await refresh();
    } catch (error) {
      setNotice(`Ошибка faucet: ${String(error)}`);
    }
  };

  const changeSearch = (value: string) => {
    setSearch(value);
    if (value) setActiveView("library");
  };

  return (
    <div className="app-shell">
      <Sidebar activeView={activeView} onChange={setActiveView} profile={profile} />
      <div className="workspace">
        <header className="topbar">
          <label className="search-box">
            <Search size={18} aria-hidden="true" />
            <span className="sr-only">Поиск по библиотеке</span>
            <input value={search} onChange={(event) => changeSearch(event.target.value)} placeholder="Поиск файлов и root hash…" />
            {search && <button type="button" onClick={() => setSearch("")} aria-label="Очистить поиск"><X size={16} /></button>}
          </label>
          <div className="topbar-actions">
            <span className="network-status"><i />{peerList.length} пиров</span>
            <button type="button" className="profile-shortcut" onClick={() => setActiveView("profile")} aria-label="Открыть профиль">
              <CircleUserRound size={20} />
              <span>{shortPeer(profile?.peer ?? "Загрузка…", 6, 4)}</span>
            </button>
            <button type="button" className="primary-button" onClick={publish}><FileUp size={17} /><span>Добавить файл</span></button>
          </div>
        </header>
        <div className="workspace-body">
          <main className="content">
            {notice && (
              <div className="notice" role="status">
                <span>{notice}</span>
                <button type="button" onClick={() => setNotice(null)} aria-label="Закрыть уведомление"><X size={16} /></button>
              </div>
            )}
            {activeView === "home" && <HomeView files={files} peers={peerList} profile={profile} onNavigate={setActiveView} onDownload={startDownload} onCopy={copyHash} />}
            {activeView === "library" && <LibraryView files={filteredFiles} filter={filter} onFilter={setFilter} downloadHash={downloadHash} onDownloadHash={setDownloadHash} onDownload={startDownload} onCopy={copyHash} />}
            {activeView === "transfers" && <TransfersView files={files} downloadHash={downloadHash} onDownloadHash={setDownloadHash} onDownload={startDownload} onCopy={copyHash} />}
            {activeView === "profile" && <ProfileView profile={profile} balances={balances} onFaucet={mintFaucet} />}
            {activeView === "rating" && <RatingView leaderboard={leaderboard} profile={profile} />}
          </main>
          <RightRail peers={peerList} files={files} profile={profile} onProfile={() => setActiveView("profile")} />
        </div>
      </div>
      <Navigation activeView={activeView} onChange={setActiveView} mobile />
    </div>
  );
}
