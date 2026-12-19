import { useEffect, useRef, useState } from "react";
import { FileUp, FolderOpen, Image as ImageIcon, KeyRound, LoaderCircle, PackageOpen, Play, Plus, ShieldCheck, X } from "lucide-react";
import type { GameSourceFile, LimitDecision, PublishGameInput, PublisherHistory, PublisherStatus } from "./gamePublishing";
import { useTranslation } from "./language";

function fileName(path: string): string {
  return path.split(/[\\/]/).pop() ?? path;
}

export default function PublishGameDialog({
  onClose,
  onPublish,
}: {
  onClose: () => void;
  onPublish: (input: PublishGameInput) => Promise<void>;
}) {
  const t = useTranslation();
  const [title, setTitle] = useState("");
  const [priceUsd, setPriceUsd] = useState("4.99");
  const [coverPath, setCoverPath] = useState("");
  const [directoryPath, setDirectoryPath] = useState<string | null>(null);
  const [filePaths, setFilePaths] = useState<string[]>([]);
  const [sourceFiles, setSourceFiles] = useState<GameSourceFile[]>([]);
  const [entryPath, setEntryPath] = useState("");
  const [inspecting, setInspecting] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [publisherStatus, setPublisherStatus] = useState<PublisherStatus | null>(null);
  const [publisherName, setPublisherName] = useState("");
  const [publisherDescription, setPublisherDescription] = useState("");
  const [publisherLink, setPublisherLink] = useState("");
  const [publisherPassword, setPublisherPassword] = useState("");
  const [publisherPasswordConfirm, setPublisherPasswordConfirm] = useState("");
  const [identityBusy, setIdentityBusy] = useState(false);
  const [limits, setLimits] = useState<LimitDecision | null>(null);
  const [history, setHistory] = useState<PublisherHistory | null>(null);
  const titleRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    const previousOverflow = document.body.style.overflow;
    document.body.style.overflow = "hidden";
    titleRef.current?.focus();
    void (async () => {
      try {
        const { invoke } = await import("@tauri-apps/api/core");
        setPublisherStatus(await invoke<PublisherStatus>("publisher_status"));
      } catch (statusError) {
        setError(String(statusError));
      }
    })();
    return () => {
      document.body.style.overflow = previousOverflow;
    };
  }, []);

  useEffect(() => {
    if (!publisherStatus?.unlocked || !title.trim()) {
      setLimits(null);
      setHistory(null);
      return;
    }
    let active = true;
    const timer = window.setTimeout(() => {
      void (async () => {
        try {
          const { invoke } = await import("@tauri-apps/api/core");
          const [decision, publisherHistory] = await Promise.all([
            invoke<LimitDecision>("publisher_limits", { product: title.trim() }),
            invoke<PublisherHistory>("publisher_history"),
          ]);
          if (active) {
            setLimits(decision);
            setHistory(publisherHistory);
          }
        } catch {
          if (active) {
            setLimits(null);
            setHistory(null);
          }
        }
      })();
    }, 250);
    return () => {
      active = false;
      window.clearTimeout(timer);
    };
  }, [title, publisherStatus?.unlocked]);

  const close = () => {
    if (!busy && !identityBusy) onClose();
  };

  const chooseCover = async () => {
    setError(null);
    try {
      const { open } = await import("@tauri-apps/plugin-dialog");
      const selected = await open({
        multiple: false,
        directory: false,
        filters: [{ name: "PNG, JPEG, WebP", extensions: ["png", "jpg", "jpeg", "webp"] }],
      });
      if (typeof selected === "string") setCoverPath(selected);
    } catch (selectionError) {
      setError(String(selectionError));
    }
  };

  const inspectSource = async (directory: string | null, paths: string[]) => {
    setInspecting(true);
    setError(null);
    try {
      const { invoke } = await import("@tauri-apps/api/core");
      const files = await invoke<GameSourceFile[]>("inspect_game_source", {
        directoryPath: directory,
        filePaths: paths,
      });
      setSourceFiles(files);
      setEntryPath((current) => files.some((file) => file.path === current)
        ? current
        : files.length === 1
          ? files[0].path
          : "");
    } catch (inspectionError) {
      setSourceFiles([]);
      setEntryPath("");
      setError(String(inspectionError));
    } finally {
      setInspecting(false);
    }
  };

  const chooseDirectory = async () => {
    setError(null);
    try {
      const { open } = await import("@tauri-apps/plugin-dialog");
      const selected = await open({ multiple: false, directory: true });
      if (typeof selected === "string") {
        setDirectoryPath(selected);
        setFilePaths([]);
        await inspectSource(selected, []);
      }
    } catch (selectionError) {
      setError(String(selectionError));
    }
  };

  const chooseFiles = async () => {
    setError(null);
    try {
      const { open } = await import("@tauri-apps/plugin-dialog");
      const selected = await open({ multiple: true, directory: false });
      const paths = Array.isArray(selected) ? selected : typeof selected === "string" ? [selected] : [];
      if (paths.length === 0) return;
      const next = [...new Set([...filePaths, ...paths])];
      setDirectoryPath(null);
      setFilePaths(next);
      await inspectSource(null, next);
    } catch (selectionError) {
      setError(String(selectionError));
    }
  };

  const createPublisher = async () => {
    if (publisherPassword !== publisherPasswordConfirm) {
      setError(t("Пароли издателя не совпадают.", "Publisher passwords do not match."));
      return;
    }
    setIdentityBusy(true);
    setError(null);
    try {
      const { invoke } = await import("@tauri-apps/api/core");
      const status = await invoke<PublisherStatus>("create_publisher", {
        displayName: publisherName.trim(),
        description: publisherDescription.trim(),
        externalLinks: publisherLink.trim() ? [publisherLink.trim()] : [],
        password: publisherPassword,
      });
      setPublisherStatus(status);
      setPublisherPassword("");
      setPublisherPasswordConfirm("");
    } catch (identityError) {
      setError(String(identityError).replace(/^Error:\s*/i, ""));
    } finally {
      setIdentityBusy(false);
    }
  };

  const unlockPublisher = async () => {
    setIdentityBusy(true);
    setError(null);
    try {
      const { invoke } = await import("@tauri-apps/api/core");
      const status = await invoke<PublisherStatus>("unlock_publisher", { password: publisherPassword });
      setPublisherStatus(status);
      setPublisherPassword("");
    } catch (identityError) {
      setError(String(identityError).replace(/^Error:\s*/i, ""));
    } finally {
      setIdentityBusy(false);
    }
  };

  const lockPublisher = async () => {
    setIdentityBusy(true);
    setError(null);
    try {
      const { invoke } = await import("@tauri-apps/api/core");
      setPublisherStatus(await invoke<PublisherStatus>("lock_publisher"));
    } catch (identityError) {
      setError(String(identityError).replace(/^Error:\s*/i, ""));
    } finally {
      setIdentityBusy(false);
    }
  };

  const submit = async (event: React.FormEvent) => {
    event.preventDefault();
    if (busy) return;
    if (!publisherStatus?.unlocked) {
      setError(t("Сначала создайте или разблокируйте идентичность издателя.", "Create or unlock your publisher identity first."));
      return;
    }
    if (!/^\d+(?:\.\d{1,6})?$/.test(priceUsd.trim()) || Number(priceUsd) <= 0) {
      setError(t("Укажите цену больше нуля, не более 6 знаков после запятой.", "Enter a price above zero with at most 6 decimal places."));
      return;
    }
    setBusy(true);
    setError(null);
    try {
      await onPublish({
        title: title.trim(),
        priceUsd: priceUsd.trim(),
        coverPath,
        directoryPath,
        filePaths,
        entryPath,
      });
      onClose();
    } catch (publishError) {
      setError(String(publishError).replace(/^Error:\s*/i, ""));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div
      className="publish-backdrop"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) close();
      }}
      onKeyDown={(event) => {
        if (event.key === "Escape") {
          event.preventDefault();
          close();
        }
      }}
    >
      <section className="publish-dialog" role="dialog" aria-modal="true" aria-labelledby="publish-title">
        <div className="publish-heading">
          <span className="publish-heading-icon"><PackageOpen size={23} /></span>
          <div>
            <h2 id="publish-title">{t("Тестовая публикация игры", "Test game publication")}</h2>
            <p>{t("Файлы будут упакованы в ZIP и раздаваться через ваш P2P-узел.", "Files will be packaged as a ZIP and seeded by your P2P node.")}</p>
          </div>
          <button type="button" className="publish-close" onClick={close} disabled={busy} aria-label={t("Закрыть публикацию", "Close publication")}>
            <X size={19} />
          </button>
        </div>

        <form className="publish-form" onSubmit={(event) => void submit(event)}>
          <section className="publisher-identity-panel" aria-label={t("Идентичность издателя", "Publisher identity")}>
            <div className="publisher-identity-heading">
              <span><KeyRound size={18} /></span>
              <div>
                <strong>{t("Подпись издателя", "Publisher signature")}</strong>
                <small>{t("Ключ создаётся локально и не заменяет проверку безопасности игры.", "The key is created locally and does not replace a game safety review.")}</small>
              </div>
            </div>

            {!publisherStatus ? (
              <p className="publisher-identity-loading"><LoaderCircle className="spin" size={15} />{t("Читаем локальную идентичность…", "Loading local identity…")}</p>
            ) : publisherStatus.unlocked && publisherStatus.profile ? (
              <div className="publisher-identity-ready">
                <ShieldCheck size={18} />
                <div>
                  <strong>{publisherStatus.profile.displayName}</strong>
                  <small title={publisherStatus.profile.publisherId}>{publisherStatus.profile.publisherId}</small>
                </div>
                <button type="button" className="text-button" onClick={() => void lockPublisher()} disabled={busy || identityBusy}>
                  {t("Заблокировать", "Lock")}
                </button>
              </div>
            ) : publisherStatus.configured ? (
              <div className="publisher-identity-unlock">
                <div className="publisher-identity-current">
                  <strong>{publisherStatus.profile?.displayName}</strong>
                  <small title={publisherStatus.profile?.publisherId}>{publisherStatus.profile?.publisherId}</small>
                </div>
                <div className="publisher-password-row">
                  <input
                    type="password"
                    value={publisherPassword}
                    onChange={(event) => setPublisherPassword(event.target.value)}
                    placeholder={t("Пароль издателя", "Publisher password")}
                    autoComplete="current-password"
                    disabled={busy || identityBusy}
                    aria-label={t("Пароль издателя", "Publisher password")}
                  />
                  <button type="button" className="secondary-button" onClick={() => void unlockPublisher()} disabled={busy || identityBusy || !publisherPassword}>
                    {identityBusy ? <LoaderCircle className="spin" size={16} /> : <KeyRound size={16} />}
                    {t("Разблокировать", "Unlock")}
                  </button>
                </div>
              </div>
            ) : (
              <div className="publisher-identity-create">
                <div className="publish-fields">
                  <label className="publish-field">
                    <span>{t("Название издателя", "Publisher name")}</span>
                    <input value={publisherName} onChange={(event) => setPublisherName(event.target.value)} maxLength={128} disabled={busy || identityBusy} />
                  </label>
                  <label className="publish-field">
                    <span>{t("Пароль ключа", "Key password")}</span>
                    <input type="password" value={publisherPassword} onChange={(event) => setPublisherPassword(event.target.value)} minLength={8} autoComplete="new-password" disabled={busy || identityBusy} />
                  </label>
                </div>
                <label className="publish-field">
                  <span>{t("Повторите пароль ключа", "Confirm key password")}</span>
                  <input type="password" value={publisherPasswordConfirm} onChange={(event) => setPublisherPasswordConfirm(event.target.value)} minLength={8} autoComplete="new-password" disabled={busy || identityBusy} />
                </label>
                <label className="publish-field">
                  <span>{t("Описание (необязательно)", "Description (optional)")}</span>
                  <input value={publisherDescription} onChange={(event) => setPublisherDescription(event.target.value)} maxLength={512} disabled={busy || identityBusy} />
                </label>
                <label className="publish-field">
                  <span>{t("Сайт (необязательно)", "Website (optional)")}</span>
                  <input type="url" value={publisherLink} onChange={(event) => setPublisherLink(event.target.value)} placeholder="https://" disabled={busy || identityBusy} />
                </label>
                <button type="button" className="secondary-button" onClick={() => void createPublisher()} disabled={busy || identityBusy || !publisherName.trim() || publisherPassword.length < 8 || publisherPassword !== publisherPasswordConfirm}>
                  {identityBusy ? <LoaderCircle className="spin" size={16} /> : <KeyRound size={16} />}
                  {t("Создать издателя", "Create publisher")}
                </button>
              </div>
            )}
            <small className="publisher-key-note">{t("Приватный ключ хранится зашифрованным паролем. Для каждой новой публикации нужна разблокировка после перезапуска.", "The private key is stored encrypted with your password. Unlock it after restarting before publishing.")}</small>
          </section>

          {limits && (
            <section className={`publisher-limits-panel ${limits.allowed ? "" : "limited"}`}>
              <div><span>{t("Уровень издателя", "Publisher tier")}</span><strong>{limits.tier}</strong></div>
              <div><span>{t("Публикаций осталось", "Publications left")}</span><strong>{limits.publicationsRemaining}</strong></div>
              <div><span>{t("Активных слотов", "Active slots")}</span><strong>{limits.activeRemaining}</strong></div>
              <div><span>{t("Обновлений", "Updates left")}</span><strong>{limits.updatesRemaining}</strong></div>
              {history && history.confirmedIncidents > history.remediatedIncidents && (
                <small>{t(`Активных подтверждённых инцидентов: ${history.confirmedIncidents - history.remediatedIncidents}`, `Active confirmed incidents: ${history.confirmedIncidents - history.remediatedIncidents}`)}</small>
              )}
              {!limits.allowed && <small>{limits.reason}</small>}
            </section>
          )}

          <div className="publish-fields">
            <label className="publish-field">
              <span>{t("Название игры", "Game title")}</span>
              <input
                ref={titleRef}
                value={title}
                onChange={(event) => setTitle(event.target.value)}
                maxLength={128}
                required
                disabled={busy}
                placeholder={t("Например, Purple Haze Island", "For example, Purple Haze Island")}
              />
            </label>
            <label className="publish-field publish-price-field">
              <span>{t("Цена, USD", "Price, USD")}</span>
              <input
                value={priceUsd}
                onChange={(event) => setPriceUsd(event.target.value)}
                inputMode="decimal"
                required
                disabled={busy}
                aria-label={t("Цена в долларах США", "Price in US dollars")}
              />
            </label>
          </div>

          <div className="publish-resource">
            <div className="publish-resource-copy">
              <span><ImageIcon size={18} />{t("Обложка", "Cover")}</span>
              <strong>{coverPath ? fileName(coverPath) : t("PNG, JPEG или WebP, до 512 КиБ", "PNG, JPEG or WebP, up to 512 KiB")}</strong>
            </div>
            <button type="button" className="secondary-button" onClick={() => void chooseCover()} disabled={busy}>
              <ImageIcon size={16} />{coverPath ? t("Заменить", "Replace") : t("Выбрать", "Choose")}
            </button>
          </div>

          <div className="publish-resource publish-files-resource">
            <div className="publish-resource-copy">
              <span><FileUp size={18} />{t("Файлы игры", "Game files")}</span>
              <strong>{inspecting
                ? t("Читаем структуру каталогов…", "Reading directory structure…")
                : directoryPath
                  ? `${fileName(directoryPath)} · ${sourceFiles.length} ${t("файлов", "files")}`
                  : sourceFiles.length
                    ? t(`${sourceFiles.length} файлов выбрано`, `${sourceFiles.length} files selected`)
                    : t("Папка игры или отдельные файлы", "Game folder or individual files")}</strong>
            </div>
            <div className="publish-source-buttons">
              <button type="button" className="secondary-button" onClick={() => void chooseDirectory()} disabled={busy || inspecting}>
                <FolderOpen size={16} />{t("Папка", "Folder")}
              </button>
              <button type="button" className="secondary-button" onClick={() => void chooseFiles()} disabled={busy || inspecting}>
                <Plus size={16} />{t("Файлы", "Files")}
              </button>
            </div>
          </div>

          {filePaths.length > 0 && (
            <ul className="publish-file-list" aria-label={t("Выбранные файлы игры", "Selected game files")}>
              {filePaths.map((path) => (
                <li key={path} title={path}>
                  <span>{fileName(path)}</span>
                  <button
                    type="button"
                    onClick={() => {
                      const next = filePaths.filter((item) => item !== path);
                      setFilePaths(next);
                      void inspectSource(null, next);
                    }}
                    disabled={busy || inspecting}
                    aria-label={t(`Убрать ${fileName(path)}`, `Remove ${fileName(path)}`)}
                  >
                    <X size={14} />
                  </button>
                </li>
              ))}
            </ul>
          )}

          {sourceFiles.length > 0 && (
            <label className="publish-field publish-entry-field">
              <span><Play size={15} />{t("Файл запуска игры", "Game launch file")}</span>
              <select
                value={entryPath}
                onChange={(event) => setEntryPath(event.target.value)}
                required
                disabled={busy || inspecting}
              >
                <option value="" disabled>{t("Выберите исполняемый файл", "Choose an executable file")}</option>
                {sourceFiles.map((file) => (
                  <option key={file.path} value={file.path}>{file.path}</option>
                ))}
              </select>
              <small>{t("На macOS/Linux выберите native binary или executable script. Windows-файлы .exe запускаются только в Windows.", "On macOS/Linux choose a native binary or executable script. Windows .exe files only run on Windows.")}</small>
            </label>
          )}

          <p className="publish-note">
            {t("Структура каталогов и права запуска сохраняются. После публикации или скачивания Growl автоматически установит игру в свою библиотеку.", "Directory structure and launch permissions are preserved. After publishing or downloading, Growl automatically installs the game in its library.")}
          </p>
          {error && <p className="publish-error" role="alert">{error}</p>}

          <div className="publish-actions">
            <button type="button" className="secondary-button" onClick={close} disabled={busy}>
              {t("Отмена", "Cancel")}
            </button>
            <button
              type="submit"
              className="primary-button"
              disabled={busy || inspecting || !publisherStatus?.unlocked || limits?.allowed === false || !title.trim() || !coverPath || sourceFiles.length === 0 || !entryPath}
            >
              {busy ? <LoaderCircle className="spin" size={17} /> : <PackageOpen size={17} />}
              {busy ? t("Упаковываем и публикуем…", "Packaging and publishing…") : t("Опубликовать игру", "Publish game")}
            </button>
          </div>
        </form>
      </section>
    </div>
  );
}
