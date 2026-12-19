export interface FileInfo {
  rootHash: string;
  name: string;
  size: number;
  role: string;
  chunksHave: number;
  chunksTotal: number;
  priceUsdMicros?: number | null;
  cover?: string | null;
  entryPath?: string | null;
  installed?: boolean;
  running?: boolean;
  signatureStatus?: "verified" | "unsigned" | "invalid" | "unknown";
  publisherId?: string | null;
  publisherName?: string | null;
  publisherPublicKey?: string | null;
  releaseId?: string | null;
  verification?: VerificationSummary;
  quarantined?: boolean;
  catalogStatus?: CatalogStatus;
  catalogReason?: string | null;
  originalRootHash?: string | null;
}

export type CatalogStatus = "PENDING" | "PUBLISHED" | "LIMITED_VISIBILITY" | "QUARANTINED" | "REJECTED" | "REMOVED";

export type ScanStatus = "NOT_SCANNED" | "SCANNING" | "VERIFIED" | "WARNING" | "SUSPICIOUS" | "MALICIOUS" | "SCAN_FAILED";
export type CheckType = "STRUCTURAL" | "MALWARE" | "STATIC_ANALYSIS" | "SANDBOX";

export interface CheckSummary {
  status: ScanStatus;
  lastCheckedMs: number | null;
  reportCount: number;
  tools: string[];
}

export interface VerificationSummary {
  overall: ScanStatus;
  structural: CheckSummary;
  malware: CheckSummary;
  staticAnalysis: CheckSummary;
  sandbox: CheckSummary;
  lastCheckedMs: number | null;
  reportCount: number;
  scanning: boolean;
  independentVerifiers: number;
  staleReportCount: number;
  conflicts: VerificationConflict[];
}

export interface VerificationConflict {
  checkType: CheckType;
  message: string;
  verifierIds: string[];
  statuses: ScanStatus[];
}

export interface VerificationFinding {
  code: string;
  severity: "INFO" | "WARNING" | "SUSPICIOUS" | "MALICIOUS";
  message: string;
  path: string | null;
  evidence: string | null;
}

export interface VerifiedFile {
  path: string;
  size: number;
  sha256: string;
  kind: string;
  executable: boolean;
}

export interface VerificationReportPayload {
  schema: string;
  root_hash: string;
  release_id: string | null;
  publisher_id: string | null;
  manifest_hash: string;
  files: VerifiedFile[];
  verifier_id: string;
  verifier_public_key: string;
  verifier_genesis_public_key?: string;
  key_epoch?: number;
  check_type: CheckType;
  tool: { name: string; version: string; database_version?: string | null };
  checked_at_ms: number;
  started_at_ms?: number;
  completed_at_ms?: number;
  status: ScanStatus;
  findings: VerificationFinding[];
  error: string | null;
}

export interface VerificationReport {
  report: VerificationReportPayload;
  report_id: string;
  algorithm: string;
  signature: string;
}

export interface PublisherProfileInfo {
  publisherId: string;
  publicKey: string;
  displayName: string;
  description: string;
  externalLinks: string[];
  createdAtMs: number;
}

export interface PublisherStatus {
  configured: boolean;
  unlocked: boolean;
  profile: PublisherProfileInfo | null;
}

export interface GameSourceFile {
  path: string;
  size: number;
}

export interface PublishGameInput {
  title: string;
  priceUsd: string;
  coverPath: string;
  directoryPath: string | null;
  filePaths: string[];
  entryPath: string;
}

export interface ReleaseCandidate {
  root_hash: string;
  release_id: string;
  publisher_id: string;
  manifest_hash: string;
  name: string;
  size: number;
  content_version: number;
  published_at_ms: number;
}

export type TrustMode = "OWN_ONLY" | "ALL" | "TRUSTED" | "GROUPS";

export interface VerifierProfile {
  schema: string;
  verifier_id: string;
  pseudonym: string | null;
  public_key: string;
  genesis_public_key: string;
  key_epoch: number;
  created_at_ms: number;
  signature: string;
}

export interface VerifierStatus {
  configured: boolean;
  unlocked: boolean;
  revoked: boolean;
  profile: VerifierProfile | null;
}

