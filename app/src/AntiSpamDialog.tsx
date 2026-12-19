import { useState } from "react";
import { AlertTriangle, Flag, Link2, LoaderCircle, ShieldOff, Trash2, X } from "lucide-react";
import type {
  AntiSpamConfig,
  AntiSpamEvent,
  CatalogEntry,
  ComplaintStatus,
  FileInfo,
  ProductRelation,
  ReasonCode,
} from "./gamePublishing";
import { useLanguage, useTranslation } from "./language";

export interface AntiSpamApi {
  saveAntiSpamConfig(token: string, config: AntiSpamConfig): Promise<void>;
  submitAntiSpamComplaint(rootHash: string, token: string, reasonCode: ReasonCode, text: string): Promise<AntiSpamEvent>;
  reviewAntiSpamComplaint(complaintId: string, token: string, status: ComplaintStatus, text: string): Promise<AntiSpamEvent>;
  disputeAntiSpamComplaint(complaintId: string, token: string, text: string): Promise<AntiSpamEvent>;
  confirmProductRelation(rootHash: string, token: string, originalRootHash: string, relation: ProductRelation): Promise<AntiSpamEvent>;
  confirmRemediation(complaintId: string, token: string, text: string): Promise<AntiSpamEvent>;
  setCatalogRemoved(rootHash: string, token: string, removed: boolean): Promise<void>;
}

