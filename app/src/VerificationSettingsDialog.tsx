import { useEffect, useState } from "react";
import { LoaderCircle, LockKeyhole, Play, RefreshCw, Settings, ShieldCheck, UserCheck, X } from "lucide-react";
import type {
  ReleaseCandidate,
  TrustMode,
  VerifierNodeConfig,
  VerifierSettingsSnapshot,
  VerifierStatus,
} from "./gamePublishing";
import { useLanguage, useTranslation } from "./language";

export interface VerificationSettingsApi {
  getVerifierSettings(): Promise<VerifierSettingsSnapshot>;
  createVerifier(pseudonym: string | null, password: string): Promise<VerifierStatus>;
  unlockVerifier(password: string): Promise<VerifierStatus>;
  lockVerifier(): Promise<VerifierStatus>;
  rotateVerifier(password: string): Promise<VerifierStatus>;
  revokeVerifier(password: string): Promise<VerifierStatus>;
  saveVerifierConfig(token: string, config: VerifierNodeConfig): Promise<void>;
  setVerifierTrustMode(token: string, mode: TrustMode): Promise<void>;
  setVerifierTrust(token: string, verifierId: string, trust: boolean | null, groupName: string | null): Promise<void>;
  verificationCandidates(): Promise<ReleaseCandidate[]>;
  verifyReleaseCandidate(token: string, candidate: ReleaseCandidate): Promise<boolean>;
}

