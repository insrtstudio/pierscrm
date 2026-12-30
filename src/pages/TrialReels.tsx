import { useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { open as pickFile } from "@tauri-apps/plugin-dialog";
import { openUrl } from "@tauri-apps/plugin-opener";
import { listen } from "@tauri-apps/api/event";
import clsx from "clsx";
import { AlertTriangle, CalendarClock, Clapperboard, ExternalLink, FolderOpen, Loader2, Pause, Pencil, Play, Plus, RotateCcw, Send, Settings2, Trash2 } from "lucide-react";
import { PageHeader, EmptyState, Loader } from "../components/Layout";
import { Modal, Field, useToast, useConfirm, useSubmit, errorMessage } from "../components/ui";
import { today } from "../lib/format";
import {
  stampDate,
  trialAdd,
  trialConnect,
  trialDelete,
  trialDisconnect,
  trialOverview,
  trialPublishNow,
  trialReplan,
  trialSaveSettings,
  trialUpdate,
  type Graduation,
  type TrialOverview,
  type TrialReel,
} from "../lib/trialReels";

const KEY = ["trial_overview"];

function useFormat() {
  const { i18n } = useTranslation();
  const lang = i18n.language.startsWith("fr") ? "fr-FR" : "en-GB";
  return useMemo(
    () => ({
      day: (s: string) => stampDate(s).toLocaleDateString(lang, { weekday: "long", day: "numeric", month: "long" }),
      time: (s: string) => s.slice(11, 16),
      short: (s: string) => stampDate(s).toLocaleDateString(lang, { day: "numeric", month: "short" }) + " · " + s.slice(11, 16),
      date: (s: string) => stampDate(s).toLocaleDateString(lang, { day: "numeric", month: "long", year: "numeric" }),
    }),
    [lang]
  );
}

export function TrialReelsPage() {
  const { t } = useTranslation();
  const qc = useQueryClient();
  const toast = useToast();
  const { data, isLoading } = useQuery({ queryKey: KEY, queryFn: trialOverview, refetchInterval: 60_000 });
  const [adding, setAdding] = useState(false);
  const [settings, setSettings] = useState(false);
  const [editing, setEditing] = useState<TrialReel | null>(null);
  const refresh = () => qc.invalidateQueries({ queryKey: KEY });

  useEffect(() => {
    const un = listen("trial:changed", () => qc.invalidateQueries({ queryKey: KEY }));
    return () => {
      un.then((f) => f());
    };
  }, [qc]);

  if (isLoading || !data) {
    return (
      <div>
        <PageHeader title={t("trial.title")} subtitle={t("trial.subtitle")} />
        <Loader />
      </div>
    );
  }

  const ready = data.connected && data.site_ready;
  const problems = data.reels.filter((r) => r.status === "failed" || r.status === "missed");
  const upcoming = data.reels.filter((r) => r.status === "planned" || r.status === "publishing");
  const published = data.reels
    .filter((r) => r.status === "published")
    .sort((a, b) => (b.published_at ?? "").localeCompare(a.published_at ?? ""))
    .slice(0, 40);

  const togglePause = () =>
    trialSaveSettings({ enabled: !data.enabled, dailyCap: data.daily_cap, lateHours: data.late_hours, times: data.times.join(","), graduation: data.graduation })
      .then(refresh)
      .catch((e) => toast(errorMessage(e), "error"));

  return (
    <div>
      <PageHeader
        title={t("trial.title")}
        subtitle={t("trial.subtitle")}
        actions={
          ready && (
            <>
              <button className="btn-outline" onClick={() => setSettings(true)}>
                <Settings2 size={15} />
                {t("trial.settings")}
              </button>
              <button className="btn-outline" onClick={togglePause}>
                {data.enabled ? <Pause size={15} /> : <Play size={15} />}
                {data.enabled ? t("trial.pause") : t("trial.resume")}
              </button>
              <button className="btn-primary" onClick={() => setAdding(true)}>
                <Plus size={16} />
                {t("trial.add")}
              </button>
            </>
          )
        }
      />
      <div className="space-y-6 px-page pb-10 pt-6">
        {!ready ? (
          <Setup data={data} onDone={refresh} />
        ) : (
          <>
            <StatusLine data={data} upcoming={upcoming.length} />
            {problems.length > 0 && (
              <Section title={t("trial.problems")} tone="danger">
                {problems.map((r) => (
                  <Row key={r.id} reel={r} onEdit={() => setEditing(r)} onChanged={refresh} />
                ))}
              </Section>
            )}
            {upcoming.length === 0 && problems.length === 0 && published.length === 0 ? (
              <div className="card">
                <EmptyState
                  icon={Clapperboard}
                  title={t("trial.empty")}
                  hint={t("trial.empty_hint")}
                  action={
                    <button className="btn-primary" onClick={() => setAdding(true)}>
                      <Plus size={16} />
                      {t("trial.add")}
                    </button>
                  }
                />
              </div>
            ) : (
              <Upcoming reels={upcoming} onEdit={setEditing} onChanged={refresh} />
            )}
            {published.length > 0 && (
              <Section title={t("trial.published")}>
                {published.map((r) => (
                  <Row key={r.id} reel={r} onEdit={() => {}} onChanged={refresh} />
                ))}
              </Section>
            )}
          </>
        )}
      </div>
      {adding && <AddModal data={data} onClose={() => setAdding(false)} onDone={refresh} />}
      {settings && <SettingsModal data={data} onClose={() => setSettings(false)} onDone={refresh} />}
      {editing && <EditModal reel={editing} onClose={() => setEditing(null)} onDone={refresh} />}
    </div>
  );
}

function Section({ title, tone, children }: { title: string; tone?: "danger"; children: React.ReactNode }) {
  return (
    <section>
      <div className={clsx("eyebrow mb-2", tone === "danger" ? "text-danger" : "text-fg-subtle")}>{title}</div>
      <div className="card divide-y divide-fg/[0.06]">{children}</div>
    </section>
  );
}

function StatusLine({ data, upcoming }: { data: TrialOverview; upcoming: number }) {
  const { t } = useTranslation();
  const f = useFormat();
  const expires = data.token_expires_at ? stampDate(data.token_expires_at) : null;
  const soon = expires ? expires.getTime() - Date.now() < 10 * 24 * 3600 * 1000 : false;
  return (
    <div className="space-y-3">
      <div className="flex flex-wrap items-center gap-x-5 gap-y-2 text-[13px] text-fg-subtle">
        <span className="font-medium text-fg">@{data.username}</span>
        <span>{t("trial.status_queue", { count: upcoming })}</span>
        <span>{t("trial.status_day", { done: data.published_24h, cap: data.daily_cap })}</span>
        <span>{t("trial.status_times", { times: data.times.join(", ") })}</span>
        {data.token_expires_at && <span className={clsx(soon && "text-danger")}>{t("trial.status_token", { date: f.date(data.token_expires_at) })}</span>}
      </div>
      {!data.enabled && (
        <div className="flex items-start gap-2 rounded-lg border border-warn/40 bg-warn/10 px-3 py-2 text-[13px]">
          <Pause size={15} className="mt-0.5 shrink-0 text-warn" />
          <span>{t("trial.paused_note")}</span>
        </div>
      )}
      <div className="flex items-start gap-2 text-[13px] text-fg-subtle">
        <CalendarClock size={15} className="mt-0.5 shrink-0" />
        <span>{t("trial.open_note", { hours: data.late_hours })}</span>
      </div>
    </div>
  );
}

function Upcoming({ reels, onEdit, onChanged }: { reels: TrialReel[]; onEdit: (r: TrialReel) => void; onChanged: () => void }) {
  const { t } = useTranslation();
  const f = useFormat();
  const days = useMemo(() => {
    const map = new Map<string, TrialReel[]>();
    for (const r of reels) {
      const d = r.scheduled_at.slice(0, 10);
      map.set(d, [...(map.get(d) ?? []), r]);
    }
    return [...map.entries()];
  }, [reels]);
  if (reels.length === 0) return null;
  return (
    <section>
      <div className="eyebrow mb-2 text-fg-subtle">{t("trial.upcoming")}</div>
      <div className="space-y-4">
        {days.map(([day, list]) => (
          <div key={day}>
            <div className="mb-1.5 text-[13px] font-medium first-letter:uppercase">{f.day(list[0].scheduled_at)}</div>
            <div className="card divide-y divide-fg/[0.06]">
              {list.map((r) => (
                <Row key={r.id} reel={r} onEdit={() => onEdit(r)} onChanged={onChanged} />
              ))}
            </div>
          </div>
        ))}
      </div>
    </section>
  );
}

function Row({ reel, onEdit, onChanged }: { reel: TrialReel; onEdit: () => void; onChanged: () => void }) {
  const { t } = useTranslation();
  const f = useFormat();
  const toast = useToast();
  const confirm = useConfirm();
  const fail = (e: unknown) => toast(errorMessage(e), "error");
  const busy = reel.status === "publishing";
  const done = reel.status === "published";
  const trouble = reel.status === "failed" || reel.status === "missed";

  const publishNow = () => {
    if (!confirm(t("trial.confirm_now", { name: reel.file_name }))) return;
    trialPublishNow(reel.id).then(onChanged).catch(fail);
  };
  const replan = () =>
    trialReplan(reel.id)
      .then((slot) => {
        toast(t("trial.replanned", { when: f.short(slot) }), "ok");
        onChanged();
      })
      .catch(fail);
  const remove = () => {
    if (!confirm(t("trial.confirm_delete", { name: reel.file_name }))) return;
    trialDelete(reel.id).then(onChanged).catch(fail);
  };

  return (
    <div className="flex flex-wrap items-center gap-x-4 gap-y-2 px-4 py-3">
      <div className="w-[116px] shrink-0 whitespace-nowrap font-mono text-[13px] tabular-nums text-fg-subtle">
        {done ? f.short(reel.published_at ?? reel.scheduled_at) : trouble ? f.short(reel.scheduled_at) : f.time(reel.scheduled_at)}
      </div>
      <div className="min-w-0 flex-1 basis-[240px]">
        <div className="flex items-center gap-2">
          <span className="truncate text-sm font-medium">{reel.file_name}</span>
          {reel.graduation === "auto" && <span className="badge bg-accent/15 text-accent">{t("trial.badge_auto")}</span>}
          {busy && (
            <span className="badge bg-accent-2/15">
              <Loader2 size={11} className="animate-spin" />
              {t("trial.publishing")}
            </span>
          )}
          {reel.status === "missed" && <span className="badge bg-warn/15 text-warn">{t("trial.badge_missed")}</span>}
          {reel.status === "failed" && <span className="badge bg-danger/15 text-danger">{t("trial.badge_failed")}</span>}
        </div>
        <div className="mt-0.5 truncate text-[13px] text-fg-subtle">{reel.caption || t("trial.no_caption")}</div>
        {reel.file_missing && !done && (
          <div className="mt-1 flex items-center gap-1.5 text-[13px] text-danger">
            <AlertTriangle size={13} />
            {t("trial.file_missing")}
          </div>
        )}
        {reel.error && !done && <div className="mt-1 text-[13px] text-danger">{reel.error}</div>}
      </div>
      <div className="flex shrink-0 items-center gap-1">
        {done ? (
          reel.permalink && (
            <button className="btn-ghost" onClick={() => openUrl(reel.permalink!).catch(() => {})}>
              <ExternalLink size={14} />
              {t("trial.see")}
            </button>
          )
        ) : (
          <>
            {trouble && (
              <button className="btn-outline" onClick={replan} disabled={reel.file_missing}>
                <RotateCcw size={14} />
                {t("trial.replan")}
              </button>
            )}
            <button className="btn-ghost px-2" onClick={publishNow} disabled={busy || reel.file_missing} title={t("trial.publish_now")} aria-label={t("trial.publish_now")}>
              <Send size={14} />
            </button>
            <button className="btn-ghost px-2" onClick={onEdit} disabled={busy} title={t("common.edit")} aria-label={t("common.edit")}>
              <Pencil size={14} />
            </button>
          </>
        )}
        <button className="btn-ghost px-2 text-danger" onClick={remove} disabled={busy} title={t("common.delete")} aria-label={t("common.delete")}>
          <Trash2 size={14} />
        </button>
      </div>
    </div>
  );
}

function Setup({ data, onDone }: { data: TrialOverview; onDone: () => void }) {
  const { t } = useTranslation();
  const toast = useToast();
  const [token, setToken] = useState("");
  const [connect, busy] = useSubmit(async () => {
    const o = await trialConnect(token);
    toast(t("trial.connected", { name: o.username }), "ok");
    setToken("");
    onDone();
  });
  return (
    <div className="card max-w-3xl space-y-5 p-6">
      <div>
        <div className="text-base font-semibold">{t("trial.setup_title")}</div>
        <p className="mt-1 text-[13px] text-fg-subtle">{t("trial.setup_intro")}</p>
      </div>
      {!data.site_ready && (
        <div className="flex items-start gap-2 rounded-lg border border-warn/40 bg-warn/10 px-3 py-2 text-[13px]">
          <AlertTriangle size={15} className="mt-0.5 shrink-0 text-warn" />
          <span>{t("trial.setup_site")}</span>
        </div>
      )}
      {!data.connected && (
        <>
          <ol className="list-decimal space-y-1.5 pl-5 text-[13px]">
            <li>{t("trial.setup_1")}</li>
            <li>{t("trial.setup_2")}</li>
            <li>{t("trial.setup_3")}</li>
            <li>{t("trial.setup_4")}</li>
          </ol>
          <button className="btn-outline" onClick={() => openUrl("https://developers.facebook.com/apps/").catch(() => {})}>
            <ExternalLink size={14} />
            {t("trial.setup_open")}
          </button>
          <div className="flex flex-wrap items-end gap-3">
            <Field label={t("trial.token")} className="min-w-[280px] flex-1">
              <input className="input" type="password" autoComplete="off" value={token} onChange={(e) => setToken(e.target.value)} placeholder="IGAA…" />
            </Field>
            <button className="btn-primary" onClick={connect} disabled={busy || !token.trim()}>
              {busy && <Loader2 size={14} className="animate-spin" />}
              {t("trial.connect")}
            </button>
          </div>
        </>
      )}
      {data.connected && <div className="text-[13px] text-ok">{t("trial.connected", { name: data.username })}</div>}
    </div>
  );
}

function AddModal({ data, onClose, onDone }: { data: TrialOverview; onClose: () => void; onDone: () => void }) {
  const { t } = useTranslation();
  const toast = useToast();
  const [paths, setPaths] = useState<string[]>([]);
  const [startDay, setStartDay] = useState(today());
  const [caption, setCaption] = useState("");
  const pick = async (directory: boolean) => {
    const got = await pickFile(directory ? { directory: true, multiple: false } : { multiple: true, filters: [{ name: "Vidéo", extensions: ["mp4", "mov"] }] });
    if (!got) return;
    const list = Array.isArray(got) ? got : [got];
    setPaths((p) => [...new Set([...p, ...list])]);
  };
  const [save, busy] = useSubmit(async () => {
    const n = await trialAdd(paths, startDay, caption);
    toast(t("trial.added", { count: n }), "ok");
    onDone();
    onClose();
  });
  return (
    <Modal open onClose={onClose} title={t("trial.add")} width="max-w-xl">
      <div className="space-y-4">
        <div className="flex flex-wrap gap-2">
          <button className="btn-outline" onClick={() => pick(false)}>
            <Plus size={15} />
            {t("trial.pick_files")}
          </button>
          <button className="btn-outline" onClick={() => pick(true)}>
            <FolderOpen size={15} />
            {t("trial.pick_folder")}
          </button>
        </div>
        {paths.length > 0 && (
          <ul className="max-h-40 space-y-1 overflow-y-auto rounded-lg border border-border p-2 text-[13px]">
            {paths.map((p) => (
              <li key={p} className="flex items-center gap-2">
                <span className="min-w-0 flex-1 truncate" title={p}>
                  {p.split("/").pop()}
                </span>
                <button className="btn-ghost px-1.5 py-0.5 text-danger" onClick={() => setPaths(paths.filter((x) => x !== p))} aria-label={t("common.delete")}>
                  <Trash2 size={12} />
                </button>
              </li>
            ))}
          </ul>
        )}
        <Field label={t("trial.start_day")}>
          <input className="input" type="date" min={today()} value={startDay} onChange={(e) => setStartDay(e.target.value)} />
        </Field>
        <Field label={t("trial.common_caption")}>
          <textarea className="input min-h-[96px]" maxLength={2200} value={caption} onChange={(e) => setCaption(e.target.value)} />
        </Field>
        <p className="text-[13px] text-fg-subtle">{t("trial.add_note", { times: data.times.join(", ") })}</p>
      </div>
      <div className="mt-5 flex justify-end gap-2">
        <button className="btn-outline" onClick={onClose}>
          {t("common.cancel")}
        </button>
        <button className="btn-primary" onClick={save} disabled={busy || paths.length === 0}>
          {t("trial.add_confirm")}
        </button>
      </div>
    </Modal>
  );
}

function GraduationField({ value, onChange }: { value: Graduation; onChange: (g: Graduation) => void }) {
  const { t } = useTranslation();
  return (
    <Field label={t("trial.graduation")}>
      <select className="input" value={value} onChange={(e) => onChange(e.target.value as Graduation)}>
        <option value="manual">{t("trial.graduation_manual")}</option>
        <option value="auto">{t("trial.graduation_auto")}</option>
      </select>
    </Field>
  );
}

function EditModal({ reel, onClose, onDone }: { reel: TrialReel; onClose: () => void; onDone: () => void }) {
  const { t } = useTranslation();
  const [caption, setCaption] = useState(reel.caption);
  const [at, setAt] = useState(reel.scheduled_at.replace(" ", "T"));
  const [graduation, setGraduation] = useState<Graduation>(reel.graduation);
  const [save, busy] = useSubmit(async () => {
    await trialUpdate(reel.id, caption, at, graduation);
    onDone();
    onClose();
  });
  return (
    <Modal open onClose={onClose} title={reel.file_name} width="max-w-xl">
      <div className="space-y-4">
        <Field label={t("trial.when")}>
          <input className="input" type="datetime-local" value={at} onChange={(e) => setAt(e.target.value)} />
        </Field>
        <Field label={t("trial.caption")}>
          <textarea className="input min-h-[120px]" maxLength={2200} value={caption} onChange={(e) => setCaption(e.target.value)} />
        </Field>
        <GraduationField value={graduation} onChange={setGraduation} />
      </div>
      <div className="mt-5 flex justify-end gap-2">
        <button className="btn-outline" onClick={onClose}>
          {t("common.cancel")}
        </button>
        <button className="btn-primary" onClick={save} disabled={busy || !at}>
          {t("common.save")}
        </button>
      </div>
    </Modal>
  );
}

function SettingsModal({ data, onClose, onDone }: { data: TrialOverview; onClose: () => void; onDone: () => void }) {
  const { t } = useTranslation();
  const toast = useToast();
  const confirm = useConfirm();
  const [times, setTimes] = useState(data.times.join(", "));
  const [cap, setCap] = useState(String(data.daily_cap));
  const [late, setLate] = useState(String(data.late_hours));
  const [graduation, setGraduation] = useState<Graduation>(data.graduation);
  const [save, busy] = useSubmit(async () => {
    await trialSaveSettings({ enabled: data.enabled, dailyCap: Number(cap) || 3, lateHours: Number(late) || 6, times, graduation });
    toast(t("trial.saved"), "ok");
    onDone();
    onClose();
  });
  const disconnect = () => {
    if (!confirm(t("trial.confirm_disconnect"))) return;
    trialDisconnect()
      .then(() => {
        onDone();
        onClose();
      })
      .catch((e) => toast(errorMessage(e), "error"));
  };
  return (
    <Modal open onClose={onClose} title={t("trial.settings")} width="max-w-lg">
      <div className="space-y-4">
        <Field label={t("trial.set_times")}>
          <input className="input" value={times} onChange={(e) => setTimes(e.target.value)} placeholder="10:00, 16:00, 21:30" />
        </Field>
        <div className="grid grid-cols-2 gap-4">
          <Field label={t("trial.set_cap")}>
            <input className="input" type="number" min={1} max={20} value={cap} onChange={(e) => setCap(e.target.value)} />
          </Field>
          <Field label={t("trial.set_late")}>
            <input className="input" type="number" min={1} max={48} value={late} onChange={(e) => setLate(e.target.value)} />
          </Field>
        </div>
        <GraduationField value={graduation} onChange={setGraduation} />
        <p className="text-[13px] text-fg-subtle">{t("trial.set_note")}</p>
      </div>
      <div className="mt-5 flex items-center justify-between gap-2">
        <button className="btn-ghost text-danger" onClick={disconnect}>
          {t("trial.disconnect")}
        </button>
        <div className="flex gap-2">
          <button className="btn-outline" onClick={onClose}>
            {t("common.cancel")}
          </button>
          <button className="btn-primary" onClick={save} disabled={busy}>
            {t("common.save")}
          </button>
        </div>
      </div>
    </Modal>
  );
}