export default function AntiSpamDialog({
  file,
  events,
  history,
  config: initialConfig,
  api,
  token,
  onChanged,
  onClose,
}: {
  file: FileInfo;
  events: AntiSpamEvent[];
  history: CatalogEntry[];
  config: AntiSpamConfig;
  api: AntiSpamApi;
  token: string;
  onChanged: () => Promise<void>;
  onClose: () => void;
}) {
  const t = useTranslation();
  const { locale } = useLanguage();
  const [reasonCode, setReasonCode] = useState<ReasonCode>("SPAM");
  const [text, setText] = useState("");
  const [reviewText, setReviewText] = useState("");
  const [originalRoot, setOriginalRoot] = useState(file.originalRootHash ?? "");
  const [relation, setRelation] = useState<ProductRelation>("FORK");
  const [config, setConfig] = useState(initialConfig);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const run = async (action: () => Promise<unknown>) => {
    if (busy) return;
    setBusy(true);
    setError(null);
    try {
      await action();
      setText("");
      setReviewText("");
      await onChanged();
    } catch (actionError) {
      setError(String(actionError).replace(/^Error:\s*/i, ""));
    } finally {
      setBusy(false);
    }
  };

  const tierEditor = (tier: "newTier" | "establishedTier" | "restrictedTier", label: string) => (
    <fieldset className="antispam-tier-config">
      <legend>{label}</legend>
      {(["maxPublications", "maxActive", "maxUpdates", "republishCooldownMs"] as const).map((key) => (
        <label key={key}>
          <span>{key}</span>
          <input
            type="number"
            min={key === "republishCooldownMs" ? 0 : 1}
            value={config[tier][key]}
            onChange={(event) => setConfig({
              ...config,
              [tier]: { ...config[tier], [key]: Math.max(key === "republishCooldownMs" ? 0 : 1, Number(event.target.value)) },
            })}
            disabled={busy}
          />
        </label>
      ))}
    </fieldset>
  );

  return (
    <div className="verification-backdrop" onMouseDown={(event) => {
      if (event.target === event.currentTarget && !busy) onClose();
    }}>
      <section className="verification-dialog antispam-dialog" role="dialog" aria-modal="true" aria-labelledby="antispam-title">
        <header className="verification-heading">
          <span><ShieldOff size={22} /></span>
          <div><h2 id="antispam-title">Anti-Spam</h2><p>{file.name}</p></div>
          <button type="button" className="publish-close" onClick={onClose} disabled={busy}><X size={19} /></button>
        </header>

        <div className="verification-settings-content">
          <section className="verifier-settings-section">
            <div className="antispam-catalog-status">
              <strong>{t("Статус каталога", "Catalog status")}: {file.catalogStatus ?? "PUBLISHED"}</strong>
              {file.catalogReason && <span>{file.catalogReason}</span>}
            </div>
            <button type="button" className={file.catalogStatus === "REMOVED" ? "secondary-button" : "danger-button"} disabled={busy} onClick={() => void run(() => api.setCatalogRemoved(file.rootHash, token, file.catalogStatus !== "REMOVED"))}>
              <Trash2 size={15} />{file.catalogStatus === "REMOVED" ? t("Вернуть в каталог", "Restore to catalog") : t("Скрыть только на этом устройстве", "Hide only on this device")}
            </button>
            <small>{t("Это решение влияет только на локальный каталог и не удаляет продукт из P2P.", "This affects only the local catalog and does not remove the product from P2P.")}</small>
          </section>

          <section className="verifier-settings-section">
            <div className="section-heading"><div><h3><Flag size={16} />{t("Пожаловаться", "Submit a complaint")}</h3><p>{t("Укажите конкретную причину. Одна жалоба не блокирует продукт автоматически.", "Provide a concrete reason. One complaint does not automatically block a product.")}</p></div></div>
            <div className="verifier-inline-form">
              <select value={reasonCode} onChange={(event) => setReasonCode(event.target.value as ReasonCode)} disabled={busy}>
                <option value="SPAM">Spam</option><option value="DUPLICATE">Duplicate</option><option value="FAKE_PRODUCT">Fake Product</option><option value="MALICIOUS_CONTENT">Malicious Content</option><option value="FAKE_REVIEWS">Fake Reviews</option><option value="IMPERSONATION">Impersonation</option><option value="FRAUDULENT_METADATA">Fraudulent Metadata</option><option value="OTHER">Other</option>
              </select>
              <textarea value={text} onChange={(event) => setText(event.target.value)} maxLength={4096} rows={3} placeholder={t("Что именно нарушено и как это проверить?", "What exactly is violated and how can it be verified?")} disabled={busy} />
              <button type="button" className="secondary-button" disabled={busy || !text.trim()} onClick={() => void run(() => api.submitAntiSpamComplaint(file.rootHash, token, reasonCode, text))}>{t("Подписать жалобу", "Sign complaint")}</button>
            </div>
          </section>

          <section className="verifier-settings-section">
            <div className="section-heading"><div><h3><Link2 size={16} />{t("Связь с оригиналом", "Relation to the original")}</h3><p>{t("Подтвердите форк, обновление или переиздание вместо автоматического вывода о дубликате.", "Confirm a fork, update, or reissue instead of an automatic duplicate assumption.")}</p></div></div>
            <div className="verifier-inline-form">
              <input value={originalRoot} onChange={(event) => setOriginalRoot(event.target.value)} placeholder={t("Root hash оригинала", "Original root hash")} disabled={busy} />
              <select value={relation} onChange={(event) => setRelation(event.target.value as ProductRelation)} disabled={busy}>
                <option value="FORK">{t("Форк", "Fork")}</option><option value="UPDATE">{t("Обновление", "Update")}</option><option value="REISSUE">{t("Переиздание", "Reissue")}</option><option value="SAME_PRODUCT">{t("Тот же продукт", "Same product")}</option><option value="INDEPENDENT">{t("Независимый продукт", "Independent product")}</option>
              </select>
              <button type="button" className="secondary-button" disabled={busy || !originalRoot.trim()} onClick={() => void run(() => api.confirmProductRelation(file.rootHash, token, originalRoot.trim(), relation))}>{t("Подтвердить связь", "Confirm relation")}</button>
            </div>
          </section>

          <section className="verifier-settings-section">
            <div className="section-heading"><div><h3>{t("Подписанные события", "Signed events")}</h3><p>{t("Статусы видны отдельно; любое событие — evidence, а не автоматический факт.", "Statuses are shown separately; every event is evidence, not an automatic fact.")}</p></div></div>
            <input value={reviewText} onChange={(event) => setReviewText(event.target.value)} placeholder={t("Комментарий для review, dispute или remediation", "Comment for review, dispute, or remediation")} disabled={busy} />
            {events.length === 0 ? <p className="verification-empty-copy">{t("Событий пока нет.", "No events yet.")}</p> : (
              <div className="antispam-event-list">{events.map((event) => (
                <article key={event.event_id} className="antispam-event">
                  <div><strong>{event.event_type} · {event.payload.status ?? event.reason_code}</strong><time>{new Date(event.timestamp_ms).toLocaleString(locale)}</time></div>
                  {event.payload.text && <p>{event.payload.text}</p>}
                  <small title={event.actor_id}>{event.actor_id}</small>
                  {event.payload.complaint_id && (
                    <div className="verifier-button-row">
                      <button type="button" className="text-button" disabled={busy || !reviewText.trim()} onClick={() => void run(() => api.reviewAntiSpamComplaint(event.payload.complaint_id!, token, "CONFIRMED", reviewText))}>{t("Подтвердить", "Confirm")}</button>
                      <button type="button" className="text-button" disabled={busy || !reviewText.trim()} onClick={() => void run(() => api.reviewAntiSpamComplaint(event.payload.complaint_id!, token, "REJECTED", reviewText))}>{t("Отклонить", "Reject")}</button>
                      <button type="button" className="text-button" disabled={busy || !reviewText.trim()} onClick={() => void run(() => api.disputeAntiSpamComplaint(event.payload.complaint_id!, token, reviewText))}>{t("Оспорить", "Dispute")}</button>
                      <button type="button" className="text-button" disabled={busy || !reviewText.trim()} onClick={() => void run(() => api.confirmRemediation(event.payload.complaint_id!, token, reviewText))}>{t("Исправлено", "Remediated")}</button>
                    </div>
                  )}
                </article>
              ))}</div>
            )}
          </section>

          <details className="verifier-settings-section antispam-config-section">
            <summary>{t("Настройки локальных лимитов", "Local limit settings")}</summary>
            {tierEditor("newTier", "NEW")}
            {tierEditor("establishedTier", "ESTABLISHED")}
            {tierEditor("restrictedTier", "RESTRICTED")}
            <button type="button" className="secondary-button" disabled={busy} onClick={() => void run(() => api.saveAntiSpamConfig(token, config))}>{t("Сохранить лимиты", "Save limits")}</button>
          </details>

          <details className="verifier-settings-section">
            <summary>{t("История каталога", "Catalog history")}</summary>
            {history.length === 0 ? <p className="verification-empty-copy">{t("Изменений пока нет.", "No changes yet.")}</p> : (
              <ul className="verifier-trust-list">{history.map((entry, index) => (
                <li key={`${entry.updatedAtMs}-${index}`}><strong>{entry.status}</strong><span>{new Date(entry.updatedAtMs).toLocaleString(locale)}</span>{entry.reason && <small>{entry.reason}</small>}</li>
              ))}</ul>
            )}
          </details>
          {busy && <p className="verification-loading"><LoaderCircle className="spin" size={16} />{t("Подписываем и синхронизируем…", "Signing and synchronizing…")}</p>}
          {error && <p className="publish-error" role="alert"><AlertTriangle size={14} />{error}</p>}
        </div>
      </section>
    </div>
  );
}
