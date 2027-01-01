import { useEffect, useState } from "react";
import { useTranslations } from "use-intl";
import { FIELD } from "../../edition-local/LocalPreferences";
import { deleteDoLogin, getDoLogins, saveDoLogin, type DoLogin } from "../../lib/bridge";
import { HelpLine, Notice, SectionTitle, SettingRow } from "./ui";

const PILL =
  "shrink-0 rounded-full border border-strong px-3.5 py-1.5 text-[13px] font-semibold text-ink-text transition-colors hover:border-flash-500/50 hover:bg-flash-500/10 hover:text-flash-600 disabled:opacity-50";
const LINK = "text-[13px] font-semibold text-ink-secondary hover:text-ink-text disabled:opacity-50";
const EMPTY = { name: "", place: "", username: "", password: "" };

function errorText(err: unknown): string {
  const text = err instanceof Error ? err.message : String(err);
  return text.replace(/^(Error:\s*)+/, "");
}

/** "https://shop.example.com" is read as "shop.example.com". "http://" stays: it says that nothing hides the password on its way. */
function shown(place: string): string {
  return place.replace(/^https:\/\//, "");
}

/**
 * Settings → Do → Logins for test scripts (`act/logins.rs`). A password goes
 * from this form to the system's own store and never comes back here, so one
 * is changed by saving it again under the same name.
 */
export function DoLogins() {
  const t = useTranslations("desktop.settings.do.logins");
  const [logins, setLogins] = useState<DoLogin[]>([]);
  const [draft, setDraft] = useState<typeof EMPTY | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    getDoLogins().then(setLogins).catch((err) => setError(errorText(err)));
  }, []);

  const act = async (action: () => Promise<DoLogin[]>): Promise<boolean> => {
    setBusy(true);
    setError(null);
    try {
      setLogins(await action());
      return true;
    } catch (err) {
      setError(errorText(err));
      return false;
    } finally {
      setBusy(false);
    }
  };

  const field = (key: keyof typeof EMPTY, now: typeof EMPTY) => (
    <input
      type={key === "password" ? "password" : "text"}
      autoComplete={key === "password" ? "new-password" : "off"}
      autoCapitalize="off"
      spellCheck={false}
      autoFocus={key === "name"}
      aria-label={t(key)}
      placeholder={t(key)}
      value={now[key]}
      onChange={(event) => setDraft({ ...now, [key]: event.target.value })}
      className={FIELD}
    />
  );

  return (
    <section aria-label={t("title")}>
      <SectionTitle more={[t("moreWhere"), t("moreKept"), t("moreUse")]}>{t("title")}</SectionTitle>
      <HelpLine className="-mt-1 px-5 pb-2 text-ink-secondary" text={t("hint")} />
      {error && <div className="px-5 pb-2"><Notice tone="error">{error}</Notice></div>}
      {logins.map((login) => (
        <SettingRow
          key={login.id}
          title={login.name}
          subtitle={t("about", { username: login.username, place: shown(login.place) })}
          trailing={
            <button type="button" className={LINK} disabled={busy} aria-label={t("deleteNamed", { name: login.name })} onClick={() => void act(() => deleteDoLogin(login.id))}>
              {t("delete")}
            </button>
          }
        />
      ))}
      {draft ? (
        <form
          className="grid grid-cols-2 gap-2 px-5 pt-1"
          onSubmit={(event) => {
            event.preventDefault();
            if (busy) return;
            void act(() => saveDoLogin(draft)).then((kept) => kept && setDraft(null));
          }}
        >
          {field("name", draft)}
          {field("place", draft)}
          {field("username", draft)}
          {field("password", draft)}
          <div className="col-span-2 flex justify-end gap-4 pt-1">
            <button type="button" className={LINK} disabled={busy} onClick={() => setDraft(null)}>{t("cancel")}</button>
            <button type="submit" className={PILL} disabled={busy || Object.values(draft).some((text) => !text.trim())}>{t("save")}</button>
          </div>
        </form>
      ) : (
        <div className="px-5 pt-1">
          <button type="button" className={PILL} disabled={busy} onClick={() => setDraft(EMPTY)}>{t("add")}</button>
        </div>
      )}
    </section>
  );
}
