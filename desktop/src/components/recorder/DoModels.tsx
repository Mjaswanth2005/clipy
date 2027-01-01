import { useEffect, useState } from "react";
import { useTranslations } from "use-intl";
import { FIELD } from "../../edition-local/LocalPreferences";
import {
  agreeAct,
  deleteDoDeepseekKey,
  getActSettings,
  onActSettingsChanged,
  saveDoDeepseekKey,
  setActSettings,
  type ActSettingsChange,
  type ActSettingsDto,
} from "../../lib/bridge";
import { DataAgreement } from "./DoTab";
import { InlineSelect, Notice, SectionTitle, SettingRow, Switch } from "./ui";

const PILL =
  "shrink-0 rounded-full border border-strong px-3.5 py-1.5 text-[13px] font-semibold text-ink-text transition-colors hover:border-flash-500/50 hover:bg-flash-500/10 hover:text-flash-600 disabled:opacity-50";

const LINK = "text-[13px] font-semibold text-ink-secondary hover:text-ink-text disabled:opacity-50";

/** As `act::settings::model_name` reads it. */
const NAME = /^[A-Za-z0-9][-A-Za-z0-9._:/@[\]]{0,99}$/;

const QUICK = "quick";
const OTHER = "other";

/** The quick one first; `FAST_CLAUDE` and `FAST_MODEL` in clipy-local-act pick it. */
const PLANS = [
  { key: "claudeModel", title: "claude", quick: "Sonnet", others: [["haiku", "Haiku"], ["opus", "Opus"]] },
  { key: "codexModel", title: "codex", quick: "GPT-6 Luna", others: [] },
] as const;

/**
 * Settings → Advanced: which model of the person's plan decides Do's steps.
 * Shown while Do is on. It is not a new recipient, so nothing is agreed to.
 * DeepSeek is one, to try with a key of their own (`act/deepseek.rs`).
 */
export function DoModels() {
  const t = useTranslations("desktop.settings.advanced.doModels");
  const [settings, setSettings] = useState<ActSettingsDto | null>(null);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let active = true;
    const refresh = () => {
      getActSettings()
        .then((next) => active && setSettings(next))
        // Do says itself why it cannot be used.
        .catch(() => {});
    };
    refresh();
    const unlisten = onActSettingsChanged(refresh);
    return () => {
      active = false;
      void unlisten.then((stop) => stop());
    };
  }, []);

  if (!settings?.enabled) return null;
  const run = async (action: () => Promise<ActSettingsDto>): Promise<boolean> => {
    setSaving(true);
    setError(null);
    try {
      setSettings(await action());
      return true;
    } catch (err) {
      setError((err instanceof Error ? err.message : String(err)).replace(/^(Error:\s*)+/, ""));
      return false;
    } finally {
      setSaving(false);
    }
  };
  const save = (change: ActSettingsChange) => run(() => setActSettings(change));

  return (
    <section>
      <SectionTitle more={t("more")}>{t("title")}</SectionTitle>
      {error && <div className="px-5 pb-2"><Notice tone="error">{error}</Notice></div>}
      {PLANS.map((plan) => (
        <Plan
          key={`${plan.key} ${settings[plan.key]}`}
          plan={plan}
          model={settings[plan.key]}
          saving={saving}
          onSave={(model) => void save({ [plan.key]: model })}
        />
      ))}
      <SettingRow
        title={t("codexFast.title")}
        more={t("codexFast.more")}
        trailing={<Switch checked={settings.codexFast} busy={saving} onChange={(codexFast) => void save({ codexFast })} label={t("codexFast.title")} />}
      />
      <DeepSeek settings={settings} saving={saving} run={run} />
    </section>
  );
}

