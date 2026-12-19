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
  Gamepad2,
  Heart,
  Hexagon,
  House,
  Link2,
  LoaderCircle,
  Medal,
  Network,
  PackageOpen,
  Play,
  Plus,
  Search,
  Share2,
  ShieldCheck,
  Square,
  Trophy,
  Users,
  Wallet,
  X,
} from "lucide-react";
import type { LucideIcon } from "lucide-react";
import AuthView from "./AuthView";
import WalletBalances from "./ChainBalancePanel";
import type { AuthOutcome, Web3Profile, WalletNetwork } from "./walletAuth";
import { useLanguage, useTranslation } from "./language";
import LanguageToggle from "./LanguageToggle";
import PublishGameDialog from "./PublishGameDialog";
import GameVerificationDialog, { verificationStatusLabel } from "./GameVerificationDialog";
import VerificationSettingsDialog from "./VerificationSettingsDialog";
import AntiSpamDialog from "./AntiSpamDialog";
import type {
  FileInfo,
  PublishGameInput,
  ReleaseCandidate,
  TrustMode,
  VerifierNodeConfig,
  VerifierSettingsSnapshot,
  VerifierStatus,
  VerificationReport,
  VerificationSummary,
  AntiSpamConfig,
  AntiSpamEvent,
  CatalogEntry,
  ComplaintStatus,
  LimitDecision,
  ProductRelation,
  PublisherHistory,
  ReasonCode,
} from "./gamePublishing";

const PaymentsView = lazy(() => import("./PaymentsView"));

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
  installed?: boolean;
  installError?: string | null;
  signatureStatus?: "verified" | "unsigned";
  publisherName?: string | null;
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

type View = "home" | "store" | "library" | "payments" | "transfers" | "profile" | "rating";
type FileFilter = "all" | "seeding" | "downloading";

interface Backend {
  listFiles(): Promise<FileInfo[]>;
  publishGame(input: PublishGameInput): Promise<FileInfo>;
  getAntiSpamConfig(): Promise<AntiSpamConfig>;
  saveAntiSpamConfig(token: string, config: AntiSpamConfig): Promise<void>;
  getAntiSpamEvents(subjectId: string): Promise<AntiSpamEvent[]>;
  getCatalogHistory(rootHash: string): Promise<CatalogEntry[]>;
  setCatalogRemoved(rootHash: string, token: string, removed: boolean): Promise<void>;
  publisherLimits(product: string): Promise<LimitDecision>;
  publisherHistory(): Promise<PublisherHistory>;
  submitAntiSpamComplaint(rootHash: string, token: string, reasonCode: ReasonCode, text: string): Promise<AntiSpamEvent>;
  reviewAntiSpamComplaint(complaintId: string, token: string, status: ComplaintStatus, text: string): Promise<AntiSpamEvent>;
  disputeAntiSpamComplaint(complaintId: string, token: string, text: string): Promise<AntiSpamEvent>;
  confirmProductRelation(rootHash: string, token: string, originalRootHash: string, relation: ProductRelation): Promise<AntiSpamEvent>;
  confirmRemediation(complaintId: string, token: string, text: string): Promise<AntiSpamEvent>;
  getVerifierSettings(): Promise<VerifierSettingsSnapshot>;
  createVerifier(pseudonym: string | null, password: string): Promise<VerifierStatus>;
  unlockVerifier(password: string): Promise<VerifierStatus>;
  lockVerifier(): Promise<VerifierStatus>;
  rotateVerifier(password: string): Promise<VerifierStatus>;
  revokeVerifier(password: string): Promise<VerifierStatus>;
  saveVerifierConfig(token: string, config: VerifierNodeConfig): Promise<void>;
  setVerifierTrustMode(token: string, mode: TrustMode): Promise<void>;
  setVerifierTrust(token: string, verifierId: string, trust: boolean | null, groupName: string | null): Promise<void>;
  markVerificationFeedback(token: string, reportId: string, correct: boolean): Promise<void>;
  verificationCandidates(): Promise<ReleaseCandidate[]>;
  verifyReleaseCandidate(token: string, candidate: ReleaseCandidate): Promise<boolean>;
  getVerificationReports(rootHash: string): Promise<VerificationReport[]>;
  rescanGame(rootHash: string, token: string): Promise<VerificationSummary>;
  quarantineGame(rootHash: string, token: string): Promise<void>;
  launchGame(rootHash: string, token: string): Promise<{ pid: number }>;
  stopGame(rootHash: string, token: string): Promise<void>;
  download(rootHash: string): Promise<void>;
  downloadPurchased(rootHash: string, token: string, purchaseId: string): Promise<void>;
  getPeers(): Promise<string[]>;
  getBalances(): Promise<[string, number][]>;
  getSeederProfile(): Promise<SeederProfile>;
  getLeaderboard(): Promise<LeaderboardEntry[]>;
  faucet(): Promise<number>;
  onProgress(cb: (e: ProgressEvent) => void): void;
  onDownloadComplete(cb: (e: CompletionEvent) => void): void;
  onDownloadError(cb: (error: string) => void): void;
  onPeerChange(cb: () => void): void;
}

const isTauri =
  typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

