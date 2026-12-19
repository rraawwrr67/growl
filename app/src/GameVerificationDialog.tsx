import { useEffect } from "react";
import { AlertTriangle, FileCheck2, LoaderCircle, LockKeyhole, RefreshCw, ShieldCheck, X } from "lucide-react";
import type { CheckSummary, FileInfo, ScanStatus, VerificationReport } from "./gamePublishing";
import { useLanguage, useTranslation } from "./language";

export function verificationStatusLabel(status: ScanStatus | undefined, t: (ru: string, en: string) => string): string {
  switch (status) {
    case "VERIFIED": return t("Проверено", "Verified");
    case "WARNING": return t("Предупреждение", "Warning");
    case "SUSPICIOUS": return t("Подозрительно", "Suspicious");
    case "MALICIOUS": return t("Вредоносно", "Malicious");
    case "SCAN_FAILED": return t("Ошибка проверки", "Scan failed");
    case "SCANNING": return t("Проверяется…", "Scanning…");
    default: return t("Не проверено", "Not scanned");
  }
}

function checkName(check: CheckSummary | undefined): ScanStatus | undefined {
  return check?.status;
}

export default function GameVerificationDialog({
  file,
  reports,
  loading,
  busy,
  onClose,
  onRescan,
  onQuarantine,
  onOpenSettings,
  onOpenAntiSpam,
  onTrust,
  onFeedback,
}: {
  file: FileInfo;
  reports: VerificationReport[];
  loading: boolean;
  busy: boolean;
  onClose: () => void;
  onRescan: () => void;
  onQuarantine: () => void;
  onOpenSettings: () => void;
  onOpenAntiSpam: () => void;
  onTrust: (verifierId: string, trust: boolean) => void;
  onFeedback: (reportId: string, correct: boolean) => void;
}) {
  const t = useTranslation();
  const { locale } = useLanguage();
  const verification = file.verification;

  useEffect(() => {
    const previous = document.body.style.overflow;
    document.body.style.overflow = "hidden";
    return () => { document.body.style.overflow = previous; };
  }, []);

  const checks: [string, string, ScanStatus | undefined][] = [
    [t("Подпись издателя", "Publisher signature"), "signature", file.signatureStatus === "verified" ? "VERIFIED" : file.signatureStatus === "invalid" ? "MALICIOUS" : "NOT_SCANNED"],
    [t("Структура", "Structure"), "structure", checkName(verification?.structural)],
    [t("Антивирус", "Malware"), "malware", checkName(verification?.malware)],
    [t("Статический анализ", "Static analysis"), "static", checkName(verification?.staticAnalysis)],
    [t("Sandbox", "Sandbox"), "sandbox", checkName(verification?.sandbox)],
  ];

  return (
    <div className="verification-backdrop" onMouseDown={(event) => {
      if (event.target === event.currentTarget && !busy) onClose();
    }}>
      <section className="verification-dialog" role="dialog" aria-modal="true" aria-labelledby="verification-title">
        <header className="verification-heading">
          <span><ShieldCheck size={23} /></span>
          <div>
            <h2 id="verification-title">{t("Проверка безопасности", "Security verification")}</h2>
            <p>{file.name}</p>
          </div>
          <button type="button" className="publish-close" onClick={onClose} disabled={busy} aria-label={t("Закрыть", "Close")}><X size={19} /></button>
        </header>

        <div className="verification-summary-grid">
          {checks.map(([label, key, status]) => (
            <div key={key}>
              <span>{label}</span>
              <strong className={`scan-status status-${(status ?? "NOT_SCANNED").toLowerCase()}`}>{verificationStatusLabel(status, t)}</strong>
            </div>
          ))}
        </div>
        <p className="verification-disclaimer">
          <AlertTriangle size={15} />{t("Проверки снижают риск, но не гарантируют безопасность. Подпись подтверждает происхождение, а не отсутствие вредоносного кода.", "Checks reduce risk but do not guarantee safety. A signature proves origin, not the absence of malware.")}
        </p>
        <div className="verification-meta">
          <span>{verification?.lastCheckedMs
            ? t(`Последняя проверка: ${new Date(verification.lastCheckedMs).toLocaleString(locale)}`, `Last scan: ${new Date(verification.lastCheckedMs).toLocaleString(locale)}`)
            : t("Проверка ещё не выполнялась", "No verification has been performed yet")}</span>
          <span>{t(`Отчётов: ${verification?.reportCount ?? 0}`, `Reports: ${verification?.reportCount ?? 0}`)}</span>
          <span>{t(`Независимых проверяющих: ${verification?.independentVerifiers ?? 0}`, `Independent verifiers: ${verification?.independentVerifiers ?? 0}`)}</span>
          {(verification?.staleReportCount ?? 0) > 0 && <span className="status-warning">{t(`Просрочено: ${verification?.staleReportCount}`, `Stale reports: ${verification?.staleReportCount}`)}</span>}
        </div>
        {(verification?.conflicts.length ?? 0) > 0 && (
          <div className="verification-conflicts">
            <strong><AlertTriangle size={15} />{t("Конфликты результатов — требуется дополнительная проверка", "Conflicting results — additional verification required")}</strong>
            {verification?.conflicts.map((conflict) => (
              <div key={conflict.checkType}>
                <span>{conflict.checkType}: {conflict.statuses.join(" / ")}</span>
                <small>{conflict.verifierIds.join(", ")}</small>
              </div>
            ))}
          </div>
        )}
        {file.quarantined && <p className="quarantine-warning"><LockKeyhole size={16} />{t("Игра находится в карантине. Установка и запуск заблокированы.", "This game is quarantined. Installation and launch are blocked.")}</p>}

        <div className="verification-actions">
          <button type="button" className="secondary-button" onClick={onRescan} disabled={busy}>
            {busy ? <LoaderCircle className="spin" size={16} /> : <RefreshCw size={16} />}{t("Проверить заново", "Scan again")}
          </button>
          <button type="button" className="secondary-button" onClick={onOpenAntiSpam} disabled={busy}>
            Anti-Spam
          </button>
          <button type="button" className="secondary-button" onClick={onOpenSettings} disabled={busy}>
            {t("Сеть и доверие", "Network and trust")}
          </button>
          <button type="button" className="danger-button" onClick={onQuarantine} disabled={busy || file.quarantined}>
            <LockKeyhole size={16} />{t("В карантин", "Quarantine")}
          </button>
        </div>

        <div className="verification-report-list">
          {loading ? (
            <p className="verification-loading"><LoaderCircle className="spin" size={18} />{t("Загружаем подписанные отчёты…", "Loading signed reports…")}</p>
          ) : reports.length === 0 ? (
            <div className="verification-empty"><FileCheck2 size={24} /><strong>{t("Отчётов пока нет", "No reports yet")}</strong><span>{t("Запустите проверку. Отсутствие отчёта не считается успешным результатом.", "Run a scan. A missing report is not a successful result.")}</span></div>
          ) : reports.map((signed) => {
            const report = signed.report;
            return (
              <article className="verification-report" key={signed.report_id}>
                <div className="verification-report-heading">
                  <div>
                    <span className="verification-check-type">{report.check_type.replaceAll("_", " ")}</span>
                    <h3>{report.tool.name} <small>{report.tool.version}</small></h3>
                  </div>
                  <strong className={`scan-status status-${report.status.toLowerCase()}`}>{verificationStatusLabel(report.status, t)}</strong>
                </div>
                <div className="verification-report-meta">
                  <span>{new Date(report.checked_at_ms).toLocaleString(locale)}</span>
                  {report.tool.database_version && <span>{t(`База: ${report.tool.database_version}`, `Database: ${report.tool.database_version}`)}</span>}
                  <span title={report.verifier_id}>{t(`Проверяющий: ${report.verifier_id.slice(0, 12)}…`, `Verifier: ${report.verifier_id.slice(0, 12)}…`)}</span>
                  <span title={signed.report_id}>{t(`Подпись отчёта проверена · ${signed.report_id.slice(0, 12)}…`, `Report signature verified · ${signed.report_id.slice(0, 12)}…`)}</span>
                  {report.key_epoch !== undefined && <span>Epoch {report.key_epoch}</span>}
                  {report.started_at_ms && report.completed_at_ms && <span>{new Date(report.started_at_ms).toLocaleTimeString(locale)} → {new Date(report.completed_at_ms).toLocaleTimeString(locale)}</span>}
                </div>
                <div className="verification-report-actions">
                  <button type="button" className="text-button" onClick={() => onTrust(report.verifier_id, true)}>{t("Доверять проверяющему", "Trust verifier")}</button>
                  <button type="button" className="text-button" onClick={() => onTrust(report.verifier_id, false)}>{t("Исключить из сводки", "Exclude from summary")}</button>
                  <button type="button" className="text-button" onClick={() => onFeedback(signed.report_id, true)}>{t("Результат верный", "Correct result")}</button>
                  <button type="button" className="text-button" onClick={() => onFeedback(signed.report_id, false)}>{t("Ошибочный результат", "Incorrect result")}</button>
                </div>
                {report.error && <p className="verification-tool-error">{report.error}</p>}
                {report.findings.length > 0 && (
                  <ul className="verification-findings">
                    {report.findings.map((finding, index) => (
                      <li key={`${finding.code}-${index}`} className={`finding-${finding.severity.toLowerCase()}`}>
                        <strong>{finding.code}</strong><span>{finding.message}</span>
                        {finding.path && <code>{finding.path}</code>}
                        {finding.evidence && <small>{finding.evidence}</small>}
                      </li>
                    ))}
                  </ul>
                )}
                <details className="verification-files">
                  <summary>{t(`Проверенные файлы и SHA-256 (${report.files.length})`, `Checked files and SHA-256 (${report.files.length})`)}</summary>
                  <ul>
                    {report.files.slice(0, 100).map((file) => (
                      <li key={file.path}><span>{file.path}<small>{file.kind} · {file.size} B</small></span><code title={file.sha256}>{file.sha256}</code></li>
                    ))}
                  </ul>
                  {report.files.length > 100 && <p>{t(`Показаны первые 100 из ${report.files.length} файлов.`, `Showing the first 100 of ${report.files.length} files.`)}</p>}
                </details>
              </article>
            );
          })}
        </div>
      </section>
    </div>
  );
}
