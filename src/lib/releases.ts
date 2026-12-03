import { invoke } from "@tauri-apps/api/core";

// Releases board (src-tauri/src/commands/releases.rs).

export type CardKind = "mastering" | "meta" | "distri" | "pitch" | "dj" | "playlists" | "groover" | "release" | "recap" | "custom";
export const CARD_KINDS: CardKind[] = ["meta", "distri", "pitch", "dj", "playlists", "groover", "mastering", "release", "recap", "custom"];
export const CAMPAIGN_KINDS: CardKind[] = ["dj", "playlists"];
export type Col = "todo" | "doing" | "waiting" | "done";
export const COLS: Col[] = ["todo", "doing", "waiting", "done"];

export interface Release {
  id: number;
  name: string;
  genre: string;
  master_state: "master" | "unmastered";
  /** The credit as it reads: "Piers", "Piers & Nome". Built from `artists`. */
  artist: string;
  /** Everyone on the track, the label's own artist first. */
  artists: string[];
  listen_url: string | null;
  notes: string | null;
  release_date: string | null;
}

export interface Step {
  label: string;
  done: boolean;
}

export interface CardData {
  fields?: Record<string, string>;
  checklist?: Step[];
  text?: string;
  notes?: string;
  url?: string;
  lang?: "en" | "fr";
}

export interface Card {
  id: number;
  release_id: number;
  release_name: string;
  kind: CardKind;
  title: string;
  due_date: string;
  col: Col;
  pos: number;
  data: CardData;
  targets: number;
  drafts: number;
  sent: number;
  replies: number;
  followups_due: number;
}

export interface Target {
  id: number;
  card_id: number;
  name: string;
  why: string | null;
  email: string | null;
  instagram: string | null;
  trackstack: string | null;
  source_url: string | null;
  channel: "email" | "instagram" | "none";
  subject: string | null;
  body: string | null;
  dm: string | null;
  followup: string | null;
  status: "found" | "draft" | "queued" | "sending" | "sent" | "failed" | "skipped";
  error: string | null;
  sent_at: string | null;
  fu_status: "queued" | "sending" | "sent" | "failed" | "skipped" | null;
  fu_sent_at: string | null;
  replied: boolean;
  opened_at: string | null;
  open_count: number;
  followup_due: boolean;
}

export interface InstaStatus {
  queued: number;
  sent_today: number;
  cap: number;
  busy: boolean;
  need_login: boolean;
  paused: boolean;
}

export interface Board {
  releases: Release[];
  cards: Card[];
  insta: InstaStatus;
  sender: string | null;
  health: { release_id: number; issues: Issue[] }[];
  sheet_required: string[];
  ai_ready: boolean;
  search_ready: boolean;
}

export interface CardDetail {
  card: Card;
  release: Release;
  targets: Target[];
}

export interface ReleaseProgress {
  card_id: number;
  stage: "find" | "draft" | "send" | "insta";
  label: string;
  done: number;
  total: number;
  finished: boolean;
  error: string | null;
  info: string | null;
}

export const releasesBoard = () => invoke<Board>("releases_board");
export const releaseSave = (release: Partial<Release> & { name: string }) => invoke<number>("release_save", { release });
export const releaseValidate = (id: number, date: string) => invoke<void>("release_validate", { id, date });
export const releaseDelete = (id: number) => invoke<void>("release_delete", { id });
export const cardAdd = (releaseId: number, kind: CardKind, dueDate: string, title?: string) =>
  invoke<number>("card_add", { releaseId, kind, title: title ?? null, dueDate });
export const cardMove = (id: number, change: { col?: Col; dueDate?: string; title?: string }) =>
  invoke<void>("card_move", { id, col: change.col ?? null, dueDate: change.dueDate ?? null, title: change.title ?? null });
export const cardSetData = (id: number, data: CardData, col?: Col) => invoke<void>("card_set_data", { id, data, col: col ?? null });
export const cardDelete = (id: number) => invoke<void>("card_delete", { id });
export const cardDetail = (id: number) => invoke<CardDetail>("card_detail", { id });
export const cardFind = (id: number, names: string[]) => invoke<void>("card_find", { id, names });
export const cardWrite = (id: number) => invoke<string>("card_write", { id });
export const cardSend = (cardId: number, ids: number[], followup: boolean) => invoke<number>("card_send", { cardId, ids, followup });
export const targetSave = (edit: Pick<Target, "id" | "channel" | "email" | "instagram" | "subject" | "body" | "dm" | "followup">) =>
  invoke<void>("target_save", { edit });
export const targetsMark = (ids: number[], mark: "skip" | "restore" | "replied" | "not_replied" | "no_followup") =>
  invoke<void>("targets_mark", { ids, mark });
export const instaLogin = () => invoke<void>("insta_login");
export const instaQueue = (run: boolean) => invoke<void>("insta_queue", { run });
export const instaTest = (handle: string) => invoke<void>("insta_test", { handle });
export const instaSetCap = (cap: number) => invoke<void>("insta_set_cap", { cap });

export const sheetDefaults = (releaseId: number) => invoke<Record<string, string>>("sheet_defaults", { releaseId });
/** "wav|44100|24|2|366|pcm" or "jpeg|3000|3000|3", empty when the file is not recognised. */
export const sheetProbe = (path: string) => invoke<string>("sheet_probe", { path });

/// The sheet of Virgin Music Group's Central, field by field. Which ones are
/// required and what is wrong with a value come from the backend
/// (`Board.sheet_required`, `Board.health`, see commands/releases/sheet.rs).
export type SheetGroup = "product" | "track" | "rights" | "files";
export interface SheetField {
  key: string;
  group: SheetGroup;
  kind?: "date" | "area" | "file" | "code" | "explicit" | "locked";
  wide?: boolean;
}
export const SHEET_GROUPS: SheetGroup[] = ["product", "track", "rights", "files"];
export const SHEET: SheetField[] = [
  { key: "title", group: "product" },
  { key: "version", group: "product" },
  { key: "artists", group: "product", wide: true },
  { key: "label", group: "product" },
  { key: "catalog", group: "product" },
  { key: "upc", group: "product", kind: "code" },
  { key: "genre", group: "product" },
  { key: "primary_language", group: "product" },
  { key: "price_tier", group: "product" },
  { key: "release_date", group: "product", kind: "locked" },
  { key: "preorder_date", group: "product", kind: "date" },
  { key: "c_line", group: "product" },
  { key: "p_line", group: "product" },
  { key: "isrc", group: "track", kind: "code" },
  { key: "audio_language", group: "track" },
  { key: "explicit", group: "track", kind: "explicit" },
  { key: "preview_start", group: "track" },
  { key: "lyrics", group: "track", kind: "area", wide: true },
  { key: "writers", group: "rights", wide: true },
  { key: "producers", group: "rights", wide: true },
  { key: "publisher", group: "rights" },
  { key: "pro", group: "rights" },
  { key: "contributors", group: "rights", wide: true },
  { key: "audio_file", group: "files", kind: "file", wide: true },
  { key: "cover_file", group: "files", kind: "file", wide: true },
];

export interface Issue {
  code: string;
  /** 3 the release date is at risk, 2 the distributor will reject it, 1 missing or late, 0 advice. */
  level: 0 | 1 | 2 | 3;
  field: string | null;
  detail: string | null;
  n: number | null;
  date: string | null;
}

export const issuesOf = (b: Board, releaseId: number): Issue[] => b.health.find((h) => h.release_id === releaseId)?.issues ?? [];