async function tauriBackend(): Promise<Backend> {
  const { invoke } = await import("@tauri-apps/api/core");
  const { listen } = await import("@tauri-apps/api/event");
  return {
    listFiles: () => invoke<FileInfo[]>("list_files"),
    publishGame: (input) => invoke<FileInfo>("publish_game", { input }),
    getAntiSpamConfig: () => invoke<AntiSpamConfig>("anti_spam_config"),
    saveAntiSpamConfig: (token, config) => invoke<void>("save_anti_spam_config", { token, config }),
    getAntiSpamEvents: (subjectId) => invoke<AntiSpamEvent[]>("anti_spam_events", { subjectId, afterEventId: null }),
    getCatalogHistory: (rootHash) => invoke<CatalogEntry[]>("catalog_history", { rootHash }),
    setCatalogRemoved: (rootHash, token, removed) => invoke<void>("set_catalog_removed", { rootHash, token, removed }),
    publisherLimits: (product) => invoke<LimitDecision>("publisher_limits", { product }),
    publisherHistory: () => invoke<PublisherHistory>("publisher_history"),
    submitAntiSpamComplaint: (rootHash, token, reasonCode, text) => invoke<AntiSpamEvent>("submit_antispam_complaint", { rootHash, token, reasonCode, text }),
    reviewAntiSpamComplaint: (complaintId, token, status, text) => invoke<AntiSpamEvent>("review_antispam_complaint", { complaintId, token, status, text }),
    disputeAntiSpamComplaint: (complaintId, token, text) => invoke<AntiSpamEvent>("dispute_antispam_complaint", { complaintId, token, text }),
    confirmProductRelation: (rootHash, token, originalRootHash, relation) => invoke<AntiSpamEvent>("confirm_product_relation", { rootHash, token, originalRootHash, relation }),
    confirmRemediation: (complaintId, token, text) => invoke<AntiSpamEvent>("confirm_remediation", { complaintId, token, text }),
    getVerifierSettings: () => invoke<VerifierSettingsSnapshot>("verifier_settings"),
    createVerifier: (pseudonym, password) => invoke<VerifierStatus>("create_verifier", { pseudonym, password }),
    unlockVerifier: (password) => invoke<VerifierStatus>("unlock_verifier", { password }),
    lockVerifier: () => invoke<VerifierStatus>("lock_verifier"),
    rotateVerifier: (password) => invoke<VerifierStatus>("rotate_verifier", { password }),
    revokeVerifier: (password) => invoke<VerifierStatus>("revoke_verifier", { password }),
    saveVerifierConfig: (token, config) => invoke<void>("save_verifier_config", { token, config }),
    setVerifierTrustMode: (token, mode) => invoke<void>("set_verifier_trust_mode", { token, mode }),
    setVerifierTrust: (token, verifierId, trust, groupName) => invoke<void>("set_verifier_trust", { token, verifierId, trust, groupName }),
    markVerificationFeedback: (token, reportId, correct) => invoke<void>("mark_verification_feedback", { token, reportId, correct }),
    verificationCandidates: () => invoke<ReleaseCandidate[]>("verification_candidates"),
    verifyReleaseCandidate: (token, candidate) => invoke<boolean>("verify_release_candidate", { token, candidate }),
    getVerificationReports: (rootHash) => invoke<VerificationReport[]>("verification_reports", { rootHash }),
    rescanGame: (rootHash, token) => invoke<VerificationSummary>("rescan_game", { rootHash, token }),
    quarantineGame: (rootHash, token) => invoke<void>("quarantine_game", { rootHash, token }),
    launchGame: (rootHash, token) => invoke<{ pid: number }>("launch_game", { rootHash, token }),
    stopGame: (rootHash, token) => invoke<void>("stop_game", { rootHash, token }),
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
    onDownloadError: (cb) => {
      void listen<string>("growl://download-error", (event) => cb(event.payload));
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

const MOCK_VERIFIER_SETTINGS: VerifierSettingsSnapshot = {
  status: { configured: false, unlocked: false, revoked: false, profile: null },
  config: {
    enabled: false,
    automatic: false,
    maxCpuPercent: 50,
    maxRamMb: 2048,
    maxDiskBytes: 20 * 1024 * 1024 * 1024,
    maxNetworkBytesPerSecond: 4 * 1024 * 1024,
    maxGameBytes: 2 * 1024 * 1024 * 1024,
    maxConcurrent: 1,
  },
  trustMode: "ALL",
  trust: [],
  history: [],
};

const MOCK_ANTISPAM_CONFIG: AntiSpamConfig = {
  schemaVersion: 1,
  publicationWindowMs: 604800000,
  updateWindowMs: 86400000,
  newTier: { maxPublications: 3, maxActive: 5, maxUpdates: 3, republishCooldownMs: 86400000 },
  establishedTier: { maxPublications: 20, maxActive: 50, maxUpdates: 20, republishCooldownMs: 3600000 },
  restrictedTier: { maxPublications: 1, maxActive: 2, maxUpdates: 1, republishCooldownMs: 259200000 },
  establishedMinIndependentGroups: 2,
  establishedMinCleanReleases: 3,
  restoreNormalActivityMs: 2592000000,
  duplicatePackageThreshold: 0.95,
  duplicateMetadataThreshold: 0.9,
  similarTitleThreshold: 0.88,
  similarDescriptionThreshold: 0.8,
  maxEventBytes: 65536,
  maxEventsPerResponse: 64,
  maxEventsPerActor: 8,
  complaintGroupWindowMs: 604800000,
  maxComplaintsPerGroupWindow: 1,
};

function mockBackend(): Backend {
  return {
    listFiles: async () => MOCK_FILES.map((file) => ({ ...file })),
    publishGame: async () => {
      throw new Error("Game publication requires the desktop app");
    },
    getAntiSpamConfig: async () => MOCK_ANTISPAM_CONFIG,
    saveAntiSpamConfig: async () => {},
    getAntiSpamEvents: async () => [],
    getCatalogHistory: async () => [],
    setCatalogRemoved: async () => {},
    publisherLimits: async () => ({
      allowed: true,
      tier: "NEW",
      reason: null,
      retryAfterMs: null,
      publicationsRemaining: 3,
      activeRemaining: 5,
      updatesRemaining: 3,
    }),
    publisherHistory: async () => ({
      independentGroups: 0,
      cleanReleases: 0,
      confirmedIncidents: 0,
      remediatedIncidents: 0,
      lastRemediationMs: null,
      lastNormalActivityMs: null,
    }),
    submitAntiSpamComplaint: async () => { throw new Error("Anti-spam requires the desktop app"); },
    reviewAntiSpamComplaint: async () => { throw new Error("Anti-spam requires the desktop app"); },
    disputeAntiSpamComplaint: async () => { throw new Error("Anti-spam requires the desktop app"); },
    confirmProductRelation: async () => { throw new Error("Anti-spam requires the desktop app"); },
    confirmRemediation: async () => { throw new Error("Anti-spam requires the desktop app"); },
    getVerifierSettings: async () => MOCK_VERIFIER_SETTINGS,
    createVerifier: async () => { throw new Error("Verifier identity requires the desktop app"); },
    unlockVerifier: async () => { throw new Error("Verifier identity requires the desktop app"); },
    lockVerifier: async () => MOCK_VERIFIER_SETTINGS.status,
    rotateVerifier: async () => { throw new Error("Verifier identity requires the desktop app"); },
    revokeVerifier: async () => { throw new Error("Verifier identity requires the desktop app"); },
    saveVerifierConfig: async () => {},
    setVerifierTrustMode: async () => {},
    setVerifierTrust: async () => {},
    markVerificationFeedback: async () => {},
    verificationCandidates: async () => [],
    verifyReleaseCandidate: async () => { throw new Error("Verification requires the desktop app"); },
    getVerificationReports: async () => [],
    rescanGame: async () => {
      throw new Error("Game verification requires the desktop app");
    },
    quarantineGame: async () => {
      throw new Error("Quarantine requires the desktop app");
    },
    launchGame: async () => {
      throw new Error("Games can only be launched in the desktop app");
    },
    stopGame: async () => {},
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
    onDownloadError: () => {},
    onPeerChange: () => {},
  };
}

const NAV_ITEMS: { id: View; label: { ru: string; en: string }; icon: LucideIcon }[] = [
  { id: "home", label: { ru: "Главная", en: "Home" }, icon: House },
  { id: "store", label: { ru: "Магазин", en: "Store" }, icon: Gamepad2 },
  { id: "library", label: { ru: "Библиотека", en: "Library" }, icon: BookOpen },
  { id: "payments", label: { ru: "Покупки", en: "Purchases" }, icon: CreditCard },
  { id: "transfers", label: { ru: "Загрузки", en: "Downloads" }, icon: ArrowDownUp },
  { id: "profile", label: { ru: "Профиль", en: "Profile" }, icon: CircleUserRound },
  { id: "rating", label: { ru: "Рейтинг", en: "Rating" }, icon: Trophy },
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

function formatUsd(micros: number, locale: string): string {
  return new Intl.NumberFormat(locale, {
    style: "currency",
    currency: "USD",
    minimumFractionDigits: 2,
    maximumFractionDigits: 6,
  }).format(micros / 1_000_000);
}

function formatGameCount(count: number, locale: string): string {
  if (locale === "en-US") return `${count} ${count === 1 ? "game" : "games"}`;
  const plural = new Intl.PluralRules("ru-RU").select(count);
  const word = plural === "one" ? "игра" : plural === "few" ? "игры" : "игр";
  return `${count} ${word}`;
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
        <small>Play. Share. Earn.</small>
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
  const { language } = useLanguage();
  const t = useTranslation();
  return (
    <nav className={mobile ? "mobile-nav" : "main-nav"} aria-label={t("Основная навигация", "Main navigation")}>
      {NAV_ITEMS.map(({ id, label, icon: Icon }) => (
        <button
          type="button"
          key={id}
          className={activeView === id ? "nav-item active" : "nav-item"}
          aria-current={activeView === id ? "page" : undefined}
          onClick={() => onChange(id)}
          title={label[language]}
        >
          <Icon size={mobile ? 20 : 18} strokeWidth={1.8} />
          <span>{label[language]}</span>
        </button>
      ))}
    </nav>
  );
}

function Sidebar({
  activeView,
  onChange,
  profile,
  walletProfile,
}: {
  activeView: View;
  onChange: (view: View) => void;
  profile: SeederProfile | null;
  walletProfile: Web3Profile;
}) {
  const t = useTranslation();
  const wallet = walletProfile.wallets[0];
  return (
    <aside className="sidebar">
      <Brand />
      <Navigation activeView={activeView} onChange={onChange} />
      <button type="button" className="sidebar-wallet" onClick={() => onChange("profile")} title={wallet?.address}>
        <span className="sidebar-wallet-icon"><Wallet size={19} /></span>
        <span className="sidebar-wallet-copy">
          <small>{t("Авторизованный кошелёк", "Connected wallet")}</small>
          <strong>{shortPeer(wallet?.address ?? profile?.peer ?? t("Не подключён", "Not connected"), 4, 4)}</strong>
        </span>
        <span className="sidebar-wallet-status" aria-label={t("Кошелёк подключён", "Wallet connected")} />
        <span className="sidebar-wallet-balance"><Coins size={13} /> {profile?.bonusBalance.toLocaleString() ?? 0}</span>
      </button>
      <div className="sidebar-foot">
        <ShieldCheck size={16} />
        <span>{t("Проверка подписей и целостности", "Signature and integrity checks")}</span>
      </div>
    </aside>
  );
}

function StatusBadge({ role }: { role: string }) {
  const t = useTranslation();
  const seeding = role === "seeding";
  return (
    <span className={seeding ? "status-badge seeding" : "status-badge downloading"}>
      {seeding ? <Check size={13} /> : <Download size={13} />}
      {seeding ? t("На раздаче", "Seeding") : t("Скачивание", "Downloading")}
    </span>
  );
}

function FileRow({
  file,
  onDownload,
  onCopy,
  onPlay,
  launching,
}: {
  file: FileInfo;
  onDownload: (rootHash: string) => void;
  onCopy: (rootHash: string) => void;
  onPlay?: (rootHash: string) => void;
  launching?: boolean;
}) {
  const { locale } = useLanguage();
  const t = useTranslation();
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
          <span title={file.publisherId ?? undefined}>
            {file.signatureStatus === "verified"
              ? file.publisherName
              : file.signatureStatus === "invalid"
                ? t("Недействительная подпись", "Invalid signature")
                : t("Без подписи издателя", "No publisher signature")}
          </span>
        </div>
        <div className="file-progress" aria-label={t(`Готово ${progress}%`, `${progress}% complete`)}>
          <span style={{ transform: `scaleX(${progress / 100})` }} />
        </div>
        <div className="file-progress-copy">
          <span>
            {file.chunksHave.toLocaleString(locale)} / {file.chunksTotal.toLocaleString(locale)} {t("частей", "chunks")}
          </span>
          <span>{progress}%</span>
        </div>
      </div>
      {file.role === "downloading" ? (
        <button type="button" className="icon-action" onClick={() => onDownload(file.rootHash)} aria-label={t(`Продолжить ${file.name}`, `Resume ${file.name}`)} title={t("Продолжить", "Resume")}>
          <Play size={18} />
        </button>
      ) : (
        <div className="file-actions">
          {file.entryPath && file.installed && (
            <button
              type="button"
              className={file.running ? "game-play-action running" : "game-play-action"}
              onClick={() => onPlay?.(file.rootHash)}
              disabled={launching}
              aria-label={file.running ? t(`Остановить ${file.name}`, `Stop ${file.name}`) : t(`Играть в ${file.name}`, `Play ${file.name}`)}
              title={file.running ? t("Остановить", "Stop") : t("Играть", "Play")}
            >
              {launching ? <LoaderCircle className="spin" size={16} /> : file.running ? <Square size={15} fill="currentColor" /> : <Play size={16} fill="currentColor" />}
              <span>{file.running ? t("Остановить", "Stop") : t("Играть", "Play")}</span>
            </button>
          )}
          <button type="button" className="icon-action" onClick={() => onCopy(file.rootHash)} aria-label={t(`Копировать root hash ${file.name}`, `Copy root hash for ${file.name}`)} title={t("Копировать root hash", "Copy root hash")}>
            <Copy size={17} />
          </button>
        </div>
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
  const t = useTranslation();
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
        <strong>{t("Добавить игру по root hash", "Add a game by root hash")}</strong>
        <span>{t("Проверим подпись, манифест и каждую часть файла", "We will verify the signature, manifest, and every file chunk")}</span>
      </div>
      <label className="download-input">
        <span className="sr-only">{t("Root hash игры", "Game root hash")}</span>
        <input
          value={value}
          onChange={(event) => onChange(event.target.value.trim())}
          placeholder={t("Вставьте идентификатор игры", "Paste the game identifier")}
          spellCheck={false}
        />
      </label>
      <button type="submit" className="secondary-button" disabled={value.length < 16}>
        <Download size={16} />
        {t("Скачать", "Download")}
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
}: {
  files: FileInfo[];
  peers: string[];
  profile: SeederProfile | null;
  onNavigate: (view: View) => void;
  onDownload: (rootHash: string) => void;
}) {
  const { locale } = useLanguage();
  const t = useTranslation();
  const [favorite, setFavorite] = useState(false);
  const featured = files.find((file) => file.role === "seeding") ?? files[0];
  const recent = files.slice(0, 4);
  const featuredName = featured?.name.replace(/\.[^.]+$/, "").replaceAll("_", " ") ?? "Growl";
  const description = featuredName === "PEAK"
    ? t(
      "PEAK — кооперативная игра о скалолазании, где малейшая ошибка может стоить жизни. В одиночку или с командой вам нужно покорить вершину в центре острова. Сможете добраться до PEAK?",
      "PEAK is a co-op climbing game where the slightest mistake can cost your life. Alone or with a group, your only hope of rescue is to scale the mountain at its center. Do you have what it takes to reach the PEAK?",
    )
    : t(
      "Откройте проверенную игру, продолжите загрузку или помогите другим игрокам получить её быстрее.",
      "Open a verified game, resume a download, or help other players get it faster.",
    );

  if (!featured) {
    return <div className="home-empty"><EmptyState title={t("Добавьте первую игру", "Add your first game")} copy={t("Добавьте игру в библиотеку, чтобы начать раздачу и получать бонусы.", "Add a game to your library to start seeding and earning bonuses.")} /></div>;
  }

  return (
    <section className="home-stage" aria-labelledby="featured-title">
      <img className="home-stage-background" src="/images/peak-hero.jpg" alt="" />
      <div className="home-stage-shade" aria-hidden="true" />

      <header className="home-topline">
        <span className="home-network"><Share2 size={16} /><span>{t(`${peers.length} узлов в сети`, `${peers.length} peers online`)}</span><i /></span>
        <div className="home-topline-actions">
          <LanguageToggle />
          <button type="button" className="home-profile" onClick={() => onNavigate("profile")}>
            <span><strong>{t("Ваш узел", "Your node")}</strong><small>{profile?.bonusBalance.toLocaleString(locale) ?? 0} {t("бонусов", "bonuses")}</small></span>
            <span className="home-profile-avatar"><CircleUserRound size={21} /></span>
          </button>
        </div>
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
              {featured.role === "downloading" ? t("Продолжить", "Resume") : t("Играть", "Play")}
            </button>
            <button
              type="button"
              className={favorite ? "home-favorite active" : "home-favorite"}
              aria-pressed={favorite}
              onClick={() => setFavorite((value) => !value)}
            >
              <Heart size={16} fill={favorite ? "currentColor" : "none"} />
              {favorite ? t("В избранном", "Saved") : t("В избранное", "Save")}
            </button>
          </div>
        </div>

        <aside className="home-discover" aria-label={t("Из вашей библиотеки", "From your library")}>
          <div className="home-discovery-list">
            {recent.map((file) => {
              const artwork = file.cover ?? HOME_ARTWORK[file.name.toLowerCase()];
              const progress = progressOf(file);
              return (
                <button
                  type="button"
                  className="home-discovery-card"
                  key={file.rootHash}
                  onClick={() => file.role === "downloading" ? onDownload(file.rootHash) : onNavigate("store")}
                  title={file.role === "downloading" ? t(`Продолжить загрузку ${file.name}`, `Resume downloading ${file.name}`) : t(`Открыть ${file.name} в магазине`, `Open ${file.name} in the store`)}
                >
                  {artwork ? <img src={artwork} alt="" /> : <span className="home-discovery-fallback"><Gamepad2 size={26} /></span>}
                  <span className="home-discovery-copy">
                    <small>{file.role === "downloading" ? t(`${progress}% загружено`, `${progress}% downloaded`) : t("Доступно в библиотеке", "Available in your library")}</small>
                    <strong>{file.name}</strong>
                    <span>{formatSize(file.size)}</span>
                  </span>
                  <Gamepad2 className="home-discovery-platform" size={14} aria-hidden="true" />
                </button>
              );
            })}
          </div>
          <button type="button" className="home-discover-more" onClick={() => onNavigate("store")}>
            {t("Открыть магазин", "Explore store")} <ChevronRight size={15} />
          </button>
        </aside>
      </div>

      <button type="button" className="home-scroll" onClick={() => onNavigate("library")} aria-label={t("Открыть библиотеку", "Open library")}>
        <ChevronDown size={18} />
      </button>
    </section>
  );
}

function StoreView({
  files,
  query,
  onDownload,
  onOpenLibrary,
  onPurchase,
  onOpenVerification,
}: {
  files: FileInfo[];
  query: string;
  onDownload: (rootHash: string) => void;
  onOpenLibrary: () => void;
  onPurchase: (rootHash: string) => void;
  onOpenVerification: (rootHash: string) => void;
}) {
  const { locale } = useLanguage();
  const t = useTranslation();
  const normalizedQuery = query.trim().toLowerCase();
  const games = files
    .filter((file) => !file.catalogStatus || file.catalogStatus === "PUBLISHED" || file.catalogStatus === "LIMITED_VISIBILITY")
    .filter((file) => !normalizedQuery || file.name.toLowerCase().includes(normalizedQuery))
    .sort((left, right) => {
      if (left.catalogStatus === right.catalogStatus) return 0;
      if (left.catalogStatus === "LIMITED_VISIBILITY") return 1;
      if (right.catalogStatus === "LIMITED_VISIBILITY") return -1;
      return 0;
    });

  return (
    <section className="store-view" aria-labelledby="store-title">
      <div className="page-heading">
        <div>
          <h1 id="store-title">{t("Магазин игр", "Game store")}</h1>
          <p>{t("Находите игры и загружайте их через проверенную сеть Growl", "Discover games and download them through Growl's verified network")}</p>
        </div>
        <span className="quiet-stat">{formatGameCount(games.length, locale)}</span>
      </div>
      {games.length === 0 ? (
        <EmptyState
          title={t("Игры не найдены", "No games found")}
          copy={t("Измените поисковый запрос или добавьте игру по root hash в библиотеке.", "Try another search or add a game by root hash in your library.")}
        />
      ) : (
        <div className="store-grid">
          {games.map((file) => {
            const artwork = file.cover ?? HOME_ARTWORK[file.name.toLowerCase()];
            const downloading = file.role === "downloading";
            const progress = progressOf(file);
            const price = file.priceUsdMicros ?? null;
            return (
              <article className="store-game" key={file.rootHash}>
                <div className="store-game-art">
                  {artwork ? <img src={artwork} alt="" /> : <span><Gamepad2 size={34} /></span>}
                  <span className={downloading ? "store-game-state downloading" : "store-game-state"}>
                    {downloading
                      ? t(`${progress}% загружено`, `${progress}% downloaded`)
                      : file.signatureStatus === "verified"
                        ? t("Подпись проверена", "Signature verified")
                        : file.signatureStatus === "invalid"
                          ? t("Подпись недействительна", "Invalid signature")
                          : t("Наследная публикация без подписи", "Legacy unsigned publication")}
                  </span>
                </div>
                <div className="store-game-copy">
                  <div>
                    <h2>{file.name}</h2>
                    <p title={file.publisherId ?? undefined}>{file.publisherName ? `${file.publisherName} · ` : ""}{formatSize(file.size)} · {price ? formatUsd(price, locale) : "Growl P2P"}</p>
                    {file.catalogStatus === "LIMITED_VISIBILITY" && <p className="catalog-warning" title={file.originalRootHash ?? undefined}>{t("Ограниченная видимость", "Limited visibility")}{file.catalogReason ? `: ${file.catalogReason}` : ""}</p>}
                  </div>
                  <button type="button" className="game-security-summary" onClick={() => onOpenVerification(file.rootHash)}>
                    <span>
                      <ShieldCheck size={14} />{t("Безопасность", "Security")}
                      <strong className={`scan-status status-${(file.verification?.overall ?? "NOT_SCANNED").toLowerCase()}`}>
                        {file.quarantined ? t("Карантин", "Quarantined") : verificationStatusLabel(file.verification?.overall, t)}
                      </strong>
                    </span>
                    <small>{t("Структура", "Structure")}: {verificationStatusLabel(file.verification?.structural.status, t)} · {t("Антивирус", "Malware")}: {verificationStatusLabel(file.verification?.malware.status, t)}</small>
                    <small>{t("Статика", "Static")}: {verificationStatusLabel(file.verification?.staticAnalysis.status, t)} · Sandbox: {verificationStatusLabel(file.verification?.sandbox.status, t)}</small>
                    <small>{file.verification?.lastCheckedMs
                      ? t(`Проверено: ${new Date(file.verification.lastCheckedMs).toLocaleDateString(locale)}`, `Scanned: ${new Date(file.verification.lastCheckedMs).toLocaleDateString(locale)}`)
                      : t("Результатов проверки нет", "No verification results")}</small>
                  </button>
                  <button
                    type="button"
                    className={downloading || price ? "primary-button" : "secondary-button"}
                    onClick={() => downloading
                      ? onDownload(file.rootHash)
                      : price
                        ? onPurchase(file.rootHash)
                        : onOpenLibrary()}
                  >
                    {downloading ? <Play size={16} /> : price ? <CreditCard size={16} /> : <BookOpen size={16} />}
                    {downloading ? t("Продолжить", "Resume") : price ? t("Купить", "Buy") : t("В библиотеке", "In library")}
                  </button>
                </div>
              </article>
            );
          })}
        </div>
      )}
    </section>
  );
}

function LibraryView({
  files,
  allFiles,
  peers,
  filter,
  onFilter,
  downloadHash,
  onDownloadHash,
  onDownload,
  onCopy,
  onOpenStore,
  onPlay,
  launching,
}: {
  files: FileInfo[];
  allFiles: FileInfo[];
  peers: string[];
  filter: FileFilter;
  onFilter: (filter: FileFilter) => void;
  downloadHash: string;
  onDownloadHash: (value: string) => void;
  onDownload: (rootHash: string) => void;
  onCopy: (rootHash: string) => void;
  onOpenStore: () => void;
  onPlay: (rootHash: string) => void;
  launching: string | null;
}) {
  const { locale, language } = useLanguage();
  const t = useTranslation();
  const catalog = allFiles.length > 0 ? allFiles : MOCK_FILES;
  const recent = catalog.slice(0, 3);
  const recommendations = [...catalog].reverse().slice(0, 2);
  const popular = catalog.slice(0, 3);
  const updates = catalog.slice(0, 3);
  const seedingCount = allFiles.filter((file) => file.role === "seeding").length;
  const genres: Record<string, { ru: string; en: string }> = {
    peak: { ru: "Кооперативное приключение", en: "Co-op adventure" },
    "cult of the lamb": { ru: "Рогалик · строительство", en: "Roguelike · building" },
    "hollow knight": { ru: "Приключение · метроидвания", en: "Adventure · metroidvania" },
    "star birds": { ru: "Космическая стратегия", en: "Space strategy" },
  };
  const genreFor = (file: FileInfo) => genres[file.name.toLowerCase()]?.[language] ?? t("Игра из каталога Growl", "From the Growl catalogue");

  return (
    <section className="library-view" aria-labelledby="library-title">
      <div className="page-heading">
        <div>
          <h1 id="library-title">{t("Библиотека", "Library")}</h1>
          <p>{t("Играйте, открывайте новое и следите за активностью сети", "Play, discover something new, and follow network activity")}</p>
        </div>
        <span className="quiet-stat">{formatGameCount(allFiles.length, locale)}</span>
      </div>

      <section className="library-section" aria-labelledby="recent-games-title">
        <div className="library-section-heading">
          <div>
            <h2 id="recent-games-title">{allFiles.length > 0 ? t("Недавно запущенные", "Recently played") : t("Начните с этих игр", "Start with these games")}</h2>
            <p>{allFiles.length > 0 ? t("Возвращайтесь к любимым мирам", "Jump back into your favourite worlds") : t("Проверенные игры для первой загрузки", "Verified games for your first download")}</p>
          </div>
          <Play size={18} aria-hidden="true" />
        </div>
        <div className="library-recent-grid">
          {recent.map((file) => {
            const artwork = file.cover ?? HOME_ARTWORK[file.name.toLowerCase()];
            const progress = progressOf(file);
            return (
              <article className="library-recent-card" key={file.rootHash}>
                {artwork ? <img src={artwork} alt="" /> : <span className="library-art-fallback"><Gamepad2 size={32} /></span>}
                <span className="library-recent-shade" aria-hidden="true" />
                <span className="library-recent-badge">
                  {file.role === "downloading" ? <Download size={12} /> : <ShieldCheck size={12} />}
                  {file.role === "downloading" ? t(`${progress}% загружено`, `${progress}% downloaded`) : file.running ? t("Запущено", "Running") : file.entryPath && file.installed ? t("Готово к запуску", "Ready to play") : allFiles.length > 0 ? t("На раздаче", "Seeding") : t("В каталоге", "In the catalogue")}
                </span>
                <div className="library-recent-copy">
                  <small>{genreFor(file)}</small>
                  <h3>{file.name}</h3>
                  <span>{formatSize(file.size)} · Growl P2P</span>
                </div>
                {file.role === "downloading" && allFiles.length > 0 && (
                  <button type="button" className="library-recent-resume" onClick={() => onDownload(file.rootHash)} aria-label={t(`Продолжить загрузку ${file.name}`, `Resume downloading ${file.name}`)}>
                    <Play size={17} fill="currentColor" />
                  </button>
                )}
                {file.role !== "downloading" && file.entryPath && file.installed && (
                  <button
                    type="button"
                    className={file.running ? "library-recent-resume running" : "library-recent-resume"}
                    onClick={() => onPlay?.(file.rootHash)}
                    disabled={launching === file.rootHash}
                    aria-label={file.running ? t(`Остановить ${file.name}`, `Stop ${file.name}`) : t(`Играть в ${file.name}`, `Play ${file.name}`)}
                  >
                    {file.running ? <Square size={15} fill="currentColor" /> : <Play size={17} fill="currentColor" />}
                  </button>
                )}
              </article>
            );
          })}
        </div>
      </section>

      <div className="library-discovery-grid">
        <section className="library-section" aria-labelledby="recommendations-title">
          <div className="library-section-heading">
            <div><h2 id="recommendations-title">{t("Рекомендации", "Recommended for you")}</h2><p>{t("Подобрано из каталога сети", "Picked from the network catalogue")}</p></div>
            <Heart size={18} aria-hidden="true" />
          </div>
          <div className="library-recommendation-list">
            {recommendations.map((file) => {
              const artwork = file.cover ?? HOME_ARTWORK[file.name.toLowerCase()];
              return (
                <button type="button" className="library-recommendation-card" key={file.rootHash} onClick={onOpenStore}>
                  {artwork ? <img src={artwork} alt="" /> : <span className="library-art-fallback"><Gamepad2 size={25} /></span>}
                  <span className="library-recommendation-copy">
                    <small>{t("Вам может понравиться", "You may also like")}</small>
                    <strong>{file.name}</strong>
                    <span>{genreFor(file)}</span>
                  </span>
                  <ChevronRight size={17} aria-hidden="true" />
                </button>
              );
            })}
          </div>
        </section>

        <section className="library-section" aria-labelledby="popular-title">
          <div className="library-section-heading">
            <div><h2 id="popular-title">{t("Популярные игры", "Popular games")}</h2><p>{t("Чаще всего открывают в Growl", "Most opened on Growl")}</p></div>
            <Trophy size={18} aria-hidden="true" />
          </div>
          <div className="library-popular-list">
            {popular.map((file, index) => {
              const artwork = file.cover ?? HOME_ARTWORK[file.name.toLowerCase()];
              return (
                <button type="button" className="library-popular-row" key={file.rootHash} onClick={onOpenStore}>
                  <span className="library-popular-rank">{index + 1}</span>
                  {artwork ? <img src={artwork} alt="" /> : <span className="library-art-fallback"><Gamepad2 size={20} /></span>}
                  <span><strong>{file.name}</strong><small>{genreFor(file)}</small></span>
                  <ChevronRight size={15} aria-hidden="true" />
                </button>
              );
            })}
          </div>
        </section>
      </div>

      <div className="library-pulse-grid">
        <section className="library-section" aria-labelledby="updates-title">
          <div className="library-section-heading">
            <div><h2 id="updates-title">{t("Последние обновления", "Latest updates")}</h2><p>{t("Состояние ваших игр и загрузок", "Your games and downloads at a glance")}</p></div>
            <FileUp size={18} aria-hidden="true" />
          </div>
          <div className="library-update-list">
            {updates.map((file) => {
              const progress = progressOf(file);
              const downloading = file.role === "downloading";
              return (
                <article className="library-update-row" key={file.rootHash}>
                  <span className={downloading ? "library-update-icon downloading" : "library-update-icon"}>{downloading ? <Download size={16} /> : <Check size={16} />}</span>
                  <div>
                    <strong>{file.name}</strong>
                    <span>{downloading ? t(`Обновление загружено на ${progress}%`, `Update ${progress}% downloaded`) : allFiles.length > 0 ? t("Все файлы проверены", "All files verified") : t("Доступна проверенная версия", "Verified version available")}</span>
                    {downloading && <span className="library-update-track" aria-hidden="true"><i style={{ transform: `scaleX(${progress / 100})` }} /></span>}
                  </div>
                  <small>{downloading ? `${progress}%` : t("Готово", "Ready")}</small>
                </article>
              );
            })}
          </div>
        </section>

        <section className="library-section library-community" aria-labelledby="community-title">
          <div className="library-section-heading">
            <div><h2 id="community-title">{t("Активность сообщества", "Community activity")}</h2><p>{t("Сеть Growl прямо сейчас", "The Growl network right now")}</p></div>
            <Users size={18} aria-hidden="true" />
          </div>
          <div className="library-community-stats">
            <div><strong>{peers.length}</strong><span>{t("пиров в сети", "peers online")}</span></div>
            <div><strong>{seedingCount}</strong><span>{t("ваших раздач", "your seeds")}</span></div>
          </div>
          <div className="library-peer-list">
            {peers.length > 0 ? peers.slice(0, 3).map((peer) => (
              <div className="library-peer-row" key={peer}>
                <span className="library-peer-avatar"><Network size={15} /></span>
                <span><strong>{shortPeer(peer, 10, 6)}</strong><small>{t("Узел доступен для обмена", "Peer available for exchange")}</small></span>
                <i aria-label={t("В сети", "Online")} />
              </div>
            )) : <p className="library-peer-empty">{t("Активные узлы появятся после подключения к сети.", "Active peers will appear after you connect to the network.")}</p>}
          </div>
        </section>
      </div>

      <section className="library-section library-collection" aria-labelledby="collection-title">
        <div className="library-section-heading">
          <div><h2 id="collection-title">{t("Мои игры", "My games")}</h2><p>{t("Файлы, раздачи и прогресс загрузки", "Files, seeds, and download progress")}</p></div>
          <BookOpen size={18} aria-hidden="true" />
        </div>
        <DownloadForm value={downloadHash} onChange={onDownloadHash} onDownload={onDownload} />
        <div className="filter-tabs" aria-label={t("Фильтр игр", "Game filter")}>
          {([
            ["all", t("Все", "All")],
            ["seeding", t("Установлено", "Installed")],
            ["downloading", t("Загрузки", "Downloads")],
          ] as [FileFilter, string][]).map(([id, label]) => (
            <button type="button" key={id} className={filter === id ? "active" : ""} onClick={() => onFilter(id)}>
              {label}
            </button>
          ))}
        </div>
        <section className="file-list" aria-label={t("Игры", "Games")}>
          {files.length === 0 ? (
            <EmptyState title={t("Здесь пока пусто", "Nothing here yet")} copy={t("Добавьте игру или измените параметры поиска. Рекомендации выше помогут начать.", "Add a game or change your search settings. The recommendations above will help you get started.")} />
          ) : (
            files.map((file) => <FileRow key={file.rootHash} file={file} onDownload={onDownload} onCopy={onCopy} onPlay={onPlay} launching={launching === file.rootHash} />)
          )}
        </section>
      </section>
    </section>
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
  const t = useTranslation();
  const active = files.filter((file) => file.role === "downloading");
  const average = active.length
    ? Math.round(active.reduce((sum, file) => sum + progressOf(file), 0) / active.length)
    : 0;
  return (
    <>
      <div className="page-heading">
        <div>
          <h1>{t("Загрузки", "Downloads")}</h1>
          <p>{t("Прогресс загрузки игр и проверка частей", "Game download progress and chunk verification")}</p>
        </div>
        <span className="quiet-stat">{t(`${active.length} активных`, `${active.length} active`)}</span>
      </div>
      <div className="transfer-summary">
        <div>
          <span>{t("Общий прогресс", "Overall progress")}</span>
          <strong>{average}%</strong>
        </div>
        <div className="summary-track" aria-hidden="true">
          <span style={{ transform: `scaleX(${average / 100})` }} />
        </div>
        <p>{t("Каждая часть проверяется по SHA-256 до подписания квитанции.", "Every chunk is SHA-256 verified before its receipt is signed.")}</p>
      </div>
      <DownloadForm value={downloadHash} onChange={onDownloadHash} onDownload={onDownload} />
      <section className="file-list" aria-label={t("Активные передачи", "Active transfers")}>
        {active.length === 0 ? (
          <EmptyState title={t("Нет активных передач", "No active transfers")} copy={t("Вставьте root hash выше, чтобы начать скачивание.", "Paste a root hash above to start downloading.")} />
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
  const { locale } = useLanguage();
  const t = useTranslation();
  return (
    <>
      <div className="page-heading">
        <div>
          <h1>{t("Профиль сидера", "Seeder profile")}</h1>
          <p>{t("Награды и подтверждённый вклад в сеть", "Rewards and your verified contribution to the network")}</p>
        </div>
        <div className="profile-badges">
          {profile?.isNewcomer && <span className="rank-chip newcomer-chip"><ShieldCheck size={16} /> {t("Новичок · есть exploration-слоты", "Newcomer · exploration slots available")}</span>}
          {profile?.rank && <span className="rank-chip"><Medal size={16} /> {t(`Место ${profile.rank}`, `Rank ${profile.rank}`)}</span>}
        </div>
      </div>
      {profile && (
        <>
          <section className="profile-hero">
            <div className="profile-identity">
              <span className="profile-avatar"><CircleUserRound size={28} /></span>
              <div>
                <strong>{t("Текущий узел", "Current node")}</strong>
                <span title={profile.peer}>{shortPeer(profile.peer, 14, 10)}</span>
              </div>
            </div>
            <div className="profile-bonus">
              <span>{t("Бонусный баланс", "Bonus balance")}</span>
              <strong>{profile.bonusBalance.toLocaleString(locale)}</strong>
              <small>{t(`+${profile.todayBonus} сегодня`, `+${profile.todayBonus} today`)}</small>
            </div>
            <div className="profile-metrics">
              <div><span>{t("Рейтинг сидера", "Seeder rating")}</span><strong>{profile.rating}<small> / 1000</small></strong><small>{t(`Надёжность ${profile.successRate}% · доступность ${profile.availability}%`, `Reliability ${profile.successRate}% · availability ${profile.availability}%`)}</small></div>
              <div><span>{t("Подтверждено", "Verified")}</span><strong>{formatSize(profile.confirmedBytes)}</strong><small>{t(`${formatSize(profile.todayBytes)} сегодня`, `${formatSize(profile.todayBytes)} today`)}</small></div>
            </div>
          </section>
          <section className="reputation-details" aria-label={t("Компоненты рейтинга", "Rating components")}>
            <div><span>{t("Успешные передачи", "Successful transfers")}</span><strong>{profile.successRate}%</strong><small>{t(`${profile.failedTransfers} ошибок · ${profile.interruptedTransfers} прервано`, `${profile.failedTransfers} failed · ${profile.interruptedTransfers} interrupted`)}</small></div>
            <div><span>{t("Средняя скорость", "Average speed")}</span><strong>{formatSize(profile.speedBps)}/s</strong><small>{t("По подтверждённым частям", "Across verified chunks")}</small></div>
            <div><span>{t("Завершённые раздачи", "Completed seeds")}</span><strong>{profile.completedSeeds}</strong><small>{t("Без учёта повторов", "Excluding repeats")}</small></div>
            <div><span>{t("Полезность для сети", "Network utility")}</span><strong>{profile.uniqueDownloaders}</strong><small>{t("Уникальных получателей", "Unique downloaders")}</small></div>
          </section>
        </>
      )}
      <section className="wallet-section web3-profile-section">
        <div className="section-heading">
          <div><h2>{t("Единая Web3-идентичность", "Unified Web3 identity")}</h2><p>{t(`Один профиль · адресов: ${walletProfile.wallets.length} · ${demo ? "локальные демо-данные без подписей" : "отдельная подпись для каждого"}`, `One profile · ${walletProfile.wallets.length} addresses · ${demo ? "local demo data without signatures" : "a separate signature for each"}`)}</p></div>
          <button type="button" className="text-button" onClick={onLogout}>{t("Выйти", "Log out")}</button>
        </div>
        <div className="profile-identity-meta">
          <span>{t("Профиль", "Profile")} <b title={walletProfile.id}>{shortPeer(walletProfile.id, 8, 6)}</b></span>
          <button type="button" className="text-button" onClick={onOpenPayments}>{t("Покупки и лицензии", "Purchases and licenses")} <ChevronRight size={14} /></button>
        </div>
        <ul className="linked-wallet-list">
          {walletProfile.wallets.map((wallet) => (
            <li key={`${wallet.network}:${wallet.address}`}>
              <span className="linked-wallet-icon"><Wallet size={17} /></span>
              <div><strong>{wallet.network === "evm" ? t("EVM · доступен для Base", "EVM · available for Base") : "TON"}</strong><span title={wallet.address}>{shortPeer(wallet.address, 14, 10)}</span></div>
              <small>{wallet.network === "evm" ? t(`Подпись · chain ${wallet.chainId}`, `Signed · chain ${wallet.chainId}`) : wallet.chainId === -239 ? "Mainnet" : "Testnet"}</small>
              <Check size={16} aria-label={demo ? t("Демо-адрес", "Demo address") : t("Владение подтверждено", "Ownership verified")} />
            </li>
          ))}
        </ul>
        <div className="linked-wallet-actions">
          <button type="button" className="secondary-button" disabled={linking !== null} onClick={() => onLinkWallet("evm")}><Plus size={15} /> {linking === "evm" ? t("Ожидаем подпись…", "Awaiting signature…") : t("Добавить EVM", "Add EVM")}</button>
          <button type="button" className="secondary-button" disabled={linking !== null} onClick={() => onLinkWallet("ton")}><Plus size={15} /> {linking === "ton" ? t("Ожидаем подпись…", "Awaiting signature…") : t("Добавить TON", "Add TON")}</button>
        </div>
        <p className="wallet-security-note"><ShieldCheck size={15} /> {t("Авторизация не равна оплате: сеть и адрес плательщика выбираются отдельно при создании счёта.", "Authentication is not payment: the network and payer address are selected separately when creating an invoice.")}</p>
      </section>
      <WalletBalances profile={walletProfile} demo={demo} />
      <section className="reward-rules">
        <div><Coins size={20} /><strong>{t("1 бонус", "1 bonus")}</strong><span>{t("за 1 МиБ полезной передачи", "per 1 MiB of useful transfer")}</span></div>
        <div><Medal size={20} /><strong>{t("1 очко", "1 point")}</strong><span>{t("за 16 МиБ подтверждённых данных", "per 16 MiB of verified data")}</span></div>
        <div><ShieldCheck size={20} /><strong>{t("Без накруток", "No manipulation")}</strong><span>{t("суточные лимиты и Ed25519-квитанции", "daily limits and Ed25519 receipts")}</span></div>
      </section>
      <section className="wallet-section">
        <div className="section-heading">
          <div><h2>{t("Тестовый баланс", "Test balance")}</h2><p>{t("Отдельный баланс экономики этапа 2", "Separate phase 2 economy balance")}</p></div>
          <button type="button" className="secondary-button" onClick={onFaucet}><Plus size={16} /> 1000</button>
        </div>
        {balances.length === 0 ? (
          <EmptyState title={t("Баланс пуст", "Balance is empty")} copy={t("Используйте faucet для получения тестовых единиц.", "Use the faucet to receive test units.")} />
        ) : (
          <ul className="balance-list">
            {balances.map(([account, balance]) => (
              <li key={account}><Wallet size={17} /><span title={account}>{shortPeer(account, 12, 8)}</span><strong>{balance.toLocaleString(locale)}</strong></li>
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
  const t = useTranslation();
  return (
    <>
      <div className="page-heading">
        <div>
          <h1>{t("Рейтинг сидеров", "Seeder leaderboard")}</h1>
          <p>{t("Надёжность, активность и подтверждённая польза для сети", "Reliability, activity, and verified network utility")}</p>
        </div>
        <span className="quiet-stat">{t(`${leaderboard.length} участников`, `${leaderboard.length} participants`)}</span>
      </div>
      <div className="rating-head" aria-hidden="true"><span>{t("Место и сидер", "Rank and seeder")}</span><span>{t("Надёжность", "Reliability")}</span><span>{t("Доступность", "Availability")}</span><span>{t("Рейтинг", "Rating")}</span></div>
      <section className="rating-list" aria-label={t("Локальный рейтинг", "Local leaderboard")}>
        {leaderboard.length === 0 ? (
          <EmptyState title={t("Рейтинг пока пуст", "The leaderboard is empty")} copy={t("Первые проверенные передачи добавят участников.", "The first verified transfers will add participants.")} />
        ) : (
          leaderboard.map((row) => (
            <article key={row.peer} className={row.peer === profile?.peer ? "rating-row current" : "rating-row"}>
              <div className="rating-peer"><span className="rank-number">{row.rank}</span><span className="mini-avatar"><CircleUserRound size={19} /></span><div><strong>{shortPeer(row.peer)}</strong><small>{row.peer === profile?.peer ? t("Ваш узел", "Your node") : row.isNewcomer ? t("Новичок · exploration", "Newcomer · exploration") : t(`${row.completedSeeds} завершённых раздач`, `${row.completedSeeds} completed seeds`)}</small></div></div>
              <span className="rating-metric"><strong>{row.successRate}%</strong><small>{formatSize(row.confirmedBytes)}</small></span>
              <span className="rating-metric"><strong>{row.availability}%</strong><small>{formatSize(row.speedBps)}/s</small></span>
              <div className="reputation-cell"><strong>{row.rating}</strong><small>{t("из 1000", "of 1000")}</small><span><i style={{ transform: `scaleX(${row.rating / 1000})` }} /></span></div>
            </article>
          ))
        )}
      </section>
      <p className="rating-note"><ShieldCheck size={15} /> {t("Надёжные узлы получают приоритет. Каждый четвёртый слот резервируется для новичков с ротацией кандидатов.", "Reliable nodes get priority. Every fourth slot is reserved for newcomers with candidate rotation.")}</p>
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
  const { locale } = useLanguage();
  const t = useTranslation();
  const current = files.find((file) => file.role === "downloading");
  return (
    <aside className="right-rail">
      <section className="rail-section network-panel">
        <div className="rail-heading"><div><Network size={19} /><h2>{t("Сеть", "Network")}</h2></div><span className="online-dot" /></div>
        <p>{t(`${peers.length} узлов доступно`, `${peers.length} peers available`)}</p>
        <ul className="peer-list">
          {peers.slice(0, 4).map((peer) => (
            <li key={peer}><span className="peer-dot" /><span title={peer}>{shortPeer(peer, 10, 5)}</span><Check size={14} /></li>
          ))}
        </ul>
        {peers.length === 0 && <p className="rail-empty">{t("Ожидаем обнаружение узлов…", "Waiting for peers to be discovered…")}</p>}
        <div className="network-foot"><Users size={15} /><span>mDNS + Kademlia DHT</span></div>
      </section>
      <section className="rail-section current-transfer">
        <div className="rail-heading"><div><Download size={18} /><h2>{t("Текущая передача", "Current transfer")}</h2></div></div>
        {current ? (
          <>
            <strong>{current.name}</strong>
            <div className="rail-transfer-line"><span>{progressOf(current)}%</span><span>{formatSize(current.size)}</span></div>
            <div className="file-progress"><span style={{ transform: `scaleX(${progressOf(current) / 100})` }} /></div>
            <small>{t(`${current.chunksHave} из ${current.chunksTotal} частей`, `${current.chunksHave} of ${current.chunksTotal} chunks`)}</small>
          </>
        ) : (
          <p className="rail-empty">{t("Все скачивания завершены.", "All downloads are complete.")}</p>
        )}
      </section>
      <section className="rail-section rail-bonus">
        <div className="rail-heading"><div><Coins size={19} /><h2>{t("Бонусы", "Bonuses")}</h2></div></div>
        <strong className="rail-bonus-value">{profile?.bonusBalance.toLocaleString(locale) ?? 0}</strong>
        <span>{t("бонусов на балансе", "bonuses on balance")}</span>
        <button type="button" onClick={onProfile}>{t("Открыть профиль", "Open profile")} <ChevronRight size={16} /></button>
      </section>
      <div className="rail-proof"><ShieldCheck size={17} /><span>{t("Награды начисляются только за проверенные данные", "Rewards are granted only for verified data")}</span></div>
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
  const t = useTranslation();
  const backendRef = useRef<Backend | null>(null);
  const [files, setFiles] = useState<FileInfo[]>([]);
  const [peerList, setPeerList] = useState<string[]>([]);
  const [balances, setBalances] = useState<[string, number][]>([]);
  const [profile, setProfile] = useState<SeederProfile | null>(null);
  const [leaderboard, setLeaderboard] = useState<LeaderboardEntry[]>([]);
  const [downloadHash, setDownloadHash] = useState("");
  const [notice, setNotice] = useState<string | null>(null);
  const [publishOpen, setPublishOpen] = useState(false);
  const [verificationHash, setVerificationHash] = useState<string | null>(null);
  const [verifierSettingsOpen, setVerifierSettingsOpen] = useState(false);
  const [verifierSettings, setVerifierSettings] = useState<VerifierSettingsSnapshot | null>(null);
  const [antiSpamHash, setAntiSpamHash] = useState<string | null>(null);
  const [antiSpamEvents, setAntiSpamEvents] = useState<AntiSpamEvent[]>([]);
  const [antiSpamHistory, setAntiSpamHistory] = useState<CatalogEntry[]>([]);
  const [antiSpamConfig, setAntiSpamConfig] = useState<AntiSpamConfig | null>(null);
  const [verificationReports, setVerificationReports] = useState<VerificationReport[]>([]);
  const [verificationLoading, setVerificationLoading] = useState(false);
  const [verificationBusy, setVerificationBusy] = useState(false);
  const [paymentProductHash, setPaymentProductHash] = useState<string | null>(null);
  const [activeView, setActiveView] = useState<View>("home");
  const [filter, setFilter] = useState<FileFilter>("all");
  const [search, setSearch] = useState("");
  const [linking, setLinking] = useState<WalletNetwork | null>(null);
  const [launching, setLaunching] = useState<string | null>(null);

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
      setNotice(t(`Не удалось обновить данные: ${String(error)}`, `Could not refresh data: ${String(error)}`));
    }
  }, [t]);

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
          ? t(` · подтверждений ${event.web3Confirmations}, ошибок ${event.web3ConfirmationFailures}`, ` · ${event.web3Confirmations} confirmations, ${event.web3ConfirmationFailures} failures`)
          : "";
        const installation = event.installError
          ? t(` · ошибка установки: ${event.installError}`, ` · installation error: ${event.installError}`)
          : event.installed
            ? t(" · игра установлена", " · game installed")
            : "";
        const origin = event.signatureStatus === "verified"
          ? t(` · издатель: ${event.publisherName ?? "подпись проверена"}`, ` · publisher: ${event.publisherName ?? "signature verified"}`)
          : t(" · наследная публикация без подписи", " · legacy unsigned publication");
        setNotice(t(`Скачано: ${event.path.split("/").pop()} · по сети ${formatSize(event.bytesFetched)}${origin}${settlement}${installation}`, `Downloaded: ${event.path.split("/").pop()} · ${formatSize(event.bytesFetched)} over the network${origin}${settlement}${installation}`));
        void refresh();
      });
      backend.onDownloadError((error) => {
        setNotice(t(`Скачивание отклонено: ${error}`, `Download rejected: ${error}`));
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

  const recommendedFiles = useMemo(
    () => files.filter((file) => !file.catalogStatus || file.catalogStatus === "PUBLISHED"),
    [files],
  );

  const filteredFiles = useMemo(() => {
    const query = search.trim().toLowerCase();
    return files.filter((file) => {
      const matchesFilter = filter === "all" || file.role === filter;
      const matchesSearch = !query || file.name.toLowerCase().includes(query) || file.rootHash.toLowerCase().includes(query);
      return matchesFilter && matchesSearch;
    });
  }, [files, filter, search]);

  const publish = async (input: PublishGameInput) => {
    const backend = backendRef.current;
    if (!backend) throw new Error(t("Приложение ещё загружается.", "The app is still loading."));
    const info = await backend.publishGame(input);
    setNotice(t(`Опубликовано: ${info.name} · ${verificationStatusLabel(info.verification?.overall, t)}`, `Published: ${info.name} · ${verificationStatusLabel(info.verification?.overall, t)}`));
    setActiveView("store");
    await refresh();
  };

  const openVerification = async (rootHash: string) => {
    const backend = backendRef.current;
    if (!backend) return;
    setVerificationHash(rootHash);
    setVerificationReports([]);
    setVerificationLoading(true);
    try {
      const reports = await backend.getVerificationReports(rootHash);
      setVerificationReports(reports);
    } catch (error) {
      setNotice(t(`Не удалось загрузить отчёты: ${String(error)}`, `Could not load verification reports: ${String(error)}`));
      setVerificationReports([]);
    } finally {
      setVerificationLoading(false);
    }
  };

  const rescan = async () => {
    const backend = backendRef.current;
    if (!backend || !verificationHash || verificationBusy) return;
    const rootHash = verificationHash;
    setVerificationBusy(true);
    try {
      const pending = backend.rescanGame(rootHash, authToken);
      void refresh();
      await pending;
      const reports = await backend.getVerificationReports(rootHash);
      setVerificationReports(reports);
      setNotice(t("Проверка завершена. Отчёты подписаны локальным узлом.", "Verification completed. Reports were signed by the local node."));
      await refresh();
    } catch (error) {
      setNotice(t(`Ошибка повторной проверки: ${String(error)}`, `Rescan failed: ${String(error)}`));
    } finally {
      setVerificationBusy(false);
    }
  };

  const quarantine = async () => {
    const backend = backendRef.current;
    if (!backend || !verificationHash || verificationBusy) return;
    const file = files.find((item) => item.rootHash === verificationHash);
    if (!file || !window.confirm(t(`Поместить «${file.name}» в карантин? Запуск и установка будут заблокированы.`, `Quarantine ${file.name}? Installation and launch will be blocked.`))) return;
    setVerificationBusy(true);
    try {
      await backend.quarantineGame(verificationHash, authToken);
      setNotice(t(`Игра помещена в карантин: ${file.name}`, `Game quarantined: ${file.name}`));
      await refresh();
    } catch (error) {
      setNotice(t(`Не удалось выполнить карантин: ${String(error)}`, `Could not quarantine the game: ${String(error)}`));
    } finally {
      setVerificationBusy(false);
    }
  };

  const openAntiSpam = async (rootHash: string) => {
    const backend = backendRef.current;
    if (!backend) return;
    try {
      const file = files.find((item) => item.rootHash === rootHash);
      const [events, history, config] = await Promise.all([
        file?.publisherId ? backend.getAntiSpamEvents(file.publisherId) : Promise.resolve([]),
        backend.getCatalogHistory(rootHash),
        backend.getAntiSpamConfig(),
      ]);
      setAntiSpamEvents(events);
      setAntiSpamHistory(history);
      setAntiSpamConfig(config);
      setAntiSpamHash(rootHash);
    } catch (error) {
      setNotice(t(`Не удалось открыть Anti-Spam: ${String(error)}`, `Could not open Anti-Spam: ${String(error)}`));
    }
  };

  const refreshAntiSpam = async () => {
    const backend = backendRef.current;
    if (!backend || !antiSpamHash) return;
    const file = files.find((item) => item.rootHash === antiSpamHash);
    const [events, history, config] = await Promise.all([
      file?.publisherId ? backend.getAntiSpamEvents(file.publisherId) : Promise.resolve([]),
      backend.getCatalogHistory(antiSpamHash),
      backend.getAntiSpamConfig(),
    ]);
    setAntiSpamEvents(events);
    setAntiSpamHistory(history);
    setAntiSpamConfig(config);
    await refresh();
  };

  const openVerifierSettings = async () => {
    const backend = backendRef.current;
    if (!backend) return;
    try {
      setVerifierSettings(await backend.getVerifierSettings());
      setVerifierSettingsOpen(true);
    } catch (error) {
      setNotice(t(`Не удалось открыть настройки проверки: ${String(error)}`, `Could not open verification settings: ${String(error)}`));
    }
  };

  const refreshVerifierSettings = async () => {
    const backend = backendRef.current;
    if (!backend) return;
    setVerifierSettings(await backend.getVerifierSettings());
    await refresh();
  };

  const changeVerifierTrust = async (verifierId: string, trust: boolean) => {
    const backend = backendRef.current;
    if (!backend) return;
    try {
      await backend.setVerifierTrust(authToken, verifierId, trust, null);
      if (verificationHash) {
        setVerificationReports(await backend.getVerificationReports(verificationHash));
      }
      await refresh();
    } catch (error) {
      setNotice(t(`Не удалось изменить доверие: ${String(error)}`, `Could not change verifier trust: ${String(error)}`));
    }
  };

  const markReportFeedback = async (reportId: string, correct: boolean) => {
    const backend = backendRef.current;
    if (!backend) return;
    try {
      await backend.markVerificationFeedback(authToken, reportId, correct);
      setNotice(t("Оценка отчёта сохранена локально.", "Report feedback saved locally."));
    } catch (error) {
      setNotice(t(`Не удалось сохранить оценку: ${String(error)}`, `Could not save report feedback: ${String(error)}`));
    }
  };

  const toggleGame = async (rootHash: string) => {
    const backend = backendRef.current;
    if (!backend || !authToken || launching) return;
    const file = files.find((item) => item.rootHash === rootHash);
    if (!file) return;
    setLaunching(rootHash);
    try {
      if (file.running) {
        await backend.stopGame(rootHash, authToken);
        setNotice(t(`Остановлено: ${file.name}`, `Stopped: ${file.name}`));
      } else {
        await backend.launchGame(rootHash, authToken);
        setNotice(t(`Запущено: ${file.name}`, `Launched: ${file.name}`));
      }
      await refresh();
    } catch (error) {
      setNotice(t(`Не удалось изменить состояние игры: ${String(error)}`, `Could not change game state: ${String(error)}`));
    } finally {
      setLaunching(null);
    }
  };

  const startDownload = async (rootHash: string) => {
    const backend = backendRef.current;
    if (!backend) return;
    if (rootHash.length < 16) {
      setNotice(t("Введите root hash длиной не менее 16 символов.", "Enter a root hash at least 16 characters long."));
      return;
    }
    try {
      await backend.download(rootHash);
      setNotice(t(`Передача началась: ${rootHash.slice(0, 12)}…`, `Transfer started: ${rootHash.slice(0, 12)}…`));
      setDownloadHash("");
      setActiveView("transfers");
      await refresh();
    } catch (error) {
      setNotice(t(`Ошибка скачивания: ${String(error)}`, `Download error: ${String(error)}`));
    }
  };

  const startPurchasedDownload = async (rootHash: string, purchaseId: string) => {
    const backend = backendRef.current;
    if (!backend || !authToken) {
      setNotice(t("Войдите с подтверждённым кошельком перед скачиванием покупки.", "Sign in with a verified wallet before downloading a purchase."));
      return;
    }
    try {
      await backend.downloadPurchased(rootHash, authToken, purchaseId);
      setNotice(t("Передача началась. Подтверждения сидеров будут автоматически добавлены в очередь выплат.", "Transfer started. Seeder confirmations will be added to the payout queue automatically."));
      setActiveView("transfers");
      await refresh();
    } catch (error) {
      setNotice(t(`Ошибка скачивания покупки: ${String(error)}`, `Purchase download error: ${String(error)}`));
    }
  };

  const copyHash = async (rootHash: string) => {
    try {
      await navigator.clipboard.writeText(rootHash);
      setNotice(t("Root hash скопирован в буфер обмена.", "Root hash copied to clipboard."));
    } catch {
      setNotice(`Root hash: ${rootHash}`);
    }
  };

  const mintFaucet = async () => {
    const backend = backendRef.current;
    if (!backend) return;
    try {
      const balance = await backend.faucet();
      setNotice(t(`Получено 1000 тестовых единиц. Баланс: ${balance}`, `Received 1,000 test units. Balance: ${balance}`));
      await refresh();
    } catch (error) {
      setNotice(t(`Ошибка faucet: ${String(error)}`, `Faucet error: ${String(error)}`));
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
        setNotice(t("Демо-адрес добавлен локально. Подпись и блокчейн-проверка не выполнялись.", "Demo address added locally. No signature or blockchain verification was performed."));
        return;
      }
      const { connectEvm, connectTon } = await import("./walletAuth");
      const outcome = network === "evm"
        ? await connectEvm(authToken)
        : await connectTon(authToken);
      onWalletProfile(outcome.profile);
      setNotice(t("Кошелёк подтверждён подписью и привязан к профилю.", "Wallet verified by signature and linked to your profile."));
    } catch (error) {
      setNotice(t(`Не удалось привязать кошелёк: ${String(error)}`, `Could not link wallet: ${String(error)}`));
    } finally {
      setLinking(null);
    }
  };

  const changeSearch = (value: string) => {
    setSearch(value);
    if (value) setActiveView("store");
  };

  return (
    <div className="app-shell" data-view={activeView}>
      <div className="app-backdrop" aria-hidden="true" />
      <Sidebar activeView={activeView} onChange={setActiveView} profile={profile} walletProfile={walletProfile} />
      <div className="workspace">
        {activeView !== "home" && (
          <header className="topbar">
            <label className="search-box">
              <Search size={18} aria-hidden="true" />
              <span className="sr-only">{t("Поиск игр", "Search games")}</span>
              <input value={search} onChange={(event) => changeSearch(event.target.value)} placeholder={t("Поиск игр…", "Search games…")} />
              {search && <button type="button" onClick={() => setSearch("")} aria-label={t("Очистить поиск", "Clear search")}><X size={16} /></button>}
            </label>
            <div className="topbar-actions">
              <span className="network-status"><i />{t(`${peerList.length} пиров`, `${peerList.length} peers`)}</span>
              <button type="button" className="profile-shortcut" onClick={() => setActiveView("profile")} aria-label={t("Открыть профиль", "Open profile")}>
                <CircleUserRound size={20} />
                <span>{shortPeer(walletProfile.wallets[0]?.address ?? profile?.peer ?? t("Кошелёк", "Wallet"), 6, 4)}</span>
              </button>
              <LanguageToggle />
              <button type="button" className="primary-button" onClick={() => {
                if (!isTauri) {
                  setNotice(t("Публикация игры доступна в десктоп-приложении.", "Game publication is available in the desktop app."));
                  return;
                }
                setPublishOpen(true);
              }}><FileUp size={17} /><span>{t("Добавить игру", "Add game")}</span></button>
            </div>
          </header>
        )}
        <div className={activeView === "home" ? "workspace-body home-mode" : "workspace-body"}>
          <main className="content">
            {notice && (
              <div className="notice" role="status">
                <span>{notice}</span>
                <button type="button" onClick={() => setNotice(null)} aria-label={t("Закрыть уведомление", "Close notification")}><X size={16} /></button>
              </div>
            )}
            {activeView === "home" && <HomeView files={recommendedFiles} peers={peerList} profile={profile} onNavigate={setActiveView} onDownload={startDownload} />}
            {activeView === "store" && <StoreView files={files} query={search} onDownload={startDownload} onOpenLibrary={() => setActiveView("library")} onPurchase={(rootHash) => {
              setPaymentProductHash(rootHash);
              setActiveView("payments");
            }} onOpenVerification={(rootHash) => void openVerification(rootHash)} />}
            {activeView === "library" && <LibraryView files={filteredFiles} allFiles={files} peers={peerList} filter={filter} onFilter={setFilter} downloadHash={downloadHash} onDownloadHash={setDownloadHash} onDownload={startDownload} onCopy={copyHash} onOpenStore={() => setActiveView("store")} onPlay={(rootHash) => void toggleGame(rootHash)} launching={launching} />}
            {activeView === "payments" && <Suspense fallback={<div className="empty-state"><Wallet size={26} /><h3>{t("Загружаем платёжный модуль…", "Loading payment module…")}</h3></div>}><PaymentsView authToken={authToken} walletProfile={walletProfile} files={files} requestedProductHash={paymentProductHash} demo={!isTauri} onNotice={setNotice} onDownload={(rootHash, purchaseId) => void startPurchasedDownload(rootHash, purchaseId)} /></Suspense>}
            {activeView === "transfers" && <TransfersView files={files} downloadHash={downloadHash} onDownloadHash={setDownloadHash} onDownload={startDownload} onCopy={copyHash} />}
            {activeView === "profile" && <ProfileView profile={profile} walletProfile={walletProfile} balances={balances} linking={linking} demo={!isTauri} onFaucet={mintFaucet} onLinkWallet={(network) => void linkWallet(network)} onOpenPayments={() => setActiveView("payments")} onLogout={onLogout} />}
            {activeView === "rating" && <RatingView leaderboard={leaderboard} profile={profile} />}
          </main>
          {activeView !== "home" && <RightRail peers={peerList} files={files} profile={profile} onProfile={() => setActiveView("profile")} />}
        </div>
      </div>
      <Navigation activeView={activeView} onChange={setActiveView} mobile />
      {publishOpen && <PublishGameDialog onClose={() => setPublishOpen(false)} onPublish={publish} />}
      {verificationHash && files.find((file) => file.rootHash === verificationHash) && (
        <GameVerificationDialog
          file={files.find((file) => file.rootHash === verificationHash)!}
          reports={verificationReports}
          loading={verificationLoading}
          busy={verificationBusy}
          onClose={() => setVerificationHash(null)}
          onRescan={() => void rescan()}
          onQuarantine={() => void quarantine()}
          onOpenSettings={() => void openVerifierSettings()}
          onOpenAntiSpam={() => void openAntiSpam(verificationHash)}
          onTrust={(verifierId, trust) => void changeVerifierTrust(verifierId, trust)}
          onFeedback={(reportId, correct) => void markReportFeedback(reportId, correct)}
        />
      )}
      {antiSpamHash && antiSpamConfig && backendRef.current && files.find((file) => file.rootHash === antiSpamHash) && (
        <AntiSpamDialog
          file={files.find((file) => file.rootHash === antiSpamHash)!}
          events={antiSpamEvents}
          history={antiSpamHistory}
          config={antiSpamConfig}
          api={backendRef.current}
          token={authToken}
          onChanged={refreshAntiSpam}
          onClose={() => setAntiSpamHash(null)}
        />
      )}
      {verifierSettingsOpen && verifierSettings && backendRef.current && (
        <VerificationSettingsDialog
          api={backendRef.current}
          token={authToken}
          snapshot={verifierSettings}
          onChanged={refreshVerifierSettings}
          onClose={() => setVerifierSettingsOpen(false)}
        />
      )}
    </div>
  );
}

export { GrowlApp };

const LEGACY_AUTH_TOKEN_KEY = "growl.web3.session";

export default function App() {
  const t = useTranslation();
  const [token, setToken] = useState<string | null>(null);
  const [walletProfile, setWalletProfile] = useState<Web3Profile | null>(null);
  const [restoring, setRestoring] = useState(isTauri);

  useEffect(() => {
    // Remove tokens persisted by older versions. The active session now lives
    // only in this process's Rust and WebView memory.
    localStorage.removeItem(LEGACY_AUTH_TOKEN_KEY);
    if (!isTauri) return;
    let active = true;
    void import("./walletAuth")
      .then(({ restoreAuth }) => restoreAuth())
      .then((outcome) => {
        if (active && outcome) {
          setToken(outcome.token);
          setWalletProfile(outcome.profile);
        }
      })
      .catch(() => undefined)
      .finally(() => {
        if (active) setRestoring(false);
      });
    return () => {
      active = false;
    };
  }, []);

  useEffect(() => {
    if (!isTauri) return;
    let active = true;
    let unsubscribe = () => {};
    void import("./walletAuth")
      .then(({ subscribeTonDisconnect }) => {
        if (!active) return;
        unsubscribe = subscribeTonDisconnect(() => {
          setWalletProfile(null);
          setToken(null);
        });
      })
      .catch(() => undefined);
    return () => {
      active = false;
      unsubscribe();
    };
  }, []);

  const authenticated = (outcome: AuthOutcome) => {
    setToken(outcome.token);
    setWalletProfile(outcome.profile);
  };

  const logout = () => {
    if (token && isTauri) {
      void import("./walletAuth")
        .then(({ logoutAuth }) => logoutAuth(token))
        .catch(() => undefined);
    }
    setWalletProfile(null);
    setToken(null);
  };

  if (restoring) {
    return <main className="auth-page session-loading"><Hexagon size={28} /><span>{t("Проверяем локальную сессию…", "Restoring local session…")}</span></main>;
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
