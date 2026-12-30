import { invoke } from "@tauri-apps/api/core";

// Reels d'essai (src-tauri/src/commands/trial_reels.rs).

export type TrialStatus = "planned" | "publishing" | "published" | "failed" | "missed";
export type Graduation = "manual" | "auto";

export interface TrialReel {
  id: number;
  file_path: string;
  file_name: string;
  file_missing: boolean;
  caption: string;
  /** "YYYY-MM-DD HH:MM", local time */
  scheduled_at: string;
  status: TrialStatus;
  graduation: Graduation;
  permalink: string | null;
  published_at: string | null;
  attempts: number;
  error: string | null;
}

export interface TrialOverview {
  connected: boolean;
  username: string | null;
  token_expires_at: string | null;
  site_ready: boolean;
  enabled: boolean;
  daily_cap: number;
  late_hours: number;
  times: string[];
  graduation: Graduation;
  published_24h: number;
  reels: TrialReel[];
}

export const trialOverview = () => invoke<TrialOverview>("trial_overview");
export const trialConnect = (token: string) => invoke<TrialOverview>("trial_connect", { token });
export const trialDisconnect = () => invoke<TrialOverview>("trial_disconnect");
export const trialSaveSettings = (s: { enabled: boolean; dailyCap: number; lateHours: number; times: string; graduation: Graduation }) =>
  invoke<TrialOverview>("trial_save_settings", s);
export const trialAdd = (paths: string[], startDay: string, caption: string) => invoke<number>("trial_add", { paths, startDay, caption });
export const trialUpdate = (id: number, caption: string, scheduledAt: string, graduation: Graduation) =>
  invoke<void>("trial_update", { id, caption, scheduledAt, graduation });
export const trialReplan = (id: number) => invoke<string>("trial_replan", { id });
export const trialDelete = (id: number) => invoke<void>("trial_delete", { id });
export const trialPublishNow = (id: number) => invoke<void>("trial_publish_now", { id });

/** "2027-01-02 10:00" -> Date (local). */
export const stampDate = (s: string) => new Date(s.replace(" ", "T"));