export interface VerifierNodeConfig {
  enabled: boolean;
  automatic: boolean;
  maxCpuPercent: number;
  maxRamMb: number;
  maxDiskBytes: number;
  maxNetworkBytesPerSecond: number;
  maxGameBytes: number;
  maxConcurrent: number;
}

export interface VerifierTrust {
  verifierId: string;
  trust: string;
  groupName: string | null;
}

export interface VerifierHistory {
  verifierId: string;
  reportCount: number;
  correctCount: number;
  incorrectCount: number;
  lastSeenMs: number | null;
  tools: string[];
  toolsAreSelfReported: boolean;
}

export interface VerifierSettingsSnapshot {
  status: VerifierStatus;
  config: VerifierNodeConfig;
  trustMode: TrustMode;
  trust: VerifierTrust[];
  history: VerifierHistory[];
}

export type PublisherTier = "NEW" | "ESTABLISHED" | "RESTRICTED";

export interface LimitDecision {
  allowed: boolean;
  tier: PublisherTier;
  reason: string | null;
  retryAfterMs: number | null;
  publicationsRemaining: number;
  activeRemaining: number;
  updatesRemaining: number;
}

export interface PublisherHistory {
  independentGroups: number;
  cleanReleases: number;
  confirmedIncidents: number;
  remediatedIncidents: number;
  lastRemediationMs: number | null;
  lastNormalActivityMs: number | null;
}

export interface TierLimits {
  maxPublications: number;
  maxActive: number;
  maxUpdates: number;
  republishCooldownMs: number;
}

export interface AntiSpamConfig {
  schemaVersion: number;
  publicationWindowMs: number;
  updateWindowMs: number;
  newTier: TierLimits;
  establishedTier: TierLimits;
  restrictedTier: TierLimits;
  establishedMinIndependentGroups: number;
  establishedMinCleanReleases: number;
  restoreNormalActivityMs: number;
  duplicatePackageThreshold: number;
  duplicateMetadataThreshold: number;
  similarTitleThreshold: number;
  similarDescriptionThreshold: number;
  maxEventBytes: number;
  maxEventsPerResponse: number;
  maxEventsPerActor: number;
  complaintGroupWindowMs: number;
  maxComplaintsPerGroupWindow: number;
}

export type AntiSpamEventType = "COMPLAINT_SUBMITTED" | "COMPLAINT_REVIEWED" | "COMPLAINT_DISPUTED" | "PRODUCT_RELATION_CONFIRMED" | "DUPLICATE_OBSERVED" | "REMEDIATION_CONFIRMED" | "CATALOG_REVIEWED";
export type ReasonCode = "SPAM" | "DUPLICATE" | "FAKE_PRODUCT" | "MALICIOUS_CONTENT" | "FAKE_REVIEWS" | "IMPERSONATION" | "FRAUDULENT_METADATA" | "OTHER" | "LIMIT_EXCEEDED" | "DUPLICATE_CONTENT" | "SUSPICIOUS_ACTIVITY" | "REMEDIATION" | "CATALOG_RULE";
export type ComplaintStatus = "NEW" | "UNDER_REVIEW" | "CONFIRMED" | "REJECTED" | "DISPUTED";
export type ProductRelation = "SAME_PRODUCT" | "FORK" | "UPDATE" | "REISSUE" | "INDEPENDENT";

export interface AntiSpamEvent {
  schema_version: number;
  event_id: string;
  event_type: AntiSpamEventType;
  subject_id: string;
  actor_id: string;
  actor_public_key: string;
  actor_genesis_public_key: string;
  key_epoch: number;
  related_release_id: string | null;
  reason_code: ReasonCode;
  evidence_hash: string;
  timestamp_ms: number;
  payload: {
    complaint_id?: string;
    status?: ComplaintStatus;
    relation?: ProductRelation;
    original_release_id?: string;
    text?: string;
    severity?: number;
  };
  algorithm: string;
  signature: string;
}

export interface CatalogEntry {
  rootHash: string;
  status: CatalogStatus;
  reason: string | null;
  originalRootHash: string | null;
  updatedAtMs: number;
}