export default function VerificationSettingsDialog({
  api,
  token,
  snapshot,
  onChanged,
  onClose,
}: {
  api: VerificationSettingsApi;
  token: string;
  snapshot: VerifierSettingsSnapshot;
  onChanged: () => Promise<void>;
  onClose: () => void;
}) {
  const t = useTranslation();
  const { locale } = useLanguage();
  const [config, setConfig] = useState(snapshot.config);
  const [pseudonym, setPseudonym] = useState("");
  const [password, setPassword] = useState("");
  const [verifierId, setVerifierId] = useState("");
  const [groupName, setGroupName] = useState("");
  const [candidates, setCandidates] = useState<ReleaseCandidate[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => setConfig(snapshot.config), [snapshot.config]);
  useEffect(() => {
    void api.verificationCandidates().then(setCandidates).catch(() => setCandidates([]));
  }, [snapshot]);

  const run = async (action: () => Promise<unknown>) => {
    if (busy) return;
    setBusy(true);
    setError(null);
    try {
      await action();
      setPassword("");
      await onChanged();
      const nextCandidates = await api.verificationCandidates().catch(() => []);
      setCandidates(nextCandidates);
    } catch (actionError) {
      setError(String(actionError).replace(/^Error:\s*/i, ""));
    } finally {
      setBusy(false);
    }
  };

  const numberField = (
    label: string,
    key: "maxCpuPercent" | "maxRamMb" | "maxDiskBytes" | "maxNetworkBytesPerSecond" | "maxGameBytes" | "maxConcurrent",
    unit: string,
  ) => (
    <label className="verification-setting-field">
      <span>{label}</span>
      <input
        type="number"
        min={1}
        value={config[key]}
        onChange={(event) => setConfig({ ...config, [key]: Math.max(1, Number(event.target.value)) })}
        disabled={busy}
      />
      <small>{unit}</small>
    </label>
  );

  return (
    <div className="verification-backdrop" onMouseDown={(event) => {
      if (event.target === event.currentTarget && !busy) onClose();
    }}>
      <section className="verification-dialog verification-settings-dialog" role="dialog" aria-modal="true" aria-labelledby="verifier-settings-title">
        <header className="verification-heading">
          <span><Settings size={22} /></span>
          <div><h2 id="verifier-settings-title">{t("Сеть независимой проверки", "Independent verification network")}</h2><p>{t("Локальная идентичность, участие и доверие", "Local identity, participation, and trust")}</p></div>
          <button type="button" className="publish-close" onClick={onClose} disabled={busy}><X size={19} /></button>
        </header>

        <div className="verification-settings-content">
          <section className="verifier-settings-section">
            <div className="section-heading"><div><h3><ShieldCheck size={17} />{t("Verifier Identity", "Verifier Identity")}</h3><p>{t("Отдельный ключ, не связанный с издателем, Peer ID и кошельком.", "A separate key, independent of publisher, Peer ID, and wallet.")}</p></div></div>
            {snapshot.status.profile && (
              <div className="verifier-identity-card">
                <strong>{snapshot.status.profile.pseudonym ?? t("Анонимный проверяющий", "Anonymous verifier")}</strong>
                <code title={snapshot.status.profile.verifier_id}>{snapshot.status.profile.verifier_id}</code>
                <small>Epoch {snapshot.status.profile.key_epoch} · {snapshot.status.unlocked ? t("разблокирован", "unlocked") : t("заблокирован", "locked")}{snapshot.status.revoked ? ` · ${t("ОТОЗВАН", "REVOKED")}` : ""}</small>
              </div>
            )}
            {!snapshot.status.configured ? (
              <div className="verifier-inline-form">
                <input value={pseudonym} onChange={(event) => setPseudonym(event.target.value)} placeholder={t("Псевдоним (необязательно)", "Pseudonym (optional)")} disabled={busy} />
                <input type="password" value={password} onChange={(event) => setPassword(event.target.value)} placeholder={t("Пароль ключа (минимум 8 символов)", "Key password (at least 8 characters)")} disabled={busy} />
                <button type="button" className="secondary-button" disabled={busy || password.length < 8} onClick={() => void run(() => api.createVerifier(pseudonym.trim() || null, password))}>{t("Создать идентичность", "Create identity")}</button>
              </div>
            ) : (
              <div className="verifier-inline-form">
                {!snapshot.status.revoked && <input type="password" value={password} onChange={(event) => setPassword(event.target.value)} placeholder={t("Пароль для разблокировки / смены ключа", "Password for unlock / key rotation")} disabled={busy} />}
                <div className="verifier-button-row">
                  {snapshot.status.unlocked ? (
                    <button type="button" className="secondary-button" disabled={busy} onClick={() => void run(() => api.lockVerifier())}><LockKeyhole size={15} />{t("Заблокировать", "Lock")}</button>
                  ) : !snapshot.status.revoked && (
                    <button type="button" className="secondary-button" disabled={busy || !password} onClick={() => void run(() => api.unlockVerifier(password))}>{t("Разблокировать", "Unlock")}</button>
                  )}
                  {!snapshot.status.revoked && <button type="button" className="secondary-button" disabled={busy || !password} onClick={() => void run(() => api.rotateVerifier(password))}>{t("Сменить ключ", "Rotate key")}</button>}
                  {!snapshot.status.revoked && <button type="button" className="danger-button" disabled={busy || !password} onClick={() => {
                    if (window.confirm(t("Отозвать этот verifier key? Новые подписи будут запрещены.", "Revoke this verifier key? New signatures will be blocked."))) {
                      void run(() => api.revokeVerifier(password));
                    }
                  }}>{t("Отозвать ключ", "Revoke key")}</button>}
                </div>
              </div>
            )}
          </section>

          <section className="verifier-settings-section">
            <div className="section-heading"><div><h3>{t("Участие в проверках", "Verification participation")}</h3><p>{t("Неизвестные игры никогда не запускаются на этом компьютере. CPU/RAM/network — ограничения планировщика, не sandbox.", "Unknown games are never executed on this computer. CPU/RAM/network are scheduling limits, not a sandbox.")}</p></div></div>
            <div className="verifier-toggle-grid">
              <label><input type="checkbox" checked={config.enabled} onChange={(event) => setConfig({ ...config, enabled: event.target.checked })} disabled={busy} />{t("Участвовать", "Participate")}</label>
              <label><input type="checkbox" checked={config.automatic} onChange={(event) => setConfig({ ...config, automatic: event.target.checked })} disabled={busy} />{t("Автоматические задания", "Automatic tasks")}</label>
            </div>
            <div className="verifier-limits-grid">
              {numberField(t("CPU", "CPU"), "maxCpuPercent", "%")}
              {numberField(t("RAM / бюджет анализа", "RAM / analysis budget"), "maxRamMb", "MiB")}
              {numberField(t("Сеть", "Network"), "maxNetworkBytesPerSecond", "B/s")}
              {numberField(t("Диск", "Disk"), "maxDiskBytes", "bytes")}
              {numberField(t("Максимальный размер игры", "Maximum game size"), "maxGameBytes", "bytes")}
              {numberField(t("Одновременные проверки", "Concurrent checks"), "maxConcurrent", "tasks")}
            </div>
            <button type="button" className="secondary-button" disabled={busy} onClick={() => void run(() => api.saveVerifierConfig(token, config))}>{t("Сохранить лимиты", "Save limits")}</button>
          </section>

          <section className="verifier-settings-section">
            <div className="section-heading"><div><h3>{t("Локальная политика доверия", "Local trust policy")}</h3><p>{t("Все отчёты остаются доступными; политика влияет только на локальную сводку, не на чужие узлы.", "All reports remain available; policy affects only the local summary, not other nodes.")}</p></div></div>
            <label className="verification-setting-field"><span>{t("Режим сводки", "Summary mode")}</span><select value={snapshot.trustMode} disabled={busy} onChange={(event) => void run(() => api.setVerifierTrustMode(token, event.target.value as TrustMode))}>
              <option value="OWN_ONLY">{t("Только собственные проверки", "Own checks only")}</option>
              <option value="ALL">{t("Все доступные проверяющие", "All available verifiers")}</option>
              <option value="TRUSTED">{t("Выбранные доверенные", "Selected trusted verifiers")}</option>
              <option value="GROUPS">{t("Выбранные группы", "Selected groups")}</option>
            </select></label>
            <div className="verifier-inline-form">
              <input value={verifierId} onChange={(event) => setVerifierId(event.target.value)} placeholder="growl:verifier:ed25519:…" disabled={busy} />
              <input value={groupName} onChange={(event) => setGroupName(event.target.value)} placeholder={t("Группа (необязательно)", "Group (optional)")} disabled={busy} />
              <div className="verifier-button-row">
                <button type="button" className="secondary-button" disabled={busy || !verifierId.trim()} onClick={() => void run(() => api.setVerifierTrust(token, verifierId.trim(), true, groupName.trim() || null))}><UserCheck size={15} />{t("Доверять", "Trust")}</button>
                <button type="button" className="danger-button" disabled={busy || !verifierId.trim()} onClick={() => void run(() => api.setVerifierTrust(token, verifierId.trim(), false, groupName.trim() || null))}>{t("Исключить", "Block")}</button>
              </div>
            </div>
            <ul className="verifier-trust-list">
              {snapshot.trust.map((entry) => (
                <li key={entry.verifierId}><code title={entry.verifierId}>{entry.verifierId}</code><span>{entry.trust}{entry.groupName ? ` · ${entry.groupName}` : ""}</span><button type="button" className="text-button" disabled={busy} onClick={() => void run(() => api.setVerifierTrust(token, entry.verifierId, null, null))}>{t("Сбросить", "Reset")}</button></li>
              ))}
            </ul>
          </section>

          <section className="verifier-settings-section">
            <div className="section-heading"><div><h3>{t("Доступные релизы", "Available releases")}</h3><p>{t("Ручной выбор не требует автоматического режима. Участие и разблокированный verifier обязательны.", "Manual selection does not require automatic mode. Participation and an unlocked verifier are required.")}</p></div><button type="button" className="text-button" disabled={busy} onClick={() => void run(async () => {})}><RefreshCw size={14} />{t("Обновить", "Refresh")}</button></div>
            {candidates.length === 0 ? <p className="verification-empty-copy">{t("Новых релизов от подключённых узлов нет.", "No new releases from connected peers.")}</p> : (
              <ul className="verifier-candidate-list">{candidates.slice(0, 20).map((candidate) => (
                <li key={candidate.release_id}><div><strong>{candidate.name} · v{candidate.content_version}</strong><code>{candidate.release_id}</code></div><button type="button" className="secondary-button" disabled={busy || !config.enabled || !snapshot.status.unlocked} onClick={() => void run(() => api.verifyReleaseCandidate(token, candidate))}>{busy ? <LoaderCircle className="spin" size={14} /> : <Play size={14} />}{t("Проверить", "Verify")}</button></li>
              ))}</ul>
            )}
          </section>

          <section className="verifier-settings-section">
            <div className="section-heading"><div><h3>{t("История проверяющих", "Verifier history")}</h3><p>{t("Версии инструментов заявлены проверяющими и не являются доказательством качества сами по себе.", "Tool versions are self-reported by verifiers and do not prove quality by themselves.")}</p></div></div>
            {snapshot.history.length === 0 ? <p className="verification-empty-copy">{t("Подписанных отчётов пока нет.", "No signed reports yet.")}</p> : (
              <div className="verifier-history-table"><div className="verifier-history-head"><span>Verifier</span><span>{t("Отчёты", "Reports")}</span><span>{t("Верно / ошибочно", "Correct / incorrect")}</span><span>{t("Инструменты", "Tools")}</span></div>{snapshot.history.map((entry) => (
                <div key={entry.verifierId}><code title={entry.verifierId}>{entry.verifierId}</code><span>{entry.reportCount}</span><span>{entry.correctCount} / {entry.incorrectCount}</span><span>{entry.tools.join(", ")}</span><small>{entry.lastSeenMs ? new Date(entry.lastSeenMs).toLocaleString(locale) : "—"}</small></div>
              ))}</div>
            )}
          </section>
          {error && <p className="publish-error" role="alert">{error}</p>}
        </div>
      </section>
    </div>
  );
}
