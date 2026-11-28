import { Languages } from "lucide-react";
import { useLanguage, useTranslation } from "./language";

export default function LanguageToggle({ onToggle }: { onToggle?: () => void }) {
  const { language, toggleLanguage } = useLanguage();
  const t = useTranslation();
  const label = t("Переключить на английский", "Switch to Russian");

  return (
    <button
      type="button"
      className="language-toggle"
      aria-label={label}
      title={label}
      onClick={() => {
        toggleLanguage();
        onToggle?.();
      }}
    >
      <Languages size={16} />
      <span>{language.toUpperCase()}</span>
    </button>
  );
}