/** The key goes from this field to the system's own store and never comes back. */
function DeepSeek({
  settings,
  saving,
  run,
}: {
  settings: ActSettingsDto;
  saving: boolean;
  run: (action: () => Promise<ActSettingsDto>) => Promise<boolean>;
}) {
  const t = useTranslations("desktop.settings.advanced.doModels");
  const [key, setKey] = useState<string | null>(null);
  const on = settings.brain === "deepSeek";
  const title = t("deepSeek.title");
  return (
    <>
      <SettingRow
        title={title}
        subtitle={t("deepSeek.hint")}
        more={[t("deepSeek.moreWrong"), t("deepSeek.moreWhat"), t("deepSeek.moreCost")]}
        trailing={
          <Switch
            checked={on}
            busy={saving}
            label={title}
            onChange={(next) => {
              if (next && !settings.deepseekKey) setKey((typed) => (typed === null ? "" : null));
              else void run(() => setActSettings({ deepseek: next }));
            }}
          />
        }
      >
        {settings.deepseekKey ? (
          <button type="button" className={LINK} disabled={saving} onClick={() => void run(deleteDoDeepseekKey)}>{t("deepSeek.remove")}</button>
        ) : key !== null ? (
          <form
            className="flex items-center gap-2"
            onSubmit={(event) => {
              event.preventDefault();
              if (!saving && key.trim()) void run(() => saveDoDeepseekKey(key)).then((kept) => kept && setKey(null));
            }}
          >
            <input
              type="password"
              autoComplete="off"
              spellCheck={false}
              autoFocus
              aria-label={t("deepSeek.key")}
              placeholder={t("deepSeek.key")}
              value={key}
              onChange={(event) => setKey(event.target.value)}
              className={FIELD}
            />
            <button type="submit" className={PILL} disabled={saving || !key.trim()}>{t("save")}</button>
            <button type="button" className={LINK} disabled={saving} onClick={() => setKey(null)}>{t("deepSeek.cancel")}</button>
          </form>
        ) : null}
      </SettingRow>
      {on && !settings.agreed && (
        <DataAgreement
          to={settings.destination}
          problem={settings.problem}
          agreed={false}
          taught={settings.taught !== null}
          saving={saving}
          onAgree={(to) => void run(() => agreeAct(to))}
        />
      )}
    </>
  );
}

function Plan({
  plan,
  model,
  saving,
  onSave,
}: {
  plan: (typeof PLANS)[number];
  model: string | null;
  saving: boolean;
  onSave: (model: string | null) => void;
}) {
  const t = useTranslations("desktop.settings.advanced.doModels");
  const listed = plan.others.some(([value]) => value === model);
  const [other, setOther] = useState(model !== null && !listed);
  const [name, setName] = useState(listed ? "" : (model ?? ""));
  const typed = name.trim();
  const title = t(`${plan.title}.title`);
  return (
    <SettingRow
      title={title}
      more={plan.title === "codex" ? t("codex.more") : undefined}
      trailing={
        <InlineSelect
          ariaLabel={title}
          value={other ? OTHER : (model ?? QUICK)}
          items={[
            { value: QUICK, label: plan.quick, hint: t("quick") },
            ...plan.others.map(([value, label]) => ({ value: value as string, label: label as string })),
            { value: OTHER, label: t("other") },
          ]}
          onChange={(value) => {
            setOther(value === OTHER);
            if (value !== OTHER && !saving) onSave(value === QUICK ? null : value);
          }}
        />
      }
    >
      {other && (
        <form
          className="flex items-center gap-2"
          onSubmit={(event) => {
            event.preventDefault();
            if (NAME.test(typed) && typed !== model && !saving) onSave(typed);
          }}
        >
          <input
            type="text"
            spellCheck={false}
            aria-label={t("name")}
            placeholder={t("name")}
            value={name}
            onChange={(event) => setName(event.target.value)}
            className={FIELD}
          />
          <button type="submit" className={PILL} disabled={!NAME.test(typed) || typed === model || saving}>{t("save")}</button>
        </form>
      )}
    </SettingRow>
  );
}
