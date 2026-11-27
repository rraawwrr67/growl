import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  ArrowDownUp,
  BookOpen,
  Check,
  ChevronDown,
  ChevronRight,
  CircleUserRound,
  Coins,
  CreditCard,
  Copy,
  Download,
  FileBox,
  FileUp,
  Heart,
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
import AuthView from "./AuthView";
import WalletBalances from "./ChainBalancePanel";
import type { AuthOutcome, Web3Profile, WalletNetwork } from "./walletAuth";

const PaymentsView = lazy(() => import("./PaymentsView"));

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
  web3Confirmations: number;
  web3ConfirmationFailures: number;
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

type View = "home" | "library" | "payments" | "transfers" | "profile" | "rating";
type FileFilter = "all" | "seeding" | "downloading";

interface Backend {
  listFiles(): Promise<FileInfo[]>;
  publishWithDialog(): Promise<FileInfo | null>;
  download(rootHash: string): Promise<void>;
  downloadPurchased(rootHash: string, token: string, purchaseId: string): Promise<void>;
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
    downloadPurchased: (rootHash, token, purchaseId) => invoke<void>("download_purchased_file", {
      rootHash, token, purchaseId,
    }),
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
    name: "PEAK",
    size: 4_139_768_832,
    role: "seeding",
    chunksHave: 5600,
    chunksTotal: 5600,
  },
  {
    rootHash: "a45190f3ee68401fbff2119af05a64bc2d555f4e29f85f9c6a7d65bc2d02ad81",
    name: "Cult of the Lamb",
    size: 4_503_599_104,
    role: "seeding",
    chunksHave: 3052,
    chunksTotal: 3052,
  },
  {
    rootHash: "b16c02e11ab49e766a581065a53d11b62b8ea30d6a113768f57e55f6f9ef59b302",
    name: "Hollow Knight",
    size: 9_007_199_232,
    role: "downloading",
    chunksHave: 6864,
    chunksTotal: 11440,
  },
  {
    rootHash: "c8622e2c7e9f043b9c2e1dbaa4f0f63e2cb7890a74123f3cf057aa7f34a18890",
    name: "Star Birds",
    size: 2_147_483_648,
    role: "seeding",
    chunksHave: 8192,
    chunksTotal: 8192,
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
    downloadPurchased: async () => {},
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
  { id: "payments", label: "Покупки", icon: CreditCard },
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

const HOME_ARTWORK: Record<string, string> = {
  peak: "/images/peak-cover.jpg",
  "cult of the lamb": "/images/cult-cover.jpg",
  "hollow knight": "/images/hollow-cover.jpg",
  "star birds": "/images/star-birds-cover.jpg",
};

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
  const [favorite, setFavorite] = useState(false);
  const featured = files.find((file) => file.role === "seeding") ?? files[0];
  const recent = files.slice(0, 4);
  const featuredName = featured?.name.replace(/\.[^.]+$/, "").replaceAll("_", " ") ?? "Growl";
  const description = featuredName === "PEAK"
    ? "PEAK is a co-op climbing game where the slightest mistake can cost your life. Alone or with a group, your only hope of rescue is to scale the mountain at its center. Do you have what it takes to reach the PEAK?"
    : "Откройте проверенную раздачу, продолжите загрузку или поделитесь контентом с другими участниками сети.";

  if (!featured) {
    return <div className="home-empty"><EmptyState title="Добавьте первое обновление" copy="Опубликуйте файл, чтобы начать раздачу и получать бонусы." /></div>;
  }

  return (
    <section className="home-stage" aria-labelledby="featured-title">
      <img className="home-stage-background" src="/images/peak-hero.jpg" alt="" />
      <div className="home-stage-shade" aria-hidden="true" />

      <header className="home-topline">
        <span className="home-network"><Share2 size={16} /><span>{peers.length} узлов в сети</span><i /></span>
        <button type="button" className="home-profile" onClick={() => onNavigate("profile")}>
          <span><strong>Ваш узел</strong><small>{profile?.bonusBalance.toLocaleString("ru-RU") ?? 0} бонусов</small></span>
          <span className="home-profile-avatar"><CircleUserRound size={21} /></span>
        </button>
      </header>

      <div className="home-stage-body">
        <div className="home-spotlight">
          <h1 id="featured-title">{featuredName}</h1>
          <p>{description}</p>
          <div className="home-spotlight-actions">
            <button
              type="button"
              className="home-play-button"
              onClick={() => featured.role === "downloading" ? onDownload(featured.rootHash) : onNavigate("library")}
            >
              <Play size={16} fill="currentColor" />
              {featured.role === "downloading" ? "Продолжить" : "Играть"}
            </button>
            <button
              type="button"
              className={favorite ? "home-favorite active" : "home-favorite"}
              aria-pressed={favorite}
              onClick={() => setFavorite((value) => !value)}
            >
              <Heart size={16} fill={favorite ? "currentColor" : "none"} />
              {favorite ? "В избранном" : "В избранное"}
            </button>
          </div>
        </div>

        <aside className="home-discover" aria-label="Из вашей библиотеки">
          <div className="home-discovery-list">
            {recent.map((file) => {
              const artwork = HOME_ARTWORK[file.name.toLowerCase()];
              const progress = progressOf(file);
              return (
                <button
                  type="button"
                  className="home-discovery-card"
                  key={file.rootHash}
                  onClick={() => file.role === "downloading" ? onDownload(file.rootHash) : onCopy(file.rootHash)}
                  title={file.role === "downloading" ? `Продолжить загрузку ${file.name}` : `Копировать root hash ${file.name}`}
                >
                  {artwork ? <img src={artwork} alt="" /> : <span className="home-discovery-fallback"><FileBox size={26} /></span>}
                  <span className="home-discovery-copy">
                    <small>{file.role === "downloading" ? `${progress}% загружено` : "Готово к раздаче"}</small>
                    <strong>{file.name}</strong>
                    <span>{formatSize(file.size)}</span>
                  </span>
                  <FileBox className="home-discovery-platform" size={14} aria-hidden="true" />
                </button>
              );
            })}
          </div>
          <button type="button" className="home-discover-more" onClick={() => onNavigate("library")}>
            Смотреть все <ChevronRight size={15} />
          </button>
        </aside>
      </div>

      <button type="button" className="home-scroll" onClick={() => onNavigate("library")} aria-label="Открыть библиотеку">
        <ChevronDown size={18} />
      </button>
    </section>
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
  walletProfile,
  balances,
  linking,
  demo,
  onFaucet,
  onLinkWallet,
  onOpenPayments,
  onLogout,
}: {
  profile: SeederProfile | null;
  walletProfile: Web3Profile;
  balances: [string, number][];
  linking: WalletNetwork | null;
  demo: boolean;
  onFaucet: () => void;
  onLinkWallet: (network: WalletNetwork) => void;
  onOpenPayments: () => void;
  onLogout: () => void;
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
      <section className="wallet-section web3-profile-section">
        <div className="section-heading">
          <div><h2>Единая Web3-идентичность</h2><p>Один профиль · адресов: {walletProfile.wallets.length} · {demo ? "локальные демо-данные без подписей" : "отдельная подпись для каждого"}</p></div>
          <button type="button" className="text-button" onClick={onLogout}>Выйти</button>
        </div>
        <div className="profile-identity-meta">
          <span>Профиль <b title={walletProfile.id}>{shortPeer(walletProfile.id, 8, 6)}</b></span>
          <button type="button" className="text-button" onClick={onOpenPayments}>Покупки и лицензии <ChevronRight size={14} /></button>
        </div>
        <ul className="linked-wallet-list">
          {walletProfile.wallets.map((wallet) => (
            <li key={`${wallet.network}:${wallet.address}`}>
              <span className="linked-wallet-icon"><Wallet size={17} /></span>
              <div><strong>{wallet.network === "evm" ? "EVM · доступен для Base" : "TON"}</strong><span title={wallet.address}>{shortPeer(wallet.address, 14, 10)}</span></div>
              <small>{wallet.network === "evm" ? `Подпись · chain ${wallet.chainId}` : wallet.chainId === -239 ? "Mainnet" : "Testnet"}</small>
              <Check size={16} aria-label={demo ? "Демо-адрес" : "Владение подтверждено"} />
            </li>
          ))}
        </ul>
        <div className="linked-wallet-actions">
          <button type="button" className="secondary-button" disabled={linking !== null} onClick={() => onLinkWallet("evm")}><Plus size={15} /> {linking === "evm" ? "Ожидаем подпись…" : "Добавить EVM"}</button>
          <button type="button" className="secondary-button" disabled={linking !== null} onClick={() => onLinkWallet("ton")}><Plus size={15} /> {linking === "ton" ? "Ожидаем подпись…" : "Добавить TON"}</button>
        </div>
        <p className="wallet-security-note"><ShieldCheck size={15} /> Авторизация не равна оплате: сеть и адрес плательщика выбираются отдельно при создании счёта.</p>
      </section>
      <WalletBalances profile={walletProfile} demo={demo} />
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

function GrowlApp({
  authToken,
  walletProfile,
  onWalletProfile,
  onLogout,
}: {
  authToken: string;
  walletProfile: Web3Profile;
  onWalletProfile: (profile: Web3Profile) => void;
  onLogout: () => void;
}) {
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
  const [linking, setLinking] = useState<WalletNetwork | null>(null);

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
        const settlement = event.web3Confirmations + event.web3ConfirmationFailures > 0
          ? ` · подтверждений ${event.web3Confirmations}, ошибок ${event.web3ConfirmationFailures}`
          : "";
        setNotice(`Скачано: ${event.path.split("/").pop()} · по сети ${formatSize(event.bytesFetched)}${settlement}`);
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

  const startPurchasedDownload = async (rootHash: string, purchaseId: string) => {
    const backend = backendRef.current;
    if (!backend || !authToken) {
      setNotice("Войдите с подтверждённым кошельком перед скачиванием покупки.");
      return;
    }
    try {
      await backend.downloadPurchased(rootHash, authToken, purchaseId);
      setNotice("Передача началась. Подтверждения сидеров будут автоматически добавлены в очередь выплат.");
      setActiveView("transfers");
      await refresh();
    } catch (error) {
      setNotice(`Ошибка скачивания покупки: ${String(error)}`);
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

  const linkWallet = async (network: WalletNetwork) => {
    if (linking) return;
    setLinking(network);
    try {
      if (!isTauri) {
        const bytes = crypto.getRandomValues(new Uint8Array(network === "evm" ? 20 : 32));
        const address = `${network === "evm" ? "0x" : "0:"}${Array.from(bytes, (byte) => byte.toString(16).padStart(2, "0")).join("")}`;
        const now = Date.now();
        onWalletProfile({
          ...walletProfile,
          wallets: [...walletProfile.wallets, {
            network, address, chainId: network === "evm" ? 8453 : -239,
            createdAtMs: now, lastVerifiedMs: now,
          }],
        });
        setNotice("Демо-адрес добавлен локально. Подпись и блокчейн-проверка не выполнялись.");
        return;
      }
      const { connectEvm, connectTon } = await import("./walletAuth");
      const outcome = network === "evm"
        ? await connectEvm(authToken)
        : await connectTon(authToken);
      onWalletProfile(outcome.profile);
      setNotice("Кошелёк подтверждён подписью и привязан к профилю.");
    } catch (error) {
      setNotice(`Не удалось привязать кошелёк: ${String(error)}`);
    } finally {
      setLinking(null);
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
        {activeView !== "home" && (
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
                <span>{shortPeer(walletProfile.wallets[0]?.address ?? profile?.peer ?? "Кошелёк", 6, 4)}</span>
              </button>
              <button type="button" className="primary-button" onClick={publish}><FileUp size={17} /><span>Добавить файл</span></button>
            </div>
          </header>
        )}
        <div className={activeView === "home" ? "workspace-body home-mode" : "workspace-body"}>
          <main className="content">
            {notice && (
              <div className="notice" role="status">
                <span>{notice}</span>
                <button type="button" onClick={() => setNotice(null)} aria-label="Закрыть уведомление"><X size={16} /></button>
              </div>
            )}
            {activeView === "home" && <HomeView files={files} peers={peerList} profile={profile} onNavigate={setActiveView} onDownload={startDownload} onCopy={copyHash} />}
            {activeView === "library" && <LibraryView files={filteredFiles} filter={filter} onFilter={setFilter} downloadHash={downloadHash} onDownloadHash={setDownloadHash} onDownload={startDownload} onCopy={copyHash} />}
            {activeView === "payments" && <Suspense fallback={<div className="empty-state"><Wallet size={26} /><h3>Загружаем платёжный модуль…</h3></div>}><PaymentsView authToken={authToken} walletProfile={walletProfile} files={files} demo={!isTauri} onNotice={setNotice} onDownload={(rootHash, purchaseId) => void startPurchasedDownload(rootHash, purchaseId)} /></Suspense>}
            {activeView === "transfers" && <TransfersView files={files} downloadHash={downloadHash} onDownloadHash={setDownloadHash} onDownload={startDownload} onCopy={copyHash} />}
            {activeView === "profile" && <ProfileView profile={profile} walletProfile={walletProfile} balances={balances} linking={linking} demo={!isTauri} onFaucet={mintFaucet} onLinkWallet={(network) => void linkWallet(network)} onOpenPayments={() => setActiveView("payments")} onLogout={onLogout} />}
            {activeView === "rating" && <RatingView leaderboard={leaderboard} profile={profile} />}
          </main>
          {activeView !== "home" && <RightRail peers={peerList} files={files} profile={profile} onProfile={() => setActiveView("profile")} />}
        </div>
      </div>
      <Navigation activeView={activeView} onChange={setActiveView} mobile />
    </div>
  );
}

export { GrowlApp };

const AUTH_TOKEN_KEY = "growl.web3.session";

export default function App() {
  const [token, setToken] = useState<string | null>(() => localStorage.getItem(AUTH_TOKEN_KEY));
  const [walletProfile, setWalletProfile] = useState<Web3Profile | null>(null);
  const [restoring, setRestoring] = useState(Boolean(token));

  useEffect(() => {
    if (!token || walletProfile) {
      setRestoring(false);
      return;
    }
    let active = true;
    setRestoring(true);
    void import("./walletAuth")
      .then(({ resumeAuth }) => resumeAuth(token))
      .then((profile) => {
        if (active) setWalletProfile(profile);
      })
      .catch(() => {
        localStorage.removeItem(AUTH_TOKEN_KEY);
        if (active) setToken(null);
      })
      .finally(() => {
        if (active) setRestoring(false);
      });
    return () => {
      active = false;
    };
  }, [token, walletProfile]);

  const authenticated = (outcome: AuthOutcome) => {
    if (isTauri) localStorage.setItem(AUTH_TOKEN_KEY, outcome.token);
    setToken(outcome.token);
    setWalletProfile(outcome.profile);
  };

  const logout = () => {
    if (token && isTauri) {
      void import("./walletAuth")
        .then(({ logoutAuth }) => logoutAuth(token))
        .catch(() => undefined);
    }
    localStorage.removeItem(AUTH_TOKEN_KEY);
    setWalletProfile(null);
    setToken(null);
  };

  if (restoring) {
    return <main className="auth-page session-loading"><Hexagon size={28} /><span>Проверяем локальную сессию…</span></main>;
  }
  if (!token || !walletProfile) {
    return <AuthView onAuthenticated={authenticated} />;
  }
  return (
    <GrowlApp
      authToken={token}
      walletProfile={walletProfile}
      onWalletProfile={setWalletProfile}
      onLogout={logout}
    />
  );
}
