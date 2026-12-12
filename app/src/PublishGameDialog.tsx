import { useEffect, useRef, useState } from "react";
import { FileUp, FolderOpen, Image as ImageIcon, LoaderCircle, PackageOpen, Play, Plus, X } from "lucide-react";
import type { GameSourceFile, PublishGameInput } from "./gamePublishing";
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
  const titleRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    const previousOverflow = document.body.style.overflow;
    document.body.style.overflow = "hidden";
    titleRef.current?.focus();
    return () => {
      document.body.style.overflow = previousOverflow;
    };
  }, []);

  const close = () => {
    if (!busy) onClose();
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

  const submit = async (event: React.FormEvent) => {
    event.preventDefault();
    if (busy) return;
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
              disabled={busy || inspecting || !title.trim() || !coverPath || sourceFiles.length === 0 || !entryPath}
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
